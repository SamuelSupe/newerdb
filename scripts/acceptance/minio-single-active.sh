#!/usr/bin/env bash

set -Eeuo pipefail

# This is an end-to-end acceptance test for the stateless single-active
# contract. It deliberately runs the daemon in disposable, read-only
# containers and keeps the only durable volume on MinIO.

if [[ -n "${BASH_VERSION:-}" ]]; then
    shopt -s inherit_errexit 2>/dev/null || true
fi

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
RUST_IMAGE="${NEWERDB_ACCEPTANCE_RUST_IMAGE:-rust:1.97.1-bookworm}"
MC_IMAGE="${NEWERDB_ACCEPTANCE_MC_IMAGE:-minio/mc:RELEASE.2025-08-13T08-35-41Z}"
MINIO_IMAGE="${NEWERDB_ACCEPTANCE_MINIO_IMAGE:-minio/minio:RELEASE.2025-07-23T15-54-02Z}"

MINIO_USER="${NEWERDB_ACCEPTANCE_MINIO_USER:?NEWERDB_ACCEPTANCE_MINIO_USER must be injected with a random value}"
MINIO_PASSWORD="${NEWERDB_ACCEPTANCE_MINIO_PASSWORD:?NEWERDB_ACCEPTANCE_MINIO_PASSWORD must be injected}"
BUCKET="${NEWERDB_ACCEPTANCE_BUCKET:-newerdb}"
ROOT_PREFIX="${NEWERDB_ACCEPTANCE_ROOT:-acceptance/single-active}"
INSTANCE_ID="${NEWERDB_ACCEPTANCE_INSTANCE_ID:-acceptance-instance-v1}"
BOOTSTRAP_USER="${NEWERDB_ACCEPTANCE_USER:?NEWERDB_ACCEPTANCE_USER must be injected with a random value}"
BOOTSTRAP_PASSWORD="${NEWERDB_ACCEPTANCE_PASSWORD:?NEWERDB_ACCEPTANCE_PASSWORD must be injected}"

# Keep all names unique so a failed run cannot accidentally remove a user's
# unrelated container or volume.
RUN_ID="${NEWERDB_ACCEPTANCE_RUN_ID:-$(date +%s)-$$}"
NETWORK="newerdb-acceptance-${RUN_ID}"
MINIO_NAME="newerdb-acceptance-minio-${RUN_ID}"
MINIO_VOLUME="newerdb-acceptance-minio-data-${RUN_ID}"
NODE_A="newerdb-acceptance-node-a-${RUN_ID}"
NODE_B="newerdb-acceptance-node-b-${RUN_ID}"

SQL_A_PORT="${NEWERDB_ACCEPTANCE_SQL_A_PORT:-17432}"
METRICS_A_PORT="${NEWERDB_ACCEPTANCE_METRICS_A_PORT:-17433}"
SQL_B_PORT="${NEWERDB_ACCEPTANCE_SQL_B_PORT:-17434}"
METRICS_B_PORT="${NEWERDB_ACCEPTANCE_METRICS_B_PORT:-17435}"
LEASE_WAIT_SECONDS="${NEWERDB_ACCEPTANCE_LEASE_WAIT_SECONDS:-36}"

TMP_ROOT="$(mktemp -d "${TMPDIR:-/tmp}/newerdb-acceptance.XXXXXX")"
BUILD_TARGET="$TMP_ROOT/target"
A_CONFIG="$TMP_ROOT/node-a.toml"
B_CONFIG="$TMP_ROOT/node-b.toml"
A_SCRATCH="$TMP_ROOT/node-a-scratch"
B_SCRATCH="$TMP_ROOT/node-b-scratch"
mkdir -p "$BUILD_TARGET" "$A_SCRATCH" "$B_SCRATCH"

log() {
    printf '[acceptance] %s\n' "$*"
}

die() {
    printf '[acceptance] ERROR: %s\n' "$*" >&2
    exit 1
}

cleanup() {
    local status=$?
    set +e
    if [[ "$status" -ne 0 ]]; then
        log "failure diagnostics"
        docker logs "$NODE_A" 2>&1 | tail -n 80 || true
        docker logs "$NODE_B" 2>&1 | tail -n 80 || true
    fi
    docker rm -f "$NODE_A" "$NODE_B" "$MINIO_NAME" >/dev/null 2>&1 || true
    docker network rm "$NETWORK" >/dev/null 2>&1 || true
    docker volume rm "$MINIO_VOLUME" >/dev/null 2>&1 || true
    rm -rf -- "$TMP_ROOT"
    exit "$status"
}
trap cleanup EXIT

require_commands() {
    command -v docker >/dev/null 2>&1 || die "docker is required (OrbStack Docker context expected)"
    command -v curl >/dev/null 2>&1 || die "curl is required for readiness checks"
    docker info >/dev/null 2>&1 || die "Docker daemon is not reachable; start OrbStack first"
}

write_config() {
    local path=$1
    local node_name=$2
    # This configuration is mounted read-only into the candidate. It contains
    # no credentials; keys are injected only as process environment variables.
    printf '%s\n' \
        '[server]' \
        'listen = "0.0.0.0:7432"' \
        'metrics_listen = "0.0.0.0:7433"' \
        'allow_insecure_remote = true' \
        '' \
        '[storage]' \
        'backend = "s3"' \
        "root = \"$ROOT_PREFIX\"" \
        "bucket = \"$BUCKET\"" \
        'region = "us-east-1"' \
        'endpoint = "http://minio:9000"' \
        >"$path"
    log "wrote external config for $node_name at $path"
}

run_mc() {
    # MC_HOST_local keeps credentials in the ephemeral utility container and
    # avoids writing a persistent mc configuration file on this host.
    docker run --rm --network "$NETWORK" \
        -e "MC_HOST_local=http://${MINIO_USER}:${MINIO_PASSWORD}@minio:9000" \
        "$MC_IMAGE" "$@"
}

run_cli() {
    docker run --rm --network "$NETWORK" --read-only \
        -v "$BUILD_TARGET:/build:ro" \
        -e "AWS_ACCESS_KEY_ID=$MINIO_USER" \
        -e "AWS_SECRET_ACCESS_KEY=$MINIO_PASSWORD" \
        -e "NEWERDB_USER=$BOOTSTRAP_USER" \
        -e "NEWERDB_PASSWORD=$BOOTSTRAP_PASSWORD" \
        "$RUST_IMAGE" /build/debug/newerdb "$@"
}

wait_ready() {
    local port=$1
    local name=$2
    local deadline=$((SECONDS + 90))
    while (( SECONDS < deadline )); do
        if curl -fsS "http://127.0.0.1:${port}/readyz" >/dev/null 2>&1; then
            log "$name is ready"
            return 0
        fi
        sleep 1
    done
    die "$name did not become ready on metrics port $port"
}

assert_contains() {
    local haystack=$1
    local needle=$2
    local context=$3
    if [[ "$haystack" != *"$needle"* ]]; then
        printf '%s\n' "$haystack" >&2
        die "$context: expected to find '$needle'"
    fi
}

assert_not_contains() {
    local haystack=$1
    local needle=$2
    local context=$3
    if [[ "$haystack" == *"$needle"* ]]; then
        printf '%s\n' "$haystack" >&2
        die "$context: did not expect to find '$needle'"
    fi
}

assert_matches() {
    local haystack=$1
    local pattern=$2
    local context=$3
    if ! [[ "$haystack" =~ $pattern ]]; then
        printf '%s\n' "$haystack" >&2
        die "$context: expected pattern '$pattern'"
    fi
}

start_node() {
    local name=$1
    local node_id=$2
    local config=$3
    local scratch=$4
    local sql_port=$5
    local metrics_port=$6
    docker run -d --name "$name" --network "$NETWORK" --network-alias "$node_id" \
        -p "${sql_port}:7432" -p "${metrics_port}:7433" \
        --read-only --tmpfs /tmp:rw,nosuid,nodev,size=64m \
        -v "$BUILD_TARGET:/build:ro" \
        -v "$config:/run/newerdb/config.toml:ro" \
        -v "$scratch:/var/lib/newerdb" \
        -e "AWS_ACCESS_KEY_ID=$MINIO_USER" \
        -e "AWS_SECRET_ACCESS_KEY=$MINIO_PASSWORD" \
        -e "NEWERDB_NODE_ID=$node_id" \
        -e "NEWERDB_BOOTSTRAP_USER=$BOOTSTRAP_USER" \
        -e "NEWERDB_BOOTSTRAP_PASSWORD=$BOOTSTRAP_PASSWORD" \
        "$RUST_IMAGE" /build/debug/newerdbd --config /run/newerdb/config.toml >/dev/null
}

wait_exited_nonzero() {
    local name=$1
    local deadline=$((SECONDS + 30))
    while (( SECONDS < deadline )); do
        local status
        status="$(docker inspect -f '{{.State.Status}}' "$name" 2>/dev/null || true)"
        if [[ "$status" == "exited" || "$status" == "dead" ]]; then
            local code
            code="$(docker inspect -f '{{.State.ExitCode}}' "$name")"
            [[ "$code" != "0" ]] || die "$name exited successfully while another node held the lease"
            log "$name refused active startup while lease was held (exit=$code)"
            return 0
        fi
        sleep 1
    done
    die "$name remained running while another node held the lease"
}

require_commands
log "OrbStack Docker server: $(docker version --format '{{.Server.Version}}')"

log "building all binaries inside OrbStack's Linux container"
docker run --rm --name "newerdb-acceptance-build-${RUN_ID}" \
    -v "$REPO_ROOT:/workspace:ro" -v "$BUILD_TARGET:/build" -w /workspace \
    -e CARGO_TARGET_DIR=/build "$RUST_IMAGE" cargo build --workspace

write_config "$A_CONFIG" node-a
write_config "$B_CONFIG" node-b

docker network create "$NETWORK" >/dev/null
docker volume create "$MINIO_VOLUME" >/dev/null
docker run -d --name "$MINIO_NAME" --network "$NETWORK" --network-alias minio \
    -e "MINIO_ROOT_USER=$MINIO_USER" \
    -e "MINIO_ROOT_PASSWORD=$MINIO_PASSWORD" \
    -v "$MINIO_VOLUME:/data" \
    "$MINIO_IMAGE" server /data --console-address :9001 >/dev/null

log "waiting for MinIO and creating the durable bucket"
for _ in $(seq 1 90); do
    if run_mc ready local >/dev/null 2>&1; then
        break
    fi
    sleep 1
done
run_mc ready local >/dev/null
run_mc mb --ignore-existing "local/$BUCKET" >/dev/null

log "admin init against MinIO"
run_cli admin init --backend s3 --root "$ROOT_PREFIX" --bucket "$BUCKET" \
    --endpoint http://minio:9000 --instance-id "$INSTANCE_ID"
run_cli admin check --backend s3 --root "$ROOT_PREFIX" --bucket "$BUCKET" \
    --endpoint http://minio:9000

log "starting node A"
start_node "$NODE_A" node-a "$A_CONFIG" "$A_SCRATCH" "$SQL_A_PORT" "$METRICS_A_PORT"
wait_ready "$METRICS_A_PORT" node-a

log "creating the table, non-unique physical index, and multiple independent batches on node A"
run_cli sql --host node-a --port 7432 --database NEWERDB -c \
    'CREATE TABLE accounts (id BIGINT PRIMARY KEY, region TEXT NOT NULL, note TEXT NOT NULL);' >/dev/null
for row in \
    "1|west|batch-1-on-a" \
    "2|west|batch-2-on-a" \
    "3|east|batch-3-on-a" \
    "4|north|batch-4-on-a" \
    "5|east|batch-5-on-a" \
    "6|south|batch-6-on-a"; do
    IFS='|' read -r id region note <<<"$row"
    run_cli sql --host node-a --port 7432 --database NEWERDB -c \
        "INSERT INTO accounts (id, region, note) VALUES (${id}, '${region}', '${note}');" >/dev/null
done

run_cli sql --host node-a --port 7432 --database NEWERDB -c \
    'CREATE INDEX accounts_region_idx ON accounts (region);' >/dev/null

QUERY_A="$(run_cli sql --host node-a --port 7432 --database NEWERDB -c \
    'SELECT id, region, note FROM accounts ORDER BY id;')"
for note in batch-1-on-a batch-2-on-a batch-3-on-a batch-4-on-a batch-5-on-a batch-6-on-a; do
    assert_contains "$QUERY_A" "$note" "node A committed-batch query"
done
QUERY_A_INDEX_PLAN="$(run_cli sql --host node-a --port 7432 --database NEWERDB -c \
    "EXPLAIN SELECT id, note FROM accounts WHERE region = 'west';")"
assert_contains "$QUERY_A_INDEX_PLAN" "SecondaryIndexLookup" \
    "node A physical-index explain plan"
QUERY_A_INDEX="$(run_cli sql --host node-a --port 7432 --database NEWERDB -c \
    "SELECT id, note FROM accounts WHERE region = 'west' ORDER BY id;")"
for note in batch-1-on-a batch-2-on-a; do
    assert_contains "$QUERY_A_INDEX" "$note" "node A indexed equality query"
done
log "node A query confirmed all committed batches"

log "admin compact must fail closed while node A holds the lease"
set +e
COMPACT_WHILE_ACTIVE="$(run_cli admin compact --backend s3 --root "$ROOT_PREFIX" --bucket "$BUCKET" \
    --endpoint http://minio:9000 2>&1)"
COMPACT_WHILE_ACTIVE_STATUS=$?
set -e
if [[ "$COMPACT_WHILE_ACTIVE_STATUS" -eq 0 ]]; then
    printf '%s\n' "$COMPACT_WHILE_ACTIVE"
    die "admin compact succeeded while node A held the lease"
fi
log "admin compact refused the active lease (exit=$COMPACT_WHILE_ACTIVE_STATUS)"
printf '%s\n' "$COMPACT_WHILE_ACTIVE"
assert_contains "$COMPACT_WHILE_ACTIVE" "57P03" "active compact lease rejection"
assert_contains "$COMPACT_WHILE_ACTIVE" "node is not the current lease holder" \
    "active compact lease rejection"

log "starting node B before the lease expires; it must not become ready"
start_node "$NODE_B" node-b "$B_CONFIG" "$B_SCRATCH" "$SQL_B_PORT" "$METRICS_B_PORT"
sleep 3
if curl -fsS "http://127.0.0.1:${METRICS_B_PORT}/readyz" >/dev/null 2>&1; then
    die "node B became ready while node A still held the lease"
fi
wait_exited_nonzero "$NODE_B"
docker rm "$NODE_B" >/dev/null

log "forcing node A down and removing its container plus disposable scratch"
docker kill "$NODE_A" >/dev/null
docker rm -f "$NODE_A" >/dev/null
rm -rf -- "$A_SCRATCH"
[[ ! -e "$A_SCRATCH" ]] || die "node A scratch directory still exists"

log "waiting ${LEASE_WAIT_SECONDS}s for the 30s lease and 5s clock-skew window"
sleep "$LEASE_WAIT_SECONDS"

MINIO_STATE="$(docker inspect -f '{{.State.Status}}' "$MINIO_NAME" 2>/dev/null || true)"
log "MinIO state before post-expiry compact: ${MINIO_STATE:-unknown}"
run_mc ready local >/dev/null || die "MinIO was not ready before post-expiry compact"

log "admin compact with the post-expiry holder; its lease-renewal task protects the checkpoint"
set +e
COMPACT_AFTER_EXPIRY="$(run_cli admin compact --backend s3 --root "$ROOT_PREFIX" --bucket "$BUCKET" \
    --endpoint http://minio:9000 2>&1)"
COMPACT_AFTER_EXPIRY_STATUS=$?
set -e
printf '%s\n' "$COMPACT_AFTER_EXPIRY"
[[ "$COMPACT_AFTER_EXPIRY_STATUS" -eq 0 ]] || die \
    "post-expiry admin compact failed (exit=$COMPACT_AFTER_EXPIRY_STATUS)"
assert_contains "$COMPACT_AFTER_EXPIRY" "compaction checkpoint completed" \
    "post-expiry admin compact"
COMPACTION_OBJECTS="$(run_mc ls --recursive "local/$BUCKET/$ROOT_PREFIX" 2>/dev/null || true)"
assert_contains "$COMPACTION_OBJECTS" "_system/manifests/" "system checkpoint manifest object"
assert_contains "$COMPACTION_OBJECTS" "_system/sst/" "system checkpoint SST object"
assert_matches "$COMPACTION_OBJECTS" "databases/[^[:space:]]+/manifests/" \
    "database checkpoint manifest object"
assert_matches "$COMPACTION_OBJECTS" "databases/[^[:space:]]+/sst/" \
    "database checkpoint SST object"

log "waiting ${LEASE_WAIT_SECONDS}s for the compact command's lease to expire before fresh node B"
sleep "$LEASE_WAIT_SECONDS"

log "removing node B's pre-switch local state before the fresh recovery"
rm -rf -- "$B_SCRATCH"
mkdir -p "$B_SCRATCH"
[[ -z "$(find "$B_SCRATCH" -mindepth 1 -print -quit)" ]] || die "node B scratch was not empty"

log "starting a fresh node B with empty local state"
start_node "$NODE_B" node-b "$B_CONFIG" "$B_SCRATCH" "$SQL_B_PORT" "$METRICS_B_PORT"
wait_ready "$METRICS_B_PORT" node-b

QUERY_B="$(run_cli sql --host node-b --port 7432 --database NEWERDB -c \
    'SELECT id, region, note FROM accounts ORDER BY id;')"
for note in batch-1-on-a batch-2-on-a batch-3-on-a batch-4-on-a batch-5-on-a batch-6-on-a; do
    assert_contains "$QUERY_B" "$note" "node B recovery query"
done
log "node B recovered all node A batches from MinIO"

QUERY_B_INDEX_PLAN="$(run_cli sql --host node-b --port 7432 --database NEWERDB -c \
    "EXPLAIN SELECT id, note FROM accounts WHERE region = 'west';")"
assert_contains "$QUERY_B_INDEX_PLAN" "SecondaryIndexLookup" \
    "fresh node B physical-index explain plan"
QUERY_B_INDEX="$(run_cli sql --host node-b --port 7432 --database NEWERDB -c \
    "SELECT id, note FROM accounts WHERE region = 'west' ORDER BY id;")"
for note in batch-1-on-a batch-2-on-a; do
    assert_contains "$QUERY_B_INDEX" "$note" "fresh node B indexed equality query"
done

log "updating all rows through the indexed predicate on fresh node B"
run_cli sql --host node-b --port 7432 --database NEWERDB -c \
    "UPDATE accounts SET region = 'moved', note = 'moved-on-b' WHERE region = 'west';" >/dev/null
QUERY_B_OLD_KEY="$(run_cli sql --host node-b --port 7432 --database NEWERDB -c \
    "SELECT id, note FROM accounts WHERE region = 'west' ORDER BY id;")"
assert_not_contains "$QUERY_B_OLD_KEY" "batch-1-on-a" \
    "updated index key must not retain the first old row"
assert_not_contains "$QUERY_B_OLD_KEY" "batch-2-on-a" \
    "updated index key must not retain the second old row"
QUERY_B_MOVED="$(run_cli sql --host node-b --port 7432 --database NEWERDB -c \
    "SELECT id, note FROM accounts WHERE region = 'moved' ORDER BY id;")"
assert_contains "$QUERY_B_MOVED" "moved-on-b" \
    "updated index key must expose moved rows"

log "deleting all rows through a second indexed predicate on fresh node B"
run_cli sql --host node-b --port 7432 --database NEWERDB -c \
    "DELETE FROM accounts WHERE region = 'east';" >/dev/null
QUERY_B_DELETED_KEY="$(run_cli sql --host node-b --port 7432 --database NEWERDB -c \
    "SELECT id, note FROM accounts WHERE region = 'east' ORDER BY id;")"
assert_not_contains "$QUERY_B_DELETED_KEY" "batch-3-on-a" \
    "deleted index key must not retain the first deleted row"
assert_not_contains "$QUERY_B_DELETED_KEY" "batch-5-on-a" \
    "deleted index key must not retain the second deleted row"

run_cli sql --host node-b --port 7432 --database NEWERDB -c \
    "INSERT INTO accounts (id, region, note) VALUES (7, 'west', 'continued-on-b');" >/dev/null
QUERY_B_CONTINUED="$(run_cli sql --host node-b --port 7432 --database NEWERDB -c \
    'SELECT id, region, note FROM accounts ORDER BY id;')"
assert_contains "$QUERY_B_CONTINUED" "continued-on-b" "node B continued-write query"
for note in moved-on-b batch-4-on-a batch-6-on-a; do
    assert_contains "$QUERY_B_CONTINUED" "$note" "node B retained-row query"
done
for note in batch-3-on-a batch-5-on-a; do
    assert_not_contains "$QUERY_B_CONTINUED" "$note" "node B deleted-row query"
done

log "admin check after fresh node B recovery and indexed mutations"
ADMIN_CHECK_B="$(run_cli admin check --backend s3 --root "$ROOT_PREFIX" --bucket "$BUCKET" \
    --endpoint http://minio:9000 2>&1)"
printf '%s\n' "$ADMIN_CHECK_B"
assert_contains "$ADMIN_CHECK_B" "ok instance=" "post-recovery admin check"

OBJECTS="$(run_mc ls --recursive "local/$BUCKET/$ROOT_PREFIX" 2>/dev/null || true)"
assert_contains "$OBJECTS" "_system/" "MinIO system-object evidence"
assert_contains "$OBJECTS" "databases/" "MinIO database-object evidence"
assert_contains "$OBJECTS" "_system/manifests/" "MinIO system manifest evidence"
assert_contains "$OBJECTS" "_system/sst/" "MinIO system SST evidence"
assert_matches "$OBJECTS" "databases/[^[:space:]]+/manifests/" \
    "MinIO database manifest evidence"
assert_matches "$OBJECTS" "databases/[^[:space:]]+/sst/" \
    "MinIO database SST evidence"

log "PASS: active compact failed closed; post-expiry compact created system/database checkpoint objects; fresh node B used a physical index, updated/deleted by indexed predicates without resurrection, and continued writing"
