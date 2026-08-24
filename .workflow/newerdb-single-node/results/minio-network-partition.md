# OrbStack MinIO stale-holder network partition acceptance

- Started: 2026-08-23T09:21:39Z
- Docker context: orbstack
- Docker server: 29.4.0
- Images: rust:1.97.1-bookworm, minio/minio:RELEASE.2025-07-23T15-54-02Z, minio/mc:RELEASE.2025-08-13T08-35-41Z
- Storage network: isolated MinIO/S3 data plane
- Control network: SQL and health path retained for node A after partition
- Durable backend: MinIO/S3 only; daemon roots are read-only with disposable local state
- Credentials: random process-environment values, intentionally omitted
- Scope: one deterministic Docker-network partition; this does not model every S3 packet-loss or split-brain failure mode

## Assertions
- Node A became ready and committed baseline rows id=1 and id=2.
- Durable system head ETag before partition: 70f65effd325f28db6317b23d59d5161 (captured from MinIO stat JSON).
- Node A storage network disconnected while its control network remained attached.
- Node A renewal loss was observed as /readyz HTTP 503 body fenced and the fenced health metric.
- Partition-period A write returned structured SQLSTATE `57P03`; no INSERT/COMMIT
  succeeded.
- After the configured 40-second lease/skew wait, node B became the only ready
  holder while node A remained not ready; the durable fencing epoch advanced
  from 1 to 2.
- Reconnected A write returned structured SQLSTATE `57P03`; no INSERT/COMMIT
  succeeded and the stale holder remained fenced.
- Final node B query contains exactly baseline A rows plus committed-on-b; neither stale A attempt is present.
- Durable system head ETag changed after B's continuation (70f65effd325f28db6317b23d59d5161 -> 0176b76d2ac62365267e299c25274572), confirming a new CAS-published state.
- MinIO object listing contains both _system and databases trees.
- The acceptance script exited `0`; cleanup removes both unique Docker
  networks, the MinIO volume, containers, temporary target, configs, and
  scratch paths via the EXIT trap.
## Result: PASS
- All dual-network partition, stale-holder fencing, takeover, and cleanup assertions passed.
