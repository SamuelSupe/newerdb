# OrbStack MinIO formal OLTP gate

## Result

Execution: `PASS`. The exact 10,000,000-row preload, 256-session saturation, 257th-connection rejection, three 600-second rounds, release/reconnect check, same-node-id restart/readiness check, representative read/write, durable admin check, and cleanup all completed.

Release admission: `NOT_ACCEPTED / PERFORMANCE_FAILED`. Median TPS passed (`506.772 >= 380.483`), and the adverse 15% round-stability guard passed. Median p95 failed (`239875us > 205440us`). This is a product performance-gate failure, not an environment/setup failure. No formal rerun was started.

- Finished: 2026-08-28T04:18:26Z
- Run ID: `v020-formal-4c8g-gc10ms-r4-20260828`
- Environment: isolated arm64 Ubuntu 24.04 OrbStack VM `newerdb-v020-perf8`, top cgroup `8 CPU / 14 GiB`.
- Launch wrapper: Mac `caffeinate -dimsu` around `orb -m newerdb-v020-perf8`.
- NewerDB contract: exact `4 CPU / 8 GiB`, read-only root filesystem.
- Code path: `512 KiB SST + level-sorted binary point lookup + tiered L0 promotion (max32/full reset L1) + 2 GiB SST block cache + 10ms group commit delay`.
- Acceptance CA bundle: `/etc/ssl/certs/ca-certificates.crt`, mounted read-only for the build through `CARGO_HTTP_CAINFO`/`SSL_CERT_FILE`.
- Workload: `10000000` rows, `256` connections, `64` active workers, `3` rounds, `600s` per round, batch size `1000`.
- Preload: `10000000` rows in `1578918ms`.
- Connection checks: `256` authenticated sessions held; the 257th authenticated protocol connection was rejected; a fresh authenticated connection succeeded after release.
- Restart checks: same-node-id process restart reached readiness within the script's `<=60s` gate; representative point read/write and post-restart durable admin check passed.

### Round latency and admission inputs

| round | elapsed | operations | errors / unrecovered / protocol | conflict retries | TPS | overall p50 / p95 / p99 | read p50 / p95 / p99 | update p50 / p95 / p99 |
|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| 1 | 600.048s | 307838 | 0 / 0 / 0 | 2 | 513.022 | 94665 / 275778 / 456172us | 90125 / 184830 / 271613us | 117611 / 296456 / 517300us |
| 2 | 600.090s | 295716 | 0 / 0 / 0 | 0 | 492.785 | 91095 / 239875 / 292968us | 88210 / 161222 / 205174us | 109823 / 269680 / 310172us |
| 3 | 600.079s | 304104 | 0 / 0 / 0 | 2 | 506.772 | 95349 / 232628 / 326387us | 92493 / 159083 / 213490us | 100270 / 266124 / 356010us |

Rounds 1 and 3 each recorded two recovered serialization conflicts (`40001`, with matching `25P01` rollback classifications); each round's final `errors`, `unrecovered_errors`, and `protocol_errors` fields remained zero. The corresponding `query_errors_total` deltas were `4`, `0`, and `4`.

- Median TPS: `506.77247200727686` — gate `PASS` (`>=380.483`).
- Median p95: `239875us` — gate `FAIL` (`<=205440us`), exceeding the threshold by `34435us`.
- Stability: `PASS`; minimum TPS was `2.76%` below the median, and maximum p95 was `14.97%` above the median, both within the adverse `15%` guard.

### Cache, object-store, and transaction deltas

| round | block-cache hits before -> after (delta) | misses before -> after (delta) | object reads / writes / deletes delta | object bytes read / written delta | commits | WAL batches / transactions | tx/WAL batch | group batches / max transactions |
|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| 1 | 18057 -> 623992 (+605935) | 274 -> 3712 (+3438) | 12378 / 17276 / 0 | 544509395 / 480116361 | 153923 | 8125 / 153917 | 18.943631 | 7705 / 64 |
| 2 | 623992 -> 1208156 (+584164) | 3712 -> 6438 (+2726) | 13089 / 17706 / 0 | 533378083 / 477566409 | 147874 | 7451 / 147874 | 19.846195 | 7097 / 64 |
| 3 | 1208156 -> 1812616 (+604460) | 6438 -> 6576 (+138) | 8733 / 16058 / 0 | 469501737 / 469651619 | 152061 | 7920 / 152057 | 19.199116 | 7461 / 64 |

### Resource, isolation, and cleanup evidence

- Continuous resource samples: `243`; per-round sampled peak node RSS was `3998896`, `7230364`, and `6850792 KiB` for rounds 1–3; overall peak was `7230364 KiB` (`6.89 GiB`) under the 8 GiB node limit.
- Per-round sampled peak MinIO RSS was `468592`, `472276`, and `478412 KiB`; overall minimum cgroup-available memory was `6590452 KiB`.
- All captured pre-cleanup states had `OOMKilled=false`; `resource-sampler-errors.log` and `environment-pressure.log` were empty. No competing container was detected.
- Saturation/release gauges: `newerdb_active_connections` was `256` while held and `0` after release; post-restart metrics also showed `0` active connections.
- Durable bytes under the unique MinIO prefix: `2135146693` across `44485` objects.
- Cleanup check: no run containers, custom network, or custom volume remained; the post-run Docker network list contained only default `bridge`, `host`, and `none`.

### Release disposition

`NOT_ACCEPTED / PERFORMANCE_FAILED`: the execution and functional/isolation checks passed, TPS and round stability passed, but median p95 latency exceeded the formal release threshold. This run does not authorize release admission.

### Raw evidence

- Build log: `target/v020-formal-4c8g-gc10ms-r4/build.log`
- Daemon logs: `target/v020-formal-4c8g-gc10ms-r4/daemon.log`, `target/v020-formal-4c8g-gc10ms-r4/daemon-before-restart.log`
- Baseline log/result: `target/v020-formal-4c8g-gc10ms-r4/oltp-baseline.log`, `target/v020-formal-4c8g-gc10ms-r4/oltp-baseline.json`, `target/v020-formal-4c8g-gc10ms-r4/oltp-baseline.tsv`
- Per-round metrics: `target/v020-formal-4c8g-gc10ms-r4/metrics-round-1-before.prom`, `target/v020-formal-4c8g-gc10ms-r4/metrics-round-1-after.prom`, `target/v020-formal-4c8g-gc10ms-r4/metrics-round-2-before.prom`, `target/v020-formal-4c8g-gc10ms-r4/metrics-round-2-after.prom`, `target/v020-formal-4c8g-gc10ms-r4/metrics-round-3-before.prom`, `target/v020-formal-4c8g-gc10ms-r4/metrics-round-3-after.prom`
- Connection/release metrics: `target/v020-formal-4c8g-gc10ms-r4/metrics-saturated.prom`, `target/v020-formal-4c8g-gc10ms-r4/metrics-released.prom`, `target/v020-formal-4c8g-gc10ms-r4/connection-257.log`, `target/v020-formal-4c8g-gc10ms-r4/reconnect.log`
- Restart evidence: `target/v020-formal-4c8g-gc10ms-r4/process-restart.log`, `target/v020-formal-4c8g-gc10ms-r4/metrics-after-restart.prom`, `target/v020-formal-4c8g-gc10ms-r4/admin-check-after-restart.log`, `target/v020-formal-4c8g-gc10ms-r4/object-inventory.txt`
- Resource/isolation evidence: `target/v020-formal-4c8g-gc10ms-r4/resource-samples.tsv`, `target/v020-formal-4c8g-gc10ms-r4/docker-stats-saturated.tsv`, `target/v020-formal-4c8g-gc10ms-r4/node-resource-config.json`, `target/v020-formal-4c8g-gc10ms-r4/resource-sampler-errors.log`, `target/v020-formal-4c8g-gc10ms-r4/environment-pressure.log`
- Durable/cleanup evidence: `target/v020-formal-4c8g-gc10ms-r4/durable-size.json`, `target/v020-formal-4c8g-gc10ms-r4/cleanup-check.txt`

### Scope boundary

This result covers only the configured arm64 `10,000,000`-row × `256`-connection × `64`-active × `3`-round × `600`-second formal point-read/write gate under the exact `4 CPU / 8 GiB` NewerDB cgroup and its release thresholds. The intentionally excluded 1 TiB case is not a v0.2 blocker. Kubernetes same-Pod restart evidence is a separate gate.
