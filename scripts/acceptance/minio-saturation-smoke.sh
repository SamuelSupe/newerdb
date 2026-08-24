#!/usr/bin/env bash

set -Eeuo pipefail

# Real OrbStack MinIO connection-saturation smoke.  The daemon has no
# writable persistent filesystem; MinIO is the only durable state.  The
# ignored oltp_baseline test owns 256 authenticated sessions and 64 active
# workers while this script probes the 257th connection through the real CLI.

if [[ -n "${BASH_VERSION:-}" ]]; then
    shopt -s inherit_errexit 2>/dev/null || true
fi

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
RUST_IMAGE="${NEWERDB_ACCEPTANCE_RUST_IMAGE:-rust:1.97.1-bookworm}"
MC_IMAGE="${NEWERDB_ACCEPTANCE_MC_IMAGE:-minio/mc:RELEASE.2025-08-13T08-35-41Z}"
MINIO_IMAGE="${NEWERDB_ACCEPTANCE_MINIO_IMAGE:-minio/minio:RELEASE.2025-07-23T15-54-02Z}"

RUN_ID="${NEWERDB_SATURATION_RUN_ID:-$(date +%s)-$$}"
ROWS="${NEWERDB_SATURATION_ROWS:-100000}"
CONNECTIONS="${NEWERDB_SATURATION_CONNECTIONS:-256}"
ACTIVE_CONNECTIONS="${NEWERDB_SATURATION_ACTIVE_CONNECTIONS:-64}"
ROUNDS="${NEWERDB_SATURATION_ROUNDS:-1}"
DURATION_SECS="${NEWERDB_SATURATION_DURATION_SECS:-60}"
BATCH_ROWS="${NEWERDB_SATURATION_BATCH_ROWS:-1000}"
RESULTS="${NEWERDB_SATURATION_RESULTS:-}"
ARTIFACT_DIR="${NEWERDB_SATURATION_ARTIFACT_DIR:-}"
CARGO_HOME_DIR="${NEWERDB_SATURATION_CARGO_HOME:-}"

usage() {
    cat <<'EOF'
Usage: scripts/acceptance/minio-saturation-smoke.sh [options]

Runs the release-profile 100,000-row, 256-connection, 64-active MinIO smoke.

Options:
  --duration-secs N   Override the active workload duration.
  --run-id ID         Override the unique Docker/resource suffix.
  --results PATH      Write the Markdown result to PATH.
  --artifact-dir PATH Write raw JSON, metrics, logs, and cleanup evidence to PATH.
  --cargo-home PATH   Reuse a writable Cargo dependency cache.
  -h, --help          Show this help.
EOF
}

while (($# > 0)); do
    case "$1" in
        --duration-secs)
            [[ $# -ge 2 ]] || { printf '%s\n' '--duration-secs requires a value' >&2; exit 1; }
            DURATION_SECS="$2"
            shift 2
            ;;
        --run-id)
            [[ $# -ge 2 ]] || { printf '%s\n' '--run-id requires a value' >&2; exit 1; }
            RUN_ID="$2"
            shift 2
            ;;
        --results)
            [[ $# -ge 2 ]] || { printf '%s\n' '--results requires a value' >&2; exit 1; }
            RESULTS="$2"
            shift 2
            ;;
        --artifact-dir)
            [[ $# -ge 2 ]] || { printf '%s\n' '--artifact-dir requires a value' >&2; exit 1; }
            ARTIFACT_DIR="$2"
            shift 2
            ;;
        --cargo-home)
            [[ $# -ge 2 ]] || { printf '%s\n' '--cargo-home requires a value' >&2; exit 1; }
            CARGO_HOME_DIR="$2"
            shift 2
            ;;
        -h|--help)
            usage
            exit 0
            ;;
        *)
            printf 'unknown option: %s\n' "$1" >&2
            usage >&2
            exit 1
            ;;
    esac
done

NETWORK="newerdb-saturation-${RUN_ID}"
MINIO_NAME="newerdb-saturation-minio-${RUN_ID}"
MINIO_VOLUME="newerdb-saturation-minio-data-${RUN_ID}"
NODE_NAME="newerdb-saturation-node-${RUN_ID}"
BUILD_NAME="newerdb-saturation-build-${RUN_ID}"
BASELINE_NAME="newerdb-saturation-baseline-${RUN_ID}"

SQL_PORT="${NEWERDB_SATURATION_SQL_PORT:-17472}"
METRICS_PORT="${NEWERDB_SATURATION_METRICS_PORT:-17473}"
BUCKET="${NEWERDB_SATURATION_BUCKET:-newerdb}"
ROOT_PREFIX="${NEWERDB_SATURATION_ROOT:-acceptance/minio-saturation-${RUN_ID}}"
INSTANCE_ID="${NEWERDB_SATURATION_INSTANCE_ID:-minio-saturation-${RUN_ID}}"

MINIO_USER="${NEWERDB_SATURATION_MINIO_USER:-n$(openssl rand -hex 8)}"
MINIO_PASSWORD="${NEWERDB_SATURATION_MINIO_PASSWORD:-p$(openssl rand -hex 24)}"
BOOTSTRAP_USER="${NEWERDB_SATURATION_USER:-ADMIN}"
BOOTSTRAP_PASSWORD="${NEWERDB_SATURATION_PASSWORD:-p$(openssl rand -hex 24)}"

TABLE_SUFFIX="${RUN_ID//[^a-zA-Z0-9_]/_}"
TABLE="${NEWERDB_SATURATION_TABLE:-__NEWERDB_SATURATION_${TABLE_SUFFIX}}"

TMP_ROOT="$(mktemp -d "${TMPDIR:-/tmp}/newerdb-saturation.XXXXXX")"
BUILD_TARGET="$TMP_ROOT/target"
CONFIG="$TMP_ROOT/node.toml"
RESULTS="${RESULTS:-$REPO_ROOT/.workflow/newerdb-single-node/results/minio-saturation-smoke.md}"
ARTIFACT_DIR="${ARTIFACT_DIR:-$REPO_ROOT/target/minio-saturation-smoke-$RUN_ID}"
BUILD_LOG="$ARTIFACT_DIR/build.log"
DAEMON_LOG="$ARTIFACT_DIR/daemon.log"
BASELINE_LOG="$ARTIFACT_DIR/oltp-baseline.log"
EXTRA_LOG="$ARTIFACT_DIR/connection-257.log"
RECONNECT_LOG="$ARTIFACT_DIR/reconnect.log"
mkdir -p "$BUILD_TARGET" "$ARTIFACT_DIR" "$(dirname "$RESULTS")"

CARGO_HOME_MOUNT=()
CARGO_HOME_ENV=()
if [[ -n "$CARGO_HOME_DIR" ]]; then
    mkdir -p "$CARGO_HOME_DIR"
    CARGO_HOME_MOUNT=(-v "$CARGO_HOME_DIR:/cargo-home")
    CARGO_HOME_ENV=(-e CARGO_HOME=/cargo-home)
fi

BASELINE_PID=""
CURRENT_PHASE="initialization"
STARTED_AT="$(date -u +%Y-%m-%dT%H:%M:%SZ)"

log() {
    printf '[minio-saturation] %s\n' "$*"
}

report() {
    printf '%s\n' "$*" >>"$RESULTS"
}

die() {
    printf '[minio-saturation] ERROR: %s\n' "$*" >&2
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

    if [[ -n "$BASELINE_PID" ]]; then
        kill "$BASELINE_PID" >/dev/null 2>&1 || true
        wait "$BASELINE_PID" >/dev/null 2>&1 || true
        BASELINE_PID=""
    fi

    if [[ "$status" -ne 0 ]]; then
        report "## Result: FAIL"
        report ""
        report "- Finished: $(date -u +%Y-%m-%dT%H:%M:%SZ)"
        report "- Failure phase: $CURRENT_PHASE"
        report "- Exit status: $status"
        report "- The 256-connection/64-active smoke did not complete all assertions."
        report ""
        report "### Failure diagnostics"
        report ""
        report "- Build log: \`$BUILD_LOG\`"
        report "- Daemon log: \`$DAEMON_LOG\`"
        report "- Baseline log: \`$BASELINE_LOG\`"
        if [[ -s "$ARTIFACT_DIR/oltp-baseline.json" ]]; then
            report ""
            report "### Baseline summary"
            report '```json'
            jq '.rounds[0] | {operations, errors, unrecovered_errors, conflict_retries, protocol_errors, sqlstate_errors, rollback_sqlstate_errors, metrics: {query_errors_total: .metrics.query_errors_total, commits_total: .metrics.commits_total}}' \
                "$ARTIFACT_DIR/oltp-baseline.json" | sanitize >>"$RESULTS"
            report '```'
        fi
        if [[ -f "$DAEMON_LOG" || -f "$BASELINE_LOG" ]]; then
            report ""
            report '```text'
            {
                if [[ -f "$DAEMON_LOG" ]]; then
                    tail -n 80 "$DAEMON_LOG"
                fi
                if [[ -f "$BASELINE_LOG" ]]; then
                    tail -n 80 "$BASELINE_LOG"
                fi
            } | sanitize >>"$RESULTS"
            report '```'
        fi
    fi

    docker logs "$NODE_NAME" >"$DAEMON_LOG" 2>&1 || true
    docker rm -f "$BASELINE_NAME" "$NODE_NAME" "$MINIO_NAME" >/dev/null 2>&1 || true
    docker network rm "$NETWORK" >/dev/null 2>&1 || true
    docker volume rm "$MINIO_VOLUME" >/dev/null 2>&1 || true

    {
        printf 'containers-after-cleanup\n'
        docker ps -a --format '{{.Names}}' | rg "^(newerdb-saturation-(minio|node|baseline|build)-${RUN_ID})$" || true
        printf 'networks-after-cleanup\n'
        docker network ls --format '{{.Name}}' | rg "^${NETWORK}$" || true
        printf 'volumes-after-cleanup\n'
        docker volume ls --format '{{.Name}}' | rg "^${MINIO_VOLUME}$" || true
    } >"$ARTIFACT_DIR/cleanup-check.txt" 2>&1 || true

    rm -rf -- "$TMP_ROOT"
    exit "$status"
}
trap cleanup EXIT

stop_on_signal() {
    exit 130
}
trap stop_on_signal INT TERM

usage() {
    cat <<'EOF'
Usage: scripts/acceptance/minio-saturation-smoke.sh [--syntax-only]

Starts a disposable MinIO and a read-only newerdbd in OrbStack, runs the
ignored newerdbd OLTP baseline with 100,000 rows, 256 authenticated sessions,
64 active workers, one 60-second round, and verifies that a 257th connection
is rejected while the 256 sessions are held.  After release it verifies that
a fresh authenticated connection succeeds.

Environment overrides are available for images, ports, object-store names,
workload sizes, and NEWERDB_SATURATION_ARTIFACT_DIR.  Generated credentials
are injected only into containers and are never written to the result file.
EOF
}

if [[ "${1:-}" == "--help" || "${1:-}" == "-h" ]]; then
    usage
    exit 0
fi
if [[ "${1:-}" == "--syntax-only" ]]; then
    [[ "$#" -eq 1 ]] || die "--syntax-only does not accept other arguments"
    bash -n "${BASH_SOURCE[0]}"
    log "shell syntax is valid"
    exit 0
fi
[[ "$#" -eq 0 ]] || die "unknown argument: $1"

require_commands() {
    command -v docker >/dev/null 2>&1 || die "docker is required (OrbStack Docker context expected)"
    command -v curl >/dev/null 2>&1 || die "curl is required for readiness checks"
    command -v openssl >/dev/null 2>&1 || die "openssl is required for per-run credentials"
    command -v jq >/dev/null 2>&1 || die "jq is required for the machine-readable baseline summary"
    docker info >/dev/null 2>&1 || die "Docker daemon is not reachable; start OrbStack first"
    [[ "$ROWS" =~ ^[0-9]+$ && "$ROWS" -gt 0 ]] || die "rows must be a positive integer"
    [[ "$CONNECTIONS" == 256 ]] || die "saturation smoke requires exactly 256 connections"
    [[ "$ACTIVE_CONNECTIONS" == 64 ]] || die "saturation smoke requires exactly 64 active workers"
    [[ "$ROUNDS" == 1 ]] || die "saturation smoke requires exactly one round"
    [[ "$DURATION_SECS" =~ ^[0-9]+$ && "$DURATION_SECS" -gt 0 ]] || die "duration must be a positive integer"
}

write_config() {
    printf '%s\n' \
        '[server]' \
        'listen = "0.0.0.0:7432"' \
        'metrics_listen = "0.0.0.0:7433"' \
        'allow_insecure_remote = true' \
        'max_connections = 256' \
        '' \
        '[storage]' \
        'backend = "s3"' \
        "root = \"$ROOT_PREFIX\"" \
        "bucket = \"$BUCKET\"" \
        'region = "us-east-1"' \
        'endpoint = "http://minio:9000"' \
        >"$CONFIG"
}

run_mc() {
    docker run --rm --network "$NETWORK" --read-only \
        --tmpfs /tmp:rw,nosuid,nodev,size=16m \
        --tmpfs /root/.mc:rw,nosuid,nodev,size=4m \
        -e "MC_HOST_local=http://${MINIO_USER}:${MINIO_PASSWORD}@minio:9000" \
        "$MC_IMAGE" "$@"
}

run_admin() {
    docker run --rm --network "$NETWORK" --read-only \
        --tmpfs /tmp:rw,nosuid,nodev,size=16m \
        -v "$BUILD_TARGET:/build:ro" \
        -e "AWS_ACCESS_KEY_ID=$MINIO_USER" \
        -e "AWS_SECRET_ACCESS_KEY=$MINIO_PASSWORD" \
        -e "NEWERDB_BOOTSTRAP_USER=$BOOTSTRAP_USER" \
        -e "NEWERDB_BOOTSTRAP_PASSWORD=$BOOTSTRAP_PASSWORD" \
        "$RUST_IMAGE" /build/release/newerdb "$@"
}

run_host_cli() {
    docker run --rm --network "$NETWORK" --read-only \
        --tmpfs /tmp:rw,nosuid,nodev,size=16m \
        -v "$BUILD_TARGET:/build:ro" \
        -e "NEWERDB_USER=$BOOTSTRAP_USER" \
        -e "NEWERDB_PASSWORD=$BOOTSTRAP_PASSWORD" \
        "$RUST_IMAGE" /build/release/newerdb sql \
        --host newerdb --port 7432 --database NEWERDB "$@"
}

metrics() {
    curl -fsS "http://127.0.0.1:${METRICS_PORT}/metrics"
}

active_connections() {
    metrics | awk '$1 == "newerdb_active_connections" { print $2; exit }'
}

wait_ready() {
    local deadline=$((SECONDS + 120))
    while (( SECONDS < deadline )); do
        if curl -fsS "http://127.0.0.1:${METRICS_PORT}/readyz" >/dev/null 2>&1; then
            log "newerdbd is ready"
            return 0
        fi
        local state
        state="$(docker inspect -f '{{.State.Status}}' "$NODE_NAME" 2>/dev/null || true)"
        if [[ "$state" == "exited" || "$state" == "dead" ]]; then
            die "newerdbd exited before readiness (state=$state)"
        fi
        sleep 1
    done
    die "newerdbd did not become ready on metrics port $METRICS_PORT"
}

wait_saturated() {
    local deadline=$((SECONDS + 120))
    while (( SECONDS < deadline )); do
        local active
        active="$(active_connections 2>/dev/null || true)"
        if [[ "$active" == "256" ]]; then
            log "all 256 SQL connections are held"
            return 0
        fi
        if ! kill -0 "$BASELINE_PID" >/dev/null 2>&1; then
            set +e
            wait "$BASELINE_PID"
            local baseline_status=$?
            set -e
            BASELINE_PID=""
            die "OLTP baseline exited before saturation (status=$baseline_status)"
        fi
        sleep 1
    done
    die "baseline did not hold 256 SQL connections within 120 seconds"
}

run_257_probe() {
    set +e
    run_host_cli -c 'SELECT 1;' >"$EXTRA_LOG" 2>&1
    local status=$?
    set -e
    if [[ "$status" -eq 0 ]]; then
        die "257th connection unexpectedly succeeded while 256 were held"
    fi
    [[ -s "$EXTRA_LOG" ]] || die "257th connection failed without a protocol/client diagnostic"
    log "257th connection was rejected (client exit=$status)"
}

run_reconnect_probe() {
    local attempts=0
    while (( attempts < 20 )); do
        attempts=$((attempts + 1))
        if run_host_cli -c 'SELECT 1;' >"$RECONNECT_LOG" 2>&1; then
            log "fresh authenticated connection succeeded after release"
            return 0
        fi
        sleep 1
    done
    sanitize <"$RECONNECT_LOG" >&2 || true
    die "fresh authenticated connection did not succeed after 20 attempts"
}

require_commands
: >"$RESULTS"
CURRENT_PHASE="initialization"
log "OrbStack Docker server: $(docker version --format '{{.Server.Version}}')"
log "run=$RUN_ID rows=$ROWS connections=$CONNECTIONS active=$ACTIVE_CONNECTIONS duration_secs=$DURATION_SECS"
log "artifacts=$ARTIFACT_DIR"

write_config

CURRENT_PHASE="build"
log "building release newerdbd, newerdb CLI, and OLTP baseline inside OrbStack"
if ! docker run --rm --name "$BUILD_NAME" \
    -v "$REPO_ROOT:/workspace:ro" -v "$BUILD_TARGET:/build" -w /workspace \
    "${CARGO_HOME_MOUNT[@]}" \
    -e CARGO_TARGET_DIR=/build -e RUSTUP_TOOLCHAIN=1.97.1 \
    "${CARGO_HOME_ENV[@]}" "$RUST_IMAGE" \
    sh -c 'cargo build --release --workspace && cargo test --release -p newerdbd --test oltp_baseline --no-run' \
    >"$BUILD_LOG" 2>&1; then
    tail -n 120 "$BUILD_LOG" >&2 || true
    die "OrbStack build failed; see $BUILD_LOG"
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

CURRENT_PHASE="admin-init"
log "initializing and checking the unique MinIO object prefix"
run_admin admin init --backend s3 --root "$ROOT_PREFIX" --bucket "$BUCKET" \
    --endpoint http://minio:9000 --instance-id "$INSTANCE_ID" >/dev/null
run_admin admin check --backend s3 --root "$ROOT_PREFIX" --bucket "$BUCKET" \
    --endpoint http://minio:9000 >/dev/null

CURRENT_PHASE="daemon-start"
log "starting read-only newerdbd with max_connections=256"
docker run -d --name "$NODE_NAME" --network "$NETWORK" --network-alias newerdb \
    -p "${SQL_PORT}:7432" -p "${METRICS_PORT}:7433" \
    --read-only --tmpfs /tmp:rw,nosuid,nodev,size=64m \
    --tmpfs /var/lib/newerdb:rw,nosuid,nodev,size=128m \
    -v "$BUILD_TARGET:/build:ro" -v "$CONFIG:/run/newerdb/config.toml:ro" \
    -e "AWS_ACCESS_KEY_ID=$MINIO_USER" \
    -e "AWS_SECRET_ACCESS_KEY=$MINIO_PASSWORD" \
    -e "NEWERDB_NODE_ID=node-$RUN_ID" \
    -e "NEWERDB_BOOTSTRAP_USER=$BOOTSTRAP_USER" \
    -e "NEWERDB_BOOTSTRAP_PASSWORD=$BOOTSTRAP_PASSWORD" \
    "$RUST_IMAGE" /build/release/newerdbd --config /run/newerdb/config.toml \
    >"$DAEMON_LOG" 2>&1
[[ "$(docker inspect -f '{{.HostConfig.ReadonlyRootfs}}' "$NODE_NAME")" == "true" ]] \
    || die "newerdbd container root filesystem is not read-only"
wait_ready

CURRENT_PHASE="baseline"
log "starting ignored baseline in a disposable client container"
docker run --rm --name "$BASELINE_NAME" --add-host host.docker.internal:host-gateway \
    --network "$NETWORK" -v "$REPO_ROOT:/workspace" -v "$BUILD_TARGET:/build" -v "$ARTIFACT_DIR:/results" \
    "${CARGO_HOME_MOUNT[@]}" -w /workspace -e CARGO_TARGET_DIR=/build \
    "${CARGO_HOME_ENV[@]}" \
    -e NEWERDB_OLTP_ROWS="$ROWS" \
    -e NEWERDB_OLTP_CONNECTIONS="$CONNECTIONS" \
    -e NEWERDB_OLTP_ACTIVE_CONNECTIONS="$ACTIVE_CONNECTIONS" \
    -e NEWERDB_OLTP_ROUNDS="$ROUNDS" \
    -e NEWERDB_OLTP_DURATION_SECS="$DURATION_SECS" \
    -e NEWERDB_OLTP_BATCH_ROWS="$BATCH_ROWS" \
    -e NEWERDB_OLTP_ADDR="newerdb:7432" \
    -e NEWERDB_OLTP_METRICS_ADDR="newerdb:7433" \
    -e NEWERDB_OLTP_DATABASE=NEWERDB \
    -e NEWERDB_OLTP_USER="$BOOTSTRAP_USER" \
    -e NEWERDB_OLTP_PASSWORD="$BOOTSTRAP_PASSWORD" \
    -e NEWERDB_OLTP_TABLE="$TABLE" \
    -e NEWERDB_OLTP_RESULT_DIR=/results \
    -e RUST_BACKTRACE=1 -e RUSTUP_TOOLCHAIN=1.97.1 \
    "${CARGO_HOME_ENV[@]}" "$RUST_IMAGE" \
    cargo test --release -p newerdbd --test oltp_baseline oltp_baseline -- --ignored --nocapture \
    >"$BASELINE_LOG" 2>&1 &
BASELINE_PID=$!
wait_saturated

CURRENT_PHASE="saturated-probes"
metrics >"$ARTIFACT_DIR/metrics-saturated.prom"
docker stats --no-stream --format '{{.Name}}\t{{.CPUPerc}}\t{{.MemUsage}}\t{{.MemPerc}}' \
    "$NODE_NAME" "$MINIO_NAME" >"$ARTIFACT_DIR/docker-stats-saturated.tsv"
run_257_probe

log "waiting for the one-round baseline to finish and release all sessions"
set +e
wait "$BASELINE_PID"
BASELINE_STATUS=$?
set -e
BASELINE_PID=""
if [[ "$BASELINE_STATUS" -ne 0 ]]; then
    tail -n 120 "$BASELINE_LOG" >&2 || true
    die "OLTP baseline failed (status=$BASELINE_STATUS)"
fi
[[ -s "$ARTIFACT_DIR/oltp-baseline.json" ]] || die "baseline JSON report is missing"
metrics >"$ARTIFACT_DIR/metrics-released.prom"

CURRENT_PHASE="reconnect"
run_reconnect_probe

CURRENT_PHASE="report"
METRICS_SATURATED="$(awk '$1 == "newerdb_active_connections" { print $2; exit }' "$ARTIFACT_DIR/metrics-saturated.prom")"
METRICS_RELEASED="$(awk '$1 == "newerdb_active_connections" { print $2; exit }' "$ARTIFACT_DIR/metrics-released.prom")"
[[ "$METRICS_SATURATED" == "256" ]] || die "saturation metrics recorded active_connections=$METRICS_SATURATED"
[[ "$METRICS_RELEASED" == "0" ]] || die "release metrics recorded active_connections=$METRICS_RELEASED"

ROUND_SUMMARY="$(jq -r '.rounds[0] | [.operations, .errors, .unrecovered_errors, .conflict_retries, .protocol_errors, (.sqlstate_errors | tojson), (.rollback_sqlstate_errors | tojson), .tps, .p50_us, .p95_us, .p99_us, .metrics.query_errors_total, .metrics.commits_total, .metrics.wal_batches_total, .metrics.wal_transactions_total, .metrics.object_operations_read_total, .metrics.object_operations_write_total, .metrics.object_operations_delete_total, .metrics.object_operations_per_commit] | @tsv' "$ARTIFACT_DIR/oltp-baseline.json")"
IFS=$'\t' read -r OPS ERRORS UNRECOVERED_ERRORS CONFLICT_RETRIES PROTOCOL_ERRORS SQLSTATE_ERRORS ROLLBACK_SQLSTATE_ERRORS TPS P50 P95 P99 QUERY_ERRORS COMMITS WAL_BATCHES WAL_TRANSACTIONS OBJECT_READS OBJECT_WRITES OBJECT_DELETES OBJECT_OPS_PER_COMMIT <<<"$ROUND_SUMMARY"
if [[ "$ERRORS" != "0" || "$UNRECOVERED_ERRORS" != "0" || "$PROTOCOL_ERRORS" != "0" ]]; then
    die "baseline reported errors=$ERRORS unrecovered_errors=$UNRECOVERED_ERRORS protocol_errors=$PROTOCOL_ERRORS conflict_retries=$CONFLICT_RETRIES sqlstate_errors=$SQLSTATE_ERRORS query_errors=$QUERY_ERRORS"
fi

STATS_SUMMARY="$(cat "$ARTIFACT_DIR/docker-stats-saturated.tsv")"
{
    printf '# OrbStack MinIO connection-saturation smoke\n\n'
    printf '## Result\n\n'
    printf 'PASS: a real read-only `newerdbd` process backed by a disposable OrbStack MinIO served the ignored OLTP baseline and enforced the 256-connection limit.\n\n'
    printf '%s\n' '- Finished: '"$(date -u +%Y-%m-%dT%H:%M:%SZ)"
    printf '%s\n' '- Build profile: `release` for the daemon, CLI, and benchmark runner.'
    printf '%s\n' '- Read-only root filesystem: `true` (daemon container inspection).'
    printf '%s\n' '- Configured SQL connection limit: `256`; sustained authenticated SQL sessions: `256`; active workers: `64`.'
    printf '%s\n' '- 257th authenticated protocol connection: rejected with a non-zero CLI result while all 256 sessions were held.'
    printf '%s\n' '- Fresh authenticated connection after baseline release: succeeded.'
    printf '%s\n' '- Saturation/release gauges: `newerdb_active_connections saturated='"$METRICS_SATURATED"'`, released='"$METRICS_RELEASED"'`.'
    printf '%s\n' '- Error classification: `conflict_retries='"$CONFLICT_RETRIES"'`, `unrecovered_errors='"$UNRECOVERED_ERRORS"'`, `protocol_errors='"$PROTOCOL_ERRORS"'`, `sqlstate_errors='"$SQLSTATE_ERRORS"'`, `rollback_sqlstate_errors='"$ROLLBACK_SQLSTATE_ERRORS"'`.'
    printf '\n### OLTP result\n\n'
    printf '| rows | connections | active | rounds | duration | operations | errors | conflict retries | unrecovered errors | protocol errors | TPS | p50 | p95 | p99 |\n'
    printf '|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|\n'
    printf '| %s | 256 | 64 | 1 | %ss | %s | %s | %s | %s | %s | %.3f | %sus | %sus | %sus |\n' "$ROWS" "$DURATION_SECS" "$OPS" "$ERRORS" "$CONFLICT_RETRIES" "$UNRECOVERED_ERRORS" "$PROTOCOL_ERRORS" "$TPS" "$P50" "$P95" "$P99"
    printf '\n### Durable/object-store and transaction counters\n\n'
    printf '| query errors | commits | WAL batches | WAL transactions | object reads | object writes | object deletes | object operations/commit |\n'
    printf '|---:|---:|---:|---:|---:|---:|---:|---:|\n'
    printf '| %s | %s | %s | %s | %s | %s | %s | %s |\n' "$QUERY_ERRORS" "$COMMITS" "$WAL_BATCHES" "$WAL_TRANSACTIONS" "$OBJECT_READS" "$OBJECT_WRITES" "$OBJECT_DELETES" "$OBJECT_OPS_PER_COMMIT"
    printf '\n### CPU/memory observation\n\n```text\n%s\n```\n' "$STATS_SUMMARY"
    printf '### Raw evidence\n\n'
    printf '%s\n' "- Baseline JSON: \`$ARTIFACT_DIR/oltp-baseline.json\`"
    printf '%s\n' "- Baseline TSV: \`$ARTIFACT_DIR/oltp-baseline.tsv\`"
    printf '%s\n' "- Baseline log: \`$BASELINE_LOG\`"
    printf '%s\n' "- Saturation metrics: \`$ARTIFACT_DIR/metrics-saturated.prom\`"
    printf '%s\n' "- Release metrics: \`$ARTIFACT_DIR/metrics-released.prom\`"
    printf '%s\n' "- CPU/memory sample: \`$ARTIFACT_DIR/docker-stats-saturated.tsv\`"
    printf '%s\n' "- 257th connection diagnostic: \`$EXTRA_LOG\`"
    printf '%s\n' "- Post-release reconnect diagnostic: \`$RECONNECT_LOG\`"
    printf '%s\n' "- Cleanup check: \`$ARTIFACT_DIR/cleanup-check.txt\`"
    printf '\n### Scope boundary\n\n'
    printf '%s\n' 'This is a short 100,000-row × 256-connection × 64-active × one-round smoke only. It is not the requested 10,000,000-row × 256-connection × 64-active × 3-round × 600-second performance gate, nor a 1 TiB or three-round regression result.'
    printf '%s\n' 'MinIO credentials, bootstrap password, and per-run object-store prefix credentials were generated/injected ephemerally and are not recorded here. The MinIO volume, network, daemon, and client containers are removed by the trap; the raw benchmark artifacts remain under the target path above for inspection.'
} >"$RESULTS"

log "PASS; result=$RESULTS"
