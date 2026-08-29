#!/usr/bin/env bash

set -Eeuo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
NAMESPACE="${NEWERDB_K8S_NAMESPACE:-newerdb}"
DEPLOYMENT="${NEWERDB_K8S_DEPLOYMENT:-newerdb}"
CONTAINER="${NEWERDB_K8S_CONTAINER:-newerdbd}"
SERVICE="${NEWERDB_K8S_SERVICE:-newerdb}"
LOCAL_SQL_PORT="${NEWERDB_K8S_LOCAL_SQL_PORT:-17482}"
CLI="${NEWERDB_K8S_CLI:-$REPO_ROOT/target/release/newerdb}"
TLS_CA="${NEWERDB_K8S_TLS_CA:-}"
TLS_CERT="${NEWERDB_K8S_TLS_CERT:-}"
TLS_KEY="${NEWERDB_K8S_TLS_KEY:-}"
TLS_SERVER_NAME="${NEWERDB_K8S_TLS_SERVER_NAME:-newerdb.${NAMESPACE}.svc}"
PASSWORD="${NEWERDB_K8S_PASSWORD:-}"
RUN_ID="${NEWERDB_K8S_RUN_ID:-$(date +%s)-$$}"
ARTIFACT_DIR="${NEWERDB_K8S_ARTIFACT_DIR:-$REPO_ROOT/target/kubernetes-restart-$RUN_ID}"
SYNTAX_ONLY=0

usage() {
    cat <<'EOF'
Usage: scripts/acceptance/kubernetes-restart.sh [--syntax-only]

Validates the v0.2 same-Pod Kubernetes recovery contract. The target must be
a dedicated arm64 acceptance deployment using the committed 4 CPU/8 GiB
Guaranteed resource shape and MinIO-backed durable storage.

Required environment:
  NEWERDB_K8S_PASSWORD         Bootstrap SQL password.
  NEWERDB_K8S_TLS_CA           Host path to the client trust CA.
  NEWERDB_K8S_TLS_CERT         Host path to the mTLS client certificate.
  NEWERDB_K8S_TLS_KEY          Host path to the mTLS client private key.

Optional environment selects namespace, deployment, container, service,
local port, CLI path, TLS server name, run id, and artifact directory.
EOF
}

while (($# > 0)); do
    case "$1" in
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
    printf '[kubernetes-restart] shell syntax is valid\n'
    exit 0
fi

PORT_FORWARD_PID=""
TABLE_SUFFIX="${RUN_ID//[^a-zA-Z0-9_]/_}"
TABLE="__NEWERDB_K8S_RESTART_${TABLE_SUFFIX}"
MARKER_BEFORE=982451653
MARKER_AFTER=982451654

log() {
    printf '[kubernetes-restart] %s\n' "$*"
}

die() {
    printf '[kubernetes-restart] ERROR: %s\n' "$*" >&2
    exit 1
}

cleanup() {
    local status=$?
    set +e
    if [[ -n "$PORT_FORWARD_PID" ]]; then
        kill "$PORT_FORWARD_PID" >/dev/null 2>&1 || true
        wait "$PORT_FORWARD_PID" >/dev/null 2>&1 || true
    fi
    kubectl -n "$NAMESPACE" get pod -l app.kubernetes.io/name=newerdb -o json \
        >"$ARTIFACT_DIR/pods-final.json" 2>"$ARTIFACT_DIR/pods-final.err" || true
    kubectl -n "$NAMESPACE" get events --sort-by=.lastTimestamp \
        >"$ARTIFACT_DIR/events.txt" 2>&1 || true
    exit "$status"
}
mkdir -p "$ARTIFACT_DIR"
trap cleanup EXIT
trap 'exit 130' INT TERM

for command in docker kubectl jq rg; do
    command -v "$command" >/dev/null 2>&1 || die "$command is required"
done
[[ -x "$CLI" ]] || die "release CLI is missing or not executable: $CLI"
[[ -n "$PASSWORD" ]] || die "NEWERDB_K8S_PASSWORD is required"
for path in "$TLS_CA" "$TLS_CERT" "$TLS_KEY"; do
    [[ -r "$path" ]] || die "TLS input is missing or unreadable: $path"
done
[[ "$(kubectl config current-context)" == "orbstack" ]] \
    || die "the acceptance target must use the dedicated OrbStack context"

kubectl -n "$NAMESPACE" get deployment "$DEPLOYMENT" -o json \
    >"$ARTIFACT_DIR/deployment-before.json"

PODS_JSON="$(kubectl -n "$NAMESPACE" get pod -l app.kubernetes.io/name=newerdb -o json)"
RUNNING_PODS="$(jq '[.items[] | select(.status.phase == "Running")] | length' <<<"$PODS_JSON")"
[[ "$RUNNING_PODS" == "1" ]] || die "expected exactly one running NewerDB Pod, found $RUNNING_PODS"
POD="$(jq -r '.items[] | select(.status.phase == "Running") | .metadata.name' <<<"$PODS_JSON")"
POD_UID_BEFORE="$(jq -r --arg pod "$POD" '.items[] | select(.metadata.name == $pod) | .metadata.uid' <<<"$PODS_JSON")"
NODE="$(jq -r --arg pod "$POD" '.items[] | select(.metadata.name == $pod) | .spec.nodeName' <<<"$PODS_JSON")"
NODE_ARCH="$(kubectl get node "$NODE" -o jsonpath='{.status.nodeInfo.architecture}')"
[[ "$NODE_ARCH" == "arm64" ]] || die "performance/recovery acceptance requires arm64, got $NODE_ARCH"

CONTAINER_SPEC="$(jq -c --arg name "$CONTAINER" '.spec.template.spec.containers[] | select(.name == $name)' \
    "$ARTIFACT_DIR/deployment-before.json")"
[[ -n "$CONTAINER_SPEC" ]] || die "container $CONTAINER is absent from deployment $DEPLOYMENT"
jq -e '
    .resources.requests.cpu == "4"
    and .resources.limits.cpu == "4"
    and .resources.requests.memory == "8Gi"
    and .resources.limits.memory == "8Gi"
' <<<"$CONTAINER_SPEC" >/dev/null \
    || die "deployment does not declare equal 4 CPU/8 GiB requests and limits"

QOS_CLASS="$(kubectl -n "$NAMESPACE" get pod "$POD" -o jsonpath='{.status.qosClass}')"
[[ "$QOS_CLASS" == "Guaranteed" ]] || die "Pod QoS must be Guaranteed, got $QOS_CLASS"
RESTARTS_BEFORE="$(kubectl -n "$NAMESPACE" get pod "$POD" \
    -o json | jq -r --arg name "$CONTAINER" '.status.containerStatuses[] | select(.name == $name) | .restartCount')"
CONTAINER_ID_BEFORE="$(kubectl -n "$NAMESPACE" get pod "$POD" \
    -o json | jq -r --arg name "$CONTAINER" '.status.containerStatuses[] | select(.name == $name) | .containerID')"
[[ "$CONTAINER_ID_BEFORE" == docker://* ]] \
    || die "OrbStack recovery injection requires a docker runtime container ID, got $CONTAINER_ID_BEFORE"
RUNTIME_CONTAINER_ID_BEFORE="${CONTAINER_ID_BEFORE#docker://}"
docker inspect "$RUNTIME_CONTAINER_ID_BEFORE" >"$ARTIFACT_DIR/runtime-container-before.json" \
    || die "could not inspect the OrbStack runtime container $RUNTIME_CONTAINER_ID_BEFORE"

PORT_FORWARD_LOG="$ARTIFACT_DIR/port-forward.log"
: >"$PORT_FORWARD_LOG"

start_port_forward() {
    local attempts="$1"
    local ready=0
    if [[ -n "$PORT_FORWARD_PID" ]]; then
        kill "$PORT_FORWARD_PID" >/dev/null 2>&1 || true
        wait "$PORT_FORWARD_PID" >/dev/null 2>&1 || true
    fi
    kubectl -n "$NAMESPACE" port-forward "service/$SERVICE" "${LOCAL_SQL_PORT}:7432" \
        >>"$PORT_FORWARD_LOG" 2>&1 &
    PORT_FORWARD_PID=$!
    for _ in $(seq 1 "$attempts"); do
        kill -0 "$PORT_FORWARD_PID" >/dev/null 2>&1 || return 1
        if (exec 3<>"/dev/tcp/127.0.0.1/${LOCAL_SQL_PORT}") >/dev/null 2>&1; then
            ready=1
            break
        fi
        sleep 1
    done
    (( ready == 1 ))
}

start_port_forward 30 || die "SQL port-forward was not ready within 30 seconds"

run_sql() {
    NEWERDB_PASSWORD="$PASSWORD" "$CLI" sql \
        --host 127.0.0.1 --port "$LOCAL_SQL_PORT" --database NEWERDB \
        --tls --tls-ca "$TLS_CA" --tls-cert "$TLS_CERT" --tls-key "$TLS_KEY" \
        --tls-server-name "$TLS_SERVER_NAME" -c "$1"
}

BEFORE_OUTPUT="$ARTIFACT_DIR/sql-before.txt"
run_sql "CREATE TABLE $TABLE (id BIGINT PRIMARY KEY, balance BIGINT NOT NULL); INSERT INTO $TABLE VALUES (1, $MARKER_BEFORE); SELECT balance FROM $TABLE WHERE id = 1;" \
    >"$BEFORE_OUTPUT" 2>"$ARTIFACT_DIR/sql-before.err"
rg -x "$MARKER_BEFORE" "$BEFORE_OUTPUT" >/dev/null \
    || die "pre-fault durable marker was not returned"

kubectl -n "$NAMESPACE" get pod "$POD" -o json >"$ARTIFACT_DIR/pod-before.json"
FAULT_EPOCH="$(date +%s)"
set +e
docker kill --signal KILL "$RUNTIME_CONTAINER_ID_BEFORE" \
    >"$ARTIFACT_DIR/sigkill.log" 2>&1
SIGKILL_STATUS=$?
set -e
printf '%s\n' "$SIGKILL_STATUS" >"$ARTIFACT_DIR/sigkill-runtime-status.txt"
(( SIGKILL_STATUS == 0 )) || die "OrbStack runtime failed to SIGKILL the NewerDB container"

RECOVERY_DEADLINE=$((FAULT_EPOCH + 60))
RECOVERY_ELAPSED=""
PORT_FORWARD_RECOVERED=0
while (( $(date +%s) <= RECOVERY_DEADLINE )); do
    CURRENT_JSON="$(kubectl -n "$NAMESPACE" get pod "$POD" -o json 2>/dev/null || true)"
    CURRENT_UID="$(jq -r '.metadata.uid // empty' <<<"$CURRENT_JSON")"
    [[ "$CURRENT_UID" == "$POD_UID_BEFORE" ]] || die "NewerDB Pod was replaced during the process-restart gate"
    CURRENT_RESTARTS="$(jq -r --arg name "$CONTAINER" '.status.containerStatuses[]? | select(.name == $name) | .restartCount' <<<"$CURRENT_JSON")"
    CURRENT_READY="$(jq -r --arg name "$CONTAINER" '.status.containerStatuses[]? | select(.name == $name) | .ready' <<<"$CURRENT_JSON")"
    if [[ "$CURRENT_RESTARTS" =~ ^[0-9]+$ ]] && (( CURRENT_RESTARTS > RESTARTS_BEFORE )) \
        && [[ "$CURRENT_READY" == "true" ]]; then
        if (( PORT_FORWARD_RECOVERED == 0 )) \
            || ! kill -0 "$PORT_FORWARD_PID" >/dev/null 2>&1; then
            start_port_forward 5 || {
                sleep 1
                continue
            }
            PORT_FORWARD_RECOVERED=1
        fi
        if run_sql "SELECT balance FROM $TABLE WHERE id = 1; UPDATE $TABLE SET balance = balance + 1 WHERE id = 1; SELECT balance FROM $TABLE WHERE id = 1;" \
            >"$ARTIFACT_DIR/sql-after.txt" 2>"$ARTIFACT_DIR/sql-after.err" \
            && rg -x "$MARKER_BEFORE" "$ARTIFACT_DIR/sql-after.txt" >/dev/null \
            && rg -x "$MARKER_AFTER" "$ARTIFACT_DIR/sql-after.txt" >/dev/null; then
            RECOVERY_ELAPSED=$(($(date +%s) - FAULT_EPOCH))
            break
        fi
        # A service port-forward can keep its process alive after the backend
        # container dies, while its stream remains unusable. Force a fresh
        # tunnel before the next retry so a stale connection cannot consume
        # the entire recovery budget.
        if [[ -n "$PORT_FORWARD_PID" ]]; then
            kill "$PORT_FORWARD_PID" >/dev/null 2>&1 || true
            wait "$PORT_FORWARD_PID" >/dev/null 2>&1 || true
            PORT_FORWARD_PID=""
        fi
        PORT_FORWARD_RECOVERED=0
    fi
    sleep 1
done
[[ "$RECOVERY_ELAPSED" =~ ^[0-9]+$ ]] || die "SQL read/write did not recover within 60 seconds"
(( RECOVERY_ELAPSED <= 60 )) || die "SQL recovery took ${RECOVERY_ELAPSED}s"

PODS_AFTER_JSON="$(kubectl -n "$NAMESPACE" get pod -l app.kubernetes.io/name=newerdb -o json)"
[[ "$(jq '[.items[] | select(.status.phase == "Running")] | length' <<<"$PODS_AFTER_JSON")" == "1" ]] \
    || die "expected exactly one running NewerDB Pod after recovery"
POD_UID_AFTER="$(kubectl -n "$NAMESPACE" get pod "$POD" -o jsonpath='{.metadata.uid}')"
[[ "$POD_UID_AFTER" == "$POD_UID_BEFORE" ]] || die "Pod UID changed during recovery"
RESTARTS_AFTER="$(kubectl -n "$NAMESPACE" get pod "$POD" \
    -o json | jq -r --arg name "$CONTAINER" '.status.containerStatuses[] | select(.name == $name) | .restartCount')"
CONTAINER_ID_AFTER="$(kubectl -n "$NAMESPACE" get pod "$POD" \
    -o json | jq -r --arg name "$CONTAINER" '.status.containerStatuses[] | select(.name == $name) | .containerID')"
(( RESTARTS_AFTER > RESTARTS_BEFORE )) || die "container restart count did not increase"
[[ "$CONTAINER_ID_AFTER" != "$CONTAINER_ID_BEFORE" ]] || die "container ID did not change after PID1 SIGKILL"

run_sql "DROP TABLE $TABLE;" >"$ARTIFACT_DIR/sql-cleanup.txt" 2>"$ARTIFACT_DIR/sql-cleanup.err"
kubectl -n "$NAMESPACE" get pod "$POD" -o json >"$ARTIFACT_DIR/pod-after.json"
jq -n \
    --arg status PASS \
    --arg namespace "$NAMESPACE" \
    --arg pod "$POD" \
    --arg pod_uid "$POD_UID_BEFORE" \
    --arg node "$NODE" \
    --arg architecture "$NODE_ARCH" \
    --arg qos "$QOS_CLASS" \
    --arg container_id_before "$CONTAINER_ID_BEFORE" \
    --arg container_id_after "$CONTAINER_ID_AFTER" \
    --argjson restart_count_before "$RESTARTS_BEFORE" \
    --argjson restart_count_after "$RESTARTS_AFTER" \
    --argjson recovery_seconds "$RECOVERY_ELAPSED" \
    '{status:$status, namespace:$namespace, pod:$pod, pod_uid:$pod_uid, node:$node,
      architecture:$architecture, qos_class:$qos, resources:{cpu:"4",memory:"8Gi"},
      fault:"PID1_SIGKILL_VIA_ORBSTACK_RUNTIME", container_id_before:$container_id_before,
      container_id_after:$container_id_after, restart_count_before:$restart_count_before,
      restart_count_after:$restart_count_after, recovery_seconds:$recovery_seconds,
      same_pod:true, sql_read_write:true, data_marker_validated:true, cleanup:true}' \
    >"$ARTIFACT_DIR/result.json"

log "PASS; same Pod recovered SQL read/write in ${RECOVERY_ELAPSED}s; result=$ARTIFACT_DIR/result.json"
