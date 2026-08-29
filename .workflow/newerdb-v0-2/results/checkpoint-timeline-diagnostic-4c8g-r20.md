# OrbStack MinIO checkpoint-timeline diagnostic

## Result

Execution: PASS. A real read-only NewerDB process backed by disposable OrbStack MinIO completed the exact 10,000,000-row preload, one 120-second workload round, 256-session saturation, 257th-connection rejection, release/reconnect, and cleanup. The runner exited 0; workload errors, unrecovered errors, and protocol errors were all zero.

Diagnostic gate: NOT_ACCEPTED / PERFORMANCE_FAILED. TPS and overall p95 missed the diagnostic thresholds. This is a product-performance result, not an environment/setup failure. No formal run or rerun was started.

- Finished: 2026-08-28T09:49:32Z
- Run ID: v020-checkpoint-timeline-diagnostic-4c8g-r20-20260828
- Environment: isolated arm64 Ubuntu 24.04 OrbStack VM newerdb-v020-perf8; top cgroup 8 CPU / 14 GiB.
- Launch wrapper: Mac caffeinate -dimsu around orb -m newerdb-v020-perf8.
- NewerDB contract: exact 4 CPU / 8 GiB, NanoCpus=4000000000, Memory=8589934592, MemorySwap=8589934592, read-only root filesystem.
- Code path: 512 KiB SST; Manifest envelope zstd; 2 GiB row-block cache; physical-index SST blocks excluded from the shared row-block cache; row-cache access-order update has the pre-BTreeSet behavior; all-level L0 range/Bloom pruning retained. This candidate adds checkpoint outcome/duration observability only; checkpoint scheduling and business logic were unchanged.
- Acceptance CA bundle was mounted read-only for build and Cargo TLS configuration.
- Build profile: release for the daemon, CLI, and benchmark runner.
- Workload: 10,000,000 rows, 256 connections, 64 active workers, 1 round, 120 seconds, batch size 1,000.
- Preload: 10,000,000 rows in 1,394,665 ms.
- Connection checks: 256 authenticated sessions held; the 257th authenticated protocol connection was rejected; a fresh authenticated connection succeeded after release.
- Restart checks: NOT COVERED; this nonformal diagnostic path does not invoke the formal same-node restart/readiness sequence.

### Preflight and image evidence

- Top cgroup CPU: cpu.max=800000 100000 (8 CPUs).
- Top cgroup memory: memory.max=15032385536 bytes (14 GiB); preflight memory.current=181854208 bytes.
- Docker was clean before launch: 0 containers, 0 volumes, and only default bridge, host, and none networks.
- Fixed arm64 image digests were present: Rust sha256:0e2bcaef56d041a486784e54104a81aebe0da44bd03019bd70bc0401e42e4a97; MinIO client sha256:a7fe349ef4bd8521fb8497f55c6042871b2ae640607cf99d9bede5e9bdf11727; MinIO server sha256:d249d1fb6966de4d8ad26c04754b545205ff15a62e4fd19ebd0f26fa5baacbc0.
- The CA bundle and isolated Cargo/build caches were readable/writable as required; the r20 report and artifact paths did not exist before launch.

### OLTP result

| rows | connections | active | round | duration | operations | errors | TPS | p50 | p95 | p99 | read p50 | read p95 | read p99 | update p50 | update p95 | update p99 |
|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| 10000000 | 256 | 64 | 1 | 120s | 1863 | 0 | 15.30649983740066 | 4206274us | 7123753us | 7619867us | 3413006us | 4624496us | 5725450us | 4795898us | 7249607us | 7619925us |

### Diagnostic gate inputs

- TPS: 15.30649983740066 < 380.483 — FAIL.
- Overall p95: 7123753us > 205440us — FAIL.
- Errors: 0; unrecovered errors: 0; protocol errors: 0 — PASS.
- Round variation: not applicable to a one-round diagnostic.

### Durable/object-store and transaction counters

| round | query errors | commits | WAL batches | WAL transactions | tx/WAL batch | group batches | group max transactions | object reads | object writes | object deletes | object operations/commit |
|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| 1 | 0 | 932 | 63 | 808 | 12.825396825396826 | 59 | 31 | 1931 | 653 | 0 | 2.772532188841202 |

The WAL and object counters above are workload deltas from the round-1 before/after metric snapshots. The WAL baseline already contained 10,000 preload batches and 10,000 preload transactions.

### Row-cache and object deltas

Physical-index SST blocks were not counted in the shared row-block cache for this run; the cache counters below therefore describe row-block cache behavior.

| counter | before | after | delta |
|---|---:|---:|---:|
| shared row-block cache hits | 18422 | 20680 | +2258 |
| shared row-block cache misses | 275 | 1310 | +1035 |
| object reads | 14703 | 16634 | +1931 |
| object writes | 27331 | 27984 | +653 |
| object deletes | 1 | 1 | +0 |
| object bytes read | 319677881 | 386229883 | +66552002 |
| object bytes written | 395592001 | 440314528 | +44722527 |

### Checkpoint timeline and adjacent-sample rates

The round-1 metric snapshots show 20 successful checkpoints before workload start and 22 after it: workload delta success=2, failure=0. Checkpoint duration sum increased from 131.565462s to 144.469950s, a workload delta of 12.904488s across two checkpoints; the final last duration was 4.017668s.

The resource sampler recorded 110 data samples at approximately 10-second cadence. The boundary interval below contains the tail of preload and the beginning of workload and is not used for the workload-only aggregate. Rates are deltas divided by adjacent sample timestamp seconds. Node CPU is the ending sample's daemon CPU.

| sample interval UTC | dt | queries/s | commits/s | object read/write/s | cache hit/miss/s | WAL batches/s | checkpoint in-progress | success/failure delta | last duration at end | node CPU at end |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| 09:47:18 to 09:47:32 (boundary) | 14s | 15.500 | 4.643 | 71.500 / 40.286 | 17.286 / 12.143 | 1.857 | 0 to 1 | +0 / +0 | 3.20906s | 147.14% |
| 09:47:32 to 09:47:46 | 14s | 16.143 | 7.214 | 9.786 / 1.071 | 16.286 / 9.357 | 0.429 | 1 to 0 | +1 / +0 | 8.88682s | 99.85% |
| 09:47:46 to 09:48:01 | 15s | 13.600 | 7.067 | 8.867 / 1.000 | 15.067 / 8.733 | 0.467 | 0 to 0 | +0 / +0 | 8.88682s | 101.70% |
| 09:48:01 to 09:48:15 | 14s | 15.929 | 8.500 | 11.143 / 1.286 | 20.786 / 10.929 | 0.571 | 0 to 0 | +0 / +0 | 8.88682s | 106.36% |
| 09:48:15 to 09:48:29 | 14s | 11.286 | 5.429 | 5.714 / 0.929 | 13.714 / 5.500 | 0.429 | 0 to 0 | +0 / +0 | 8.88682s | 99.90% |
| 09:48:29 to 09:48:43 | 14s | 18.071 | 9.071 | 11.786 / 1.429 | 23.500 / 8.714 | 0.571 | 0 to 0 | +1 / +0 | 4.01767s | 101.63% |
| 09:48:43 to 09:48:57 | 14s | 16.429 | 7.786 | 6.429 / 1.143 | 18.286 / 6.143 | 0.500 | 0 to 0 | +0 / +0 | 4.01767s | 99.92% |
| 09:48:57 to 09:49:11 | 14s | 16.357 | 8.714 | 7.929 / 1.214 | 24.214 / 7.786 | 0.571 | 0 to 0 | +0 / +0 | 4.01767s | 104.30% |
| 09:49:11 to 09:49:25 | 14s | 10.286 | 7.643 | 4.214 / 1.286 | 13.929 / 4.000 | 0.571 | 0 to 0 | +0 / +0 | 4.01767s | 2.67% |

Across the observed workload-only sample window (09:47:32 to 09:49:25, 113s), deltas were queries=1667, commits=867, object reads/writes=931/132, cache hits/misses=2056/865, and WAL batches=58. The corresponding rates were 14.752 queries/s, 7.673 commits/s, 8.239/1.168 object operations/s, 18.195/7.655 cache accesses/s, and 0.513 WAL batches/s. This sample window excludes the first and last partial boundaries; the exact round totals are in the OLTP and metric-snapshot sections above.

Checkpoint overlap finding: the directly observed in-progress window (09:47:32 to 09:47:46) completed successfully and ran at 16.143 queries/s, above the no-checkpoint observed-interval weighted rate of 13.976 queries/s. The second workload checkpoint completion occurred between 09:48:29 and 09:48:43, where the sample rate was 18.071 queries/s; no in-progress sample landed in that interval. The lowest observed rates, 11.286 and 10.286 queries/s, occurred in intervals without an in-progress state or success transition. Therefore, no observed throughput decline overlaps a sampled checkpoint window; the sampling cadence cannot prove that the second short window had no transient overlap, and no causal performance attribution is made.

### CPU, memory, isolation, and cleanup

- Continuous resource samples: 110; peak NewerDB RSS 3,552,680 KiB; peak MinIO RSS 459,920 KiB; minimum sampled top-cgroup available memory 10,213,268 KiB.
- All captured container states had OOMKilled=false; the baseline exited 0; resource-sampler-errors.log and environment-pressure.log were empty.
- Saturation/release gauges: newerdb_active_connections was 256 while held and 0 after release. The 257th connection diagnostic returned a non-zero result as expected; the reconnect diagnostic succeeded.
- Cleanup passed: no run containers, custom network, or custom volume remained; post-run Docker contained 0 containers and 0 volumes, with only bridge, host, and none networks.

### Comparison with r19, r15, and r14

These are one-round diagnostic observations. They are not formal admission results and do not establish causality for the observed differences.

| run | TPS | overall p95 | operations | row-cache hits / misses | object reads / writes | durable bytes / objects | peak node RSS | min available |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| r14, 2 GiB cache | 434.800 | 138202us | 52221 | +99886 / +2626 | 4438 / 5451 | 706199156 / 16839 | 3057808 KiB | 10666168 KiB |
| r15, Manifest zstd | 358.729 | 290874us | 43076 | +81717 / +2678 | 4348 / 4116 | 446426645 / 19593 | 3528128 KiB | 10315520 KiB |
| r19, row cache + all-level L0 pruning | 204.575 | 748654us | 24588 | +45528 / +2642 | 3545 / 2748 | 433926674 / 18769 | 3517896 KiB | 10206708 KiB |
| r20, checkpoint observability | 15.306 | 7123753us | 1863 | +2258 / +1035 | 1931 / 653 | 434179625 / 17744 | 3552680 KiB | 10213268 KiB |

### Raw evidence

- Build log: target/v020-checkpoint-timeline-diagnostic-4c8g-r20/build.log
- Baseline JSON: target/v020-checkpoint-timeline-diagnostic-4c8g-r20/oltp-baseline.json
- Baseline TSV/log: target/v020-checkpoint-timeline-diagnostic-4c8g-r20/oltp-baseline.tsv and target/v020-checkpoint-timeline-diagnostic-4c8g-r20/oltp-baseline.log
- Per-round metrics: target/v020-checkpoint-timeline-diagnostic-4c8g-r20/metrics-round-1-before.prom and target/v020-checkpoint-timeline-diagnostic-4c8g-r20/metrics-round-1-after.prom
- Saturation/release metrics: target/v020-checkpoint-timeline-diagnostic-4c8g-r20/metrics-saturated.prom and target/v020-checkpoint-timeline-diagnostic-4c8g-r20/metrics-released.prom
- Checkpoint timeline and resource evidence: target/v020-checkpoint-timeline-diagnostic-4c8g-r20/resource-samples.tsv
- Connection/release evidence: target/v020-checkpoint-timeline-diagnostic-4c8g-r20/connection-257.log and target/v020-checkpoint-timeline-diagnostic-4c8g-r20/reconnect.log
- Resource/isolation evidence: target/v020-checkpoint-timeline-diagnostic-4c8g-r20/docker-stats-saturated.tsv, target/v020-checkpoint-timeline-diagnostic-4c8g-r20/node-resource-config.json, target/v020-checkpoint-timeline-diagnostic-4c8g-r20/resource-sampler-errors.log, and target/v020-checkpoint-timeline-diagnostic-4c8g-r20/environment-pressure.log
- Container state: target/v020-checkpoint-timeline-diagnostic-4c8g-r20/node-container-state.json, target/v020-checkpoint-timeline-diagnostic-4c8g-r20/baseline-container-state.json, and target/v020-checkpoint-timeline-diagnostic-4c8g-r20/minio-container-state.json
- Durable/cleanup evidence: target/v020-checkpoint-timeline-diagnostic-4c8g-r20/durable-size.json and target/v020-checkpoint-timeline-diagnostic-4c8g-r20/cleanup-check.txt
- Comparison reports: .workflow/newerdb-v0-2/results/row-cache-l0-pruning-diagnostic-4c8g-r19.md, .workflow/newerdb-v0-2/results/manifest-zstd-diagnostic-4c8g-r15.md, and .workflow/newerdb-v0-2/results/sst-512k-tiered-cache2g-diagnostic-4c8g-r14.md

### Diagnostic disposition

NOT_ACCEPTED / PERFORMANCE_FAILED. Execution, functional checks, checkpoint observability, isolation, and cleanup passed, but the single diagnostic round missed both TPS and p95 thresholds. The observed sampled throughput declines did not overlap a sampled checkpoint in-progress window; this is an observation, not a causal claim. This run does not authorize formal admission.

### Scope boundary

This result covers only the configured arm64 10,000,000-row × 256-connection × 64-active × one-round × 120-second diagnostic under the exact 4 CPU / 8 GiB NewerDB cgroup. It is not the 3 × 600-second formal gate; same-node restart/readiness is not covered by this nonformal path. The intentionally excluded 1 TiB case is not part of v0.2. Credentials were injected ephemerally and are not recorded here.
