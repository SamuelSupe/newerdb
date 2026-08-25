# Orchestration and integration policy

This workflow coordinates a stateless, single-active database. `state.json` is
the status authority; this document defines handoffs and evidence rules, not
completion by documentation.

## Scope and source of truth

The production durable authority is one S3-compatible bucket/root through
OpenDAL `0.58.2`. FS is allowed only for development and deterministic fault
tests and never proves distributed fencing. Local memory, cache, spill, and
scratch files are disposable. No packet may introduce a local durable fallback,
second WAL, hidden identity file, or plaintext secret.

The current source implements a broad but bounded SQL/TCP/engine slice. It must
not be described as complete ANSI, PostgreSQL/MySQL compatible, columnar/SIMD,
fully cost-optimized, disk-partitioned for every random-access operator, or
production-ready. The L0 overlay plus promoted L1-L4 stable path has immutable
physical index SSTs and complete-equality `READY` secondary-index row-key lookup
for non-unique `SELECT`/`UPDATE`/`DELETE`; older manifests use summary fallback.
Full scans feed 1,024-row batches; general materialization, `ORDER BY`,
`DISTINCT`, and multiplicity-sensitive set operations spill at 64 MiB;
`UNION ALL` streams left then right. Operators that still require random access
fail closed at their state budget. A regular `CREATE INDEX` is synchronous and
durable; `CREATE INDEX CONCURRENTLY` and the configured six-hour compaction
schedule use background maintenance with durable, recoverable phases.

## Dependency and ownership order

```text
M0 durable format/protocol/fault contract
 ├── WP-001 OpenDAL/object/snapshot/GC ──┐
 └── WP-003 SQL lexer/parser/AST          ├── WP-004 engine/MVCC ──┐
                                         └── WP-002 lease/WAL    ├── WP-005 TCP/daemon
                                                                   └── WP-006 evidence/gates
```

`newerdb-storage` is the only crate that constructs OpenDAL operators.
`newerdb-engine` consumes a storage handle and owns commit/recovery policy.
`newerdb-sql` knows no object keys or transport. `newerdb-protocol` owns the
wire codec. `newerdbd` owns listener/TLS/readiness/metrics/renewal. `newerdb`
owns client/admin wiring.

## Active role and commit handoff

All candidates use the same bucket/prefix and externally injected credentials.

1. Read `_system/lease/current` and its ETag. The first candidate creates it
   with `if-none-match: *`; unexpired leases conflict even for the same holder
   ID. Only renewal with the current holder ETag extends it. After expiry plus
   skew, takeover uses `if-match` and increments the epoch.
2. The daemon defaults to a random `node-<hex>` holder. An explicit
   `NEWERDB_NODE_ID` must not be reused by a live candidate.
3. A holder must retain the five-second safety margin after the five-second
   skew allowance before beginning a commit. Renewal loss clears the token,
   fences the engine, sets health `Fenced`, and makes `/readyz` return 503.
4. Startup CAS-fences `_system/head` and every database head to the new epoch,
   preserving sequence and reachable pointers.
5. A commit reads head+ETag, verifies next sequence/previous pointer/epoch,
   writes the immutable WAL batch with create-if-absent, and then replaces the
   head with `if-match`. A failed CAS leaves an orphan WAL; it is not applied.

Current timing constants: TTL 30s, renewal 10s, safety 5s, clock skew 5s.
Each database has an `mpsc` commit coordinator with a 2ms coalescing window
and a maximum of 64 write transactions per batch. It validates queued
transactions in order, including Serializable read ranges and final
`UNIQUE`/foreign-key checks, then writes one immutable WAL batch and performs
one database-head CAS. Read-only transactions do not write WAL. The four
process-local Prometheus metrics are `newerdb_wal_batches_total`,
`newerdb_wal_transactions_total`, `newerdb_group_commit_batches_total`, and
the `newerdb_group_commit_max_transactions` gauge.

The engine now serializes lease-sensitive operations with a `lease_operation`
read/write guard. Commit/checkpoint publication holds a read guard; renewal
and fencing hold the write guard; checkpoint activation re-reads the latest
lease token before activating a manifest. Focused regression coverage passed
with four workers/24 transactions, two readers, 24 renewals, and a large-SST
checkpoint alongside 32 renewals, followed by fresh recovery. This closes the
in-process race tested by those cases, not an external network partition.

## Object and recovery order

```text
_system/instance
_system/head
_system/lease/current
_system/wal/<epoch:020>/<sequence:020>
_system/manifests/<manifest_id>
_system/sst/<file_id>
_system/snapshots/<snapshot_id>
databases/<id>/head
databases/<id>/wal/<epoch:020>/<sequence:020>
databases/<id>/manifests/<manifest_id>
databases/<id>/sst/<file_id>
```

The v1 `NDBOBJ01` envelope records format, object kind, compression flag,
lengths, and CRC32C. WAL/SST use zstd. Immutable pointers carry SHA-256 over
complete envelope bytes. Startup must proceed in this order:

1. build OpenDAL and validate required capability flags;
2. run the S3 semantic probe for read/range/list/delete/ETag-CAS;
3. load the instance descriptor and system catalog;
4. acquire a fresh epoch and fence system/database heads;
5. validate active manifests and issue bounded concurrent STAT requests only
   for Manifest-referenced SST objects; restore checkpoint metadata and replay
   only the post-manifest system/database WAL tails;
6. build empty local caches, start renewal, bind TCP, and report `Ready`.

Point PK reads filter manifest files by min/max key and validate Bloom filters
after loading candidates. An initial/full checkpoint writes L1 row/index SSTs;
ordinary checkpoints append L0 changed rows/tombstones and same-WAL index
put/delete entries while retaining the L1 baseline. Manifest v1's optional
`serde(default)` `index_files` list records immutable physical index SSTs. A
complete equality key on a non-unique `READY` secondary index merges that index
LSM at the transaction `read_sequence`, obtains row keys, and then fetches row
SSTs by primary key for physical `SELECT`/`UPDATE`/`DELETE`. Older manifests
without `index_files` use the summary fallback; composite indexes require
equality for every indexed column. Snapshot/restore, GC, and `admin check`
include physical index SSTs. All L0 files are an overlay (newest key wins),
and summary fallback can prune stable candidates. Eight L0 files trigger
incremental L0 compaction that retains stable L1+ baselines and rewrites only
L0 row/index deltas, while `admin compact` promotes L1/L2/L3/L4 (capped at L4)
before GC. Full scans load additional blocks on demand into 1,024-row execution
batches. Decoded row-SST blocks use a real 512 MiB LRU charged by decoded
payload bytes, with hit/miss metrics for each row-SST file lookup; physical
index SST lookups are not in this LRU. Persisted exact table row counts let a
stable `COUNT(*)` answer from metadata without loading 10M row SSTs.
WAL updates/deletes after a checkpoint remain as
runtime deltas and SST tombstones and override the checkpoint baseline. A
per-database checkpoint-load pin covers complete lazy-table preload for
multi-table SELECT and UNIQUE/FK write dependencies through MVCC snapshot
registration; Serializable read-range recording remains conservatively
full-table. Checkpoint-covered runtime versions evict only when no snapshot is
active; active snapshots defer eviction, and authenticated TCP disconnect
cleanup releases the session snapshot and triggers idle eviction.

The system catalog follows the same durable boundary: `checkpoint_all` writes
`_system/sst/<file_id>` and a system Manifest, then fresh recovery replays only
the catalog WAL tail after that checkpoint. Missing or corrupt system catalog
SSTs fail closed. System Manifest/SST references are included in snapshot
reachability and are preserved by GC while reachable.

## Snapshot and GC policy

Instance snapshots are written under `_system/snapshots/<id>`. A snapshot pins
the instance descriptor, exact system/database heads, and every reachable
WAL/manifest/SST reference. Create reads/checksums Manifest/WAL objects and
stats each SST for existence/size while preserving the committed Manifest
checksum/size; it does not download every SST to recompute checksums. Restore
must target an entirely empty prefix; it reads and verifies each copied
object's checksum/size, restores heads, and seeds an expired lease so a new
holder must acquire an epoch. It never overwrites a live root.

GC marks current and snapshot-reachable graphs, applies an object-store last-
modified grace period, re-marks, then deletes only managed immutable objects
still unreachable. There is no local mark file. `snapshot prune` applies the
explicit count/age retention union; expired markers stop pinning their graph.

## SQL/transaction handoff

The accepted source/test boundary includes custom SQL parsing, multi-database
catalogs, tables/views/indexes/triggers/users/roles, CRUD/RETURNING,
`INSERT ... SELECT`, ANSI-shaped `MERGE`, joins, bounded correlated
`IN`/`EXISTS`/scalar subqueries, `CROSS`/`INNER`/`LEFT LATERAL`, sets,
grouping/aggregates/HAVING, grouped+window evaluation, supported windows, JSON
functions, bounded DECIMAL, PK/UNIQUE/NOT NULL/DEFAULT/CHECK/FK,
Serializable/Read Committed OCC, savepoints, `ANALYZE`, `EXPLAIN`, and
`EXPLAIN ANALYZE`. `RIGHT/FULL JOIN LATERAL` return `0A000`. `USING`/`NATURAL`
joins hash-build the actual smaller side only for discrete-safe types and stream
the probe RowStore; DECIMAL/float/JSON use nested loops. Full scans feed
1,024-row batches; general
materialization, ORDER BY, DISTINCT, and multiplicity-sensitive set operations
spill at 64 MiB through private `create_new`/`0600` files with
cancellation/error/drop cleanup; `UNION ALL` streams left then right.
Aggregation streams per-group state, window keys are evaluated once per row,
and remaining random-access operators fail `54000` beyond their state budget. Persisted statistics choose
index versus scan and the smaller hash-build side. `EXPLAIN` exposes estimates,
costs, batch/memory limits, selected access/join/sort paths,
`StreamingHashJoin` with its selected build and memory budget, external set
operations, and streaming `UNION ALL`.

Active snapshots share one lease across cloned transactions. Serializable keeps
start-sequence visibility; Read Committed advances its read watermark per
statement while OCC history remains pinned to transaction start, so a refreshed
reader still rejects a lost update. Destructive DROP and table RENAME DDL use a
writer-fair transaction gate and wait for active transactions; nullable ADD
COLUMN remains online, and DROP clears local runtime/lazy state. Catalog-only
transactional DDL covers `CREATE TABLE`, `ADD COLUMN`, `CREATE VIEW`, and
`CREATE TRIGGER` with rollback/commit visibility, stale-catalog `40001`, and
DDL/DML mixing `25001`. A regular `CREATE INDEX` persists `Building` →
`CatchingUp` → `Ready` synchronously; `CREATE INDEX CONCURRENTLY` keeps DML
writable during preload and uses background maintenance, with a final
writer-fair barrier, recovery, and duplicate-UNIQUE failure cleanup. `DROP COLUMN`,
physical-rewrite/mixed DDL-DML forms, and DDL savepoints remain unsupported.

The handoff must preserve these other explicit boundaries: broad cost-based
planning, general spill beyond the bounded paths, true batch/vectorization,
transition tables, cross-database transactions, and full ANSI conformance are
not implied by parser AST variants. Bounded correlated subqueries,
`CROSS`/`INNER`/`LEFT LATERAL`, grouped+window combinations, and
self-referential/cascading FK actions are implemented within the documented
boundary; `RIGHT/FULL JOIN LATERAL` remain unsupported.

## Protocol/daemon handoff

The custom protocol is v1 with `u32 length + u8 version + u8 type + u16 flags +
u64 request_id`, a 16 MiB cap, Query/Prepare/Execute/Close, Ping/Pong,
streamed rows, SQLSTATE errors, and a separate-connection Cancel carrying a
constant-time session token. TLS is direct on the listener; remote plaintext
is rejected unless explicitly enabled. Passwords are Argon2id hashes in the
object-store catalog and inputs are environment/secret-manager only.

Daemon limits are 1..256 connections (default 256), 10-second handshakes,
30-second writes, and a bounded in-memory auth limiter (five failures per
IP/user per minute, one-minute block, 4096 identities, fail closed at
capacity). Health is one-hot across `alive`, `recovering`, `leaseholder`,
`ready`, and `fenced`. Prometheus also exposes query/error/commit/fencing,
duration histogram, object operation/bytes, and cache hit/miss counters.

## Evidence handoff policy

Each result must identify date/environment/backend/root/process count, fault or
restart point, and observed outcome. Source tests, a running daemon, a parser
round trip, and a storage FS injector are not interchangeable evidence.

Current records:

- [`results/minio-single-active.md`](results/minio-single-active.md): real
  OrbStack MinIO capability/runtime probe, node A/B lease handoff, empty-local
  fresh B recovery, continued write, and cleanup passed.
- [`results/minio-compact.md`](results/minio-compact.md): active-lease compact
  failed closed; post-expiry checkpoint created manifest/SST and fresh B
  recovered all rows.
- [`results/minio-snapshot-restore.md`](results/minio-snapshot-restore.md):
  focused live MinIO snapshot create/list/prune/restore passed with a fresh
  read-only-rootfs target, continued writes, source/target isolation, admin
  checks, and complete resource cleanup.
- [`results/fault-injection.md`](results/fault-injection.md): deterministic
  WAL/head/renewal/manifest/GC/response cut points passed on the test-only FS
  injector; real S3 packet loss and partitions remain unverified.
- [`results/tls-security.md`](results/tls-security.md): real TLS/auth/limiter
  matrix passed for custom CA/name, wrong trust/name, downgrade, generic auth,
  and fifth-failure blocking.
- [`results/security-runtime.md`](results/security-runtime.md): integrated
  TLS/MinIO invalid/oversized/partial frames, independent Cancel, limiter block,
  and 65-second expiry/unblock passed; mTLS/cipher matrix remains open.
- [`results/minio-saturation-smoke.md`](results/minio-saturation-smoke.md):
  focused 100k/256-session/64-active/60s capacity, connection 257 rejection,
  zero unrecovered/protocol errors, gauge release, reconnect, and cleanup passed;
  the formal 10M x 3 x 600s performance result is recorded below.
- [`results/minio-oltp-formal-l0-compaction-r3.md`](results/minio-oltp-formal-l0-compaction-r3.md):
  **PASS** for 10M rows, 256 authenticated connections, 64 active workers, and
  three 600-second rounds. TPS/p95 were `394.971/277817us`,
  `400.508/256800us`, and `400.808/245787us`; all rounds had zero unrecovered
  and protocol errors and passed the three-round median 15% guard. Preload was
  `881441ms`, peak RSS `8116436 KiB`, durable bytes `1252440087`, and the same
  10M dataset recovered on node B in `38s` with point read/write and `admin`
  checks. Connection 257 rejection, release/reconnect, and cleanup passed.
  The implementation fix changed automatic full-table compaction to incremental
  L0 compaction and persisted exact row counts for the `COUNT(*)` fast path.
  Aggregate p95 remains about `246–278ms` and round-1 p99 about `980ms`, so
  customer SLO/tail-latency optimization remains open; this result does not
  close the 1 TiB gate.
- [`results/oltp-smoke.md`](results/oltp-smoke.md): real 2k/4/2/5s OLTP smoke
  passed with object operation/byte metric deltas; cache counters were zero
  because no checkpoint ran; the formal 10M/256/64/three-round result is
  recorded above, while the 1 TiB/60s gate remains open.
- [`results/group-commit-minio.md`](results/group-commit-minio.md): focused
  OrbStack MinIO group-commit/takeover run passed with 64 write transactions,
  6 WAL batches, maximum batch size 25, 4 object operations per batch, and a
  fresh node B recovering all 64 transactions before continuing to write. A
  first transient network failure led the acceptance script to add fast
  container-exit diagnostics; the independent final rerun passed. This focused
  result does not itself establish the formal capacity gate.
- [`results/p1-p2-functional-completeness.md`](results/p1-p2-functional-completeness.md):
  records the bounded H-013 surface: correlated `IN`/`EXISTS`/scalar
  subqueries, `CROSS`/`INNER`/`LEFT LATERAL`, grouped+window evaluation, FK
  `RESTRICT`/`NO ACTION`/`CASCADE`/`SET NULL` including self-reference,
  row/statement triggers without transition tables, catalog-only transactional
  DDL, synchronous regular indexes, and background `CREATE INDEX CONCURRENTLY`
  completion. Unsupported boundaries remain explicit in the companion result.
- The current isolated OrbStack `rust:1.97.1-bookworm` workspace gate passes
  215 tests with 0 failures and 1 ignored test; strict all-target Clippy and
  rustfmt pass. Focused breakdown includes `durable_recovery` 34, `storage`
  17, `engine_behavior` 87, and the H-012/H-013 partitioned JOIN/window,
  RowStore replay, functional-completeness, and independent-memory-backend
  regressions.
  These focused counts do not close the
  formal scale, broader WAN/provider partition, fuzz, or soak gates; the
  expanded physical-index MinIO handoff and one real MinIO partition are
  recorded in the acceptance results.
- Focused deterministic fuzz-like tests pass for 128 protocol frames and 256
  generated SQL inputs without panics. The selected SQL and `protocol_frame`
  60-second cargo-fuzz gates also pass; the 1 TiB gate, broader
  protocol/security fuzz, and soak evidence remain open.

The workflow stays `in_progress` until the remaining implementation and
evidence gates in [`plan.md`](plan.md) and [`final-report.md`](final-report.md)
are actually closed.

## Active hardening orchestration

Goal: complete the selected retention/compaction, bounded query execution, and
SQL fuzz work without weakening object-store durability or transaction
correctness.

Success criteria:

1. H-005: reproduce the retained parser artifact without panic and pass a fresh
   60-second SQL `cargo-fuzz` run in OrbStack.
2. H-003: make snapshot retention an explicit policy, remove expired snapshot
   pins before GC, and support deterministic multi-level compaction/recovery
   while keeping old Manifest v1 objects readable.
3. H-004: introduce bounded row batches, spill-backed general materialization,
   aggregation and window execution, and statistics-backed physical choices
   visible through `EXPLAIN`.

Sequence: H-005 validation runs first. H-003 implementation and focused
storage/engine validation follows. H-004 integrates only after the durable
format/read-path invariants remain green. The final gate is the full OrbStack
workspace test, strict all-target Clippy, rustfmt, and focused spill/retention
recovery evidence.

Risk controls: no destructive bucket operation, format-version bump, external
deployment, or Git publication is authorized. Test credentials and fuzz
artifacts stay ephemeral or inside their existing dedicated directories.

## H-006 live snapshot packet — complete

The completed acceptance packet owns only a disposable MinIO network, volume,
unique source/restore prefixes, and its dedicated script/result paths. It must
exercise the current binaries end to end: initialize, write/checkpoint, create
at least two snapshots, prune deterministically, restore the retained snapshot
into an empty prefix, recover through a fresh daemon with a read-only root
filesystem, verify and extend the restored rows, run `admin check`, and prove
container/network/volume cleanup. [`results/minio-snapshot-restore.md`](results/minio-snapshot-restore.md)
records every assertion as PASS with redacted credentials. This focused run is
not the 1 TiB/60s recovery gate.

## H-009 spill-backed set operations

The completed packet replaces the materialize-both-sides set-operation boundary.
`UNION ALL` streams left then right through the existing row-store builder.
Every distinct or multiplicity-sensitive variant writes private source-tagged
sorted runs, merges equal keys with left/right counts, streams output through
the spill-backed row store, checks cancellation during input and merge, and
relies on scoped spill ownership for error/drop cleanup. It does not change SQL
type compatibility, row equality, durable formats, or unordered-result ordering
guarantees.

## H-010 streaming hash-join probe

The completed packet corrects the remaining materialize-both-sides behavior in the
statistics-selected hash path. Only the selected build side may become a
bounded in-memory hash table; the other RowStore is consumed in 1,024-row
batches even when it already spilled. Inner and outer duplicate/NULL behavior,
selected build-side ordering, cancellation, and spill-backed output remain
unchanged. This packet does not add hash support for DECIMAL, floating point,
JSON, arbitrary `ON` predicates, or an unbounded/skew-proof disk-partitioned
build side.

## H-011 formal capacity, latency, and takeover gate

Goal: close the production-release scale evidence gap without treating the
100k saturation smoke or synthetic filesystem metadata as production proof.

The 10M capacity/stability and same-dataset takeover subgate is now **PASS** in
[`results/minio-oltp-formal-l0-compaction-r3.md`](results/minio-oltp-formal-l0-compaction-r3.md).
The external 1 TiB/60s gate remains P0 pending: this host has only about 329 GiB
free while the standard requires at least 1.2 TiB of real object capacity.
Sparse files, metadata-only counters, and compression are not substitutes for
referenced durable bytes.

Success criteria:

1. Run a release-profile MinIO workload with 10,000,000 verified rows, 256
   authenticated connections, 64 active workers, and three consecutive
   600-second rounds. Every round must have zero unrecovered and protocol
   errors; report TPS and p50/p95/p99 separately for reads and writes, object
   operations, WAL grouping, CPU, RSS, and durable bytes.
2. Use the median of the three completed rounds as the within-run reference.
   Every round must remain within the directional 15% guard: TPS must be at
   least median TPS × 0.85 and p95 latency must be at most median p95 × 1.15.
   This stability guard is not a customer SLO; an explicit production
   latency/capacity promise still requires an approved SLO.
3. Demonstrate a verifiable 1 TiB logical durable dataset whose manifests and
   referenced objects are checked from a fresh process. Stop the active node,
   remove its disposable local state, acquire a newer fencing epoch, recover,
   pass readiness and a representative point read/write, and measure no more
   than 60 seconds from replacement-node start to readiness.
4. Preserve raw JSON/TSV/Prometheus/resource samples and a human-readable
   result. A resource-limited or failed run remains a failure/blocker with the
   exact limiting phase; it must not be rewritten as PASS.

Execution order: profile and remove confirmed serialization bottlenecks on the
existing 100k/256/64 case, add a single reproducible formal-scale driver, run a
bounded qualification step, then run the full 10M/3x600 gate. The 1 TiB gate
runs only where object-store capacity is at least the intended durable size
plus safety headroom; sparse files, metadata-only counters, and compression
claims are not substitutes for referenced durable bytes.

Risk controls: all runtime resources use unique disposable MinIO roots,
networks, containers, and volumes. Credentials remain ephemeral. The driver
must preflight CPU, memory, and free capacity and fail before allocation when
the configured safety margin is unavailable. No external deployment, remote
publication, or deletion outside the owned run resources is authorized.

## H-012 P1 production-hardening batch

Goal: close the actionable P1 gaps without changing the approved single-active,
custom-protocol, object-store-authority product boundary.

Success criteria:

1. A non-loopback TLS listener can require a client certificate from a
   configured CA, can enforce TLS 1.3 only, and bounds incomplete or idle
   protocol reads so slow clients cannot hold a connection slot forever.
2. Query operators that currently fail solely because a hash-build or window
   state crosses the private-memory budget gain a bounded spill/partition path,
   while cancellation, NULL/duplicate semantics, and private-file cleanup stay
   intact. If a boundary remains, the error and plan must identify it exactly.
3. The repository contains reproducible release-image, CI, deployment,
   configuration, upgrade/rollback, health, and operational-check artifacts.
   No credential or environment-specific endpoint is embedded.
4. README, architecture, workflow state, and packet records describe the same
   current settings and evidence. Focused gates, the full workspace gate,
   Clippy, rustfmt, and applicable runtime acceptance run in OrbStack.

Work packets:

- H-012A owns `newerdbd` listener security and protocol resource limits.
- H-012B owns query-state spill/partition execution and its physical-plan
  boundary.
- H-012C owns release/deployment/upgrade artifacts and documentation sync.
- H-012V owns independent OrbStack verification and evidence review.

Integration policy: preserve durable formats, SQL/MVCC semantics, the custom
wire protocol, and single-active fencing. Do not claim replication, hot standby,
cross-database transactions, PostgreSQL/MySQL compatibility, or the external
1 TiB gate. Runtime and documentation evidence must distinguish implemented,
focused-tested, and production-verified states.

## H-013 P1/P2 functional-completeness batch

Goal: close the actionable P1/P2 feature gaps identified after H-012 while
preserving the approved single-active, object-store-authority product boundary.

Success criteria:

1. SQL and DDL forms already represented by the parser do not stop at an
   engine-level placeholder: transactional catalog changes, supported ALTER
   TABLE actions, UPDATE FROM, DELETE USING, and bounded correlated/LATERAL
   evaluation have explicit atomicity and ambiguity semantics.
2. Secondary indexes accept bounded partial and expression definitions with
   durable recovery and DML maintenance; foreign-key actions and self-reference
   preserve statement atomicity; trigger and grant surfaces either execute or
   expose a narrower documented product boundary.
3. Online index and compaction work can be scheduled outside the requesting
   session without weakening lease fencing, crash recovery, or single-active
   ownership. Maintenance remains observable and bounded.
4. Focused behavior tests, the full workspace gate, strict Clippy, rustfmt, and
   applicable runtime acceptance pass in OrbStack. Product documents and this
   workflow report only evidence produced by those gates.

Work packets:

- H-013A owns SQL/DDL execution semantics in `newerdb-engine` and only the AST
  changes required to expose those semantics.
- H-013B owns index, foreign-key, trigger, and authorization completion without
  changing durable authority or cross-database boundaries.
- H-013C owns asynchronous maintenance scheduling and daemon lifecycle wiring.
- H-013V owns Luna MAX OrbStack verification, regression triage, and evidence.
- H-013D owns Luna MAX documentation and workflow-state synchronization after
  verification is final.

Integration policy: prefer explicit bounded semantics over compatibility
claims. No packet may introduce cross-database transactions, replication,
PostgreSQL/MySQL wire compatibility, unbounded in-memory state, or a local
durable fallback. Existing dirty-worktree changes belong to the active product
work and must not be reverted.
