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

> **v0.3.0 is an engineering-preview prerelease target, not a production
> release.** It is based on the r39 arm64 single-round comparison, which passed
> its comparison thresholds, while the exact 3x600 formal performance gate is
> still blocked. The published-image Kubernetes recovery qualification is
> carried forward separately; neither result establishes a production SLO.

## What it is

NewerDB targets teams that want a small single-active SQL service whose local
node can be replaced from object storage. For the v0.3.0 prerelease target, the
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

## v0.3.0 prerelease scope

The prerelease has one deliberately narrow, evidence-gated outcome:

- one active NewerDB instance backed by MinIO;
- an arm64 point read/write workload against one 10M-row table, with NewerDB
  constrained to exactly `4 CPU` and `8 GiB` in Docker or an equivalent cgroup;
- a Kubernetes deployment/recovery shape using a `Guaranteed` Pod with equal
  `4 CPU` and `8 GiB` requests and limits;
- functional release artifacts for arm64 and amd64, with performance claims
  restricted to arm64; and
- same-Pod Kubernetes recovery after a PID 1 `SIGKILL`, including SQL read/write
  and a durable marker within 60 seconds, carried by the published-image r4
  qualification.

The current performance comparison is r39: arm64/aarch64, exact 4C8G
NewerDB, 10M rows, 256 connections, 64 active workers, and one 120-second
round. It recorded `438.663208` TPS and `205232us` p95 with zero workload
errors, unrecovered errors, and protocol errors. This is a single-round comparison pass, not
formal admission; the r38/r39 variance does not establish a reproducible exit.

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

The v0.2.0 prerelease remains available as [historical release
notes](docs/releases/v0.2.0.md), and the v0.1.0 preview remains available as
[historical release notes](docs/releases/v0.1.0.md). Their measurements and
broader S3-compatible wording are not v0.3.0 acceptance evidence.

The SQL and execution boundary is intentionally bounded. For example,
`DECIMAL` follows the `rust_decimal` precision limit of 28, composite index
lookups require equality for every indexed column, and a skewed spill
partition above 64 MiB fails closed with SQLSTATE `54000`.

## Install the v0.3.0 prerelease

Download the archive for Linux arm64 or x86_64 from the
[v0.3.0 release](https://github.com/SamuelSupe/newerdb/releases/tag/v0.3.0),
then verify it against the published checksum file:

```sh
gh release download v0.3.0 --repo SamuelSupe/newerdb
sha256sum --check SHA256SUMS
tar -xzf newerdb-0.3.0-aarch64-unknown-linux-gnu.tar.gz
```

For x86_64, use `newerdb-0.3.0-x86_64-unknown-linux-gnu.tar.gz`. The versioned
multi-architecture container is:

```sh
docker pull ghcr.io/samuelsupe/newerdb:0.3.0
```

The prerelease deliberately does not update the GHCR `latest` tag. The tag
workflow must publish the immutable v0.3.0 artifacts before these commands can
download them.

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
root = "newerdb-v0.3-local-data"
region = "us-east-1"
```

### 2. Initialize and start

Use two terminals. The server requires its bootstrap password through the
environment; the CLI reads the same password from `NEWERDB_PASSWORD`.

```sh
# Set NEWERDB_BOOTSTRAP_PASSWORD through your local secret manager first.
target/release/newerdb admin init \
  --backend fs \
  --root newerdb-v0.3-local-data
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

For the v0.3.0 prerelease shape, configure a MinIO bucket and unique root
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

The v0.3.0 evidence remains auditable in the
[v0.2 acceptance packet](.workflow/newerdb-v0-2/), which contains the
historical run records and current gate state. v0.3.0 is based on r39, not on
a new formal run. It is an engineering preview and must not be described as a
release-admission pass or production-ready.

| Candidate gate | Required evidence | Current status |
| --- | --- | --- |
| r39 comparison | arm64; exact 4 CPU/8 GiB NewerDB; 10M rows; 256 connections; 64 active workers; 1 × 120s | **PASS — single-round comparison only** |
| Formal arm64 MinIO run | Same shape with 3 × 600s and all rounds retained | **BLOCKED — not a formal exit** |
| Formal thresholds | Median p95 `<=205.44 ms`; median TPS `>=380.483`; variation `<=15%`; zero unrecovered/protocol errors; connection 257 rejected; reconnect and cleanup | **PENDING / NOT ACCEPTED** |
| Published-image Kubernetes recovery | `Guaranteed` Pod with equal 4 CPU/8 GiB requests and limits; same-Pod PID 1 `SIGKILL`; SQL and durable marker within 60s | **PASS — P0-B r4 scoped qualification** |
| Functional architecture | arm64 and amd64 startup/point read-write evidence; performance statements arm64-only | **RECORDED (functional scope)** |

r39 recorded `438.663208` TPS, `205232us` p95, 52,679 operations, and zero
workload errors, unrecovered errors, and protocol errors. It also rejected connection 257,
reconnected successfully, and cleaned all run resources. The paired r38/r39
single-round results are variance evidence, not proof of a reproducible formal
exit.

The historical [v0.2.0 release notes](docs/releases/v0.2.0.md) and
[v0.1.0 release notes](docs/releases/v0.1.0.md) remain available. Their
measurements are retained for context and do not satisfy the v0.3.0 formal
gate. The published-image P0-B r4 result is carried forward as a scoped
recovery qualification; it does not establish v0.3.0 performance admission.

## v0.3.0 prerelease boundary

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

The following scenarios are explicitly excluded from v0.3.0 and are not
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
and the [acceptance packet](.workflow/newerdb-v0-2/) for capability boundaries
and current evidence gaps.

## Documentation map

- [Architecture and capability matrix](docs/architecture.md) — durable
  format, lease/fencing, storage levels, SQL execution, protocol, and status.
- [Operations guide](docs/operations.md) — MinIO-only candidate prerequisites, Docker,
  Kubernetes, health, snapshots, upgrade/rollback, and incident handling.
- [v0.3.0 prerelease notes](docs/releases/v0.3.0.md) — r39 comparison basis,
  delivered hardening, release gates, and explicit exclusions.
- [v0.2.0 release notes](docs/releases/v0.2.0.md) — prior prerelease evidence,
  retained as historical context.
- [v0.1.0 release notes](docs/releases/v0.1.0.md) — preview scope, evidence,
  known limitations, and upgrade notes (historical context).
- [v0.2 acceptance packet](.workflow/newerdb-v0-2/) — retained result schema,
  historical runs, current gate state, and release policy.

## Roadmap

The v0.3.0 path is evidence-first:

1. Select and validate a focused P0-A candidate that closes the current
   single-round variance gap.
2. Complete the exact arm64 MinIO formal run and threshold review.
3. Build immutable arm64 and amd64 v0.3.0 artifacts; keep performance
   conclusions arm64-only.
4. Promote beyond prerelease only after every required result is recorded and
   accepted. The 1 TiB scenario remains excluded and is not a blocker.

## License

NewerDB is licensed under [Apache License 2.0](LICENSE).
