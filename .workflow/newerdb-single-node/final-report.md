# NewerDB single-active workflow report

Overall status: `in_progress`. This report is a source/evidence handoff, not a
production-readiness or ANSI-conformance claim. The authoritative machine
state remains [`state.json`](state.json), with all work packets still open
until their complete acceptance matrices are closed.

## Evidence summary

The following records are preserved as the evidence source; this documentation
pass does not alter their observed results:

- [`minio-single-active.md`](results/minio-single-active.md) — **passed** for
  the expanded OrbStack MinIO single-active milestone. Capability/runtime
  probe, admin init/check, node A commit, early node B rejection, A container
  and scratch deletion, 36-second lease/skew wait, fresh B recovery, physical
  index `EXPLAIN`/equality `SELECT`, indexed predicate `UPDATE`/`DELETE`/
  `INSERT`, no old-key/deleted-row resurrection, post-expiry system/database
  Manifest+SST assertions, continued write, and cleanup passed.
- [`minio-network-partition.md`](results/minio-network-partition.md) —
  **passed** for one real OrbStack MinIO storage-network partition. A became
  `/readyz` 503/fenced and returned `57P03` on partition writes; B alone
  acquired epoch 2 after the lease/skew wait; A stayed fenced after reconnect;
  B's final state contained only baseline plus B's write; head ETag CAS and
  cleanup passed. Broader WAN/provider matrices remain open.
- [`minio-compact.md`](results/minio-compact.md) — **passed** for the bounded
  checkpoint/compact path. Active-lease compact failed closed; post-expiry
  compact created manifest/SST objects; fresh B recovered all rows after local
  state deletion; GC output and cleanup passed.
- [`minio-snapshot-restore.md`](results/minio-snapshot-restore.md) — **passed**
  for the focused real-MinIO snapshot path. Two snapshots and markers were
  created, deterministic count/age prune retained one and removed one, restore
  populated an empty target prefix, a fresh read-only-rootfs target recovered
  and continued writing, the source remained isolated, both admin checks and
  cleanup passed. This is not the 1 TiB/60-second gate.
- [`security-runtime.md`](results/security-runtime.md) — **passed** on the
  integrated TLS/MinIO tree for generic auth diagnostics, invalid/oversized/
  partial frames, independent Cancel, fifth-failure blocking, and valid-login
  recovery after the 65-second limiter window.
- [`minio-saturation-smoke.md`](results/minio-saturation-smoke.md) — **passed**
  for the focused 100k/256/64/60s boundary: connection 257 was rejected, 6,632
  operations completed with zero unrecovered/protocol errors, active sessions
  returned from 256 to zero, reconnect and cleanup passed. This is not the
  formal 10M x 3 x 600s performance gate.
- [`minio-oltp-formal-l0-compaction-r3.md`](results/minio-oltp-formal-l0-compaction-r3.md)
  — **PASS** for the formal 10M-row/256-connection/64-active/3x600s OrbStack
  MinIO gate. The three rounds recorded TPS/p95 of `394.971/277817us`,
  `400.508/256800us`, and `400.808/245787us`; all rounds had zero unrecovered
  and protocol errors and passed the three-round median 15% guard (median TPS
  `400.508`, median p95 `256800us`). Preload took `881441ms`, peak daemon RSS
  was `8116436 KiB`, and durable bytes were `1252440087`. The run rejected the
  257th connection while 256 sessions were held, released the gauge to zero,
  reconnected successfully, and cleaned up. The same 10M-row dataset was
  recovered by node B in `38s`, with representative point read/write and
  `admin` checks passing. The paired fix changed automatic full-table
  compaction to incremental L0 compaction and persisted exact row counts so
  `COUNT(*)` does not load 10M row SSTs. Aggregate p95 remains approximately
  `246–278ms` and round-1 p99 is approximately `980ms`; tail latency and an
  approved customer SLO still require further optimization. This closes the
  formal 10M capacity/stability and same-dataset takeover evidence only, not a
  customer SLO or the 1 TiB gate.
- [`fault-injection.md`](results/fault-injection.md) — **passed** for six
  deterministic test-only FS cut points: WAL upload, database-head CAS,
  lease renewal safety, manifest activation CAS, GC deletion, and successful
  head CAS with a discarded client response. Real S3 packet loss, process
  termination at each cut, and network partition are not simulated here.
- [`tls-security.md`](results/tls-security.md) — **passed** for the recorded
  real TLS/MinIO matrix: custom CA/server name, wrong CA, wrong server name,
  plaintext downgrade rejection, authentication non-disclosure, and fifth-
  failure blocking. This older record does not cover the later mTLS runtime
  matrix; see the existing H-012A record below.
- [`p1-security.md`](results/p1-security.md) — the existing H-012A runtime
  record covers a valid client certificate, no certificate, wrong CA, TLS 1.2
  rejection under a TLS 1.3 minimum, idle and partial-read timeout reaping,
  reconnect, and prepared statement 257 rejection with SQLSTATE `54000`.
  This documentation pass did not rerun that gate. Broader cipher/provider and
  long-stability security coverage remains pending.
- [`oltp-smoke.md`](results/oltp-smoke.md) — **passed** as a smoke run with
  2,000 rows, four connections, two active workers, one five-second round,
  938 operations, 187.386 TPS, p50 9.675 ms, p95 24.152 ms, p99 32.228 ms,
  zero errors, and object operation/byte metric deltas. Cache counters were
  present but stayed zero because no checkpoint ran during the smoke; it is not
  the formal scale gate.
- Focused lease-operation regressions — **passed** with four commit workers
  (24 transactions), two readers, and 24 renewals without `57P03` or lost
  rows; a large-SST checkpoint alongside 32 renewals also fresh-recovered all
  rows. These are deterministic FS tests, not a network-partition run.
- Focused group commit/takeover — **passed** in
  [`group-commit-minio.md`](results/group-commit-minio.md): 64 write
  transactions formed 6 WAL batches, the maximum batch contained 25
  transactions, batches averaged 4 object operations, and fresh node B
  recovered all 64 before continuing to write. This is not the formal 10M-row
  performance gate.
- [`p1-p2-functional-completeness.md`](results/p1-p2-functional-completeness.md)
  records the bounded H-013 surface: correlated `IN`/`EXISTS`/scalar
  subqueries, `CROSS`/`INNER`/`LEFT LATERAL`, grouped+window evaluation, FK
  `RESTRICT`/`NO ACTION`/`CASCADE`/`SET NULL` including self-reference,
  row/statement triggers without transition tables, catalog-only transactional
  DDL, synchronous regular indexes, and background `CREATE INDEX CONCURRENTLY`
  completion. Unsupported boundaries remain explicit in that result.
- The full isolated OrbStack `rust:1.97.1-bookworm` workspace gate — **passed
  215, failed 0, ignored 1** — passed with strict all-target Clippy and
  rustfmt. Focused breakdowns include `durable_recovery` **34**, `storage`
  **17**, `engine_behavior` **87**,
  **5** ORDER BY spill helper tests, **2** DISTINCT spill tests, and **3**
  set-operation spill/streaming tests, and **3** streaming hash-probe tests.
  The source-backed cases cover physical
  index L1/L0 SSTs and read-sequence merge, non-unique `READY` equality DML,
  resumable online index phases, snapshot/restore/GC/admin-check references,
  and spill cleanup. These are focused gates, not scale, fuzz, or soak
  evidence. The expanded physical-index MinIO handoff and the real MinIO
  storage-network partition are recorded separately below; broader
  WAN/provider matrices remain open.
- The previously recorded engine gates (`ddl_snapshot_barrier` 4/4,
  `mvcc_retention` 5/5, `group_commit` 5/5, and engine unit 4/4) remain
  focused evidence. The current LSM/system/storage counts above supersede the
  earlier pre-LSM aggregate count; strict all-features production Clippy and
  rustfmt pass, but the full scale, broader WAN/provider partition, security,
  and soak gates remain open.
- The first shared-target attempt found a missing rlib; a container rerun with
  a new isolated `CARGO_TARGET_DIR` exited 0, confirming an artifact-cache
  issue rather than a source failure.
- Focused malformed-input regressions — **passed** for 128 protocol-frame
  inputs and 256 generated SQL inputs without panics. These bounded corpora are
  not the selected cargo-fuzz runs and do not close the full fuzz/soak gate.
- [`fuzz.md`](results/fuzz.md) records the existing selected cargo-fuzz gates:
  `protocol_frame` passed for 60 seconds with 4,550,860 executions and no
  panic, timeout, OOM, or crash artifact; the SQL parser follow-up passed for
  60 seconds with 2,333,412 executions after the retained stack-overflow fix.
  This is existing evidence, not a rerun in the current documentation pass;
  broader protocol/security fuzz and long-duration fuzz/soak remain pending.
- H-012C local container gate — **passed** on 2026-08-25 in OrbStack Docker
  context (server 29.4.0). The exact command was
  `docker build --pull=false --secret id=cargo-ca,env=NEWERDB_CARGO_CA
  --tag newerdb:h012c-gate-1787625564 .`, with the System keychain Gateway CA
  held only in the shell environment and never printed or written to disk.
  The build exited 0; image inspection confirmed user `10001:10001` and
  ENTRYPOINT `/usr/local/bin/newerdbd`; read-only-rootfs daemon and CLI
  `--help` smoke commands both exited 0. The task image was removed afterward.
  The local Rust builder image was reused, but the Dockerfile frontend and
  uncached `debian:bookworm-slim` base layer were fetched by BuildKit while
  resolving the declared Dockerfile; this is therefore not an offline-only
  gate. It does not cover 1 TiB, long-soak, or production SLO evidence.

## Implementation status matrix

| Plan capability | Status | Current boundary |
| --- | --- | --- |
| Stateless server; S3/MinIO sole production authority; FS dev/test only | implemented; verified | Fresh-local MinIO handoff and compact records pass; no local durable fallback. |
| OpenDAL `0.58.2` capabilities and strong read/range/list/delete/CAS probe | implemented; verified | Real MinIO handoff exercised the probe; broader provider matrix remains. |
| v1 envelope, CRC32C, zstd, immutable WAL/Manifest/SST, SHA-256 pointers | implemented; focused-tested | Format is source-backed; corruption/packet behavior is not fully real-S3 tested. |
| Lease TTL/renewal/safety/skew, epoch fencing, system/database head CAS | implemented; verified for recorded path | Basic handoff, deterministic cut points, and the MinIO storage-network partition pass; A fences/503/`57P03`, B alone reaches epoch 2, stale A remains fenced after reconnect, and head ETag CAS changes. Broader WAN/provider packet-loss remains open. |
| In-process lease-operation serialization and latest-token checkpoint activation | implemented; verified focused regression | `lease_operation` read/write guard covers commit/checkpoint vs renewal/fence; 24-commit and large-SST/32-renew runs fresh-recover. |
| WAL-before-head, orphan semantics, unknown result recovery | implemented; verified deterministically | Real process kill at every cut remains open. |
| Manifest/SST validation, physical index SSTs, lazy loading, and physical equality DML | implemented; focused-tested and MinIO-accepted | Manifest v1 adds optional `serde(default)` `index_files`. Full/compact checkpoints write L1 row/index SSTs; ordinary checkpoints append L0 row/tombstone and same-WAL index put/delete entries. The index LSM merges at transaction `read_sequence`, obtains row keys, then loads PK row SSTs for non-unique `READY` equality `SELECT`/`UPDATE`/`DELETE`; older manifests without `index_files` use summary fallback. Snapshot/restore/GC/admin check include index SSTs. Fresh recovery validates only referenced row/index metadata with bounded STAT and does not download all SSTs; persisted exact table row counts let `COUNT(*)` answer without loading row SSTs; the 512 MiB decoded row-SST LRU has row-SST file hit/miss metrics and does not cache physical index SSTs; the 1 TiB/60s gate remains open. |
| L0 plus promoted L1-L4 physical compaction | implemented; focused-tested and formal-gate accepted | Eight L0 files trigger incremental L0 compaction that retains the stable L1+ baselines and rewrites only L0 row/index deltas; forced compaction promotes row/index SSTs together through L4, validators/read/recovery accept every stable level, and Manifest v1 remains compatible. The formal 10M gate passes; the 1 TiB scale proof remains open. |
| Instance snapshot create/list/prune, exact reference graph, empty-prefix restore | implemented; focused-tested and MinIO-accepted | Snapshot create validates Manifest/WAL checksums and referenced SST metadata; count/age retention deletes expired markers and releases their uniquely pinned graph to two-mark GC; restore verifies every copied object. The focused live MinIO run proves marker prune, fresh target recovery/continued write, source isolation, admin checks, and cleanup; no 1 TiB/60s proof. |
| Two-mark grace-period object-store GC | implemented; verified | Compact/fault records pass; system catalog Manifest/SST references are in retained-snapshot reachability and pruned graphs become collectible. |
| Custom lexer, recursive descent, Pratt parser, AST, SQLSTATE boundary | implemented; focused-tested | No ANSI conformance certification. |
| Multiple databases/schemas, tables, views, information schema | implemented; focused-tested | Catalog is durable through `_system/sst` checkpoint plus tail system WAL replay and fails closed on missing/corrupt checkpoint objects; catalog-only transactional DDL covers `CREATE TABLE`, `ADD COLUMN`, `CREATE VIEW`, and `CREATE TRIGGER` with rollback/commit visibility, stale-catalog `40001`, and DDL/DML mixing `25001`. |
| CRUD, RETURNING, DEFAULT VALUES, INSERT SELECT, MERGE | implemented; focused-tested | MERGE is ANSI-shaped and bounded to supported source/clauses. |
| JOIN, subqueries, set operations, grouping/HAVING/aggregates | implemented bounded subset; focused-tested | Full scans feed 1,024-row batches, general results spill and stream, DISTINCT uses external sorted-run deduplication, `UNION ALL` streams left then right, and the other set variants externally merge source-tagged sorted runs with SQL duplicate-count semantics. Discrete-safe hash joins materialize only the statistics-selected build side and stream the probe RowStore; bounded correlated subqueries and `LATERAL` are implemented, while `RIGHT/FULL JOIN LATERAL` return `0A000`. Partitioned hash-join/window spill paths and grouped aggregation feeding top-level windows are implemented and focused-tested. A skewed single build partition above 64 MiB still fails `54000`. Aggregates keep streaming group states. |
| Windows: ranking, LAG/LEAD, FIRST/LAST, aggregate ROWS frames | implemented; focused-tested | Grouped aggregation can feed top-level windows; named windows and `RANGE`/other unexpanded frames remain outside the bounded subset. |
| SQL types, NULL semantics, casts, DECIMAL, JSON functions | implemented; focused-tested | DECIMAL precision is capped at 28; JSON has no dedicated index. |
| PK/UNIQUE/NOT NULL/DEFAULT/CHECK/FK | implemented; focused-tested | FK immediate/commit validation supports `RESTRICT`/`NO ACTION`, `CASCADE`, and `SET NULL`, including bounded self-reference. |
| Serializable OCC and Read Committed snapshots/conflict checks | implemented; focused-tested | Cloned transactions share one snapshot lease; Serializable retains start visibility, while Read Committed advances its read watermark per statement but keeps OCC history pinned to transaction start, rejecting lost updates; no cross-database transactions. |
| Secondary index catalog, same-WAL deltas, physical index LSM, and equality DML | implemented; focused-tested and MinIO-accepted | `index_files` is optional for Manifest-v1 compatibility. Partial/expression unique definitions are durable and maintained by DML within the bounded index contract. L1 and same-WAL L0 index put/delete SSTs merge at transaction `read_sequence`, then fetch row keys through PK row SSTs for non-unique `READY` equality `SELECT`/`UPDATE`/`DELETE`; older manifests use summary fallback. Snapshot/restore/GC/admin check include files. |
| Row/statement triggers, OLD/NEW, WHEN, SET NEW, BEGIN ATOMIC, recursion 16 | implemented; focused-tested | `FOR EACH STATEMENT` executes once per statement; trigger-body `RETURNING` rows are safely discarded and do not leak into the outer result. Transition tables are not supported. |
| ANALYZE, EXPLAIN, EXPLAIN ANALYZE, persistent stats | implemented bounded cost planner; focused-tested | Row/distinct statistics choose index versus scan and hash-build side; `EXPLAIN` exposes `StreamingHashJoin` with the selected build and 64 MiB build budget. No complete cardinality model, join reordering, or columnar/SIMD execution. |
| Query memory budget, general result/ORDER BY/set spill, and physical plan labels | implemented; focused-tested | 64 MiB private 0600 spill files clean up on cancellation/error/drop; spilled results stream in 128-row protocol batches. `EXPLAIN` exposes estimates, costs, batch/memory limits, access path, `StreamingHashJoin` with selected build and budget, external sort/distinct/set operations, and streaming `UNION ALL`. |
| Resumable online index build/WAL catch-up/commit barrier | implemented; focused-tested | A regular `CREATE INDEX` completes durable `Building` → `CatchingUp` → `Ready` phases synchronously. `CREATE INDEX CONCURRENTLY` keeps DML writable during preload and uses background maintenance; the final writer-fair barrier revalidates, recovery resumes, and persisted duplicate-UNIQUE failure cleanup permits same-name retry. The configured six-hour compaction schedule is included. |
| Destructive DDL barrier and nullable online ADD COLUMN | implemented; focused-tested | Writer-fair transaction gate waits for DROP/rename DDL; catalog-only transactional DDL covers `CREATE TABLE`/`ADD COLUMN`/`CREATE VIEW`/`CREATE TRIGGER` with rollback/commit visibility, `40001` stale-catalog serialization failure, and `25001` DDL/DML mixing. `RENAME COLUMN` and `ADD UNIQUE/CHECK/FK` are supported; named FK removal is supported. `DROP COLUMN`, physical-rewrite/mixed DDL-DML, and DDL savepoints remain unsupported. |
| TCP v1 frames, Query, Prepare/Execute, Close, streaming, SQLSTATE errors | implemented; protocol/daemon tests | Custom protocol; 16 MiB cap; no PostgreSQL/MySQL compatibility. |
| TLS direct listener, Argon2id auth, generic errors, connection/auth limits | implemented; verified for recorded matrix | The existing H-012A runtime record passes valid client certificate, no certificate, wrong CA, TLS 1.2 rejection under a TLS 1.3 minimum, idle/partial-read timeout reaping, reconnect, and prepared statement 257 rejection with SQLSTATE `54000`, alongside the earlier generic-error, Cancel, limiter, and focused capacity records. Source supports `tls_client_ca`, `tls_min_version` 1.2/1.3, and bounded `client_read_timeout_seconds`; broader cipher/provider and long-stability security coverage remains pending. |
| Separate-connection cooperative Cancel | implemented; focused-tested | Token constant-time; full slow-query/slow-client runtime matrix open. |
| Readiness/fencing and Prometheus query/object/cache metrics | implemented; smoke verified | Metrics are disposable observability; the decoded row-SST cache is bounded at 512 MiB and exposes row-SST file lookup hit/miss counters; physical index SST lookups are not cached by this LRU; no long-duration monitoring gate. |
| Production container/CI/Kubernetes/runbook | implemented; bounded local/static gate | [`Dockerfile`](../../Dockerfile) defines a non-root multi-stage image using a Debian slim runtime with the daemon, CLI, and CA certificates added; `.github/workflows/ci.yml` covers fmt, Clippy, workspace tests, release build, and container identity; [`deploy/`](../../deploy/) provides one single-active replica with read-only rootfs, `/tmp` `emptyDir`, TLS/mTLS mounts, probes, resources, and termination settings; [`docs/operations.md`](../../docs/operations.md) documents deployment, snapshots, fencing, upgrade/rollback, health, and explicitly uncommitted RPO/RTO. `scripts/release-gate.sh` does not run 1 TiB or long-soak tests. |
| Deterministic fault-injection storage | implemented; verified | Test-only FS injector passes six cases; no real S3 network fault. |
| Parser/protocol fuzz | implemented selected gates; verified | [`fuzz.md`](results/fuzz.md) records the retained SQL crash replay and fresh 60-second SQL `cargo-fuzz` pass (2,333,412 executions), plus the selected `protocol_frame` 60-second `cargo-fuzz` pass (4,550,860 executions, no panic/timeout/OOM/crash artifact). Broader protocol/security fuzz and long-duration soak remain pending. |
| Group commit | implemented; focused-verified | Per-database `mpsc` coordinator uses a 2ms coalescing window and up to 64 write transactions; queue-order OCC/Serializable read-range/UNIQUE/FK final validation publishes one WAL batch with one head CAS. Read-only transactions do not write WAL. The MinIO result records 64 transactions, 6 WAL batches, max batch 25, 4 object operations per batch, and fresh B continuation. |
| Formal OLTP baseline: 10M×256×64×3×600s | verified; PASS | [`minio-oltp-formal-l0-compaction-r3.md`](results/minio-oltp-formal-l0-compaction-r3.md) records the three-round median stability guard, 10M preload, 256/257/reconnect/cleanup, and same-dataset 38s node-B point read/write/admin takeover. Aggregate p95 is approximately 246–278ms and round-1 p99 is approximately 980ms; this is capacity/stability evidence, not a customer SLO. |
| 1 TiB dataset and <=60s fresh-server takeover | P0 pending / unverified | The external gate remains open: this host had only about 329 GiB free while the standard requires at least 1.2 TiB of real object capacity. Sparse, metadata-only, or compression-based substitutes are not valid evidence. |
| Full dual-daemon network partition/stale-holder test | partially verified | [`minio-network-partition.md`](results/minio-network-partition.md) covers one real MinIO Docker storage-network partition and stale-holder writes; broader WAN/provider and multi-fault matrices remain open. |
| Full `cargo-fuzz`/security fuzz, formal saturation/performance, soak | partially verified | Selected SQL and `protocol_frame` 60-second cargo-fuzz gates, runtime limiter expiry, and formal 10M/256/64/3x600 capacity pass; broader protocol/security fuzz, 1 TiB takeover, and long-duration soak remain. |

## Explicit remaining work

The primary implementation and evidence gaps are the real 1 TiB dataset and
<=60-second takeover, long-stability/soak, broader S3 provider/WAN/multi-fault
matrices, and an approved customer latency SLO. Columnar/SIMD vectorization,
a complete cost-based optimizer, and random-access state beyond 64 MiB remain
incomplete; a skewed partition above that budget fails closed with SQLSTATE
`54000`. Unsupported SQL/DDL boundaries include `DROP COLUMN`,
physical-rewrite or mixed DDL/DML forms, DDL savepoints, and `DROP CONSTRAINT`
beyond named foreign keys; named windows and `RANGE`/other unexpanded frames
remain outside the bounded subset.
Physical secondary-index SSTs, non-unique `READY` equality `UPDATE`/`DELETE`
paths, durable partial/expression unique indexes, bounded correlated/LATERAL,
grouped/top-level windows, FK actions/self-reference, statement triggers
without transition tables, catalog-only transactional DDL, background index
completion, and six-hour compaction scheduling are implemented within the
documented boundary. The
product boundary also excludes cross-database transactions, replication,
multiple active writers, hot standby, distributed execution, and
PostgreSQL/MySQL wire compatibility.

The primary evidence gaps are the 1 TiB/60s takeover (blocked by real object
capacity: this host has only about 329 GiB free versus the standard's at least
1.2 TiB requirement), broader WAN/provider packet-loss matrices beyond the
recorded MinIO storage-network partition, broader protocol and security fuzzing,
approved customer SLO/tail-latency work, and long soak. Sparse files,
metadata-only counters, and compression are not substitutes for referenced
durable bytes. These gaps are why the state stays `in_progress`.

## Reproducibility and safety rules

Use OrbStack for the runtime gates. Inject object-store credentials,
bootstrap passwords, node IDs, and TLS material from the environment, mounted
read-only files, or an external secret manager. Never commit or print them.
Preserve the existing result records and do not treat a parser/unit/FS result
as a substitute for a real S3/MinIO process or fault test.
