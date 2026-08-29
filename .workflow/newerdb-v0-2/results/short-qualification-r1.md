# OrbStack MinIO connection-saturation smoke (superseded historical 8C16G)

## Result

**SUPERSEDED HISTORICAL RESULT — not the current 4C8G gate.** A real
read-only `newerdbd` process backed by a disposable OrbStack MinIO served every
configured OLTP round and enforced the 256-connection limit under the former
8 CPU/16 GiB resource contract. This record is retained for provenance only;
it cannot satisfy the current 4 CPU/8 GiB short-qualification or formal gate.

- Finished: 2026-08-27T04:27:49Z
- Gate profile: `smoke`.
- Build profile: `release` for the daemon, CLI, and benchmark runner.
- Read-only root filesystem: `true` (daemon container inspection).
- Configured SQL connection limit: `256`; sustained authenticated SQL sessions: `256`; active workers: `64`.
- 257th authenticated protocol connection: rejected with a non-zero CLI result while all 256 sessions were held.
- Fresh authenticated connection after baseline release: succeeded.
- Verified dataset preload: `1000000` rows in `117085 ms`.
- Saturation/release gauges: `newerdb_active_connections saturated=256`, released=0`.
- Error classification: `conflict_retries=1`, `unrecovered_errors=0`, `protocol_errors=0`.
- Baseline error counters: `errors=0`, `unrecovered_errors=0`, `protocol_errors=0`; the runner-reported transaction metric `query_errors_total=2` is retained in the table above.
- Durable bytes under the unique MinIO prefix after the workload: `15569228`.
- Peak daemon RSS from kernel `VmRSS` samples every 10 seconds: `1802316 KiB`.
- Minimum OrbStack `MemAvailable` during the sampled run: `7436416 KiB`.
- NewerDB cgroup contract: `NanoCPUs=8000000000` (8 CPUs), `Memory=17179869184` (16GiB), `MemorySwap=17179869184` (16GiB), read-only root filesystem.
- External-resource check: preflight and in-run OrbStack snapshots had no non-task container at `>=1GiB` memory or `>=100%` CPU; the task containers are identified by the `v020-short-r1-20260827` run ID.
- Formal-threshold comparison (not a formal result): this single short round measured TPS `539.0950042005965` (threshold `>=380.483`) and p95 `158334us` (threshold `<=205440us`), but it does not provide the required 10M-row, three-round, 600-second median/stability evidence.

### OLTP result

| rows | connections | active | round | duration | operations | errors | TPS | p50 | p95 | p99 | read p50 | read p95 | read p99 | update p50 | update p95 | update p99 |
|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| 1000000 | 256 | 64 | 1 | 60s | 32384 | 0 | 539.0950042005965 | 87876us | 158334us | 242888us | 87579us | 132546us | 174525us | 88303us | 181459us | 248563us |

### Durable/object-store and transaction counters

| round | query errors | commits | WAL batches | WAL transactions | tx/WAL batch | object reads | object writes | object deletes | object operations/commit |
|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| 1 | 2.0 | 16180.0 | 1782.0 | 16177.0 | 9.07800224466891 | 551.0 | 3590.0 | 0.0 | 0.2559332509270705 |

### CPU/memory observation

```text
newerdb-saturation-node-v020-short-r1-20260827	25.91%	1.281GiB / 15.66GiB	8.18%
newerdb-saturation-minio-v020-short-r1-20260827	4.45%	220.2MiB / 15.66GiB	1.37%
```
### Raw evidence

- Baseline JSON: `target/v020-short-r1/oltp-baseline.json`
- Baseline TSV: `target/v020-short-r1/oltp-baseline.tsv`
- Baseline log: `target/v020-short-r1/oltp-baseline.log`
- Saturation metrics: `target/v020-short-r1/metrics-saturated.prom`
- Release metrics: `target/v020-short-r1/metrics-released.prom`
- CPU/memory sample: `target/v020-short-r1/docker-stats-saturated.tsv`
- NewerDB cgroup contract: `target/v020-short-r1/node-resource-config.json`
- Continuous resource samples: `target/v020-short-r1/resource-samples.tsv`
- Resource-sampler diagnostics: `target/v020-short-r1/resource-sampler-errors.log`
- Competing-container evidence: `target/v020-short-r1/environment-pressure.log`
- Daemon container state: `target/v020-short-r1/node-container-state.json`
- Baseline container state: `target/v020-short-r1/baseline-container-state.json`
- MinIO container state: `target/v020-short-r1/minio-container-state.json`
- Durable-size evidence: `target/v020-short-r1/durable-size.json`
- 257th connection diagnostic: `target/v020-short-r1/connection-257.log`
- Post-release reconnect diagnostic: `target/v020-short-r1/reconnect.log`
- Cleanup check: `target/v020-short-r1/cleanup-check.txt`

### Scope boundary

This is a superseded historical 8 CPU/16 GiB short 1000000-row ×
256-connection × 64-active × one-round smoke only. It is not the requested
4 CPU/8 GiB qualification or the 10,000,000-row × 256-connection × 64-active
× 3-round × 600-second performance gate. The intentionally excluded 1 TiB
case is not part of v0.2.
MinIO credentials, bootstrap password, and per-run object-store prefix credentials were generated/injected ephemerally and are not recorded here. The MinIO volume, network, daemon, and client containers are removed by the trap; the raw benchmark artifacts remain under the target path above for inspection.
