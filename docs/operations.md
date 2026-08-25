# NewerDB operations guide

This guide describes the supported single-active deployment shape. It is an
operational runbook, not a high-availability or service-level guarantee.
NewerDB has one active writer and stores its durable authority in an
S3-compatible bucket/prefix. The local container filesystem is disposable.
The Kubernetes example deliberately uses one replica and does not claim
multi-active operation, replication, or zero-downtime failover.

## Deployment prerequisites

Provide the following before starting a node:

- an S3-compatible bucket with the required conditional-write, range-read,
  list, delete, and strong read-after-write semantics;
- a unique root prefix reserved for this instance;
- an object-store identity with only the bucket/prefix permissions needed by
  the deployment;
- a server certificate/key and, for mTLS, a client CA certificate; and
- a bootstrap password delivered through an environment variable or secret
  manager.

Do not put access keys, passwords, private keys, or client certificates in
`server.toml`, Git, command arguments, or acceptance reports.

The server's current production-facing configuration includes:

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
root = "newerdb/production"
region = "us-east-1"
endpoint = "https://s3.example.invalid"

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

## Kubernetes example

The manifests in [`deploy/`](../deploy/) provide a single-replica
`Deployment`, a `ClusterIP` Service, a ConfigMap, TLS/mTLS mounts, an
`emptyDir` scratch volume, health probes, resource limits, and a read-only
root filesystem. They intentionally use `strategy: Recreate` and
`replicas: 1`; do not scale this Deployment horizontally.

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
is a scheduling aid; it is not a measured recovery-time guarantee.

## First initialization and health checks

Initialize an empty production prefix once, before starting the daemon:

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

RPO and RTO are **not committed** by this repository. The recorded 10M-row
same-dataset takeover was 38 seconds in one OrbStack MinIO run, but the 1 TiB
and 60-second takeover gate remains pending. It must not be turned into a
customer promise. Provider latency, object-store behavior, dataset size,
compaction state, query load, network partition duration, and Kubernetes
scheduling can all change recovery time.

The deployment also does not provide replication, hot standby, multiple active
writers, distributed execution, PostgreSQL/MySQL wire compatibility, or
zero-data-loss failover. Use the release gate and the evidence links in
[`final-report.md`](../.workflow/newerdb-single-node/final-report.md) to
separate measured behavior from unverified production claims.
