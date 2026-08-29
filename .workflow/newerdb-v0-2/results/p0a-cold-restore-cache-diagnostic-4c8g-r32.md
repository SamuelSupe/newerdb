# P0-A cold checkpoint-restore/cache diagnostic — r32

## Disposition

- **Execution:** `PASS` — the single non-formal run completed, released all sessions, and passed reconnect and cleanup checks.
- **Diagnostic gate:** `NOT_ACCEPTED / PERFORMANCE_FAILED`.
- Observed TPS was `310.703830819335`, below the `380.483` threshold; observed overall p95 was `929535us`, above the `205440us` threshold.
- This run does not provide a formal admission result. It was not retried and no formal workload was started.

The candidate under test changes checkpoint restore pruning from a global `prune_inactive_versions` scan to touched-key `truncate_inactive_versions`, followed by a separate `prune_inactive_history` pass. The run therefore measures the candidate end to end, but does not establish a causal performance attribution. Relative to r31 (`395.579 TPS`, `217610us` p95), this run was slower (`310.704 TPS`, `929535us` p95); that comparison is evidence for non-acceptance, not proof of a regression cause.

## Run and environment

- Run: `v020-p0a-cold-restore-cache-diagnostic-4c8g-r32-20260829`
- Architecture: arm64/aarch64 in `newerdb-v020-perf8`, executed through the required Mac `caffeinate -dimsu` and OrbStack wrapper.
- Top runtime cgroup: 8 CPUs and 14 GiB; NewerDB container: exact 4 CPUs and 8 GiB.
- Profile: one non-formal smoke round, `10000000` preload rows, `256` configured connections, `64` active workers, `120s` workload.
- Build: release daemon, CLI, and benchmark runner; daemon root filesystem read-only.
- MinIO and NewerDB were disposable per-run services; credentials were ephemeral and are not recorded here.

## Execution and workload result

- Preload: `10000000` rows in `1337964ms`.
- Workload: `120210ms`, `37350` operations (`18674` reads and `18676` updates).
- Latency: p50 `99414us`, p95 `929535us`, p99 `1022504us`.
- Read latency p50/p95/p99: `86065/242979/630545us`.
- Update latency p50/p95/p99: `131306/979514/1098920us`.
- TPS: `310.703830819335`.
- Errors: query, unrecovered, conflict-retry, and protocol errors were all `0`.
- Saturation: all `256` sessions were held; the `257th` authenticated protocol connection was rejected with a non-zero result; a fresh authenticated reconnect succeeded after release.
- Baseline container: exit code `0`, `OOMKilled=false`.

## Phase metrics and deltas

The round-before and round-after Prometheus snapshots are in the artifact. The following are workload deltas; durations are seconds unless otherwise noted.

| Phase/counter | Before | After | Delta |
|---|---:|---:|---:|
| Queries | 10003 | 47353 | +37350 |
| Commits | 0 | 18676 | +18676 |
| Storage stat calls / duration | 30225 / 21.706285 | 32730 / 23.820907 | +2505 / +2.114622 |
| Storage GET calls / duration | 15165 / 6.223447 | 18780 / 27.154825 | +3615 / +20.931378 |
| Immutable PUT calls / duration | 17493 / 103.002419 | 19051 / 114.569366 | +1558 / +11.566947 |
| Head CAS calls / duration | 10160 / 45.476310 | 11323 / 50.223321 | +1163 / +4.747011 |
| Durable publish calls / duration | 10000 / 102.620167 | 11150 / 112.613891 | +1150 / +9.993724 |
| Row/block-cache hits | 18372 | 88335 | +69963 |
| Row/block-cache misses | 276 | 3294 | +3018 |
| Object reads / bytes | 15164 / 334534086 | 18779 / 423428348 | +3615 / +88894262 |
| Object writes / bytes | 27651 / 410499175 | 30372 / 437949753 | +2721 / +27450578 |
| Object deletes | 1 | 1 | +0 |
| WAL batches / transactions | 10000 / 10000 | 11150 / 28675 | +1150 / +18675 |
| Group-commit batches / max transactions | 0 / 1 | 981 / 62 | +981 / 62 |
| Checkpoint successes / failures | 20 / 0 | 21 / 0 | +1 / +0 |
| Checkpoint duration | 129.434869 | 139.815164 | +10.380295 |

Round-level transaction counters were `16.23913043478261` transactions per WAL batch and `0.33925894195759265` object operations per commit.

## Resource and phase-sampler evidence

- `resource-samples.tsv` has the native 26-column header, `105` valid data rows, and `0` malformed rows.
- Peak NewerDB RSS: `3795576 KiB`.
- Peak MinIO RSS: `462088 KiB`.
- Minimum top-cgroup available memory: `9975628 KiB`.
- Node and MinIO remained within their configured limits; the run ended without OOM. `resource-sampler-errors.log` and `environment-pressure.log` were both empty.
- Final top-cgroup `memory.events` counters `low/high/max/oom/oom_kill/oom_group_kill/sock_throttled` were all `0`.
- Durable prefix size: `431144334` bytes across `19051` objects; durable-size status was successful.

The workload phase completed without a product error, but the diagnostic gate failed on both throughput and latency. This report does not infer that checkpoint restore, cache behavior, remote I/O, or any single phase caused the result.

## Cleanup and raw evidence

Post-run cleanup was successful: Docker had `0` containers and `0` volumes, and only the default `bridge`, `host`, and `none` networks remained. `cleanup-check.txt` contained no residual entries beyond its section headers. The 1 TiB scenario remains explicitly excluded from v0.2.

Raw evidence is retained under `target/v020-p0a-cold-restore-cache-diagnostic-4c8g-r32-20260829/`:

- `oltp-baseline.json`, `oltp-baseline.tsv`, `oltp-baseline.log`
- `metrics-round-1-before.prom`, `metrics-round-1-after.prom`, `metrics-saturated.prom`, `metrics-released.prom`
- `resource-samples.tsv`, `docker-stats-saturated.tsv`, `node-resource-config.json`
- `node-container-state.json`, `baseline-container-state.json`, `minio-container-state.json`
- `durable-size.json`, `connection-257.log`, `reconnect.log`
- `build.log`, `daemon.log`, `cleanup-check.txt`
- `resource-sampler-errors.log`, `environment-pressure.log`

This was a diagnostic-only run: same-node restart was not covered, formal `3x600s` admission was not run, and no release admission is granted.
