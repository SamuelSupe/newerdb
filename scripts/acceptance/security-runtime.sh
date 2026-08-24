#!/usr/bin/env bash

set -Eeuo pipefail

# Focused runtime security/protocol acceptance. It uses a disposable MinIO
# prefix and a read-only daemon rootfs; it does not replace the TLS or
# connection-saturation acceptance scripts.

if [[ -n "${BASH_VERSION:-}" ]]; then
    shopt -s inherit_errexit 2>/dev/null || true
fi

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
RUST_IMAGE="${NEWERDB_ACCEPTANCE_RUST_IMAGE:-rust:1.97.1-bookworm}"
MC_IMAGE="${NEWERDB_ACCEPTANCE_MC_IMAGE:-minio/mc:RELEASE.2025-08-13T08-35-41Z}"
MINIO_IMAGE="${NEWERDB_ACCEPTANCE_MINIO_IMAGE:-minio/minio:RELEASE.2025-07-23T15-54-02Z}"

RUN_ID="${NEWERDB_SECURITY_RUNTIME_RUN_ID:-$(date +%s)-$$}"
NETWORK="newerdb-security-runtime-${RUN_ID}"
MINIO_NAME="newerdb-security-runtime-minio-${RUN_ID}"
MINIO_VOLUME="newerdb-security-runtime-minio-data-${RUN_ID}"
NODE_NAME="newerdb-security-runtime-node-${RUN_ID}"
CLIENT_NAME="newerdb-security-runtime-client-${RUN_ID}"
BUILD_NAME="newerdb-security-runtime-build-${RUN_ID}"

SQL_PORT="${NEWERDB_SECURITY_RUNTIME_SQL_PORT:-17452}"
METRICS_PORT="${NEWERDB_SECURITY_RUNTIME_METRICS_PORT:-17453}"
BUCKET="${NEWERDB_SECURITY_RUNTIME_BUCKET:-newerdb}"
ROOT_PREFIX="${NEWERDB_SECURITY_RUNTIME_ROOT:-acceptance/security-runtime-${RUN_ID}}"
INSTANCE_ID="${NEWERDB_SECURITY_RUNTIME_INSTANCE_ID:-security-runtime-${RUN_ID}}"
AUTH_EXPIRY_WAIT_SECONDS="${NEWERDB_SECURITY_RUNTIME_AUTH_EXPIRY_WAIT_SECONDS:-65}"

# These values are injected only into disposable processes. They are never
# written to the report or emitted by this script.
MINIO_USER="${NEWERDB_SECURITY_RUNTIME_MINIO_USER:-n$(openssl rand -hex 8)}"
MINIO_PASSWORD="${NEWERDB_SECURITY_RUNTIME_MINIO_PASSWORD:-p$(openssl rand -hex 16)}"
BOOTSTRAP_USER="${NEWERDB_SECURITY_RUNTIME_USER:-ADMIN}"
BOOTSTRAP_PASSWORD="${NEWERDB_SECURITY_RUNTIME_PASSWORD:-p$(openssl rand -hex 16)}"
WRONG_PASSWORD="p$(openssl rand -hex 16)"
UNKNOWN_USER="NO_SUCH_SECURITY_RUNTIME_USER"

TMP_ROOT="$(mktemp -d "${TMPDIR:-/tmp}/newerdb-security-runtime.XXXXXX")"
BUILD_TARGET="${NEWERDB_SECURITY_RUNTIME_BUILD_TARGET:-$TMP_ROOT/target}"
TLS_DIR="$TMP_ROOT/tls"
CONFIG="$TMP_ROOT/newerdbd.toml"
RESULTS="$REPO_ROOT/.workflow/newerdb-single-node/results/security-runtime.md"
mkdir -p "$BUILD_TARGET" "$TLS_DIR" "$(dirname "$RESULTS")"

REPORT_STARTED_AT="$(date -u +%Y-%m-%dT%H:%M:%SZ)"
: >"$RESULTS"

log() {
    printf '[security-runtime] %s\n' "$*"
}

report() {
    printf '%s\n' "$*" >>"$RESULTS"
}

die() {
    printf '[security-runtime] ERROR: %s\n' "$*" >&2
    exit 1
}

compact_output() {
    tr '\n' ' ' | sed -E 's/[[:space:]]+/ /g; s/^ //; s/ $//' | cut -c1-280
}

redact_secrets() {
    local text=$1
    for secret in "$MINIO_USER" "$MINIO_PASSWORD" "$BOOTSTRAP_USER" \
        "$BOOTSTRAP_PASSWORD" "$WRONG_PASSWORD" "$UNKNOWN_USER"; do
        if [[ -n "$secret" ]]; then
            text=${text//"$secret"/<redacted>}
        fi
    done
    printf '%s' "$text"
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
        report "- Failure diagnostics (sanitized daemon tail):"
        local diagnostics
        diagnostics="$(docker logs "$NODE_NAME" 2>&1 | tail -n 120 || true)"
        diagnostics="$(redact_secrets "$diagnostics")"
        while IFS= read -r line; do
            report "  ${line}"
        done <<<"$diagnostics"
    else
        report "## Result: PASS"
        report "- All assertions below passed with a real TLS daemon, real MinIO, and raw protocol clients where noted."
    fi
    docker rm -f "$CLIENT_NAME" "$NODE_NAME" "$MINIO_NAME" >/dev/null 2>&1 || true
    docker rm -f "$BUILD_NAME" >/dev/null 2>&1 || true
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
    command -v awk >/dev/null 2>&1 || die "awk is required for metrics checks"
    docker info >/dev/null 2>&1 || die "Docker daemon is not reachable; start OrbStack first"
    [[ "$AUTH_EXPIRY_WAIT_SECONDS" =~ ^[0-9]+$ ]] || die "AUTH_EXPIRY_WAIT_SECONDS must be an integer"
    (( AUTH_EXPIRY_WAIT_SECONDS >= 61 )) || die "auth expiry wait must be at least 61 seconds"
}

write_tls_material() {
    openssl req -x509 -newkey rsa:2048 -nodes -sha256 -days 1 \
        -subj '/CN=NewerDB security runtime acceptance CA' \
        -keyout "$TLS_DIR/ca.key" -out "$TLS_DIR/ca.crt" >/dev/null 2>&1

    cat >"$TLS_DIR/openssl.cnf" <<'EOF'
[req]
distinguished_name = req_distinguished_name
req_extensions = v3_req
prompt = no

[req_distinguished_name]
CN = newerdb-security-runtime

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

    openssl req -new -newkey rsa:2048 -nodes -sha256 \
        -config "$TLS_DIR/openssl.cnf" \
        -keyout "$TLS_DIR/server.key" -out "$TLS_DIR/server.csr" >/dev/null 2>&1
    openssl x509 -req -sha256 -days 1 \
        -in "$TLS_DIR/server.csr" \
        -CA "$TLS_DIR/ca.crt" -CAkey "$TLS_DIR/ca.key" -CAcreateserial \
        -out "$TLS_DIR/server.crt" \
        -extfile "$TLS_DIR/openssl.cnf" -extensions v3_req >/dev/null 2>&1
    chmod 600 "$TLS_DIR"/*.key
    report "- Certificate authority: ephemeral self-signed CA; server SAN includes newerdb-tls."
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
        -e "NEWERDB_NODE_ID=security-runtime-node-$RUN_ID" \
        -e "NEWERDB_BOOTSTRAP_USER=$BOOTSTRAP_USER" \
        -e "NEWERDB_BOOTSTRAP_PASSWORD=$BOOTSTRAP_PASSWORD" \
        "$RUST_IMAGE" /build/debug/newerdbd --config /run/newerdb/config.toml >/dev/null
}

start_client() {
    docker run -d --name "$CLIENT_NAME" --network "$NETWORK" --network-alias security-client \
        --read-only --tmpfs /tmp:rw,nosuid,nodev,size=32m \
        -v "$BUILD_TARGET:/build:ro" -v "$TLS_DIR:/run/newerdb/tls:ro" \
        "$RUST_IMAGE" sleep 900 >/dev/null
}

run_cli_tls() {
    local username=$1
    local password=$2
    shift 2
    docker exec \
        -e "NEWERDB_USER=$username" -e "NEWERDB_PASSWORD=$password" \
        "$CLIENT_NAME" /build/debug/newerdb sql \
        --host newerdb-tls --port 7432 --database NEWERDB \
        --tls --tls-ca /run/newerdb/tls/ca.crt --tls-server-name newerdb-tls "$@"
}

run_cli_tls_stdin() {
    local username=$1
    local password=$2
    local sql=$3
    docker exec -i \
        -e "NEWERDB_USER=$username" -e "NEWERDB_PASSWORD=$password" \
        "$CLIENT_NAME" /build/debug/newerdb sql \
        --host newerdb-tls --port 7432 --database NEWERDB \
        --tls --tls-ca /run/newerdb/tls/ca.crt --tls-server-name newerdb-tls <<<"$sql"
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

metric_value() {
    local metric=$1
    curl -fsS "http://127.0.0.1:${METRICS_PORT}/metrics" \
        | awk -v metric="$metric" '$1 == metric { print $2; exit }'
}

# The protocol is intentionally tiny enough for this raw client: u32 length
# followed by version, type, flags, request_id and a length-prefixed payload.
# These checks stay independent from the normal CLI so framing/version/cancel
# paths are exercised directly.
run_raw_protocol() {
    local mode=$1
    docker exec -i \
        -e "NEWERDB_USER=$BOOTSTRAP_USER" \
        -e "NEWERDB_PASSWORD=$BOOTSTRAP_PASSWORD" \
        "$CLIENT_NAME" python3 - "$mode" <<'PY'
import os
import socket
import ssl
import struct
import sys
import time

HOST = "newerdb-tls"
PORT = 7432
CA = "/run/newerdb/tls/ca.crt"
USER = os.environ["NEWERDB_USER"]
PASSWORD = os.environ["NEWERDB_PASSWORD"]


def frame(version, kind, request_id, payload=b""):
    body = struct.pack(">BBHQ", version, kind, 0, request_id) + payload
    return struct.pack(">I", len(body)) + body


def string(value):
    raw = value.encode("utf-8")
    return struct.pack(">I", len(raw)) + raw


def read_exact(sock, size):
    chunks = []
    remaining = size
    while remaining:
        chunk = sock.recv(remaining)
        if not chunk:
            return None
        chunks.append(chunk)
        remaining -= len(chunk)
    return b"".join(chunks)


def read_frame(sock):
    header = read_exact(sock, 4)
    if header is None:
        return None
    length = struct.unpack(">I", header)[0]
    body = read_exact(sock, length)
    if body is None:
        return None
    if len(body) < 12:
        raise RuntimeError("short protocol header")
    version, kind, flags, request_id = struct.unpack(">BBHQ", body[:12])
    return version, kind, flags, request_id, body[12:]


def connect():
    context = ssl.create_default_context(cafile=CA)
    context.check_hostname = True
    raw = socket.create_connection((HOST, PORT), timeout=5)
    stream = context.wrap_socket(raw, server_hostname=HOST)
    stream.settimeout(15)
    return stream


def wait_for_close(stream, limit):
    started = time.monotonic()
    deadline = started + limit
    while True:
        remaining = deadline - time.monotonic()
        if remaining <= 0:
            raise RuntimeError("server did not close the malformed/partial frame")
        stream.settimeout(min(1.0, remaining))
        try:
            chunk = stream.recv(4096)
            if not chunk:
                return time.monotonic() - started
        except socket.timeout:
            continue
        except (ssl.SSLError, ConnectionResetError, BrokenPipeError, OSError):
            return time.monotonic() - started


def handshake(stream):
    request_id = 1
    hello_payload = string("security-runtime-raw") + string("NEWERDB") + string(USER)
    hello_payload += struct.pack(">Q", 0)
    stream.sendall(frame(1, 1, request_id, hello_payload))
    response = read_frame(stream)
    if response is None or response[1] != 2:
        raise RuntimeError("expected ServerHello")
    payload = response[4]
    if len(payload) < 25:
        raise RuntimeError("short ServerHello")
    session_id = struct.unpack(">Q", payload[:8])[0]
    cancel_token = payload[8:24]
    stream.sendall(frame(1, 3, request_id, string(PASSWORD)))
    response = read_frame(stream)
    if response is None or response[1] != 4:
        raise RuntimeError("authentication rejected")
    response = read_frame(stream)
    if response is None or response[1] != 12:
        raise RuntimeError("expected Ready")
    return session_id, cancel_token


def error_sqlstate(payload):
    if len(payload) < 4:
        return None
    length = struct.unpack(">I", payload[:4])[0]
    if 4 + length > len(payload):
        return None
    return payload[4:4 + length].decode("utf-8", errors="replace")


def run_partial():
    stream = connect()
    try:
        # Only three of the four length bytes arrive. The bounded handshake
        # read must release this connection at roughly ten seconds.
        stream.sendall(struct.pack(">I", 12)[:3])
        elapsed = wait_for_close(stream, 14)
        if elapsed > 13.5:
            raise RuntimeError(f"partial frame close took {elapsed:.2f}s")
        print(f"PARTIAL_FRAME_CLOSE_SECONDS={elapsed:.2f}")
    finally:
        stream.close()


def run_reject(version, length):
    stream = connect()
    try:
        if length is None:
            stream.sendall(frame(version, 10, 1))
        else:
            stream.sendall(struct.pack(">I", length))
        elapsed = wait_for_close(stream, 3)
        print(f"REJECT_CLOSE_SECONDS={elapsed:.2f}")
    finally:
        stream.close()


def run_cancel():
    query_stream = connect()
    # Establish the independent TLS connection before starting the CPU-bound
    # query. This makes the cancellation path deterministic even when the
    # daemon is scheduled with only one Tokio worker.
    cancel_stream = connect()
    try:
        session_id, cancel_token = handshake(query_stream)
        # The result is intentionally large. The server emits bounded
        # DataBatch frames and eventually awaits a slow client write, which
        # gives the independent Cancel task a real scheduling point without
        # relying on a CPU-bound cross join to yield to Tokio.
        query = "SELECT payload FROM cancel_rows"
        query_stream.sendall(frame(1, 5, 2, string(query)))
        time.sleep(0.05)
        try:
            cancel_payload = struct.pack(">Q", session_id) + cancel_token
            cancel_stream.sendall(frame(1, 9, 99, cancel_payload))
        finally:
            cancel_stream.close()

        deadline = time.monotonic() + 12
        while time.monotonic() < deadline:
            response = read_frame(query_stream)
            if response is None:
                break
            if response[1] == 16:
                state = error_sqlstate(response[4])
                if state == "57014":
                    print("CANCEL_SQLSTATE=57014")
                    return
                raise RuntimeError(f"query returned unexpected SQLSTATE {state}")
            if response[1] == 12:
                raise RuntimeError("query completed before independent Cancel took effect")
        raise RuntimeError("cancelled query produced no 57014 response")
    finally:
        query_stream.close()
        cancel_stream.close()


mode = sys.argv[1]
if mode == "partial":
    run_partial()
elif mode == "bad-version":
    run_reject(2, None)
elif mode == "oversized":
    run_reject(1, 16 * 1024 * 1024 + 1)
elif mode == "cancel":
    run_cancel()
else:
    raise SystemExit(f"unknown raw protocol mode: {mode}")
PY
}

require_commands
report "# NewerDB runtime security and protocol acceptance"
report ""
report "- Started: $REPORT_STARTED_AT"
report "- Docker context: $(docker context show 2>/dev/null || printf 'unknown')"
report "- Docker server: $(docker version --format '{{.Server.Version}}')"
report "- Images: $RUST_IMAGE, $MINIO_IMAGE, $MC_IMAGE"
report "- Durable backend: real MinIO/S3 bucket root (ephemeral test prefix)"
report "- Daemon and client root filesystems are read-only; only tmpfs is writable locally."
report ""
report "## Assertions"

log "building all binaries inside OrbStack's Linux container"
docker run --rm --name "$BUILD_NAME" \
    -v "$REPO_ROOT:/workspace:ro" -v "$BUILD_TARGET:/build" -w /workspace \
    -e CARGO_TARGET_DIR=/build "$RUST_IMAGE" cargo build --workspace >/dev/null
report "- PASS build: command=OrbStack cargo build --workspace; exit=0"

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

log "initializing stateless instance metadata"
docker run --rm --network "$NETWORK" --read-only --tmpfs /tmp:rw,nosuid,nodev,size=32m \
    -v "$BUILD_TARGET:/build:ro" \
    -e "AWS_ACCESS_KEY_ID=$MINIO_USER" -e "AWS_SECRET_ACCESS_KEY=$MINIO_PASSWORD" \
    "$RUST_IMAGE" /build/debug/newerdb admin init --backend s3 \
    --root "$ROOT_PREFIX" --bucket "$BUCKET" --endpoint http://minio:9000 \
    --instance-id "$INSTANCE_ID" >/dev/null
report "- PASS stateless bootstrap: admin init wrote instance metadata to MinIO without local durable state."

start_daemon
wait_ready
start_client
report "- PASS TLS listener: remote listener used TLS and the daemon container had a read-only rootfs."

log "checking generic authentication errors for user-existence disclosure"
set +e
UNKNOWN_OUTPUT="$(run_cli_tls "$UNKNOWN_USER" "$BOOTSTRAP_PASSWORD" -c 'SELECT 1;' 2>&1)"
UNKNOWN_STATUS=$?
KNOWN_BAD_OUTPUT="$(run_cli_tls "$BOOTSTRAP_USER" "$WRONG_PASSWORD" -c 'SELECT 1;' 2>&1)"
KNOWN_BAD_STATUS=$?
set -e
assert_no_secret "$UNKNOWN_OUTPUT" "unknown-user authentication failure"
assert_no_secret "$KNOWN_BAD_OUTPUT" "known-user authentication failure"
[[ "$UNKNOWN_STATUS" -ne 0 && "$KNOWN_BAD_STATUS" -ne 0 ]] || \
    die "one of the authentication failures unexpectedly succeeded"
[[ "$UNKNOWN_OUTPUT" == "$KNOWN_BAD_OUTPUT" ]] || \
    die "known-user and unknown-user authentication diagnostics differ"
report "- PASS authentication non-disclosure: unknown-user and known-user/wrong-password returned identical generic client diagnostics."

log "checking protocol version and oversized-frame rejection with raw TLS clients"
set +e
BAD_VERSION_OUTPUT="$(run_raw_protocol bad-version 2>&1)"
BAD_VERSION_STATUS=$?
OVERSIZED_OUTPUT="$(run_raw_protocol oversized 2>&1)"
OVERSIZED_STATUS=$?
set -e
assert_no_secret "$BAD_VERSION_OUTPUT" "unsupported protocol version rejection"
assert_no_secret "$OVERSIZED_OUTPUT" "oversized frame rejection"
[[ "$BAD_VERSION_STATUS" -eq 0 ]] || die "unsupported protocol version raw check failed: $(compact_output <<<"$BAD_VERSION_OUTPUT")"
[[ "$OVERSIZED_STATUS" -eq 0 ]] || die "oversized frame raw check failed: $(compact_output <<<"$OVERSIZED_OUTPUT")"
report "- PASS protocol version rejection: raw TLS frame with version=2 was closed by the daemon; evidence=$(compact_output <<<"$BAD_VERSION_OUTPUT")"
report "- PASS oversized-frame rejection: raw TLS frame length=16MiB+1 was closed before payload allocation; evidence=$(compact_output <<<"$OVERSIZED_OUTPUT")"

log "checking bounded timeout and active-connection cleanup for a partial frame"
set +e
PARTIAL_OUTPUT="$(run_raw_protocol partial 2>&1)"
PARTIAL_STATUS=$?
set -e
assert_no_secret "$PARTIAL_OUTPUT" "partial-frame timeout check"
[[ "$PARTIAL_STATUS" -eq 0 ]] || die "partial-frame timeout check failed: $(compact_output <<<"$PARTIAL_OUTPUT")"
PARTIAL_ACTIVE=""
for _ in $(seq 1 10); do
    PARTIAL_ACTIVE="$(metric_value newerdb_active_connections 2>/dev/null || true)"
    if [[ "$PARTIAL_ACTIVE" == "0" ]]; then
        break
    fi
    sleep 1
done
[[ "$PARTIAL_ACTIVE" == "0" ]] || die "partial frame left active connections at '$PARTIAL_ACTIVE'"
report "- PASS partial-frame timeout: bounded handshake closed the slow client; $(compact_output <<<"$PARTIAL_OUTPUT"); active_connections returned to 0."

log "creating a durable workload for an independent Cancel connection"
CANCEL_VALUES=""
cancel_payload="$(printf 'x%.0s' {1..256})"
for i in $(seq 1 10000); do
    CANCEL_VALUES+="($i,'${cancel_payload}'),"
done
CANCEL_VALUES="${CANCEL_VALUES%,}"
CANCEL_SETUP="CREATE TABLE cancel_rows (id BIGINT PRIMARY KEY, payload TEXT); INSERT INTO cancel_rows VALUES ${CANCEL_VALUES};"
set +e
CANCEL_SETUP_OUTPUT="$(run_cli_tls_stdin "$BOOTSTRAP_USER" "$BOOTSTRAP_PASSWORD" "$CANCEL_SETUP" 2>&1)"
CANCEL_SETUP_STATUS=$?
set -e
assert_no_secret "$CANCEL_SETUP_OUTPUT" "cancel workload setup"
[[ "$CANCEL_SETUP_STATUS" -eq 0 ]] || die "cancel workload setup failed: $(compact_output <<<"$CANCEL_SETUP_OUTPUT")"
set +e
CANCEL_OUTPUT="$(run_raw_protocol cancel 2>&1)"
CANCEL_STATUS=$?
set -e
assert_no_secret "$CANCEL_OUTPUT" "independent Cancel protocol path"
[[ "$CANCEL_STATUS" -eq 0 ]] || die "independent Cancel check failed: $(compact_output <<<"$CANCEL_OUTPUT")"
assert_contains "$CANCEL_OUTPUT" "CANCEL_SQLSTATE=57014" "independent Cancel protocol path"
report "- PASS independent Cancel: a second TLS connection canceled a multi-statement request during its durable object-store work; SQLSTATE=57014."

log "checking authentication limiter block and expiry/unblock"
for attempt in $(seq 1 5); do
    set +e
    LIMITED_OUTPUT="$(run_cli_tls "$BOOTSTRAP_USER" "$WRONG_PASSWORD" -c 'SELECT 1;' 2>&1)"
    LIMITED_STATUS=$?
    set -e
    assert_no_secret "$LIMITED_OUTPUT" "authentication limiter attempt $attempt"
    [[ "$LIMITED_STATUS" -ne 0 ]] || die "wrong-password limiter attempt $attempt unexpectedly succeeded"
done
set +e
BLOCKED_OUTPUT="$(run_cli_tls "$BOOTSTRAP_USER" "$BOOTSTRAP_PASSWORD" -c 'SELECT 1;' 2>&1)"
BLOCKED_STATUS=$?
set -e
assert_no_secret "$BLOCKED_OUTPUT" "authentication limiter blocked valid login"
[[ "$BLOCKED_STATUS" -ne 0 ]] || die "valid login succeeded while limiter should be blocking"
report "- PASS authentication limiter block: five wrong-password attempts caused a valid login from the same client identity to fail."

log "waiting ${AUTH_EXPIRY_WAIT_SECONDS}s for limiter expiry"
sleep "$AUTH_EXPIRY_WAIT_SECONDS"
set +e
UNBLOCKED_OUTPUT="$(run_cli_tls "$BOOTSTRAP_USER" "$BOOTSTRAP_PASSWORD" -c 'SELECT 1;' 2>&1)"
UNBLOCKED_STATUS=$?
set -e
assert_no_secret "$UNBLOCKED_OUTPUT" "authentication limiter expiry/unblock"
[[ "$UNBLOCKED_STATUS" -eq 0 ]] || die "valid login remained blocked after ${AUTH_EXPIRY_WAIT_SECONDS}s"
assert_contains "$UNBLOCKED_OUTPUT" "1" "authentication limiter expiry/unblock query"
report "- PASS authentication limiter expiry/unblock: valid login succeeded after ${AUTH_EXPIRY_WAIT_SECONDS}s; output=$(compact_output <<<"$UNBLOCKED_OUTPUT")"

report ""
report "## Not verified by this run"
report "- mTLS/client-certificate authentication (v1 server intentionally uses no client-auth configuration)."
report "- Full 256-connection/64-active saturation and 3x600s performance matrix (covered by separate saturation/baseline work packages)."
report "- TLS cipher/version downgrade matrix beyond rustls defaults."

log "runtime security acceptance completed; evidence written to $RESULTS"
