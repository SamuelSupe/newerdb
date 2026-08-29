# NewerDB

[![Release](https://img.shields.io/github/v/release/SamuelSupe/newerdb?display_name=tag&include_prereleases)](https://github.com/SamuelSupe/newerdb/releases)
[![CI](https://github.com/SamuelSupe/newerdb/actions/workflows/ci.yml/badge.svg?branch=main)](https://github.com/SamuelSupe/newerdb/actions/workflows/ci.yml)
[![License](https://img.shields.io/github/license/SamuelSupe/newerdb)](LICENSE)
[![Rust](https://img.shields.io/badge/rust-1.91%2B-orange?logo=rust)](Cargo.toml)

NewerDB is a Rust OLTP database for a deliberately small, inspectable
deployment shape: one active writer, disposable compute, and an object store
as the durable authority. It combines a bounded SQL engine, immutable
WAL/Manifest/SST storage, lease fencing, snapshots, and a custom TCP protocol
in one workspace.

> **v0.2.0 is a GitHub prerelease, not a production release.** It is runnable
> and its bounded correctness and dual-architecture functional checks pass,
> but the formal 4C8G latency/stability gate and same-Pod Kubernetes recovery
> gate are not accepted. Publication does not establish a production SLO or
> production readiness.

## What it is

NewerDB targets teams that want a small single-active SQL service whose local
node can be replaced from object storage. For the v0.2.0 prerelease, the
formal deployment authority is MinIO; the compute node keeps caches, decoded
blocks, spill files, and temporary state locally while the configured MinIO
bucket and prefix hold committed state. A filesystem backend exists for
development and focused tests only.

```mermaid
flowchart LR
    C[CLI or application] -->|custom TCP v1| D[newerdbd]
    D --> E[SQL parser / binder / executor]
    E --> T[MVCC transactions<br/>Serializable OCC or Read Committed]
    T --> S[WAL / Manifest / SST / LSM]
    S --> O[(MinIO object store<br/>source of truth)]
    D --> H[/livez /readyz /metrics/]
    D -. disposable .-> L[(cache / spill / scratch)]
    T -. lease + fencing + CAS .-> O
```

## v0.2.0 prerelease scope

The prerelease has one deliberately narrow, evidence-gated outcome:

- one active NewerDB instance backed by MinIO;
- an arm64 formal workload of point reads and writes against one 10M-row table,
  with NewerDB constrained to exactly `4 CPU` and `8 GiB` in Docker or an
  equivalent cgroup;
- a Kubernetes deployment/recovery shape using a `Guaranteed` Pod with equal
  `4 CPU` and `8 GiB` requests and limits;
- functional release artifacts for arm64 and amd64, with performance claims
  restricted to arm64; and
- same-Pod Kubernetes recovery after a PID 1 `SIGKILL`, including SQL read/write
  and a durable marker within 60 seconds.

The formal performance gate is 256 connections, 64 active workers, and three
600-second rounds. It requires median p95 latency `<=205.44 ms`, median TPS
`>=380.483`, round-to-round variation `<=15%`, zero unrecovered errors, zero
protocol errors, rejection of connection 257, successful reconnect, and
cleanup. Formal runs completed this shape but did not pass every threshold;
these remain admission requirements rather than promises made by the
prerelease.

The formal run need not be scheduled in Kubernetes: Docker or an equivalent
resource-constrained cgroup is valid when the NewerDB resource limit is exact.
The Kubernetes `Guaranteed` Pod is a separate deployment and same-Pod recovery
gate.

The v0.1.0 preview remains available as [historical release
notes](docs/releases/v0.1.0.md). Its measurements and broader S3-compatible
wording are not v0.2.0 acceptance evidence.

The SQL and execution boundary is intentionally bounded. For example,
`DECIMAL` follows the `rust_decimal` precision limit of 28, composite index
lookups require equality for every indexed column, and a skewed spill
partition above 64 MiB fails closed with SQLSTATE `54000`.

## Install the v0.2.0 prerelease

Download the archive for Linux arm64 or x86_64 from the
[v0.2.0 release](https://github.com/SamuelSupe/newerdb/releases/tag/v0.2.0),
then verify it against the published checksum file:

```sh
gh release download v0.2.0 --repo SamuelSupe/newerdb
sha256sum --check SHA256SUMS
tar -xzf newerdb-0.2.0-aarch64-unknown-linux-gnu.tar.gz
```

For x86_64, use `newerdb-0.2.0-x86_64-unknown-linux-gnu.tar.gz`. The versioned
multi-architecture container is:

```sh
docker pull ghcr.io/samuelsupe/newerdb:0.2.0
```

The prerelease deliberately does not update the GHCR `latest` tag.

## Quickstart: local development

The following uses the filesystem backend. It is a convenient runnable path
for development and is **not** a production durability or fencing setup.

### 1. Build

```sh
git clone https://github.com/SamuelSupe/newerdb.git
cd newerdb
cargo build --locked --release -p newerdb -p newerdbd
```

Create `newerdb-local.toml` in the current directory:

```toml
[server]
listen = "127.0.0.1:7432"
metrics_listen = "127.0.0.1:7433"
max_connections = 256
client_read_timeout_seconds = 300
allow_insecure_remote = false

[storage]
backend = "fs"
root = "newerdb-v0.2-local-data"
region = "us-east-1"
```

### 2. Initialize and start

Use two terminals. The server requires its bootstrap password through the
environment; the CLI reads the same password from `NEWERDB_PASSWORD`.

```sh
# Set NEWERDB_BOOTSTRAP_PASSWORD through your local secret manager first.
target/release/newerdb admin init \
  --backend fs \
  --root newerdb-v0.2-local-data
target/release/newerdbd --config newerdb-local.toml
```

In the second terminal:

```sh
# Set NEWERDB_PASSWORD to the same local-only value through a secret manager.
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

### MinIO and containers

For the v0.2.0 prerelease shape, configure a MinIO bucket and unique root
prefix, inject credentials through the environment or an external secret
manager, and run the object-store semantic probe before opening traffic. The
formal evidence boundary is MinIO-only; AWS S3 and unqualified provider
claims are excluded. The exact server TOML, Docker invocation, Kubernetes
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

The v0.2.0 acceptance packet is kept under
[`.workflow/newerdb-v0-2/`](.workflow/newerdb-v0-2/). Its current disposition
is `publishing_prerelease`: arm64/amd64 functional smoke is recorded, while
the formal performance and same-Pod recovery gates are not accepted. The
GitHub publication is an engineering preview and must not be described as a
release-admission pass or production-ready.

| Candidate gate | Required evidence | Current status |
| --- | --- | --- |
| Formal arm64 MinIO run | 10M rows in one table; 256 connections; 64 active workers; 3 × 600s; one active NewerDB constrained to exactly 4 CPU/8 GiB in Docker or an equivalent cgroup | **EXECUTED** |
| Formal thresholds | Median p95 `<=205.44 ms`; median TPS `>=380.483`; round-to-round variation `<=15%`; zero unrecovered/protocol errors; connection 257 rejected; reconnect and cleanup | **NOT ACCEPTED — p95/stability** |
| Kubernetes deployment/recovery shape | `Guaranteed` Pod with equal 4 CPU/8 GiB requests and limits; same-Pod kubelet restart after PID 1 `SIGKILL` | **CONFIGURED; RECOVERY NOT ACCEPTED** |
| Same-Pod recovery | PID 1 `SIGKILL`; unchanged Pod identity; kubelet restarts the container; SQL read/write and durable marker recover within 60s | **NOT ACCEPTED — injection did not restart container** |
| Functional artifacts | arm64 and amd64 startup/point read-write evidence; performance evidence only for arm64 | **RECORDED (functional only)** |
| Release artifacts | Immutable arm64/amd64 packages, image identifiers, and checksums | **GENERATED BY THE v0.2.0 TAG WORKFLOW** |

The historical [v0.1.0 evidence](docs/releases/v0.1.0.md) is retained for
context only. It cannot satisfy the v0.2.0 candidate gate. The 1 TiB scenario
is explicitly excluded and is not a blocker; broader provider, WAN, and
multi-fault qualification is likewise outside this candidate.

## v0.2.0 prerelease boundary

The candidate is limited to **one active NewerDB with MinIO durability**. The
local filesystem is disposable, and the FS backend is for development and
focused tests only. Startup uses lease epochs, fencing, WAL-before-head
publication, and conditional head CAS; snapshots restore into a separate
empty prefix.

The prerelease does not provide a production SLO or release-admission assertion.
In particular, it does not claim multiple active writers, replication, hot
standby, distributed execution, zero-downtime or zero-data-loss failover,
PostgreSQL/MySQL wire compatibility, or performance on amd64. The Kubernetes
60-second condition is only the scoped same-Pod PID 1 `SIGKILL` and kubelet
container-restart check; it is not a general takeover promise.

The following scenarios are explicitly excluded from v0.2.0 and are not
blockers: 1 TiB validation, TPC-C or general transaction workloads, AWS S3,
Pod deletion, node failure, multi-node HA, automatic leader election, and
local persistence. They must not be inferred from the candidate's MinIO or
Kubernetes evidence.

The SQL and execution boundary remains intentionally bounded. For example,
`DECIMAL` follows the `rust_decimal` precision limit of 28, composite index
lookups require equality for every indexed column, and a skewed spill
partition above 64 MiB fails closed with SQLSTATE `54000`.

Known SQL/DDL boundaries include `DROP COLUMN`, physical-rewrite or mixed
DDL/DML forms, DDL savepoints, named windows, and `RANGE`/other unexpanded
window frames. See the [architecture and status matrix](docs/architecture.md)
and the [v0.2 acceptance packet](.workflow/newerdb-v0-2/) for capability
boundaries and current evidence gaps.

## Documentation map

- [Architecture and capability matrix](docs/architecture.md) — durable
  format, lease/fencing, storage levels, SQL execution, protocol, and status.
- [Operations guide](docs/operations.md) — MinIO-only candidate prerequisites, Docker,
  Kubernetes, health, snapshots, upgrade/rollback, and incident handling.
- [v0.2.0 prerelease notes](docs/releases/v0.2.0.md) — delivered features,
  failed/pending gates, and explicit exclusions.
- [v0.1.0 release notes](docs/releases/v0.1.0.md) — preview scope, evidence,
  known limitations, and upgrade notes (historical context).
- [v0.2 acceptance packet](.workflow/newerdb-v0-2/) — candidate result schema,
  gate state, and release policy.

## Roadmap

The v0.2.0 path is evidence-first:

1. Complete the exact arm64 MinIO formal run and threshold review.
2. Complete the same-Pod PID 1 `SIGKILL` recovery gate, including durable
   marker validation within 60 seconds.
3. Finalize immutable arm64 and amd64 release artifacts; keep performance
   conclusions arm64-only.
4. Promote beyond prerelease only after every required result is recorded and
   accepted. The 1 TiB scenario remains excluded and is not a blocker.

## License

NewerDB is licensed under [Apache License 2.0](LICENSE).
