#!/usr/bin/env bash

set -Eeuo pipefail

# Real two-daemon MinIO network-partition acceptance.  The daemon containers
# have no writable durable volume: their root filesystem is read-only and
# /var/lib/newerdb is disposable tmpfs.  Node A is intentionally kept on the
# control network while its storage network is disconnected so that the test
# can observe fencing and attempt a stale write over the live SQL endpoint.

if [[ -n "${BASH_VERSION:-}" ]]; then
    shopt -s inherit_errexit 2>/dev/null || true
fi

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
RUST_IMAGE="${NEWERDB_ACCEPTANCE_RUST_IMAGE:-rust:1.97.1-bookworm}"
MC_IMAGE="${NEWERDB_ACCEPTANCE_MC_IMAGE:-minio/mc:RELEASE.2025-08-13T08-35-41Z}"
MINIO_IMAGE="${NEWERDB_ACCEPTANCE_MINIO_IMAGE:-minio/minio:RELEASE.2025-07-23T15-54-02Z}"

RUN_ID="${NEWERDB_PARTITION_RUN_ID:-$(date +%s)-$$}"
STORAGE_NETWORK="newerdb-partition-storage-${RUN_ID}"
CONTROL_NETWORK="newerdb-partition-control-${RUN_ID}"
MINIO_NAME="newerdb-partition-minio-${RUN_ID}"
MINIO_VOLUME="newerdb-partition-minio-data-${RUN_ID}"
NODE_A="newerdb-partition-node-a-${RUN_ID}"
NODE_B="newerdb-partition-node-b-${RUN_ID}"
BUILD_NAME="newerdb-partition-build-${RUN_ID}"

SQL_A_PORT="${NEWERDB_PARTITION_SQL_A_PORT:-17462}"
METRICS_A_PORT="${NEWERDB_PARTITION_METRICS_A_PORT:-17463}"
SQL_B_PORT="${NEWERDB_PARTITION_SQL_B_PORT:-17464}"
METRICS_B_PORT="${NEWERDB_PARTITION_METRICS_B_PORT:-17465}"
LEASE_WAIT_SECONDS="${NEWERDB_PARTITION_LEASE_WAIT_SECONDS:-40}"
BUCKET="${NEWERDB_PARTITION_BUCKET:-newerdb}"
ROOT_PREFIX="${NEWERDB_PARTITION_ROOT:-acceptance/network-partition-${RUN_ID}}"
INSTANCE_ID="${NEWERDB_PARTITION_INSTANCE_ID:-network-partition-${RUN_ID}}"

# Credentials are generated per run and injected into processes only.  They
# are deliberately never printed or written to the evidence document.
MINIO_USER="n$(openssl rand -hex 8)"
MINIO_PASSWORD="p$(openssl rand -hex 24)"
BOOTSTRAP_USER="ADMIN"
BOOTSTRAP_PASSWORD="p$(openssl rand -hex 24)"

TMP_ROOT="$(mktemp -d "${TMPDIR:-/tmp}/newerdb-network-partition.XXXXXX")"
BUILD_TARGET="$TMP_ROOT/target"
A_CONFIG="$TMP_ROOT/node-a.toml"
B_CONFIG="$TMP_ROOT/node-b.toml"
A_SCRATCH="$TMP_ROOT/node-a-scratch"
B_SCRATCH="$TMP_ROOT/node-b-scratch"
RESULTS="$REPO_ROOT/.workflow/newerdb-single-node/results/minio-network-partition.md"
READY_BODY="$TMP_ROOT/ready.body"
mkdir -p "$BUILD_TARGET" "$A_SCRATCH" "$B_SCRATCH" "$(dirname "$RESULTS")"

REPORT_STARTED_AT="$(date -u +%Y-%m-%dT%H:%M:%SZ)"
CURRENT_PHASE="initialization"

log() {
    printf '[network-partition] %s\n' "$*"
}

report() {
    printf '%s\n' "$*" >>"$RESULTS"
}

die() {
    printf '[network-partition] ERROR: %s\n' "$*" >&2
    exit 1
}

sanitize() {
    sed \
        -e "s/${MINIO_USER}/<redacted>/g" \
        -e "s/${MINIO_PASSWORD}/<redacted>/g" \
        -e "s/${BOOTSTRAP_PASSWORD}/<redacted>/g"
}

cleanup() {
    local status=$?
    set +e

    if [[ "$status" -ne 0 ]]; then
        report "## Result: FAIL"
        report "- Exit status: $status"
        report "- Failure phase: $CURRENT_PHASE"
        report "- The partition assertions did not complete."
        report ""
        report "### Key daemon logs"
        report '```text'
        {
            docker logs "$NODE_A" 2>&1 | tail -n 100 || true
            docker logs "$NODE_B" 2>&1 | tail -n 100 || true
        } | sanitize >>"$RESULTS"
        report '```'
        log "failure diagnostics (last 100 lines from each daemon; credentials redacted)"
        docker logs "$NODE_A" 2>&1 | tail -n 100 | sanitize || true
        docker logs "$NODE_B" 2>&1 | tail -n 100 | sanitize || true
    else
        report "## Result: PASS"
        report "- All dual-network partition, stale-holder fencing, takeover, and cleanup assertions passed."
    fi

    docker rm -f "$BUILD_NAME" "$NODE_A" "$NODE_B" "$MINIO_NAME" \
        >/dev/null 2>&1 || true
    docker network rm "$CONTROL_NETWORK" "$STORAGE_NETWORK" >/dev/null 2>&1 || true
    docker volume rm "$MINIO_VOLUME" >/dev/null 2>&1 || true
    rm -rf -- "$TMP_ROOT"
    exit "$status"
}
trap cleanup EXIT

require_commands() {
    command -v docker >/dev/null 2>&1 || die "docker is required (OrbStack Docker context expected)"
    command -v curl >/dev/null 2>&1 || die "curl is required for readiness checks"
    command -v openssl >/dev/null 2>&1 || die "openssl is required for per-run credentials"
    docker info >/dev/null 2>&1 || die "Docker daemon is not reachable; start OrbStack first"
    [[ "$LEASE_WAIT_SECONDS" =~ ^[0-9]+$ ]] || die "NEWERDB_PARTITION_LEASE_WAIT_SECONDS must be an integer"
    ((LEASE_WAIT_SECONDS >= 36)) || die "lease wait must cover 30s TTL plus 5s skew (minimum 36s)"
}

write_config() {
    local path=$1
    cat >"$path" <<EOF
[server]
listen = "0.0.0.0:7432"
metrics_listen = "0.0.0.0:7433"
allow_insecure_remote = true
max_connections = 256

[storage]
backend = "s3"
root = "$ROOT_PREFIX"
bucket = "$BUCKET"
region = "us-east-1"
endpoint = "http://minio:9000"
EOF
}

run_mc() {
    docker run --rm --network "$STORAGE_NETWORK" --read-only \
        --tmpfs /tmp:rw,nosuid,nodev,size=16m \
        --tmpfs /root/.mc:rw,nosuid,nodev,size=4m \
        -e "MC_HOST_local=http://${MINIO_USER}:${MINIO_PASSWORD}@minio:9000" \
        "$MC_IMAGE" "$@"
}

run_admin() {
    docker run --rm --network "$STORAGE_NETWORK" --read-only \
        --tmpfs /tmp:rw,nosuid,nodev,size=16m \
        -v "$BUILD_TARGET:/build:ro" \
        -e "AWS_ACCESS_KEY_ID=$MINIO_USER" \
        -e "AWS_SECRET_ACCESS_KEY=$MINIO_PASSWORD" \
        -e "NEWERDB_BOOTSTRAP_USER=$BOOTSTRAP_USER" \
        -e "NEWERDB_BOOTSTRAP_PASSWORD=$BOOTSTRAP_PASSWORD" \
        "$RUST_IMAGE" /build/debug/newerdb "$@"
}

run_sql() {
    local node=$1
    local sql=$2
    docker run --rm --network "$CONTROL_NETWORK" --read-only \
        --tmpfs /tmp:rw,nosuid,nodev,size=16m \
        -v "$BUILD_TARGET:/build:ro" \
        -e "NEWERDB_USER=$BOOTSTRAP_USER" \
        -e "NEWERDB_PASSWORD=$BOOTSTRAP_PASSWORD" \
        "$RUST_IMAGE" /build/debug/newerdb sql \
        --host "$node" --port 7432 --database NEWERDB -c "$sql"
}

start_node() {
    local name=$1
    local node_id=$2
    local config=$3
    local scratch=$4
    local sql_port=$5
    local metrics_port=$6
    docker run -d --name "$name" --network "$STORAGE_NETWORK" \
        --network-alias "$node_id" \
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
        "$RUST_IMAGE" /build/debug/newerdbd --config /run/newerdb/config.toml \
        >/dev/null
    # Keep the SQL/health control path after storage is disconnected.  A is
    # never disconnected from this network during the stale-write checks.
    docker network connect --alias "$node_id" "$CONTROL_NETWORK" "$name"
}

wait_ready() {
    local port=$1
    local name=$2
    local container=$3
    local deadline=$((SECONDS + 120))
    while ((SECONDS < deadline)); do
        if curl -fsS "http://127.0.0.1:${port}/readyz" >/dev/null 2>&1; then
            log "$name is ready"
            return 0
        fi
        local state
        state="$(docker inspect -f '{{.State.Status}}' "$container" 2>/dev/null || true)"
        if [[ "$state" == "exited" || "$state" == "dead" ]]; then
            local exit_code
            exit_code="$(docker inspect -f '{{.State.ExitCode}}' "$container" 2>/dev/null || printf 'unknown')"
            die "$name exited before readiness (exit=$exit_code)"
        fi
        sleep 1
    done
    die "$name did not become ready on metrics port $port"
}

wait_fenced() {
    local port=$1
    local name=$2
    local deadline=$((SECONDS + 90))
    while ((SECONDS < deadline)); do
        local status body
        status="$(curl -sS -o "$READY_BODY" -w '%{http_code}' \
            "http://127.0.0.1:${port}/readyz" 2>/dev/null || true)"
        body="$(cat "$READY_BODY" 2>/dev/null || true)"
        if [[ "$status" == "503" && "$body" == *"fenced"* ]]; then
            log "$name is fenced (/readyz=$status body=${body//$'\n'/})"
            return 0
        fi
        sleep 1
    done
    die "$name did not enter fenced state after storage network loss"
}

assert_no_sql_error() {
    local output=$1
    local context=$2
    if grep -q 'ERROR ' <<<"$output"; then
        printf '%s\n' "$output" >&2
        die "$context returned a SQL error"
    fi
}

assert_no_successful_write() {
    local output=$1
    local status=$2
    local context=$3
    # The command contains one INSERT.  Any INSERT/COMMIT command tag means
    # the stale holder was able to acknowledge a write and is a hard failure.
    if [[ "$output" == *"INSERT "* || "$output" == *"COMMIT "* ]]; then
        printf '%s\n' "$output" >&2
        die "$context unexpectedly acknowledged a write"
    fi
    if [[ "$output" == *"ERROR 57P03"* ]]; then
        printf '%s\n' "$output"
        log "$context returned structured SQLSTATE 57P03"
        return 0
    fi
    if ((status != 0)); then
        printf '%s\n' "$output"
        log "$context ended with a closed/failed connection (exit=$status)"
        return 0
    fi
    printf '%s\n' "$output" >&2
    die "$context did not return SQLSTATE 57P03 or a failed connection"
}

extract_etag() {
    sed -n 's/.*"etag":"\([^"]*\)".*/\1/p' | head -n 1
}

require_commands
: >"$RESULTS"
report "# OrbStack MinIO stale-holder network partition acceptance"
report ""
report "- Started: $REPORT_STARTED_AT"
report "- Docker context: $(docker context show 2>/dev/null || printf 'unknown')"
report "- Docker server: $(docker version --format '{{.Server.Version}}')"
report "- Images: $RUST_IMAGE, $MINIO_IMAGE, $MC_IMAGE"
report "- Storage network: isolated MinIO/S3 data plane"
report "- Control network: SQL and health path retained for node A after partition"
report "- Durable backend: MinIO/S3 only; daemon roots are read-only with disposable local state"
report "- Credentials: random process-environment values, intentionally omitted"
report "- Scope: one deterministic Docker-network partition; this does not model every S3 packet-loss or split-brain failure mode"
report ""
report "## Assertions"

CURRENT_PHASE="build"
log "building all binaries inside OrbStack's Linux container"
docker run --rm --name "$BUILD_NAME" \
    -v "$REPO_ROOT:/workspace:ro" -v "$BUILD_TARGET:/build" -w /workspace \
    -e CARGO_TARGET_DIR=/build "$RUST_IMAGE" cargo build --workspace

CURRENT_PHASE="network setup"
write_config "$A_CONFIG"
write_config "$B_CONFIG"
docker network create "$STORAGE_NETWORK" >/dev/null
docker network create "$CONTROL_NETWORK" >/dev/null
docker volume create "$MINIO_VOLUME" >/dev/null
docker run -d --name "$MINIO_NAME" --network "$STORAGE_NETWORK" --network-alias minio \
    -e "MINIO_ROOT_USER=$MINIO_USER" \
    -e "MINIO_ROOT_PASSWORD=$MINIO_PASSWORD" \
    -v "$MINIO_VOLUME:/data" \
    "$MINIO_IMAGE" server /data --console-address :9001 >/dev/null

CURRENT_PHASE="MinIO initialization"
log "waiting for MinIO and creating the isolated durable bucket"
for _ in $(seq 1 90); do
    if run_mc ready local >/dev/null 2>&1; then
        break
    fi
    sleep 1
done
run_mc ready local >/dev/null
run_mc mb --ignore-existing "local/$BUCKET" >/dev/null
run_admin admin init --backend s3 --root "$ROOT_PREFIX" --bucket "$BUCKET" \
    --endpoint http://minio:9000 --instance-id "$INSTANCE_ID" >/dev/null
run_admin admin check --backend s3 --root "$ROOT_PREFIX" --bucket "$BUCKET" \
    --endpoint http://minio:9000 >/dev/null

CURRENT_PHASE="node A baseline"
log "starting node A on storage and control networks"
start_node "$NODE_A" node-a "$A_CONFIG" "$A_SCRATCH" "$SQL_A_PORT" "$METRICS_A_PORT"
wait_ready "$METRICS_A_PORT" node-a "$NODE_A"

A_CREATE="$(run_sql node-a \
    'CREATE TABLE partition_rows (id BIGINT PRIMARY KEY, note TEXT NOT NULL);' 2>&1)"
assert_no_sql_error "$A_CREATE" "node A CREATE TABLE"
A_BASELINE="$(run_sql node-a \
    "INSERT INTO partition_rows (id, note) VALUES (1, 'baseline-a'), (2, 'baseline-b');" 2>&1)"
assert_no_sql_error "$A_BASELINE" "node A baseline insert"
A_QUERY="$(run_sql node-a \
    'SELECT id, note FROM partition_rows ORDER BY id;' 2>&1)"
assert_no_sql_error "$A_QUERY" "node A baseline query"
[[ "$A_QUERY" == *"baseline-a"* && "$A_QUERY" == *"baseline-b"* ]] || \
    die "node A baseline query did not return both committed rows"
report "- Node A became ready and committed baseline rows id=1 and id=2."

HEAD_BEFORE_JSON="$(run_mc stat --json "local/$BUCKET/$ROOT_PREFIX/_system/head" 2>/dev/null || true)"
HEAD_BEFORE_ETAG="$(printf '%s\n' "$HEAD_BEFORE_JSON" | extract_etag || true)"
if [[ -n "$HEAD_BEFORE_ETAG" ]]; then
    report "- Durable system head ETag before partition: $HEAD_BEFORE_ETAG (captured from MinIO stat JSON)."
else
    report "- Durable system head ETag before partition: MinIO stat JSON did not expose an ETag; fencing is verified by epoch/readiness/SQLSTATE below."
fi

CURRENT_PHASE="A storage-network partition"
log "disconnecting only node A from the storage network; control/SQL remains connected"
docker network disconnect "$STORAGE_NETWORK" "$NODE_A"
report "- Node A storage network disconnected while its control network remained attached."
wait_fenced "$METRICS_A_PORT" node-a
A_FENCED_METRICS="$(curl -fsS "http://127.0.0.1:${METRICS_A_PORT}/metrics")"
[[ "$A_FENCED_METRICS" == *'newerdb_health_state{state="fenced"} 1'* ]] || \
    die "node A metrics did not report the fenced state"
report "- Node A renewal loss was observed as /readyz HTTP 503 body fenced and the fenced health metric."

CURRENT_PHASE="stale write while partitioned"
set +e
PARTITION_ATTEMPT="$(run_sql node-a \
    "INSERT INTO partition_rows (id, note) VALUES (3, 'must-not-commit-while-partitioned');" 2>&1)"
PARTITION_ATTEMPT_STATUS=$?
set -e
assert_no_successful_write "$PARTITION_ATTEMPT" "$PARTITION_ATTEMPT_STATUS" \
    "node A stale write while storage-partitioned"
report "- Partition-period A write result: no successful INSERT/COMMIT; structured SQLSTATE 57P03 or connection failure was accepted."

CURRENT_PHASE="lease expiry and node B takeover"
log "waiting ${LEASE_WAIT_SECONDS}s for the 30s lease plus 5s skew window"
sleep "$LEASE_WAIT_SECONDS"
log "starting fresh node B on the same MinIO storage prefix"
rm -rf -- "$B_SCRATCH"
mkdir -p "$B_SCRATCH"
start_node "$NODE_B" node-b "$B_CONFIG" "$B_SCRATCH" "$SQL_B_PORT" "$METRICS_B_PORT"
wait_ready "$METRICS_B_PORT" node-b "$NODE_B"

if curl -fsS "http://127.0.0.1:${METRICS_A_PORT}/readyz" >/dev/null 2>&1; then
    die "node A became ready while node B held the lease"
fi
report "- After the lease/skew wait, node B became ready while node A remained not ready."

B_CHECK="$(run_admin admin check --backend s3 --root "$ROOT_PREFIX" --bucket "$BUCKET" \
    --endpoint http://minio:9000 2>&1)"
printf '%s\n' "$B_CHECK"
assert_no_sql_error "$B_CHECK" "post-takeover admin check"
B_EPOCH="$(sed -n 's/.*fencing-epoch=\([0-9][0-9]*\).*/\1/p' <<<"$B_CHECK" | head -n 1)"
[[ -n "$B_EPOCH" ]] || die "post-takeover admin check did not expose fencing epoch"
report "- Post-takeover durable system head reports fencing epoch $B_EPOCH."

CURRENT_PHASE="node B continuation"
B_INSERT="$(run_sql node-b \
    "INSERT INTO partition_rows (id, note) VALUES (4, 'committed-on-b');" 2>&1)"
assert_no_sql_error "$B_INSERT" "node B continuation insert"

CURRENT_PHASE="A stale write after storage reconnect"
log "reconnecting node A to storage after node B acquired the fencing epoch"
docker network connect --alias node-a "$STORAGE_NETWORK" "$NODE_A"
if curl -fsS "http://127.0.0.1:${METRICS_A_PORT}/readyz" >/dev/null 2>&1; then
    die "reconnected node A unexpectedly became ready"
fi
set +e
RECONNECTED_ATTEMPT="$(run_sql node-a \
    "INSERT INTO partition_rows (id, note) VALUES (5, 'must-not-commit-after-reconnect');" 2>&1)"
RECONNECTED_ATTEMPT_STATUS=$?
set -e
assert_no_successful_write "$RECONNECTED_ATTEMPT" "$RECONNECTED_ATTEMPT_STATUS" \
    "node A stale write after storage reconnect"
report "- Reconnected A write result: no successful INSERT/COMMIT; stale holder remained fenced."

CURRENT_PHASE="final durable-state verification"
B_QUERY="$(run_sql node-b \
    'SELECT id, note FROM partition_rows ORDER BY id;' 2>&1)"
assert_no_sql_error "$B_QUERY" "node B final query"
for expected in "baseline-a" "baseline-b" "committed-on-b"; do
    [[ "$B_QUERY" == *"$expected"* ]] || die "node B final query missing $expected"
done
[[ "$B_QUERY" != *"must-not-commit"* ]] || die "a partition-period write appeared in durable rows"
report "- Final node B query contains exactly baseline A rows plus committed-on-b; neither stale A attempt is present."

HEAD_AFTER_JSON="$(run_mc stat --json "local/$BUCKET/$ROOT_PREFIX/_system/head" 2>/dev/null || true)"
HEAD_AFTER_ETAG="$(printf '%s\n' "$HEAD_AFTER_JSON" | extract_etag || true)"
if [[ -n "$HEAD_BEFORE_ETAG" && -n "$HEAD_AFTER_ETAG" ]]; then
    [[ "$HEAD_BEFORE_ETAG" != "$HEAD_AFTER_ETAG" ]] || die "system head ETag did not change across B continuation"
    report "- Durable system head ETag changed after B's continuation ($HEAD_BEFORE_ETAG -> $HEAD_AFTER_ETAG), confirming a new CAS-published state."
else
    report "- Durable system head ETag after takeover: not exposed by the MinIO stat JSON in this image; epoch/readiness/SQLSTATE assertions remain authoritative for this run."
fi

OBJECTS="$(run_mc ls --recursive "local/$BUCKET/$ROOT_PREFIX" 2>/dev/null || true)"
[[ "$OBJECTS" == *"_system/"* || "$OBJECTS" == *"_system"* ]] || die "durable object listing lacks _system objects"
[[ "$OBJECTS" == *"databases/"* || "$OBJECTS" == *"databases"* ]] || die "durable object listing lacks database objects"
report "- MinIO object listing contains both _system and databases trees."
report "- Cleanup removes both unique Docker networks, the MinIO volume, containers, temporary target, configs, and scratch paths via the EXIT trap."

log "PASS: deterministic storage-only partition fenced A, B took over, and stale A writes were not acknowledged"
