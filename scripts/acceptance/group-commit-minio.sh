#!/usr/bin/env bash

set -Eeuo pipefail

# This is a focused group-commit acceptance. It starts a real newerdbd and a
# real MinIO inside an isolated Docker network, pre-connects independent TCP
# clients, releases their writes together, and then proves that a fresh node
# can recover those committed rows from the object store. It intentionally
# does not stand in for the 10M-row OLTP baseline.

if [[ -n "${BASH_VERSION:-}" ]]; then
    shopt -s inherit_errexit 2>/dev/null || true
fi

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
RUST_IMAGE="${NEWERDB_ACCEPTANCE_RUST_IMAGE:-rust:1.97.1-bookworm}"
MC_IMAGE="${NEWERDB_ACCEPTANCE_MC_IMAGE:-minio/mc:RELEASE.2025-08-13T08-35-41Z}"
MINIO_IMAGE="${NEWERDB_ACCEPTANCE_MINIO_IMAGE:-minio/minio:RELEASE.2025-07-23T15-54-02Z}"

RUN_ID="${NEWERDB_GROUP_COMMIT_RUN_ID:-$(date +%s)-$$}"
NETWORK="newerdb-group-commit-${RUN_ID}"
MINIO_NAME="newerdb-group-commit-minio-${RUN_ID}"
MINIO_VOLUME="newerdb-group-commit-minio-data-${RUN_ID}"
NODE_A="newerdb-group-commit-node-a-${RUN_ID}"
NODE_B="newerdb-group-commit-node-b-${RUN_ID}"
CLIENT_NAME="newerdb-group-commit-client-${RUN_ID}"

SQL_A_PORT="${NEWERDB_GROUP_COMMIT_SQL_A_PORT:-17452}"
METRICS_A_PORT="${NEWERDB_GROUP_COMMIT_METRICS_A_PORT:-17453}"
SQL_B_PORT="${NEWERDB_GROUP_COMMIT_SQL_B_PORT:-17454}"
METRICS_B_PORT="${NEWERDB_GROUP_COMMIT_METRICS_B_PORT:-17455}"
LEASE_WAIT_SECONDS="${NEWERDB_GROUP_COMMIT_LEASE_WAIT_SECONDS:-36}"
TX_COUNT="${NEWERDB_GROUP_COMMIT_TXNS:-64}"
TX_BASE="${NEWERDB_GROUP_COMMIT_TX_BASE:-100000}"
BUCKET="${NEWERDB_GROUP_COMMIT_BUCKET:-newerdb}"
ROOT_PREFIX="${NEWERDB_GROUP_COMMIT_ROOT:-acceptance/group-commit-${RUN_ID}}"
INSTANCE_ID="${NEWERDB_GROUP_COMMIT_INSTANCE_ID:-group-commit-${RUN_ID}}"

# Credentials are generated for every run and only injected into process
# environments. They are never printed or written to the evidence report.
MINIO_USER="n$(openssl rand -hex 8)"
MINIO_PASSWORD="p$(openssl rand -hex 24)"
BOOTSTRAP_USER="ADMIN"
BOOTSTRAP_PASSWORD="p$(openssl rand -hex 24)"

TMP_ROOT="$(mktemp -d "${TMPDIR:-/tmp}/newerdb-group-commit.XXXXXX")"
BUILD_TARGET="$TMP_ROOT/target"
A_CONFIG="$TMP_ROOT/node-a.toml"
B_CONFIG="$TMP_ROOT/node-b.toml"
RESULTS="$REPO_ROOT/.workflow/newerdb-single-node/results/group-commit-minio.md"
METRICS_BEFORE="$TMP_ROOT/metrics-before.prom"
METRICS_AFTER_TX="$TMP_ROOT/metrics-after-tx.prom"
METRICS_AFTER_VERIFY="$TMP_ROOT/metrics-after-verify.prom"
METRICS_B_READY="$TMP_ROOT/metrics-b-ready.prom"
METRICS_B_QUERY="$TMP_ROOT/metrics-b-query.prom"
FIFO_ROOT="$TMP_ROOT/fifos"
A_SCRATCH="$TMP_ROOT/node-a-scratch"
B_SCRATCH="$TMP_ROOT/node-b-scratch"
mkdir -p "$BUILD_TARGET" "$FIFO_ROOT" "$A_SCRATCH" "$B_SCRATCH" "$(dirname "$RESULTS")"

declare -a FIFO_PATHS=()
declare -a CLIENT_PIDS=()
declare -a FIFO_KEEPALIVE_PIDS=()
REPORT_STARTED_AT="$(date -u +%Y-%m-%dT%H:%M:%SZ)"

log() {
    printf '[group-commit] %s\n' "$*"
}

report() {
    printf '%s\n' "$*" >>"$RESULTS"
}

die() {
    printf '[group-commit] ERROR: %s\n' "$*" >&2
    exit 1
}

cleanup() {
    local status=$?
    set +e

    for pid in "${FIFO_KEEPALIVE_PIDS[@]:-}"; do
        kill "$pid" >/dev/null 2>&1 || true
        wait "$pid" >/dev/null 2>&1 || true
    done
    for pid in "${CLIENT_PIDS[@]:-}"; do
        kill "$pid" >/dev/null 2>&1 || true
        wait "$pid" >/dev/null 2>&1 || true
    done

    if [[ "$status" -ne 0 ]]; then
        report "## Result: FAIL"
        report "- Exit status: $status"
        report "- The focused group-commit assertions did not complete."
        log "failure diagnostics (last 80 lines; credentials are not included)"
        docker logs "$NODE_A" 2>&1 | tail -n 80 || true
        docker logs "$NODE_B" 2>&1 | tail -n 80 || true
    else
        report "## Result: PASS"
        report "- All group-commit and fresh-node recovery assertions passed."
    fi

    docker rm -f "$CLIENT_NAME" "$NODE_A" "$NODE_B" "$MINIO_NAME" \
        >/dev/null 2>&1 || true
    docker network rm "$NETWORK" >/dev/null 2>&1 || true
    docker volume rm "$MINIO_VOLUME" >/dev/null 2>&1 || true
    rm -rf -- "$TMP_ROOT"
    exit "$status"
}
trap cleanup EXIT

require_commands() {
    command -v docker >/dev/null 2>&1 || die "docker is required (OrbStack Docker context expected)"
    command -v curl >/dev/null 2>&1 || die "curl is required for Prometheus checks"
    command -v openssl >/dev/null 2>&1 || die "openssl is required for per-run credentials"
    docker info >/dev/null 2>&1 || die "Docker daemon is not reachable; start OrbStack first"
    [[ "$TX_COUNT" =~ ^[0-9]+$ ]] || die "NEWERDB_GROUP_COMMIT_TXNS must be an integer"
    ((TX_COUNT >= 32)) || die "NEWERDB_GROUP_COMMIT_TXNS must be at least 32"
    [[ "$TX_BASE" =~ ^[0-9]+$ ]] || die "NEWERDB_GROUP_COMMIT_TX_BASE must be an integer"
    [[ "$LEASE_WAIT_SECONDS" =~ ^[0-9]+$ ]] || die "NEWERDB_GROUP_COMMIT_LEASE_WAIT_SECONDS must be an integer"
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
    docker run --rm --network "$NETWORK" --read-only \
        --tmpfs /tmp:rw,nosuid,nodev,size=16m --tmpfs /root/.mc:rw,nosuid,nodev,size=4m \
        -e "MC_HOST_local=http://${MINIO_USER}:${MINIO_PASSWORD}@minio:9000" \
        "$MC_IMAGE" "$@"
}

run_cli() {
    docker run --rm --network "$NETWORK" --read-only --tmpfs /tmp:rw,nosuid,nodev,size=16m \
        -v "$BUILD_TARGET:/build:ro" \
        -e "AWS_ACCESS_KEY_ID=$MINIO_USER" \
        -e "AWS_SECRET_ACCESS_KEY=$MINIO_PASSWORD" \
        -e "NEWERDB_USER=$BOOTSTRAP_USER" \
        -e "NEWERDB_PASSWORD=$BOOTSTRAP_PASSWORD" \
        "$RUST_IMAGE" /build/debug/newerdb "$@"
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
        --tmpfs /var/lib/newerdb:rw,nosuid,nodev,size=64m \
        -v "$BUILD_TARGET:/build:ro" \
        -v "$config:/run/newerdb/config.toml:ro" \
        -e "AWS_ACCESS_KEY_ID=$MINIO_USER" \
        -e "AWS_SECRET_ACCESS_KEY=$MINIO_PASSWORD" \
        -e "NEWERDB_NODE_ID=$node_id" \
        -e "NEWERDB_BOOTSTRAP_USER=$BOOTSTRAP_USER" \
        -e "NEWERDB_BOOTSTRAP_PASSWORD=$BOOTSTRAP_PASSWORD" \
        "$RUST_IMAGE" /build/debug/newerdbd --config /run/newerdb/config.toml >/dev/null
}

start_client() {
    docker run -d --name "$CLIENT_NAME" --network "$NETWORK" --read-only \
        --tmpfs /tmp:rw,nosuid,nodev,size=64m \
        -v "$BUILD_TARGET:/build:ro" \
        "$RUST_IMAGE" sleep 600 >/dev/null
}

run_client_sql() {
    local node=$1
    local sql=$2
    docker exec \
        -e "NEWERDB_USER=$BOOTSTRAP_USER" \
        -e "NEWERDB_PASSWORD=$BOOTSTRAP_PASSWORD" \
        "$CLIENT_NAME" /build/debug/newerdb sql \
        --host "$node" --port 7432 --database NEWERDB -c "$sql"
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

scrape_metrics() {
    local port=$1
    local path=$2
    curl -fsS "http://127.0.0.1:${port}/metrics" >"$path"
}

metric_value() {
    local path=$1
    local metric=$2
    awk -v name="$metric" '$1 == name { print $2; found = 1; exit } END { if (!found) print 0 }' "$path"
}

metric_delta() {
    local before=$1
    local after=$2
    local metric=$3
    local old new
    old="$(metric_value "$before" "$metric")"
    new="$(metric_value "$after" "$metric")"
    awk -v old="$old" -v new="$new" 'BEGIN { printf "%.0f", new - old }'
}

assert_equal() {
    local actual=$1
    local expected=$2
    local context=$3
    [[ "$actual" == "$expected" ]] || die "$context: expected $expected, got $actual"
}

assert_positive() {
    local value=$1
    local context=$2
    ((value > 0)) || die "$context: expected a positive value, got $value"
}

assert_no_sql_error() {
    local output=$1
    local context=$2
    if grep -q 'ERROR ' <<<"$output"; then
        printf '%s\n' "$output" >&2
        die "$context returned a SQL error"
    fi
}

wait_for_interactive_clients() {
    local deadline=$((SECONDS + 90))
    local ready count path
    while ((SECONDS < deadline)); do
        ready=0
        for path in "${FIFO_PATHS[@]}"; do
            if grep -q 'newerdb> ' "${path%.fifo}.out" 2>/dev/null; then
                ready=$((ready + 1))
            fi
        done
        if ((ready == TX_COUNT)); then
            log "all $TX_COUNT pre-connected clients completed the TCP handshake"
            return 0
        fi
        sleep 1
    done
    die "only $ready of $TX_COUNT interactive clients reached the ready prompt"
}

run_group_transactions() {
    local i fifo output sql
    local -a writer_pids=()

    # Each CLI process connects and handshakes before the FIFO barrier is
    # released. This removes process startup and TCP handshake skew from the
    # group-commit observation while still exercising the real TCP protocol.
    for i in $(seq 1 "$TX_COUNT"); do
        fifo="$FIFO_ROOT/tx-${i}.fifo"
        output="$FIFO_ROOT/tx-${i}.out"
        mkfifo "$fifo"
        FIFO_PATHS+=("$fifo")
        tail -f /dev/null >"$fifo" &
        FIFO_KEEPALIVE_PIDS+=("$!")
        docker exec -i \
            -e "NEWERDB_USER=$BOOTSTRAP_USER" \
            -e "NEWERDB_PASSWORD=$BOOTSTRAP_PASSWORD" \
            "$CLIENT_NAME" /build/debug/newerdb sql \
            --host node-a --port 7432 --database NEWERDB \
            <"$fifo" >"$output" 2>&1 &
        CLIENT_PIDS+=("$!")
    done

    wait_for_interactive_clients

    for i in $(seq 1 "$TX_COUNT"); do
        fifo="$FIFO_ROOT/tx-${i}.fifo"
        sql="BEGIN; INSERT INTO group_commit_rows (id, note) VALUES ($((TX_BASE + i)), 'group-tx-${i}'); COMMIT"
        (
            printf '%s\n' "$sql"
            printf '\\q\n'
        ) >"$fifo" &
        writer_pids+=("$!")
    done
    for i in "${writer_pids[@]}"; do
        wait "$i" || die "failed to write a transaction into an interactive client"
    done

    local failed=0
    local pid index
    for index in "${!CLIENT_PIDS[@]}"; do
        pid="${CLIENT_PIDS[$index]}"
        if ! wait "$pid"; then
            failed=$((failed + 1))
        fi
        output="${FIFO_PATHS[$index]%.fifo}.out"
        if ! grep -q 'COMMIT ' "$output" 2>/dev/null || grep -q 'ERROR ' "$output" 2>/dev/null; then
            failed=$((failed + 1))
        fi
    done
    ((failed == 0)) || die "$failed interactive transaction clients failed or returned SQL errors"

    for pid in "${FIFO_KEEPALIVE_PIDS[@]}"; do
        kill "$pid" >/dev/null 2>&1 || true
        wait "$pid" >/dev/null 2>&1 || true
    done
    FIFO_KEEPALIVE_PIDS=()
}

require_commands

: >"$RESULTS"
report "# NewerDB group commit MinIO acceptance"
report ""
report "- Started: $REPORT_STARTED_AT"
report "- Docker context: $(docker context show 2>/dev/null || printf 'unknown')"
report "- Docker server: $(docker version --format '{{.Server.Version}}')"
report "- Images: $RUST_IMAGE, $MINIO_IMAGE, $MC_IMAGE"
report "- Workload: $TX_COUNT mutually independent write transactions over the custom TCP protocol"
report "- Transaction IDs: contiguous range beginning at $((TX_BASE + 1))"
report "- Daemon A/B storage: read-only container root with disposable tmpfs local state"
report "- Durable backend: isolated MinIO/S3 prefix (the only durable state)"
report "- Scope: focused group-commit and takeover check; this is not the 10M-row OLTP baseline."
report ""
report "## Assertions"

log "building all binaries inside OrbStack's Linux container"
docker run --rm --name "newerdb-group-commit-build-${RUN_ID}" \
    -v "$REPO_ROOT:/workspace:ro" -v "$BUILD_TARGET:/build" -w /workspace \
    -e CARGO_TARGET_DIR=/build "$RUST_IMAGE" cargo build --workspace

write_config "$A_CONFIG"
write_config "$B_CONFIG"
docker network create "$NETWORK" >/dev/null
docker volume create "$MINIO_VOLUME" >/dev/null
docker run -d --name "$MINIO_NAME" --network "$NETWORK" --network-alias minio \
    -e "MINIO_ROOT_USER=$MINIO_USER" \
    -e "MINIO_ROOT_PASSWORD=$MINIO_PASSWORD" \
    -v "$MINIO_VOLUME:/data" \
    "$MINIO_IMAGE" server /data --console-address :9001 >/dev/null

log "waiting for MinIO and creating the isolated durable bucket"
for _ in $(seq 1 90); do
    if run_mc ready local >/dev/null 2>&1; then
        break
    fi
    sleep 1
done
run_mc ready local >/dev/null
run_mc mb --ignore-existing "local/$BUCKET" >/dev/null

log "initializing the instance and checking object-store semantics"
run_cli admin init --backend s3 --root "$ROOT_PREFIX" --bucket "$BUCKET" \
    --endpoint http://minio:9000 --instance-id "$INSTANCE_ID" >/dev/null
run_cli admin check --backend s3 --root "$ROOT_PREFIX" --bucket "$BUCKET" \
    --endpoint http://minio:9000 >/dev/null

log "starting node A and an ephemeral TCP client"
start_node "$NODE_A" node-a "$A_CONFIG" "$SQL_A_PORT" "$METRICS_A_PORT"
wait_ready "$METRICS_A_PORT" node-a "$NODE_A"
start_client

CREATE_OUTPUT="$(run_client_sql node-a \
    'CREATE TABLE group_commit_rows (id BIGINT PRIMARY KEY, note TEXT NOT NULL);' 2>&1)"
assert_no_sql_error "$CREATE_OUTPUT" "CREATE TABLE"
scrape_metrics "$METRICS_A_PORT" "$METRICS_BEFORE"

log "running $TX_COUNT pre-connected, simultaneous independent transactions"
run_group_transactions
scrape_metrics "$METRICS_A_PORT" "$METRICS_AFTER_TX"

SUCCESS_TX="$TX_COUNT"
WAL_BATCH_DELTA="$(metric_delta "$METRICS_BEFORE" "$METRICS_AFTER_TX" newerdb_wal_batches_total)"
WAL_TX_DELTA="$(metric_delta "$METRICS_BEFORE" "$METRICS_AFTER_TX" newerdb_wal_transactions_total)"
GROUPED_BATCH_DELTA="$(metric_delta "$METRICS_BEFORE" "$METRICS_AFTER_TX" newerdb_group_commit_batches_total)"
MAX_TX_PER_BATCH="$(metric_value "$METRICS_AFTER_TX" newerdb_group_commit_max_transactions)"
COMMIT_DELTA="$(metric_delta "$METRICS_BEFORE" "$METRICS_AFTER_TX" newerdb_commits_total)"
QUERY_ERROR_DELTA="$(metric_delta "$METRICS_BEFORE" "$METRICS_AFTER_TX" newerdb_query_errors_total)"

assert_equal "$WAL_TX_DELTA" "$SUCCESS_TX" "WAL transaction delta"
assert_equal "$COMMIT_DELTA" "$SUCCESS_TX" "successful COMMIT metric delta"
assert_equal "$QUERY_ERROR_DELTA" "0" "query error delta"
assert_positive "$GROUPED_BATCH_DELTA" "grouped WAL batch delta"
assert_positive "$MAX_TX_PER_BATCH" "maximum transactions per WAL batch"
((MAX_TX_PER_BATCH > 1)) || die "group commit maximum transactions per batch was $MAX_TX_PER_BATCH"
((WAL_BATCH_DELTA > 0 && WAL_BATCH_DELTA < SUCCESS_TX)) || die \
    "WAL batches were not lower than successful transactions: batches=$WAL_BATCH_DELTA transactions=$SUCCESS_TX"
((WAL_BATCH_DELTA * 2 <= SUCCESS_TX)) || die \
    "WAL batches were not significantly lower than transactions: batches=$WAL_BATCH_DELTA transactions=$SUCCESS_TX"

A_READ_DELTA="$(metric_delta "$METRICS_BEFORE" "$METRICS_AFTER_TX" 'newerdb_object_operations_total{operation="read"}')"
A_WRITE_DELTA="$(metric_delta "$METRICS_BEFORE" "$METRICS_AFTER_TX" 'newerdb_object_operations_total{operation="write"}')"
A_DELETE_DELTA="$(metric_delta "$METRICS_BEFORE" "$METRICS_AFTER_TX" 'newerdb_object_operations_total{operation="delete"}')"
A_READ_BYTES_DELTA="$(metric_delta "$METRICS_BEFORE" "$METRICS_AFTER_TX" 'newerdb_object_bytes_total{direction="read"}')"
A_WRITE_BYTES_DELTA="$(metric_delta "$METRICS_BEFORE" "$METRICS_AFTER_TX" 'newerdb_object_bytes_total{direction="write"}')"
A_OBJECT_REQUESTS=$((A_READ_DELTA + A_WRITE_DELTA + A_DELETE_DELTA))
A_OBJECT_PER_TX="$(awk -v requests="$A_OBJECT_REQUESTS" -v tx="$SUCCESS_TX" 'BEGIN { printf "%.6f", requests / tx }')"
A_OBJECT_PER_BATCH="$(awk -v requests="$A_OBJECT_REQUESTS" -v batches="$WAL_BATCH_DELTA" 'BEGIN { printf "%.6f", requests / batches }')"

report "## Group commit metrics (node A transaction phase)"
report "- Successful write transactions: $SUCCESS_TX"
report "- newerdb_commits_total delta: $COMMIT_DELTA"
report "- newerdb_wal_transactions_total delta: $WAL_TX_DELTA"
report "- newerdb_wal_batches_total delta: $WAL_BATCH_DELTA"
report "- newerdb_group_commit_batches_total delta: $GROUPED_BATCH_DELTA"
report "- newerdb_group_commit_max_transactions: $MAX_TX_PER_BATCH"
report "- Query error delta: $QUERY_ERROR_DELTA"
report "- WAL batches / successful transactions: $(awk -v batches="$WAL_BATCH_DELTA" -v tx="$SUCCESS_TX" 'BEGIN { printf "%.6f", batches / tx }')"
report ""
report "## Object-store request deltas (node A transaction phase)"
report "- Object reads: $A_READ_DELTA ($A_READ_BYTES_DELTA bytes)"
report "- Object writes: $A_WRITE_DELTA ($A_WRITE_BYTES_DELTA bytes)"
report "- Object deletes: $A_DELETE_DELTA"
report "- Total object requests / successful transaction: $A_OBJECT_PER_TX"
report "- Total object requests / WAL batch: $A_OBJECT_PER_BATCH"

log "verifying the full committed row range on node A"
A_QUERY_OUTPUT="$(run_client_sql node-a \
    'SELECT COUNT(*), MIN(id), MAX(id) FROM group_commit_rows;' 2>&1)"
assert_no_sql_error "$A_QUERY_OUTPUT" "node A row verification"
A_ROW_LINE="$(printf '%s\n' "$A_QUERY_OUTPUT" | awk -F '\t' '$1 ~ /^[0-9]+$/ && $2 ~ /^[0-9]+$/ && $3 ~ /^[0-9]+$/ { print; exit }')"
[[ -n "$A_ROW_LINE" ]] || die "node A row verification did not return numeric count/min/max"
IFS=$'\t' read -r A_COUNT A_MIN A_MAX <<<"$A_ROW_LINE"
assert_equal "$A_COUNT" "$SUCCESS_TX" "node A recovered row count"
assert_equal "$A_MIN" "$((TX_BASE + 1))" "node A minimum inserted id"
assert_equal "$A_MAX" "$((TX_BASE + TX_COUNT))" "node A maximum inserted id"
scrape_metrics "$METRICS_A_PORT" "$METRICS_AFTER_VERIFY"

log "forcing node A down and removing its container; no writable server volume exists"
docker kill "$NODE_A" >/dev/null
docker rm -f "$NODE_A" >/dev/null 2>&1 || true
rm -rf -- "$A_SCRATCH"
[[ ! -e "$A_SCRATCH" ]] || die "node A scratch state was not removed"
sleep "$LEASE_WAIT_SECONDS"

log "starting fresh node B with empty disposable tmpfs local state"
rm -rf -- "$B_SCRATCH"
[[ ! -e "$B_SCRATCH" ]] || die "node B scratch state was not removed before takeover"
start_node "$NODE_B" node-b "$B_CONFIG" "$SQL_B_PORT" "$METRICS_B_PORT"
wait_ready "$METRICS_B_PORT" node-b "$NODE_B"
scrape_metrics "$METRICS_B_PORT" "$METRICS_B_READY"

B_QUERY_OUTPUT="$(run_client_sql node-b \
    'SELECT COUNT(*), MIN(id), MAX(id) FROM group_commit_rows;' 2>&1)"
assert_no_sql_error "$B_QUERY_OUTPUT" "fresh node B recovery query"
B_ROW_LINE="$(printf '%s\n' "$B_QUERY_OUTPUT" | awk -F '\t' '$1 ~ /^[0-9]+$/ && $2 ~ /^[0-9]+$/ && $3 ~ /^[0-9]+$/ { print; exit }')"
[[ -n "$B_ROW_LINE" ]] || die "fresh node B recovery query did not return numeric count/min/max"
IFS=$'\t' read -r B_COUNT B_MIN B_MAX <<<"$B_ROW_LINE"
assert_equal "$B_COUNT" "$SUCCESS_TX" "fresh node B recovered row count"
assert_equal "$B_MIN" "$((TX_BASE + 1))" "fresh node B minimum recovered id"
assert_equal "$B_MAX" "$((TX_BASE + TX_COUNT))" "fresh node B maximum recovered id"

CONTINUATION_OUTPUT="$(run_client_sql node-b \
    "INSERT INTO group_commit_rows (id, note) VALUES ($((TX_BASE + TX_COUNT + 1)), 'continued-on-b');" 2>&1)"
assert_no_sql_error "$CONTINUATION_OUTPUT" "node B continuation write"
scrape_metrics "$METRICS_B_PORT" "$METRICS_B_QUERY"
B_RECOVERY_READS="$(metric_value "$METRICS_B_READY" 'newerdb_object_operations_total{operation="read"}')"
B_RECOVERY_WRITES="$(metric_value "$METRICS_B_READY" 'newerdb_object_operations_total{operation="write"}')"
B_RECOVERY_READ_BYTES="$(metric_value "$METRICS_B_READY" 'newerdb_object_bytes_total{direction="read"}')"
B_RECOVERY_WRITE_BYTES="$(metric_value "$METRICS_B_READY" 'newerdb_object_bytes_total{direction="write"}')"
B_QUERY_READS="$(metric_delta "$METRICS_B_READY" "$METRICS_B_QUERY" 'newerdb_object_operations_total{operation="read"}')"
B_QUERY_WRITES="$(metric_delta "$METRICS_B_READY" "$METRICS_B_QUERY" 'newerdb_object_operations_total{operation="write"}')"

report ""
report "## Fresh-node takeover"
report "- Node A was force-terminated, its container removed, and its disposable scratch path deleted before the lease/skew wait."
report "- Node B started with read-only root and empty disposable tmpfs local state."
report "- Node B recovery object reads: $B_RECOVERY_READS ($B_RECOVERY_READ_BYTES bytes)"
report "- Node B recovery object writes: $B_RECOVERY_WRITES ($B_RECOVERY_WRITE_BYTES bytes)"
report "- Node B recovery query object-read delta: $B_QUERY_READS"
report "- Node B recovery query object-write delta: $B_QUERY_WRITES"
report "- Node B recovered rows: $B_COUNT (id range $B_MIN..$B_MAX)"
report "- Node B accepted a continuation insert after recovery."
report "- MinIO volume, network, node containers, client, and all temporary local state are removed by the EXIT cleanup trap."

log "PASS: grouped WAL batches were observed and fresh node B recovered and continued writing"
