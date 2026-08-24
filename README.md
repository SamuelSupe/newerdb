# NewerDB

NewerDB is a Rust single-active OLTP database prototype. The server is a
disposable compute node: the only durable authority is an S3-compatible object
store accessed through OpenDAL `0.58.2`. Memory, block caches, spill files,
temporary logs, and local scratch directories may be deleted at any time. The
FS backend is development/test only and does not provide distributed fencing.

This repository is an implemented and tested vertical slice, not a complete
ANSI SQL implementation or a production-readiness claim. The machine-readable
workflow status remains [`in_progress`](.workflow/newerdb-single-node/state.json),
and the detailed status matrix is in
[`final-report.md`](.workflow/newerdb-single-node/final-report.md).

## Current capability boundary

Implemented in source and exercised by focused tests:

- Custom workspace crates: `newerdb-sql`, `newerdb-storage`,
  `newerdb-engine`, `newerdb-protocol`, `newerdbd`, and `newerdb`.
- A handwritten SQL lexer, recursive-descent statement parser, Pratt
  expression parser, binder/executor boundary, and SQLSTATE errors. No SQL
  parser, DataFusion, or database execution engine is used.
- Multiple databases and schemas; tables, views, indexes, users, roles,
  grants/revokes, `INFORMATION_SCHEMA`, `ANALYZE`, `EXPLAIN`, and
  `EXPLAIN ANALYZE`. Physical plans expose `PointLookup`,
  `SecondaryIndexLookup`, `TableScan`, and `ExternalMergeSort` nodes.
- `SELECT` with joins, non-correlated subqueries, set operations, grouping,
  aggregates, `HAVING`, ordering, `DISTINCT`, `LIMIT`/`OFFSET`, and window
  functions (`ROW_NUMBER`, ranking, `LAG`/`LEAD`, `FIRST_VALUE`/
  `LAST_VALUE`, and aggregate windows with `ROWS` frames). Correlated and
  `LATERAL` subqueries are intentionally rejected.
- `USING` and `NATURAL` joins use the actual smaller side as the hash build
  side for discrete, safely hashable type families. `DECIMAL`, floating-point,
  and JSON join keys conservatively use nested-loop execution.
- `INSERT`, `UPDATE`, `DELETE`, `RETURNING`, `INSERT ... SELECT`, and an
  ANSI-shaped `MERGE` with matched update/delete and not-matched insert
  clauses. `DEFAULT VALUES`, `IF EXISTS`, and `IF NOT EXISTS` are supported
  where implemented by the statement.
- MVCC with default `SERIALIZABLE` OCC and optional `READ COMMITTED`,
  savepoints, point/full-table read ranges, write-conflict checks, primary and
  unique keys, `NOT NULL`, `DEFAULT`, `CHECK`, and immediate/commit-time
  foreign-key validation. Active snapshots share one lease across cloned
  `Transaction` values. Serializable keeps its start-sequence visibility;
  Read Committed advances its read watermark per statement while OCC history
  remains pinned to transaction start, so a refreshed reader still rejects a
  lost update. Foreign-key actions are restricted to `RESTRICT`.
- SQL values including `BOOLEAN`, integer widths, `DECIMAL`, `REAL`, `DOUBLE`,
  `CHAR`, `VARCHAR`, `TEXT`, `BINARY`, `DATE`, `TIME`, `TIMESTAMP`, `INTERVAL`,
  `UUID`, and `JSON`. `DECIMAL` is bounded by the `rust_decimal` implementation
  to precision 28 or less; this is a documented implementation boundary.
- Row-level `BEFORE`/`AFTER` triggers for insert/update/delete, `OLD`/`NEW`,
  `WHEN`, update-of column filters, `SET NEW`, and no-loop `BEGIN ATOMIC` DML
  bodies with a recursion limit of 16.
- Durable secondary-index catalog entries and index put/delete mutations in
  the same WAL transaction as row changes. Manifest v1 adds the optional,
  `serde(default)` `index_files` list for immutable physical index SSTs.
  Full/compact stable checkpoints write index SST baselines; ordinary checkpoints
  append L0 index put/delete entries from the same committed WAL mutations.
  A complete equality lookup on a `READY` secondary index merges the index LSM
  at the transaction's `read_sequence`, obtains row keys, and then performs
  primary-key row-SST reads, preserving old snapshots. Non-unique `READY`
  indexes therefore have a physical equality path for `SELECT`, `UPDATE`, and
  `DELETE`. If an older Manifest v1 has no `index_files`, the existing summary
  fallback conservatively reads table SSTs. Snapshot/restore, GC, and
  `admin check` validate and retain physical index SST references. Composite
  indexes require equality for every indexed column.
- Per-database `mpsc` commit coordinators implement bounded group commit with a
  250 microsecond coalescing window and a maximum of 64 queued write
  transactions. Each batch validates transactions in queue order, including
  Serializable read ranges and final `UNIQUE`/foreign-key checks, then
  publishes one immutable WAL batch with one database-head CAS. Read-only
  transactions do not write WAL. The coordinator exposes
  `newerdb_wal_batches_total`, `newerdb_wal_transactions_total`,
  `newerdb_group_commit_batches_total`, and the
  `newerdb_group_commit_max_transactions` gauge.
- OpenDAL v1 envelopes (`NDBOBJ01`) with format/type/length/CRC32C metadata,
  SHA-256 object pointers, immutable WAL/Manifest/SST objects, zstd WAL/SST
  payloads, lease/fencing epochs, WAL-before-head publication, and ETag head
  CAS.
- Checkpoints run every 60 seconds or when the estimated WAL tail reaches 256
  MiB. An initial/full checkpoint writes approximately 4 MiB level-1 (L1)
  JSON-SST blocks; an ordinary checkpoint retains the stable baseline and appends
  only level-0 (L0) changed rows plus tombstones. Physical index SST details
  and same-WAL index put/delete deltas are described above; every L0 row/index
  file is loaded as an overlay (newest key wins), while stable files can be pruned
  by summaries or physical index bounds. Once a table has eight L0 files, or
  when `admin compact` calls `compact_all`, a full row/index rewrite removes
  the L0 chain and promotes the stable level through L1/L2/L3/L4, capped at L4.
  Fresh recovery validates only the Manifest-referenced row and
  index SST objects with bounded concurrent `stat` calls; it does not
  recursively list or download the entire SST prefix. Primary-key point
  `SELECT`/`UPDATE`/`DELETE` reads only candidate blocks by key range and then
  validates the Bloom filter. A complete `READY` secondary-index equality key
  uses the physical index LSM when available, or summary-matching table blocks
  plus the L0 overlay for an older Manifest; all columns are required for
  composite indexes. Full scans load remaining blocks on demand and feed
  1,024-row execution batches. WAL `UPDATE`/`DELETE`
  mutations after a checkpoint are represented by runtime deltas and SST
  tombstones, so they are not lost during lazy reload. A per-database
  checkpoint-load pin covers complete lazy-table preload for multi-table
  `SELECT`/UNIQUE/FK dependencies through MVCC snapshot registration;
  Serializable read-range tracking remains conservative full-table. The
  decoded row-SST block cache is a real 64 MiB LRU charged by decoded payload
  bytes; physical index SST lookups are not in this LRU. Each row-SST file
  lookup records hit/miss metrics. Checkpoints
  install lazy manifests; checkpoint-covered runtime versions are evicted
  only when no snapshot is active, remain deferred while snapshots are active,
  and retain post-checkpoint updates/tombstones. Authenticated TCP session
  cleanup also releases its snapshot and retries idle eviction after
  disconnect.
- `CREATE INDEX` is a synchronous command with durable, resumable
  `Building` → `CatchingUp` → `Ready` phases. DML remains writable during the
  preload phase; the final transition takes the writer-fair transaction
  barrier and revalidates uniqueness before publishing `Ready`. Recovery
  resumes an interrupted phase, and a persisted duplicate-`UNIQUE` failure is
  removed so the same index name can be retried. This is an online,
  recoverable phase inside the command, not a background asynchronous task.
- Query execution has a 64 MiB budget and 1,024-row batches. General scan,
  filter, projection, and result materialization spill to private random
  `create_new`/Unix `0600` files; the daemon streams spilled results in
  128-row protocol batches and cleanup runs on cancellation, errors, disconnect,
  and normal completion. `ORDER BY` uses external merge sort, `DISTINCT` uses
  external sorted-run deduplication, `UNION ALL` streams left then right, and
  the other set operations merge private source-tagged sorted runs while
  preserving duplicate counts. Discrete-safe `USING`/`NATURAL` hash joins
  materialize only the statistics-selected build side and consume the probe
  side in 1,024-row memory or spill batches. Aggregates keep streaming
  per-group states instead of all input rows, and window partition/order keys
  are evaluated once per row. Oversized hash-build state, high-cardinality
  aggregate state, and window state fail with `54000`; they do not silently
  grow without bound.
- Destructive `DROP` and table `RENAME` DDL waits at the writer-fair
  transaction gate, while nullable `ADD COLUMN` remains online. Dropping a
  table clears its local runtime rows and lazy checkpoint state.
- Instance snapshot graphs (`admin snapshot create|list|prune`) that pin exact
  heads and reachable WAL/Manifest/SST objects, plus restore into a completely
  empty target prefix. Snapshot creation revalidates Manifest/WAL checksums
  and checks each referenced SST's existence/size from metadata while carrying
  forward the committed Manifest checksum/size; restore reads each referenced
  object and verifies its checksum/size before copying. Restore seeds an
  expired lease; it does not copy an active lease holder. `snapshot prune`
  defaults to keeping the newest seven snapshots and every snapshot from the
  last 30 days; deleted markers stop pinning their graph for the next two-mark GC.
- Two-mark, grace-period, object-store-only GC. `admin compact` acquires the
  lease, forces a promoted stable checkpoint through `compact_all`, fences/
  releases the local engine, and runs this GC.
- A custom TCP v1 protocol with bounded frames, Query, Prepare/Execute,
  Close, Ping/Pong, Cancel, streamed row batches, command completion, and
  structured SQLSTATE errors. It is not PostgreSQL or MySQL wire compatibility.
- TLS directly on the listener, environment-injected Argon2id password
  hashes, generic authentication failures, a bounded per-IP/user limiter,
  constant-time cancel tokens, cooperative query cancellation, a 256-connection
  maximum, handshake/write timeouts, readiness fencing, and Prometheus
  `/livez`, `/readyz`, and `/metrics` endpoints.

The durable engine serializes lease-sensitive commit/checkpoint publication
with an in-process `lease_operation` read/write guard: commits and manifest
publication hold a read guard, while renewal/fencing hold the write guard, and
checkpoint activation re-reads the latest lease token. Focused concurrency
coverage passed with four commit workers (24 transactions), two readers, and
24 renewals; a large-SST checkpoint with 32 renewals also recovered on a fresh
node. These are focused FS regressions; the separate real MinIO storage-network
partition evidence is recorded in `minio-network-partition.md` below.

## Stateless object contract

The configured S3 bucket and root prefix are the source of truth. Production
startup checks OpenDAL capability flags for `read`, `stat`, `write`, `list`,
`delete`, `write_with_if_not_exists`, `write_with_if_match`, and
`stat_with_if_match`, then runs a transient semantic probe for strong
read-after-write, range read, list-after-write, delete visibility, ETag CAS,
and stale-CAS rejection. A service that fails the capability or semantic
contract is rejected before recovery.

The relative object layout is:

```text
_system/instance
_system/head
_system/lease/current
_system/wal/<fencing_epoch:020>/<sequence:020>
_system/manifests/<manifest_id>
_system/sst/<file_id>
_system/snapshots/<snapshot_id>
databases/<database_id>/head
databases/<database_id>/wal/<fencing_epoch:020>/<sequence:020>
databases/<database_id>/manifests/<manifest_id>
databases/<database_id>/sst/<file_id>
```

`_system/lease/current` uses a 30-second TTL, 10-second renewal cadence,
5-second safety margin, and 5-second clock-skew allowance. The first holder
uses conditional create; takeover waits for expiry plus skew and conditionally
increments the fencing epoch. Startup fences the system and database heads
before reporting ready. A per-database `mpsc` coordinator collects write
transactions for up to 250 microseconds or 64 transactions, validates them in
queue order (including Serializable read ranges and final `UNIQUE`/foreign-key
checks), writes one immutable WAL batch, and conditionally replaces the
database head with the observed ETag once. Read-only transactions do not write
WAL. Only that single head CAS is a commit acknowledgement; a WAL whose head
CAS loses is an unreachable orphan.

Recovery starts from an empty local directory, loads the instance and the
system catalog checkpoint (when present), acquires a new epoch, fences system
and database heads, validates each active manifest's referenced objects,
replays only the system/database WAL tails after their checkpoint boundaries,
and leaves data blocks to on-demand reads. A missing or corrupt system catalog
SST is fail-closed rather than treated as an empty catalog. Missing, corrupt,
cyclic, or cross-epoch committed objects fail closed; local caches never become
recovery input. System catalog SSTs are part of the instance snapshot reachability
graph and are retained by GC when reachable.

## Verified acceptance evidence

The evidence is deliberately split between source/test verification and real
OrbStack MinIO runs:

- [`minio-single-active.md`](.workflow/newerdb-single-node/results/minio-single-active.md)
  passed the expanded handoff: node B was rejected while A held the lease,
  A's container and scratch were deleted, a fresh B recovered the committed
  rows after 36 seconds, and B continued writing. The run also verified
  physical-index `EXPLAIN`/equality `SELECT`, indexed-column `UPDATE`/
  `DELETE`/`INSERT` after takeover, no old-key/deleted-row resurrection,
  post-expiry compact system/database Manifest+SST objects, and `admin check`.
  The OpenDAL runtime probe, object-tree assertions, and cleanup passed.
- [`minio-network-partition.md`](.workflow/newerdb-single-node/results/minio-network-partition.md)
  passed a real OrbStack MinIO storage-network partition: A became fenced with
  `/readyz` 503, partition writes returned `57P03`, B alone acquired epoch 2
  after the lease/skew wait, A remained fenced after reconnect, and B's final
  state contained only the baseline plus B's write. Head ETag CAS changed and
  all cleanup assertions passed.
- [`minio-compact.md`](.workflow/newerdb-single-node/results/minio-compact.md)
  passed active-lease compact fail-closed behavior, post-expiry manifest/SST
  creation, fresh-local recovery, and continued writes.
- [`minio-snapshot-restore.md`](.workflow/newerdb-single-node/results/minio-snapshot-restore.md)
  passed a real MinIO snapshot lifecycle: two snapshots, deterministic
  count/age prune with marker removal, empty-prefix restore, fresh read-only-
  rootfs target recovery, continued writes, source/target isolation, both
  `admin check` calls, and cleanup. The integrated S3 operator uses bounded
  retries for temporary failures while keeping its backoff below the lease
  safety margin.
- [`fault-injection.md`](.workflow/newerdb-single-node/results/fault-injection.md)
  passed deterministic FS-injector cut points for WAL upload, head CAS,
  renewal safety, manifest activation, GC deletion, and a lost client response.
  It is not a real S3 packet-loss or network-partition test.
- [`tls-security.md`](.workflow/newerdb-single-node/results/tls-security.md)
  passed a real MinIO/TLS daemon run covering custom CA/server name, wrong CA,
  wrong name, plaintext downgrade rejection, authentication non-disclosure,
  and the fifth-failure limiter.
- [`security-runtime.md`](.workflow/newerdb-single-node/results/security-runtime.md)
  refreshed the integrated TLS/MinIO tree: invalid-version, oversized, and
  partial frames were rejected; independent Cancel returned `57014`; the auth
  limiter blocked after five failures and allowed a valid login after 65s.
- [`minio-saturation-smoke.md`](.workflow/newerdb-single-node/results/minio-saturation-smoke.md)
  held 256 authenticated sessions with 64 active workers over 100,000 rows for
  60 seconds. It rejected connection 257, completed 6,632 operations with zero
  unrecovered/protocol errors, returned the active gauge from 256 to zero, and
  accepted a fresh connection. This is not the formal performance gate.
- [`oltp-smoke.md`](.workflow/newerdb-single-node/results/oltp-smoke.md)
  passed a real 2,000-row, four-connection, two-worker, five-second smoke
  workload with 938 operations, 187.386 TPS, zero errors, and object
  operation/byte metric deltas. Cache counters were exposed but remained zero
  because the smoke did not cross a checkpoint; it is not the formal
  performance gate.
- [`group-commit-minio.md`](.workflow/newerdb-single-node/results/group-commit-minio.md)
  records the focused OrbStack MinIO group-commit/takeover run: 64 write
  transactions formed 6 WAL batches, the maximum batch contained 25
  transactions, each batch averaged 4 object operations, and a fresh node B
  recovered all 64 transactions before continuing to write. This is focused
  evidence, not the formal 10M-row baseline.
- The full isolated OrbStack workspace gate passed 188 tests with 0 failures
  and 1 ignored test; strict all-target Clippy and rustfmt also pass. Focused
  evidence includes `durable_recovery` 29, `storage` 15, `engine_behavior` 73,
  five ORDER BY spill helper tests, two DISTINCT spill tests, three set-
  operation spill/streaming tests, three streaming hash-probe tests, and the
  row-store spill/cleanup regression.
  These are focused gates, not the formal
  scale, partition, fuzz, or soak matrix. The existing MinIO handoff/compact
  evidence remains valid, and the expanded physical-index MinIO handoff plus
  stale-holder partition acceptance both passed as recorded above.
- The retained SQL stack-overflow artifact now returns normally, and a fresh
  empty-corpus 60-second SQL `cargo-fuzz` run completed 2,333,412 executions
  without crash, timeout, or OOM. Protocol fuzz remains the bounded 128-input
  deterministic regression; broader fuzz/soak duration is still open.

## Remaining implementation and evidence gaps

The following are intentionally not presented as complete:

- A production 1 TiB storage/recovery/compaction proof and size/throughput-
  driven background compaction scheduling beyond the deterministic L1-L4
  promotion policy.
- Columnar/SIMD vectorization, a complete cost-based optimizer, disk-partitioned
  join/window state, and correlated/LATERAL subqueries.
  Full scans and general results are batch/spill-backed, while random-access
  operators fail closed at the 64 MiB state budget. `ANALYZE` statistics choose
  index versus scan and the hash-join build side. Discrete `USING`/`NATURAL`
  joins use that bounded hash path, but DECIMAL,
  floating-point, and JSON keys use nested loops.
- The online index path is implemented only as a synchronous command with
  durable `Building`/`CatchingUp`/`Ready` recovery and a writer-fair final
  barrier; it is not a background asynchronous service. Transactional DDL
  remains unsupported.
- Correlated/LATERAL subqueries, cross-database transactions, replication,
  multiple active writers, hot standby, distributed execution, and
  PostgreSQL/MySQL compatibility.
- Formal `10,000,000` rows × `256` connections × `64` active sessions × three
  10-minute rounds, the 1 TiB/60-second takeover target, and the three-round
  regression threshold.
- Wider WAN/provider network-partition matrices, full `cargo-fuzz`/security
  fuzzing, connection saturation, limiter-expiry checks, and long-duration
  soak tests. The deterministic OrbStack MinIO storage-network partition and
  stale-holder write rejection are now covered; they do not represent every
  provider or WAN failure mode.

## Commands and configuration

```text
newerdbd --config <toml>
newerdb sql --url newerdb://host:7432/database
newerdb admin init|check|compact
newerdb admin snapshot create|list|prune
newerdb admin restore --snapshot <id> --target-prefix <empty-prefix>
```

Credentials and TLS material are injected through environment variables,
read-only mounted files, or an external secret manager. The examples below
keep access keys and passwords out of TOML and command arguments:

```sh
export NEWERDB_S3_BUCKET="newerdb"
export NEWERDB_STORAGE_ROOT="newerdb/dev"
export AWS_REGION="us-east-1"
export AWS_ACCESS_KEY_ID="${MINIO_ROOT_USER:?set MINIO_ROOT_USER in the environment}"
export AWS_SECRET_ACCESS_KEY="${MINIO_ROOT_PASSWORD:?set MINIO_ROOT_PASSWORD in the environment}"
export NEWERDB_BOOTSTRAP_PASSWORD="${NEWERDB_BOOTSTRAP_PASSWORD:?set a strong password in the environment}"
```

Create a config such as `/tmp/newerdb-minio.toml`:

```toml
[server]
listen = "127.0.0.1:7432"
metrics_listen = "127.0.0.1:7433"
max_connections = 256

[storage]
backend = "s3"
bucket = "newerdb"
root = "newerdb/dev"
region = "us-east-1"
endpoint = "http://127.0.0.1:9000"
```

Initialize/check the root, then start the daemon:

```sh
cargo run -p newerdb -- admin init --backend s3 --root "$NEWERDB_STORAGE_ROOT" --bucket "$NEWERDB_S3_BUCKET" --endpoint http://127.0.0.1:9000
cargo run -p newerdb -- admin check --backend s3 --root "$NEWERDB_STORAGE_ROOT" --bucket "$NEWERDB_S3_BUCKET" --endpoint http://127.0.0.1:9000
cargo run -p newerdbd -- --config /tmp/newerdb-minio.toml
```

For a non-loopback listener, configure both `security.tls_cert` and
`security.tls_key`. Otherwise the daemon rejects remote plaintext unless
`server.allow_insecure_remote = true` is explicitly set. `NEWERDB_PASSWORD`
is read only by the CLI client; the server bootstrap password is
`NEWERDB_BOOTSTRAP_PASSWORD`.

See [`docs/architecture.md`](docs/architecture.md) for the durable format,
lease/fencing state machine, SQL and protocol details, and the complete
current-status matrix.
