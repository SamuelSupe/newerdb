# OrbStack MinIO connection-saturation smoke

## Result

PASS: a real read-only `newerdbd` process backed by a disposable OrbStack MinIO served every configured OLTP round and enforced the 256-connection limit.

- Finished: 2026-08-24T08:35:13Z
- Gate profile: `smoke`.
- Build profile: `release` for the daemon, CLI, and benchmark runner.
- Read-only root filesystem: `true` (daemon container inspection).
- Configured SQL connection limit: `256`; sustained authenticated SQL sessions: `256`; active workers: `64`.
- 257th authenticated protocol connection: rejected with a non-zero CLI result while all 256 sessions were held.
- Fresh authenticated connection after baseline release: succeeded.
- Verified dataset preload: `1000000` rows in `69124 ms`.
- Saturation/release gauges: `newerdb_active_connections saturated=256`, released=0`.
- Error classification: `conflict_retries=0`, `unrecovered_errors=0`, `protocol_errors=0`.
- Durable bytes under the unique MinIO prefix after the workload: `13759857`.
- Peak daemon RSS from kernel `VmRSS` samples every 10 seconds: `3822528 KiB`.

### OLTP result

| rows | connections | active | round | duration | operations | errors | TPS | p50 | p95 | p99 | read p50 | read p95 | read p99 | update p50 | update p95 | update p99 |
|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| 1000000 | 256 | 64 | 1 | 60s | 9384 | 0 | 155.39917849567638 | 405120us | 473441us | 549155us | 425756us | 481615us | 514741us | 361807us | 423344us | 1824286us |

### Durable/object-store and transaction counters

| round | query errors | commits | WAL batches | WAL transactions | tx/WAL batch | object reads | object writes | object deletes | object operations/commit |
|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| 1 | 0.0 | 4701.0 | 3520.0 | 4701.0 | 1.3355113636363636 | 10399.0 | 7053.0 | 0.0 | 3.712401616677303 |

### CPU/memory observation

```text
newerdb-saturation-node-groupcommit-qualification-1m-20260824	10.22%	3.155GiB / 15.66GiB	20.14%
newerdb-saturation-minio-groupcommit-qualification-1m-20260824	4.61%	307.5MiB / 15.66GiB	1.92%
```
### Raw evidence

- Baseline JSON: `./target/minio-groupcommit-qualification-1m/oltp-baseline.json`
- Baseline TSV: `./target/minio-groupcommit-qualification-1m/oltp-baseline.tsv`
- Baseline log: `./target/minio-groupcommit-qualification-1m/oltp-baseline.log`
- Saturation metrics: `./target/minio-groupcommit-qualification-1m/metrics-saturated.prom`
- Release metrics: `./target/minio-groupcommit-qualification-1m/metrics-released.prom`
- CPU/memory sample: `./target/minio-groupcommit-qualification-1m/docker-stats-saturated.tsv`
- Continuous resource samples: `./target/minio-groupcommit-qualification-1m/resource-samples.tsv`
- Resource-sampler diagnostics: `./target/minio-groupcommit-qualification-1m/resource-sampler-errors.log`
- Durable-size evidence: `./target/minio-groupcommit-qualification-1m/durable-size.json`
- 257th connection diagnostic: `./target/minio-groupcommit-qualification-1m/connection-257.log`
- Post-release reconnect diagnostic: `./target/minio-groupcommit-qualification-1m/reconnect.log`
- Cleanup check: `./target/minio-groupcommit-qualification-1m/cleanup-check.txt`

### Scope boundary

This is a short 1000000-row × 256-connection × 64-active × one-round smoke only. It is not the requested 10,000,000-row × 256-connection × 64-active × 3-round × 600-second performance gate, nor a 1 TiB or three-round regression result.
MinIO credentials, bootstrap password, and per-run object-store prefix credentials were generated/injected ephemerally and are not recorded here. The MinIO volume, network, daemon, and client containers are removed by the trap; the raw benchmark artifacts remain under the target path above for inspection.
