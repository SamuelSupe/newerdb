# NewerDB group commit MinIO acceptance

- Started: 2026-08-23T05:57:18Z
- Docker context: orbstack
- Docker server: 29.4.0
- Images: rust:1.97.1-bookworm, minio/minio:RELEASE.2025-07-23T15-54-02Z, minio/mc:RELEASE.2025-08-13T08-35-41Z
- Workload: 64 mutually independent write transactions over the custom TCP protocol
- Transaction IDs: contiguous range beginning at 100001
- Daemon A/B storage: read-only container root with disposable tmpfs local state
- Durable backend: isolated MinIO/S3 prefix (the only durable state)
- Scope: focused group-commit and takeover check; this is not the 10M-row OLTP baseline.

## Assertions
## Group commit metrics (node A transaction phase)
- Successful write transactions: 64
- newerdb_commits_total delta: 64
- newerdb_wal_transactions_total delta: 64
- newerdb_wal_batches_total delta: 6
- newerdb_group_commit_batches_total delta: 6
- newerdb_group_commit_max_transactions: 25
- Query error delta: 0
- WAL batches / successful transactions: 0.093750

## Object-store request deltas (node A transaction phase)
- Object reads: 12 (2865 bytes)
- Object writes: 12 (5874 bytes)
- Object deletes: 0
- Total object requests / successful transaction: 0.375000
- Total object requests / WAL batch: 4.000000

## Fresh-node takeover
- Node A was force-terminated, its container removed, and its disposable scratch path deleted before the lease/skew wait.
- Node B started with read-only root and empty disposable tmpfs local state.
- Node B recovery object reads: 19 (8056 bytes)
- Node B recovery object writes: 5 (898 bytes)
- Node B recovery query object-read delta: 2
- Node B recovery query object-write delta: 2
- Node B recovered rows: 64 (id range 100001..100064)
- Node B accepted a continuation insert after recovery.
- MinIO volume, network, node containers, client, and all temporary local state are removed by the EXIT cleanup trap.
## Result: PASS
- All group-commit and fresh-node recovery assertions passed.
