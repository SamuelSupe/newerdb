# OrbStack MinIO connection-saturation smoke

## Result

Execution PASS: a real read-only `newerdbd` process backed by a disposable OrbStack MinIO served the configured one-round OLTP smoke and enforced the 256-connection limit.

Diagnostic-gate disposition: `PASS` for this one-round smoke. TPS `434.79957767443176` meets `>=380.483`, p95 `138202us` meets `<=205440us`, and the required error, connection-limit, reconnect, cleanup, and isolation checks passed. Formal/release admission remains pending and was not run.

- Finished: 2026-08-27T17:00:58Z
- Gate profile: `smoke`.
- Environment: isolated arm64 Ubuntu 24.04 OrbStack VM `newerdb-v020-perf8`, top cgroup `8 CPU / 14 GiB`; exact NewerDB container contract `4 CPU / 8 GiB`.
- Launch wrapper: Mac `caffeinate -dimsu` around `orb -m newerdb-v020-perf8`.
- Code path: `512 KiB SST + level-sorted binary point lookup + tiered L0 promotion (max32/full reset L1) + 2 GiB SST block cache`.
- Acceptance CA bundle: `/etc/ssl/certs/ca-certificates.crt`, mounted read-only for the build and used through `CARGO_HTTP_CAINFO`/`SSL_CERT_FILE`.
- Build profile: `release` for the daemon, CLI, and benchmark runner.
- Read-only root filesystem: `true` (daemon container inspection).
- Configured SQL connection limit: `256`; sustained authenticated SQL sessions: `256`; active workers: `64`.
- 257th authenticated protocol connection: rejected with a non-zero CLI result while all 256 sessions were held.
- Fresh authenticated connection after baseline release: succeeded.
- Verified dataset preload: `10000000` rows in `1380720 ms`.
- Saturation/release gauges: `newerdb_active_connections saturated=256`, released=0`.
- Error classification: `conflict_retries=0`, `unrecovered_errors=0`, `protocol_errors=0`.
- Block-cache counters: before workload `hits=18391`, `misses=272`; after workload `hits=118277`, `misses=2898` (workload deltas `hits=99886`, `misses=2626`).
- Object-store counters: before workload `GET/read=11615`, `PUT/write=24183`, `delete=1`; after workload `GET/read=16053`, `PUT/write=29634`, `delete=1` (workload deltas `GET/read=4438`, `PUT/write=5451`, `delete=0`).
- Durable bytes under the unique MinIO prefix after the workload: `706199156`.
- Peak daemon RSS from kernel `VmRSS` samples every 10 seconds: `3057808 KiB`.
- Peak MinIO RSS from kernel `VmRSS` samples every 10 seconds: `450444 KiB`.
- Minimum OrbStack `MemAvailable` during the sampled run: `10666168 KiB`.

### OLTP result

| rows | connections | active | round | duration | operations | errors | TPS | p50 | p95 | p99 | read p50 | read p95 | read p99 | update p50 | update p95 | update p99 |
|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| 10000000 | 256 | 64 | 1 | 120s | 52221 | 0 | 434.79957767443176 | 88386us | 138202us | 2990331us | 88807us | 127950us | 2253412us | 88009us | 166925us | 3834884us |

### Durable/object-store and transaction counters

| round | query errors | commits | WAL batches | WAL transactions | tx/WAL batch | object reads | object writes | object deletes | object operations/commit |
|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| 1 | 0.0 | 26115.0 | 2618.0 | 26106.0 | 9.971734148204737 | 4438.0 | 5451.0 | 0.0 | 0.37867126172697685 |

### CPU/memory observation

```text
newerdb-saturation-node-v020-sst-512k-tiered-cache2g-diagnostic-4c8g-r14-20260828	27.12%	654.1MiB / 8GiB	7.98%
newerdb-saturation-minio-v020-sst-512k-tiered-cache2g-diagnostic-4c8g-r14-20260828	4.27%	286.4MiB / 15.66GiB	1.79%
```
### Raw evidence

- Baseline JSON: `target/v020-sst-512k-tiered-cache2g-diagnostic-4c8g-r14/oltp-baseline.json`
- Baseline TSV: `target/v020-sst-512k-tiered-cache2g-diagnostic-4c8g-r14/oltp-baseline.tsv`
- Baseline log: `target/v020-sst-512k-tiered-cache2g-diagnostic-4c8g-r14/oltp-baseline.log`
- Saturation metrics: `target/v020-sst-512k-tiered-cache2g-diagnostic-4c8g-r14/metrics-saturated.prom`
- Release metrics: `target/v020-sst-512k-tiered-cache2g-diagnostic-4c8g-r14/metrics-released.prom`
- Round-start metrics: `target/v020-sst-512k-tiered-cache2g-diagnostic-4c8g-r14/metrics-round-1-before.prom`
- Round-end metrics: `target/v020-sst-512k-tiered-cache2g-diagnostic-4c8g-r14/metrics-round-1-after.prom`
- CPU/memory sample: `target/v020-sst-512k-tiered-cache2g-diagnostic-4c8g-r14/docker-stats-saturated.tsv`
- NewerDB cgroup contract: `target/v020-sst-512k-tiered-cache2g-diagnostic-4c8g-r14/node-resource-config.json`
- Continuous resource samples: `target/v020-sst-512k-tiered-cache2g-diagnostic-4c8g-r14/resource-samples.tsv`
- Resource-sampler diagnostics: `target/v020-sst-512k-tiered-cache2g-diagnostic-4c8g-r14/resource-sampler-errors.log`
- Competing-container evidence: `target/v020-sst-512k-tiered-cache2g-diagnostic-4c8g-r14/environment-pressure.log`
- Daemon container state: `target/v020-sst-512k-tiered-cache2g-diagnostic-4c8g-r14/node-container-state.json`
- Baseline container state: `target/v020-sst-512k-tiered-cache2g-diagnostic-4c8g-r14/baseline-container-state.json`
- MinIO container state: `target/v020-sst-512k-tiered-cache2g-diagnostic-4c8g-r14/minio-container-state.json`
- Durable-size evidence: `target/v020-sst-512k-tiered-cache2g-diagnostic-4c8g-r14/durable-size.json`
- 257th connection diagnostic: `target/v020-sst-512k-tiered-cache2g-diagnostic-4c8g-r14/connection-257.log`
- Post-release reconnect diagnostic: `target/v020-sst-512k-tiered-cache2g-diagnostic-4c8g-r14/reconnect.log`
- Cleanup check: `target/v020-sst-512k-tiered-cache2g-diagnostic-4c8g-r14/cleanup-check.txt`

### Scope boundary

This is a short 10000000-row × 256-connection × 64-active × one-round smoke only. It is not the requested 10,000,000-row × 256-connection × 64-active × 3-round × 600-second performance gate. The intentionally excluded 1 TiB case is not part of v0.2.
MinIO credentials, bootstrap password, and per-run object-store prefix credentials were generated/injected ephemerally and are not recorded here. The MinIO volume, network, daemon, and client containers are removed by the trap; the raw benchmark artifacts remain under the target path above for inspection.
