# OrbStack MinIO connection-saturation smoke (4C8G short; pending review)

## Result

**RECORDED SHORT EVIDENCE — PENDING 4C8G QUALIFICATION REVIEW; NOT A FORMAL
PASS.** A real read-only `newerdbd` process backed by a disposable OrbStack
MinIO served every configured OLTP round and enforced the 256-connection limit.

- Finished: 2026-08-27T07:50:18Z
- Gate profile: `smoke`.
- Build profile: `release` for the daemon, CLI, and benchmark runner.
- Read-only root filesystem: `true` (daemon container inspection).
- Configured SQL connection limit: `256`; sustained authenticated SQL sessions: `256`; active workers: `64`.
- 257th authenticated protocol connection: rejected with a non-zero CLI result while all 256 sessions were held.
- Fresh authenticated connection after baseline release: succeeded.
- Verified dataset preload: `1000000` rows in `117569 ms`.
- Saturation/release gauges: `newerdb_active_connections saturated=256`, released=0`.
- Error classification: `conflict_retries=1`, `unrecovered_errors=0`, `protocol_errors=0`.
- Durable bytes under the unique MinIO prefix after the workload: `15329310`.
- Peak daemon RSS from kernel `VmRSS` samples every 10 seconds: `1248268 KiB`.
- Minimum OrbStack `MemAvailable` during the sampled run: `7871284 KiB`.
- NewerDB cgroup contract: exactly `4 CPU/8 GiB` with read-only root
  filesystem; MinIO is the separate durable backend.

### OLTP result

| rows | connections | active | round | duration | operations | errors | TPS | p50 | p95 | p99 | read p50 | read p95 | read p99 | update p50 | update p95 | update p99 |
|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| 1000000 | 256 | 64 | 1 | 60s | 29505 | 0 | 490.5763547686768 | 87029us | 164214us | 1216907us | 86671us | 129938us | 1215724us | 87948us | 189292us | 2943303us |

### Durable/object-store and transaction counters

| round | query errors | commits | WAL batches | WAL transactions | tx/WAL batch | object reads | object writes | object deletes | object operations/commit |
|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| 1 | 2.0 | 14753.0 | 1298.0 | 14752.0 | 11.36517719568567 | 548.0 | 2621.0 | 0.0 | 0.2148037687250051 |

### CPU/memory observation

```text
newerdb-saturation-node-v020-4c8g-short-r1-20260827	28.93%	512.9MiB / 8GiB	6.26%
newerdb-saturation-minio-v020-4c8g-short-r1-20260827	4.63%	307.8MiB / 15.66GiB	1.92%
```
### Raw evidence

- Baseline JSON: `target/v020-4c8g-short-r1/oltp-baseline.json`
- Baseline TSV: `target/v020-4c8g-short-r1/oltp-baseline.tsv`
- Baseline log: `target/v020-4c8g-short-r1/oltp-baseline.log`
- Saturation metrics: `target/v020-4c8g-short-r1/metrics-saturated.prom`
- Release metrics: `target/v020-4c8g-short-r1/metrics-released.prom`
- CPU/memory sample: `target/v020-4c8g-short-r1/docker-stats-saturated.tsv`
- NewerDB cgroup contract: `target/v020-4c8g-short-r1/node-resource-config.json`
- Continuous resource samples: `target/v020-4c8g-short-r1/resource-samples.tsv`
- Resource-sampler diagnostics: `target/v020-4c8g-short-r1/resource-sampler-errors.log`
- Competing-container evidence: `target/v020-4c8g-short-r1/environment-pressure.log`
- Daemon container state: `target/v020-4c8g-short-r1/node-container-state.json`
- Baseline container state: `target/v020-4c8g-short-r1/baseline-container-state.json`
- MinIO container state: `target/v020-4c8g-short-r1/minio-container-state.json`
- Durable-size evidence: `target/v020-4c8g-short-r1/durable-size.json`
- 257th connection diagnostic: `target/v020-4c8g-short-r1/connection-257.log`
- Post-release reconnect diagnostic: `target/v020-4c8g-short-r1/reconnect.log`
- Cleanup check: `target/v020-4c8g-short-r1/cleanup-check.txt`

### Scope boundary

This is a 4 CPU/8 GiB short 1000000-row × 256-connection × 64-active ×
one-round smoke only, retained as pending qualification evidence. It is not the
requested 10,000,000-row × 256-connection × 64-active × 3-round × 600-second
performance gate. The intentionally excluded 1 TiB case is not part of v0.2.
MinIO credentials, bootstrap password, and per-run object-store prefix credentials were generated/injected ephemerally and are not recorded here. The MinIO volume, network, daemon, and client containers are removed by the trap; the raw benchmark artifacts remain under the target path above for inspection.
