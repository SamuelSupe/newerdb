# OrbStack MinIO connection-saturation smoke

## Result

PASS: a real read-only `newerdbd` process backed by a disposable OrbStack MinIO served every configured OLTP round and enforced the 256-connection limit.

- Finished: 2026-08-24T07:10:53Z
- Gate profile: `smoke`.
- Build profile: `release` for the daemon, CLI, and benchmark runner.
- Read-only root filesystem: `true` (daemon container inspection).
- Configured SQL connection limit: `256`; sustained authenticated SQL sessions: `256`; active workers: `64`.
- 257th authenticated protocol connection: rejected with a non-zero CLI result while all 256 sessions were held.
- Fresh authenticated connection after baseline release: succeeded.
- Verified dataset preload: `1000000` rows in `72499 ms`.
- Saturation/release gauges: `newerdb_active_connections saturated=256`, released=0`.
- Error classification: `conflict_retries=1`, `unrecovered_errors=0`, `protocol_errors=0`.
- Durable bytes under the unique MinIO prefix after the workload: `12821581`.
- Peak daemon RSS from kernel `VmRSS` samples every 10 seconds: `4254824 KiB`.

### OLTP result

| rows | connections | active | round | duration | operations | errors | TPS | p50 | p95 | p99 | read p50 | read p95 | read p99 | update p50 | update p95 | update p99 |
|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| 1000000 | 256 | 64 | 1 | 60s | 10911 | 0 | 179.9611517906162 | 332021us | 656705us | 748972us | 442728us | 677384us | 743956us | 253767us | 589405us | 944890us |

### Durable/object-store and transaction counters

| round | query errors | commits | WAL batches | WAL transactions | tx/WAL batch | object reads | object writes | object deletes | object operations/commit |
|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| 1 | 2.0 | 5453.0 | 1041.0 | 5453.0 | 5.238232468780019 | 4941.0 | 2096.0 | 0.0 | 1.2904823033192738 |

### CPU/memory observation

```text
newerdb-saturation-node-1787555288-17485	12.54%	3.192GiB / 15.66GiB	20.38%
newerdb-saturation-minio-1787555288-17485	6.55%	313.4MiB / 15.66GiB	1.95%
```
### Raw evidence

- Baseline JSON: `./target/minio-insert-keyload-qualification-1m/oltp-baseline.json`
- Baseline TSV: `./target/minio-insert-keyload-qualification-1m/oltp-baseline.tsv`
- Baseline log: `./target/minio-insert-keyload-qualification-1m/oltp-baseline.log`
- Saturation metrics: `./target/minio-insert-keyload-qualification-1m/metrics-saturated.prom`
- Release metrics: `./target/minio-insert-keyload-qualification-1m/metrics-released.prom`
- CPU/memory sample: `./target/minio-insert-keyload-qualification-1m/docker-stats-saturated.tsv`
- Continuous resource samples: `./target/minio-insert-keyload-qualification-1m/resource-samples.tsv`
- Resource-sampler diagnostics: `./target/minio-insert-keyload-qualification-1m/resource-sampler-errors.log`
- Durable-size evidence: `./target/minio-insert-keyload-qualification-1m/durable-size.json`
- 257th connection diagnostic: `./target/minio-insert-keyload-qualification-1m/connection-257.log`
- Post-release reconnect diagnostic: `./target/minio-insert-keyload-qualification-1m/reconnect.log`
- Cleanup check: `./target/minio-insert-keyload-qualification-1m/cleanup-check.txt`

### Scope boundary

This is a short 100,000-row × 256-connection × 64-active × one-round smoke only. It is not the requested 10,000,000-row × 256-connection × 64-active × 3-round × 600-second performance gate, nor a 1 TiB or three-round regression result.
MinIO credentials, bootstrap password, and per-run object-store prefix credentials were generated/injected ephemerally and are not recorded here. The MinIO volume, network, daemon, and client containers are removed by the trap; the raw benchmark artifacts remain under the target path above for inspection.
