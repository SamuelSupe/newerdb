# OrbStack MinIO connection-saturation smoke

## Result

PASS: a real read-only `newerdbd` process backed by a disposable OrbStack MinIO served every configured OLTP round and enforced the 256-connection limit.

- Finished: 2026-08-24T13:29:43Z
- Gate profile: `smoke`.
- Build profile: `release` for the daemon, CLI, and benchmark runner.
- Read-only root filesystem: `true` (daemon container inspection).
- Configured SQL connection limit: `256`; sustained authenticated SQL sessions: `256`; active workers: `64`.
- 257th authenticated protocol connection: rejected with a non-zero CLI result while all 256 sessions were held.
- Fresh authenticated connection after baseline release: succeeded.
- Verified dataset preload: `2000` rows in `295 ms`.
- Saturation/release gauges: `newerdb_active_connections saturated=256`, released=0`.
- Error classification: `conflict_retries=20`, `unrecovered_errors=0`, `protocol_errors=0`.
- Durable bytes under the unique MinIO prefix after the workload: `162796`.
- Peak daemon RSS from kernel `VmRSS` samples every 10 seconds: `3094220 KiB`.

### OLTP result

| rows | connections | active | round | duration | operations | errors | TPS | p50 | p95 | p99 | read p50 | read p95 | read p99 | update p50 | update p95 | update p99 |
|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| 2000 | 256 | 64 | 1 | 5s | 3821 | 0 | 752.2549434520233 | 84180us | 87634us | 100049us | 84268us | 87416us | 89868us | 84118us | 87964us | 172234us |

### Durable/object-store and transaction counters

| round | query errors | commits | WAL batches | WAL transactions | tx/WAL batch | object reads | object writes | object deletes | object operations/commit |
|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| 1 | 40.0 | 1902.0 | 209.0 | 1902.0 | 9.10047846889952 | 418.0 | 418.0 | 0.0 | 0.4395373291272345 |

### CPU/memory observation

```text
newerdb-saturation-node-relative-path-launch-smoke-20260824	13.86%	2.953GiB / 15.66GiB	18.85%
newerdb-saturation-minio-relative-path-launch-smoke-20260824	22.86%	333.2MiB / 15.66GiB	2.08%
```
### Raw evidence

- Baseline JSON: `./target/minio-relative-path-launch-smoke-20260824/oltp-baseline.json`
- Baseline TSV: `./target/minio-relative-path-launch-smoke-20260824/oltp-baseline.tsv`
- Baseline log: `./target/minio-relative-path-launch-smoke-20260824/oltp-baseline.log`
- Saturation metrics: `./target/minio-relative-path-launch-smoke-20260824/metrics-saturated.prom`
- Release metrics: `./target/minio-relative-path-launch-smoke-20260824/metrics-released.prom`
- CPU/memory sample: `./target/minio-relative-path-launch-smoke-20260824/docker-stats-saturated.tsv`
- Continuous resource samples: `./target/minio-relative-path-launch-smoke-20260824/resource-samples.tsv`
- Resource-sampler diagnostics: `./target/minio-relative-path-launch-smoke-20260824/resource-sampler-errors.log`
- Durable-size evidence: `./target/minio-relative-path-launch-smoke-20260824/durable-size.json`
- 257th connection diagnostic: `./target/minio-relative-path-launch-smoke-20260824/connection-257.log`
- Post-release reconnect diagnostic: `./target/minio-relative-path-launch-smoke-20260824/reconnect.log`
- Cleanup check: `./target/minio-relative-path-launch-smoke-20260824/cleanup-check.txt`

### Scope boundary

This is a short 2000-row × 256-connection × 64-active × one-round smoke only. It is not the requested 10,000,000-row × 256-connection × 64-active × 3-round × 600-second performance gate, nor a 1 TiB or three-round regression result.
MinIO credentials, bootstrap password, and per-run object-store prefix credentials were generated/injected ephemerally and are not recorded here. The MinIO volume, network, daemon, and client containers are removed by the trap; the raw benchmark artifacts remain under the target path above for inspection.
