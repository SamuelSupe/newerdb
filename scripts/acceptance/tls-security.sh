#!/usr/bin/env bash

set -Eeuo pipefail

# Real TLS and authentication acceptance for the remote listener.  The daemon,
# MinIO, and the client run in disposable OrbStack containers.  The script
# creates all credentials and certificates in a temporary directory and never
# writes them to the repository or to the evidence report.

if [[ -n "${BASH_VERSION:-}" ]]; then
    shopt -s inherit_errexit 2>/dev/null || true
fi

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
RUST_IMAGE="${NEWERDB_ACCEPTANCE_RUST_IMAGE:-rust:1.97.1-bookworm}"
MC_IMAGE="${NEWERDB_ACCEPTANCE_MC_IMAGE:-minio/mc:RELEASE.2025-08-13T08-35-41Z}"
MINIO_IMAGE="${NEWERDB_ACCEPTANCE_MINIO_IMAGE:-minio/minio:RELEASE.2025-07-23T15-54-02Z}"

RUN_ID="${NEWERDB_TLS_ACCEPTANCE_RUN_ID:-$(date +%s)-$$}"
NETWORK="newerdb-tls-acceptance-${RUN_ID}"
MINIO_NAME="newerdb-tls-acceptance-minio-${RUN_ID}"
MINIO_VOLUME="newerdb-tls-acceptance-minio-data-${RUN_ID}"
NODE_NAME="newerdb-tls-acceptance-node-${RUN_ID}"
CLIENT_NAME="newerdb-tls-acceptance-client-${RUN_ID}"

SQL_PORT="${NEWERDB_TLS_ACCEPTANCE_SQL_PORT:-17442}"
METRICS_PORT="${NEWERDB_TLS_ACCEPTANCE_METRICS_PORT:-17443}"
BUCKET="${NEWERDB_TLS_ACCEPTANCE_BUCKET:-newerdb}"
ROOT_PREFIX="${NEWERDB_TLS_ACCEPTANCE_ROOT:-acceptance/tls-security-${RUN_ID}}"
INSTANCE_ID="${NEWERDB_TLS_ACCEPTANCE_INSTANCE_ID:-tls-security-${RUN_ID}}"

# These values are process-local shell variables only.  They are injected into
# the short-lived containers and are intentionally never included in output.
MINIO_USER="${NEWERDB_TLS_ACCEPTANCE_MINIO_USER:-n$(openssl rand -hex 8)}"
MINIO_PASSWORD="${NEWERDB_TLS_ACCEPTANCE_MINIO_PASSWORD:-p$(openssl rand -hex 16)}"
BOOTSTRAP_USER="${NEWERDB_TLS_ACCEPTANCE_USER:-ADMIN}"
BOOTSTRAP_PASSWORD="${NEWERDB_TLS_ACCEPTANCE_PASSWORD:-p$(openssl rand -hex 16)}"
WRONG_PASSWORD="p$(openssl rand -hex 16)"
UNKNOWN_USER="NO_SUCH_TLS_USER"

TMP_ROOT="$(mktemp -d "${TMPDIR:-/tmp}/newerdb-tls-acceptance.XXXXXX")"
BUILD_TARGET="$TMP_ROOT/target"
TLS_DIR="$TMP_ROOT/tls"
CONFIG="$TMP_ROOT/newerdbd.toml"
RESULTS="$REPO_ROOT/.workflow/newerdb-single-node/results/tls-security.md"
mkdir -p "$BUILD_TARGET" "$TLS_DIR" "$(dirname "$RESULTS")"

REPORT_STARTED_AT="$(date -u +%Y-%m-%dT%H:%M:%SZ)"
: >"$RESULTS"

log() {
    printf '[tls-acceptance] %s\n' "$*"
}

report() {
    printf '%s\n' "$*" >>"$RESULTS"
}

die() {
    printf '[tls-acceptance] ERROR: %s\n' "$*" >&2
    exit 1
}

compact_output() {
    # Output is only recorded after secret checks.  Keep the report readable
    # while retaining the exact status and the first diagnostic line.
    tr '\n' ' ' | sed -E 's/[[:space:]]+/ /g; s/^ //; s/ $//' | cut -c1-280
}

assert_no_secret() {
    local output=$1
    local context=$2
    for secret in "$MINIO_USER" "$MINIO_PASSWORD" "$BOOTSTRAP_USER" \
        "$BOOTSTRAP_PASSWORD" "$WRONG_PASSWORD" "$UNKNOWN_USER"; do
        if [[ -n "$secret" && "$output" == *"$secret"* ]]; then
            die "$context leaked an injected credential or username"
        fi
    done
}

assert_contains() {
    local haystack=$1
    local needle=$2
    local context=$3
    [[ "$haystack" == *"$needle"* ]] || die "$context: expected '$needle'"
}

cleanup() {
    local status=$?
    set +e
    if [[ "$status" -ne 0 ]]; then
        report "## Result: FAIL"
        report "- Failure status: ${status}"
        report "- Daemon log tail was collected on stderr; credentials were not written to this report."
        log "failure diagnostics (last 80 daemon lines)"
        docker logs "$NODE_NAME" 2>&1 | tail -n 80 || true
    else
        report "## Result: PASS"
        report "- All assertions below passed with a real TLS daemon, real MinIO, and a real CLI process."
    fi
    docker rm -f "$CLIENT_NAME" "$NODE_NAME" "$MINIO_NAME" >/dev/null 2>&1 || true
    docker network rm "$NETWORK" >/dev/null 2>&1 || true
    docker volume rm "$MINIO_VOLUME" >/dev/null 2>&1 || true
    rm -rf -- "$TMP_ROOT"
    exit "$status"
}
trap cleanup EXIT

require_commands() {
    command -v docker >/dev/null 2>&1 || die "docker is required (OrbStack Docker context expected)"
    command -v curl >/dev/null 2>&1 || die "curl is required for readiness checks"
    command -v openssl >/dev/null 2>&1 || die "openssl is required to create ephemeral certificates"
    docker info >/dev/null 2>&1 || die "Docker daemon is not reachable; start OrbStack first"
}

write_tls_material() {
    cat >"$TLS_DIR/openssl.cnf" <<'EOF'
[req]
distinguished_name = req_distinguished_name
req_extensions = v3_req
prompt = no

[req_distinguished_name]
CN = newerdb-tls

[v3_req]
basicConstraints = critical,CA:FALSE
keyUsage = critical,digitalSignature,keyEncipherment
extendedKeyUsage = serverAuth
subjectAltName = @alt_names

[alt_names]
DNS.1 = newerdb-tls
DNS.2 = localhost
IP.1 = 127.0.0.1
EOF

    openssl req -x509 -newkey rsa:2048 -nodes -sha256 -days 1 \
        -subj '/CN=NewerDB TLS acceptance CA' \
        -keyout "$TLS_DIR/ca.key" -out "$TLS_DIR/ca.crt" >/dev/null 2>&1
    openssl req -new -newkey rsa:2048 -nodes -sha256 \
        -config "$TLS_DIR/openssl.cnf" \
        -keyout "$TLS_DIR/server.key" -out "$TLS_DIR/server.csr" >/dev/null 2>&1
    openssl x509 -req -sha256 -days 1 \
        -in "$TLS_DIR/server.csr" \
        -CA "$TLS_DIR/ca.crt" -CAkey "$TLS_DIR/ca.key" -CAcreateserial \
        -out "$TLS_DIR/server.crt" \
        -extfile "$TLS_DIR/openssl.cnf" -extensions v3_req >/dev/null 2>&1

    openssl req -x509 -newkey rsa:2048 -nodes -sha256 -days 1 \
        -subj '/CN=Wrong NewerDB TLS acceptance CA' \
        -keyout "$TLS_DIR/wrong-ca.key" -out "$TLS_DIR/wrong-ca.crt" >/dev/null 2>&1
    chmod 600 "$TLS_DIR"/*.key
    report "- Certificate authority: ephemeral self-signed CA with a server certificate whose SAN contains newerdb-tls."
}

write_config() {
    cat >"$CONFIG" <<EOF
[server]
listen = "0.0.0.0:7432"
metrics_listen = "0.0.0.0:7433"
max_connections = 256

[security]
tls_cert = "/run/newerdb/tls/server.crt"
tls_key = "/run/newerdb/tls/server.key"

[storage]
backend = "s3"
root = "$ROOT_PREFIX"
bucket = "$BUCKET"
region = "us-east-1"
endpoint = "http://minio:9000"
EOF
}

run_mc() {
    # Credentials remain in the ephemeral utility process; no mc config is
    # written to the host or to a persistent container volume.
    docker run --rm --network "$NETWORK" \
        -e "MC_HOST_local=http://${MINIO_USER}:${MINIO_PASSWORD}@minio:9000" \
        "$MC_IMAGE" "$@"
}

start_daemon() {
    docker run -d --name "$NODE_NAME" --network "$NETWORK" --network-alias newerdb-tls \
        -p "${SQL_PORT}:7432" -p "${METRICS_PORT}:7433" \
        --read-only --tmpfs /tmp:rw,nosuid,nodev,size=64m \
        -v "$BUILD_TARGET:/build:ro" \
        -v "$CONFIG:/run/newerdb/config.toml:ro" \
        -v "$TLS_DIR:/run/newerdb/tls:ro" \
        -e "AWS_ACCESS_KEY_ID=$MINIO_USER" \
        -e "AWS_SECRET_ACCESS_KEY=$MINIO_PASSWORD" \
        -e "NEWERDB_NODE_ID=tls-node-$RUN_ID" \
        -e "NEWERDB_BOOTSTRAP_USER=$BOOTSTRAP_USER" \
        -e "NEWERDB_BOOTSTRAP_PASSWORD=$BOOTSTRAP_PASSWORD" \
        "$RUST_IMAGE" /build/debug/newerdbd --config /run/newerdb/config.toml >/dev/null
}

start_client() {
    # Keeping one client container gives all authentication attempts one stable
    # Docker source IP, making the in-memory per-IP/user limiter observable.
    docker run -d --name "$CLIENT_NAME" --network "$NETWORK" --read-only \
        --tmpfs /tmp:rw,nosuid,nodev,size=32m \
        -v "$BUILD_TARGET:/build:ro" -v "$TLS_DIR:/run/newerdb/tls:ro" \
        -e "AWS_ACCESS_KEY_ID=$MINIO_USER" \
        -e "AWS_SECRET_ACCESS_KEY=$MINIO_PASSWORD" \
        "$RUST_IMAGE" sleep 600 >/dev/null
}

run_cli_tls() {
    local ca=$1
    local server_name=$2
    local username=$3
    local password=$4
    shift 4
    docker exec \
        -e "NEWERDB_USER=$username" -e "NEWERDB_PASSWORD=$password" \
        "$CLIENT_NAME" /build/debug/newerdb sql \
        --host newerdb-tls --port 7432 --database NEWERDB \
        --tls --tls-ca "$ca" --tls-server-name "$server_name" "$@"
}

run_cli_plain() {
    local username=$1
    local password=$2
    shift 2
    docker exec \
        -e "NEWERDB_USER=$username" -e "NEWERDB_PASSWORD=$password" \
        "$CLIENT_NAME" /build/debug/newerdb sql \
        --host newerdb-tls --port 7432 --database NEWERDB "$@"
}

wait_ready() {
    local deadline=$((SECONDS + 90))
    while (( SECONDS < deadline )); do
        if curl -fsS "http://127.0.0.1:${METRICS_PORT}/readyz" >/dev/null 2>&1; then
            log "TLS daemon is ready"
            return 0
        fi
        sleep 1
    done
    die "TLS daemon did not become ready on metrics port $METRICS_PORT"
}

require_commands
report "# NewerDB TLS and authentication acceptance"
report ""
report "- Started: $REPORT_STARTED_AT"
report "- Docker context: $(docker context show 2>/dev/null || printf 'unknown')"
report "- Docker server: $(docker version --format '{{.Server.Version}}')"
report "- Images: $RUST_IMAGE, $MINIO_IMAGE, $MC_IMAGE"
report "- Durable backend: MinIO/S3 bucket root (ephemeral test prefix)"
report "- Client and daemon use disposable containers; certificates and credentials are temporary."
report ""
report "## Assertions"

log "building all binaries inside OrbStack's Linux container"
docker run --rm --name "newerdb-tls-acceptance-build-${RUN_ID}" \
    -v "$REPO_ROOT:/workspace:ro" -v "$BUILD_TARGET:/build" -w /workspace \
    -e CARGO_TARGET_DIR=/build "$RUST_IMAGE" cargo build --workspace >/dev/null
report "- PASS build: \
  command=\"docker run $RUST_IMAGE cargo build --workspace\"; exit=0"

write_tls_material
write_config
docker network create "$NETWORK" >/dev/null
docker volume create "$MINIO_VOLUME" >/dev/null
docker run -d --name "$MINIO_NAME" --network "$NETWORK" --network-alias minio \
    -e "MINIO_ROOT_USER=$MINIO_USER" -e "MINIO_ROOT_PASSWORD=$MINIO_PASSWORD" \
    -v "$MINIO_VOLUME:/data" "$MINIO_IMAGE" server /data --console-address :9001 >/dev/null

log "waiting for MinIO and creating the durable bucket"
for _ in $(seq 1 90); do
    if run_mc ready local >/dev/null 2>&1; then
        break
    fi
    sleep 1
done
run_mc ready local >/dev/null
run_mc mb --ignore-existing "local/$BUCKET" >/dev/null
report "- PASS object storage: MinIO became ready and bucket creation succeeded."

log "building the durable instance description"
docker run --rm --network "$NETWORK" --read-only \
    -v "$BUILD_TARGET:/build:ro" \
    -e "AWS_ACCESS_KEY_ID=$MINIO_USER" -e "AWS_SECRET_ACCESS_KEY=$MINIO_PASSWORD" \
    "$RUST_IMAGE" /build/debug/newerdb admin init --backend s3 \
    --root "$ROOT_PREFIX" --bucket "$BUCKET" --endpoint http://minio:9000 \
    --instance-id "$INSTANCE_ID" >/dev/null
report "- PASS stateless bootstrap: admin init wrote the instance descriptor to MinIO; no local durable directory was used."

log "starting TLS daemon and stable client"
start_daemon
wait_ready
start_client
report "- PASS listener policy: daemon bound 0.0.0.0 with TLS configured and allow_insecure_remote left false."

log "validating TLS CLI query with custom CA and server name"
VALID_OUTPUT="$(run_cli_tls /run/newerdb/tls/ca.crt newerdb-tls "$BOOTSTRAP_USER" "$BOOTSTRAP_PASSWORD" \
    -c 'SELECT 1;' 2>&1)"
VALID_STATUS=$?
assert_no_secret "$VALID_OUTPUT" "valid TLS query"
[[ "$VALID_STATUS" -eq 0 ]] || die "valid TLS query failed: $(compact_output <<<"$VALID_OUTPUT")"
assert_contains "$VALID_OUTPUT" "1" "valid TLS query"
report "- PASS custom CA/server name: command=\"newerdb sql --tls --tls-ca ca.crt --tls-server-name newerdb-tls -c 'SELECT 1;'\"; exit=0; output=\"$(compact_output <<<"$VALID_OUTPUT")\""

log "validating wrong CA rejection"
set +e
WRONG_CA_OUTPUT="$(run_cli_tls /run/newerdb/tls/wrong-ca.crt newerdb-tls "$BOOTSTRAP_USER" "$BOOTSTRAP_PASSWORD" \
    -c 'SELECT 1;' 2>&1)"
WRONG_CA_STATUS=$?
set -e
assert_no_secret "$WRONG_CA_OUTPUT" "wrong CA rejection"
[[ "$WRONG_CA_STATUS" -ne 0 ]] || die "wrong CA unexpectedly succeeded"
report "- PASS wrong CA rejection: exit=$WRONG_CA_STATUS; output=\"$(compact_output <<<"$WRONG_CA_OUTPUT")\""

log "validating wrong server-name rejection"
set +e
WRONG_NAME_OUTPUT="$(run_cli_tls /run/newerdb/tls/ca.crt wrong-name "$BOOTSTRAP_USER" "$BOOTSTRAP_PASSWORD" \
    -c 'SELECT 1;' 2>&1)"
WRONG_NAME_STATUS=$?
set -e
assert_no_secret "$WRONG_NAME_OUTPUT" "wrong server-name rejection"
[[ "$WRONG_NAME_STATUS" -ne 0 ]] || die "wrong server name unexpectedly succeeded"
report "- PASS wrong server-name rejection: exit=$WRONG_NAME_STATUS; output=\"$(compact_output <<<"$WRONG_NAME_OUTPUT")\""

log "validating plaintext downgrade rejection"
set +e
PLAINTEXT_OUTPUT="$(run_cli_plain "$BOOTSTRAP_USER" "$BOOTSTRAP_PASSWORD" -c 'SELECT 1;' 2>&1)"
PLAINTEXT_STATUS=$?
set -e
assert_no_secret "$PLAINTEXT_OUTPUT" "plaintext downgrade rejection"
[[ "$PLAINTEXT_STATUS" -ne 0 ]] || die "plaintext query unexpectedly succeeded against TLS listener"
report "- PASS plaintext downgrade rejection: command=\"newerdb sql without --tls\"; exit=$PLAINTEXT_STATUS; output=\"$(compact_output <<<"$PLAINTEXT_OUTPUT")\""

log "comparing known-user and unknown-user authentication failures"
set +e
UNKNOWN_OUTPUT="$(run_cli_tls /run/newerdb/tls/ca.crt newerdb-tls "$UNKNOWN_USER" "$BOOTSTRAP_PASSWORD" \
    -c 'SELECT 1;' 2>&1)"
UNKNOWN_STATUS=$?
KNOWN_BAD_OUTPUT="$(run_cli_tls /run/newerdb/tls/ca.crt newerdb-tls "$BOOTSTRAP_USER" "$WRONG_PASSWORD" \
    -c 'SELECT 1;' 2>&1)"
KNOWN_BAD_STATUS=$?
set -e
assert_no_secret "$UNKNOWN_OUTPUT" "unknown-user authentication failure"
assert_no_secret "$KNOWN_BAD_OUTPUT" "known-user authentication failure"
[[ "$UNKNOWN_STATUS" -ne 0 && "$KNOWN_BAD_STATUS" -ne 0 ]] || \
    die "one of the authentication failures unexpectedly succeeded"
[[ "$UNKNOWN_OUTPUT" == "$KNOWN_BAD_OUTPUT" ]] || \
    die "known-user and unknown-user authentication diagnostics differ"
report "- PASS authentication non-disclosure: unknown-user and known-user/wrong-password both exited nonzero with identical generic output=\"$(compact_output <<<"$UNKNOWN_OUTPUT")\""

log "validating the per-IP/user authentication limiter"
for attempt in $(seq 1 5); do
    set +e
    LIMITED_OUTPUT="$(run_cli_tls /run/newerdb/tls/ca.crt newerdb-tls "$BOOTSTRAP_USER" "$WRONG_PASSWORD" \
        -c 'SELECT 1;' 2>&1)"
    LIMITED_STATUS=$?
    set -e
    assert_no_secret "$LIMITED_OUTPUT" "authentication limiter attempt $attempt"
    [[ "$LIMITED_STATUS" -ne 0 ]] || die "wrong-password limiter attempt $attempt unexpectedly succeeded"
done
set +e
BLOCKED_OUTPUT="$(run_cli_tls /run/newerdb/tls/ca.crt newerdb-tls "$BOOTSTRAP_USER" "$BOOTSTRAP_PASSWORD" \
    -c 'SELECT 1;' 2>&1)"
BLOCKED_STATUS=$?
set -e
assert_no_secret "$BLOCKED_OUTPUT" "authentication limiter blocked valid login"
[[ "$BLOCKED_STATUS" -ne 0 ]] || die "valid login succeeded after the per-IP/user failure threshold"
report "- PASS authentication limiter: five additional wrong-password attempts from one stable client IP were rejected and a valid password remained blocked; final exit=$BLOCKED_STATUS; output=\"$(compact_output <<<"$BLOCKED_OUTPUT")\""

report ""
report "## Not verified by this run"
report "- Mutual TLS/client-certificate authentication (the server intentionally uses no client auth in v1)."
report "- TLS protocol-version/cipher downgrade matrix beyond rustls defaults."
report "- 256-connection saturation and full performance/fault-injection matrices."
report "- Authentication limiter expiry after the one-minute block; the run ends immediately after proving a valid login is blocked."

log "TLS/security acceptance completed; evidence written to $RESULTS"
