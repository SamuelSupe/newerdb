# OrbStack MinIO sharded-LRU timeline diagnostic

## Result

Execution: PASS. A real read-only NewerDB process backed by disposable OrbStack MinIO completed the exact 10,000,000-row preload, one 120-second workload round, 256-session saturation, 257th-connection rejection, release/reconnect, and cleanup. The runner exited 0; workload errors, unrecovered errors, and protocol errors were all zero.

Diagnostic gate: NOT_ACCEPTED / PERFORMANCE_FAILED. TPS passed neither the diagnostic floor nor the p95 latency ceiling. This is a product-performance result, not an environment/setup failure. No formal run or rerun was started.

- Finished: 2026-08-28T15:27:50Z
- Run ID: `v020-sharded-lru-timeline-diagnostic-4c8g-r22-20260828`
- Environment: isolated arm64 Ubuntu 24.04 OrbStack VM `newerdb-v020-perf8`; top cgroup 8 CPU / 14 GiB.
- Launch wrapper: Mac `caffeinate -dimsu` around `orb -m newerdb-v020-perf8`.
- NewerDB contract: exact 4 CPU / 8 GiB, `NanoCpus=4000000000`, `Memory=8589934592`, `MemorySwap=8589934592`, read-only root filesystem.
- Code path: 512 KiB SST; Manifest envelope zstd; 2 GiB row-block cache split across 64 shards with per-shard exact LRU; physical-index SST blocks excluded from that cache; all-level L0 range/Bloom pruning retained.
- Acceptance CA bundle was mounted read-only for build and Cargo TLS configuration; isolated Cargo/build caches were reused.
- Build profile: release for the daemon, CLI, and benchmark runner.
- Workload: 10,000,000 rows, 256 connections, 64 active workers, 1 round, 120 seconds, batch size 1,000.
- Preload: 10,000,000 rows in 1,440,700 ms.
- Connection checks: 256 authenticated sessions held; the 257th authenticated protocol connection was rejected; a fresh authenticated connection succeeded after release.
- Restart checks: NOT COVERED; this nonformal diagnostic path does not invoke the formal same-node restart/readiness sequence.

### Preflight and image evidence

- Top cgroup CPU: `cpu.max=800000 100000` (8 CPUs).
- Top cgroup memory: `memory.max=15032385536` bytes (14 GiB); preflight `memory.current=978595840` bytes and available memory was approximately 13.076 GiB.
- Docker was clean before launch: 0 containers, 0 volumes, and only default `bridge`, `host`, and `none` networks.
- Fixed arm64 image digests were present: Rust `sha256:0e2bcaef56d041a486784e54104a81aebe0da44bd03019bd70bc0401e42e4a97`; MinIO client `sha256:a7fe349ef4bd8521fb8497f55c6042871b2ae640607cf99d9bede5e9bdf11727`; MinIO server `sha256:d249d1fb6966de4d8ad26c04754b545205ff15a62e4fd19ebd0f26fa5baacbc0`.
- The CA bundle and isolated Cargo/build caches were readable/writable as required; the r22 report and artifact paths were absent before launch.

### OLTP result

| rows | connections | active | round | duration | operations | errors | TPS | p50 | p95 | p99 | read p50 | read p95 | read p99 | update p50 | update p95 | update p99 |
|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| 10000000 | 256 | 64 | 1 | 120s | 39416 | 0 | 328.26189212761795 | 88523us | 270938us | 3219852us | 87775us | 187562us | 1700629us | 89752us | 287215us | 3759235us |

The baseline measured 120,074 ms elapsed for the configured 120-second round. It recorded 19,693 read operations and 19,723 update operations.

### Diagnostic gate inputs

- TPS: `328.26189212761795 < 380.483` — FAIL.
- Overall p95: `270938us > 205440us` — FAIL.
- Errors: 0; unrecovered errors: 0; protocol errors: 0 — PASS.
- Round variation: not applicable to a one-round diagnostic.

### Durable/object-store, cache, WAL, group, and checkpoint counters

The exact before/after metric snapshots cover the whole workload round. The counters below are deltas for that round; the preload counters are already present in the before snapshot.

| counter | before | after | delta |
|---|---:|---:|---:|
| queries | 10003 | 49419 | +39416 |
| commits | 0 | 19723 | +19723 |
| object reads | 15207 | 19361 | +4154 |
| object writes | 27676 | 31214 | +3538 |
| object deletes | 1 | 1 | +0 |
| object bytes read | 339946471 | 433888188 | +93941717 |
| object bytes written | 415732532 | 455369415 | +39636883 |
| shared row-block cache hits | 18422 | 92937 | +74515 |
| shared row-block cache misses | 276 | 2948 | +2672 |
| WAL batches | 10000 | 11695 | +1695 |
| WAL transactions | 10000 | 29714 | +19714 |
| group-commit batches | 0 | 1452 | +1452 |
| group-commit maximum transactions | 1 | 63 | gauge 63 after |
| checkpoint successes | 21 | 23 | +2 |
| checkpoint failures | 0 | 0 | +0 |
| checkpoint duration sum | 152.091472s | 158.346458s | +6.254986s |

The round-level WAL ratio was 11.630678 transactions per WAL batch; group-commit maximum was 63 transactions. Final durable size under the unique MinIO prefix was 448,219,325 bytes across 19,336 objects.

### Preload and resource checkpoints

These are the observed progress boundaries reported during the preload, with the closest resource sample available at each boundary. The resource sampler emitted 113 data rows in total.

| preload boundary | observed progress | NewerDB RSS | MinIO RSS | top available memory | checkpoint in-progress | checkpoint successes | checkpoint failures | OOM |
|---|---|---:|---:|---:|---:|---:|---:|---|
| 1M | 1.3M | 1,107,860 KiB | 391,620 KiB | 12,794,856 KiB | 0 | 2 | 0 | false |
| 5M | 5.2M | 1,997,280 KiB | 425,632 KiB | 11,837,076 KiB | 0 | 10 | 0 | false |
| 8M | 8.0M | 3,436,580 KiB | 438,600 KiB | 10,428,380 KiB | 1 | 16 | 0 | false |
| 10M | 10.0M | 3,098,292 KiB | 443,852 KiB | 10,655,636 KiB | 0 | 21 | 0 | false |

### Workload adjacent-sample timeline

The table uses adjacent samples after the preload boundary (`15:25:52Z` through `15:27:41Z`), so it reports 109 seconds of observed workload intervals. Exact round totals above come from the before/after metric snapshots and cover the full 120,074 ms round; the final approximately 11 seconds had no later sampler row before the baseline exited. Rates are counter deltas divided by the adjacent sample interval. Object and cache columns are `read/write` and `hit/miss` per second.

| sample interval UTC | dt | queries/s | commits/s | object read/write/s | cache hit/miss/s | WAL batches/s | checkpoint in-progress | success/failure delta | last duration at end | node CPU at end |
|---|---:|---:|---:|---:|---:|---:|---|---|---:|---:|
| 15:25:52–15:26:05 | 13s | 30.846 | 14.385 | 20.846 / 1.923 | 32.538 / 20.692 | 0.923 | 0→0 | +0 / +0 | 7.36813s | 104.72% |
| 15:26:05–15:26:19 | 14s | 28.000 | 13.857 | 21.143 / 2.000 | 36.214 / 20.857 | 0.929 | 0→0 | +0 / +0 | 7.36813s | 108.14% |
| 15:26:19–15:26:33 | 14s | 23.643 | 13.714 | 33.500 / 6.214 | 32.571 / 14.429 | 0.714 | 0→0 | +1 / +0 | 3.86214s | 101.60% |
| 15:26:33–15:26:47 | 14s | 262.714 | 133.214 | 82.786 / 33.500 | 431.143 / 82.643 | 16.714 | 0→0 | +0 / +0 | 3.86214s | 63.59% |
| 15:26:47–15:27:00 | 13s | 762.000 | 379.615 | 34.923 / 73.385 | 1459.154 / 34.615 | 36.615 | 0→0 | +0 / +0 | 3.86214s | 68.74% |
| 15:27:00–15:27:14 | 14s | 560.000 | 280.214 | 0.714 / 36.929 | 1098.429 / 0.571 | 18.429 | 0→0 | +0 / +0 | 3.86214s | 79.30% |
| 15:27:14–15:27:28 | 14s | 413.857 | 206.500 | 85.500 / 28.500 | 811.000 / 0.143 | 11.714 | 0→0 | +1 / +0 | 2.39284s | 96.62% |
| 15:27:28–15:27:41 | 13s | 807.385 | 403.769 | 5.385 / 78.308 | 1576.231 / 5.077 | 39.077 | 0→0 | +0 / +0 | 2.39284s | 45.21% |

No workload sample observed `checkpoint_in_progress=1`; the two checkpoint successes appeared as `+1` at the ends of the `15:26:19–15:26:33` and `15:27:14–15:27:28` intervals. The lowest sampled query rate, 23.643 queries/s, ended with the first success transition, so an unsampled checkpoint overlap cannot be ruled out. The sampler therefore does not establish that checkpoint work caused the low interval, and no causal performance attribution is made.

### CPU, memory, isolation, and cleanup

- Continuous resource samples: 113; peak NewerDB RSS 3,442,788 KiB; peak MinIO RSS 450,156 KiB; minimum sampled top-cgroup available memory 10,337,440 KiB (approximately 9.86 GiB).
- All captured container states had `OOMKilled=false`; the baseline exited 0; `resource-sampler-errors.log` and `environment-pressure.log` were empty.
- Saturation/release gauges: `newerdb_active_connections` was 256 while held and 0 after release. The 257th connection diagnostic returned the expected non-zero result; the reconnect diagnostic succeeded.
- Cleanup passed: the artifact cleanup check had empty container/network/volume sections; post-run Docker contained 0 containers and 0 volumes, with only `bridge`, `host`, and `none` networks. No r22-named container remained.

### Comparison with prior diagnostics

These are one-round diagnostic observations, not formal admission results. They do not establish causality for the observed differences.

| run | candidate summary | TPS | overall p95 | operations |
|---|---|---:|---:|---:|
| r14 | 2 GiB cache | 434.800 | 138202us | 52221 |
| r15 | Manifest zstd | 358.729 | 290874us | 43076 |
| r19 | row cache + all-level L0 pruning | 204.575 | 748654us | 24588 |
| r21 | CLOCK/second-chance row-cache eviction | 28.361 | 4170222us | 3420 |
| r22 | 64-shard exact-LRU row-block cache | 328.262 | 270938us | 39416 |

r22 is substantially higher than r21 and r19 and has lower p95 than r21 and r19, but remains below r15 and r14 and misses both diagnostic thresholds. The result is a meaningful single-run improvement over r21, but one diagnostic does not establish sustained recovery or formal admission.

### Raw evidence

- Build log: `target/v020-sharded-lru-timeline-diagnostic-4c8g-r22/build.log`
- Baseline JSON: `target/v020-sharded-lru-timeline-diagnostic-4c8g-r22/oltp-baseline.json`
- Baseline TSV/log: `target/v020-sharded-lru-timeline-diagnostic-4c8g-r22/oltp-baseline.tsv` and `target/v020-sharded-lru-timeline-diagnostic-4c8g-r22/oltp-baseline.log`
- Per-round metrics: `target/v020-sharded-lru-timeline-diagnostic-4c8g-r22/metrics-round-1-before.prom` and `target/v020-sharded-lru-timeline-diagnostic-4c8g-r22/metrics-round-1-after.prom`
- Saturation/release metrics: `target/v020-sharded-lru-timeline-diagnostic-4c8g-r22/metrics-saturated.prom` and `target/v020-sharded-lru-timeline-diagnostic-4c8g-r22/metrics-released.prom`
- Checkpoint/resource timeline: `target/v020-sharded-lru-timeline-diagnostic-4c8g-r22/resource-samples.tsv`
- Connection/release evidence: `target/v020-sharded-lru-timeline-diagnostic-4c8g-r22/connection-257.log` and `target/v020-sharded-lru-timeline-diagnostic-4c8g-r22/reconnect.log`
- Resource/isolation evidence: `target/v020-sharded-lru-timeline-diagnostic-4c8g-r22/docker-stats-saturated.tsv`, `target/v020-sharded-lru-timeline-diagnostic-4c8g-r22/node-resource-config.json`, `target/v020-sharded-lru-timeline-diagnostic-4c8g-r22/resource-sampler-errors.log`, and `target/v020-sharded-lru-timeline-diagnostic-4c8g-r22/environment-pressure.log`
- Container state: `target/v020-sharded-lru-timeline-diagnostic-4c8g-r22/node-container-state.json`, `target/v020-sharded-lru-timeline-diagnostic-4c8g-r22/baseline-container-state.json`, and `target/v020-sharded-lru-timeline-diagnostic-4c8g-r22/minio-container-state.json`
- Durable/cleanup evidence: `target/v020-sharded-lru-timeline-diagnostic-4c8g-r22/durable-size.json` and `target/v020-sharded-lru-timeline-diagnostic-4c8g-r22/cleanup-check.txt`
- Comparison reports: `.workflow/newerdb-v0-2/results/clock-cache-timeline-diagnostic-4c8g-r21.md`, `.workflow/newerdb-v0-2/results/row-cache-l0-pruning-diagnostic-4c8g-r19.md`, `.workflow/newerdb-v0-2/results/manifest-zstd-diagnostic-4c8g-r15.md`, and `.workflow/newerdb-v0-2/results/sst-512k-tiered-cache2g-diagnostic-4c8g-r14.md`

### Diagnostic disposition

NOT_ACCEPTED / PERFORMANCE_FAILED. Execution, functional checks, isolation, resource sampling, checkpoint observability, and cleanup passed, but the single diagnostic round missed both TPS and p95 thresholds. No workload sample captured an in-progress checkpoint; the success transitions and sample cadence cannot rule out unsampled overlap, so no causal attribution is made. This run does not authorize formal admission.

### Scope boundary

This result covers only the configured arm64 10,000,000-row × 256-connection × 64-active × one-round × 120-second diagnostic under the exact 4 CPU / 8 GiB NewerDB cgroup. It is not the 3 × 600-second formal gate; same-node restart/readiness is not covered by this nonformal path. The intentionally excluded 1 TiB case is not part of v0.2. Credentials were injected ephemerally and are not recorded here.
