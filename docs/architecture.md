# NewerDB architecture and current status

NewerDB is a Rust single-active OLTP database with stateless servers and
object-store durability. A server may be killed and replaced without copying
its local directory. S3-compatible object storage is the production authority;
the OpenDAL FS backend is for development and deterministic tests only. This
document describes the current source contract and evidence boundary. It does
not claim complete ANSI SQL conformance, PostgreSQL/MySQL compatibility, or
production readiness.

## Workspace and ownership

The workspace has six deliberately narrow crates:

| Crate | Responsibility |
| --- | --- |
| `newerdb-sql` | Handwritten lexer, recursive-descent statements, Pratt expressions, AST, typed SQL values, and parse errors. |
| `newerdb-storage` | OpenDAL construction, capability checks, object keys, v1 envelopes, checksums, conditional writes, snapshots, and object-store GC. |
| `newerdb-engine` | Catalog, MVCC/OCC, SQL binding/execution, constraints, triggers, index mutations, WAL publication, recovery, and fencing. |
| `newerdb-protocol` | Custom v1 frame/message codec and typed wire values. |
| `newerdbd` | TCP/TLS listener, authentication, cancellation, readiness, limits, lease renewal, checkpoint scheduling, and Prometheus endpoints. |
| `newerdb` | SQL client and storage administration commands. |

No crate uses a ready-made SQL parser or database execution engine. The
executor remains bounded and mostly in-memory, but its physical paths now
include discrete-key hash joins, bounded partitioned hash-join/window spill,
physical secondary-index lookups, and a 64 MiB ORDER BY external merge sort. A
complete cost-based optimizer and true batch/vectorized execution remain
separate future work from the SQL syntax boundary.

## Stateless durability contract

Only the configured bucket and root prefix are authoritative. The server may
retain in-memory catalog/table state, MVCC history, a block cache, query spill,
and temporary logs, but none is required for recovery. Startup assumes local
storage is empty. Password hashes, users, roles, schemas, manifests, SSTs,
WALs, snapshots, heads, and lease state are all object-store records.

For production S3 mode, `newerdb-storage` pins OpenDAL `0.58.2` and rejects an
operator unless its capability flags include `read`, `stat`, `write`, `list`,
`delete`, `write_with_if_not_exists`, `write_with_if_match`, and
`stat_with_if_match`. Startup then performs a transient semantic probe:

1. immutable create and strong read-after-write;
2. range read;
3. list-after-write;
4. conditional ETag replacement and stale-ETag rejection; and
5. delete visibility.

The probe object is deleted before startup continues. A service that does not
provide these semantics fails closed. FS and memory operators use a process-
local ETag emulation and are never evidence for distributed fencing.
Production S3 operators also attach bounded exponential retries for errors
marked temporary by OpenDAL: 100 ms minimum delay, 1 second maximum delay,
five retries, and jitter. The configured backoff remains below the lease safety
margin; persistent failures still fail closed.

## Durable object model

Paths are relative to the configured OpenDAL bucket/root:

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

| Object | Mutability | Meaning |
| --- | --- | --- |
| `_system/instance` | immutable | Installation ID and durable format version. |
| `_system/head` | ETag CAS | System catalog commit head. |
| `_system/lease/current` | conditional create/replace | Holder, expiry, and fencing epoch. |
| `_system/wal/...` | immutable | Catalog WAL batches. |
| `_system/manifests/...` | immutable | Reserved system checkpoint metadata. |
| `_system/sst/...` | immutable | Checkpointed system catalog object. |
| `_system/snapshots/...` | immutable | Instance-level snapshot reference graph. |
| `databases/<id>/head` | ETag CAS | Database sequence, WAL pointer, and active manifest pointer. |
| `databases/<id>/wal/...` | immutable | Row/index WAL batches. |
| `databases/<id>/manifests/...` | immutable | Checkpoint manifest. |
| `databases/<id>/sst/...` | immutable | zstd JSON-SST blocks. |

The storage package also retains a per-database snapshot-key helper for format
compatibility, but the implemented CLI snapshot graph is instance-level under
`_system/snapshots`. GC recognizes only managed immutable WAL/manifest/SST/GC
prefixes (including `_system/sst`) and never deletes mutable heads, the lease,
the instance descriptor, or snapshot-pinned objects.

Every durable object is a `NDBOBJ01` envelope:

```text
magic[8]
format_version u16 (little endian)
object_kind u8
flags u8 (bit 0 = zstd)
uncompressed_payload_len u64 (little endian)
stored_payload_len u64 (little endian)
crc32c u32 (little endian)
payload[stored_payload_len]
```

The fixed header is 32 bytes. WAL pointers and manifest files carry a
lowercase SHA-256 checksum of the complete encoded envelope, not only the
decoded JSON. WAL batch/transaction and SST payloads use zstd. Objects are
write-once; only lease/head control objects are replaced with CAS.

## Lease, fencing, and commit protocol

The current timing constants are TTL 30 seconds, renewal cadence 10 seconds,
safety margin 5 seconds, and maximum clock-skew allowance 5 seconds.

1. The first holder creates `_system/lease/current` with `if-none-match: *` at
   epoch 1. An unexpired lease cannot be acquired again, even with the same
   holder ID. Renewal requires the current holder and ETag. After expiry, a
   candidate replaces the record with `if-match` and epoch plus one.
2. The new holder conditionally fences `_system/head` and every database head,
   preserving their sequence and pointers while changing the epoch. A head
   race or higher epoch fails closed.
3. Before a commit, the engine revalidates the holder, epoch, safety margin,
   current head ETag, next sequence, and previous WAL pointer.
4. The complete WAL batch is uploaded immutably before the database head is
   replaced with `if-match`.
5. Only a successful head CAS is a durable COMMIT acknowledgement. A WAL that
   was uploaded but not published is an unreachable orphan. A successful CAS
   whose client response is lost remains committed and is recovered later.

The catalog uses the same protocol under `_system`. Row mutations and
index put/delete mutations for each transaction are serialized in one
`WalTransaction`. Each database has an `mpsc` commit coordinator with a
2-millisecond coalescing window and a maximum batch size of 64 write
transactions. It validates the queued transactions in order, including
Serializable read ranges and final `UNIQUE`/foreign-key checks, writes one
immutable WAL batch, and publishes it with one database-head ETag CAS.
Read-only transactions do not write WAL. Within a process, `DurableState` uses
a `lease_operation` read/write guard: commit/checkpoint publication holds a
read guard, renewal/fencing holds the write guard, and checkpoint activation
re-reads the latest lease token before publishing the manifest. This closes
the in-process renewal/publication race; it does not replace a real
object-store network-partition test.

When renewal fails, a node clears its lease token, self-fences, changes health
to `Fenced`, returns readiness 503, and rejects writes with retryable SQLSTATE
`57P03`. The server does not attempt to guess ownership across fencing epochs.

## Checkpoint, SST, lazy recovery, and GC

The daemon schedules a checkpoint every 60 seconds and also when the estimated
WAL tail reaches 256 MiB. The first checkpoint for a table, and every forced
compaction, writes approximately 4 MiB stable zstd JSON-SST blocks. The first
stable level is L1; later full rewrites promote through L2/L3/L4. A normal
checkpoint retains the stable baseline and appends level-0 (L0) SSTs that
contain only changed rows and tombstones since the previous checkpoint. Each
manifest file records the table ID, min/max serialized row key, row count
(including tombstones), stored size, level, and checksum. Each block includes a
seven-hash Bloom filter; old/empty filters are handled conservatively.

The manifest carries the retained stable files and new L0 files. All L0 files are
loaded as an overlay, with the newest entry for a key winning over older stable
entries. Manifest v1's optional `serde(default)` `index_files` list references
immutable physical secondary-index SSTs. Full/compact checkpoints write stable
index baselines; ordinary checkpoints append L0 index put/delete entries from
the same transaction WAL mutations. A complete equality lookup merges the
index LSM at the transaction read sequence to produce row keys, then fetches
the corresponding primary-key row SST entries. This gives non-unique `READY`
indexes a physical equality path for `SELECT`, `UPDATE`, and `DELETE` while
preserving old snapshots. If an older Manifest has no `index_files`, the
engine falls back to the summary-based table-SST path. Snapshot/restore, GC,
and `admin check` include the referenced physical index SSTs. Optional
per-index/per-SST min/max and seven-hash Bloom summaries still prune stable table
files for the fallback path. Once a table has eight L0 files, the next ordinary
checkpoint performs incremental L0 compaction, retaining stable L1+ row/index
files and rewriting only the L0 deltas; `admin compact` calls `compact_all`
and promotes each table through L1/L2/L3/L4, capped at L4, before running GC.
Manifest v1 remains compatible because the existing level field carries the
promotion. This is deterministic leveled compaction, not a production 1 TiB
compaction proof or a size/throughput-driven background scheduler.

Fresh recovery reads the active manifest and issues bounded concurrent `stat`
requests (64 workers) only for its referenced SST objects. It does not
recursively list the database SST prefix and does not download SST payloads at
startup. It restores checkpoint metadata, then replays only WAL after the
manifest boundary. Table blocks are loaded on demand:

- a primary-key equality point `SELECT`, `UPDATE`, or `DELETE` filters the
  manifest by min/max key and loads only candidate blocks, validating the SST
  envelope, checksum, metadata, and Bloom no-false-negative invariant;
- a simple one-table `SELECT` with a complete equality key on a `READY`
  secondary index filters candidate SSTs using optional per-index/per-SST
  min/max and seven-hash Bloom summaries when the Manifest has no physical
  `index_files`. With physical index files, the index LSM is merged at the
  transaction `read_sequence`, row keys are returned, and primary-key row SSTs
  are loaded. This path covers non-unique `READY` index equality for
  `SELECT`/`UPDATE`/`DELETE`. Every column of a composite index must be
  constrained by equality. A missing summary or missing `index_files`,
  including an older Manifest v1, causes a conservative table-SST fallback;
- a full scan loads the table's not-yet-loaded blocks on demand and feeds
  1,024-row execution batches; and
- decoded row-SST blocks are held in a real 512 MiB LRU charged by decoded
  payload bytes, with hit/miss metrics recorded for each row-SST file lookup;
  physical index SST lookups are not in this LRU.

Current checkpoints install lazy manifests. When no snapshot is active, the
engine evicts checkpoint-covered runtime versions and clears the lazy loaded
file set; an active snapshot defers that eviction. Versions and tombstones
written after the checkpoint remain available across the eviction/reload path.
WAL `UPDATE`/`DELETE` mutations after the checkpoint are retained as runtime
deltas and override the checkpoint baseline during lazy reload. A per-database
checkpoint-load pin covers complete lazy-table preload across multiple tables
(including `UNIQUE`/foreign-key write dependencies) through the transaction's
MVCC snapshot registration;
after registration, the snapshot protects the restored versions. Dropping a
table clears both local runtime rows and its lazy checkpoint state.
The authenticated TCP session cleanup path calls the same idle-eviction hook
after a disconnect releases the session's snapshot.

The physical index/preload optimization does not narrow Serializable read range
recording: that range remains conservatively full-table. The implemented LSM
boundary is the tested L0 overlay plus promoted L1-L4 stable baseline, index
overlay, tombstone, threshold, full rewrite, and physical equality lookup path.
There is no 1 TiB/60-second recovery proof yet.

Focused concurrency coverage has passed with four commit workers (24 total
transactions), two readers, and 24 renewals without self-fencing or lost rows.
A large-SST checkpoint running alongside 32 renewals also recovered eight large
rows on a fresh process. These are deterministic focused regressions, not a
real S3/MinIO network-partition acceptance.

The system catalog follows the same checkpoint boundary: `checkpoint_all`
writes an immutable `_system/sst/<file_id>` object and a system Manifest that
anchors the catalog sequence. Recovery loads that catalog checkpoint and
replays only the system WAL tail after it. A missing, corrupt, wrong-kind, or
checksum-mismatched system catalog SST fails closed; the engine never
reinitializes a committed catalog. Snapshot reachability includes the system
Manifest and `_system/sst` object, so GC preserves them while reachable.

A regular `CREATE INDEX` persists durable `Building` → `CatchingUp` → `Ready`
phases synchronously. `CREATE INDEX CONCURRENTLY` keeps DML writable during
preload; background maintenance completes its durable phases, and the final
transition takes the writer-fair transaction barrier and revalidates uniqueness
before publishing `Ready`. Recovery resumes either interrupted phase. A
persisted duplicate-`UNIQUE` failure is cleaned from the catalog so the same
name can be retried. The configured six-hour compaction schedule is part of the
bounded background-maintenance contract.

The executor uses 1,024-row batches and a 64 MiB query memory budget. General
scan/filter/projection/result materialization, `ORDER BY`, `DISTINCT`, and
multiplicity-sensitive set operations use private random
`create_new`/Unix `0600` spill files; `UNION ALL` streams left then right.
Spilled results are sent in 128-row protocol batches, and guards remove files
on cancellation, errors, disconnect, or normal completion. Aggregation streams
per-group states; window partition and ordering expressions are cached once per
row. Discrete-safe hash joins materialize only their statistics-selected build
side and stream the probe RowStore in 1,024-row batches. When that bounded path
would exceed its budget, partitioned hash-join and window spill paths replay
bounded partitions and preserve outer-join/window row-order semantics. A
skewed single partition above the 64 MiB budget fails with `54000`; this remains
row-batch execution, not columnar/SIMD vectorization.

GC runs entirely from object-store marks: mark current reachable heads and
their WAL/manifest/SST graph, filter managed immutable objects older than the
grace period, mark again, then delete only objects still unreachable. Snapshot
graphs are included in the reachability set. `snapshot prune` applies an
explicit count/age union policy (CLI defaults: newest seven plus 30 days),
deletes expired marker objects, and makes their uniquely pinned graph eligible
for this two-mark pass.

## Snapshots and restore

`SnapshotStore` captures the instance descriptor, stable system/database heads,
and the exact reachable WAL, manifest, and SST references. It reads and
checksum-validates the manifest and WAL chain; for each referenced SST it uses
strong `stat` metadata to require file existence and the committed size, then
records the checksum/size already committed in the manifest without downloading
the entire SST. It retries if the system head changes during capture and writes
an immutable `_system/snapshots/<id>` graph. `newerdb admin snapshot create`,
`list`, and `prune` use this graph. Prune accepts `--keep-last` and
`--max-age-seconds`; retention is the union of those safeguards.

`newerdb admin restore --snapshot <id> --target-prefix <empty-prefix>` first
rejects any non-empty target, reads every referenced object, verifies its
recorded checksum and size (including SSTs), copies the graph, restores the
captured heads, and writes an expired `snapshot-restore` lease record. The
target must subsequently acquire a fresh fencing epoch. Restore never
overwrites a live prefix and never treats a local cache as part of the
snapshot.

## Recovery sequence

The daemon's recovery order is fixed:

1. Build the configured OpenDAL operator and run the production capability and
   semantic checks.
2. Read `_system/instance` and the system head; a missing or incompatible root
   fails closed. `admin init` is the explicit initializer.
3. Acquire a new lease epoch, fence the system head and all database heads, and
   recover the catalog from its system Manifest/SST plus the post-checkpoint
   system WAL tail.
4. Open each catalog database, validate its head/manifest/WAL pointers and
   object checksums, restore checkpoint metadata, and replay only the
   post-manifest WAL chain.
5. Build empty local caches and runtimes, start renewal, bind the listener,
   and expose `Ready` only after fencing and recovery succeed.

Missing, corrupt, cyclic, identity-mismatched, or cross-epoch objects on a
reachable chain fail recovery. Unreachable orphan objects are not applied.

## SQL and transaction boundary

The SQL layer is deliberately independent of the storage and protocol layers.
The implemented execution boundary includes:

- multiple databases/schemas, tables, views, `INFORMATION_SCHEMA`, create/drop
  index and trigger, `ANALYZE`, `EXPLAIN`, `EXPLAIN ANALYZE`, users, roles,
  `GRANT`/`REVOKE`, and role membership;
- `SELECT`/`INSERT`/`UPDATE`/`DELETE`, `RETURNING`, `DEFAULT VALUES`,
  `INSERT ... SELECT`, nested-loop inner/left/right/full/cross/natural/using
  joins, plus smaller-side-build, streaming-probe hash joins for
  `USING`/`NATURAL` discrete-key families. `DECIMAL`, floating-point, and JSON keys conservatively use
  nested-loop joins. Bounded correlated `IN`/`EXISTS`/scalar table and
  expression subqueries and `CROSS`/`INNER`/`LEFT LATERAL` are supported;
  `RIGHT JOIN LATERAL` and `FULL JOIN LATERAL` return `0A000`.
  `UNION`/`INTERSECT`/`EXCEPT`, grouping, `HAVING`,
  `COUNT`/`SUM`/`AVG`/`MIN`/`MAX`, ordering, `DISTINCT`, `LIMIT`/`OFFSET`,
  grouped aggregation feeding top-level windows, and supported window
  functions with `ROWS` frames are implemented;
- ANSI-shaped `MERGE` from table/`VALUES` sources, matched update/delete,
  not-matched insert, duplicate-source detection, and trigger execution;
- `BOOLEAN`, integer widths, bounded `DECIMAL`, floating point, character and
  binary types, date/time/timestamp/interval, UUID, JSON, casts, and JSON
  functions `JSON_EXISTS`, `JSON_VALUE`, and `JSON_QUERY`; and
- primary/unique/not-null/default/check constraints, immediate foreign-key
  checks plus commit-time validation, `RESTRICT`/`NO ACTION`/`CASCADE`/`SET NULL`
  actions including bounded self-reference, row- and statement-level triggers
  with `OLD`/`NEW`, `WHEN`, `SET NEW`, atomic DML bodies, trigger-body
  `RETURNING` discard, and recursion limit 16; transition tables are not
  supported.

`EXPLAIN` exposes the bounded physical labels `PointLookup`,
`SecondaryIndexLookup`, `TableScan`, and `ExternalMergeSort`; these labels do
not imply a complete cost-based optimizer.

Active snapshots register one lease per transaction identity; cloning a
`Transaction` shares that lease, so clones keep one snapshot active until the
last clone is dropped. Serializable transactions retain start-sequence
visibility and record point/full-table read ranges against committed writes,
preventing write skew, lost update, and phantom conflicts within this runtime.
Read Committed advances its read watermark at each statement while its OCC
history remains pinned to the transaction start sequence, so a refreshed
reader still rejects a lost update.
Tables without a primary key receive a hidden UUIDv7 row key. Savepoints and
rollback-to-savepoint are in-memory transaction state and become durable only
through the final WAL commit.

Destructive `DROP` and table `RENAME` DDL acquire the writer-fair transaction
gate and wait for active transactions to release it; nullable `ALTER TABLE ADD
COLUMN` remains online. Catalog-only transactional DDL covers `CREATE TABLE`,
`ADD COLUMN`, `CREATE VIEW`, and `CREATE TRIGGER` with rollback/commit
visibility, stale-catalog `40001` serialization failure, and DDL/DML mixing
`25001`. `RENAME COLUMN` updates PK/UNIQUE/FK/index/CHECK references and
dependency views/triggers return `2BP01`; `ADD UNIQUE/CHECK/FK` and named
foreign-key removal are supported. The destructive path clears dropped-table
runtime and lazy state. A regular `CREATE INDEX` is synchronous;
`CREATE INDEX CONCURRENTLY` is completed by background maintenance through durable
`Building`/`CatchingUp`/`Ready` phases, with a configured six-hour compaction
schedule.

Remaining boundaries include `DROP COLUMN`, physical-rewrite or mixed DDL/DML
forms, DDL savepoints, and `DROP CONSTRAINT` beyond named foreign keys. Named
windows and `RANGE`/other unexpanded window frames, a complete cost-based
optimizer, broad random-access spill, true batch/vectorized execution, and
skewed partitions above the 64 MiB state budget remain bounded or unsupported.
`ORDER BY` has a 64 MiB external merge spill with private `create_new`/`0600`
files and cancellation/error cleanup. Cross-database transactions, replication,
multiple active writers, hot standby, distributed execution, and arbitrary
ANSI conformance remain explicit boundaries.

## Custom TCP v1, TLS, authentication, and cancellation

The wire frame is:

```text
u32 frame length (big endian; header + payload)
u8  version = 1
u8  message type
u16 flags (big endian)
u64 request_id (big endian)
payload
```

The 12-byte header plus payload is capped at 16 MiB. The codec rejects invalid
lengths, versions, kinds, truncated fields, invalid UTF-8/value tags, and
trailing bytes. Query, Prepare, Execute, CloseStatement, Ping/Pong, streamed
row batches, command completion, structured SQLSTATE errors, and Notice are
implemented. A client first performs ClientHello/ServerHello, Authenticate,
AuthenticationOk, and Ready.

The listener uses rustls directly when a certificate/key pair is configured.
Non-loopback plaintext is rejected by default; `server.allow_insecure_remote`
is an explicit opt-in. `security.tls_client_ca` enables mandatory client
certificate authentication, and `security.tls_min_version` selects TLS 1.2 or
1.3 (1.3 is the default). `server.client_read_timeout_seconds` bounds idle
protocol reads from 1 to 86,400 seconds.
Passwords are Argon2id hashes in the object-store catalog and are supplied via
environment or secret injection, never TOML/logs/command arguments. Failed
authentication uses generic output and a 250 ms delay. Five failures per
IP/upper-cased username within one minute block that identity for one minute;
the in-memory limiter tracks at most 4096 identities and fails closed at
capacity.

Cancel is implemented on a separate connection using the session ID and a
constant-time 16-byte token received in ServerHello. It sets a cooperative
flag checked by scans, joins, grouping, windows, and other query loops; the
engine reports SQLSTATE `57014`. A Cancel message sent in the ready state of
the same session is rejected as an invalid ready-state message.

The daemon defaults to 256 connections, a 10-second handshake timeout, and a
30-second write timeout. `/livez` reports process liveness; `/readyz` reports
only `Ready`. Prometheus exposes one-hot `alive`, `recovering`, `leaseholder`,
`ready`, and `fenced` health states, query/error/commit/fencing counters,
query-duration histograms, and disposable storage metrics:

```text
newerdb_object_operations_total{operation="read|write|delete"}
newerdb_object_bytes_total{direction="read|write"}
newerdb_block_cache_access_total{result="hit|miss"}
newerdb_wal_batches_total
newerdb_wal_transactions_total
newerdb_group_commit_batches_total
newerdb_group_commit_max_transactions
```

The first three commit metrics are counters; the final metric is a
process-local maximum-batch gauge. They describe the in-memory coordinator
only and are not recovery state.

## Administration and evidence boundary

The supported commands are:

```text
newerdbd --config <toml>
newerdb sql --url newerdb://host:7432/database
newerdb admin init|check|compact
newerdb admin snapshot create|list|prune
newerdb admin restore --snapshot <id> --target-prefix <empty-prefix>
```

The current acceptance records are:

| Area | Status and evidence |
| --- | --- |
| Basic and physical-index S3/MinIO handoff | **verified** in [`minio-single-active.md`](../.workflow/newerdb-single-node/results/minio-single-active.md): early B rejection, A deletion, empty-local B recovery, continued write, physical-index `EXPLAIN`/equality `SELECT`, post-expiry compact system/database Manifest+SST objects, indexed `UPDATE`/`DELETE`/`INSERT`, no old-key/deleted-row resurrection, `admin check`, runtime probe, and cleanup. |
| Checkpoint/compact | **verified for the implemented path** in [`minio-compact.md`](../.workflow/newerdb-single-node/results/minio-compact.md): active lease fails closed, post-expiry manifest/SST and fresh recovery pass. Focused OrbStack recovery covers L1-L4 promotion; the recorded MinIO run predates that promotion test. |
| Snapshot retention and empty-prefix restore | **verified for the focused real-MinIO path** in [`minio-snapshot-restore.md`](../.workflow/newerdb-single-node/results/minio-snapshot-restore.md): two markers were created, count/age prune retained one and deleted one, a fresh read-only-rootfs target recovered and continued writing, the source remained isolated, both admin checks passed, and cleanup left no named resources. This is not the 1 TiB/60-second gate. |
| LSM, physical index, spill, and system-catalog recovery | **verified by the current isolated OrbStack `rust:1.97.1-bookworm` workspace gate**: **215 passed, 0 failed, 1 ignored**, with strict all-target Clippy and rustfmt. The focused breakdown includes `durable_recovery` 34, `storage` 17, `engine_behavior` 87, and the H-012 partitioned JOIN/window, RowStore replay, and independent-memory-backend regressions. It covers L1-L4 plus L0 row and index SSTs, tombstones, physical index lookup/read-sequence behavior, resumable online-index states, system-catalog `_system/sst`, fail-closed corruption, snapshot/GC reachability, bounded query execution, and spill cleanup. These are not scale/partition/soak evidence. |
| MinIO storage-network partition and stale holder | **verified** in [`minio-network-partition.md`](../.workflow/newerdb-single-node/results/minio-network-partition.md): A became fenced with `/readyz` 503 and `57P03` writes, B alone acquired epoch 2 after the lease/skew wait, A remained fenced after reconnect, head ETag CAS changed, and cleanup passed. Broader WAN/provider matrices remain open. |
| WAL/head/lease/manifest/GC cut points | **verified deterministically** in [`fault-injection.md`](../.workflow/newerdb-single-node/results/fault-injection.md); the separate MinIO run covers one real Docker storage-network partition model, while broader provider/WAN packet-loss matrices remain open. |
| TLS/authentication | **verified for the recorded runtime matrix** in [`p1-security.md`](../.workflow/newerdb-single-node/results/p1-security.md): a valid client certificate, no certificate, wrong CA, TLS 1.2 rejection under a TLS 1.3 minimum, idle and partial-read reaping, reconnect, and the 257th prepared statement rejection (`54000`) pass. The broader cipher/provider and long-stability matrix remains pending; the earlier [`security-runtime.md`](../.workflow/newerdb-single-node/results/security-runtime.md) record still covers generic auth errors, malformed frames, Cancel, limiter block, and 65-second expiry/unblock. |
| Connection capacity smoke | **verified for the focused path** in [`minio-saturation-smoke.md`](../.workflow/newerdb-single-node/results/minio-saturation-smoke.md): 100k rows, 256 authenticated sessions, 64 active workers, 60 seconds, connection 257 rejected, 6,632 operations with zero unrecovered/protocol errors, gauge release to zero, reconnect and cleanup pass. This is not the 10M x 3 x 600s gate. |
| OLTP | **formal capacity/stability PASS** in [`minio-oltp-formal-l0-compaction-r3.md`](../.workflow/newerdb-single-node/results/minio-oltp-formal-l0-compaction-r3.md): 10M rows, 256 held connections, 64 active workers, and three 600-second rounds; median 400.508 TPS, median p95 256.8 ms, zero unrecovered/protocol errors, and 38-second same-dataset node-B recovery. This is not a customer latency SLO and does not close the 1 TiB gate. |
| Group commit and fresh-node continuation | **verified** in [`group-commit-minio.md`](../.workflow/newerdb-single-node/results/group-commit-minio.md): 64 transactions, 6 WAL batches, maximum batch 25, 4 object operations per batch, and fresh B recovery/continued write. |
| Parser/protocol fuzz | **verified for the selected gates** in [`fuzz.md`](../.workflow/newerdb-single-node/results/fuzz.md): the retained SQL stack-overflow artifact returns normally; the fresh empty-corpus 60-second SQL run completed 2,333,412 executions; and `protocol_frame` completed 60 seconds with 4,550,860 executions, with no panic, timeout, OOM, or crash artifact. Broader protocol/security fuzz and long-duration soak remain pending. |
| Full product | **partial / in_progress**; see [`final-report.md`](../.workflow/newerdb-single-node/final-report.md). |

The major remaining evidence gaps are the real 1 TiB dataset and <=60-second
takeover, long-stability/soak, broader S3 provider/WAN/multi-fault matrices,
and a customer-approved latency SLO. Columnar/SIMD vectorization, a complete
cost-based optimizer, and random-access state beyond 64 MiB remain incomplete;
a skewed partition above that budget fails closed with SQLSTATE `54000`.
Unsupported SQL/DDL boundaries include `DROP COLUMN`, physical-rewrite or
mixed DDL/DML forms, DDL savepoints, and `DROP CONSTRAINT` beyond named foreign
keys; named windows and `RANGE` frames remain unexpanded.
Physical secondary-index SSTs, non-unique `READY` equality
`UPDATE`/`DELETE` paths, durable partial/expression unique indexes, bounded
correlated/LATERAL, grouped/top-level windows, FK actions/self-reference,
statement triggers without transition tables, catalog-only transactional DDL,
background index completion, and six-hour compaction scheduling are implemented
within the documented boundary. The formal scale/fault/security matrix remains open; the
real MinIO partition is not a complete WAN/provider consistency matrix.
NewerDB still provides one active
writer only; it does not provide replication, hot standby, distributed
execution, or no-wait failover.

For the supported container/Kubernetes shape and operator procedures, see
[`docs/operations.md`](operations.md). That runbook explicitly leaves RPO/RTO
uncommitted and treats the 1 TiB/60-second recovery gate as pending.
