#!/usr/bin/env bash

set -Eeuo pipefail

MC_IMAGE="${NEWERDB_ACCEPTANCE_MC_IMAGE:-minio/mc:RELEASE.2025-08-13T08-35-41Z}"
MINIO_IMAGE="${NEWERDB_ACCEPTANCE_MINIO_IMAGE:-minio/minio:RELEASE.2025-07-23T15-54-02Z}"
IMAGE="${NEWERDB_FUNCTIONAL_IMAGE:-}"
PLATFORM="${NEWERDB_FUNCTIONAL_PLATFORM:-linux/arm64}"
RUN_ID="${NEWERDB_FUNCTIONAL_RUN_ID:-$(date +%s)-$$}"
ARTIFACT_DIR="${NEWERDB_FUNCTIONAL_ARTIFACT_DIR:-target/container-functional-$RUN_ID}"
SYNTAX_ONLY=0

usage() {
    cat <<'EOF'
Usage: scripts/acceptance/container-functional-smoke.sh [options]

Runs a MinIO-backed point read/write smoke against one release image.

Options:
  --image IMAGE       Release image to test (required).
  --platform PLATFORM Docker platform, linux/arm64 or linux/amd64.
  --run-id ID         Unique disposable resource suffix.
  --artifact-dir PATH Raw evidence directory.
  --syntax-only       Validate shell syntax without starting resources.
EOF
}

while (($# > 0)); do
    case "$1" in
        --image)
            [[ $# -ge 2 ]] || { printf '%s\n' '--image requires a value' >&2; exit 1; }
            IMAGE="$2"
            shift 2
            ;;
        --platform)
            [[ $# -ge 2 ]] || { printf '%s\n' '--platform requires a value' >&2; exit 1; }
            PLATFORM="$2"
            shift 2
            ;;
        --run-id)
            [[ $# -ge 2 ]] || { printf '%s\n' '--run-id requires a value' >&2; exit 1; }
            RUN_ID="$2"
            shift 2
            ;;
        --artifact-dir)
            [[ $# -ge 2 ]] || { printf '%s\n' '--artifact-dir requires a value' >&2; exit 1; }
            ARTIFACT_DIR="$2"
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
            exit 1
            ;;
    esac
done

if ((SYNTAX_ONLY)); then
    bash -n "${BASH_SOURCE[0]}"
    printf '[container-functional] shell syntax is valid\n'
    exit 0
fi

[[ -n "$IMAGE" ]] || { usage >&2; exit 1; }
[[ "$PLATFORM" == "linux/arm64" || "$PLATFORM" == "linux/amd64" ]] \
    || { printf 'unsupported platform: %s\n' "$PLATFORM" >&2; exit 1; }
for command in docker openssl jq rg; do
    command -v "$command" >/dev/null 2>&1 || { printf '%s is required\n' "$command" >&2; exit 1; }
done
docker image inspect "$IMAGE" >/dev/null 2>&1 \
    || { printf 'image is not available locally: %s\n' "$IMAGE" >&2; exit 1; }

NETWORK="newerdb-functional-${RUN_ID}"
MINIO_NAME="newerdb-functional-minio-${RUN_ID}"
MINIO_VOLUME="newerdb-functional-minio-data-${RUN_ID}"
NODE_NAME="newerdb-functional-node-${RUN_ID}"
MC_NAME="newerdb-functional-mc-${RUN_ID}"
ADMIN_NAME="newerdb-functional-admin-${RUN_ID}"
CLIENT_NAME="newerdb-functional-client-${RUN_ID}"
MINIO_USER="n$(openssl rand -hex 8)"
MINIO_PASSWORD="p$(openssl rand -hex 24)"
BOOTSTRAP_PASSWORD="p$(openssl rand -hex 24)"
ROOT_PREFIX="acceptance/container-functional-${RUN_ID}"
TABLE_SUFFIX="${RUN_ID//[^a-zA-Z0-9_]/_}"
TABLE="__NEWERDB_FUNCTIONAL_${TABLE_SUFFIX}"
TMP_ROOT="$(mktemp -d "${TMPDIR:-/tmp}/newerdb-functional.XXXXXX")"
CONFIG="$TMP_ROOT/server.toml"

if [[ "$ARTIFACT_DIR" != /* ]]; then
    ARTIFACT_DIR="$PWD/$ARTIFACT_DIR"
fi
mkdir -p "$ARTIFACT_DIR"

cleanup() {
    local status=$?
    set +e
    docker logs "$NODE_NAME" >"$ARTIFACT_DIR/daemon.log" 2>&1 || true
    docker rm -f "$CLIENT_NAME" "$ADMIN_NAME" "$MC_NAME" "$NODE_NAME" "$MINIO_NAME" \
        >/dev/null 2>&1 || true
    docker network rm "$NETWORK" >/dev/null 2>&1 || true
    docker volume rm "$MINIO_VOLUME" >/dev/null 2>&1 || true
    {
        printf 'containers-after-cleanup\n'
        docker ps -a --format '{{.Names}}' | rg "^newerdb-functional-.*-${RUN_ID}$" || true
        printf 'networks-after-cleanup\n'
        docker network ls --format '{{.Name}}' | rg "^${NETWORK}$" || true
        printf 'volumes-after-cleanup\n'
        docker volume ls --format '{{.Name}}' | rg "^${MINIO_VOLUME}$" || true
    } >"$ARTIFACT_DIR/cleanup-check.txt" 2>&1
    rm -rf -- "$TMP_ROOT"
    exit "$status"
}
trap cleanup EXIT
trap 'exit 130' INT TERM

cat >"$CONFIG" <<EOF
[server]
listen = "0.0.0.0:7432"
metrics_listen = "0.0.0.0:7433"
max_connections = 256
client_read_timeout_seconds = 60
allow_insecure_remote = true

[storage]
backend = "s3"
bucket = "newerdb"
root = "$ROOT_PREFIX"
region = "us-east-1"
endpoint = "http://minio:9000"
EOF

docker network create "$NETWORK" >/dev/null
docker volume create "$MINIO_VOLUME" >/dev/null
docker run -d --name "$MINIO_NAME" --network "$NETWORK" --network-alias minio \
    -e "MINIO_ROOT_USER=$MINIO_USER" \
    -e "MINIO_ROOT_PASSWORD=$MINIO_PASSWORD" \
    -v "$MINIO_VOLUME:/data" \
    "$MINIO_IMAGE" server /data >/dev/null

run_mc() {
    docker run --rm --name "$MC_NAME" --network "$NETWORK" --read-only \
        --tmpfs /tmp:rw,nosuid,nodev,size=16m \
        --tmpfs /root/.mc:rw,nosuid,nodev,size=4m \
        -e "MC_HOST_local=http://${MINIO_USER}:${MINIO_PASSWORD}@minio:9000" \
        "$MC_IMAGE" "$@"
}

for _ in $(seq 1 60); do
    if run_mc ready local >/dev/null 2>&1; then
        break
    fi
    sleep 1
done
run_mc ready local >/dev/null
run_mc mb --ignore-existing local/newerdb >/dev/null

docker run --rm --name "$ADMIN_NAME" --platform "$PLATFORM" --network "$NETWORK" \
    --read-only --tmpfs /tmp:rw,nosuid,nodev,size=32m \
    --entrypoint /usr/local/bin/newerdb \
    -e "AWS_ACCESS_KEY_ID=$MINIO_USER" \
    -e "AWS_SECRET_ACCESS_KEY=$MINIO_PASSWORD" \
    "$IMAGE" admin init --backend s3 --root "$ROOT_PREFIX" --bucket newerdb \
    --endpoint http://minio:9000 --instance-id "functional-${RUN_ID}" \
    >"$ARTIFACT_DIR/admin-init.log"

docker run -d --name "$NODE_NAME" --platform "$PLATFORM" --network "$NETWORK" \
    --network-alias newerdb --read-only \
    --tmpfs /tmp:rw,nosuid,nodev,size=64m \
    -v "$CONFIG:/etc/newerdb/server.toml:ro" \
    -e "AWS_ACCESS_KEY_ID=$MINIO_USER" \
    -e "AWS_SECRET_ACCESS_KEY=$MINIO_PASSWORD" \
    -e "NEWERDB_NODE_ID=functional-${RUN_ID}" \
    -e NEWERDB_BOOTSTRAP_USER=ADMIN \
    -e "NEWERDB_BOOTSTRAP_PASSWORD=$BOOTSTRAP_PASSWORD" \
    "$IMAGE" --config /etc/newerdb/server.toml >/dev/null

run_sql() {
    docker run --rm --name "$CLIENT_NAME" --platform "$PLATFORM" --network "$NETWORK" \
        --read-only --tmpfs /tmp:rw,nosuid,nodev,size=32m \
        --entrypoint /usr/local/bin/newerdb \
        -e NEWERDB_USER=ADMIN -e "NEWERDB_PASSWORD=$BOOTSTRAP_PASSWORD" \
        "$IMAGE" sql --host newerdb --port 7432 --database NEWERDB -c "$1"
}

READY=0
for _ in $(seq 1 60); do
    if run_sql 'SELECT 1;' >"$ARTIFACT_DIR/readiness.log" 2>&1; then
        READY=1
        break
    fi
    sleep 1
done
(( READY == 1 )) || { tail -n 80 "$ARTIFACT_DIR/readiness.log" >&2; exit 1; }

run_sql "CREATE TABLE $TABLE (id BIGINT PRIMARY KEY, balance BIGINT NOT NULL); INSERT INTO $TABLE VALUES (1, 41); SELECT balance FROM $TABLE WHERE id = 1; UPDATE $TABLE SET balance = balance + 1 WHERE id = 1; SELECT balance FROM $TABLE WHERE id = 1;" \
    >"$ARTIFACT_DIR/sql.log" 2>"$ARTIFACT_DIR/sql.err"
rg -x '41' "$ARTIFACT_DIR/sql.log" >/dev/null
rg -x '42' "$ARTIFACT_DIR/sql.log" >/dev/null

docker run --rm --name "$ADMIN_NAME" --platform "$PLATFORM" --network "$NETWORK" \
    --read-only --tmpfs /tmp:rw,nosuid,nodev,size=32m \
    --entrypoint /usr/local/bin/newerdb \
    -e "AWS_ACCESS_KEY_ID=$MINIO_USER" \
    -e "AWS_SECRET_ACCESS_KEY=$MINIO_PASSWORD" \
    "$IMAGE" admin check --backend s3 --root "$ROOT_PREFIX" --bucket newerdb \
    --endpoint http://minio:9000 >"$ARTIFACT_DIR/admin-check.log"

IMAGE_ARCH="$(docker image inspect --format '{{.Architecture}}' "$IMAGE")"
EXPECTED_ARCH="${PLATFORM#linux/}"
[[ "$IMAGE_ARCH" == "$EXPECTED_ARCH" ]] \
    || { printf 'image architecture %s does not match %s\n' "$IMAGE_ARCH" "$PLATFORM" >&2; exit 1; }
[[ "$(docker inspect --format '{{.Config.User}}' "$NODE_NAME")" == "10001:10001" ]]
[[ "$(docker inspect --format '{{.HostConfig.ReadonlyRootfs}}' "$NODE_NAME")" == "true" ]]

jq -n \
    --arg status PASS \
    --arg image "$IMAGE" \
    --arg platform "$PLATFORM" \
    --arg architecture "$IMAGE_ARCH" \
    '{status:$status,image:$image,platform:$platform,architecture:$architecture,
      minio:true,sql_point_read_write:true,admin_check:true,
      container_user:"10001:10001",read_only_root:true}' \
    >"$ARTIFACT_DIR/result.json"

printf '[container-functional] PASS platform=%s image=%s result=%s\n' \
    "$PLATFORM" "$IMAGE" "$ARTIFACT_DIR/result.json"
