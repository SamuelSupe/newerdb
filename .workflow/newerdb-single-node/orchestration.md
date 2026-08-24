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
fail closed at their state budget. The online index surface is a synchronous,
durable, recoverable command phase rather than a background task.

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
Each database has an `mpsc` commit coordinator with a 250us coalescing window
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
and summary fallback can prune stable candidates. Eight L0 files trigger a full
stable rewrite, and `admin compact` promotes L1/L2/L3/L4 (capped at L4) before
GC. Full scans load additional blocks on demand into 1,024-row execution
batches. Decoded row-SST blocks
use a real 64 MiB LRU charged by decoded payload bytes, with hit/miss metrics
for each row-SST file lookup; physical index SST lookups are not in this LRU.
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
`INSERT ... SELECT`, ANSI-shaped `MERGE`, joins, non-correlated subqueries,
sets, grouping/aggregates/HAVING, supported windows, JSON functions, bounded
DECIMAL, PK/UNIQUE/NOT NULL/DEFAULT/CHECK/FK, Serializable/Read Committed OCC,
savepoints, `ANALYZE`, `EXPLAIN`, and `EXPLAIN ANALYZE`. `USING`/`NATURAL`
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
COLUMN remains online, and DROP clears local runtime/lazy state. A synchronous
`CREATE INDEX` persists `Building` → `CatchingUp` → `Ready`; DML continues
during preload, the final writer-fair barrier revalidates, recovery resumes, and
duplicate-UNIQUE failure cleanup permits same-name retry. This is not an
asynchronous background task. Transactional DDL remains unsupported.

The handoff must preserve these other explicit boundaries: correlated/LATERAL
subqueries, grouped+window combinations, broad cost-based planning, general
spill beyond ORDER BY, true batch/vectorization, self-referential/cascading
FKs, cross-database transactions, and full ANSI conformance are not implied by
parser AST variants.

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
  formal 10M x 3 x 600s performance remains open.
- [`results/oltp-smoke.md`](results/oltp-smoke.md): real 2k/4/2/5s OLTP smoke
  passed with object operation/byte metric deltas; cache counters were zero
  because no checkpoint ran; formal 10M/256/64/three-round scale and 1 TiB/60s
  gates remain open.
- [`results/group-commit-minio.md`](results/group-commit-minio.md): focused
  OrbStack MinIO group-commit/takeover run passed with 64 write transactions,
  6 WAL batches, maximum batch size 25, 4 object operations per batch, and a
  fresh node B recovering all 64 transactions before continuing to write. A
  first transient network failure led the acceptance script to add fast
  container-exit diagnostics; the independent final rerun passed. This does
  not close the formal 10M-row baseline.
- The full isolated OrbStack workspace gate passes 188 tests with 0 failures
  and 1 ignored test; strict all-target Clippy and rustfmt pass. Focused
  breakdown: `durable_recovery` 29, `storage` 15, `engine_behavior` 73, and
  five ORDER BY, two DISTINCT, three set-operation spill/streaming tests, and
  three streaming hash-probe tests.
  These focused counts do not close the
  formal scale, broader WAN/provider partition, fuzz, or soak gates; the
  expanded physical-index MinIO handoff and one real MinIO partition are
  recorded in the acceptance results.
- Focused deterministic fuzz-like tests pass for 128 protocol frames and 256
  generated SQL inputs without panics. They are not `cargo-fuzz`; full fuzz,
  formal performance, broader protocol/security fuzz, and soak evidence remains open.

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
