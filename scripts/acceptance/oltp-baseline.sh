#!/usr/bin/env bash

set -Eeuo pipefail

# Run the ignored OLTP baseline against an already-running daemon.  The
# benchmark deliberately does not start, stop, or reconfigure newerdbd: its
# only durable workload state is owned by the configured object store.

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
RUST_IMAGE="${NEWERDB_ACCEPTANCE_RUST_IMAGE:-rust:1.97.1-bookworm}"

ROWS="${NEWERDB_OLTP_ROWS:-10000000}"
CONNECTIONS="${NEWERDB_OLTP_CONNECTIONS:-256}"
ACTIVE_CONNECTIONS="${NEWERDB_OLTP_ACTIVE_CONNECTIONS:-64}"
ROUNDS="${NEWERDB_OLTP_ROUNDS:-3}"
DURATION_SECS="${NEWERDB_OLTP_DURATION_SECS:-600}"
BATCH_ROWS="${NEWERDB_OLTP_BATCH_ROWS:-1000}"
RESULT_DIR="${NEWERDB_OLTP_RESULT_DIR:-$REPO_ROOT/target/oltp-baseline}"
ADDRESS="${NEWERDB_OLTP_ADDR:-127.0.0.1:7432}"
METRICS_ADDRESS="${NEWERDB_OLTP_METRICS_ADDR:-127.0.0.1:7433}"

NO_RUN=0
SYNTAX_ONLY=0

log() {
    printf '[oltp-baseline] %s\n' "$*"
}

die() {
    printf '[oltp-baseline] ERROR: %s\n' "$*" >&2
    exit 1
}

usage() {
    cat <<'EOF'
Usage: scripts/acceptance/oltp-baseline.sh --no-run [options]

Runs the ignored newerdbd OLTP baseline against an existing daemon.  This
script never starts or stops a daemon.  The default workload is the plan
baseline: 10,000,000 rows, 256 authenticated connections, 64 active workers,
3 rounds, and 600 seconds per round.  Every size and duration can be reduced
for smoke runs.

Options:
  --no-run                 Explicitly acknowledge that daemon lifecycle is external.
  --syntax-only            Validate this script without Docker or a daemon.
  --rows N                 Override NEWERDB_OLTP_ROWS.
  --connections N          Override NEWERDB_OLTP_CONNECTIONS.
  --active N               Override NEWERDB_OLTP_ACTIVE_CONNECTIONS.
  --rounds N               Override NEWERDB_OLTP_ROUNDS.
  --duration-secs N        Override NEWERDB_OLTP_DURATION_SECS.
  --batch-rows N           Override NEWERDB_OLTP_BATCH_ROWS.
  --result-dir PATH        Host directory for JSON/TSV and Prometheus snapshots.
  --addr HOST:PORT         Override NEWERDB_OLTP_ADDR.
  --metrics-addr HOST:PORT Override NEWERDB_OLTP_METRICS_ADDR.
  -h, --help               Show this help.

NEWERDB_OLTP_PASSWORD must be injected in the environment.  It is never
printed or written to the result files.

For a cold-start smoke, NEWERDB_OLTP_BUILD_TARGET may point at a prebuilt
CARGO_TARGET_DIR and NEWERDB_OLTP_CARGO_HOME may point at a shared Cargo home.
Both are optional; the script owns and removes its temporary target when they
are not set.
EOF
}

while (($# > 0)); do
    case "$1" in
        --no-run)
            NO_RUN=1
            shift
            ;;
        --syntax-only)
            SYNTAX_ONLY=1
            shift
            ;;
        --rows)
            [[ $# -ge 2 ]] || die "--rows requires a value"
            ROWS="$2"
            shift 2
            ;;
        --connections)
            [[ $# -ge 2 ]] || die "--connections requires a value"
            CONNECTIONS="$2"
            shift 2
            ;;
        --active)
            [[ $# -ge 2 ]] || die "--active requires a value"
            ACTIVE_CONNECTIONS="$2"
            shift 2
            ;;
        --rounds)
            [[ $# -ge 2 ]] || die "--rounds requires a value"
            ROUNDS="$2"
            shift 2
            ;;
        --duration-secs)
            [[ $# -ge 2 ]] || die "--duration-secs requires a value"
            DURATION_SECS="$2"
            shift 2
            ;;
        --batch-rows)
            [[ $# -ge 2 ]] || die "--batch-rows requires a value"
            BATCH_ROWS="$2"
            shift 2
            ;;
        --result-dir)
            [[ $# -ge 2 ]] || die "--result-dir requires a path"
            RESULT_DIR="$2"
            shift 2
            ;;
        --addr)
            [[ $# -ge 2 ]] || die "--addr requires HOST:PORT"
            ADDRESS="$2"
            shift 2
            ;;
        --metrics-addr)
            [[ $# -ge 2 ]] || die "--metrics-addr requires HOST:PORT"
            METRICS_ADDRESS="$2"
            shift 2
            ;;
        -h|--help)
            usage
            exit 0
            ;;
        *)
            usage >&2
            die "unknown argument: $1"
            ;;
    esac
done

if ((SYNTAX_ONLY)); then
    bash -n "${BASH_SOURCE[0]}"
    log "shell syntax is valid"
    exit 0
fi

((NO_RUN)) || die "daemon lifecycle is external; pass --no-run to run against an existing daemon"
[[ -n "${NEWERDB_OLTP_PASSWORD:-}" ]] || die "NEWERDB_OLTP_PASSWORD must be injected"
command -v docker >/dev/null 2>&1 || die "docker is required (OrbStack Docker context expected)"
docker info >/dev/null 2>&1 || die "Docker daemon is not reachable; start OrbStack first"

if [[ "$RESULT_DIR" != /* ]]; then
    RESULT_DIR="$REPO_ROOT/$RESULT_DIR"
fi
mkdir -p "$RESULT_DIR"

# A daemon published on the host is reachable from the disposable benchmark
# container through host.docker.internal.  Override the container addresses
# explicitly when the daemon is on a user-created Docker network instead.
CONTAINER_ADDRESS="${NEWERDB_OLTP_CONTAINER_ADDR:-$ADDRESS}"
CONTAINER_METRICS_ADDRESS="${NEWERDB_OLTP_CONTAINER_METRICS_ADDR:-$METRICS_ADDRESS}"
if [[ -z "${NEWERDB_OLTP_CONTAINER_ADDR:-}" && "$CONTAINER_ADDRESS" == 127.0.0.1:* ]]; then
    CONTAINER_ADDRESS="host.docker.internal:${CONTAINER_ADDRESS#127.0.0.1:}"
fi
if [[ -z "${NEWERDB_OLTP_CONTAINER_METRICS_ADDR:-}" && "$CONTAINER_METRICS_ADDRESS" == 127.0.0.1:* ]]; then
    CONTAINER_METRICS_ADDRESS="host.docker.internal:${CONTAINER_METRICS_ADDRESS#127.0.0.1:}"
fi

RUN_ID="$(date +%s)-$$"
BUILD_TARGET_OWNED=1
if [[ -n "${NEWERDB_OLTP_BUILD_TARGET:-}" ]]; then
    BUILD_TARGET="$NEWERDB_OLTP_BUILD_TARGET"
    mkdir -p "$BUILD_TARGET"
    BUILD_TARGET_OWNED=0
else
    BUILD_TARGET="$(mktemp -d "${TMPDIR:-/tmp}/newerdb-oltp-target.XXXXXX")"
fi
CARGO_HOME_MOUNT=()
CARGO_HOME_ENV=()
if [[ -n "${NEWERDB_OLTP_CARGO_HOME:-}" ]]; then
    mkdir -p "$NEWERDB_OLTP_CARGO_HOME"
    CARGO_HOME_MOUNT=(-v "$NEWERDB_OLTP_CARGO_HOME:/cargo-home")
    CARGO_HOME_ENV=(-e CARGO_HOME=/cargo-home)
fi
cleanup() {
    local status=$?
    set +e
    if ((BUILD_TARGET_OWNED)); then
        rm -rf -- "$BUILD_TARGET"
    fi
    exit "$status"
}
trap cleanup EXIT

log "running against an existing daemon; no daemon lifecycle is managed"
log "rows=$ROWS connections=$CONNECTIONS active=$ACTIVE_CONNECTIONS rounds=$ROUNDS duration_secs=$DURATION_SECS"
log "results=$RESULT_DIR"

docker run --rm --name "newerdb-oltp-baseline-$RUN_ID" \
    --add-host host.docker.internal:host-gateway \
    -v "$REPO_ROOT:/workspace" \
    -v "$BUILD_TARGET:/build" \
    -v "$RESULT_DIR:/results" \
    "${CARGO_HOME_MOUNT[@]}" \
    -w /workspace \
    -e CARGO_TARGET_DIR=/build \
    "${CARGO_HOME_ENV[@]}" \
    -e RUSTUP_TOOLCHAIN=1.97.1 \
    -e NEWERDB_OLTP_ROWS="$ROWS" \
    -e NEWERDB_OLTP_CONNECTIONS="$CONNECTIONS" \
    -e NEWERDB_OLTP_ACTIVE_CONNECTIONS="$ACTIVE_CONNECTIONS" \
    -e NEWERDB_OLTP_ROUNDS="$ROUNDS" \
    -e NEWERDB_OLTP_DURATION_SECS="$DURATION_SECS" \
    -e NEWERDB_OLTP_BATCH_ROWS="$BATCH_ROWS" \
    -e NEWERDB_OLTP_ADDR="$CONTAINER_ADDRESS" \
    -e NEWERDB_OLTP_METRICS_ADDR="$CONTAINER_METRICS_ADDRESS" \
    -e NEWERDB_OLTP_RESULT_DIR=/results \
    -e NEWERDB_OLTP_PASSWORD="$NEWERDB_OLTP_PASSWORD" \
    "$RUST_IMAGE" \
    cargo test --release -p newerdbd --test oltp_baseline oltp_baseline -- --ignored --nocapture

log "machine-readable results are in $RESULT_DIR/oltp-baseline.json and $RESULT_DIR/oltp-baseline.tsv"
