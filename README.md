# NewerDB

[![Release](https://img.shields.io/github/v/release/SamuelSupe/newerdb?display_name=tag&include_prereleases)](https://github.com/SamuelSupe/newerdb/releases)
[![CI](https://github.com/SamuelSupe/newerdb/actions/workflows/ci.yml/badge.svg?branch=main)](https://github.com/SamuelSupe/newerdb/actions/workflows/ci.yml)
[![License](https://img.shields.io/github/license/SamuelSupe/newerdb)](LICENSE)
[![Rust](https://img.shields.io/badge/rust-1.91%2B-orange?logo=rust)](Cargo.toml)

NewerDB is a Rust OLTP database for a deliberately small, inspectable
deployment shape: one active writer, disposable compute, and an
S3-compatible object store as the durable authority. It combines a bounded
SQL engine, immutable WAL/Manifest/SST storage, lease fencing, snapshots, and
a custom TCP protocol in one workspace.

> **v0.1.0 is a preview release.** It is runnable and evidence-backed, but it
> is not a production-readiness or customer-SLO claim. Read the [known
> limits](#production-boundary) before using it for real data.

## What it is

NewerDB targets teams that want a small single-active SQL service whose local
node can be replaced from object storage. The compute node keeps caches,
decoded blocks, spill files, and temporary state locally; the configured
S3-compatible bucket and prefix hold the committed state. A filesystem backend
exists for development and focused tests only.

```mermaid
flowchart LR
    C[CLI or application] -->|custom TCP v1| D[newerdbd]
    D --> E[SQL parser / binder / executor]
    E --> T[MVCC transactions<br/>Serializable OCC or Read Committed]
    T --> S[WAL / Manifest / SST / LSM]
    S --> O[(S3-compatible object store<br/>source of truth)]
    D --> H[/livez /readyz /metrics/]
    D -. disposable .-> L[(cache / spill / scratch)]
    T -. lease + fencing + CAS .-> O
```

## v0.1.0 highlights

- Durable WAL, Manifest, row/index SSTs, zstd payloads, CRC32C envelopes,
  SHA-256 object pointers, immutable object publication, ETag head CAS, and
  lease/fencing epochs.
- SQL CRUD, `RETURNING`, `INSERT ... SELECT`, bounded `MERGE`, joins,
  correlated subqueries and `LATERAL`, set operations, grouping/aggregates,
  `HAVING`, windows, `EXPLAIN`, and `EXPLAIN ANALYZE`.
- MVCC with default `SERIALIZABLE` OCC, optional `READ COMMITTED`, savepoints,
  primary/unique/not-null/default/check/foreign-key constraints, triggers, and
  durable secondary indexes with a bounded online-build path.
- A 64 MiB execution budget with private spill files, external sort and
  distinct, streaming result batches, bounded hash joins, and cleanup on
  cancellation, disconnect, error, or completion.
- Custom TCP v1 with Query, Prepare/Execute, Close, Cancel, streamed rows,
  SQLSTATE errors, TLS/mTLS, Argon2id-backed authentication, connection
  limits, and Prometheus health/metrics endpoints.
- Snapshot create/list/prune, empty-prefix restore, two-mark object-store GC,
  compaction, `admin check`, a non-root container image, and a single-replica
  Kubernetes example.

The SQL and execution boundary is intentionally bounded. For example,
`DECIMAL` follows the `rust_decimal` precision limit of 28, composite index
lookups require equality for every indexed column, and a skewed spill
partition above 64 MiB fails closed with SQLSTATE `54000`.

## Quickstart: local development

The following uses the filesystem backend. It is a convenient runnable path
for development and is **not** a production durability or fencing setup.

### 1. Build

```sh
git clone https://github.com/SamuelSupe/newerdb.git
cd newerdb
cargo build --locked --release -p newerdb -p newerdbd
```

Create `/tmp/newerdb-local.toml`:

```toml
[server]
listen = "127.0.0.1:7432"
metrics_listen = "127.0.0.1:7433"
max_connections = 256
client_read_timeout_seconds = 300
allow_insecure_remote = false

[storage]
backend = "fs"
root = "/tmp/newerdb-v0.1.0-data"
region = "us-east-1"
```

### 2. Initialize and start

Use two terminals. The server requires its bootstrap password through the
environment; the CLI reads the same password from `NEWERDB_PASSWORD`.

```sh
export NEWERDB_BOOTSTRAP_PASSWORD='choose-a-local-development-password'
target/release/newerdb admin init \
  --backend fs \
  --root /tmp/newerdb-v0.1.0-data
target/release/newerdbd --config /tmp/newerdb-local.toml
```

In the second terminal:

```sh
export NEWERDB_PASSWORD='choose-a-local-development-password'
target/release/newerdb sql \
  --url newerdb://127.0.0.1:7432/NEWERDB \
  --command 'CREATE TABLE accounts (id BIGINT PRIMARY KEY, name TEXT NOT NULL, balance BIGINT NOT NULL);'
target/release/newerdb sql \
  --url newerdb://127.0.0.1:7432/NEWERDB \
  --command "INSERT INTO accounts VALUES (1, 'Ada', 100) RETURNING *;"
target/release/newerdb sql \
  --url newerdb://127.0.0.1:7432/NEWERDB \
  --command 'SELECT id, name, balance FROM accounts ORDER BY id;'
```

Check process health from another shell:

```sh
curl --fail http://127.0.0.1:7433/livez
curl --fail http://127.0.0.1:7433/readyz
curl --fail http://127.0.0.1:7433/metrics
```

### S3/MinIO and containers

For the supported single-active deployment shape, configure an S3-compatible
bucket and unique root prefix, inject credentials through the environment or
an external secret manager, and run the object-store semantic probe before
opening traffic. The exact server TOML, Docker invocation, Kubernetes
manifests, health probes, snapshots, upgrade/rollback, and fencing procedure
are in the [operations guide](docs/operations.md).

Build the supplied non-root image with:

```sh
docker build --tag newerdb:local .
```

The image exposes SQL on port `7432`, metrics on `7433`, uses
`/usr/local/bin/newerdbd` as its entrypoint, and needs a writable `/tmp` mount
when the root filesystem is read-only. It does not contain storage credentials
or TLS material. See the [Docker deployment section](docs/operations.md#container-deployment)
for the complete command.

## SQL surface

The protocol is intentionally its own v1 protocol; the client is the bundled
`newerdb` binary rather than a PostgreSQL or MySQL wire client.

```sql
CREATE TABLE orders (
    id BIGINT PRIMARY KEY,
    customer_id BIGINT NOT NULL,
    total DECIMAL(12, 2) NOT NULL CHECK (total >= 0)
);

CREATE INDEX orders_customer ON orders (customer_id);

INSERT INTO orders VALUES (101, 7, 42.50), (102, 7, 18.00);

SELECT customer_id, SUM(total) AS spend
FROM orders
GROUP BY customer_id
HAVING SUM(total) > 0
ORDER BY spend DESC;
```

Supported statements include `SELECT`, `INSERT`, `UPDATE`, `DELETE`,
`MERGE`, `RETURNING`, transaction control, bounded DDL, views, indexes,
triggers, `EXPLAIN`, and `ANALYZE`. See the [architecture and status
matrix](docs/architecture.md) for the implemented subset and its explicit
boundaries.

## Evidence, not promises

The repository keeps the acceptance reports under
[`.workflow/`](.workflow/). The figures below are deliberately labeled by
run type and should not be read as an SLO.

| Run | Workload | Observed result | Interpretation |
| --- | --- | --- | --- |
| [Accepted historical formal baseline](.workflow/newerdb-single-node/results/minio-oltp-formal-l0-compaction-r3.md) | 10M rows × 256 connections × 64 active × 3 × 600s | Median **400.508 TPS**, median p95 **256.8 ms**, zero unrecovered/protocol errors; same-dataset takeover **38s** | Capacity/stability evidence for that recorded revision, not a customer SLO |
| [H014 short qualification](.workflow/newerdb-tail-latency-h014/results/short-qualification-r3.md) | 1M rows × 256 connections × 64 active × 60s | **421.135 TPS**, p95 **245.8 ms**, zero errors | Directional short result; not a formal pass |
| [H014 formal candidate r1](.workflow/newerdb-tail-latency-h014/results/formal-r1.md) | 10M rows × 256 connections × 64 active × 3 × 600s | **NOT_ACCEPTED** during preload with protocol `unexpected end of file` | No formal latency/TPS result from this candidate |
| [H014 formal candidate r2](.workflow/newerdb-tail-latency-h014/results/formal-r2.md) | Same formal target | **NOT_ACCEPTED** during preload with protocol `unexpected end of file` | Release documentation does not treat it as passing |
| [H014 7M diagnostic](.workflow/newerdb-tail-latency-h014/results/preload-diagnostic-r1.md) | 7M rows × 256 connections × 64 active × 60s | **190.306 TPS**, p95 **574.947 ms**, zero errors; report records transient MinIO connection resets | Diagnostic only; not the 10M formal gate |

The real 1 TiB dataset and `<=60s` fresh-server takeover gate are not
verified. Long-stability/soak, broader provider/WAN/multi-fault coverage, and
an approved customer latency SLO are also open.

## Production boundary

This preview supports **bounded single-active operation**:

- one lease holder writes a configured object-store prefix;
- the local filesystem is disposable and the FS backend is for development;
- startup checks object-store capabilities and semantic behavior, then uses
  lease epochs, fencing, WAL-before-head publication, and conditional head CAS;
- snapshots restore into a separate empty prefix, and recovery is designed to
  start from an empty local directory.

It does **not** provide:

- multiple active writers, replication, hot standby, distributed execution,
  or a zero-downtime/zero-data-loss failover promise;
- PostgreSQL or MySQL wire compatibility;
- a 1 TiB capacity or 60-second takeover guarantee, provider-independent
  behavior, broad WAN/multi-fault qualification, or a customer SLO;
- a complete ANSI SQL implementation, full cost-based optimizer,
  columnar/SIMD execution, or unbounded random-access query state.

Known SQL/DDL boundaries include `DROP COLUMN`, physical-rewrite or mixed
DDL/DML forms, DDL savepoints, named windows, and `RANGE`/other unexpanded
window frames. See the [current status report](.workflow/newerdb-single-node/final-report.md)
for the full capability matrix and evidence gaps.

## Documentation map

- [Architecture and capability matrix](docs/architecture.md) — durable
  format, lease/fencing, storage levels, SQL execution, protocol, and status.
- [Operations guide](docs/operations.md) — S3/MinIO prerequisites, Docker,
  Kubernetes, health, snapshots, upgrade/rollback, and incident handling.
- [v0.1.0 release notes](docs/releases/v0.1.0.md) — preview scope, evidence,
  known limitations, and upgrade notes.
- [Current workflow report](.workflow/newerdb-single-node/final-report.md) —
  source/test/runtime evidence and remaining gates.
- [H014 performance evidence](.workflow/newerdb-tail-latency-h014/results/README.md)
  — qualification schema and decision rules.

## Roadmap

The next release gates are evidence and operability as much as new SQL:

1. Resolve the formal H014 preload failure and repeat the exact 10M/256/64/
   3×600 workload on the latest candidate.
2. Run the real 1 TiB dataset and `<=60s` takeover qualification on a host
   with the required object capacity.
3. Expand long-soak, provider, WAN, multi-fault, protocol/security-fuzz, and
   customer-SLO coverage.
4. Only then evaluate broader optimizer work, vectorized/columnar execution,
   and additional SQL/DDL surface.

## License

NewerDB is licensed under [Apache License 2.0](LICENSE).
