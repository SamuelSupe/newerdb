# OrbStack MinIO connection-saturation smoke

## Result

PASS: a real read-only `newerdbd` process backed by a disposable OrbStack MinIO served every configured OLTP round and enforced the 256-connection limit.

- Finished: 2026-08-24T08:21:22Z
- Gate profile: `smoke`.
- Build profile: `release` for the daemon, CLI, and benchmark runner.
- Read-only root filesystem: `true` (daemon container inspection).
- Configured SQL connection limit: `256`; sustained authenticated SQL sessions: `256`; active workers: `64`.
- 257th authenticated protocol connection: rejected with a non-zero CLI result while all 256 sessions were held.
- Fresh authenticated connection after baseline release: succeeded.
- Verified dataset preload: `1000000` rows in `68922 ms`.
- Saturation/release gauges: `newerdb_active_connections saturated=256`, released=0`.
- Error classification: `conflict_retries=0`, `unrecovered_errors=0`, `protocol_errors=0`.
- Durable bytes under the unique MinIO prefix after the workload: `13915700`.
- Peak daemon RSS from kernel `VmRSS` samples every 10 seconds: `3618968 KiB`.

### OLTP result

| rows | connections | active | round | duration | operations | errors | TPS | p50 | p95 | p99 | read p50 | read p95 | read p99 | update p50 | update p95 | update p99 |
|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| 1000000 | 256 | 64 | 1 | 60s | 9440 | 0 | 156.19107331373982 | 397431us | 489751us | 763706us | 413918us | 501858us | 672935us | 350623us | 452160us | 2096143us |

### Durable/object-store and transaction counters

| round | query errors | commits | WAL batches | WAL transactions | tx/WAL batch | object reads | object writes | object deletes | object operations/commit |
|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| 1 | 0.0 | 4730.0 | 3878.0 | 4730.0 | 1.219700876740588 | 11502.0 | 7769.0 | 0.0 | 4.074207188160677 |

### CPU/memory observation

```text
newerdb-saturation-node-point-binary-qualification-1m-20260824	10.57%	2.922GiB / 15.66GiB	18.66%
newerdb-saturation-minio-point-binary-qualification-1m-20260824	7.82%	248.3MiB / 15.66GiB	1.55%
```
### Raw evidence

- Baseline JSON: `./target/minio-point-binary-qualification-1m/oltp-baseline.json`
- Baseline TSV: `./target/minio-point-binary-qualification-1m/oltp-baseline.tsv`
- Baseline log: `./target/minio-point-binary-qualification-1m/oltp-baseline.log`
- Saturation metrics: `./target/minio-point-binary-qualification-1m/metrics-saturated.prom`
- Release metrics: `./target/minio-point-binary-qualification-1m/metrics-released.prom`
- CPU/memory sample: `./target/minio-point-binary-qualification-1m/docker-stats-saturated.tsv`
- Continuous resource samples: `./target/minio-point-binary-qualification-1m/resource-samples.tsv`
- Resource-sampler diagnostics: `./target/minio-point-binary-qualification-1m/resource-sampler-errors.log`
- Durable-size evidence: `./target/minio-point-binary-qualification-1m/durable-size.json`
- 257th connection diagnostic: `./target/minio-point-binary-qualification-1m/connection-257.log`
- Post-release reconnect diagnostic: `./target/minio-point-binary-qualification-1m/reconnect.log`
- Cleanup check: `./target/minio-point-binary-qualification-1m/cleanup-check.txt`

### Scope boundary

This is a short 1000000-row × 256-connection × 64-active × one-round smoke only. It is not the requested 10,000,000-row × 256-connection × 64-active × 3-round × 600-second performance gate, nor a 1 TiB or three-round regression result.
MinIO credentials, bootstrap password, and per-run object-store prefix credentials were generated/injected ephemerally and are not recorded here. The MinIO volume, network, daemon, and client containers are removed by the trap; the raw benchmark artifacts remain under the target path above for inspection.
