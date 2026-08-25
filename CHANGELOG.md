# Changelog

All notable changes to NewerDB are documented here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and versions follow
[Semantic Versioning](https://semver.org/).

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

[0.1.0]: https://github.com/SamuelSupe/newerdb/releases/tag/v0.1.0
