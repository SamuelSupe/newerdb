# Documentation review result

Date: 2026-08-23

## Accepted updates

- README and architecture now describe the server as stateless: S3/MinIO is
  the production source of truth, FS is development/test only, and local
  caches/scratch are disposable. OpenDAL is pinned to `0.58.2`; capability
  flags and the runtime read/range/list/delete/ETag-CAS probe are explicit.
- The durable layout now includes `_system/sst/<file_id>` for the system
  catalog checkpoint. The `NDBOBJ01` envelope, CRC32C/zstd, WAL-before-head,
  head ETag CAS, lease/fencing timing, fail-closed recovery, orphan semantics,
  manifest/SST min/max/Bloom metadata, PK candidate-block lazy loading, and
  full-scan on-demand block loading remain documented. Manifest v1 adds the
  optional `serde(default)` `index_files` list for immutable physical index
  SSTs: full/compact checkpoints write L1 index baselines, ordinary
  checkpoints append L0 index put/delete entries from the same transaction WAL,
  and queries merge index LSM entries at transaction `read_sequence` before PK
  row-SST reads. Non-unique `READY` equality `SELECT`/`UPDATE`/`DELETE` paths,
  old-Manifest summary fallback, and snapshot/restore/GC/admin-check index SST
  references are explicit. L0 rows/tombstones overlay reads, and eight L0
  files or `compact_all` trigger a full L1 rewrite. Fresh recovery validates
  only referenced row/index SSTs with bounded concurrent STAT and does not
  download the whole prefix. The decoded row-SST block cache is documented as
  the implemented 64 MiB payload-charged LRU with row-SST file lookup hit/miss
  metrics; physical index SST lookups are not in this LRU. System catalog tail-WAL replay, fail-closed
  missing/corrupt `_system/sst`, and snapshot/GC reachability are explicit.
- Snapshot graphs and empty-prefix restore are documented under
  `_system/snapshots/<id>`. Create validates Manifest/WAL checksums and stats
  referenced SST existence/size while carrying committed SST checksums; it
  does not download all SSTs to recompute checksums. Restore verifies each
  copied object's checksum/size and writes an expired restore lease. Two-mark
  grace-period GC and its retention/compaction limits are distinguished.
- SQL documentation now covers the implemented broad bounded executor:
  multiple databases/schemas, joins, non-correlated subqueries, set
  operations, aggregates/HAVING, windows, MERGE, types/DECIMAL/JSON, FK,
  physical index SSTs and same-WAL index deltas, views, triggers, RBAC,
  ANALYZE, EXPLAIN (with PointLookup/SecondaryIndexLookup/TableScan/
  ExternalMergeSort labels), and the ORDER BY external merge path. It records
  smaller-side hash builds for discrete-safe `USING`/`NATURAL` joins and
  nested-loop fallback for DECIMAL/float/JSON. It limits correlated/LATERAL
  queries, grouped+window combinations, broad cost-based/vectorized execution,
  general spill, transactional DDL, and full ANSI conformance. Online index
  build is documented as a synchronous, durable `Building` → `CatchingUp` →
  `Ready` phase with DML preload, final writer-fair revalidation, recovery
  resume, and persisted duplicate-UNIQUE cleanup; it is not called a
  background asynchronous task.
- Snapshot/MVCC and DDL-barrier behavior is now source-backed in the owned docs:
  cloned transactions share one snapshot lease; Serializable retains start
  visibility; Read Committed advances its read watermark per statement while
  OCC history remains pinned to transaction start and rejects lost updates;
  destructive DROP/rename DDL waits through the writer-fair transaction gate,
  nullable ADD COLUMN remains online, DROP clears local runtime/lazy state, and
  authenticated TCP disconnect cleanup triggers idle eviction after releasing
  the session snapshot. Checkpoint eviction is deferred under active snapshots
  and preserves post-checkpoint updates/tombstones. A per-database
  checkpoint-load pin covers complete lazy-table preload across multiple tables
  through MVCC snapshot registration, including fresh-recovery UNIQUE/FK write
  dependencies; runtime
  deltas override checkpoint rows after WAL updates/deletes, while Serializable
  read ranges remain conservatively full-table.
- Protocol and daemon documentation now covers the fixed v1 frame, 16 MiB
  bound, streaming responses, separate-connection cooperative Cancel,
  TLS/remote-plaintext policy, Argon2id credentials, generic auth errors,
  bounded failure limiter, 256-connection limit, timeouts, readiness/fencing,
  and object/bytes/cache Prometheus metrics.
- The lease/fencing documentation includes the `lease_operation` read/write
  guard and latest-token checkpoint activation. Focused concurrency passed with
  four workers/24 transactions, two readers, and 24 renewals; large-SST
  checkpoint plus 32 renewals and fresh recovery also passed.
- Deterministic malformed-input regressions are recorded as bounded evidence:
  128 protocol-frame cases and 256 generated SQL inputs complete without
  panics. They are explicitly not `cargo-fuzz` and do not close full fuzz/soak.
- The status matrix stays `in_progress` and separates `implemented`,
  `verified`, `partial`, `not implemented`, and `unverified`. The full
  isolated OrbStack workspace gate is 178 passed/0 failed/1 ignored with
  strict all-target Clippy/rustfmt; focused evidence is `durable_recovery` 29,
  `storage` 15, `engine_behavior` 73, and five spill helper tests. The
  physical-index MinIO handoff and one MinIO storage-network partition are
  accepted. Remaining gaps are broader arbitrary-depth LSM/retention policy,
  true batch/vectorized
  execution, complete cost-based planning, aggregate/window/general-result
  spill, correlated/LATERAL, formal 10M/256/64 performance, 1 TiB/60s takeover,
  broader WAN/provider partition matrices, fuzz, saturation, and soak.
- The documentation pass itself did not run Rust tests or builds.

## Evidence referenced

- [`minio-single-active.md`](minio-single-active.md): expanded real MinIO
  handoff, runtime probe, empty-local recovery, physical-index
  EXPLAIN/equality SELECT, indexed UPDATE/DELETE/INSERT, no-resurrection
  checks, post-expiry system/database Manifest+SST, admin check, continued
  write, and cleanup.
- [`minio-network-partition.md`](minio-network-partition.md): one real MinIO
  storage-network partition with A fencing/503/57P03, B-only epoch-2
  takeover, stale A rejection after reconnect, head ETag CAS, and cleanup.
  Broader WAN/provider matrices remain open.
- [`minio-compact.md`](minio-compact.md): active-lease compact rejection,
  post-expiry checkpoint/manifest/SST, fresh recovery, and GC output.
- [`fault-injection.md`](fault-injection.md): six deterministic WAL/head/lease/
  manifest/GC/response cut points; explicitly not a real S3 partition test.
- [`tls-security.md`](tls-security.md): custom CA/name, wrong trust/name,
  plaintext downgrade, generic auth, and fifth-failure block.
- [`oltp-smoke.md`](oltp-smoke.md): 2k/4/2/5s real OLTP smoke with object
  operation/byte metrics; cache counters were exposed but zero because no
  checkpoint ran; not the formal scale gate.
- Current focused source evidence: full workspace 178 passed/0 failed/1
  ignored; `durable_recovery` 29, `storage` 15, `engine_behavior` 73, and
  five ORDER BY spill helper tests. Expanded physical-index handoff and the
  MinIO storage-network partition are both recorded above.

## Documentation checks

- `state.json` remains valid JSON and has status `in_progress`.
- All owned Markdown links resolve within the repository.
- Owned JSON has no embedded credentials, passwords, or private-key material.
- Existing acceptance evidence was preserved; the expanded MinIO handoff and
  storage-network partition records were synchronized with their final PASS
  observations and no credentials or outer-shell diagnostic noise was added.
- No Rust tests or Rust builds were run as part of this documentation pass.

## Remaining review risks

The source has a broad ANSI-shaped boundary but no ANSI conformance claim. The
runtime records cover important handoff, compact, fault, TLS, smoke,
snapshot-retention, DDL-barrier, physical-index/checkpoint, resumable online
build, cache-reload, and one real MinIO storage-network partition path, but not
broader WAN/provider packet loss, formal scale, true batch/vectorized
execution, broad spill, or long-run security/performance. The workflow must
therefore remain `in_progress`.
