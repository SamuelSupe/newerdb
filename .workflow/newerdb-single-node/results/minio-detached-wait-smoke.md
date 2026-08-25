# OrbStack MinIO connection-saturation smoke

## Result

PASS: a real read-only `newerdbd` process backed by a disposable OrbStack MinIO served every configured OLTP round and enforced the 256-connection limit.

- Finished: 2026-08-24T11:21:13Z
- Gate profile: `smoke`.
- Build profile: `release` for the daemon, CLI, and benchmark runner.
- Read-only root filesystem: `true` (daemon container inspection).
- Configured SQL connection limit: `256`; sustained authenticated SQL sessions: `256`; active workers: `64`.
- 257th authenticated protocol connection: rejected with a non-zero CLI result while all 256 sessions were held.
- Fresh authenticated connection after baseline release: succeeded.
- Verified dataset preload: `100000` rows in `6969 ms`.
- Saturation/release gauges: `newerdb_active_connections saturated=256`, released=0`.
- Error classification: `conflict_retries=0`, `unrecovered_errors=0`, `protocol_errors=0`.
- Durable bytes under the unique MinIO prefix after the workload: `3445801`.
- Peak daemon RSS from kernel `VmRSS` samples every 10 seconds: `3113204 KiB`.

### OLTP result

| rows | connections | active | round | duration | operations | errors | TPS | p50 | p95 | p99 | read p50 | read p95 | read p99 | update p50 | update p95 | update p99 |
|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| 100000 | 256 | 64 | 1 | 60s | 44900 | 0 | 747.2778163829624 | 84312us | 88099us | 93607us | 84372us | 88087us | 90823us | 84255us | 88112us | 98106us |

### Durable/object-store and transaction counters

| round | query errors | commits | WAL batches | WAL transactions | tx/WAL batch | object reads | object writes | object deletes | object operations/commit |
|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| 1 | 0.0 | 22447.0 | 3286.0 | 22447.0 | 6.831101643335362 | 9420.0 | 6587.0 | 0.0 | 0.7131019735376665 |

### CPU/memory observation

```text
newerdb-saturation-node-detached-wait-smoke-20260824	21.37%	3.266GiB / 15.66GiB	20.85%
newerdb-saturation-minio-detached-wait-smoke-20260824	8.17%	312MiB / 15.66GiB	1.95%
```
### Raw evidence

- Baseline JSON: `./target/minio-detached-wait-smoke-20260824/oltp-baseline.json`
- Baseline TSV: `./target/minio-detached-wait-smoke-20260824/oltp-baseline.tsv`
- Baseline log: `./target/minio-detached-wait-smoke-20260824/oltp-baseline.log`
- Saturation metrics: `./target/minio-detached-wait-smoke-20260824/metrics-saturated.prom`
- Release metrics: `./target/minio-detached-wait-smoke-20260824/metrics-released.prom`
- CPU/memory sample: `./target/minio-detached-wait-smoke-20260824/docker-stats-saturated.tsv`
- Continuous resource samples: `./target/minio-detached-wait-smoke-20260824/resource-samples.tsv`
- Resource-sampler diagnostics: `./target/minio-detached-wait-smoke-20260824/resource-sampler-errors.log`
- Durable-size evidence: `./target/minio-detached-wait-smoke-20260824/durable-size.json`
- 257th connection diagnostic: `./target/minio-detached-wait-smoke-20260824/connection-257.log`
- Post-release reconnect diagnostic: `./target/minio-detached-wait-smoke-20260824/reconnect.log`
- Cleanup check: `./target/minio-detached-wait-smoke-20260824/cleanup-check.txt`

### Scope boundary

This is a short 100000-row × 256-connection × 64-active × one-round smoke only. It is not the requested 10,000,000-row × 256-connection × 64-active × 3-round × 600-second performance gate, nor a 1 TiB or three-round regression result.
MinIO credentials, bootstrap password, and per-run object-store prefix credentials were generated/injected ephemerally and are not recorded here. The MinIO volume, network, daemon, and client containers are removed by the trap; the raw benchmark artifacts remain under the target path above for inspection.
