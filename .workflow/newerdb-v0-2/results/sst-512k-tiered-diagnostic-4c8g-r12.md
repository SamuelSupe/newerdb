# OrbStack MinIO connection-saturation smoke

## Result

Execution PASS: a real read-only `newerdbd` process backed by a disposable OrbStack MinIO served the configured one-round OLTP smoke and enforced the 256-connection limit.

Release-gate disposition: `NOT_ACCEPTED / PERFORMANCE_FAILED`. The smoke measured TPS `360.1813999567458` (required `>=380.483`) and p95 `327087us` (required `<=205440us`). This result is not a v0.2 admission PASS.

- Finished: 2026-08-27T15:56:36Z
- Gate profile: `smoke`.
- Environment: isolated arm64 Ubuntu 24.04 OrbStack VM `newerdb-v020-perf8`, top cgroup `8 CPU / 14 GiB`; exact NewerDB container contract `4 CPU / 8 GiB`.
- Code path: `512 KiB SST + level-sorted binary point lookup + tiered L0 promotion (max32/full reset L1)`.
- Acceptance CA bundle: `/etc/ssl/certs/ca-certificates.crt`, mounted read-only for the build and used through `CARGO_HTTP_CAINFO`/`SSL_CERT_FILE`.
- Build profile: `release` for the daemon, CLI, and benchmark runner.
- Read-only root filesystem: `true` (daemon container inspection).
- Configured SQL connection limit: `256`; sustained authenticated SQL sessions: `256`; active workers: `64`.
- 257th authenticated protocol connection: rejected with a non-zero CLI result while all 256 sessions were held.
- Fresh authenticated connection after baseline release: succeeded.
- Verified dataset preload: `10000000` rows in `1384446 ms`.
- Saturation/release gauges: `newerdb_active_connections saturated=256`, released=0`.
- Error classification: `conflict_retries=0`, `unrecovered_errors=0`, `protocol_errors=0`.
- Durable bytes under the unique MinIO prefix after the workload: `704085981`.
- Peak daemon RSS from kernel `VmRSS` samples every 10 seconds: `1726892 KiB`.
- Minimum OrbStack `MemAvailable` during the sampled run: `11937112 KiB`.

### OLTP result

| rows | connections | active | round | duration | operations | errors | TPS | p50 | p95 | p99 | read p50 | read p95 | read p99 | update p50 | update p95 | update p99 |
|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| 10000000 | 256 | 64 | 1 | 120s | 43281 | 0 | 360.1813999567458 | 119743us | 327087us | 535385us | 111636us | 237433us | 354888us | 137092us | 368176us | 634724us |

### Durable/object-store and transaction counters

| round | query errors | commits | WAL batches | WAL transactions | tx/WAL batch | object reads | object writes | object deletes | object operations/commit |
|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| 1 | 0.0 | 21637.0 | 1797.0 | 21602.0 | 12.021146355036171 | 30067.0 | 3831.0 | 0.0 | 1.5666682072376024 |

### CPU/memory observation

```text
newerdb-saturation-node-v020-sst-512k-tiered-diagnostic-4c8g-r12-20260827	23.86%	581.4MiB / 8GiB	7.10%
newerdb-saturation-minio-v020-sst-512k-tiered-diagnostic-4c8g-r12-20260827	3.28%	227.4MiB / 15.66GiB	1.42%
```
### Raw evidence

- Baseline JSON: `target/v020-sst-512k-tiered-diagnostic-4c8g-r12/oltp-baseline.json`
- Baseline TSV: `target/v020-sst-512k-tiered-diagnostic-4c8g-r12/oltp-baseline.tsv`
- Baseline log: `target/v020-sst-512k-tiered-diagnostic-4c8g-r12/oltp-baseline.log`
- Saturation metrics: `target/v020-sst-512k-tiered-diagnostic-4c8g-r12/metrics-saturated.prom`
- Release metrics: `target/v020-sst-512k-tiered-diagnostic-4c8g-r12/metrics-released.prom`
- CPU/memory sample: `target/v020-sst-512k-tiered-diagnostic-4c8g-r12/docker-stats-saturated.tsv`
- NewerDB cgroup contract: `target/v020-sst-512k-tiered-diagnostic-4c8g-r12/node-resource-config.json`
- Continuous resource samples: `target/v020-sst-512k-tiered-diagnostic-4c8g-r12/resource-samples.tsv`
- Resource-sampler diagnostics: `target/v020-sst-512k-tiered-diagnostic-4c8g-r12/resource-sampler-errors.log`
- Competing-container evidence: `target/v020-sst-512k-tiered-diagnostic-4c8g-r12/environment-pressure.log`
- Daemon container state: `target/v020-sst-512k-tiered-diagnostic-4c8g-r12/node-container-state.json`
- Baseline container state: `target/v020-sst-512k-tiered-diagnostic-4c8g-r12/baseline-container-state.json`
- MinIO container state: `target/v020-sst-512k-tiered-diagnostic-4c8g-r12/minio-container-state.json`
- Durable-size evidence: `target/v020-sst-512k-tiered-diagnostic-4c8g-r12/durable-size.json`
- 257th connection diagnostic: `target/v020-sst-512k-tiered-diagnostic-4c8g-r12/connection-257.log`
- Post-release reconnect diagnostic: `target/v020-sst-512k-tiered-diagnostic-4c8g-r12/reconnect.log`
- Cleanup check: `target/v020-sst-512k-tiered-diagnostic-4c8g-r12/cleanup-check.txt`

### Scope boundary

This is a short 10000000-row × 256-connection × 64-active × one-round smoke only. It is not the requested 10,000,000-row × 256-connection × 64-active × 3-round × 600-second performance gate. The intentionally excluded 1 TiB case is not part of v0.2.
MinIO credentials, bootstrap password, and per-run object-store prefix credentials were generated/injected ephemerally and are not recorded here. The MinIO volume, network, daemon, and client containers are removed by the trap; the raw benchmark artifacts remain under the target path above for inspection.
