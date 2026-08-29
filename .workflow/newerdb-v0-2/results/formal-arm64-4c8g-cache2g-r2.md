# OrbStack MinIO formal OLTP gate

## Result: NOT_ACCEPTED / EXECUTION_FAILED

Execution did not complete the formal gate. The 10M-row preload, 256-session saturation, and 257th-connection rejection completed, but the baseline failed during the three-round workload before producing a complete three-round result. This is an execution/timeout failure, not a product performance verdict.

Release admission: `NOT_ACCEPTED / EXECUTION_FAILED`. Median TPS, median p95, round variation, and the formal release thresholds are not evaluable because the baseline did not finish all three rounds. Formal execution was not retried.

- Finished: 2026-08-28T01:42:28Z
- Failure phase: `baseline-workload`
- Script exit status: `1`
- Baseline evidence: `oltp_baseline` reported `FAILED` after `3018.60s`; the wrapper observed baseline status `124` after `OLTP worker lost a protocol connection after 64 protocol errors: run OLTP operation timed out`.
- Environment: isolated arm64 Ubuntu 24.04 OrbStack VM `newerdb-v020-perf8`, top cgroup `8 CPU / 14 GiB`; exact NewerDB container contract `4 CPU / 8 GiB`.
- Launch wrapper: Mac `caffeinate -dimsu` around `orb -m newerdb-v020-perf8`.
- Code path: `512 KiB SST + level-sorted binary point lookup + tiered L0 promotion (max32/full reset L1) + 2 GiB SST block cache`.
- Acceptance CA bundle: `/etc/ssl/certs/ca-certificates.crt`, mounted read-only for the build and used through `CARGO_HTTP_CAINFO`/`SSL_CERT_FILE`.
- Configured workload: `10000000` rows, `256` connections, `64` active workers, `3` rounds, `600s` per round.
- Completed before failure: preload reached `10000000/10000000`; all `256` sessions were held; the `257th` authenticated connection was rejected.

### Partial workload evidence

No `oltp-baseline.json` or `oltp-baseline.tsv` was produced, so no complete per-round latency/TPS result exists. Round 1 and round 2 before/after metric snapshots were written:

| completed round | queries delta | commits delta | WAL batches delta | WAL transactions delta | object reads delta | object writes delta | object deletes delta | block-cache hits delta | block-cache misses delta |
|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| 1 | 337154 | 168573 | 14371 | 168562 | 16996 | 29075 | 0 | 666637 | 2690 |
| 2 | 358509 | 179246 | 15185 | 179246 | 14364 | 30532 | 0 | 727420 | 84 |

Round 3 did not produce before/after snapshots; its workers timed out and the baseline terminated. Query errors were `0` in the completed snapshots, but the baseline's 64 protocol timeouts prevent treating the formal execution as successful. The release/reconnect/restart phases were not reached, so durable-size evidence and post-release metrics were not produced.

### Resource and cleanup evidence

- Continuous samples: `214`; peak daemon RSS `3346496 KiB`; peak MinIO RSS `468768 KiB`; minimum runtime available memory `10347720 KiB`.
- Captured daemon, MinIO, and baseline states all had `OOMKilled=false`; resource-sampler diagnostics were empty.
- Competing-container evidence was empty; no environment-pressure event was recorded.
- Cleanup check recorded no run containers, custom network, or custom volume. A post-run Docker query on perf8 showed no containers, no custom volumes, and only default `bridge`, `host`, and `none` networks.

### Raw evidence

- Build log: `target/v020-formal-4c8g-cache2g-r2/build.log`
- Daemon log: `target/v020-formal-4c8g-cache2g-r2/daemon.log`
- Baseline log: `target/v020-formal-4c8g-cache2g-r2/oltp-baseline.log`
- Container states: `target/v020-formal-4c8g-cache2g-r2/node-container-state.json`, `target/v020-formal-4c8g-cache2g-r2/minio-container-state.json`, `target/v020-formal-4c8g-cache2g-r2/baseline-container-state.json`
- Saturation metrics: `target/v020-formal-4c8g-cache2g-r2/metrics-saturated.prom`
- Round 1 metrics: `target/v020-formal-4c8g-cache2g-r2/metrics-round-1-before.prom`, `target/v020-formal-4c8g-cache2g-r2/metrics-round-1-after.prom`
- Round 2 metrics: `target/v020-formal-4c8g-cache2g-r2/metrics-round-2-before.prom`, `target/v020-formal-4c8g-cache2g-r2/metrics-round-2-after.prom`
- Resource samples: `target/v020-formal-4c8g-cache2g-r2/resource-samples.tsv`
- Sampler diagnostics: `target/v020-formal-4c8g-cache2g-r2/resource-sampler-errors.log`
- Environment pressure: `target/v020-formal-4c8g-cache2g-r2/environment-pressure.log`
- Cleanup check: `target/v020-formal-4c8g-cache2g-r2/cleanup-check.txt`
- NewerDB resource contract: `target/v020-formal-4c8g-cache2g-r2/node-resource-config.json`
- 257th connection diagnostic: `target/v020-formal-4c8g-cache2g-r2/connection-257.log`

No production code, acceptance script, release documentation, or Git state was changed for this execution.
