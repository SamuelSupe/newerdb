# NewerDB single-active workflow

Status: `in_progress`. The repository contains a substantial, source-backed
single-active Rust OLTP slice and multiple focused/runtime gates. This workflow
is not a claim of complete ANSI SQL, an arbitrary-depth LSM, or production
readiness.

## Objective and invariants

Build a single active server whose durable authority is an S3-compatible
bucket/prefix accessed through OpenDAL `0.58.2`. The server may be destroyed at
any time. A replacement starts with empty local state and uses only the same
object-store address/root, externally injected credentials, and externally
provided TLS material.

The non-negotiable invariants are:

1. No local database, durable WAL, manifest, SST, snapshot, lease, user store,
   or permission file is a recovery source. FS is development/test only.
2. Production storage must pass OpenDAL capability validation and a transient
   read/range/list/delete/conditional-CAS semantic probe.
3. A valid lease token and fencing epoch are required for readiness and writes.
   Lease TTL is 30 seconds, renewal cadence 10 seconds, safety margin 5
   seconds, and clock-skew allowance 5 seconds.
4. Immutable WAL is uploaded before the database head is ETag-CAS replaced.
   Only the successful head CAS acknowledges commit; an orphan WAL is not
   visible.
5. Recovery follows system/database heads, validates object identity/checksum/
   epoch/sequence/previous links, restores checkpoint metadata, and replays a
   bounded WAL tail. Conflicts fail closed.

## Durable layout and recovery

```text
_system/instance
_system/head
_system/lease/current
_system/wal/<epoch:020>/<sequence:020>
_system/manifests/<manifest_id>
_system/sst/<file_id>
_system/snapshots/<snapshot_id>
databases/<database_id>/head
databases/<database_id>/wal/<epoch:020>/<sequence:020>
databases/<database_id>/manifests/<manifest_id>
databases/<database_id>/sst/<file_id>
```

The v1 `NDBOBJ01` envelope is immutable, 32 bytes of little-endian metadata
plus CRC32C payload validation; WAL/SST payloads use zstd and pointers use
SHA-256 over complete envelope bytes. Startup runs capability/probe checks,
loads the immutable instance descriptor, acquires and fences a fresh epoch,
recovers the catalog, validates each active manifest, replays post-checkpoint
WAL, builds empty local caches, and only then binds the listener.

Checkpoints run every 60 seconds or at a 256 MiB estimated WAL tail. An initial
checkpoint writes approximately 4 MiB level-1 (L1) JSON-SST blocks; later full
rewrites promote through L2/L3/L4. An ordinary checkpoint retains the stable
baseline and appends level-0 (L0)
changed rows and tombstones. Manifest files carry min/max keys, checksums, row
counts (including tombstones), and seven-hash Bloom filters. Manifest v1 adds
the optional `serde(default)` `index_files` list for immutable physical
secondary-index SSTs: full/compact checkpoints write stable index baselines, while
ordinary checkpoints append L0 index put/delete entries from the same WAL
transaction. The query path merges index SSTs at the transaction
`read_sequence`, obtains row keys, and then loads row SSTs by primary key;
non-unique `READY` indexes support physical equality `SELECT`/`UPDATE`/`DELETE`.
Older manifests without `index_files` use the summary fallback, and
snapshot/restore, GC, and `admin check` include index SSTs. Optional
Manifest-v1-compatible per-index/per-SST min/max and Bloom summaries still
prune stable table SSTs in that fallback path. L0 files are always read as an
overlay; eight L0 files trigger a full stable rewrite on the next checkpoint,
and `admin compact` calls `compact_all` to promote the stable level before GC.
Point primary-key reads filter candidate blocks by key range. Fresh recovery
validates only Manifest-referenced row and index SST objects with bounded
concurrent `stat` calls (64 workers); it does not recursively list or download
the whole SST prefix. Scans load blocks on demand. Decoded row-SST blocks use a
64 MiB LRU charged by decoded payload bytes, with real hit/miss metrics for
row-SST file lookups; physical index SST lookups are not in this LRU.
Checkpoints install lazy manifests; checkpoint-
covered runtime versions evict only when no snapshot is active, eviction is
deferred under active snapshots, and post-checkpoint WAL updates/tombstones
remain as runtime deltas and survive reload. A per-database checkpoint-load pin
covers complete lazy-table preload for multi-table SELECT and UNIQUE/FK write
dependencies through MVCC snapshot registration; Serializable read-range
tracking remains full-table. The system catalog has the same checkpoint
boundary: `_system/sst/<file_id>` is anchored by a system Manifest, the tail
system WAL is replayed after it, and a missing/corrupt catalog SST fails
closed. System Manifest/SST references are included in snapshot reachability and
GC. Snapshot graphs pin exact heads and reachable WAL/Manifest/SST objects and
restore only into an empty target prefix. GC performs two object-store marks
with a grace period.

## Status matrix

`implemented` means the current source supports the contract; `verified` means
the named focused/runtime evidence exists; `partial` means a bounded subset or
known limitation; `not implemented` means the source deliberately rejects or
does not provide the capability.

| Plan area | Status | Current evidence/boundary |
| --- | --- | --- |
| Stateless object authority and FS/S3 separation | implemented; verified | Source contract plus real MinIO handoff and compact runs; FS is only deterministic test/dev. |
| OpenDAL 0.58.2 capabilities and runtime semantics | implemented; verified | Capability checks, transient probe, and bounded temporary-error retries; recorded by the handoff and live snapshot/restore runs. |
| Immutable envelope/WAL/Manifest/SST checksums and zstd | implemented; verified | Storage tests and fault matrix; no alternate durable format. |
| Lease, fencing epochs, head ETag CAS, WAL-before-head | implemented; verified | Basic handoff, deterministic cut-point/lease-operation matrices, and real MinIO storage-network partition: A fences/503/57P03, B alone reaches epoch 2, stale A remains fenced after reconnect, and head ETag CAS changes. Broader WAN/provider partition matrices remain open. |
| Fresh-server recovery from empty local state | implemented; focused-tested | MinIO handoff and compact records recover after deleting container/scratch; startup validates only Manifest-referenced objects with bounded concurrent STAT and replays system/database WAL tails without downloading all SSTs. |
| Manifest metadata, physical index SSTs, lazy row/index loading, and bounded row-SST cache | implemented; verified by focused engine coverage | Manifest-v1-compatible `serde(default)` `index_files` stores immutable physical index SSTs. Stable checkpoints write row/index baselines; ordinary checkpoints append same-WAL index put/delete L0 entries. Index LSM merge at transaction `read_sequence` yields row keys for physical non-unique `READY` equality `SELECT`/`UPDATE`/`DELETE`; older manifests fall back to summary-based table SST reads. Snapshot/restore/GC/admin check include index SSTs. PK candidate filtering, 64 MiB decoded row-SST LRU, and row-SST hit/miss counters are source-backed; physical index SST lookups are not cached by this LRU; no 1 TiB proof. Full scans feed bounded query batches. |
| L0 plus promoted L1-L4 physical compaction | implemented; focused-tested | Initial checkpoints write L1, ordinary checkpoints append L0 rows/tombstones and index entries, full rewrites promote row/index SSTs together through L4, validation/read/recovery accept every stable level, and Manifest v1 stays compatible; scale proof remains open. |
| Instance snapshot graph/create/list/prune and empty-prefix restore | implemented; verified for focused real-MinIO path | [`minio-snapshot-restore.md`](results/minio-snapshot-restore.md) creates two snapshots, verifies marker removal under count/age prune, restores the retained graph to an empty prefix, recovers through a fresh read-only-rootfs target, continues writing, proves source/target isolation, runs both admin checks, and cleans up. No 1 TiB/60s proof. |
| Two-mark grace-period GC | implemented; verified | Fault matrix and compact run; current/retained-snapshot reachability includes system catalog Manifest/SST and pruned graphs become collectible. |
| Handwritten ANSI-shaped SQL parser/AST | implemented; focused parser tests | Syntax breadth is larger than execution; no ANSI conformance certification. |
| Multi-db/schema/tables/views/information schema | implemented; focused engine tests | Catalog is WAL-durable; catalog DDL remains non-transactional. |
| CRUD, RETURNING, INSERT SELECT, MERGE | implemented; focused engine tests | MERGE is ANSI-shaped with table/VALUES source and bounded clauses. |
| Joins, subqueries, sets, grouping, aggregates, windows | implemented bounded subset; focused engine tests | 1,024-row scan/filter/projection batches and general result spill use a 64 MiB budget; DISTINCT uses external sorted-run deduplication, `UNION ALL` streams left then right, and the other set variants externally merge source-tagged sorted runs with duplicate-count semantics. Discrete-safe hash joins materialize only the statistics-selected build side and stream the probe RowStore; aggregation streams per-group state and windows cache partition/order expressions. Oversized hash-build/window state returns `54000`; disk-partitioned build/window state, correlated/LATERAL, and grouped+window remain unsupported. |
| Types, casts, NULL/DECIMAL/JSON functions | implemented; focused engine tests | DECIMAL precision capped at 28; JSON has no dedicated index. |
| PK/UNIQUE/NOT NULL/DEFAULT/CHECK/FK | implemented; focused engine tests | FK is immediate/commit-checked with RESTRICT only; no self-reference/cascade. |
| MVCC Serializable/Read Committed OCC | implemented; focused engine tests | Cloned transactions share one snapshot lease; Serializable retains start visibility, while Read Committed advances its read watermark per statement but keeps OCC history pinned to transaction start, rejecting lost updates; no cross-database transactions. |
| Index catalog, same-WAL deltas, physical index LSM, and equality DML paths | implemented; focused engine tests | `index_files` is optional for Manifest-v1 compatibility. Full/compact L1 plus incremental L0 index put/delete SSTs are merged at transaction `read_sequence`, then row keys are fetched by PK; non-unique `READY` equality supports physical `SELECT`/`UPDATE`/`DELETE`. Older manifests without physical index files use summary fallback; composite keys require complete equality. |
| Row triggers and atomic DML bodies | implemented; focused engine tests | Row-level BEFORE/AFTER, OLD/NEW, WHEN, recursion limit 16. |
| ANALYZE, EXPLAIN, EXPLAIN ANALYZE | implemented bounded cost planner; focused engine tests | Persisted row/distinct statistics choose index versus scan and the hash-join build side; `EXPLAIN` exposes estimated rows/cost, batch/memory/spill boundaries, selected access/join/sort paths, `StreamingHashJoin` with its build budget, external set operations, and streaming `UNION ALL`; no complete cardinality model or join reordering. |
| Resumable online index build and WAL catch-up | implemented; focused engine tests | Synchronous `CREATE INDEX` persists `Building` → `CatchingUp` → `Ready`; DML continues during preload, final writer-fair barrier revalidates, recovery resumes either phase, and persisted duplicate-UNIQUE failure cleanup permits same-name retry. This is not a background asynchronous task. |
| Destructive DDL barrier and nullable online ADD COLUMN | implemented; focused-tested | Writer-fair transaction gate waits for DROP/rename DDL; nullable ADD COLUMN remains online, and DROP clears local runtime/lazy state. |
| TCP v1 frame, query/prepared/streaming/error boundary | implemented; protocol/daemon tests | Custom protocol only; 16 MiB frames and structured SQLSTATE. Deterministic 128-frame fuzz-like corpus passes; not `cargo-fuzz`. |
| TLS listener, Argon2id auth, limits, cancellation | implemented; verified for recorded matrix | [`tls-security.md`](results/tls-security.md) covers TLS/auth/limiter; cancellation is separate-connection/cooperative. |
| Prometheus health/query/object/cache metrics | implemented; smoke evidence | [`oltp-smoke.md`](results/oltp-smoke.md) records object bytes/ops per commit; no long-term monitoring gate. |
| Deterministic fault injection | implemented; verified | [`fault-injection.md`](results/fault-injection.md) covers storage cut points; the separate MinIO storage-network partition passes, while broader WAN/provider packet-loss matrices remain open. |
| Focused OrbStack milestone gates | verified | Full isolated workspace gate: 188 passed, 0 failed, 1 ignored; strict all-target Clippy and rustfmt pass. Focused breakdown: `durable_recovery` 29, `storage` 15, `engine_behavior` 73, five ORDER BY spill helper tests, two DISTINCT spill tests, three set-operation spill/streaming tests, three streaming hash-probe tests, and the row-store spill/cleanup regression. Expanded physical-index MinIO handoff and the real MinIO storage-network partition also pass; broader provider/WAN, scale, protocol/security fuzz, and soak gates remain open. |
| Group commit | implemented; verified for focused path | Each database uses an `mpsc` coordinator with a 250us coalescing window and up to 64 write transactions; queue-order OCC/Serializable read-range/UNIQUE/FK final validation publishes one WAL batch with one head CAS. Read-only transactions do not write WAL. [`group-commit-minio.md`](results/group-commit-minio.md) records 64 transactions, 6 WAL batches, max batch 25, 4 object operations per batch, and fresh B recovery/continued write. |
| Formal 10M×256×64 performance/1 TiB takeover | not implemented / unverified | Only the small OLTP smoke is recorded; see [`oltp-smoke.md`](results/oltp-smoke.md). |
| Full network partition, security fuzz, saturation, soak | partial / unverified | The real MinIO Docker storage-network partition and focused 100k/256/64/60s saturation run pass; broader WAN/provider packet-loss, long-duration protocol/security fuzz, formal 10M x 3 x 600s performance, and soak remain. |

## Milestones and evidence gates

| Milestone | Current status | Gate remaining |
| --- | --- | --- |
| M0 format/protocol/fault contract | implemented | Keep format/version and failure semantics stable. |
| M1 OpenDAL/storage | implemented; verified for MinIO path | Broader S3 provider matrix and long-run consistency. |
| M2 lease/fencing/commit | implemented; verified for recorded MinIO model | Real MinIO storage-network partition and stale-holder rejection pass; broader WAN/provider partition and process cut points remain. |
| M3 recovery/checkpoint | implemented L0 plus promoted L1-L4 path; verified focused and MinIO-accepted for the earlier boundary | Row/index stable baselines, incremental L0 entries, promotion/recovery, retention prune, bounded referenced-object STAT recovery, system catalog SST/tail-WAL recovery, and expanded empty-local MinIO physical-index handoff are covered; 1 TiB/60s proof remains open. |
| M4 SQL/MVCC/TCP/daemon | implemented bounded slice; focused tests/TLS smoke | Row-batch/general-result/set-operation spill, streaming hash-probe and aggregate paths, bounded window state, and statistics-backed access/hash-build choices are implemented. Columnar/SIMD execution, disk-partitioned hash-build/window state, correlated/LATERAL, full SQL conformance, and broader protocol/security fuzz remain open. |
| M5 integration/performance | in_progress | Formal 10M/256/64 matrix, soak, and regression threshold. |

## Packet ownership

| Packet | Boundary | Status |
| --- | --- | --- |
| WP-001 | OpenDAL, object format, conditional primitives, snapshots, GC | `in_progress`: source and focused evidence exist; provider matrix remains. |
| WP-002 | Lease/fencing, heads, WAL publication, recovery, lazy checkpoint | `in_progress`: basic handoff/fault records exist; partition and scale gates remain. |
| WP-003 | Handwritten SQL parser/AST/value/error boundary | `in_progress`: parser is broad; conformance and unsupported-surface audit remain. |
| WP-004 | Execution, MVCC/OCC, constraints, indexes, triggers, stats | `in_progress`: broad bounded subset works; physical/online/transactional gaps remain. |
| WP-005 | TCP, TLS/auth, cancellation, limits, readiness/metrics | `in_progress`: recorded TLS/smoke evidence is partial, not a full security gate. |
| WP-006 | Integration, fault, acceptance, performance evidence | `in_progress`: handoff/compact/fault/TLS/smoke records exist; formal gates remain. |

The authoritative machine-readable state is
[`state.json`](state.json). It remains `in_progress` until the required
remaining implementation and evidence gates are actually complete.

## Explicit non-goals for this slice

There are no multiple active writers, replication/read replicas, consensus,
sharding, cross-database transactions, distributed execution, hot standby,
PostgreSQL/MySQL wire compatibility, local durable fallback, or bucket-deletion
recovery. ANSI-shaped syntax is a direction, not a conformance certificate.

## Current hardening priority: retention, bounded execution, and SQL fuzz

The active implementation order is H-005, H-003, then H-004. The workflow
does not close these packets from source presence alone; each packet needs the
named behavioral evidence.

| Packet | Goal | Completion gate |
| --- | --- | --- |
| H-005 | Close the SQL parser fuzz regression | The retained stack-overflow artifact completes without panic, and the current SQL fuzz target completes a fresh 60-second OrbStack `cargo-fuzz` run without crash, timeout, or OOM. |
| H-003 | Add retention-aware snapshots and a multi-level compaction policy | Snapshot retention is explicit and deterministic, pruned snapshots stop pinning objects before two-mark GC, current/snapshot graphs stay recoverable, and manifests/read paths accept compacted levels beyond the existing L0/L1 rewrite without changing the object-store authority or v1 compatibility rules. |
| H-004 | Bound general query memory and add batch/cost execution | Full scans feed bounded row batches, aggregation/window/result materialization obeys an explicit memory budget with private spill cleanup, persisted statistics influence scan/index/join decisions, and `EXPLAIN` exposes estimates and the selected physical path. |

H-005, H-003, and H-004 now meet these selected implementation and focused
OrbStack gates. The overall workflow remains `in_progress` because the formal
scale, provider/WAN, long-duration security-fuzz, and soak gates remain open.

## Current hardening queue

| Packet | Goal | Completion gate |
| --- | --- | --- |
| H-006 | Verify snapshot retention and restore against real MinIO | **PASS** in [`minio-snapshot-restore.md`](results/minio-snapshot-restore.md): the disposable run closed every listed assertion and cleaned all named resources. |
| H-007 | Refresh the current-tree runtime security matrix | **PASS** in [`security-runtime.md`](results/security-runtime.md): every listed TLS/auth/protocol/cancel/limiter assertion passed, including 65-second expiry/unblock. |
| H-008 | Refresh the current-tree connection-saturation smoke | **PASS** in [`minio-saturation-smoke.md`](results/minio-saturation-smoke.md): 256 sessions/64 active, connection 257 rejection, zero unrecovered/protocol errors, gauge release, reconnect, and cleanup passed. |
| H-009 | Spill-backed set operations | **PASS**: `UNION ALL` streams both inputs in order; `UNION`, `INTERSECT [ALL]`, and `EXCEPT [ALL]` use private external sorted runs under the 64 MiB budget, preserve duplicate-count semantics, honor cancellation, clean up on every exit path, and expose the boundary in `EXPLAIN`. |
| H-010 | Stream the hash-join probe side | **PASS**: for discrete-safe `USING`/`NATURAL` joins, only the statistics-selected build side materializes under the 64 MiB state budget; the probe side iterates memory or spilled RowStore batches, preserves inner/left/right/full duplicate and NULL semantics, honors cancellation, and exposes the build/streaming boundary in `EXPLAIN`. Non-hash joins keep their existing bounded nested-loop behavior. |

H-006 through H-010 have closed their focused integrated-tree gates. The next
hardening packet remains to be selected from the open disk-partitioned build,
window, formal scale, provider/WAN, protocol/security-fuzz, and soak gaps.

Integration policy: preserve the existing SQL/MVCC semantics, immutable object
contract, snapshot reachability, and single-active fencing behavior. Prefer
format-compatible optional metadata over a new durable format version. Run
focused tests after each packet, then the full workspace/Clippy/fmt gate in
OrbStack after integration.
