# OrbStack MinIO connection-saturation smoke

## Result

Execution PASS: a real read-only `newerdbd` process backed by a disposable OrbStack MinIO served the configured one-round OLTP smoke and enforced the 256-connection limit.

Release-gate disposition: `NOT_ACCEPTED / PERFORMANCE_FAILED`. The smoke measured TPS `373.62742520346234` (required `>=380.483`) and p95 `186181us` (required `<=205440us`). TPS missed the release threshold; this result is not a v0.2 admission PASS.

- Finished: 2026-08-27T16:31:25Z
- Gate profile: `smoke`.
- Environment: isolated arm64 Ubuntu 24.04 OrbStack VM `newerdb-v020-perf8`, top cgroup `8 CPU / 14 GiB`; exact NewerDB container contract `4 CPU / 8 GiB`.
- Launch wrapper: Mac `caffeinate -dimsu` around `orb -m newerdb-v020-perf8`.
- Code path: `512 KiB SST + level-sorted binary point lookup + tiered L0 promotion (max32/full reset L1) + 1 GiB SST block cache`.
- Acceptance CA bundle: `/etc/ssl/certs/ca-certificates.crt`, mounted read-only for the build and used through `CARGO_HTTP_CAINFO`/`SSL_CERT_FILE`.
- Build profile: `release` for the daemon, CLI, and benchmark runner.
- Read-only root filesystem: `true` (daemon container inspection).
- Configured SQL connection limit: `256`; sustained authenticated SQL sessions: `256`; active workers: `64`.
- 257th authenticated protocol connection: rejected with a non-zero CLI result while all 256 sessions were held.
- Fresh authenticated connection after baseline release: succeeded.
- Verified dataset preload: `10000000` rows in `1374063 ms`.
- Saturation/release gauges: `newerdb_active_connections saturated=256`, released=0`.
- Error classification: `conflict_retries=0`, `unrecovered_errors=0`, `protocol_errors=0`.
- Block-cache counters: before workload `hits=18396`, `misses=272`; after workload `hits=92533`, `misses=14274` (workload deltas `hits=74137`, `misses=14002`).
- Object-store counters: before workload `GET/read=11643`, `PUT/write=24190`, `delete=1`; after workload `GET/read=27183`, `PUT/write=28639`, `delete=1` (workload deltas `GET/read=15540`, `PUT/write=4449`, `delete=0`).
- Durable bytes under the unique MinIO prefix after the workload: `707483160`.
- Peak daemon RSS from kernel `VmRSS` samples every 10 seconds: `2243672 KiB`.
- Peak MinIO RSS from kernel `VmRSS` samples every 10 seconds: `480684 KiB`.
- Minimum OrbStack `MemAvailable` during the sampled run: `11389560 KiB`.

### OLTP result

| rows | connections | active | round | duration | operations | errors | TPS | p50 | p95 | p99 | read p50 | read p95 | read p99 | update p50 | update p95 | update p99 |
|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| 10000000 | 256 | 64 | 1 | 120s | 44891 | 0 | 373.62742520346234 | 93024us | 186181us | 3184215us | 92015us | 156237us | 2724443us | 95585us | 209140us | 3877896us |

### Durable/object-store and transaction counters

| round | query errors | commits | WAL batches | WAL transactions | tx/WAL batch | object reads | object writes | object deletes | object operations/commit |
|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| 1 | 0.0 | 22451.0 | 2126.0 | 22450.0 | 10.559736594543745 | 15540.0 | 4449.0 | 0.0 | 0.8903389604026547 |

### CPU/memory observation

```text
newerdb-saturation-node-v020-sst-512k-tiered-cache1g-diagnostic-4c8g-r13-20260827	30.98%	577.6MiB / 8GiB	7.05%
newerdb-saturation-minio-v020-sst-512k-tiered-cache1g-diagnostic-4c8g-r13-20260827	3.41%	307.2MiB / 15.66GiB	1.92%
```
### Raw evidence

- Baseline JSON: `target/v020-sst-512k-tiered-cache1g-diagnostic-4c8g-r13/oltp-baseline.json`
- Baseline TSV: `target/v020-sst-512k-tiered-cache1g-diagnostic-4c8g-r13/oltp-baseline.tsv`
- Baseline log: `target/v020-sst-512k-tiered-cache1g-diagnostic-4c8g-r13/oltp-baseline.log`
- Saturation metrics: `target/v020-sst-512k-tiered-cache1g-diagnostic-4c8g-r13/metrics-saturated.prom`
- Release metrics: `target/v020-sst-512k-tiered-cache1g-diagnostic-4c8g-r13/metrics-released.prom`
- Round-start metrics: `target/v020-sst-512k-tiered-cache1g-diagnostic-4c8g-r13/metrics-round-1-before.prom`
- Round-end metrics: `target/v020-sst-512k-tiered-cache1g-diagnostic-4c8g-r13/metrics-round-1-after.prom`
- CPU/memory sample: `target/v020-sst-512k-tiered-cache1g-diagnostic-4c8g-r13/docker-stats-saturated.tsv`
- NewerDB cgroup contract: `target/v020-sst-512k-tiered-cache1g-diagnostic-4c8g-r13/node-resource-config.json`
- Continuous resource samples: `target/v020-sst-512k-tiered-cache1g-diagnostic-4c8g-r13/resource-samples.tsv`
- Resource-sampler diagnostics: `target/v020-sst-512k-tiered-cache1g-diagnostic-4c8g-r13/resource-sampler-errors.log`
- Competing-container evidence: `target/v020-sst-512k-tiered-cache1g-diagnostic-4c8g-r13/environment-pressure.log`
- Daemon container state: `target/v020-sst-512k-tiered-cache1g-diagnostic-4c8g-r13/node-container-state.json`
- Baseline container state: `target/v020-sst-512k-tiered-cache1g-diagnostic-4c8g-r13/baseline-container-state.json`
- MinIO container state: `target/v020-sst-512k-tiered-cache1g-diagnostic-4c8g-r13/minio-container-state.json`
- Durable-size evidence: `target/v020-sst-512k-tiered-cache1g-diagnostic-4c8g-r13/durable-size.json`
- 257th connection diagnostic: `target/v020-sst-512k-tiered-cache1g-diagnostic-4c8g-r13/connection-257.log`
- Post-release reconnect diagnostic: `target/v020-sst-512k-tiered-cache1g-diagnostic-4c8g-r13/reconnect.log`
- Cleanup check: `target/v020-sst-512k-tiered-cache1g-diagnostic-4c8g-r13/cleanup-check.txt`

### Scope boundary

This is a short 10000000-row × 256-connection × 64-active × one-round smoke only. It is not the requested 10,000,000-row × 256-connection × 64-active × 3-round × 600-second performance gate. The intentionally excluded 1 TiB case is not part of v0.2.
MinIO credentials, bootstrap password, and per-run object-store prefix credentials were generated/injected ephemerally and are not recorded here. The MinIO volume, network, daemon, and client containers are removed by the trap; the raw benchmark artifacts remain under the target path above for inspection.
