# OrbStack MinIO MVCC incremental-prune diagnostic

## Result

Execution: PASS. The single arm64 run completed the exact 10,000,000-row preload, one 120-second workload round, 256-session saturation, 257th-connection rejection, release/reconnect, and cleanup. The runner exited 0; workload errors, unrecovered errors, and protocol errors were zero.

Diagnostic gate: NOT_ACCEPTED / PERFORMANCE_FAILED. The one-round TPS and overall p95 missed the diagnostic thresholds. This is a product-performance result, not an environment/setup failure. No formal run or rerun was started.

- Finished: 2026-08-28T18:34:28Z
- Run ID: `v020-mvcc-incremental-prune-diagnostic-4c8g-r26-20260829`
- Environment: isolated arm64 Ubuntu 24.04 OrbStack VM `newerdb-v020-perf8`; top cgroup 8 CPU / 14 GiB.
- Launch wrapper: Mac `caffeinate -dimsu` around `orb -m newerdb-v020-perf8`.
- NewerDB contract: exact 4 CPU / 8 GiB, `NanoCpus=4000000000`, `Memory=8589934592`, `MemorySwap=8589934592`, read-only root filesystem.
- Code path: apply-time MVCC pruning limits row-version removal to keys modified by the current batch while retaining active-snapshot history; explicit `prune_inactive_versions` remains full-scope. The run also uses the r22 64-shard exact-LRU row-only cache, sequential lease ETag assertion before immutable WAL PUT before mutable head CAS, and the restored checkpoint 1-minute OR 256 MiB policy.
- Acceptance CA bundle was mounted read-only for the build and Cargo TLS configuration; isolated Cargo/build caches were reused.
- Build profile: release for the daemon, CLI, and OLTP baseline.
- Workload: 10,000,000 rows, 256 connections, 64 active workers, 1 round, 120 seconds, batch size 1,000; nonformal diagnostic.
- Preload: 10,000,000 rows in 1,358,992 ms.
- Connection checks: 256 authenticated sessions held; the 257th authenticated protocol connection was rejected; a fresh authenticated connection succeeded after release.
- Restart checks: NOT COVERED; this nonformal diagnostic does not invoke the formal same-node restart/readiness sequence.

### Preflight and image evidence

- Top cgroup CPU: `cpu.max=800000 100000` (8 CPUs).
- Top cgroup memory: `memory.max=15032385536` bytes (14 GiB); preflight `memory.current=1136918528` bytes.
- Docker was clean before launch: 0 containers, 0 volumes, and only `bridge`, `host`, and `none` networks.
- Fixed arm64 image digests were present: Rust `sha256:0e2bcaef56d041a486784e54104a81aebe0da44bd03019bd70bc0401e42e4a97`; MinIO client `sha256:a7fe349ef4bd8521fb8497f55c6042871b2ae640607cf99d9bede5e9bdf11727`; MinIO server `sha256:d249d1fb6966de4d8ad26c04754b545205ff15a62e4fd19ebd0f26fa5baacbc0`.
- The CA bundle and isolated Cargo/build caches were readable/writable as required; the r26 report and artifact paths were absent before launch.

### OLTP result

The baseline measured 120,060 ms elapsed for the configured 120-second round.

| rows | connections | active | round | elapsed | operations | reads | updates | errors | unrecovered | protocol | TPS | p50 | p95 | p99 | read p50 | read p95 | read p99 | update p50 | update p95 | update p99 |
|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| 10000000 | 256 | 64 | 1 | 120060ms | 42439 | 21227 | 21212 | 0 | 0 | 0 | 353.479019 | 88064us | 239681us | 3044320us | 87778us | 158165us | 2361105us | 88556us | 259284us | 4212064us |

### Diagnostic gate inputs

- TPS: `353.47901874992635 < 380.483` — FAIL.
- Overall p95: `239681us > 205440us` — FAIL.
- Errors: 0; unrecovered errors: 0; protocol errors: 0 — PASS.
- Round variation: not applicable to a one-round diagnostic.

### Durable, cache, object-store, WAL, group, and checkpoint deltas

The exact before/after metric snapshots cover the full workload round. Preload counters are already present in the before snapshot.

| counter | before | after | delta |
|---|---:|---:|---:|
| queries | 10003 | 52442 | +42439 |
| commits | 0 | 21212 | +21212 |
| object reads | 14973 | 19642 | +4669 |
| object writes | 27476 | 32030 | +4554 |
| object deletes | 1 | 1 | +0 |
| object bytes read | 326107659 | 428273677 | +102166018 |
| object bytes written | 401974710 | 448727600 | +46752890 |
| row-block cache hits | 18379 | 98660 | +80281 |
| row-block cache misses | 275 | 3013 | +2738 |
| WAL batches | 10000 | 12036 | +2036 |
| WAL transactions | 10000 | 31164 | +21164 |
| group-commit batches | 0 | 1797 | +1797 |
| group-commit maximum transactions | 1 | 61 | gauge 61 after |
| checkpoint successes | 20 | 22 | +2 |
| checkpoint failures | 0 | 0 | +0 |
| checkpoint duration sum | 125.429458s | 134.304560s | +8.875102s |

The round-level WAL ratio was 10.394892 transactions per WAL batch. Final durable size under the unique MinIO prefix was 441,370,699 bytes across 19,820 objects.

### Preload and resource checkpoints

The baseline log records every 100,000-row preload boundary. The table gives the closest resource sample at each requested boundary.

| boundary | observed progress | NewerDB RSS | MinIO RSS | top available memory | checkpoint in-progress | checkpoint successes | checkpoint failures | last duration | OOM |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---|
| 1M | 1.0M | 1,054,772 KiB | 410,268 KiB | 12,093,044 KiB | 0 | 1 | 0 | 2.18233s | false |
| 5M | 5.0M | 2,162,188 KiB | 426,392 KiB | 11,686,052 KiB | 0 | 9 | 0 | 17.9248s | false |
| 8M | 8.0M | 2,230,116 KiB | 436,792 KiB | 11,552,116 KiB | 0 | 16 | 0 | 2.53896s | false |
| 10M | 10.0M | 3,401,584 KiB | 435,392 KiB | 10,446,524 KiB | 0 | 20 | 0 | 2.89032s | false |

Checkpoint successes advanced repeatedly during preload as the configured 1-minute OR 256 MiB policy ran. Two additional successes occurred during the workload; no failures were recorded. In-progress samples occurred during preload and once during the sampled workload window; no resource sampler, pressure, or OOM condition was observed.

### Workload adjacent-sample timeline

The table uses adjacent samples from the first post-preload row through the final sampler row. Rates are counter deltas divided by the adjacent interval; object and cache columns are read/write and hit/miss per second. The exact round totals above cover the full 120,060 ms baseline interval; the sampled window covers 126 seconds and includes the first post-preload boundary.

| sampled interval | dt | queries/s | commits/s | object read/write/s | cache hit/miss/s | WAL batches/s | checkpoint state | success delta | node CPU at end |
|---|---:|---:|---:|---:|---:|---:|---|---:|---:|
| s0–14 | 14s | 22.643 | 7.000 | 16.786 / 4.714 | 22.857 / 16.500 | 2.286 | 0→0 | +0 | 99.77% |
| s14–28 | 14s | 27.643 | 14.071 | 20.214 / 1.929 | 32.786 / 20.071 | 0.929 | 0→0 | +0 | 102.59% |
| s28–42 | 14s | 23.786 | 11.929 | 66.643 / 34.857 | 31.786 / 18.000 | 0.857 | 0→1 | +0 | 142.62% |
| s42–56 | 14s | 22.500 | 11.357 | 11.214 / 1.643 | 26.714 / 10.857 | 0.714 | 1→0 | +1 | 105.93% |
| s56–69 | 13s | 553.615 | 280.000 | 127.231 / 73.308 | 955.462 / 126.923 | 36.615 | 0→0 | +0 | 52.74% |
| s69–83 | 14s | 674.929 | 337.000 | 11.143 / 56.429 | 1309.500 / 10.857 | 28.143 | 0→0 | +0 | 76.62% |
| s83–97 | 14s | 571.571 | 284.500 | 0.714 / 34.929 | 1119.000 / 0.571 | 17.429 | 0→0 | +0 | 79.43% |
| s97–112 | 15s | 508.933 | 255.333 | 82.533 / 46.933 | 999.267 / 0.533 | 23.200 | 0→0 | +1 | 29.07% |
| s112–126 | 14s | 630.786 | 315.714 | 0.429 / 76.071 | 1237.429 / 0.214 | 38.000 | 0→0 | +0 | 0.37% |

The first 42 sampled post-preload seconds were 22.643, 27.643, and 23.786 queries/s (weighted 24.690 queries/s). The only sampled workload checkpoint window was the third-to-fourth interval (`0→1` then `1→0`), with success observed at its end; the early low rates predate and overlap only the sampled transition, while the later high-rate intervals had no in-progress checkpoint. Because the sampler is periodic, this does not establish causality. The sampled window totals were +42,465 queries, +21,212 commits, +4,672/+4,605 object reads/writes, +80,331/+2,739 cache hits/misses, and +2,061 WAL batches; these include a small preload-boundary difference and are not the exact round deltas.

### CPU, memory, isolation, and cleanup

- Continuous resource samples: 107; peak NewerDB RSS 3,730,604 KiB; peak MinIO RSS 454,120 KiB; minimum sampled top-cgroup available memory 10,062,468 KiB.
- All captured container states had `OOMKilled=false`; the baseline exited 0. `resource-sampler-errors.log` and `environment-pressure.log` were empty.
- Saturation/release gauges: `newerdb_active_connections` was 256 while held and 0 after release. The 257th connection diagnostic returned the expected non-zero result; the reconnect diagnostic succeeded.
- Cleanup passed: `cleanup-check.txt` has empty container, network, and volume sections; post-run Docker contained 0 containers and 0 volumes, with only `bridge`, `host`, and `none` networks. No r26-named resource remained.
- Final top-cgroup `memory.events`: `low=0 high=0 max=0 oom=0 oom_kill=0 oom_group_kill=0`.

### Comparison with prior diagnostics

These are one-round diagnostic observations, not formal admission results and do not establish causality.

| run | candidate summary | TPS | overall p95 | operations |
|---|---|---:|---:|---:|
| r14 | 2 GiB cache | 434.800 | 138202us | 52221 |
| r22 | 64-shard exact-LRU row cache | 328.262 | 270938us | 39416 |
| r24 | sequential lease/WAL ordering | 320.138 | 873924us | 38444 |
| r25 | checkpoint scheduling candidate | 5.908 | 20487733us | 717 |
| r26 | MVCC incremental-prune candidate | 353.479 | 239681us | 42439 |

r26 improved over r22 and r24 on throughput and p95 and recovered far above r25, but remained below the TPS floor and above the p95 ceiling. This is a single-run observation; it does not establish a causal performance attribution or authorize formal admission.

### Raw evidence

- Build log: `target/v020-mvcc-incremental-prune-diagnostic-4c8g-r26-20260829/build.log`
- Baseline JSON/TSV/log: `target/v020-mvcc-incremental-prune-diagnostic-4c8g-r26-20260829/oltp-baseline.json`, `target/v020-mvcc-incremental-prune-diagnostic-4c8g-r26-20260829/oltp-baseline.tsv`, and `target/v020-mvcc-incremental-prune-diagnostic-4c8g-r26-20260829/oltp-baseline.log`
- Per-round metrics: `target/v020-mvcc-incremental-prune-diagnostic-4c8g-r26-20260829/metrics-round-1-before.prom` and `target/v020-mvcc-incremental-prune-diagnostic-4c8g-r26-20260829/metrics-round-1-after.prom`
- Saturation/release metrics: `target/v020-mvcc-incremental-prune-diagnostic-4c8g-r26-20260829/metrics-saturated.prom` and `target/v020-mvcc-incremental-prune-diagnostic-4c8g-r26-20260829/metrics-released.prom`
- Checkpoint/resource timeline: `target/v020-mvcc-incremental-prune-diagnostic-4c8g-r26-20260829/resource-samples.tsv`
- Connection/release evidence: `target/v020-mvcc-incremental-prune-diagnostic-4c8g-r26-20260829/connection-257.log` and `target/v020-mvcc-incremental-prune-diagnostic-4c8g-r26-20260829/reconnect.log`
- Resource/isolation evidence: `target/v020-mvcc-incremental-prune-diagnostic-4c8g-r26-20260829/docker-stats-saturated.tsv`, `target/v020-mvcc-incremental-prune-diagnostic-4c8g-r26-20260829/node-resource-config.json`, `target/v020-mvcc-incremental-prune-diagnostic-4c8g-r26-20260829/resource-sampler-errors.log`, and `target/v020-mvcc-incremental-prune-diagnostic-4c8g-r26-20260829/environment-pressure.log`
- Container states: `target/v020-mvcc-incremental-prune-diagnostic-4c8g-r26-20260829/node-container-state.json`, `target/v020-mvcc-incremental-prune-diagnostic-4c8g-r26-20260829/baseline-container-state.json`, and `target/v020-mvcc-incremental-prune-diagnostic-4c8g-r26-20260829/minio-container-state.json`
- Durable/cleanup evidence: `target/v020-mvcc-incremental-prune-diagnostic-4c8g-r26-20260829/durable-size.json` and `target/v020-mvcc-incremental-prune-diagnostic-4c8g-r26-20260829/cleanup-check.txt`

### Diagnostic disposition

NOT_ACCEPTED / PERFORMANCE_FAILED. Execution, functional checks, isolation, resource sampling, checkpoint observability, and cleanup passed, but the single diagnostic round measured TPS `353.47901874992635` below `380.483` and overall p95 `239681us` above `205440us`. The round added two successful checkpoints and no failures; the sampled workload showed one in-progress window and a completion transition, but the cadence does not support causal attribution. This run does not authorize formal admission.

### Scope boundary

This result covers only the configured arm64 10,000,000-row × 256-connection × 64-active × one-round × 120-second diagnostic under the exact 4 CPU / 8 GiB NewerDB cgroup. It is not the 3 × 600-second formal gate; same-node restart/readiness is not covered by this nonformal path. Credentials were injected ephemerally and are not recorded here.
