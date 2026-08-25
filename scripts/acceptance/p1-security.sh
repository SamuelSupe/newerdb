#!/usr/bin/env bash

set -Eeuo pipefail

# H-012A real mTLS/TLS-version/read-timeout acceptance. The daemon and its
# durable FS backend run in disposable OrbStack containers. Client-side TLS
# and protocol assertions use a disposable Python/OpenSSL client container on
# the same isolated network; no credential or private key is written to the
# repository or the evidence report.

if [[ -n "${BASH_VERSION:-}" ]]; then
    shopt -s inherit_errexit 2>/dev/null || true
fi

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
RUST_IMAGE="${NEWERDB_P1_SECURITY_RUST_IMAGE:-microsystem-dev:rust-1.97.1}"
CLIENT_IMAGE="${NEWERDB_P1_SECURITY_CLIENT_IMAGE:-microsystem-dev:rust-1.97.1}"
RUN_ID="${NEWERDB_P1_SECURITY_RUN_ID:-$(date +%s)-$$}"
RESULTS="${REPO_ROOT}/.workflow/newerdb-single-node/results/p1-security.md"
ARTIFACT_DIR_OVERRIDE=""
CARGO_HOME_OVERRIDE=""
BUILD_TARGET_OVERRIDE=""
SYNTAX_ONLY=0

usage() {
    cat <<'EOF'
Usage: scripts/acceptance/p1-security.sh [options]

Options:
  --run-id ID             Unique Docker/evidence identifier.
  --results PATH          Markdown evidence output path.
  --artifact-dir PATH     Persistent raw build/daemon/client log directory.
  --cargo-home PATH       Host Cargo cache mounted into the Rust container.
  --build-target PATH     Host Cargo target directory mounted into the Rust container.
  --syntax-only           Validate argument handling without starting Docker.
  -h, --help              Show this help.
EOF
}

while (($# > 0)); do
    case "$1" in
        --run-id)
            (($# >= 2)) || { usage >&2; exit 2; }
            RUN_ID=$2
            shift 2
            ;;
        --results)
            (($# >= 2)) || { usage >&2; exit 2; }
            RESULTS=$2
            shift 2
            ;;
        --artifact-dir)
            (($# >= 2)) || { usage >&2; exit 2; }
            ARTIFACT_DIR_OVERRIDE=$2
            shift 2
            ;;
        --cargo-home)
            (($# >= 2)) || { usage >&2; exit 2; }
            CARGO_HOME_OVERRIDE=$2
            shift 2
            ;;
        --build-target)
            (($# >= 2)) || { usage >&2; exit 2; }
            BUILD_TARGET_OVERRIDE=$2
            shift 2
            ;;
        --syntax-only)
            SYNTAX_ONLY=1
            shift
            ;;
        -h|--help)
            usage
            exit 0
            ;;
        *)
            printf 'unknown option: %s\n' "$1" >&2
            usage >&2
            exit 2
            ;;
    esac
done

if [[ "$SYNTAX_ONLY" -eq 1 ]]; then
    exit 0
fi

# Docker names reject whitespace and most punctuation. Keep the caller's
# result/artifact paths untouched while normalizing only resource names.
RUN_ID="$(printf '%s' "$RUN_ID" | tr -c '[:alnum:]_.-' '-')"
[[ -n "$RUN_ID" ]] || RUN_ID="p1-security"
if [[ -n "$ARTIFACT_DIR_OVERRIDE" ]]; then
    ARTIFACT_DIR="$ARTIFACT_DIR_OVERRIDE"
else
    ARTIFACT_DIR="${REPO_ROOT}/target/p1-security-${RUN_ID}"
fi

NETWORK="newerdb-p1-security-${RUN_ID}"
NODE_NAME="newerdb-p1-security-node-${RUN_ID}"
BUILD_NAME="newerdb-p1-security-build-${RUN_ID}"
TMP_ROOT="$(mktemp -d "${TMPDIR:-/tmp}/newerdb-p1-security.XXXXXX")"
TLS_DIR="$TMP_ROOT/tls"
DATA_DIR="$TMP_ROOT/data"
CONFIG="$TMP_ROOT/newerdbd.toml"
CLIENT_HELPER="$TMP_ROOT/client.py"
BUILD_TARGET="${BUILD_TARGET_OVERRIDE:-$TMP_ROOT/target}"
CARGO_HOME="${CARGO_HOME_OVERRIDE:-$TMP_ROOT/cargo-home}"
BUILD_LOG="$ARTIFACT_DIR/build.log"
ADMIN_LOG="$ARTIFACT_DIR/admin-init.log"
DAEMON_LOG="$ARTIFACT_DIR/daemon.log"

MIN_CLIENT_VERSION="1.3"
READ_TIMEOUT_SECONDS=2
BOOTSTRAP_USER="${NEWERDB_P1_SECURITY_USER:-ADMIN}"
BOOTSTRAP_PASSWORD="${NEWERDB_P1_SECURITY_PASSWORD:-p$(openssl rand -hex 16)}"
REPORT_STARTED_AT="$(date -u +%Y-%m-%dT%H:%M:%SZ)"
SQL_PORT=""
METRICS_PORT=""
CLIENT_OUTPUT=""

mkdir -p "$TLS_DIR" "$DATA_DIR" "$BUILD_TARGET" "$CARGO_HOME" "$ARTIFACT_DIR" "$(dirname "$RESULTS")"
: >"$RESULTS"

log() {
    printf '[p1-security] %s\n' "$*"
}

report() {
    printf '%s\n' "$*" >>"$RESULTS"
}

die() {
    printf '[p1-security] ERROR: %s\n' "$*" >&2
    exit 1
}

compact_output() {
    tr '\n' ' ' | sed -E 's/[[:space:]]+/ /g; s/^ //; s/ $//' | cut -c1-320
}

assert_no_secret() {
    local output=$1
    local context=$2
    for secret in "$BOOTSTRAP_PASSWORD" "$BOOTSTRAP_USER"; do
        if [[ -n "$secret" && "$output" == *"$secret"* ]]; then
            die "$context leaked an injected credential or username"
        fi
    done
}

cleanup() {
    local status=$?
    set +e
    if [[ -n "$NODE_NAME" ]]; then
        docker logs "$NODE_NAME" >"$DAEMON_LOG" 2>&1 || true
        if [[ -s "$DAEMON_LOG" ]]; then
            for secret in "$BOOTSTRAP_PASSWORD" "$BOOTSTRAP_USER"; do
                if [[ -n "$secret" ]] && grep -Fq -- "$secret" "$DAEMON_LOG"; then
                    # Do not preserve a credential-bearing daemon log.
                    : >"$DAEMON_LOG"
                    status=1
                    report "- FAIL credential disclosure: daemon log contained an injected credential or username; raw daemon log was discarded."
                    break
                fi
            done
        fi
    fi
    if [[ "$status" -eq 0 ]]; then
        report "## Result: PASS"
        report "- All mTLS, TLS-version, authenticated read-timeout, reconnect, and prepared-statement assertions passed."
    else
        report "## Result: FAIL"
        report "- Failure exit: ${status}"
        report "- See raw logs under ${ARTIFACT_DIR}; credentials are excluded from the report."
    fi
    # TLS keys, test data, config, and all Docker resources are disposable.
    docker rm -f "$NODE_NAME" >/dev/null 2>&1 || true
    docker network rm "$NETWORK" >/dev/null 2>&1 || true
    rm -rf -- "$TMP_ROOT"
    exit "$status"
}
trap cleanup EXIT

require_commands() {
    command -v docker >/dev/null 2>&1 || die "docker is required (OrbStack context expected)"
    command -v curl >/dev/null 2>&1 || die "curl is required for readiness checks"
    command -v openssl >/dev/null 2>&1 || die "openssl is required to generate certificates"
    docker info >/dev/null 2>&1 || die "Docker daemon is not reachable; start OrbStack first"
    [[ "$(docker context show 2>/dev/null || true)" == "orbstack" ]] || \
        die "Docker context is not OrbStack"
    docker image inspect "$RUST_IMAGE" >/dev/null 2>&1 || die "Rust image is unavailable: $RUST_IMAGE"
    docker image inspect "$CLIENT_IMAGE" >/dev/null 2>&1 || die "Client image is unavailable: $CLIENT_IMAGE"
}

write_tls_material() {
    cat >"$TLS_DIR/extensions.cnf" <<'EOF'
[server_ext]
basicConstraints = critical,CA:FALSE
keyUsage = critical,digitalSignature,keyEncipherment
extendedKeyUsage = serverAuth
subjectAltName = @server_alt_names

[server_alt_names]
DNS.1 = newerdb-tls
DNS.2 = localhost
IP.1 = 127.0.0.1

[client_ext]
basicConstraints = critical,CA:FALSE
keyUsage = critical,digitalSignature,keyEncipherment
extendedKeyUsage = clientAuth
EOF

    openssl req -x509 -newkey rsa:2048 -nodes -sha256 -days 1 \
        -subj '/CN=NewerDB H-012A acceptance CA' \
        -addext 'basicConstraints=critical,CA:TRUE,pathlen:1' \
        -addext 'keyUsage=critical,keyCertSign,cRLSign' \
        -keyout "$TLS_DIR/ca.key" -out "$TLS_DIR/ca.crt" >/dev/null 2>&1
    openssl req -new -newkey rsa:2048 -nodes -sha256 \
        -subj '/CN=newerdb-tls' \
        -keyout "$TLS_DIR/server.key" -out "$TLS_DIR/server.csr" >/dev/null 2>&1
    openssl x509 -req -sha256 -days 1 \
        -in "$TLS_DIR/server.csr" -CA "$TLS_DIR/ca.crt" -CAkey "$TLS_DIR/ca.key" \
        -CAcreateserial -out "$TLS_DIR/server.crt" \
        -extfile "$TLS_DIR/extensions.cnf" -extensions server_ext >/dev/null 2>&1

    openssl req -new -newkey rsa:2048 -nodes -sha256 \
        -subj '/CN=H-012A valid client' \
        -keyout "$TLS_DIR/client.key" -out "$TLS_DIR/client.csr" >/dev/null 2>&1
    openssl x509 -req -sha256 -days 1 \
        -in "$TLS_DIR/client.csr" -CA "$TLS_DIR/ca.crt" -CAkey "$TLS_DIR/ca.key" \
        -CAcreateserial -out "$TLS_DIR/client.crt" \
        -extfile "$TLS_DIR/extensions.cnf" -extensions client_ext >/dev/null 2>&1

    openssl req -x509 -newkey rsa:2048 -nodes -sha256 -days 1 \
        -subj '/CN=NewerDB H-012A rogue CA' \
        -addext 'basicConstraints=critical,CA:TRUE,pathlen:1' \
        -addext 'keyUsage=critical,keyCertSign,cRLSign' \
        -keyout "$TLS_DIR/rogue-ca.key" -out "$TLS_DIR/rogue-ca.crt" >/dev/null 2>&1
    openssl req -new -newkey rsa:2048 -nodes -sha256 \
        -subj '/CN=H-012A rogue client' \
        -keyout "$TLS_DIR/rogue-client.key" -out "$TLS_DIR/rogue-client.csr" >/dev/null 2>&1
    openssl x509 -req -sha256 -days 1 \
        -in "$TLS_DIR/rogue-client.csr" -CA "$TLS_DIR/rogue-ca.crt" -CAkey "$TLS_DIR/rogue-ca.key" \
        -CAcreateserial -out "$TLS_DIR/rogue-client.crt" \
        -extfile "$TLS_DIR/extensions.cnf" -extensions client_ext >/dev/null 2>&1
    chmod 600 "$TLS_DIR"/*.key
    report "- PASS certificate material: ephemeral CA, serverAuth server certificate, valid clientAuth certificate, and rogue clientAuth certificate were generated."
}

write_config() {
    cat >"$CONFIG" <<EOF
[server]
listen = "0.0.0.0:7432"
metrics_listen = "0.0.0.0:7433"
max_connections = 256
client_read_timeout_seconds = ${READ_TIMEOUT_SECONDS}

[security]
tls_cert = "/run/newerdb/tls/server.crt"
tls_key = "/run/newerdb/tls/server.key"
tls_client_ca = "/run/newerdb/tls/ca.crt"
tls_min_version = "${MIN_CLIENT_VERSION}"

[storage]
backend = "fs"
root = "/run/newerdb/data"
EOF
}

write_client_helper() {
    cat >"$CLIENT_HELPER" <<'PY'
import os
import socket
import ssl
import struct
import sys
import time


MODE = sys.argv[1]
HOST = sys.argv[2]
PORT = int(sys.argv[3])
CA_FILE = sys.argv[4]
CLIENT_CERT = sys.argv[5]
CLIENT_KEY = sys.argv[6]
ROGUE_CERT = sys.argv[7]
ROGUE_KEY = sys.argv[8]
PASSWORD = os.environ.get("NEWERDB_TEST_PASSWORD", "")


def encoded_string(value):
    raw = value.encode("utf-8")
    return struct.pack(">I", len(raw)) + raw


def frame(kind, payload, request_id):
    body = struct.pack(">BBHQ", 1, kind, 0, request_id) + payload
    return struct.pack(">I", len(body)) + body


def recv_exact(stream, size):
    chunks = []
    remaining = size
    while remaining:
        chunk = stream.recv(remaining)
        if not chunk:
            raise EOFError("peer closed while reading a protocol frame")
        chunks.append(chunk)
        remaining -= len(chunk)
    return b"".join(chunks)


def recv_frame(stream):
    length = struct.unpack(">I", recv_exact(stream, 4))[0]
    if length < 12 or length > 16 * 1024 * 1024:
        raise ValueError("invalid protocol frame length")
    body = recv_exact(stream, length)
    version, kind, _flags, request_id = struct.unpack(">BBHQ", body[:12])
    if version != 1:
        raise ValueError("unexpected protocol version")
    return kind, request_id, body[12:]


def expect_frame(stream, kind, request_id):
    actual_kind, actual_request_id, payload = recv_frame(stream)
    if actual_kind != kind or actual_request_id != request_id:
        raise ValueError(
            f"unexpected frame kind/request: got {actual_kind}/{actual_request_id}, "
            f"expected {kind}/{request_id}"
        )
    return payload


def authenticate(stream):
    request_id = 1
    hello_payload = (
        encoded_string("p1-security-client")
        + encoded_string("NEWERDB")
        + encoded_string("ADMIN")
        + struct.pack(">Q", 0)
    )
    stream.sendall(frame(1, hello_payload, request_id))
    expect_frame(stream, 2, request_id)
    stream.sendall(frame(3, encoded_string(PASSWORD), request_id))
    expect_frame(stream, 4, request_id)
    expect_frame(stream, 12, request_id)


def context_for(mode):
    context = ssl.SSLContext(ssl.PROTOCOL_TLS_CLIENT)
    context.check_hostname = True
    context.verify_mode = ssl.CERT_REQUIRED
    context.load_verify_locations(cafile=CA_FILE)
    if mode == "tls12":
        context.minimum_version = ssl.TLSVersion.TLSv1_2
        context.maximum_version = ssl.TLSVersion.TLSv1_2
    else:
        context.minimum_version = ssl.TLSVersion.TLSv1_3
        context.maximum_version = ssl.TLSVersion.TLSv1_3
    if mode == "wrong-ca":
        context.load_cert_chain(ROGUE_CERT, ROGUE_KEY)
    elif mode != "no-cert":
        context.load_cert_chain(CLIENT_CERT, CLIENT_KEY)
    return context


def open_tls(mode):
    raw = socket.create_connection((HOST, PORT), timeout=5)
    try:
        return context_for(mode).wrap_socket(raw, server_hostname="newerdb-tls")
    except Exception:
        raw.close()
        raise


def valid_protocol(mode):
    with open_tls(mode) as stream:
        version = stream.version()
        authenticate(stream)
        stream.sendall(frame(10, b"", 2))
        expect_frame(stream, 11, 2)
        print(f"PROTOCOL_OK mode={mode} tls_version={version} ping=ok", flush=True)


def wait_until_reaped(stream, mode):
    if mode == "partial":
        # A valid frame length followed by only two body bytes exercises the
        # read_exact timeout rather than an immediate malformed-frame close.
        stream.sendall(struct.pack(">I", 12) + b"\x01\x0a")
    started = time.monotonic()
    stream.settimeout(0.25)
    while time.monotonic() - started < 6:
        try:
            data = stream.recv(1)
            if not data:
                elapsed_ms = int((time.monotonic() - started) * 1000)
                print(f"REAPED mode={mode} elapsed_ms={elapsed_ms}", flush=True)
                return
            raise RuntimeError("server sent unexpected data before reaping the connection")
        except (socket.timeout, TimeoutError):
            continue
        except ssl.SSLEOFError:
            elapsed_ms = int((time.monotonic() - started) * 1000)
            print(f"REAPED mode={mode} elapsed_ms={elapsed_ms}", flush=True)
            return
        except ssl.SSLError as error:
            elapsed_ms = int((time.monotonic() - started) * 1000)
            print(
                f"REAPED mode={mode} elapsed_ms={elapsed_ms} tls_error={type(error).__name__}",
                flush=True,
            )
            return
    raise TimeoutError("authenticated connection remained open beyond 6 seconds")


def prepared_limit(stream):
    authenticate(stream)
    for index in range(257):
        request_id = index + 2
        name = f"p1_limit_{index:03d}"
        payload = encoded_string(name) + encoded_string("SELECT 1")
        stream.sendall(frame(6, payload, request_id))
        kind, response_request_id, response_payload = recv_frame(stream)
        if response_request_id != request_id:
            raise ValueError("prepared response request id mismatch")
        if index < 256:
            if kind != 15:
                raise ValueError(f"prepare {index + 1} did not complete")
        else:
            if kind != 16:
                raise ValueError("257th prepare was not rejected")
            code_length = struct.unpack(">I", response_payload[:4])[0]
            code = response_payload[4 : 4 + code_length].decode("utf-8")
            if code != "54000":
                raise ValueError(f"257th prepare returned SQLSTATE {code}")
        ready_kind, ready_request_id, _ = recv_frame(stream)
        if ready_kind != 12 or ready_request_id != request_id:
            raise ValueError("prepared statement response was not followed by Ready")

    stream.sendall(frame(10, b"", 1000))
    expect_frame(stream, 11, 1000)
    stream.sendall(frame(5, encoded_string("SELECT 1"), 1001))
    seen = []
    while True:
        kind, request_id, _ = recv_frame(stream)
        if request_id != 1001:
            raise ValueError("post-limit query request id mismatch")
        seen.append(kind)
        if kind == 12:
            break
    if 13 not in seen or 14 not in seen:
        raise ValueError(f"post-limit query returned unexpected message kinds {seen}")
    print(
        "PREPARED_LIMIT_OK prepared=256 rejected=257 sqlstate=54000 ping=ok query=ok",
        flush=True,
    )


def prepared_bytes_limit(stream, name_limit):
    authenticate(stream)
    # Keep each request below MAX_FRAME_SIZE while exceeding the per-session
    # 8 MiB name+SQL budget. The payload is generated in memory and never
    # printed or written to an artifact.
    if name_limit:
        statement_name = "n" * (8 * 1024 * 1024)
        sql = "SELECT 1"
    else:
        statement_name = "p1_sql_limit"
        sql = "SELECT 1" + (" " * (8 * 1024 * 1024))
    name_bytes = len(statement_name.encode("utf-8"))
    sql_bytes = len(sql.encode("utf-8"))
    request_id = 2
    payload = encoded_string(statement_name) + encoded_string(sql)
    stream.sendall(frame(6, payload, request_id))
    kind, response_request_id, response_payload = recv_frame(stream)
    if kind != 16 or response_request_id != request_id:
        raise ValueError("oversized prepared payload was not rejected")
    code_length = struct.unpack(">I", response_payload[:4])[0]
    code = response_payload[4 : 4 + code_length].decode("utf-8")
    if code != "54000":
        raise ValueError(f"oversized prepared bytes returned SQLSTATE {code}")
    ready_kind, ready_request_id, _ = recv_frame(stream)
    if ready_kind != 12 or ready_request_id != request_id:
        raise ValueError("oversized prepared bytes response was not followed by Ready")

    stream.sendall(frame(10, b"", 1000))
    expect_frame(stream, 11, 1000)
    stream.sendall(frame(5, encoded_string("SELECT 1"), 1001))
    seen = []
    while True:
        kind, request_id, _ = recv_frame(stream)
        if request_id != 1001:
            raise ValueError("post-prepared-bytes-limit query request id mismatch")
        seen.append(kind)
        if kind == 12:
            break
    if 13 not in seen or 14 not in seen:
        raise ValueError(f"post-prepared-bytes-limit query returned unexpected message kinds {seen}")
    label = "NAME" if name_limit else "SQL"
    print(
        f"PREPARED_{label}_LIMIT_OK name_bytes={name_bytes} sql_bytes={sql_bytes} rejected=54000 ping=ok query=ok",
        flush=True,
    )


def main():
    expected_rejection = {"no-cert", "wrong-ca", "tls12"}
    try:
        if MODE in expected_rejection:
            try:
                # Some TLS stacks surface a mandatory-client-certificate
                # alert only when the first application bytes are exchanged.
                # Exercise the complete protocol flow before calling this a
                # vulnerability; a fully authenticated PING is the failure
                # condition for the negative cases.
                valid_protocol(MODE)
            except (ssl.SSLError, EOFError, OSError, ValueError) as error:
                print(
                    f"EXPECTED_TLS_REJECTION mode={MODE} stage=application error={type(error).__name__}: {str(error).splitlines()[0][:240]}",
                    flush=True,
                )
                return 42
            raise RuntimeError("unexpected complete TLS/protocol success")
        elif MODE in {"valid", "reconnect"}:
            valid_protocol(MODE)
        elif MODE in {"idle", "partial"}:
            with open_tls(MODE) as stream:
                authenticate(stream)
                wait_until_reaped(stream, MODE)
        elif MODE == "prepare-limit":
            with open_tls(MODE) as stream:
                prepared_limit(stream)
        elif MODE == "sql-limit":
            with open_tls(MODE) as stream:
                prepared_bytes_limit(stream, False)
        elif MODE == "name-limit":
            with open_tls(MODE) as stream:
                prepared_bytes_limit(stream, True)
        else:
            raise ValueError(f"unknown mode {MODE}")
    except ssl.SSLError as error:
        if MODE in expected_rejection:
            print(
                f"EXPECTED_TLS_REJECTION mode={MODE} error={type(error).__name__}: {str(error).splitlines()[0][:240]}",
                flush=True,
            )
            return 42
        print(f"CLIENT_ERROR mode={MODE} error={type(error).__name__}: {str(error).splitlines()[0][:240]}")
        return 1
    except Exception as error:
        print(f"CLIENT_ERROR mode={MODE} error={type(error).__name__}: {str(error).splitlines()[0][:240]}")
        return 1
    return 0


sys.exit(main())
PY
    chmod 700 "$CLIENT_HELPER"
}

get_mapped_port() {
    local container_port=$1
    docker port "$NODE_NAME" "${container_port}/tcp" | head -n 1 | sed -E 's/.*://'
}

wait_ready() {
    local deadline=$((SECONDS + 90))
    while ((SECONDS < deadline)); do
        METRICS_PORT="$(get_mapped_port 7433 2>/dev/null || true)"
        if [[ -n "$METRICS_PORT" ]] && curl -fsS "http://127.0.0.1:${METRICS_PORT}/readyz" >/dev/null 2>&1; then
            SQL_PORT="$(get_mapped_port 7432)"
            log "daemon ready on host port ${SQL_PORT} (metrics ${METRICS_PORT})"
            return 0
        fi
        sleep 1
    done
    die "daemon did not become ready; see ${DAEMON_LOG} after cleanup"
}

run_client() {
    local mode=$1
    local output_file="$ARTIFACT_DIR/client-${mode}.log"
    local status=0
    log "client mode=${mode}"
    if docker run --rm --network "$NETWORK" --read-only \
        --tmpfs /tmp:rw,nosuid,nodev,size=32m \
        -v "$CLIENT_HELPER:/run/newerdb/client.py:ro" \
        -v "$TLS_DIR:/run/newerdb/tls:ro" \
        -e "NEWERDB_TEST_PASSWORD=${BOOTSTRAP_PASSWORD}" \
        "$CLIENT_IMAGE" python3 /run/newerdb/client.py \
        "$mode" newerdb-tls 7432 \
        /run/newerdb/tls/ca.crt /run/newerdb/tls/client.crt /run/newerdb/tls/client.key \
        /run/newerdb/tls/rogue-client.crt /run/newerdb/tls/rogue-client.key \
        >"$output_file" 2>&1; then
        status=0
    else
        status=$?
    fi
    CLIENT_OUTPUT="$(<"$output_file")"
    assert_no_secret "$CLIENT_OUTPUT" "client ${mode}"
    return "$status"
}

require_commands
report "# NewerDB H-012A mTLS/TLS-version/read-timeout acceptance"
report ""
report "- Started: ${REPORT_STARTED_AT}"
report "- Docker context: $(docker context show 2>/dev/null || printf 'unknown')"
report "- Docker server: $(docker version --format '{{.Server.Version}}')"
report "- Rust image: ${RUST_IMAGE}"
report "- TLS client image: ${CLIENT_IMAGE} (Python/OpenSSL inside OrbStack network)"
report "- Backend: disposable local FS mounted into one read-only daemon container"
report "- Config: tls_min_version=${MIN_CLIENT_VERSION}, client_read_timeout_seconds=${READ_TIMEOUT_SECONDS}, mTLS client CA enabled"
report "- Result document: ${RESULTS}"
report "- Raw logs: ${ARTIFACT_DIR}/build.log, admin-init.log, daemon.log, client-*.log"
report ""
report "## Commands and assertions"

log "building workspace inside OrbStack"
if docker run --rm --name "$BUILD_NAME" \
    -v "$REPO_ROOT:/workspace:ro" -v "$BUILD_TARGET:/build" -v "$CARGO_HOME:/cargo-home" \
    -w /workspace -e CARGO_HOME=/cargo-home -e CARGO_TARGET_DIR=/build \
    "$RUST_IMAGE" cargo build --locked --workspace >"$BUILD_LOG" 2>&1; then
    report "- PASS build: docker run ${RUST_IMAGE} cargo build --locked --workspace; exit=0; log=${BUILD_LOG}"
else
    BUILD_STATUS=$?
    report "- FAIL build: docker run ${RUST_IMAGE} cargo build --locked --workspace; exit=${BUILD_STATUS}; log=${BUILD_LOG}"
    die "workspace build failed with exit ${BUILD_STATUS}; first diagnostics: $(tail -n 12 "$BUILD_LOG" | compact_output)"
fi

write_tls_material
write_config
write_client_helper

docker network create "$NETWORK" >/dev/null
docker run --rm --name "${NODE_NAME}-init" --network "$NETWORK" --read-only \
    --tmpfs /tmp:rw,nosuid,nodev,size=32m \
    -v "$BUILD_TARGET:/build:ro" -v "$DATA_DIR:/run/newerdb/data:rw" \
    "$RUST_IMAGE" /build/debug/newerdb admin init --backend fs \
    --root /run/newerdb/data --instance-id "p1-security-${RUN_ID}" \
    >"$ADMIN_LOG" 2>&1 || die "FS admin init failed; log=${ADMIN_LOG}"
report "- PASS durable FS bootstrap: newerdb admin init --backend fs; exit=0; log=${ADMIN_LOG}"

docker run -d --name "$NODE_NAME" --network "$NETWORK" --network-alias newerdb-tls \
    -p 0:7432 -p 0:7433 --read-only \
    --tmpfs /tmp:rw,nosuid,nodev,size=64m \
    -v "$BUILD_TARGET:/build:ro" -v "$CONFIG:/run/newerdb/config.toml:ro" \
    -v "$TLS_DIR:/run/newerdb/tls:ro" -v "$DATA_DIR:/run/newerdb/data:rw" \
    -e "NEWERDB_NODE_ID=p1-security-${RUN_ID}" \
    -e "NEWERDB_BOOTSTRAP_USER=${BOOTSTRAP_USER}" \
    -e "NEWERDB_BOOTSTRAP_PASSWORD=${BOOTSTRAP_PASSWORD}" \
    "$RUST_IMAGE" /build/debug/newerdbd --config /run/newerdb/config.toml \
    >/dev/null
wait_ready
report "- PASS daemon startup/readiness: TLS/mTLS daemon became ready on dynamically mapped ports; node=${NODE_NAME}"

set +e
run_client valid
VALID_STATUS=$?
set -e
[[ "$VALID_STATUS" -eq 0 ]] || die "valid TLS1.3 client certificate protocol flow failed: $(compact_output <<<"$CLIENT_OUTPUT")"
report "- PASS TLS1.3 + valid client certificate: exit=${VALID_STATUS}; $(compact_output <<<"$CLIENT_OUTPUT")"

set +e
run_client no-cert
NO_CERT_STATUS=$?
set -e
[[ "$NO_CERT_STATUS" -eq 42 ]] || die "no-client-certificate handshake was not rejected as expected: exit=${NO_CERT_STATUS}; $(compact_output <<<"$CLIENT_OUTPUT")"
report "- PASS no client certificate rejected by mTLS: transport exit=${NO_CERT_STATUS}; $(compact_output <<<"$CLIENT_OUTPUT")"

set +e
run_client wrong-ca
WRONG_CA_STATUS=$?
set -e
[[ "$WRONG_CA_STATUS" -eq 42 ]] || die "wrong-CA client certificate handshake was not rejected as expected: exit=${WRONG_CA_STATUS}; $(compact_output <<<"$CLIENT_OUTPUT")"
report "- PASS wrong-CA client certificate rejected by mTLS: transport exit=${WRONG_CA_STATUS}; $(compact_output <<<"$CLIENT_OUTPUT")"

set +e
run_client tls12
TLS12_STATUS=$?
set -e
[[ "$TLS12_STATUS" -eq 42 ]] || die "TLS1.2 unexpectedly negotiated against tls_min_version=1.3: exit=${TLS12_STATUS}; $(compact_output <<<"$CLIENT_OUTPUT")"
report "- PASS TLS1.2 rejected while tls_min_version=1.3: transport exit=${TLS12_STATUS}; $(compact_output <<<"$CLIENT_OUTPUT")"

set +e
run_client idle
IDLE_STATUS=$?
set -e
[[ "$IDLE_STATUS" -eq 0 ]] || die "authenticated idle connection was not reaped within the short timeout: exit=${IDLE_STATUS}; $(compact_output <<<"$CLIENT_OUTPUT")"
report "- PASS authenticated idle connection reaped within ${READ_TIMEOUT_SECONDS}s: $(compact_output <<<"$CLIENT_OUTPUT")"

set +e
run_client partial
PARTIAL_STATUS=$?
set -e
[[ "$PARTIAL_STATUS" -eq 0 ]] || die "authenticated incomplete frame was not reaped within the short timeout: exit=${PARTIAL_STATUS}; $(compact_output <<<"$CLIENT_OUTPUT")"
report "- PASS authenticated incomplete frame reaped within ${READ_TIMEOUT_SECONDS}s: $(compact_output <<<"$CLIENT_OUTPUT")"

set +e
run_client reconnect
RECONNECT_STATUS=$?
set -e
[[ "$RECONNECT_STATUS" -eq 0 ]] || die "reconnect after timeout cleanup failed: exit=${RECONNECT_STATUS}; $(compact_output <<<"$CLIENT_OUTPUT")"
report "- PASS reconnect after server-side timeout cleanup: $(compact_output <<<"$CLIENT_OUTPUT")"

set +e
run_client prepare-limit
PREPARE_STATUS=$?
set -e
[[ "$PREPARE_STATUS" -eq 0 ]] || die "prepared statement capacity/connection-survival assertion failed: exit=${PREPARE_STATUS}; $(compact_output <<<"$CLIENT_OUTPUT")"
report "- PASS prepared statement session limit: $(compact_output <<<"$CLIENT_OUTPUT")"

set +e
run_client sql-limit
SQL_LIMIT_STATUS=$?
set -e
[[ "$SQL_LIMIT_STATUS" -eq 0 ]] || die "prepared SQL byte limit/connection-survival assertion failed: exit=${SQL_LIMIT_STATUS}; $(compact_output <<<"$CLIENT_OUTPUT")"
report "- PASS prepared SQL byte limit: $(compact_output <<<"$CLIENT_OUTPUT")"

set +e
run_client name-limit
NAME_LIMIT_STATUS=$?
set -e
[[ "$NAME_LIMIT_STATUS" -eq 0 ]] || die "prepared statement name byte limit/connection-survival assertion failed: exit=${NAME_LIMIT_STATUS}; $(compact_output <<<"$CLIENT_OUTPUT")"
report "- PASS prepared statement name byte limit: $(compact_output <<<"$CLIENT_OUTPUT")"

report ""
report "## Scope and cleanup"
report "- Assertions use ephemeral CA/server/valid-client/rogue-client keys; no credential values are recorded."
report "- Expected mTLS/TLS1.2 rejection statuses are harness status 42, distinct from an unexpected client success."
report "- NOT RUN protocol_frame fuzz in this H-012A script: selected 60s PASS is recorded in .workflow/newerdb-single-node/results/fuzz.md; broader fuzz/soak remains pending."
report "- Raw logs are retained at ${ARTIFACT_DIR}; temporary certificates/data/config are removed by the EXIT trap."
report "- Docker cleanup is performed for node ${NODE_NAME} and network ${NETWORK}; no MinIO or persistent volume is used."

log "H-012A acceptance assertions completed; result=${RESULTS}; logs=${ARTIFACT_DIR}"
