# OrbStack MinIO connection-saturation smoke

## Result

Execution PASS: a real read-only `newerdbd` process backed by a disposable OrbStack MinIO served every configured OLTP round and enforced the 256-connection limit.

Release-gate disposition: `NOT_ACCEPTED / PERFORMANCE_FAILED`. The one-round smoke measured `20.698453441001856` TPS and `6658463us` p95, below the v0.2 admission thresholds of `380.483` TPS and `205440us` p95. This is an execution result, not a formal three-round admission run.

- Finished: 2026-08-27T15:14:44Z
- Gate profile: `smoke`.
- Build profile: `release` for the daemon, CLI, and benchmark runner.
- Environment: isolated arm64 Ubuntu 24.04 VM `newerdb-v020-perf8`, top cgroup `8` CPUs / `14 GiB`; exact NewerDB container contract `4` CPUs / `8 GiB`.
- TLS: host CA bundle was mounted read-only for Cargo and verified by the successful release build.
- Code path: current 512 KiB SST and level-sorted manifest binary point lookup implementation in the mounted checkout.
- Read-only root filesystem: `true` (daemon container inspection).
- Configured SQL connection limit: `256`; sustained authenticated SQL sessions: `256`; active workers: `64`.
- 257th authenticated protocol connection: rejected with a non-zero CLI result while all 256 sessions were held.
- Fresh authenticated connection after baseline release: succeeded.
- Verified dataset preload: `10000000` rows in `1887359 ms`.
- Saturation/release gauges: `newerdb_active_connections saturated=256`, released=0`.
- Error classification: `conflict_retries=0`, `unrecovered_errors=0`, `protocol_errors=0`.
- Durable bytes under the unique MinIO prefix after the workload: `1278333135`.
- Peak daemon RSS from kernel `VmRSS` samples every 10 seconds: `5136216 KiB`.
- Minimum OrbStack `MemAvailable` during the sampled run: `8580504 KiB`.

### OLTP result

| rows | connections | active | round | duration | operations | errors | TPS | p50 | p95 | p99 | read p50 | read p95 | read p99 | update p50 | update p95 | update p99 |
|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| 10000000 | 256 | 64 | 1 | 120s | 2492 | 0 | 20.698453441001856 | 2931551us | 6658463us | 10448464us | 2189329us | 4292086us | 7717891us | 3637738us | 7434747us | 10463930us |

### Durable/object-store and transaction counters

| round | query errors | commits | WAL batches | WAL transactions | tx/WAL batch | object reads | object writes | object deletes | object operations/commit |
|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| 1 | 0.0 | 1239.0 | 66.0 | 740.0 | 11.212121212121213 | 3888.0 | 2803.0 | 0.0 | 5.400322841000807 |

### CPU/memory observation

```text
newerdb-saturation-node-v020-sst-512k-indexed-diagnostic-4c8g-r11-20260827	27.76%	649.9MiB / 8GiB	7.93%
newerdb-saturation-minio-v020-sst-512k-indexed-diagnostic-4c8g-r11-20260827	3.63%	230.6MiB / 15.66GiB	1.44%
```
### Raw evidence

- Baseline JSON: `target/v020-sst-512k-indexed-diagnostic-4c8g-r11/oltp-baseline.json`
- Baseline TSV: `target/v020-sst-512k-indexed-diagnostic-4c8g-r11/oltp-baseline.tsv`
- Baseline log: `target/v020-sst-512k-indexed-diagnostic-4c8g-r11/oltp-baseline.log`
- Saturation metrics: `target/v020-sst-512k-indexed-diagnostic-4c8g-r11/metrics-saturated.prom`
- Release metrics: `target/v020-sst-512k-indexed-diagnostic-4c8g-r11/metrics-released.prom`
- CPU/memory sample: `target/v020-sst-512k-indexed-diagnostic-4c8g-r11/docker-stats-saturated.tsv`
- NewerDB cgroup contract: `target/v020-sst-512k-indexed-diagnostic-4c8g-r11/node-resource-config.json`
- Continuous resource samples: `target/v020-sst-512k-indexed-diagnostic-4c8g-r11/resource-samples.tsv`
- Resource-sampler diagnostics: `target/v020-sst-512k-indexed-diagnostic-4c8g-r11/resource-sampler-errors.log`
- Competing-container evidence: `target/v020-sst-512k-indexed-diagnostic-4c8g-r11/environment-pressure.log`
- Daemon container state: `target/v020-sst-512k-indexed-diagnostic-4c8g-r11/node-container-state.json`
- Baseline container state: `target/v020-sst-512k-indexed-diagnostic-4c8g-r11/baseline-container-state.json`
- MinIO container state: `target/v020-sst-512k-indexed-diagnostic-4c8g-r11/minio-container-state.json`
- Durable-size evidence: `target/v020-sst-512k-indexed-diagnostic-4c8g-r11/durable-size.json`
- 257th connection diagnostic: `target/v020-sst-512k-indexed-diagnostic-4c8g-r11/connection-257.log`
- Post-release reconnect diagnostic: `target/v020-sst-512k-indexed-diagnostic-4c8g-r11/reconnect.log`
- Cleanup check: `target/v020-sst-512k-indexed-diagnostic-4c8g-r11/cleanup-check.txt`

### Scope boundary

This is a short 10000000-row × 256-connection × 64-active × one-round smoke only. It is not the requested 10,000,000-row × 256-connection × 64-active × 3-round × 600-second performance gate. The intentionally excluded 1 TiB case is not part of v0.2.
MinIO credentials, bootstrap password, and per-run object-store prefix credentials were generated/injected ephemerally and are not recorded here. The MinIO volume, network, daemon, and client containers are removed by the trap; the raw benchmark artifacts remain under the target path above for inspection.
