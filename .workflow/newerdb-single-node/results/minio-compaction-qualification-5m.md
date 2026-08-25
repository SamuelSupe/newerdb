# OrbStack MinIO connection-saturation smoke

## Result

PASS: a real read-only `newerdbd` process backed by a disposable OrbStack MinIO served every configured OLTP round and enforced the 256-connection limit.

- Finished: 2026-08-24T07:59:24Z
- Gate profile: `smoke`.
- Build profile: `release` for the daemon, CLI, and benchmark runner.
- Read-only root filesystem: `true` (daemon container inspection).
- Configured SQL connection limit: `256`; sustained authenticated SQL sessions: `256`; active workers: `64`.
- 257th authenticated protocol connection: rejected with a non-zero CLI result while all 256 sessions were held.
- Fresh authenticated connection after baseline release: succeeded.
- Verified dataset preload: `5500000` rows in `1220150 ms`.
- Saturation/release gauges: `newerdb_active_connections saturated=256`, released=0`.
- Error classification: `conflict_retries=0`, `unrecovered_errors=0`, `protocol_errors=0`.
- Durable bytes under the unique MinIO prefix after the workload: `168388543`.
- Peak daemon RSS from kernel `VmRSS` samples every 10 seconds: `6691876 KiB`.

### OLTP result

| rows | connections | active | round | duration | operations | errors | TPS | p50 | p95 | p99 | read p50 | read p95 | read p99 | update p50 | update p95 | update p99 |
|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| 5500000 | 256 | 64 | 1 | 60s | 1425 | 0 | 22.816921577743383 | 2101320us | 6662554us | 8151464us | 1738144us | 5909191us | 7846897us | 2452603us | 7342831us | 8204345us |

### Durable/object-store and transaction counters

| round | query errors | commits | WAL batches | WAL transactions | tx/WAL batch | object reads | object writes | object deletes | object operations/commit |
|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| 1 | 0.0 | 728.0 | 232.0 | 727.0 | 3.1336206896551726 | 1041.0 | 475.0 | 0.0 | 2.0824175824175826 |

### CPU/memory observation

```text
newerdb-saturation-node-compaction-qualification-5m-20260824-r2	36.59%	3.155GiB / 15.66GiB	20.14%
newerdb-saturation-minio-compaction-qualification-5m-20260824-r2	20.49%	219MiB / 15.66GiB	1.37%
```
### Raw evidence

- Baseline JSON: `./target/minio-compaction-qualification-5m-r2/oltp-baseline.json`
- Baseline TSV: `./target/minio-compaction-qualification-5m-r2/oltp-baseline.tsv`
- Baseline log: `./target/minio-compaction-qualification-5m-r2/oltp-baseline.log`
- Saturation metrics: `./target/minio-compaction-qualification-5m-r2/metrics-saturated.prom`
- Release metrics: `./target/minio-compaction-qualification-5m-r2/metrics-released.prom`
- CPU/memory sample: `./target/minio-compaction-qualification-5m-r2/docker-stats-saturated.tsv`
- Continuous resource samples: `./target/minio-compaction-qualification-5m-r2/resource-samples.tsv`
- Resource-sampler diagnostics: `./target/minio-compaction-qualification-5m-r2/resource-sampler-errors.log`
- Durable-size evidence: `./target/minio-compaction-qualification-5m-r2/durable-size.json`
- 257th connection diagnostic: `./target/minio-compaction-qualification-5m-r2/connection-257.log`
- Post-release reconnect diagnostic: `./target/minio-compaction-qualification-5m-r2/reconnect.log`
- Cleanup check: `./target/minio-compaction-qualification-5m-r2/cleanup-check.txt`

### Scope boundary

This is a short 5500000-row × 256-connection × 64-active × one-round smoke only. It is not the requested 10,000,000-row × 256-connection × 64-active × 3-round × 600-second performance gate, nor a 1 TiB or three-round regression result.
MinIO credentials, bootstrap password, and per-run object-store prefix credentials were generated/injected ephemerally and are not recorded here. The MinIO volume, network, daemon, and client containers are removed by the trap; the raw benchmark artifacts remain under the target path above for inspection.
