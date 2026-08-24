# OrbStack MinIO connection-saturation smoke

## Result

PASS: a real read-only `newerdbd` process backed by a disposable OrbStack MinIO served the ignored OLTP baseline and enforced the 256-connection limit.

- Finished: 2026-08-23T16:30:25Z
- Build profile: `release` for the daemon, CLI, and benchmark runner.
- Read-only root filesystem: `true` (daemon container inspection).
- Configured SQL connection limit: `256`; sustained authenticated SQL sessions: `256`; active workers: `64`.
- 257th authenticated protocol connection: rejected with a non-zero CLI result while all 256 sessions were held.
- Fresh authenticated connection after baseline release: succeeded.
- Saturation/release gauges: `newerdb_active_connections saturated=256`, released=0`.
- Error classification: `conflict_retries=0`, `unrecovered_errors=0`, `protocol_errors=0`, `sqlstate_errors={}`, `rollback_sqlstate_errors={}`.

### OLTP result

| rows | connections | active | rounds | duration | operations | errors | conflict retries | unrecovered errors | protocol errors | TPS | p50 | p95 | p99 |
|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| 100000 | 256 | 64 | 1 | 60s | 6632 | 0 | 0 | 0 | 0 | 109.448 | 574064us | 1188256us | 1244716us |

### Durable/object-store and transaction counters

| query errors | commits | WAL batches | WAL transactions | object reads | object writes | object deletes | object operations/commit |
|---:|---:|---:|---:|---:|---:|---:|---:|
| 0.0 | 3332.0 | 151.0 | 3332.0 | 525.0 | 317.0 | 0.0 | 0.2527010804321729 |

### CPU/memory observation

```text
newerdb-saturation-node-1787502504-66841	11.68%	2.858GiB / 15.66GiB	18.25%
newerdb-saturation-minio-1787502504-66841	4.26%	315.4MiB / 15.66GiB	1.97%
```
### Raw evidence

- Baseline JSON: `/Users/livesite/Documents/ChatGPT/newerdb/target/minio-saturation-smoke-1787502504-66841/oltp-baseline.json`
- Baseline TSV: `/Users/livesite/Documents/ChatGPT/newerdb/target/minio-saturation-smoke-1787502504-66841/oltp-baseline.tsv`
- Baseline log: `/Users/livesite/Documents/ChatGPT/newerdb/target/minio-saturation-smoke-1787502504-66841/oltp-baseline.log`
- Saturation metrics: `/Users/livesite/Documents/ChatGPT/newerdb/target/minio-saturation-smoke-1787502504-66841/metrics-saturated.prom`
- Release metrics: `/Users/livesite/Documents/ChatGPT/newerdb/target/minio-saturation-smoke-1787502504-66841/metrics-released.prom`
- CPU/memory sample: `/Users/livesite/Documents/ChatGPT/newerdb/target/minio-saturation-smoke-1787502504-66841/docker-stats-saturated.tsv`
- 257th connection diagnostic: `/Users/livesite/Documents/ChatGPT/newerdb/target/minio-saturation-smoke-1787502504-66841/connection-257.log`
- Post-release reconnect diagnostic: `/Users/livesite/Documents/ChatGPT/newerdb/target/minio-saturation-smoke-1787502504-66841/reconnect.log`
- Cleanup check: `/Users/livesite/Documents/ChatGPT/newerdb/target/minio-saturation-smoke-1787502504-66841/cleanup-check.txt`

### Scope boundary

This is a short 100,000-row × 256-connection × 64-active × one-round smoke only. It is not the requested 10,000,000-row × 256-connection × 64-active × 3-round × 600-second performance gate, nor a 1 TiB or three-round regression result.
MinIO credentials, bootstrap password, and per-run object-store prefix credentials were generated/injected ephemerally and are not recorded here. The MinIO volume, network, daemon, and client containers are removed by the trap; the raw benchmark artifacts remain under the target path above for inspection.
