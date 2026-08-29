# Changelog

All notable changes to NewerDB are documented here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and versions follow
[Semantic Versioning](https://semver.org/).

## [Unreleased]

## [0.3.0] - 2026-08-29

`0.3.0` is the current prerelease documentation target and an engineering
preview, not a stable or production release. It is based on the r39 arm64
diagnostic: one 120-second comparison round passed both single-round
thresholds, but the exact three-round formal gate remains blocked.

### Highlights

- Per-database runtime `RwLock` handling for shared read paths and exclusive
  checkpoint, restore, commit-apply, eviction, and DDL paths, with the
  `GROUP_COMMIT_DELAY=Duration::ZERO` candidate retained for comparison.
- Native 26-column resource sampling and phase counters for S3 stat/GET,
  immutable PUT, head CAS, durable publish, cache, WAL, group commit, and
  checkpoint timelines.
- The bounded MinIO-backed single-active SQL shape, exact 4C8G acceptance
  tooling, read-only-root container operation, and Kubernetes `Guaranteed`
  deployment shape remain the supported scope.

### Evidence and limitations

- r39 used arm64/aarch64, exact NewerDB `4 CPU/8 GiB`, 10M rows, 256
  connections, 64 active workers, and one 120-second round. It recorded
  `438.663208` TPS, `205232us` p95, 52,679 operations, zero workload errors,
  unrecovered errors, and protocol errors, successful rejection of connection 257,
  reconnect, and cleanup. This is comparison evidence, not formal admission.
- The formal requirement remains three 600-second rounds with median p95
  `<=205.44 ms`, median TPS `>=380.483`, round variation `<=15%`, zero
  unrecovered/protocol errors, the connection boundary, reconnect, and
  cleanup. The r38/r39 pair is not a reproducible formal exit; P0-A remains
  blocked.
- The published-image Kubernetes P0-B r4 qualification passed the scoped
  same-Pod PID 1 `SIGKILL` recovery in 36 seconds with unchanged Pod identity,
  changed container identity, a `Guaranteed` 4C8G Pod, SQL read/write, and a
  durable marker. It does not close P0-A or stable-release admission.
- The r40 lease-precheck candidate was rejected on performance and reverted;
  its result is retained as historical evidence rather than a v0.3.0 change.
- `1 TiB` validation remains explicitly excluded and is not a blocker.

### Distribution

The versioned release image target is
`ghcr.io/samuelsupe/newerdb:0.3.0`; the prerelease must not move the mutable
`latest` tag. Archives and checksums are produced by the immutable `v0.3.0`
tag workflow. This documentation change does not itself publish a tag or
remote release.

## [0.2.0] - 2026-08-29

`0.2.0` is published as a GitHub prerelease. It is a runnable engineering
preview, not a production-readiness or customer-SLO claim. Arm64 and amd64
functional checks pass, while the formal 4C8G latency/stability gate and
same-Pod Kubernetes recovery gate remain unaccepted.

### Scope

- Single-active NewerDB with MinIO as the formal durable backend.
- An arm64 point read/write workload over one 10M-row table.
- Formal load shape: 256 connections, 64 active workers, and three 600-second
  rounds, with NewerDB constrained to exactly `4 CPU` and `8 GiB` in Docker or
  an equivalent cgroup. Required thresholds are median p95 `<=205.44 ms`,
  median TPS `>=380.483`, round-to-round variation `<=15%`, zero unrecovered
  errors, and zero protocol errors; connection 257 must be rejected, followed
  by successful reconnect and cleanup.
- A Kubernetes deployment/recovery shape with a `Guaranteed` Pod whose
  requests and limits are equal at `4 CPU` and `8 GiB`.
- Kubernetes recovery evidence after PID 1 `SIGKILL`: kubelet restarts the
  NewerDB container in the same Pod, and SQL read/write plus a MinIO-backed
  durable marker recover within 60 seconds.
- Functional artifacts for arm64 and amd64 are recorded as functional-only
  evidence; performance evidence is arm64-only.

### Release evidence and limitations

- Formal 10M/256/64/3x600 executions completed. Throughput passed in the
  strongest runs, but median p95 remained above `205.44 ms`; one candidate
  also failed the 15% stability guard. Release admission is not accepted.
- The Kubernetes Guaranteed 4C8G shape is configured, but the recorded PID 1
  injection did not restart the container, so the <=60s same-Pod recovery gate
  remains unproven.
- Immutable arm64/amd64 archives, checksums, and the versioned multi-architecture
  image are produced by the `v0.2.0` tag workflow. The prerelease does not push
  a `latest` container tag.
- The `1 TiB` scenario is explicitly excluded and is not a blocker.

### Excluded

- TPC-C and general transaction workloads.
- AWS S3 and unqualified S3-compatible-provider claims; formal storage
  evidence is MinIO-only.
- Pod deletion, node failure, multi-node HA, and automatic leader election.
- Local persistence and amd64 performance validation.

## [0.1.0] - 2026-08-25

`0.1.0` is the first published preview. It is runnable, but it is not a
production-readiness or customer-SLO claim.

### Added

- Rust workspace crates for the SQL parser, storage layer, execution engine,
  custom protocol, daemon, and administration/SQL client.
- S3-compatible object-store durability with immutable WAL/Manifest/SST
  objects, zstd payloads, checksums, ETag CAS, lease epochs, fencing, lazy
  reads, checkpoints, compaction, snapshots, restore, and two-mark GC.
- Bounded SQL execution with CRUD, transactions, constraints, foreign-key
  actions, triggers, secondary indexes, joins, subqueries, set operations,
  aggregates, windows, `EXPLAIN`, and `ANALYZE`.
- 64 MiB query-memory boundary with private spill files, external sort and
  distinct, streaming result batches, bounded hash joins, and cleanup paths.
- Custom TCP v1 Query/Prepare/Execute/Close/Cancel protocol, SQLSTATE errors,
  TLS/mTLS, Argon2id authentication, connection limits, and Prometheus
  health/metrics endpoints.
- Docker and single-replica Kubernetes deployment examples, CI checks, an
  operations runbook, and release-gate documentation.

### Verified

- Historical OrbStack MinIO formal baseline: 10M rows, 256 connections, 64
  active workers, three 600-second rounds; median 400.508 TPS, median p95
  256.8 ms, zero unrecovered/protocol errors, and 38-second same-dataset
  takeover. This is capacity evidence, not a customer SLO.
- Latest H014 short qualification: 1M rows, 256 connections, 64 active
  workers, 60 seconds; 421.135 TPS, 245.8 ms p95, and zero errors. This is a
  directional short result, not a formal pass.

### Known limitations

- The latest H014 formal candidates were **NOT_ACCEPTED** during the 10M-row
  preload with protocol `unexpected end of file`; the historical formal
  baseline and latest candidate are separate records.
- The 1 TiB dataset and `<=60s` fresh-server takeover gate are unverified.
  Long-stability/soak, broader S3 provider/WAN/multi-fault testing, and a
  customer-approved latency SLO remain open.
- This is bounded single-active operation. It does not provide replication,
  hot standby, multiple active writers, distributed execution, or
  PostgreSQL/MySQL wire compatibility.
- SQL/DDL intentionally excludes or bounds features such as `DROP COLUMN`,
  physical-rewrite or mixed DDL/DML forms, DDL savepoints, named windows,
  `RANGE`/other unexpanded window frames, and random-access state above the
  64 MiB execution boundary.

[0.3.0]: https://github.com/SamuelSupe/newerdb/releases/tag/v0.3.0
[0.2.0]: https://github.com/SamuelSupe/newerdb/releases/tag/v0.2.0
[0.1.0]: https://github.com/SamuelSupe/newerdb/releases/tag/v0.1.0
