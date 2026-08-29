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
PROFILE="${NEWERDB_SATURATION_PROFILE:-smoke}"
if [[ "$PROFILE" == "formal" ]]; then
    DEFAULT_ROWS=10000000
    DEFAULT_ROUNDS=3
    DEFAULT_DURATION_SECS=600
else
    DEFAULT_ROWS=100000
    DEFAULT_ROUNDS=1
    DEFAULT_DURATION_SECS=60
fi
ROWS="${NEWERDB_SATURATION_ROWS:-$DEFAULT_ROWS}"
CONNECTIONS="${NEWERDB_SATURATION_CONNECTIONS:-256}"
ACTIVE_CONNECTIONS="${NEWERDB_SATURATION_ACTIVE_CONNECTIONS:-64}"
ROUNDS="${NEWERDB_SATURATION_ROUNDS:-$DEFAULT_ROUNDS}"
DURATION_SECS="${NEWERDB_SATURATION_DURATION_SECS:-$DEFAULT_DURATION_SECS}"
BATCH_ROWS="${NEWERDB_SATURATION_BATCH_ROWS:-1000}"
RESULTS="${NEWERDB_SATURATION_RESULTS:-}"
ARTIFACT_DIR="${NEWERDB_SATURATION_ARTIFACT_DIR:-}"
CARGO_HOME_DIR="${NEWERDB_SATURATION_CARGO_HOME:-}"
BUILD_TARGET_DIR="${NEWERDB_SATURATION_BUILD_TARGET:-}"
CA_BUNDLE_PATH="${NEWERDB_ACCEPTANCE_CA_BUNDLE:-}"
SYNTAX_ONLY=0

usage() {
    cat <<'EOF'
Usage: scripts/acceptance/minio-saturation-smoke.sh [options]

Runs the release-profile MinIO connection-saturation and OLTP gate.

Options:
  --formal           Run exactly 10M rows, 256 connections, 64 active workers,
                     three 600-second rounds, and enforce the 15% stability gate.
  --syntax-only      Validate the script without starting Docker resources.
  --duration-secs N   Override the active workload duration.
  --run-id ID         Override the unique Docker/resource suffix.
  --results PATH      Write the Markdown result to PATH.
  --artifact-dir PATH Write raw JSON, metrics, logs, and cleanup evidence to PATH.
  --cargo-home PATH   Reuse a writable Cargo dependency cache.
  --build-target PATH Reuse a writable Linux Cargo target directory.
  -h, --help          Show this help.
EOF
}

while (($# > 0)); do
    case "$1" in
        --formal)
            PROFILE=formal
            ROWS="${NEWERDB_SATURATION_ROWS:-10000000}"
            CONNECTIONS="${NEWERDB_SATURATION_CONNECTIONS:-256}"
            ACTIVE_CONNECTIONS="${NEWERDB_SATURATION_ACTIVE_CONNECTIONS:-64}"
            ROUNDS="${NEWERDB_SATURATION_ROUNDS:-3}"
            DURATION_SECS="${NEWERDB_SATURATION_DURATION_SECS:-600}"
            shift
            ;;
        --syntax-only)
            SYNTAX_ONLY=1
            shift
            ;;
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
        --build-target)
            [[ $# -ge 2 ]] || { printf '%s\n' '--build-target requires a value' >&2; exit 1; }
            BUILD_TARGET_DIR="$2"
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

if ((SYNTAX_ONLY)); then
    bash -n "${BASH_SOURCE[0]}"
    printf '[minio-saturation] shell syntax is valid\n'
    exit 0
fi

NETWORK="newerdb-saturation-${RUN_ID}"
MINIO_NAME="newerdb-saturation-minio-${RUN_ID}"
MINIO_VOLUME="newerdb-saturation-minio-data-${RUN_ID}"
NODE_NAME="newerdb-saturation-node-${RUN_ID}"
BUILD_NAME="newerdb-saturation-build-${RUN_ID}"
BASELINE_NAME="newerdb-saturation-baseline-${RUN_ID}"
MC_NAME="newerdb-saturation-mc-${RUN_ID}"
ADMIN_NAME="newerdb-saturation-admin-${RUN_ID}"
HOST_CLI_NAME="newerdb-saturation-cli-${RUN_ID}"

SQL_PORT="${NEWERDB_SATURATION_SQL_PORT:-17472}"
METRICS_PORT="${NEWERDB_SATURATION_METRICS_PORT:-17473}"
BUCKET="${NEWERDB_SATURATION_BUCKET:-newerdb}"
ROOT_PREFIX="${NEWERDB_SATURATION_ROOT:-acceptance/minio-saturation-${RUN_ID}}"
INSTANCE_ID="${NEWERDB_SATURATION_INSTANCE_ID:-minio-saturation-${RUN_ID}}"
NODE_ID="${NEWERDB_SATURATION_NODE_ID:-node-${RUN_ID}}"

MINIO_USER="${NEWERDB_SATURATION_MINIO_USER:-n$(openssl rand -hex 8)}"
MINIO_PASSWORD="${NEWERDB_SATURATION_MINIO_PASSWORD:-p$(openssl rand -hex 24)}"
BOOTSTRAP_USER="${NEWERDB_SATURATION_USER:-ADMIN}"
BOOTSTRAP_PASSWORD="${NEWERDB_SATURATION_PASSWORD:-p$(openssl rand -hex 24)}"
CLIENT_READ_TIMEOUT_SECONDS="${NEWERDB_SATURATION_CLIENT_READ_TIMEOUT_SECS:-3600}"
MAX_COMPETING_CPU_PERCENT="${NEWERDB_SATURATION_MAX_COMPETING_CPU_PERCENT:-100}"
NODE_CPUS="${NEWERDB_SATURATION_NODE_CPUS:-4}"
NODE_MEMORY="${NEWERDB_SATURATION_NODE_MEMORY:-8g}"
FORMAL_MAX_MEDIAN_P95_US="${NEWERDB_SATURATION_MAX_MEDIAN_P95_US:-205440}"
FORMAL_MIN_MEDIAN_TPS="${NEWERDB_SATURATION_MIN_MEDIAN_TPS:-380.483}"

TABLE_SUFFIX="${RUN_ID//[^a-zA-Z0-9_]/_}"
TABLE="${NEWERDB_SATURATION_TABLE:-__NEWERDB_SATURATION_${TABLE_SUFFIX}}"

TMP_ROOT="$(mktemp -d "${TMPDIR:-/tmp}/newerdb-saturation.XXXXXX")"
if [[ -n "$BUILD_TARGET_DIR" ]]; then
    if [[ "$BUILD_TARGET_DIR" != /* ]]; then
        BUILD_TARGET_DIR="$REPO_ROOT/$BUILD_TARGET_DIR"
    fi
    BUILD_TARGET="$BUILD_TARGET_DIR"
else
    BUILD_TARGET="$TMP_ROOT/target"
fi
CONFIG="$TMP_ROOT/node.toml"
if [[ "$PROFILE" == "formal" ]]; then
    RESULTS="${RESULTS:-$REPO_ROOT/.workflow/newerdb-single-node/results/minio-oltp-formal.md}"
    ARTIFACT_DIR="${ARTIFACT_DIR:-$REPO_ROOT/target/minio-oltp-formal-$RUN_ID}"
else
    RESULTS="${RESULTS:-$REPO_ROOT/.workflow/newerdb-single-node/results/minio-saturation-smoke.md}"
    ARTIFACT_DIR="${ARTIFACT_DIR:-$REPO_ROOT/target/minio-saturation-smoke-$RUN_ID}"
fi
if [[ "$RESULTS" != /* ]]; then
    RESULTS="$REPO_ROOT/$RESULTS"
fi
if [[ "$ARTIFACT_DIR" != /* ]]; then
    ARTIFACT_DIR="$REPO_ROOT/$ARTIFACT_DIR"
fi
BUILD_LOG="$ARTIFACT_DIR/build.log"
DAEMON_LOG="$ARTIFACT_DIR/daemon.log"
BASELINE_LOG="$ARTIFACT_DIR/oltp-baseline.log"
EXTRA_LOG="$ARTIFACT_DIR/connection-257.log"
RECONNECT_LOG="$ARTIFACT_DIR/reconnect.log"
PRE_RESTART_DAEMON_LOG="$ARTIFACT_DIR/daemon-before-restart.log"
PROCESS_RESTART_LOG="$ARTIFACT_DIR/process-restart.log"
RESOURCE_SAMPLER_ERRORS="$ARTIFACT_DIR/resource-sampler-errors.log"
ENVIRONMENT_PRESSURE="$ARTIFACT_DIR/environment-pressure.log"
NODE_STATE="$ARTIFACT_DIR/node-container-state.json"
MINIO_STATE="$ARTIFACT_DIR/minio-container-state.json"
BASELINE_STATE="$ARTIFACT_DIR/baseline-container-state.json"
NODE_RESOURCE_CONFIG="$ARTIFACT_DIR/node-resource-config.json"
mkdir -p "$BUILD_TARGET" "$ARTIFACT_DIR" "$(dirname "$RESULTS")"

CARGO_HOME_MOUNT=()
CARGO_HOME_ENV=()
if [[ -n "$CARGO_HOME_DIR" ]]; then
    mkdir -p "$CARGO_HOME_DIR"
    CARGO_HOME_MOUNT=(-v "$CARGO_HOME_DIR:/cargo-home")
    CARGO_HOME_ENV=(-e CARGO_HOME=/cargo-home)
fi

CA_BUNDLE_MOUNT=()
CA_BUNDLE_ENV=()
if [[ -n "$CA_BUNDLE_PATH" ]]; then
    if [[ "$CA_BUNDLE_PATH" != /* ]]; then
        CA_BUNDLE_PATH="$REPO_ROOT/$CA_BUNDLE_PATH"
    fi
    [[ -r "$CA_BUNDLE_PATH" ]] || {
        printf 'acceptance CA bundle is not readable: %s\n' "$CA_BUNDLE_PATH" >&2
        exit 1
    }
    CA_BUNDLE_MOUNT=(-v "$CA_BUNDLE_PATH:/etc/ssl/certs/newerdb-host-ca-bundle.crt:ro")
    CA_BUNDLE_ENV=(
        -e SSL_CERT_FILE=/etc/ssl/certs/newerdb-host-ca-bundle.crt
        -e CARGO_HTTP_CAINFO=/etc/ssl/certs/newerdb-host-ca-bundle.crt
    )
fi

SAMPLER_PID=""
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

capture_container_state() {
    local name="$1"
    local output="$2"
    docker inspect -f '{{json .State}}' "$name" >"$output" 2>/dev/null \
        || printf '{"missing":true}\n' >"$output"
}

list_competing_containers() {
    docker stats --no-stream --format '{{.Name}}\t{{.CPUPerc}}\t{{.MemUsage}}' \
        | awk -F '\t' \
            -v node="$NODE_NAME" -v minio="$MINIO_NAME" -v baseline="$BASELINE_NAME" \
            -v build="$BUILD_NAME" -v mc="$MC_NAME" -v admin="$ADMIN_NAME" \
            -v cli="$HOST_CLI_NAME" -v max_cpu="$MAX_COMPETING_CPU_PERCENT" '
            function usage_kib(value, amount) {
                split(value, parts, " / ")
                value = parts[1]
                amount = value + 0
                if (value ~ /GiB$/) return amount * 1024 * 1024
                if (value ~ /MiB$/) return amount * 1024
                if (value ~ /KiB$/) return amount
                return amount / 1024
            }
            function cpu_percent(value) {
                sub(/%$/, "", value)
                return value + 0
            }
            $1 != node && $1 != minio && $1 != baseline && $1 != build \
                && $1 != mc && $1 != admin && $1 != cli \
                && (usage_kib($3) >= 1024 * 1024 || cpu_percent($2) >= max_cpu) {
                print
            }
        '
}

runtime_memory_limit_bytes() {
    local docker_limit cgroup_limit
    docker_limit="$(docker info --format '{{.MemTotal}}')"
    if [[ -r /sys/fs/cgroup/memory.max ]]; then
        cgroup_limit="$(< /sys/fs/cgroup/memory.max)"
        if [[ "$cgroup_limit" =~ ^[0-9]+$ ]] && (( cgroup_limit > 0 && cgroup_limit < docker_limit )); then
            printf '%s\n' "$cgroup_limit"
            return
        fi
    fi
    printf '%s\n' "$docker_limit"
}

runtime_cpu_limit() {
    local docker_cpus quota period cgroup_cpus
    docker_cpus="$(docker info --format '{{.NCPU}}')"
    if [[ -r /sys/fs/cgroup/cpu.max ]]; then
        read -r quota period < /sys/fs/cgroup/cpu.max
        if [[ "$quota" =~ ^[0-9]+$ && "$period" =~ ^[0-9]+$ ]] && (( period > 0 )); then
            cgroup_cpus=$((quota / period))
            if (( cgroup_cpus > 0 && cgroup_cpus < docker_cpus )); then
                printf '%s\n' "$cgroup_cpus"
                return
            fi
        fi
    fi
    printf '%s\n' "$docker_cpus"
}

runtime_available_memory_kib() {
    local probe_container="${1:-}" cgroup_limit cgroup_current
    if [[ -r /sys/fs/cgroup/memory.max && -r /sys/fs/cgroup/memory.current ]]; then
        cgroup_limit="$(< /sys/fs/cgroup/memory.max)"
        cgroup_current="$(< /sys/fs/cgroup/memory.current)"
        if [[ "$cgroup_limit" =~ ^[0-9]+$ && "$cgroup_current" =~ ^[0-9]+$ ]]; then
            if (( cgroup_limit > cgroup_current )); then
                printf '%s\n' "$(((cgroup_limit - cgroup_current) / 1024))"
            else
                printf '0\n'
            fi
            return
        fi
    fi
    if [[ -n "$probe_container" ]]; then
        docker exec "$probe_container" \
            awk '$1 == "MemAvailable:" { print $2; exit }' /proc/meminfo
    else
        docker run --rm --read-only "$RUST_IMAGE" \
            awk '$1 == "MemAvailable:" { print $2; exit }' /proc/meminfo
    fi
}

cleanup() {
    local status=$?
    set +e

    if [[ -n "$SAMPLER_PID" ]]; then
        kill "$SAMPLER_PID" >/dev/null 2>&1 || true
        wait "$SAMPLER_PID" >/dev/null 2>&1 || true
        SAMPLER_PID=""
    fi

    capture_container_state "$NODE_NAME" "$NODE_STATE"
    capture_container_state "$MINIO_NAME" "$MINIO_STATE"
    capture_container_state "$BASELINE_NAME" "$BASELINE_STATE"
    docker logs "$BASELINE_NAME" >"$BASELINE_LOG" 2>&1 || true
    docker logs "$NODE_NAME" >"$DAEMON_LOG" 2>&1 || true

    if [[ "$status" -ne 0 ]]; then
        report "## Result: FAIL"
        report ""
        report "- Finished: $(date -u +%Y-%m-%dT%H:%M:%SZ)"
        report "- Failure phase: $CURRENT_PHASE"
        report "- Exit status: $status"
        report "- The $PROFILE 256-connection/64-active gate did not complete all assertions."
        report ""
        report "### Failure diagnostics"
        report ""
        report "- Build log: \`$BUILD_LOG\`"
        report "- Daemon log: \`$DAEMON_LOG\`"
        report "- Baseline log: \`$BASELINE_LOG\`"
        report "- Daemon container state (including OOM and exit status): \`$NODE_STATE\`"
        report "- Baseline container state: \`$BASELINE_STATE\`"
        report "- MinIO container state: \`$MINIO_STATE\`"
        report "- Competing-container evidence: \`$ENVIRONMENT_PRESSURE\`"
        if [[ -s "$ARTIFACT_DIR/oltp-baseline.json" ]]; then
            report ""
            report "### Baseline summary"
            report '```json'
            jq '.rounds | map({round, operations, errors, unrecovered_errors, conflict_retries, protocol_errors, sqlstate_errors, rollback_sqlstate_errors, metrics: {query_errors_total: .metrics.query_errors_total, commits_total: .metrics.commits_total}})' \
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

    docker rm -f "$BASELINE_NAME" "$NODE_NAME" "$MINIO_NAME" "$MC_NAME" \
        "$ADMIN_NAME" "$HOST_CLI_NAME" >/dev/null 2>&1 || true
    docker network rm "$NETWORK" >/dev/null 2>&1 || true
    docker volume rm "$MINIO_VOLUME" >/dev/null 2>&1 || true

    {
        printf 'containers-after-cleanup\n'
        docker ps -a --format '{{.Names}}' | rg "^(newerdb-saturation-(minio|node|baseline|build|mc|admin|cli)-${RUN_ID})$" || true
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

require_commands() {
    command -v docker >/dev/null 2>&1 || die "docker is required (OrbStack Docker context expected)"
    command -v curl >/dev/null 2>&1 || die "curl is required for readiness checks"
    command -v openssl >/dev/null 2>&1 || die "openssl is required for per-run credentials"
    command -v jq >/dev/null 2>&1 || die "jq is required for the machine-readable baseline summary"
    docker info >/dev/null 2>&1 || die "Docker daemon is not reachable; start OrbStack first"
    [[ "$PROFILE" == "smoke" || "$PROFILE" == "formal" ]] || die "profile must be smoke or formal"
    [[ "$ROWS" =~ ^[0-9]+$ && "$ROWS" -gt 0 ]] || die "rows must be a positive integer"
    [[ "$CONNECTIONS" == 256 ]] || die "$PROFILE gate requires exactly 256 connections"
    [[ "$ACTIVE_CONNECTIONS" == 64 ]] || die "$PROFILE gate requires exactly 64 active workers"
    [[ "$DURATION_SECS" =~ ^[0-9]+$ && "$DURATION_SECS" -gt 0 ]] || die "duration must be a positive integer"
    if [[ "$PROFILE" == "formal" ]]; then
        [[ "$ROWS" == 10000000 ]] || die "formal gate requires exactly 10,000,000 rows"
        [[ "$ROUNDS" == 3 ]] || die "formal gate requires exactly three rounds"
        [[ "$DURATION_SECS" == 600 ]] || die "formal gate requires exactly 600 seconds per round"
        [[ "$NODE_CPUS" == "4" ]] || die "formal gate requires exactly 4 NewerDB CPUs"
        [[ "$NODE_MEMORY" == "8g" ]] || die "formal gate requires exactly 8g NewerDB memory"
        [[ "$FORMAL_MAX_MEDIAN_P95_US" == "205440" ]] \
            || die "formal gate requires median p95 at most 205440us"
        [[ "$FORMAL_MIN_MEDIAN_TPS" == "380.483" ]] \
            || die "formal gate requires median TPS at least 380.483"
    else
        [[ "$ROUNDS" == 1 ]] || die "smoke gate requires exactly one round"
    fi

    local minimum_free_gib docker_memory docker_cpus available_kib required_kib
    local minimum_available_gib memory_available_kib required_available_kib competing_containers
    if [[ "$PROFILE" == "formal" ]]; then
        minimum_free_gib="${NEWERDB_SATURATION_MIN_FREE_GIB:-100}"
    else
        minimum_free_gib="${NEWERDB_SATURATION_MIN_FREE_GIB:-5}"
    fi
    [[ "$minimum_free_gib" =~ ^[0-9]+$ && "$minimum_free_gib" -gt 0 ]] \
        || die "minimum free GiB must be a positive integer"
    available_kib="$(df -Pk "$REPO_ROOT" | awk 'NR == 2 { print $4 }')"
    required_kib=$((minimum_free_gib * 1024 * 1024))
    (( available_kib >= required_kib )) \
        || die "preflight requires ${minimum_free_gib} GiB free; only $((available_kib / 1024 / 1024)) GiB is available"
    [[ "$MAX_COMPETING_CPU_PERCENT" =~ ^[0-9]+$ ]] && (( MAX_COMPETING_CPU_PERCENT >= 1 )) \
        || die "maximum competing CPU percent must be a positive integer"
    docker_memory="$(runtime_memory_limit_bytes)"
    docker_cpus="$(runtime_cpu_limit)"
    if [[ "$PROFILE" == "formal" ]] || (( ROWS >= 10000000 )); then
        (( docker_memory >= 12 * 1024 * 1024 * 1024 )) \
            || die "10M/formal runs require at least 12 GiB of OrbStack memory so the 8 GiB NewerDB limit and MinIO/system overhead are isolated"
        (( docker_cpus >= 8 )) \
            || die "10M/formal runs require at least 8 runtime CPUs so the exact 4-CPU NewerDB cgroup does not contend with MinIO and the load generator"
        minimum_available_gib="${NEWERDB_SATURATION_MIN_AVAILABLE_GIB:-9}"
        [[ "$minimum_available_gib" =~ ^[0-9]+$ && "$minimum_available_gib" -gt 0 ]] \
            || die "minimum available GiB must be a positive integer"
        memory_available_kib="$(runtime_available_memory_kib)"
        required_available_kib=$((minimum_available_gib * 1024 * 1024))
        [[ "$memory_available_kib" =~ ^[0-9]+$ ]] \
            || die "could not read OrbStack MemAvailable"
        (( memory_available_kib >= required_available_kib )) \
            || die "10M/formal runs require ${minimum_available_gib} GiB available OrbStack memory; only $((memory_available_kib / 1024 / 1024)) GiB is available"
        competing_containers="$(list_competing_containers)"
        [[ -z "$competing_containers" ]] \
            || die "10M/formal runs require an uncontended OrbStack; a competing container uses at least 1 GiB or ${MAX_COMPETING_CPU_PERCENT}% CPU: $competing_containers"
    fi
    [[ "$CLIENT_READ_TIMEOUT_SECONDS" =~ ^[0-9]+$ ]] \
        && (( CLIENT_READ_TIMEOUT_SECONDS >= 1 && CLIENT_READ_TIMEOUT_SECONDS <= 86400 )) \
        || die "client read timeout must be between 1 and 86400 seconds"
}

sample_resources() {
    local output="$ARTIFACT_DIR/resource-samples.tsv"
    printf 'timestamp_epoch\tnode_rss_kib\tminio_rss_kib\tvm_available_kib\tdocker_stats\tqueries_total\tcommits_total\tobject_reads_total\tobject_writes_total\tcache_hits_total\tcache_misses_total\twal_batches_total\tcheckpoint_in_progress\tcheckpoint_success_total\tcheckpoint_failure_total\tcheckpoint_last_duration_seconds\tstorage_stat_total\tstorage_stat_duration_seconds_total\tstorage_get_total\tstorage_get_duration_seconds_total\tstorage_put_immutable_total\tstorage_put_immutable_duration_seconds_total\tstorage_head_cas_total\tstorage_head_cas_duration_seconds_total\tdurable_publish_total\tdurable_publish_duration_seconds_total\n' >"$output"
    : >"$RESOURCE_SAMPLER_ERRORS"
    : >"$ENVIRONMENT_PRESSURE"
    while true; do
        local timestamp node_rss minio_rss vm_available stats state metrics_snapshot metrics_values
        state="$(docker inspect -f '{{.State.Running}}' "$NODE_NAME" 2>/dev/null || true)"
        [[ "$state" == "true" ]] || return 0
        timestamp="$(date +%s)"
        node_rss="$(docker exec "$NODE_NAME" cat /proc/1/status 2>>"$RESOURCE_SAMPLER_ERRORS" \
            | awk '$1 == "VmRSS:" && $2 ~ /^[0-9]+$/ { print $2; found = 1; exit } END { if (!found) exit 1 }' \
            || true)"
        minio_rss="$(docker exec "$MINIO_NAME" cat /proc/1/status 2>>"$RESOURCE_SAMPLER_ERRORS" \
            | awk '$1 == "VmRSS:" && $2 ~ /^[0-9]+$/ { print $2; found = 1; exit } END { if (!found) exit 1 }' \
            || true)"
        vm_available="$(runtime_available_memory_kib \
            2>>"$RESOURCE_SAMPLER_ERRORS" || true)"
        stats="$(docker stats --no-stream --format '{{.Name}}={{.CPUPerc}},{{.MemUsage}},{{.MemPerc}}' "$NODE_NAME" "$MINIO_NAME" 2>/dev/null | paste -sd ';' -)"
        metrics_snapshot="$(metrics 2>>"$RESOURCE_SAMPLER_ERRORS" || true)"
        metrics_values="$(printf '%s\n' "$metrics_snapshot" | awk '
            $1 == "newerdb_queries_total" { queries = $2 }
            $1 == "newerdb_commits_total" { commits = $2 }
            $1 == "newerdb_object_operations_total{operation=\"read\"}" { object_reads = $2 }
            $1 == "newerdb_object_operations_total{operation=\"write\"}" { object_writes = $2 }
            $1 == "newerdb_block_cache_access_total{result=\"hit\"}" { cache_hits = $2 }
            $1 == "newerdb_block_cache_access_total{result=\"miss\"}" { cache_misses = $2 }
            $1 == "newerdb_wal_batches_total" { wal_batches = $2 }
            $1 == "newerdb_checkpoint_in_progress" { checkpoint_in_progress = $2 }
            $1 == "newerdb_checkpoints_total{result=\"success\"}" { checkpoint_success = $2 }
            $1 == "newerdb_checkpoints_total{result=\"failure\"}" { checkpoint_failure = $2 }
            $1 == "newerdb_checkpoint_last_duration_seconds" { checkpoint_last_duration = $2 }
            $1 == "newerdb_storage_requests_total{operation=\"stat\"}" { storage_stat = $2 }
            $1 == "newerdb_storage_request_duration_seconds_total{operation=\"stat\"}" { storage_stat_duration = $2 }
            $1 == "newerdb_storage_requests_total{operation=\"get\"}" { storage_get = $2 }
            $1 == "newerdb_storage_request_duration_seconds_total{operation=\"get\"}" { storage_get_duration = $2 }
            $1 == "newerdb_storage_requests_total{operation=\"put_immutable\"}" { storage_put_immutable = $2 }
            $1 == "newerdb_storage_request_duration_seconds_total{operation=\"put_immutable\"}" { storage_put_immutable_duration = $2 }
            $1 == "newerdb_storage_requests_total{operation=\"head_cas\"}" { storage_head_cas = $2 }
            $1 == "newerdb_storage_request_duration_seconds_total{operation=\"head_cas\"}" { storage_head_cas_duration = $2 }
            $1 == "newerdb_durable_publish_total" { durable_publish = $2 }
            $1 == "newerdb_durable_publish_duration_seconds_total" { durable_publish_duration = $2 }
            END {
                printf "%s\t%s\t%s\t%s\t%s\t%s\t%s\t%s\t%s\t%s\t%s\t%s\t%s\t%s\t%s\t%s\t%s\t%s\t%s\t%s\t%s",
                    queries + 0, commits + 0, object_reads + 0, object_writes + 0,
                    cache_hits + 0, cache_misses + 0, wal_batches + 0,
                    checkpoint_in_progress + 0, checkpoint_success + 0,
                    checkpoint_failure + 0, checkpoint_last_duration + 0,
                    storage_stat + 0, storage_stat_duration + 0,
                    storage_get + 0, storage_get_duration + 0,
                    storage_put_immutable + 0, storage_put_immutable_duration + 0,
                    storage_head_cas + 0, storage_head_cas_duration + 0,
                    durable_publish + 0, durable_publish_duration + 0
            }
        ')"
        printf '%s\t%s\t%s\t%s\t%s\t%s\n' "$timestamp" "${node_rss:-0}" "${minio_rss:-0}" "${vm_available:-0}" "$stats" "$metrics_values" >>"$output"
        if [[ "$PROFILE" == "formal" ]] || (( ROWS >= 10000000 )); then
            local competitors
            competitors="$(list_competing_containers)"
            if [[ -n "$competitors" ]]; then
                printf 'timestamp_epoch=%s\n%s\n' "$timestamp" "$competitors" >"$ENVIRONMENT_PRESSURE"
                return 0
            fi
        fi
        sleep 10
    done
}

write_config() {
    printf '%s\n' \
        '[server]' \
        'listen = "0.0.0.0:7432"' \
        'metrics_listen = "0.0.0.0:7433"' \
        'allow_insecure_remote = true' \
        'max_connections = 256' \
        "client_read_timeout_seconds = $CLIENT_READ_TIMEOUT_SECONDS" \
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
    docker run --rm --name "$MC_NAME" --network "$NETWORK" --read-only \
        --tmpfs /tmp:rw,nosuid,nodev,size=16m \
        --tmpfs /root/.mc:rw,nosuid,nodev,size=4m \
        -e "MC_HOST_local=http://${MINIO_USER}:${MINIO_PASSWORD}@minio:9000" \
        "$MC_IMAGE" "$@"
}

run_admin() {
    docker run --rm --name "$ADMIN_NAME" --network "$NETWORK" --read-only \
        --tmpfs /tmp:rw,nosuid,nodev,size=16m \
        -v "$BUILD_TARGET:/build:ro" \
        -e "AWS_ACCESS_KEY_ID=$MINIO_USER" \
        -e "AWS_SECRET_ACCESS_KEY=$MINIO_PASSWORD" \
        -e "NEWERDB_BOOTSTRAP_USER=$BOOTSTRAP_USER" \
        -e "NEWERDB_BOOTSTRAP_PASSWORD=$BOOTSTRAP_PASSWORD" \
        "$RUST_IMAGE" /build/release/newerdb "$@"
}

run_host_cli() {
    docker run --rm --name "$HOST_CLI_NAME" --network "$NETWORK" --read-only \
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

start_node() {
    local node_id="$1"
    docker run -d --name "$NODE_NAME" --network "$NETWORK" --network-alias newerdb \
        -p "${SQL_PORT}:7432" -p "${METRICS_PORT}:7433" \
        --cpus "$NODE_CPUS" --memory "$NODE_MEMORY" --memory-swap "$NODE_MEMORY" \
        --read-only --tmpfs /tmp:rw,nosuid,nodev,size=64m \
        --tmpfs /var/lib/newerdb:rw,nosuid,nodev,size=128m \
        -v "$BUILD_TARGET:/build:ro" -v "$CONFIG:/run/newerdb/config.toml:ro" \
        -e "AWS_ACCESS_KEY_ID=$MINIO_USER" \
        -e "AWS_SECRET_ACCESS_KEY=$MINIO_PASSWORD" \
        -e "NEWERDB_NODE_ID=$node_id" \
        -e "NEWERDB_BOOTSTRAP_USER=$BOOTSTRAP_USER" \
        -e "NEWERDB_BOOTSTRAP_PASSWORD=$BOOTSTRAP_PASSWORD" \
        -e RUST_LOG=warn \
        "$RUST_IMAGE" /build/release/newerdbd --config /run/newerdb/config.toml \
        >"$DAEMON_LOG" 2>&1
    [[ "$(docker inspect -f '{{.HostConfig.ReadonlyRootfs}}' "$NODE_NAME")" == "true" ]] \
        || die "newerdbd container root filesystem is not read-only"
    docker inspect "$NODE_NAME" \
        | jq '.[0].HostConfig | {NanoCpus, Memory, MemorySwap, ReadonlyRootfs}' \
        >"$NODE_RESOURCE_CONFIG"
    if [[ "$PROFILE" == "formal" ]]; then
        jq -e '.NanoCpus == 4000000000 and .Memory == 8589934592 and .MemorySwap == 8589934592 and .ReadonlyRootfs == true' \
            "$NODE_RESOURCE_CONFIG" >/dev/null \
            || die "formal NewerDB container does not have the exact 4 CPU/8 GiB cgroup contract"
    fi
    wait_ready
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
        local state
        state="$(docker inspect -f '{{.State.Status}}' "$BASELINE_NAME" 2>/dev/null || true)"
        if [[ "$state" == "exited" || "$state" == "dead" ]]; then
            docker logs "$BASELINE_NAME" >"$BASELINE_LOG" 2>&1 || true
            local baseline_status
            baseline_status="$(docker inspect -f '{{.State.ExitCode}}' "$BASELINE_NAME" 2>/dev/null || true)"
            die "OLTP baseline exited before saturation (status=$baseline_status)"
        fi
        sleep 1
    done
    die "baseline did not hold 256 SQL connections within 120 seconds"
}

wait_baseline_container() {
    local preparation_budget=1800
    if [[ "$PROFILE" == "formal" ]] || (( ROWS >= 10000000 )); then
        preparation_budget=7200
    fi
    local deadline=$((SECONDS + ROUNDS * DURATION_SECS + preparation_budget))
    local consecutive_inspect_errors=0
    while (( SECONDS < deadline )); do
        if [[ -s "$ENVIRONMENT_PRESSURE" ]]; then
            docker logs "$BASELINE_NAME" >"$BASELINE_LOG" 2>&1 || true
            return 123
        fi
        local state
        state="$(docker inspect -f '{{.State.Status}}' "$BASELINE_NAME" 2>/dev/null || true)"
        case "$state" in
            created|running|restarting)
                consecutive_inspect_errors=0
                sleep 5
                ;;
            exited|dead)
                docker logs "$BASELINE_NAME" >"$BASELINE_LOG" 2>&1 || true
                local status
                status="$(docker inspect -f '{{.State.ExitCode}}' "$BASELINE_NAME" 2>/dev/null || true)"
                [[ "$status" =~ ^[0-9]+$ ]] || return 125
                return "$status"
                ;;
            *)
                consecutive_inspect_errors=$((consecutive_inspect_errors + 1))
                if (( consecutive_inspect_errors >= 12 )); then
                    docker logs "$BASELINE_NAME" >"$BASELINE_LOG" 2>&1 || true
                    return 125
                fi
                sleep 5
                ;;
        esac
    done
    docker logs "$BASELINE_NAME" >"$BASELINE_LOG" 2>&1 || true
    return 124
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
    "${CARGO_HOME_MOUNT[@]}" "${CA_BUNDLE_MOUNT[@]}" \
    -e CARGO_TARGET_DIR=/build -e RUSTUP_TOOLCHAIN=1.97.1 \
    "${CARGO_HOME_ENV[@]}" "${CA_BUNDLE_ENV[@]}" "$RUST_IMAGE" \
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
start_node "$NODE_ID"

sample_resources &
SAMPLER_PID=$!
sleep 1
kill -0 "$SAMPLER_PID" >/dev/null 2>&1 || die "resource sampler exited before the workload"

CURRENT_PHASE="baseline"
log "starting ignored baseline in a durable detached client container"
docker run -d --name "$BASELINE_NAME" --add-host host.docker.internal:host-gateway \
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
    >"$ARTIFACT_DIR/baseline-container-id.txt"
wait_saturated

CURRENT_PHASE="saturated-probes"
metrics >"$ARTIFACT_DIR/metrics-saturated.prom"
docker stats --no-stream --format '{{.Name}}\t{{.CPUPerc}}\t{{.MemUsage}}\t{{.MemPerc}}' \
    "$NODE_NAME" "$MINIO_NAME" >"$ARTIFACT_DIR/docker-stats-saturated.tsv"
run_257_probe

CURRENT_PHASE="baseline-workload"
log "waiting for the $ROUNDS-round baseline to finish and release all sessions"
if wait_baseline_container; then
    BASELINE_STATUS=0
else
    BASELINE_STATUS=$?
fi
if [[ -n "$SAMPLER_PID" ]]; then
    kill "$SAMPLER_PID" >/dev/null 2>&1 || true
    wait "$SAMPLER_PID" >/dev/null 2>&1 || true
    SAMPLER_PID=""
fi
if [[ "$BASELINE_STATUS" -ne 0 ]]; then
    tail -n 120 "$BASELINE_LOG" >&2 || true
    die "OLTP baseline failed (status=$BASELINE_STATUS)"
fi
[[ -s "$ARTIFACT_DIR/oltp-baseline.json" ]] || die "baseline JSON report is missing"
metrics >"$ARTIFACT_DIR/metrics-released.prom"
run_mc du --json "local/$BUCKET/$ROOT_PREFIX" >"$ARTIFACT_DIR/durable-size.json"

CURRENT_PHASE="reconnect"
run_reconnect_probe

PROCESS_RESTART_ELAPSED_SECS="not-run"
if [[ "$PROFILE" == "formal" ]]; then
    CURRENT_PHASE="formal-process-restart"
    log "stopping newerdbd and measuring same-node-id process recovery"
    docker logs "$NODE_NAME" >"$PRE_RESTART_DAEMON_LOG" 2>&1 || true
    PROCESS_RESTART_STARTED="$SECONDS"
    docker rm -f "$NODE_NAME" >/dev/null
    start_node "$NODE_ID"
    PROCESS_RESTART_ELAPSED_SECS=$((SECONDS - PROCESS_RESTART_STARTED))
    (( PROCESS_RESTART_ELAPSED_SECS <= 60 )) \
        || die "same-node-id process recovery took ${PROCESS_RESTART_ELAPSED_SECS}s, exceeding 60s"
    run_host_cli -c "SELECT id, account_id, balance FROM $TABLE WHERE id = 1; UPDATE $TABLE SET balance = balance + 1 WHERE id = 1; SELECT id, account_id, balance FROM $TABLE WHERE id = 1;" \
        >"$PROCESS_RESTART_LOG" 2>&1 \
        || die "restarted process did not serve the representative point read/write probe"
    run_admin admin check --backend s3 --root "$ROOT_PREFIX" --bucket "$BUCKET" \
        --endpoint http://minio:9000 >"$ARTIFACT_DIR/admin-check-after-restart.log" 2>&1 \
        || die "post-restart durable admin check failed"
    run_mc ls --recursive "local/$BUCKET/$ROOT_PREFIX" \
        >"$ARTIFACT_DIR/object-inventory.txt"
    metrics >"$ARTIFACT_DIR/metrics-after-restart.prom"
fi

CURRENT_PHASE="report"
METRICS_SATURATED="$(awk '$1 == "newerdb_active_connections" { print $2; exit }' "$ARTIFACT_DIR/metrics-saturated.prom")"
METRICS_RELEASED="$(awk '$1 == "newerdb_active_connections" { print $2; exit }' "$ARTIFACT_DIR/metrics-released.prom")"
[[ "$METRICS_SATURATED" == "256" ]] || die "saturation metrics recorded active_connections=$METRICS_SATURATED"
[[ "$METRICS_RELEASED" == "0" ]] || die "release metrics recorded active_connections=$METRICS_RELEASED"

ROUND_COUNT="$(jq '.rounds | length' "$ARTIFACT_DIR/oltp-baseline.json")"
[[ "$ROUND_COUNT" == "$ROUNDS" ]] || die "baseline reported $ROUND_COUNT rounds, expected $ROUNDS"
jq -e 'all(.rounds[]; .errors == 0 and .unrecovered_errors == 0 and .protocol_errors == 0)' \
    "$ARTIFACT_DIR/oltp-baseline.json" >/dev/null \
    || die "one or more baseline rounds reported unrecovered or protocol errors"
if [[ "$PROFILE" == "formal" ]]; then
    MEDIAN_TPS="$(jq '[.rounds[].tps] | sort | .[length / 2 | floor]' "$ARTIFACT_DIR/oltp-baseline.json")"
    MEDIAN_P95_US="$(jq '[.rounds[].p95_us] | sort | .[length / 2 | floor]' "$ARTIFACT_DIR/oltp-baseline.json")"
    jq -e \
        --argjson min_tps "$FORMAL_MIN_MEDIAN_TPS" \
        --argjson max_p95 "$FORMAL_MAX_MEDIAN_P95_US" '
        ([.rounds[].tps] | sort | .[length / 2 | floor]) >= $min_tps
        and ([.rounds[].p95_us] | sort | .[length / 2 | floor]) <= $max_p95
    ' "$ARTIFACT_DIR/oltp-baseline.json" >/dev/null \
        || die "formal absolute gate failed: median TPS must be >=${FORMAL_MIN_MEDIAN_TPS} and median p95 must be <=${FORMAL_MAX_MEDIAN_P95_US}us"
    jq -e '
        def median: sort | .[length / 2 | floor];
        ([.rounds[].tps] | median) as $median_tps
        | ([.rounds[].p95_us] | median) as $median_p95
        | all(.rounds[];
            .tps >= ($median_tps * 0.85)
            and .p95_us <= ($median_p95 * 1.15))
    ' "$ARTIFACT_DIR/oltp-baseline.json" >/dev/null \
        || die "formal TPS fell or p95 latency rose more than 15% from the three-round median"
fi

TOTAL_CONFLICT_RETRIES="$(jq '[.rounds[].conflict_retries] | add' "$ARTIFACT_DIR/oltp-baseline.json")"
TOTAL_UNRECOVERED_ERRORS="$(jq '[.rounds[].unrecovered_errors] | add' "$ARTIFACT_DIR/oltp-baseline.json")"
TOTAL_PROTOCOL_ERRORS="$(jq '[.rounds[].protocol_errors] | add' "$ARTIFACT_DIR/oltp-baseline.json")"
PRELOAD_MS="$(jq '.preload_ms' "$ARTIFACT_DIR/oltp-baseline.json")"
DURABLE_BYTES="$(jq -s '[.[] | .size // 0] | add' "$ARTIFACT_DIR/durable-size.json")"
PEAK_NODE_RSS_KIB="$(awk 'NR > 1 && $2 > max { max = $2 } END { print max + 0 }' "$ARTIFACT_DIR/resource-samples.tsv")"
MIN_VM_AVAILABLE_KIB="$(awk 'NR > 1 && $4 > 0 && (min == 0 || $4 < min) { min = $4 } END { print min + 0 }' "$ARTIFACT_DIR/resource-samples.tsv")"
(( PEAK_NODE_RSS_KIB > 0 )) \
    || die "resource sampler did not capture a valid daemon RSS sample"
(( MIN_VM_AVAILABLE_KIB > 0 )) \
    || die "resource sampler did not capture valid OrbStack available-memory samples"

STATS_SUMMARY="$(cat "$ARTIFACT_DIR/docker-stats-saturated.tsv")"
{
    if [[ "$PROFILE" == "formal" ]]; then
        printf '# OrbStack MinIO formal OLTP gate\n\n'
    else
        printf '# OrbStack MinIO connection-saturation smoke\n\n'
    fi
    printf '## Result\n\n'
    printf 'PASS: a real read-only `newerdbd` process backed by a disposable OrbStack MinIO served every configured OLTP round and enforced the 256-connection limit.\n\n'
    printf '%s\n' '- Finished: '"$(date -u +%Y-%m-%dT%H:%M:%SZ)"
    printf '%s\n' "- Gate profile: \`$PROFILE\`."
    printf '%s\n' '- Build profile: `release` for the daemon, CLI, and benchmark runner.'
    printf '%s\n' '- Read-only root filesystem: `true` (daemon container inspection).'
    printf '%s\n' '- Configured SQL connection limit: `256`; sustained authenticated SQL sessions: `256`; active workers: `64`.'
    printf '%s\n' '- 257th authenticated protocol connection: rejected with a non-zero CLI result while all 256 sessions were held.'
    printf '%s\n' '- Fresh authenticated connection after baseline release: succeeded.'
    printf '%s\n' "- Verified dataset preload: \`$ROWS\` rows in \`${PRELOAD_MS} ms\`."
    printf '%s\n' '- Saturation/release gauges: `newerdb_active_connections saturated='"$METRICS_SATURATED"'`, released='"$METRICS_RELEASED"'`.'
    printf '%s\n' '- Error classification: `conflict_retries='"$TOTAL_CONFLICT_RETRIES"'`, `unrecovered_errors='"$TOTAL_UNRECOVERED_ERRORS"'`, `protocol_errors='"$TOTAL_PROTOCOL_ERRORS"'`.'
    printf '%s\n' "- Durable bytes under the unique MinIO prefix after the workload: \`$DURABLE_BYTES\`."
    printf '%s\n' "- Peak daemon RSS from kernel \`VmRSS\` samples every 10 seconds: \`${PEAK_NODE_RSS_KIB} KiB\`."
    printf '%s\n' "- Minimum OrbStack \`MemAvailable\` during the sampled run: \`${MIN_VM_AVAILABLE_KIB} KiB\`."
    if [[ "$PROFILE" == "formal" ]]; then
        printf '%s\n' "- Same-node-id process stop through readiness: \`${PROCESS_RESTART_ELAPSED_SECS}s\`; representative point read/write passed."
        printf '%s\n' "- Absolute gate: median TPS \`${MEDIAN_TPS}\` (required \`>=${FORMAL_MIN_MEDIAN_TPS}\`) and median p95 \`${MEDIAN_P95_US}us\` (required \`<=${FORMAL_MAX_MEDIAN_P95_US}us\`); every round stayed within the adverse 15% guard."
    fi
    printf '\n### OLTP result\n\n'
    printf '| rows | connections | active | round | duration | operations | errors | TPS | p50 | p95 | p99 | read p50 | read p95 | read p99 | update p50 | update p95 | update p99 |\n'
    printf '|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|\n'
    jq -r --arg rows "$ROWS" --arg duration "$DURATION_SECS" '
        .rounds[]
        | "| \($rows) | 256 | 64 | \(.round) | \($duration)s | \(.operations) | \(.errors) | \(.tps) | \(.p50_us)us | \(.p95_us)us | \(.p99_us)us | \(.read_p50_us)us | \(.read_p95_us)us | \(.read_p99_us)us | \(.update_p50_us)us | \(.update_p95_us)us | \(.update_p99_us)us |"
    ' "$ARTIFACT_DIR/oltp-baseline.json"
    printf '\n### Durable/object-store and transaction counters\n\n'
    printf '| round | query errors | commits | WAL batches | WAL transactions | tx/WAL batch | object reads | object writes | object deletes | object operations/commit |\n'
    printf '|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|\n'
    jq -r '
        .rounds[]
        | "| \(.round) | \(.metrics.query_errors_total) | \(.metrics.commits_total) | \(.metrics.wal_batches_total) | \(.metrics.wal_transactions_total) | \(.metrics.transactions_per_wal_batch) | \(.metrics.object_operations_read_total) | \(.metrics.object_operations_write_total) | \(.metrics.object_operations_delete_total) | \(.metrics.object_operations_per_commit) |"
    ' "$ARTIFACT_DIR/oltp-baseline.json"
    printf '\n### CPU/memory observation\n\n```text\n%s\n```\n' "$STATS_SUMMARY"
    printf '### Raw evidence\n\n'
    printf '%s\n' "- Baseline JSON: \`$ARTIFACT_DIR/oltp-baseline.json\`"
    printf '%s\n' "- Baseline TSV: \`$ARTIFACT_DIR/oltp-baseline.tsv\`"
    printf '%s\n' "- Baseline log: \`$BASELINE_LOG\`"
    printf '%s\n' "- Saturation metrics: \`$ARTIFACT_DIR/metrics-saturated.prom\`"
    printf '%s\n' "- Release metrics: \`$ARTIFACT_DIR/metrics-released.prom\`"
    printf '%s\n' "- CPU/memory sample: \`$ARTIFACT_DIR/docker-stats-saturated.tsv\`"
    printf '%s\n' "- NewerDB cgroup contract: \`$NODE_RESOURCE_CONFIG\`"
    printf '%s\n' "- Continuous resource samples: \`$ARTIFACT_DIR/resource-samples.tsv\`"
    printf '%s\n' "- Resource-sampler diagnostics: \`$RESOURCE_SAMPLER_ERRORS\`"
    printf '%s\n' "- Competing-container evidence: \`$ENVIRONMENT_PRESSURE\`"
    printf '%s\n' "- Daemon container state: \`$NODE_STATE\`"
    printf '%s\n' "- Baseline container state: \`$BASELINE_STATE\`"
    printf '%s\n' "- MinIO container state: \`$MINIO_STATE\`"
    printf '%s\n' "- Durable-size evidence: \`$ARTIFACT_DIR/durable-size.json\`"
    printf '%s\n' "- 257th connection diagnostic: \`$EXTRA_LOG\`"
    printf '%s\n' "- Post-release reconnect diagnostic: \`$RECONNECT_LOG\`"
    if [[ "$PROFILE" == "formal" ]]; then
        printf '%s\n' "- Pre-restart daemon log: \`$PRE_RESTART_DAEMON_LOG\`"
        printf '%s\n' "- Same-node-id process restart probe: \`$PROCESS_RESTART_LOG\`"
        printf '%s\n' "- Post-restart admin check: \`$ARTIFACT_DIR/admin-check-after-restart.log\`"
        printf '%s\n' "- Durable object inventory: \`$ARTIFACT_DIR/object-inventory.txt\`"
        printf '%s\n' "- Post-restart metrics: \`$ARTIFACT_DIR/metrics-after-restart.prom\`"
    fi
    printf '%s\n' "- Cleanup check: \`$ARTIFACT_DIR/cleanup-check.txt\`"
    printf '\n### Scope boundary\n\n'
    if [[ "$PROFILE" == "formal" ]]; then
        printf '%s\n' 'This result closes only the configured 10,000,000-row × 256-connection × 64-active × 3-round × 600-second arm64 point-read/write gate under the 4 CPU/8 GiB NewerDB cgroup and its absolute/stability thresholds. The intentionally excluded 1 TiB case is not a v0.2 blocker. Kubernetes same-Pod restart evidence is a separate required gate.'
    else
        printf '%s\n' "This is a short ${ROWS}-row × 256-connection × 64-active × one-round smoke only. It is not the requested 10,000,000-row × 256-connection × 64-active × 3-round × 600-second performance gate. The intentionally excluded 1 TiB case is not part of v0.2."
    fi
    printf '%s\n' 'MinIO credentials, bootstrap password, and per-run object-store prefix credentials were generated/injected ephemerally and are not recorded here. The MinIO volume, network, daemon, and client containers are removed by the trap; the raw benchmark artifacts remain under the target path above for inspection.'
} >"$RESULTS"

log "PASS; result=$RESULTS"
