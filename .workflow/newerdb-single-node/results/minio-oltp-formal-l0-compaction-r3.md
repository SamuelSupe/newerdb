# OrbStack MinIO formal OLTP gate

## Result

PASS: a real read-only `newerdbd` process backed by a disposable OrbStack MinIO served every configured OLTP round and enforced the 256-connection limit.

- Finished: 2026-08-24T14:42:50Z
- Gate profile: `formal`.
- Build profile: `release` for the daemon, CLI, and benchmark runner.
- Read-only root filesystem: `true` (daemon container inspection).
- Configured SQL connection limit: `256`; sustained authenticated SQL sessions: `256`; active workers: `64`.
- 257th authenticated protocol connection: rejected with a non-zero CLI result while all 256 sessions were held.
- Fresh authenticated connection after baseline release: succeeded.
- Verified dataset preload: `10000000` rows in `881441 ms`.
- Saturation/release gauges: `newerdb_active_connections saturated=256`, released=0`.
- Error classification: `conflict_retries=2`, `unrecovered_errors=0`, `protocol_errors=0`.
- Durable bytes under the unique MinIO prefix after the workload: `1252440087`.
- Peak daemon RSS from kernel `VmRSS` samples every 10 seconds: `8116436 KiB`.
- Node-A stop through lease expiry and fresh-node readiness: `38s`; representative point read/write passed.
- Stability reference: three-round median TPS `400.5077269120214` and median p95 `256800us`; every round stayed within the directional 15% guard.

### OLTP result

| rows | connections | active | round | duration | operations | errors | TPS | p50 | p95 | p99 | read p50 | read p95 | read p99 | update p50 | update p95 | update p99 |
|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| 10000000 | 256 | 64 | 1 | 600s | 237054 | 0 | 394.9714018858095 | 142947us | 277817us | 979790us | 157378us | 297020us | 963773us | 125901us | 258690us | 1072048us |
| 10000000 | 256 | 64 | 2 | 600s | 240382 | 0 | 400.5077269120214 | 154063us | 256800us | 347306us | 170387us | 270196us | 360510us | 134961us | 242881us | 326472us |
| 10000000 | 256 | 64 | 3 | 600s | 240550 | 0 | 400.8078872717905 | 155076us | 245787us | 329100us | 172395us | 255834us | 344152us | 135984us | 232123us | 309964us |

### Durable/object-store and transaction counters

| round | query errors | commits | WAL batches | WAL transactions | tx/WAL batch | object reads | object writes | object deletes | object operations/commit |
|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| 1 | 2.0 | 118531.0 | 20325.0 | 117521.0 | 5.782091020910209 | 231554.0 | 42994.0 | 0.0 | 2.3162548194143304 |
| 2 | 2.0 | 120185.0 | 21954.0 | 120001.0 | 5.46601985970666 | 244316.0 | 46257.0 | 0.0 | 2.4177143570329074 |
| 3 | 0.0 | 120277.0 | 21857.0 | 120140.0 | 5.496637232923091 | 241038.0 | 45736.0 | 0.0 | 2.384279621207712 |

### CPU/memory observation

```text
newerdb-saturation-node-formal-l0-compaction-r3-20260824	20.59%	3.136GiB / 15.66GiB	20.02%
newerdb-saturation-minio-formal-l0-compaction-r3-20260824	7.49%	320.7MiB / 15.66GiB	2.00%
```
### Raw evidence

- Baseline JSON: `./target/minio-oltp-formal-l0-compaction-r3-20260824/oltp-baseline.json`
- Baseline TSV: `./target/minio-oltp-formal-l0-compaction-r3-20260824/oltp-baseline.tsv`
- Baseline log: `./target/minio-oltp-formal-l0-compaction-r3-20260824/oltp-baseline.log`
- Saturation metrics: `./target/minio-oltp-formal-l0-compaction-r3-20260824/metrics-saturated.prom`
- Release metrics: `./target/minio-oltp-formal-l0-compaction-r3-20260824/metrics-released.prom`
- CPU/memory sample: `./target/minio-oltp-formal-l0-compaction-r3-20260824/docker-stats-saturated.tsv`
- Continuous resource samples: `./target/minio-oltp-formal-l0-compaction-r3-20260824/resource-samples.tsv`
- Resource-sampler diagnostics: `./target/minio-oltp-formal-l0-compaction-r3-20260824/resource-sampler-errors.log`
- Durable-size evidence: `./target/minio-oltp-formal-l0-compaction-r3-20260824/durable-size.json`
- 257th connection diagnostic: `./target/minio-oltp-formal-l0-compaction-r3-20260824/connection-257.log`
- Post-release reconnect diagnostic: `./target/minio-oltp-formal-l0-compaction-r3-20260824/reconnect.log`
- Node-A daemon log: `./target/minio-oltp-formal-l0-compaction-r3-20260824/daemon-a.log`
- Fresh-node takeover probe: `./target/minio-oltp-formal-l0-compaction-r3-20260824/takeover.log`
- Post-takeover admin check: `./target/minio-oltp-formal-l0-compaction-r3-20260824/admin-check-after-takeover.log`
- Durable object inventory: `./target/minio-oltp-formal-l0-compaction-r3-20260824/object-inventory.txt`
- Post-takeover metrics: `./target/minio-oltp-formal-l0-compaction-r3-20260824/metrics-after-takeover.prom`
- Cleanup check: `./target/minio-oltp-formal-l0-compaction-r3-20260824/cleanup-check.txt`

### Scope boundary

This result closes only the configured 10,000,000-row × 256-connection × 64-active × 3-round × 600-second gate and its within-run 15% stability guard. It is not the 1 TiB/60-second takeover gate and is not a customer latency SLO.
MinIO credentials, bootstrap password, and per-run object-store prefix credentials were generated/injected ephemerally and are not recorded here. The MinIO volume, network, daemon, and client containers are removed by the trap; the raw benchmark artifacts remain under the target path above for inspection.
