# OrbStack MinIO formal OLTP gate

## Result

Execution: `PASS`. The exact 10,000,000-row preload, 256-session saturation, 257th-connection rejection, three 600-second rounds, release/reconnect check, same-node-id restart/readiness check, representative read/write, durable admin check, and cleanup all completed.

Release admission: `NOT_ACCEPTED / PERFORMANCE_FAILED`. Median TPS passed (`519.810733 >= 380.483`), but median p95 failed (`219303us > 205440us`) and the adverse 15% round-stability guard failed because round 1 was a cold/warm-up outlier (TPS `15.531`, p95 `6856930us`). This is a product performance-gate failure, not an environment/setup failure. No formal rerun was started.

- Finished: 2026-08-28T05:28:01Z
- Run ID: `v020-formal-4c8g-parallel-lease-wal-r5-20260828`
- Environment: isolated arm64 Ubuntu 24.04 OrbStack VM `newerdb-v020-perf8`, top cgroup `8 CPU / 14 GiB`.
- Launch wrapper: Mac `caffeinate -dimsu` around `orb -m newerdb-v020-perf8`.
- NewerDB contract: exact `4 CPU / 8 GiB`, read-only root filesystem.
- Code path: `512 KiB SST + level-sorted binary point lookup + tiered L0 promotion (max32/full reset L1) + 2 GiB SST block cache + 2ms group commit delay`; commit lease-ETag assertion and immutable WAL PUT were issued in parallel before mutable database-head CAS.
- Acceptance CA bundle: mounted read-only for the build through `CARGO_HTTP_CAINFO`/`SSL_CERT_FILE`.
- Workload: `10000000` rows, `256` connections, `64` active workers, `3` rounds, `600s` per round, batch size `1000`.
- Preload: `10000000` rows in `1378894ms`.
- Connection checks: `256` authenticated sessions held; the 257th authenticated protocol connection was rejected; a fresh authenticated connection succeeded after release.
- Restart checks: same-node-id process restart reached readiness within the harness `<=60s` gate; representative point read/write and post-restart durable admin check passed. The restart log retains transient lease-recovery/object-store retry warnings while the old holder drained; no workload round recorded unrecovered or protocol errors.

### Round latency and admission inputs

| round | elapsed | operations | errors / unrecovered / protocol | conflict retries | TPS | overall p50 / p95 / p99 | read p50 / p95 / p99 | update p50 / p95 / p99 |
|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| 1 | 600.670s | 9329 | 0 / 0 / 0 | 0 | 15.531 | 3965629 / 6856930 / 7852197us | 3054711 / 5052850 / 5692142us | 5197073 / 7203430 / 8055249us |
| 2 | 600.056s | 340063 | 0 / 0 / 0 | 2 | 566.718 | 90246 / 204100 / 303905us | 89065 / 150296 / 207128us | 92488 / 253831 / 340506us |
| 3 | 600.078s | 311927 | 0 / 0 / 0 | 1 | 519.811 | 90159 / 219303 / 300430us | 88282 / 156492 / 222430us | 93341 / 264494 / 332122us |

Rounds 2 and 3 recorded recovered serialization conflicts (`40001`, with matching `25P01` rollback classifications); each round's final `errors`, `unrecovered_errors`, and `protocol_errors` fields remained zero. The corresponding `query_errors_total` deltas were `0`, `4`, and `2`.

- Median TPS: `519.810732900506` — gate `PASS` (`>=380.483`).
- Median p95: `219303us` — gate `FAIL` (`<=205440us`), exceeding the threshold by `13863us`.
- Stability: `FAIL`; round 1 TPS was `97.01%` below the median and round 1 p95 was `3026.69%` above the median. Rounds 2 and 3 were within the adverse 15% guard.

### Cache, object-store, and transaction deltas

| round | block-cache hits before -> after (delta) | misses before -> after (delta) | object reads / writes / deletes delta | object bytes read / written delta | commits | WAL batches / transactions | tx/WAL batch | group batches / max transactions |
|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| 1 | 17923 -> 32372 (+14449) | 273 -> 2323 (+2050) | 3354 / 1206 / 0 | 491826842 / 450041298 | 4660 | 302 / 3979 | 13.175497 | 293 / 42 |
| 2 | 32372 -> 703920 (+671548) | 2323 -> 3517 (+1194) | 15875 / 30707 / 0 | 450634793 / 436455421 | 170025 | 15013 / 169974 | 11.321788 | 13241 / 62 |
| 3 | 703920 -> 1320498 (+616578) | 3517 -> 6238 (+2721) | 18023 / 28035 / 0 | 537612006 / 483932739 | 155950 | 12618 / 155897 | 12.355128 | 11174 / 62 |

### Resource, isolation, and cleanup evidence

- Continuous resource samples: `228`; overall peak daemon RSS was `7057540 KiB` (`6.73 GiB`) under the 8 GiB node limit, peak MinIO RSS was `466664 KiB`, and minimum sampled top-cgroup available memory was `6734868 KiB`.
- All captured container states had `OOMKilled=false`; the baseline exited `0`; `resource-sampler-errors.log` and `environment-pressure.log` were empty. No competing container was detected.
- Saturation/release gauges: `newerdb_active_connections` was `256` while held and `0` after release; post-restart metrics also showed `0` active connections.
- Durable bytes under the unique MinIO prefix: `1997520096` across `48929` objects.
- Cleanup check: no run containers, custom network, or custom volume remained; the post-run Docker network list contained only default `bridge`, `host`, and `none`.

### Release disposition

`NOT_ACCEPTED / PERFORMANCE_FAILED`: execution, functional checks, isolation, and cleanup passed, but median p95 exceeded the formal threshold and the 15% round-stability guard failed because round 1 was a severe outlier. This run does not authorize release admission.

### Raw evidence

- Build log: `target/v020-formal-4c8g-parallel-lease-wal-r5/build.log`
- Daemon logs: `target/v020-formal-4c8g-parallel-lease-wal-r5/daemon.log`, `target/v020-formal-4c8g-parallel-lease-wal-r5/daemon-before-restart.log`
- Baseline log/result: `target/v020-formal-4c8g-parallel-lease-wal-r5/oltp-baseline.log`, `target/v020-formal-4c8g-parallel-lease-wal-r5/oltp-baseline.json`, `target/v020-formal-4c8g-parallel-lease-wal-r5/oltp-baseline.tsv`
- Per-round metrics: `target/v020-formal-4c8g-parallel-lease-wal-r5/metrics-round-1-before.prom`, `target/v020-formal-4c8g-parallel-lease-wal-r5/metrics-round-1-after.prom`, `target/v020-formal-4c8g-parallel-lease-wal-r5/metrics-round-2-before.prom`, `target/v020-formal-4c8g-parallel-lease-wal-r5/metrics-round-2-after.prom`, `target/v020-formal-4c8g-parallel-lease-wal-r5/metrics-round-3-before.prom`, `target/v020-formal-4c8g-parallel-lease-wal-r5/metrics-round-3-after.prom`
- Connection/release metrics: `target/v020-formal-4c8g-parallel-lease-wal-r5/metrics-saturated.prom`, `target/v020-formal-4c8g-parallel-lease-wal-r5/metrics-released.prom`, `target/v020-formal-4c8g-parallel-lease-wal-r5/connection-257.log`, `target/v020-formal-4c8g-parallel-lease-wal-r5/reconnect.log`
- Restart evidence: `target/v020-formal-4c8g-parallel-lease-wal-r5/process-restart.log`, `target/v020-formal-4c8g-parallel-lease-wal-r5/metrics-after-restart.prom`, `target/v020-formal-4c8g-parallel-lease-wal-r5/admin-check-after-restart.log`, `target/v020-formal-4c8g-parallel-lease-wal-r5/object-inventory.txt`
- Resource/isolation evidence: `target/v020-formal-4c8g-parallel-lease-wal-r5/resource-samples.tsv`, `target/v020-formal-4c8g-parallel-lease-wal-r5/docker-stats-saturated.tsv`, `target/v020-formal-4c8g-parallel-lease-wal-r5/node-resource-config.json`, `target/v020-formal-4c8g-parallel-lease-wal-r5/resource-sampler-errors.log`, `target/v020-formal-4c8g-parallel-lease-wal-r5/environment-pressure.log`
- Durable/cleanup evidence: `target/v020-formal-4c8g-parallel-lease-wal-r5/durable-size.json`, `target/v020-formal-4c8g-parallel-lease-wal-r5/cleanup-check.txt`, `target/v020-formal-4c8g-parallel-lease-wal-r5/node-container-state.json`, `target/v020-formal-4c8g-parallel-lease-wal-r5/baseline-container-state.json`, `target/v020-formal-4c8g-parallel-lease-wal-r5/minio-container-state.json`

### Scope boundary

This result covers only the configured arm64 `10,000,000`-row × `256`-connection × `64`-active × `3`-round × `600`-second formal point-read/write gate under the exact `4 CPU / 8 GiB` NewerDB cgroup and its release thresholds. The intentionally excluded 1 TiB case is not a v0.2 blocker. Kubernetes same-Pod restart evidence is a separate gate.
