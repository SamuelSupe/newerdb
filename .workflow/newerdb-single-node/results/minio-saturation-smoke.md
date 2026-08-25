# OrbStack MinIO connection-saturation smoke

## Result

PASS: a real read-only `newerdbd` process backed by a disposable OrbStack MinIO served every configured OLTP round and enforced the 256-connection limit.

- Finished: 2026-08-24T06:13:40Z
- Gate profile: `smoke`.
- Build profile: `release` for the daemon, CLI, and benchmark runner.
- Read-only root filesystem: `true` (daemon container inspection).
- Configured SQL connection limit: `256`; sustained authenticated SQL sessions: `256`; active workers: `64`.
- 257th authenticated protocol connection: rejected with a non-zero CLI result while all 256 sessions were held.
- Fresh authenticated connection after baseline release: succeeded.
- Verified dataset preload: `100000` rows in `6603 ms`.
- Saturation/release gauges: `newerdb_active_connections saturated=256`, released=0`.
- Error classification: `conflict_retries=3`, `unrecovered_errors=0`, `protocol_errors=0`.
- Durable bytes under the unique MinIO prefix after the workload: `3472597`.
- Peak daemon RSS from 10-second samples: `0 KiB`.

### OLTP result

| rows | connections | active | round | duration | operations | errors | TPS | p50 | p95 | p99 | read p50 | read p95 | read p99 | update p50 | update p95 | update p99 |
|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| 100000 | 256 | 64 | 1 | 60s | 44073 | 0 | 733.4863001479384 | 83718us | 99000us | 116737us | 83757us | 105138us | 117815us | 83681us | 90975us | 111796us |

### Durable/object-store and transaction counters

| round | query errors | commits | WAL batches | WAL transactions | tx/WAL batch | object reads | object writes | object deletes | object operations/commit |
|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| 1 | 6.0 | 22025.0 | 3426.0 | 22017.0 | 6.426444833625219 | 9998.0 | 6867.0 | 0.0 | 0.7657207718501703 |

### CPU/memory observation

```text
newerdb-saturation-node-1787551918-6594	12.97%	3.098GiB / 15.66GiB	19.78%
newerdb-saturation-minio-1787551918-6594	5.49%	328MiB / 15.66GiB	2.04%
```
### Raw evidence

- Baseline JSON: `./target/minio-saturation-smoke-1787551918-6594/oltp-baseline.json`
- Baseline TSV: `./target/minio-saturation-smoke-1787551918-6594/oltp-baseline.tsv`
- Baseline log: `./target/minio-saturation-smoke-1787551918-6594/oltp-baseline.log`
- Saturation metrics: `./target/minio-saturation-smoke-1787551918-6594/metrics-saturated.prom`
- Release metrics: `./target/minio-saturation-smoke-1787551918-6594/metrics-released.prom`
- CPU/memory sample: `./target/minio-saturation-smoke-1787551918-6594/docker-stats-saturated.tsv`
- Continuous resource samples: `./target/minio-saturation-smoke-1787551918-6594/resource-samples.tsv`
- Durable-size evidence: `./target/minio-saturation-smoke-1787551918-6594/durable-size.json`
- 257th connection diagnostic: `./target/minio-saturation-smoke-1787551918-6594/connection-257.log`
- Post-release reconnect diagnostic: `./target/minio-saturation-smoke-1787551918-6594/reconnect.log`
- Cleanup check: `./target/minio-saturation-smoke-1787551918-6594/cleanup-check.txt`

### Scope boundary

This is a short 100,000-row × 256-connection × 64-active × one-round smoke only. It is not the requested 10,000,000-row × 256-connection × 64-active × 3-round × 600-second performance gate, nor a 1 TiB or three-round regression result.
MinIO credentials, bootstrap password, and per-run object-store prefix credentials were generated/injected ephemerally and are not recorded here. The MinIO volume, network, daemon, and client containers are removed by the trap; the raw benchmark artifacts remain under the target path above for inspection.
