#!/usr/bin/env bash

set -Eeuo pipefail

if [[ -n "${BASH_VERSION:-}" ]]; then
    shopt -s inherit_errexit 2>/dev/null || true
fi

# Focused H-006 acceptance for instance snapshot markers and restore.  This is
# intentionally a small real-MinIO handoff; it is not the 1 TiB/60-second
# takeover gate or a scale/performance/soak run.

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
RUST_IMAGE="${NEWERDB_ACCEPTANCE_RUST_IMAGE:-rust:1.97.1-bookworm}"
MC_IMAGE="${NEWERDB_ACCEPTANCE_MC_IMAGE:-minio/mc:RELEASE.2025-08-13T08-35-41Z}"
MINIO_IMAGE="${NEWERDB_ACCEPTANCE_MINIO_IMAGE:-minio/minio:RELEASE.2025-07-23T15-54-02Z}"

RUN_ID="${NEWERDB_SNAPSHOT_RUN_ID:-$(date +%s)-$$}"
NETWORK="newerdb-snapshot-restore-${RUN_ID}"
MINIO_NAME="newerdb-snapshot-restore-minio-${RUN_ID}"
MINIO_VOLUME="newerdb-snapshot-restore-minio-data-${RUN_ID}"
SOURCE_NODE_INITIAL="newerdb-snapshot-source-initial-${RUN_ID}"
SOURCE_NODE_WRITE="newerdb-snapshot-source-write-${RUN_ID}"
SOURCE_NODE_VERIFY="newerdb-snapshot-source-verify-${RUN_ID}"
TARGET_NODE="newerdb-snapshot-target-${RUN_ID}"
BUILD_CONTAINER="newerdb-snapshot-restore-build-${RUN_ID}"

SOURCE_SQL_PORT="${NEWERDB_SNAPSHOT_SOURCE_SQL_PORT:-17532}"
SOURCE_METRICS_PORT="${NEWERDB_SNAPSHOT_SOURCE_METRICS_PORT:-17533}"
SOURCE_WRITE_SQL_PORT="${NEWERDB_SNAPSHOT_SOURCE_WRITE_SQL_PORT:-17534}"
SOURCE_WRITE_METRICS_PORT="${NEWERDB_SNAPSHOT_SOURCE_WRITE_METRICS_PORT:-17535}"
SOURCE_VERIFY_SQL_PORT="${NEWERDB_SNAPSHOT_SOURCE_VERIFY_SQL_PORT:-17536}"
SOURCE_VERIFY_METRICS_PORT="${NEWERDB_SNAPSHOT_SOURCE_VERIFY_METRICS_PORT:-17537}"
TARGET_SQL_PORT="${NEWERDB_SNAPSHOT_TARGET_SQL_PORT:-17538}"
TARGET_METRICS_PORT="${NEWERDB_SNAPSHOT_TARGET_METRICS_PORT:-17539}"
LEASE_WAIT_SECONDS="${NEWERDB_SNAPSHOT_LEASE_WAIT_SECONDS:-40}"

BUCKET="${NEWERDB_SNAPSHOT_BUCKET:-newerdb}"
SOURCE_ROOT="${NEWERDB_SNAPSHOT_SOURCE_ROOT:-acceptance/minio-snapshot-restore-${RUN_ID}/source}"
TARGET_ROOT="${NEWERDB_SNAPSHOT_TARGET_ROOT:-acceptance/minio-snapshot-restore-${RUN_ID}/target}"
INSTANCE_ID="${NEWERDB_SNAPSHOT_INSTANCE_ID:-snapshot-restore-${RUN_ID}}"
BOOTSTRAP_USER="${NEWERDB_SNAPSHOT_USER:-ADMIN}"

MINIO_USER="n$(openssl rand -hex 8)"
MINIO_PASSWORD="p$(openssl rand -hex 24)"
BOOTSTRAP_PASSWORD="p$(openssl rand -hex 24)"

TABLE_SUFFIX="${RUN_ID//[^a-zA-Z0-9_]/_}"
TABLE="snapshot_rows_${TABLE_SUFFIX}"

TMP_ROOT="$(mktemp -d "${TMPDIR:-/tmp}/newerdb-snapshot-restore.XXXXXX")"
BUILD_TARGET="$TMP_ROOT/target"
SOURCE_CONFIG="$TMP_ROOT/source.toml"
TARGET_CONFIG="$TMP_ROOT/target.toml"
ARTIFACT_DIR="${NEWERDB_SNAPSHOT_ARTIFACT_DIR:-$TMP_ROOT/artifacts}"
RESULTS="${NEWERDB_SNAPSHOT_RESULTS:-$REPO_ROOT/.workflow/newerdb-single-node/results/minio-snapshot-restore.md}"
BUILD_LOG="$ARTIFACT_DIR/build.log"
mkdir -p "$BUILD_TARGET" "$ARTIFACT_DIR" "$(dirname "$RESULTS")"

CARGO_HOME_DIR="${NEWERDB_SNAPSHOT_CARGO_HOME:-}"
if [[ -n "$CARGO_HOME_DIR" ]]; then
    mkdir -p "$CARGO_HOME_DIR"
fi

CURRENT_PHASE="initialization"
STARTED_AT="$(date -u +%Y-%m-%dT%H:%M:%SZ)"
START_SECONDS=$SECONDS
SOURCE_READONLY="unknown"
SOURCE_WRITE_READONLY="unknown"
TARGET_READONLY="unknown"
SOURCE_VERIFY_READONLY="unknown"
SNAPSHOT_A_ID=""
SNAPSHOT_B_ID=""
SNAPSHOT_A_OUTPUT=""
SNAPSHOT_B_OUTPUT=""
SNAPSHOT_LIST_BEFORE=""
SNAPSHOT_LIST_AFTER=""
SNAPSHOT_LIST_BEFORE_COUNT=0
SNAPSHOT_LIST_AFTER_COUNT=0
MARKERS_BEFORE=""
MARKERS_AFTER=""
MARKERS_BEFORE_COUNT=0
MARKERS_AFTER_COUNT=0
PRUNE_OUTPUT=""
RESTORE_OUTPUT=""
COMPACT_OUTPUT=""
SOURCE_QUERY=""
SOURCE_WRITE_QUERY=""
TARGET_QUERY=""
SOURCE_VERIFY_QUERY=""
SOURCE_CHECK=""
TARGET_CHECK=""
ADMIN_INIT_OUTPUT=""
ADMIN_INIT_CHECK_OUTPUT=""
SOURCE_STOPPED_AT=""
LEASE_WAIT_COMPLETED_AT=""
LEASE_WAIT_ELAPSED_SECONDS=0
COMPACT_STARTED_AT=""
FAILURE_REASON=""

log() {
    printf '[minio-snapshot-restore] %s\n' "$*"
}

report() {
    printf '%s\n' "$*" >>"$RESULTS"
}

report_diagnostic_output() {
    local label=$1
    local output=$2
    if [[ -n "$output" ]]; then
        report "#### $label"
        report '```text'
        printf '%s\n' "$output" | sanitize >>"$RESULTS"
        report '```'
    fi
}

die() {
    FAILURE_REASON="$*"
    printf '[minio-snapshot-restore] ERROR: phase=%s %s\n' "$CURRENT_PHASE" "$*" >&2
    exit 1
}

sanitize() {
    sed \
        -e "s/${MINIO_USER}/<redacted-minio-user>/g" \
        -e "s/${MINIO_PASSWORD}/<redacted-minio-password>/g" \
        -e "s/${BOOTSTRAP_PASSWORD}/<redacted-bootstrap-password>/g"
}

cleanup() {
    local status=$?
    set +e

    local finished_at elapsed_seconds log_path name
    finished_at="$(date -u +%Y-%m-%dT%H:%M:%SZ)"
    elapsed_seconds=$((SECONDS - START_SECONDS))
    for name in "$SOURCE_NODE_VERIFY" "$TARGET_NODE" "$SOURCE_NODE_WRITE" "$SOURCE_NODE_INITIAL" "$MINIO_NAME" "$BUILD_CONTAINER"; do
        log_path="$TMP_ROOT/${name}.log"
        if docker inspect "$name" >/dev/null 2>&1; then
            docker logs "$name" >"$log_path" 2>&1 || true
        fi
    done

    docker rm -f \
        "$SOURCE_NODE_VERIFY" "$TARGET_NODE" "$SOURCE_NODE_WRITE" "$SOURCE_NODE_INITIAL" "$MINIO_NAME" "$BUILD_CONTAINER" \
        >/dev/null 2>&1 || true
    docker network rm "$NETWORK" >/dev/null 2>&1 || true
    docker volume rm "$MINIO_VOLUME" >/dev/null 2>&1 || true

    local remaining_containers="" remaining_networks="" remaining_volumes="" cleanup_ok=true
    for name in "$SOURCE_NODE_INITIAL" "$SOURCE_NODE_WRITE" "$SOURCE_NODE_VERIFY" "$TARGET_NODE" "$MINIO_NAME" "$BUILD_CONTAINER"; do
        if docker ps -a --format '{{.Names}}' | grep -Fx -- "$name" >/dev/null 2>&1; then
            remaining_containers+="${remaining_containers:+$'\n'}$name"
        fi
    done
    if docker network ls --format '{{.Name}}' | grep -Fx -- "$NETWORK" >/dev/null 2>&1; then
        remaining_networks="$NETWORK"
    fi
    if docker volume ls --format '{{.Name}}' | grep -Fx -- "$MINIO_VOLUME" >/dev/null 2>&1; then
        remaining_volumes="$MINIO_VOLUME"
    fi
    [[ -z "$remaining_containers" && -z "$remaining_networks" && -z "$remaining_volumes" ]] || cleanup_ok=false
    if [[ "$cleanup_ok" != true && "$status" -eq 0 ]]; then
        status=1
    fi

    : >"$RESULTS"
    report "# H-006 MinIO snapshot/restore acceptance"
    report ""
    report "- Run ID: \`$RUN_ID\`"
    report "- Docker context: \`$(docker context show 2>/dev/null || printf 'unknown')\`"
    report "- Docker server: \`$(docker version --format '{{.Server.Version}}' 2>/dev/null || printf 'unknown')\`"
    report "- Images: \`$RUST_IMAGE\`, \`$MINIO_IMAGE\`, \`$MC_IMAGE\`"
    report "- Build profile: \`release\` (workspace binaries built inside OrbStack)"
    report "- Started UTC: \`$STARTED_AT\`; finished UTC: \`$finished_at\`; elapsed seconds: \`$elapsed_seconds\`."
    report "- Evidence report: \`$RESULTS\`"
    report "- Lease timing: source stop completed UTC \`$SOURCE_STOPPED_AT\`; wait requested \`$LEASE_WAIT_SECONDS\` seconds; wait completed UTC \`$LEASE_WAIT_COMPLETED_AT\` after \`$LEASE_WAIT_ELAPSED_SECONDS\` seconds; compact started UTC \`$COMPACT_STARTED_AT\`."
    report "- Source prefix: \`$SOURCE_ROOT\`"
    report "- Target prefix: \`$TARGET_ROOT\`"
    report "- Scope: focused real-MinIO snapshot/restore handoff; not the 1 TiB/60-second gate, scale, performance, or soak acceptance."
    report ""

    if [[ "$status" -eq 0 ]]; then
        report "## Result: PASS"
        report ""
        report "- Source initial rootfs read-only: \`$SOURCE_READONLY\`; source write rootfs read-only: \`$SOURCE_WRITE_READONLY\`; target daemon rootfs read-only: \`$TARGET_READONLY\`; source isolation verifier rootfs read-only: \`$SOURCE_VERIFY_READONLY\`."
        report "- Durable checkpoint: source daemon was stopped safely, the lease/skew window was waited, and release \`admin compact\` completed before snapshot creation."
        report "- Snapshot A: \`$SNAPSHOT_A_ID\`; Snapshot B: \`$SNAPSHOT_B_ID\`."
        report "- Snapshot list before prune contained exactly two markers; \`keep_last=1,max_age_seconds=0\` deleted Snapshot A and retained Snapshot B."
        report "- Marker verification before prune: \`$MARKERS_BEFORE_COUNT\`; after prune: \`$MARKERS_AFTER_COUNT\`; old marker absent and retained marker present."
        report "- Restore output: \`$(printf '%s' "$RESTORE_OUTPUT" | sanitize)\`"
        report "- Target fresh recovery returned all snapshot rows, accepted a target-only write, and read it back."
        report "- Source verifier retained source rows and did not observe the target-only row; source/target object prefixes remained isolated."
        report ""
        report "### Phase completion"
        report ""
        report '`build` -> `minio` -> `admin-init` -> `source-write` -> `checkpoint` -> `snapshot-a` -> `snapshot-b-input` -> `snapshot-b` -> `prune` -> `restore` -> `target-recovery` -> `isolation` -> `complete`'
        report ""
        report "### Checkpoint and prune evidence"
        report ""
        report '```text'
        printf '%s\n' "$COMPACT_OUTPUT" "$PRUNE_OUTPUT" | sanitize >>"$RESULTS"
        report '```'
        report ""
        report "### Snapshot list after prune"
        report ""
        report '```text'
        printf '%s\n' "$SNAPSHOT_LIST_AFTER" | sanitize >>"$RESULTS"
        report '```'
        report ""
        report "### Snapshot marker listing"
        report ""
        report "#### Before prune"
        report '```text'
        printf '%s\n' "$MARKERS_BEFORE" | sanitize >>"$RESULTS"
        report '```'
        report ""
        report "#### After prune"
        report '```text'
        printf '%s\n' "$MARKERS_AFTER" | sanitize >>"$RESULTS"
        report '```'
        report ""
        report "### Source/target admin checks"
        report ""
        report '```text'
        printf 'source: %s\ntarget: %s\n' "$SOURCE_CHECK" "$TARGET_CHECK" | sanitize >>"$RESULTS"
        report '```'
        report ""
        report "### Target recovery query"
        report ""
        report '```text'
        printf '%s\n' "$TARGET_QUERY" | sanitize >>"$RESULTS"
        report '```'
    else
        report "## Result: FAIL"
        report ""
        report "- Failure phase: \`$CURRENT_PHASE\`"
        report "- Exit status: \`$status\`"
        report "- Snapshot/restore assertions did not complete."
        report ""
        report "### Failure diagnostics (credentials redacted)"
        report ""
        report "#### Failure reason"
        report '```text'
        printf '%s\n' "${FAILURE_REASON:-unhandled non-zero command}" | sanitize >>"$RESULTS"
        report '```'
        report_diagnostic_output "markers-before" "$MARKERS_BEFORE"
        report_diagnostic_output "markers-after" "$MARKERS_AFTER"
        for name in "$SOURCE_NODE_VERIFY" "$TARGET_NODE" "$SOURCE_NODE_WRITE" "$SOURCE_NODE_INITIAL" "$MINIO_NAME"; do
            log_path="$TMP_ROOT/${name}.log"
            if [[ -s "$log_path" ]]; then
                report "#### $name (tail)"
                report '```text'
                tail -n 80 "$log_path" | sanitize >>"$RESULTS"
                report '```'
            fi
        done
        if [[ -s "$BUILD_LOG" ]]; then
            report "#### build (tail)"
            report '```text'
            tail -n 120 "$BUILD_LOG" | sanitize >>"$RESULTS"
            report '```'
        fi
        report_diagnostic_output "admin-init" "$ADMIN_INIT_OUTPUT"
        report_diagnostic_output "admin-check" "$ADMIN_INIT_CHECK_OUTPUT"
        report_diagnostic_output "compact" "$COMPACT_OUTPUT"
        report_diagnostic_output "snapshot-a" "$SNAPSHOT_A_OUTPUT"
        report_diagnostic_output "snapshot-b" "$SNAPSHOT_B_OUTPUT"
        report_diagnostic_output "snapshot-list-before" "$SNAPSHOT_LIST_BEFORE"
        report_diagnostic_output "prune" "$PRUNE_OUTPUT"
        report_diagnostic_output "snapshot-list-after" "$SNAPSHOT_LIST_AFTER"
        report_diagnostic_output "restore" "$RESTORE_OUTPUT"
        report_diagnostic_output "target-check" "$TARGET_CHECK"
        report_diagnostic_output "source-check" "$SOURCE_CHECK"
    fi

    report ""
    report "## Cleanup"
    if [[ "$cleanup_ok" == true ]]; then
        report "- PASS: named source/target daemons, MinIO container, network, and volume were removed; no matching resources remain."
    else
        report "- FAIL: cleanup left matching resources."
        report "- Containers: \`$(printf '%s' "$remaining_containers" | sanitize)\`"
        report "- Networks: \`$(printf '%s' "$remaining_networks" | sanitize)\`"
        report "- Volumes: \`$(printf '%s' "$remaining_volumes" | sanitize)\`"
    fi

    rm -rf -- "$TMP_ROOT"
    exit "$status"
}
trap cleanup EXIT

stop_on_signal() {
    exit 130
}
trap stop_on_signal INT TERM

require_commands() {
    command -v docker >/dev/null 2>&1 || die "docker is required (OrbStack Docker context expected)"
    command -v curl >/dev/null 2>&1 || die "curl is required for readiness checks"
    command -v openssl >/dev/null 2>&1 || die "openssl is required for temporary credentials"
    command -v awk >/dev/null 2>&1 || die "awk is required for marker/count assertions"
    docker info >/dev/null 2>&1 || die "Docker daemon is not reachable; start OrbStack first"
    [[ "$LEASE_WAIT_SECONDS" =~ ^[0-9]+$ && "$LEASE_WAIT_SECONDS" -ge 36 ]] \
        || die "lease wait must be at least 36 seconds; default 40s includes scheduling margin"
}

write_config() {
    local path=$1
    local root=$2
    printf '%s\n' \
        '[server]' \
        'listen = "0.0.0.0:7432"' \
        'metrics_listen = "0.0.0.0:7433"' \
        'allow_insecure_remote = true' \
        'max_connections = 256' \
        '' \
        '[storage]' \
        'backend = "s3"' \
        "root = \"$root\"" \
        "bucket = \"$BUCKET\"" \
        'region = "us-east-1"' \
        'endpoint = "http://minio:9000"' \
        >"$path"
}

run_mc() {
    docker run --rm --network "$NETWORK" --read-only \
        --tmpfs /tmp:rw,nosuid,nodev,size=16m \
        --tmpfs /root/.mc:rw,nosuid,nodev,size=4m \
        -e "MC_HOST_local=http://${MINIO_USER}:${MINIO_PASSWORD}@minio:9000" \
        "$MC_IMAGE" "$@"
}

run_admin() {
    local root=$1
    shift
    docker run --rm --network "$NETWORK" --read-only \
        --tmpfs /tmp:rw,nosuid,nodev,size=16m \
        -v "$BUILD_TARGET:/build:ro" \
        -e "AWS_ACCESS_KEY_ID=$MINIO_USER" \
        -e "AWS_SECRET_ACCESS_KEY=$MINIO_PASSWORD" \
        "$RUST_IMAGE" /build/release/newerdb admin "$@" \
        --backend s3 --root "$root" --bucket "$BUCKET" --endpoint http://minio:9000
}

run_admin_retry() {
    local root=$1
    shift
    local attempt output diagnostics=""
    for attempt in 1 2 3 4 5; do
        if output="$(run_admin "$root" "$@" 2>&1)"; then
            printf '%s\n' "$output"
            return 0
        fi
        diagnostics+=$'attempt '
        diagnostics+="$attempt"
        diagnostics+=$':\n'
        diagnostics+="$output"
        diagnostics+=$'\n'
        if [[ "$attempt" -lt 5 ]]; then
            sleep 2
        else
            printf '%s' "$diagnostics" >&2
            return 1
        fi
    done
}

run_sql() {
    local node=$1
    shift
    docker run --rm --network "$NETWORK" --read-only \
        --tmpfs /tmp:rw,nosuid,nodev,size=16m \
        -v "$BUILD_TARGET:/build:ro" \
        -e "NEWERDB_USER=$BOOTSTRAP_USER" \
        -e "NEWERDB_PASSWORD=$BOOTSTRAP_PASSWORD" \
        "$RUST_IMAGE" /build/release/newerdb sql \
        --host "$node" --port 7432 --database NEWERDB "$@"
}

build_release() {
    if [[ -n "$CARGO_HOME_DIR" ]]; then
        docker run --rm --name "$BUILD_CONTAINER" \
            -v "$REPO_ROOT:/workspace:ro" -v "$BUILD_TARGET:/build" -w /workspace \
            -v "$CARGO_HOME_DIR:/cargo-home" \
            -e CARGO_HOME=/cargo-home -e CARGO_TARGET_DIR=/build -e RUSTUP_TOOLCHAIN=1.97.1 \
            "$RUST_IMAGE" cargo build --release --workspace
    else
        docker run --rm --name "$BUILD_CONTAINER" \
            -v "$REPO_ROOT:/workspace:ro" -v "$BUILD_TARGET:/build" -w /workspace \
            -e CARGO_TARGET_DIR=/build -e RUSTUP_TOOLCHAIN=1.97.1 \
            "$RUST_IMAGE" cargo build --release --workspace
    fi
}

start_node() {
    local name=$1
    local node_id=$2
    local config=$3
    local sql_port=$4
    local metrics_port=$5
    docker run -d --name "$name" --network "$NETWORK" --network-alias "$node_id" \
        -p "${sql_port}:7432" -p "${metrics_port}:7433" \
        --read-only \
        --tmpfs /tmp:rw,nosuid,nodev,size=64m \
        --tmpfs /var/lib/newerdb:rw,nosuid,nodev,size=128m \
        -v "$BUILD_TARGET:/build:ro" \
        -v "$config:/run/newerdb/config.toml:ro" \
        -e "AWS_ACCESS_KEY_ID=$MINIO_USER" \
        -e "AWS_SECRET_ACCESS_KEY=$MINIO_PASSWORD" \
        -e "NEWERDB_NODE_ID=$node_id" \
        -e "NEWERDB_BOOTSTRAP_USER=$BOOTSTRAP_USER" \
        -e "NEWERDB_BOOTSTRAP_PASSWORD=$BOOTSTRAP_PASSWORD" \
        "$RUST_IMAGE" /build/release/newerdbd --config /run/newerdb/config.toml >/dev/null
    sleep 2
}

wait_ready() {
    local name=$1
    local port=$2
    local container=$3
    local deadline=$((SECONDS + 120))
    while ((SECONDS < deadline)); do
        if curl -fsS "http://127.0.0.1:${port}/readyz" >/dev/null 2>&1; then
            log "$name is ready"
            return 0
        fi
        local state
        state="$(docker inspect -f '{{.State.Status}}' "$container" 2>/dev/null || true)"
        if [[ "$state" == exited || "$state" == dead ]]; then
            die "$name exited before readiness (state=$state)"
        fi
        sleep 1
    done
    die "$name did not become ready on metrics port $port"
}

stop_node() {
    local name=$1
    docker stop -t 10 "$name" >/dev/null 2>&1 || docker kill "$name" >/dev/null 2>&1 || true
    docker rm -f "$name" >/dev/null 2>&1 || true
}

assert_contains() {
    local haystack=$1
    local needle=$2
    local context=$3
    if [[ "$haystack" != *"$needle"* ]]; then
        printf '%s\n' "$haystack" >&2
        die "$context: expected '$needle'"
    fi
}

assert_not_contains() {
    local haystack=$1
    local needle=$2
    local context=$3
    if [[ "$haystack" == *"$needle"* ]]; then
        printf '%s\n' "$haystack" >&2
        die "$context: did not expect '$needle'"
    fi
}

require_commands
: >"$RESULTS"
write_config "$SOURCE_CONFIG" "$SOURCE_ROOT"
write_config "$TARGET_CONFIG" "$TARGET_ROOT"

CURRENT_PHASE="build"
log "building current release binaries inside OrbStack"
if ! build_release >"$BUILD_LOG" 2>&1; then
    tail -n 120 "$BUILD_LOG" >&2 || true
    die "release build failed; see sanitized report diagnostics"
fi

CURRENT_PHASE="minio"
log "creating disposable MinIO network and volume"
docker network create "$NETWORK" >/dev/null
docker volume create "$MINIO_VOLUME" >/dev/null
docker run -d --name "$MINIO_NAME" --network "$NETWORK" --network-alias minio \
    -e "MINIO_ROOT_USER=$MINIO_USER" \
    -e "MINIO_ROOT_PASSWORD=$MINIO_PASSWORD" \
    -v "$MINIO_VOLUME:/data" \
    "$MINIO_IMAGE" server /data --console-address :9001 >/dev/null
for _ in $(seq 1 120); do
    if run_mc ready local >/dev/null 2>&1; then
        break
    fi
    sleep 1
done
run_mc ready local >/dev/null
run_mc mb --ignore-existing "local/$BUCKET" >/dev/null
sleep 2

CURRENT_PHASE="admin-init"
log "initializing the unique source prefix"
if ! ADMIN_INIT_OUTPUT="$(run_admin_retry "$SOURCE_ROOT" init --instance-id "$INSTANCE_ID" 2>&1)"; then
    die "admin init failed"
fi
if ! ADMIN_INIT_CHECK_OUTPUT="$(run_admin_retry "$SOURCE_ROOT" check 2>&1)"; then
    die "admin check failed after init"
fi

CURRENT_PHASE="source-write"
log "starting source daemon with a read-only root filesystem"
start_node "$SOURCE_NODE_INITIAL" source-initial "$SOURCE_CONFIG" "$SOURCE_SQL_PORT" "$SOURCE_METRICS_PORT"
SOURCE_READONLY="$(docker inspect -f '{{.HostConfig.ReadonlyRootfs}}' "$SOURCE_NODE_INITIAL")"
[[ "$SOURCE_READONLY" == true ]] || die "source daemon root filesystem is not read-only"
wait_ready source-initial "$SOURCE_METRICS_PORT" "$SOURCE_NODE_INITIAL"
run_sql source-initial -c \
    "CREATE TABLE $TABLE (id BIGINT PRIMARY KEY, note TEXT NOT NULL);" >/dev/null
run_sql source-initial -c \
    "INSERT INTO $TABLE (id, note) VALUES (1, 'snapshot-base-1'), (2, 'snapshot-base-2'), (3, 'snapshot-base-3');" \
    >/dev/null
SOURCE_QUERY="$(run_sql source-initial -c "SELECT id, note FROM $TABLE ORDER BY id;")"
for note in snapshot-base-1 snapshot-base-2 snapshot-base-3; do
    assert_contains "$SOURCE_QUERY" "$note" "initial source query"
done

CURRENT_PHASE="checkpoint"
log "stopping source safely and waiting for the 30s lease plus skew window"
stop_node "$SOURCE_NODE_INITIAL"
SOURCE_STOPPED_AT="$(date -u +%Y-%m-%dT%H:%M:%SZ)"
lease_wait_started_seconds=$SECONDS
sleep "$LEASE_WAIT_SECONDS"
LEASE_WAIT_ELAPSED_SECONDS=$((SECONDS - lease_wait_started_seconds))
LEASE_WAIT_COMPLETED_AT="$(date -u +%Y-%m-%dT%H:%M:%SZ)"
log "forcing the durable checkpoint with release admin compact"
COMPACT_STARTED_AT="$(date -u +%Y-%m-%dT%H:%M:%SZ)"
COMPACT_OUTPUT="$(run_admin_retry "$SOURCE_ROOT" compact 2>&1)" || die "admin compact failed after safe source stop"
assert_contains "$COMPACT_OUTPUT" "compaction checkpoint completed" "source durable checkpoint"
SOURCE_CHECK="$(run_admin_retry "$SOURCE_ROOT" check)"
assert_contains "$SOURCE_CHECK" "ok instance=" "source admin check after compact"

CURRENT_PHASE="snapshot-a"
log "creating the first instance snapshot"
SNAPSHOT_A_OUTPUT="$(run_admin_retry "$SOURCE_ROOT" snapshot create)"
SNAPSHOT_A_ID="$(sed -n 's/.*snapshot=\([^[:space:]]*\).*/\1/p' <<<"$SNAPSHOT_A_OUTPUT")"
[[ -n "$SNAPSHOT_A_ID" ]] || die "first snapshot id was not reported"
sleep 1

CURRENT_PHASE="snapshot-b-input"
log "waiting for the compact admin lease to expire before the second source write"
sleep "$LEASE_WAIT_SECONDS"
start_node "$SOURCE_NODE_WRITE" source-write "$SOURCE_CONFIG" "$SOURCE_WRITE_SQL_PORT" "$SOURCE_WRITE_METRICS_PORT"
SOURCE_WRITE_READONLY="$(docker inspect -f '{{.HostConfig.ReadonlyRootfs}}' "$SOURCE_NODE_WRITE")"
[[ "$SOURCE_WRITE_READONLY" == true ]] || die "source write daemon root filesystem is not read-only"
wait_ready source-write "$SOURCE_WRITE_METRICS_PORT" "$SOURCE_NODE_WRITE"
run_sql source-write -c \
    "INSERT INTO $TABLE (id, note) VALUES (4, 'snapshot-newer-4');" >/dev/null
SOURCE_WRITE_QUERY="$(run_sql source-write -c "SELECT id, note FROM $TABLE ORDER BY id;")"
assert_contains "$SOURCE_WRITE_QUERY" "snapshot-newer-4" "second source write query"
stop_node "$SOURCE_NODE_WRITE"
sleep "$LEASE_WAIT_SECONDS"

CURRENT_PHASE="snapshot-b"
log "creating the second instance snapshot from the newer durable WAL/head"
SNAPSHOT_B_OUTPUT="$(run_admin_retry "$SOURCE_ROOT" snapshot create)"
SNAPSHOT_B_ID="$(sed -n 's/.*snapshot=\([^[:space:]]*\).*/\1/p' <<<"$SNAPSHOT_B_OUTPUT")"
[[ -n "$SNAPSHOT_B_ID" && "$SNAPSHOT_B_ID" != "$SNAPSHOT_A_ID" ]] \
    || die "second snapshot id was missing or duplicated"
SNAPSHOT_LIST_BEFORE="$(run_admin_retry "$SOURCE_ROOT" snapshot list)"
SNAPSHOT_LIST_BEFORE_COUNT="$(awk 'NF >= 5 { count += 1 } END { print count + 0 }' <<<"$SNAPSHOT_LIST_BEFORE")"
[[ "$SNAPSHOT_LIST_BEFORE_COUNT" == 2 ]] || die "expected two snapshots before prune, got $SNAPSHOT_LIST_BEFORE_COUNT"
if ! MARKERS_BEFORE="$(run_mc find "local/$BUCKET/$SOURCE_ROOT/_system/snapshots/" --name '*' 2>&1)"; then
    die "snapshot marker listing before prune failed"
fi
assert_contains "$MARKERS_BEFORE" "$SNAPSHOT_A_ID" "snapshot A marker before prune"
assert_contains "$MARKERS_BEFORE" "$SNAPSHOT_B_ID" "snapshot B marker before prune"
MARKERS_BEFORE_COUNT="$(awk 'NF > 0 { count += 1 } END { print count + 0 }' <<<"$MARKERS_BEFORE")"

CURRENT_PHASE="prune"
log "pruning with deterministic count/age policy keep_last=1 max_age_seconds=0"
PRUNE_OUTPUT="$(run_admin_retry "$SOURCE_ROOT" snapshot prune --keep-last 1 --max-age-seconds 0)"
assert_contains "$PRUNE_OUTPUT" "retained=1 deleted=1" "snapshot prune counts"
assert_contains "$PRUNE_OUTPUT" "deleted	$SNAPSHOT_A_ID" "snapshot A prune result"
SNAPSHOT_LIST_AFTER="$(run_admin_retry "$SOURCE_ROOT" snapshot list)"
SNAPSHOT_LIST_AFTER_COUNT="$(awk 'NF >= 5 { count += 1 } END { print count + 0 }' <<<"$SNAPSHOT_LIST_AFTER")"
[[ "$SNAPSHOT_LIST_AFTER_COUNT" == 1 ]] || die "expected one snapshot after prune, got $SNAPSHOT_LIST_AFTER_COUNT"
assert_contains "$SNAPSHOT_LIST_AFTER" "$SNAPSHOT_B_ID" "retained snapshot B list result"
assert_not_contains "$SNAPSHOT_LIST_AFTER" "$SNAPSHOT_A_ID" "deleted snapshot A list result"
if ! MARKERS_AFTER="$(run_mc find "local/$BUCKET/$SOURCE_ROOT/_system/snapshots/" --name '*' 2>&1)"; then
    die "snapshot marker listing after prune failed"
fi
assert_contains "$MARKERS_AFTER" "$SNAPSHOT_B_ID" "retained snapshot B marker"
assert_not_contains "$MARKERS_AFTER" "$SNAPSHOT_A_ID" "deleted snapshot A marker"
MARKERS_AFTER_COUNT="$(awk 'NF > 0 { count += 1 } END { print count + 0 }' <<<"$MARKERS_AFTER")"

CURRENT_PHASE="restore"
log "verifying the target prefix is empty and restoring retained snapshot B"
TARGET_OBJECTS_BEFORE="$(run_mc ls --recursive "local/$BUCKET/$TARGET_ROOT" 2>/dev/null || true)"
[[ -z "$TARGET_OBJECTS_BEFORE" ]] || die "target prefix was not empty before restore"
RESTORE_OUTPUT="$(run_admin_retry "$SOURCE_ROOT" restore --snapshot "$SNAPSHOT_B_ID" --target-prefix "$TARGET_ROOT")"
assert_contains "$RESTORE_OUTPUT" "restored snapshot=$SNAPSHOT_B_ID" "snapshot restore result"

CURRENT_PHASE="target-recovery"
log "starting a fresh target daemon from the restored prefix and empty local state"
start_node "$TARGET_NODE" target-restored "$TARGET_CONFIG" "$TARGET_SQL_PORT" "$TARGET_METRICS_PORT"
TARGET_READONLY="$(docker inspect -f '{{.HostConfig.ReadonlyRootfs}}' "$TARGET_NODE")"
[[ "$TARGET_READONLY" == true ]] || die "target daemon root filesystem is not read-only"
wait_ready target-restored "$TARGET_METRICS_PORT" "$TARGET_NODE"
TARGET_QUERY="$(run_sql target-restored -c "SELECT id, note FROM $TABLE ORDER BY id;")"
for note in snapshot-base-1 snapshot-base-2 snapshot-base-3 snapshot-newer-4; do
    assert_contains "$TARGET_QUERY" "$note" "target restored snapshot query"
done
run_sql target-restored -c \
    "INSERT INTO $TABLE (id, note) VALUES (5, 'target-only-5');" >/dev/null
TARGET_QUERY="$(run_sql target-restored -c "SELECT id, note FROM $TABLE ORDER BY id;")"
assert_contains "$TARGET_QUERY" "target-only-5" "target continued write query"
TARGET_CHECK="$(run_admin_retry "$TARGET_ROOT" check)"
assert_contains "$TARGET_CHECK" "ok instance=" "target admin check"

CURRENT_PHASE="isolation"
log "starting a fresh source verifier while target remains active"
start_node "$SOURCE_NODE_VERIFY" source-verify "$SOURCE_CONFIG" "$SOURCE_VERIFY_SQL_PORT" "$SOURCE_VERIFY_METRICS_PORT"
SOURCE_VERIFY_READONLY="$(docker inspect -f '{{.HostConfig.ReadonlyRootfs}}' "$SOURCE_NODE_VERIFY")"
[[ "$SOURCE_VERIFY_READONLY" == true ]] || die "source verifier root filesystem is not read-only"
wait_ready source-verify "$SOURCE_VERIFY_METRICS_PORT" "$SOURCE_NODE_VERIFY"
SOURCE_VERIFY_QUERY="$(run_sql source-verify -c "SELECT id, note FROM $TABLE ORDER BY id;")"
for note in snapshot-base-1 snapshot-base-2 snapshot-base-3 snapshot-newer-4; do
    assert_contains "$SOURCE_VERIFY_QUERY" "$note" "source isolation query"
done
assert_not_contains "$SOURCE_VERIFY_QUERY" "target-only-5" "source/target prefix isolation"
SOURCE_CHECK="$(run_admin_retry "$SOURCE_ROOT" check)"
assert_contains "$SOURCE_CHECK" "ok instance=" "source admin check"
TARGET_OBJECTS="$(run_mc ls --recursive "local/$BUCKET/$TARGET_ROOT" 2>/dev/null || true)"
SOURCE_OBJECTS="$(run_mc ls --recursive "local/$BUCKET/$SOURCE_ROOT" 2>/dev/null || true)"
assert_not_contains "$SOURCE_OBJECTS" "$TARGET_ROOT" "source object listing isolation"
assert_not_contains "$TARGET_OBJECTS" "$SOURCE_ROOT" "target object listing isolation"

CURRENT_PHASE="complete"
log "PASS: snapshot markers, deterministic prune, empty-prefix restore, target continuation, source/target isolation, admin checks, and cleanup assertions are pending final trap cleanup"
