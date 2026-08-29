# NewerDB v0.3.0 prerelease operations guide

This guide describes the release-gated prerelease shape: one active NewerDB
instance with MinIO as the durable authority. It is an operational runbook,
not a high-availability, production-readiness, or service-level guarantee.
The local container filesystem is disposable. The Kubernetes example uses one
replica and does not claim multi-active operation, replication, or
zero-downtime failover. The v0.3.0 release target is an engineering
prerelease: arm64/amd64 functional evidence is retained, r39 supplies a
single-round arm64 comparison pass, and the exact formal 4C8G performance gate
remains blocked. The published-image P0-B r4 recovery qualification is
documented separately below. Operators must not treat this build as production
ready.

## v0.3.0 evidence boundary

The v0.3.0 candidate is based on r39, not on a completed formal release gate.
The one-round run used arm64/aarch64, exact NewerDB `4 CPU/8 GiB`, MinIO,
10M rows, 256 connections, 64 active workers, and 120 seconds. It recorded
`438.663208` TPS, `205232us` p95, 52,679 operations, and zero workload errors,
unrecovered errors, and protocol errors. Connection 257 was rejected, reconnect
succeeded, and cleanup was clear. Because r38/r39 are two non-formal runs with
variance, this is comparison evidence only.

The formal gate still requires three 600-second rounds, median p95
`<=205.44 ms`, median TPS `>=380.483`, round variation `<=15%`, zero
unrecovered/protocol errors, connection 257 rejection, reconnect, and cleanup.
P0-A formal requalification remains blocked. P0-B r4 separately passed the
published-image same-Pod PID 1 `SIGKILL` qualification in 36 seconds with a
`Guaranteed` 4C8G Pod, unchanged Pod identity, changed container identity,
SQL read/write, durable-marker validation, and exact namespace/TLS cleanup.
That recovery result does not authorize P0-A or stable-release admission.

## Deployment prerequisites

Provide the following before starting a node:

- a MinIO bucket with the required conditional-write, range-read, list,
  delete, and strong read-after-write semantics;
- a unique root prefix reserved for this instance;
- an object-store identity with only the bucket/prefix permissions needed by
  the deployment;
- a server certificate/key and, for mTLS, a client CA certificate; and
- a bootstrap password delivered through an environment variable or secret
  manager.

Do not put access keys, passwords, private keys, or client certificates in
`server.toml`, Git, command arguments, or acceptance reports.

The candidate's MinIO configuration shape is:

```toml
[server]
listen = "0.0.0.0:7432"
metrics_listen = "0.0.0.0:7433"
max_connections = 256
client_read_timeout_seconds = 300
allow_insecure_remote = false

[storage]
backend = "s3"
bucket = "newerdb"
root = "newerdb/v0.3-candidate"
region = "us-east-1"
endpoint = "https://minio.example.invalid"

[security]
tls_cert = "/etc/newerdb/tls/tls.crt"
tls_key = "/etc/newerdb/tls/tls.key"
tls_client_ca = "/etc/newerdb/tls/ca.crt"
tls_min_version = "1.3"
```

`security.tls_client_ca` enables mandatory client-certificate authentication.
Remove that field only when the deployment intentionally uses server-only
TLS. `security.tls_min_version` accepts `1.2` or `1.3`; use `1.3` unless a
documented client compatibility requirement requires otherwise.

`server.client_read_timeout_seconds` bounds an idle protocol read and must be
between 1 and 86,400. A non-loopback listener without a certificate/key pair
is rejected unless `allow_insecure_remote = true` is explicitly enabled.

For v0.3.0, formal storage evidence is MinIO-only. The `s3` backend name is
the protocol adapter used to reach MinIO; it is not a certification of AWS S3
or of arbitrary S3-compatible providers.

## Container deployment

The multi-stage [`Dockerfile`](../Dockerfile) uses `debian:bookworm-slim` as
its runtime base and adds `newerdbd`, the `newerdb` administration/SQL client,
and CA certificates. It runs as UID/GID `10001`, exposes ports 7432 and 7433,
and uses `/tmp` for query spill and snapshot scratch. Run it with a writable
temporary mount when the root filesystem is read-only:

```sh
docker build --tag newerdb:local .
docker run --rm --read-only --tmpfs /tmp:rw,nosuid,nodev,size=4g \
  --env NEWERDB_BOOTSTRAP_PASSWORD \
  --env AWS_ACCESS_KEY_ID \
  --env AWS_SECRET_ACCESS_KEY \
  --mount type=bind,src="$PWD/server.toml",dst=/etc/newerdb/server.toml,readonly \
  --mount type=bind,src="$PWD/tls",dst=/etc/newerdb/tls,readonly \
  newerdb:local --config /etc/newerdb/server.toml
```

The image does not configure storage credentials or TLS material. The daemon
entrypoint is direct and does not require a shell; the `newerdb` client is
available for one-shot admin commands:

```sh
docker run --rm --env-file newerdb.env \
  --entrypoint /usr/local/bin/newerdb newerdb:local \
  admin check --backend s3 --root "$NEWERDB_STORAGE_ROOT" \
  --bucket "$NEWERDB_S3_BUCKET" --endpoint "$NEWERDB_S3_ENDPOINT"
```

## Kubernetes candidate shape

The manifests in [`deploy/`](../deploy/) describe the candidate image
`ghcr.io/samuelsupe/newerdb:0.3.0`, a single-replica `Deployment`, a
`ClusterIP` Service, a ConfigMap, TLS/mTLS mounts, an `emptyDir` scratch
volume, health probes, resource limits, and a read-only root filesystem. The
image reference is a deployment configuration; the v0.3.0 tag workflow must
publish the image before a pull can succeed.

The candidate requires `strategy: Recreate` and `replicas: 1`; do not scale
this Deployment horizontally. Its NewerDB container requests and limits
exactly `4` CPU and `8Gi` memory. Equal requests and limits for both
resources give the Pod Kubernetes `Guaranteed` QoS. `/tmp` is scratch only;
durable state remains in MinIO. The resource shape is a hard acceptance
condition, not a measured capacity result.

The formal arm64 performance run is a separate gate. It may execute in Docker
or an equivalent cgroup, provided the single active NewerDB process is
constrained to exactly `4 CPU` and `8 GiB` with MinIO as its durable backend.
The Kubernetes `Guaranteed` Pod applies to deployment shape and the same-Pod
PID 1 recovery gate; the formal run is not required to execute inside that
Pod.

Create credentials out of band. The committed
[`deploy/secret.example.yaml`](../deploy/secret.example.yaml) is a placeholder
template and must not be applied as-is:

```sh
kubectl -n newerdb create secret generic newerdb-credentials \
  --from-literal=bootstrap-password="$NEWERDB_BOOTSTRAP_PASSWORD" \
  --from-literal=access-key-id="$AWS_ACCESS_KEY_ID" \
  --from-literal=secret-access-key="$AWS_SECRET_ACCESS_KEY"

kubectl -n newerdb create secret generic newerdb-tls \
  --from-file=tls.crt=server.crt \
  --from-file=tls.key=server.key \
  --from-file=ca.crt=client-ca.crt

kubectl apply -f deploy/namespace.yaml
kubectl apply -k deploy/
kubectl -n newerdb rollout status deployment/newerdb
```

The example uses `NEWERDB_NODE_ID` from the Pod name, mounts credentials only
as environment variables, mounts certificates read-only, drops Linux
capabilities, disables service-account token automount, and provides `/tmp`
as the only writable filesystem path. The 45-second termination grace period
is a scheduling aid; it is not a measured recovery-time guarantee. The
readiness and liveness probes do not by themselves prove the v0.3 recovery
gate.

## First initialization and health checks

Initialize an empty deployment prefix once, before starting the daemon:

```sh
newerdb admin init --backend s3 --root "$NEWERDB_STORAGE_ROOT" \
  --bucket "$NEWERDB_S3_BUCKET" --endpoint "$NEWERDB_S3_ENDPOINT"
newerdb admin check --backend s3 --root "$NEWERDB_STORAGE_ROOT" \
  --bucket "$NEWERDB_S3_BUCKET" --endpoint "$NEWERDB_S3_ENDPOINT"
```

The daemon starts in `Recovering`, obtains a lease, fences the current heads,
replays the object-store state, and reports `Ready` only after recovery. Use:

```sh
curl --fail http://127.0.0.1:7433/livez
curl --fail http://127.0.0.1:7433/readyz
curl --fail http://127.0.0.1:7433/metrics
```

`/livez` means the process can answer. `/readyz` is 200 only for the current
lease holder and becomes 503 while recovering or fenced. The Prometheus
endpoint includes connection, query/error, commit, fencing, duration,
object-store, block-cache, and group-commit counters. Metrics are in-memory
observability and are not recovery state.

## Same-Pod PID 1 SIGKILL recovery qualification

This is the only Kubernetes fault covered by the v0.3.0 candidate. It sends
`SIGKILL` to PID 1 in the NewerDB container and requires the kubelet to restart
that container in the **same Pod**. It does not delete the Pod, test node
failure, or establish multi-node high availability. The published-image r4
qualification is `PASS`. The evidence is scoped to one
Pod and one container restart; the steps below remain the reproducible operator
procedure and do not expand the guarantee.

Before the fault, use a pre-created test table and record its row count, a
known point-read result, and a durable marker value. Record the Pod UID,
NewerDB container ID, container restart count, `/readyz` result, and the
MinIO root identifier. Keep credentials out of commands and evidence.

1. Identify the current Pod and capture its identity and restart count:

   ```sh
   pod=$(kubectl -n newerdb get pods -l app.kubernetes.io/name=newerdb \
     -o jsonpath='{.items[0].metadata.name}')
   kubectl -n newerdb get pod "$pod" -o wide
   kubectl -n newerdb get pod "$pod" -o jsonpath='{.metadata.uid}{"\n"}'
   kubectl -n newerdb get pod "$pod" -o jsonpath='{.status.containerStatuses[?(@.name=="newerdbd")].containerID}{"\n"}'
   kubectl -n newerdb get pod "$pod" -o jsonpath='{.status.containerStatuses[?(@.name=="newerdbd")].restartCount}{"\n"}'
   ```

2. Run the point read and write-marker check with the preconfigured SQL client,
   and save the successful result. The marker must be in the MinIO-backed
   table, not in `/tmp` or another local scratch file.

3. Start the recovery timer and kill only PID 1 in the current container:

   ```sh
   recovery_start=$(date +%s)
   kubectl -n newerdb exec "$pod" -c newerdbd -- \
     /bin/sh -c 'kill -KILL 1'
   ```

4. Observe the same Pod until the `newerdbd` container is running and ready.
   A readiness transition is useful evidence, but it is not by itself the
   acceptance condition:

   ```sh
   kubectl -n newerdb wait --for=condition=ready "pod/$pod" --timeout=60s
   kubectl -n newerdb get pod "$pod" -o wide
   ```

5. Within 60 seconds of the `SIGKILL`, confirm all of the following and record
   timestamps: the Pod UID is unchanged, the container ID changed, the
   restart count increased, a point read succeeds, a write of a new durable
   marker succeeds, and a subsequent read returns that marker. Validate the
   row count and marker from MinIO-backed state after the write. A failed SQL
   operation, protocol error, recreated Pod, or marker found only in local
   scratch makes the gate incomplete.

The result packet must include the before/after identities, restart count,
SQL timings, row and marker validation, Pod events, cleanup status, and the
exact image/artifact digest. Do not turn this scoped same-Pod check into an
RTO, RPO, fresh-server takeover, Pod-deletion, or node-failure promise.

## Snapshots, compaction, and restore

Snapshots pin the instance-level head graph and the referenced WAL, Manifest,
and SST objects. They are the supported operator recovery boundary:

```sh
newerdb admin snapshot create --backend s3 --root "$NEWERDB_STORAGE_ROOT" \
  --bucket "$NEWERDB_S3_BUCKET" --endpoint "$NEWERDB_S3_ENDPOINT"
newerdb admin snapshot list --backend s3 --root "$NEWERDB_STORAGE_ROOT" \
  --bucket "$NEWERDB_S3_BUCKET" --endpoint "$NEWERDB_S3_ENDPOINT"
newerdb admin snapshot prune --backend s3 --root "$NEWERDB_STORAGE_ROOT" \
  --bucket "$NEWERDB_S3_BUCKET" --endpoint "$NEWERDB_S3_ENDPOINT" \
  --keep-last 7 --max-age-seconds 2592000
```

Before a planned maintenance window, run `admin check` and create a snapshot.
Prune is deterministic by count and age; a deleted marker stops pinning its
graph for the subsequent two-mark grace-period GC.

Restore must target an empty, separate prefix. It verifies copied object
checksums and does not copy an active lease:

```sh
newerdb admin restore --backend s3 --root "$NEWERDB_STORAGE_ROOT" \
  --bucket "$NEWERDB_S3_BUCKET" --endpoint "$NEWERDB_S3_ENDPOINT" \
  --snapshot "$SNAPSHOT_ID" --target-prefix "newerdb/restore-$SNAPSHOT_ID"
```

After restore, point a disposable node at the target prefix, run `admin check`,
then perform a read-only verification before allowing writes. Do not restore
over the source prefix.

Automatic checkpoints retain stable L1+ files and append changed-row/index L0
files. Eight L0 files trigger incremental L0 compaction; `admin compact` is a
forced stable promotion followed by GC. This policy is deterministic and is
not evidence of a production 1 TiB compaction guarantee.

## Upgrade and rollback

1. Run `admin check`, record the current image digest, and create a snapshot.
2. Validate the new image with the local release gate and a disposable
   read-only-rootfs deployment against a copied/restore prefix.
3. Update the image by digest, not a mutable tag, and wait for
   `rollout status`. The example's `Recreate` strategy ensures only one Pod
   attempts to own the lease.
4. Confirm `/readyz`, `admin check`, a representative read, and the metrics
   endpoint before reopening client traffic.
5. If startup or verification fails, scale traffic to zero, stop the new Pod,
   restore the prior image digest, and start it against the same prefix only
   after the old holder is fenced or its lease has expired. Never run two
   writers against one prefix intentionally.

Rollback changes the compute binary; it does not roll the object store back.
For a data rollback, restore the selected snapshot to a new empty prefix and
cut over only after verification. Compatibility of future durable format
changes must be checked against the release notes before rollback.

## Fencing and incident handling

The lease has a 30-second TTL, renews every 10 seconds, and uses a 5-second
safety margin plus a 5-second clock-skew allowance. A node that cannot renew
or loses a fencing check self-fences, reports `/readyz` 503, and rejects writes
with retryable SQLSTATE `57P03`. The replacement must recover from the same
object prefix, acquire a newer fencing epoch, and pass `admin check`.

During an incident:

1. Preserve the object prefix and lease/head objects.
2. Capture `/metrics`, daemon logs, Pod events, and the observed fencing epoch
   without recording credentials.
3. Confirm that at most one Pod is attempting recovery.
4. Do not delete WAL, Manifest, SST, head, lease, or snapshot objects manually.
5. Use a snapshot restore to a separate prefix when data integrity is in doubt.

## Recovery objectives and known limits

The v0.3.0 prerelease carries a scoped published-image recovery qualification:
after a PID 1 `SIGKILL`, kubelet restarted the NewerDB container in the same
Pod and SQL read/write plus a MinIO-backed durable marker succeeded within
`36s`. This is a release gate result, not a committed RPO/RTO or customer
promise. The earlier v0.2.0 r1 attempt did not restart the container and is
retained as historical incomplete evidence.

The condition does not cover a fresh-server takeover, Pod deletion, node
failure, network partitions, multi-node HA, or automatic leader election. The
deployment also does not provide replication, hot standby, multiple active
writers, distributed execution, PostgreSQL/MySQL wire compatibility,
zero-data-loss failover, local persistence, or amd64 performance evidence.
AWS S3 and arbitrary S3-compatible providers are outside the formal v0.3
boundary; use MinIO for candidate acceptance. See the [acceptance
packet](../.workflow/newerdb-v0-2/) for the current gate state.
