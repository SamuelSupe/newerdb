# OrbStack MinIO formal OLTP gate

## Result

Execution: `PASS`. The exact 10,000,000-row preload, 256-session saturation, 257th-connection rejection, three 600-second rounds, release/reconnect check, same-node-id restart/readiness check, representative read/write, durable admin check, and cleanup all completed.

Release admission: `NOT_ACCEPTED / PERFORMANCE_FAILED`. Median TPS passed (`515.672 >= 380.483`), and the adverse 15% round-stability guard passed. Median p95 failed (`232336us > 205440us`). This is a product performance-gate failure, not an environment/setup failure. No formal rerun was started.

- Finished: 2026-08-28T03:04:18Z
- Run ID: `v020-formal-4c8g-cache2g-cascade-r3-20260828`
- Environment: isolated arm64 Ubuntu 24.04 OrbStack VM `newerdb-v020-perf8`, top cgroup `8 CPU / 14 GiB`.
- Launch wrapper: Mac `caffeinate -dimsu` around `orb -m newerdb-v020-perf8`.
- NewerDB contract: exact `4 CPU / 8 GiB`, read-only root filesystem.
- Code path: `512 KiB SST + level-sorted binary point lookup + tiered L0 promotion (max32/full reset L1) + 2 GiB SST block cache`.
- Acceptance CA bundle: `/etc/ssl/certs/ca-certificates.crt`, mounted read-only for the build through `CARGO_HTTP_CAINFO`/`SSL_CERT_FILE`.
- Workload: `10000000` rows, `256` connections, `64` active workers, `3` rounds, `600s` per round, batch size `1000`.
- Preload: `10000000` rows in `1518288ms`.
- Connection checks: `256` authenticated sessions held; the 257th authenticated protocol connection was rejected; a fresh authenticated connection succeeded after release.
- Restart checks: same-node-id process restart reached readiness within the script's `<=60s` gate; representative point read/write and post-restart durable admin check passed.

### Round latency and admission inputs

| round | elapsed | operations | errors / unrecovered / protocol | conflict retries | TPS | p50 | p95 | p99 |
|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| 1 | 600.048s | 309428 | 0 / 0 / 0 | 0 | 515.672 | 93071us | 265685us | 450279us |
| 2 | 600.131s | 300515 | 0 / 0 / 0 | 0 | 500.749 | 92599us | 219225us | 310793us |
| 3 | 600.079s | 328420 | 0 / 0 / 0 | 3 | 547.294 | 91716us | 232336us | 301832us |

Round 3 recorded three recovered serialization conflicts (`40001`, with three `25P01` rollback classifications) and a `query_errors_total` delta of `6`; the baseline's final `errors`, `unrecovered_errors`, and `protocol_errors` fields remained zero.

- Median TPS: `515.6717019948511` — gate `PASS` (`>=380.483`).
- Median p95: `232336us` — gate `FAIL` (`<=205440us`).
- Stability: `PASS`; minimum TPS was `2.90%` below the median, and maximum p95 was `14.36%` above the median, both within the adverse `15%` guard.

### Cache, object-store, and transaction deltas

| round | block-cache hits before -> after (delta) | misses before -> after (delta) | object reads / writes / deletes delta | object bytes read / written delta | commits | WAL batches / transactions |
|---:|---:|---:|---:|---:|---:|---:|
| 1 | 18422 -> 626373 (+607951) | 276 -> 3625 (+3349) | 16257 / 25870 / 0 | 544175674 / 484020751 | 154719 | 12412 / 154710 |
| 2 | 626373 -> 1220175 (+593802) | 3625 -> 6344 (+2719) | 16643 / 25290 / 0 | 535824498 / 481712504 | 150272 | 11247 / 150254 |
| 3 | 1220175 -> 1870913 (+650738) | 6344 -> 6478 (+134) | 14507 / 27338 / 0 | 469060898 / 473141549 | 164212 | 13562 / 164212 |

### Resource, isolation, and cleanup evidence

- Continuous resource samples: `239`; per-round sampled peak node RSS was `3937560`, `7133004`, and `6714948 KiB` for rounds 1–3; overall peak was `7133004 KiB` (`6.80 GiB`) under the 8 GiB node limit.
- Per-round sampled peak MinIO RSS was `453944`, `462620`, and `462756 KiB`; overall minimum cgroup-available memory was `6656128 KiB`.
- All captured pre-cleanup states had `OOMKilled=false`; `resource-sampler-errors.log` and `environment-pressure.log` were empty. No competing container was detected.
- Saturation/release gauges: `newerdb_active_connections` was `256` while held and `0` after release; post-restart metrics also showed `0` active connections.
- Durable bytes under the unique MinIO prefix: `2123286121` across `58328` objects.
- Cleanup check: no run containers, custom network, or custom volume remained; the post-run Docker network list contained only default `bridge`, `host`, and `none`.

### Release disposition

`NOT_ACCEPTED / PERFORMANCE_FAILED`: the execution and functional/isolation checks passed, TPS and round stability passed, but the median p95 latency exceeded the formal release threshold by `26896us` (`13.11%`). This run does not authorize formal release admission.

### Raw evidence

- Build log: `target/v020-formal-4c8g-cache2g-cascade-r3/build.log`
- Daemon logs: `target/v020-formal-4c8g-cache2g-cascade-r3/daemon.log`, `target/v020-formal-4c8g-cache2g-cascade-r3/daemon-before-restart.log`
- Baseline log/result: `target/v020-formal-4c8g-cache2g-cascade-r3/oltp-baseline.log`, `target/v020-formal-4c8g-cache2g-cascade-r3/oltp-baseline.json`, `target/v020-formal-4c8g-cache2g-cascade-r3/oltp-baseline.tsv`
- Per-round metrics: `target/v020-formal-4c8g-cache2g-cascade-r3/metrics-round-1-before.prom`, `target/v020-formal-4c8g-cache2g-cascade-r3/metrics-round-1-after.prom`, `target/v020-formal-4c8g-cache2g-cascade-r3/metrics-round-2-before.prom`, `target/v020-formal-4c8g-cache2g-cascade-r3/metrics-round-2-after.prom`, `target/v020-formal-4c8g-cache2g-cascade-r3/metrics-round-3-before.prom`, `target/v020-formal-4c8g-cache2g-cascade-r3/metrics-round-3-after.prom`
- Connection/release metrics: `target/v020-formal-4c8g-cache2g-cascade-r3/metrics-saturated.prom`, `target/v020-formal-4c8g-cache2g-cascade-r3/metrics-released.prom`, `target/v020-formal-4c8g-cache2g-cascade-r3/connection-257.log`, `target/v020-formal-4c8g-cache2g-cascade-r3/reconnect.log`
- Restart evidence: `target/v020-formal-4c8g-cache2g-cascade-r3/process-restart.log`, `target/v020-formal-4c8g-cache2g-cascade-r3/metrics-after-restart.prom`, `target/v020-formal-4c8g-cache2g-cascade-r3/admin-check-after-restart.log`, `target/v020-formal-4c8g-cache2g-cascade-r3/object-inventory.txt`
- Resource/isolation evidence: `target/v020-formal-4c8g-cache2g-cascade-r3/resource-samples.tsv`, `target/v020-formal-4c8g-cache2g-cascade-r3/docker-stats-saturated.tsv`, `target/v020-formal-4c8g-cache2g-cascade-r3/node-resource-config.json`, `target/v020-formal-4c8g-cache2g-cascade-r3/resource-sampler-errors.log`, `target/v020-formal-4c8g-cache2g-cascade-r3/environment-pressure.log`
- Durable/cleanup evidence: `target/v020-formal-4c8g-cache2g-cascade-r3/durable-size.json`, `target/v020-formal-4c8g-cache2g-cascade-r3/cleanup-check.txt`

### Scope boundary

This result covers only the configured arm64 `10,000,000`-row × `256`-connection × `64`-active × `3`-round × `600`-second formal point-read/write gate under the exact `4 CPU / 8 GiB` NewerDB cgroup and its release thresholds. The intentionally excluded 1 TiB case is not a v0.2 blocker. Kubernetes same-Pod restart evidence is a separate gate.
