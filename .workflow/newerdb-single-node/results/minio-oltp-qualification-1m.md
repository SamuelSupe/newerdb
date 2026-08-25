# OrbStack MinIO connection-saturation smoke

## Result

PASS: a real read-only `newerdbd` process backed by a disposable OrbStack MinIO served every configured OLTP round and enforced the 256-connection limit.

- Finished: 2026-08-24T06:45:51Z
- Gate profile: `smoke`.
- Build profile: `release` for the daemon, CLI, and benchmark runner.
- Read-only root filesystem: `true` (daemon container inspection).
- Configured SQL connection limit: `256`; sustained authenticated SQL sessions: `256`; active workers: `64`.
- 257th authenticated protocol connection: rejected with a non-zero CLI result while all 256 sessions were held.
- Fresh authenticated connection after baseline release: succeeded.
- Verified dataset preload: `1000000` rows in `176774 ms`.
- Saturation/release gauges: `newerdb_active_connections saturated=256`, released=0`.
- Error classification: `conflict_retries=0`, `unrecovered_errors=0`, `protocol_errors=0`.
- Durable bytes under the unique MinIO prefix after the workload: `13284968`.
- Peak daemon RSS from kernel `VmRSS` samples every 10 seconds: `4500556 KiB`.

### OLTP result

| rows | connections | active | round | duration | operations | errors | TPS | p50 | p95 | p99 | read p50 | read p95 | read p99 | update p50 | update p95 | update p99 |
|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| 1000000 | 256 | 64 | 1 | 120s | 18595 | 0 | 154.68251453965112 | 388051us | 789535us | 940747us | 494271us | 803604us | 879447us | 301835us | 744041us | 1081206us |

### Durable/object-store and transaction counters

| round | query errors | commits | WAL batches | WAL transactions | tx/WAL batch | object reads | object writes | object deletes | object operations/commit |
|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| 1 | 0.0 | 9305.0 | 1814.0 | 9303.0 | 5.128445424476295 | 8487.0 | 3647.0 | 0.0 | 1.3040300913487373 |

### CPU/memory observation

```text
newerdb-saturation-node-1787553630-13373	12.59%	2.598GiB / 15.66GiB	16.59%
newerdb-saturation-minio-1787553630-13373	9.99%	312.3MiB / 15.66GiB	1.95%
```
### Raw evidence

- Baseline JSON: `./target/minio-oltp-qualification-1m-v4/oltp-baseline.json`
- Baseline TSV: `./target/minio-oltp-qualification-1m-v4/oltp-baseline.tsv`
- Baseline log: `./target/minio-oltp-qualification-1m-v4/oltp-baseline.log`
- Saturation metrics: `./target/minio-oltp-qualification-1m-v4/metrics-saturated.prom`
- Release metrics: `./target/minio-oltp-qualification-1m-v4/metrics-released.prom`
- CPU/memory sample: `./target/minio-oltp-qualification-1m-v4/docker-stats-saturated.tsv`
- Continuous resource samples: `./target/minio-oltp-qualification-1m-v4/resource-samples.tsv`
- Resource-sampler diagnostics: `./target/minio-oltp-qualification-1m-v4/resource-sampler-errors.log`
- Durable-size evidence: `./target/minio-oltp-qualification-1m-v4/durable-size.json`
- 257th connection diagnostic: `./target/minio-oltp-qualification-1m-v4/connection-257.log`
- Post-release reconnect diagnostic: `./target/minio-oltp-qualification-1m-v4/reconnect.log`
- Cleanup check: `./target/minio-oltp-qualification-1m-v4/cleanup-check.txt`

### Scope boundary

This is a short 100,000-row × 256-connection × 64-active × one-round smoke only. It is not the requested 10,000,000-row × 256-connection × 64-active × 3-round × 600-second performance gate, nor a 1 TiB or three-round regression result.
MinIO credentials, bootstrap password, and per-run object-store prefix credentials were generated/injected ephemerally and are not recorded here. The MinIO volume, network, daemon, and client containers are removed by the trap; the raw benchmark artifacts remain under the target path above for inspection.
