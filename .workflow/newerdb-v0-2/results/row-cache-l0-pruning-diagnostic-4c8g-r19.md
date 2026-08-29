# OrbStack MinIO row-cache/L0-pruning diagnostic

## Result

Execution: PASS. A real read-only NewerDB process backed by disposable OrbStack MinIO completed the exact 10,000,000-row preload, one 120-second workload round, 256-session saturation, 257th-connection rejection, release/reconnect, and cleanup. The runner exited 0; workload errors, unrecovered errors, and protocol errors were all zero.

Diagnostic gate: NOT_ACCEPTED / PERFORMANCE_FAILED. TPS and overall p95 missed the diagnostic thresholds. This is a product-performance result, not an environment/setup failure. No formal run or rerun was started.

- Finished: 2026-08-28T09:03:00Z
- Run ID: v020-row-cache-l0-pruning-diagnostic-4c8g-r19-20260828
- Environment: isolated arm64 Ubuntu 24.04 OrbStack VM newerdb-v020-perf8; top cgroup 8 CPU / 14 GiB.
- Launch wrapper: Mac caffeinate -dimsu around orb -m newerdb-v020-perf8.
- NewerDB contract: exact 4 CPU / 8 GiB, NanoCpus=4000000000, Memory=8589934592, MemorySwap=8589934592, read-only root filesystem.
- Code path: 512 KiB SST; Manifest envelope zstd; 2 GiB row-block cache; physical-index SST blocks excluded from the shared row-block cache; row-cache access-order update has the pre-BTreeSet behavior; all-level L0 range/Bloom pruning retained.
- Acceptance CA bundle: mounted read-only for build and Cargo TLS configuration.
- Build profile: release for the daemon, CLI, and benchmark runner.
- Workload: 10,000,000 rows, 256 connections, 64 active workers, 1 round, 120 seconds, batch size 1,000.
- Preload: 10,000,000 rows in 1,389,242 ms.
- Connection checks: 256 authenticated sessions held; the 257th authenticated protocol connection was rejected; a fresh authenticated connection succeeded after release.
- Restart checks: NOT COVERED; this nonformal diagnostic path does not invoke the formal same-node restart/readiness sequence.

### Preflight and image evidence

- Top cgroup CPU: cpu.max=800000 100000 (8 CPUs).
- Top cgroup memory: memory.max=15032385536 bytes (14 GiB); preflight memory.current=164065280 bytes.
- Docker was clean before launch: 0 containers, 0 volumes, and only default bridge, host, and none networks.
- Fixed arm64 image digests were present: Rust sha256:0e2bcaef56d041a486784e54104a81aebe0da44bd03019bd70bc0401e42e4a97; MinIO client sha256:a7fe349ef4bd8521fb8497f55c6042871b2ae640607cf99d9bede5e9bdf11727; MinIO server sha256:d249d1fb6966de4d8ad26c04754b545205ff15a62e4fd19ebd0f26fa5baacbc0.
- The CA bundle and isolated Cargo/build caches were readable/writable as required; the r19 report and artifact paths did not exist before launch.

### OLTP result

| rows | connections | active | round | duration | operations | errors | TPS | p50 | p95 | p99 | read p50 | read p95 | read p99 | update p50 | update p95 | update p99 |
|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| 10000000 | 256 | 64 | 1 | 120s | 24588 | 0 | 204.5752837586621 | 88817us | 748654us | 6265955us | 87759us | 748452us | 4411275us | 92194us | 1117864us | 7857137us |

### Diagnostic gate inputs

- TPS: 204.5752837586621 < 380.483 — FAIL.
- Overall p95: 748654us > 205440us — FAIL.
- Errors: 0; unrecovered errors: 0; protocol errors: 0 — PASS.
- Round variation: not applicable to a one-round diagnostic.

### Durable/object-store and transaction counters

| round | query errors | commits | WAL batches | WAL transactions | tx/WAL batch | group batches | group max transactions | object reads | object writes | object deletes | object operations/commit |
|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| 1 | 0 | 12310 | 1110 | 12217 | 11.006306306306307 | 945 | 57 | 3545 | 2748 | 0 | 0.5112103980503656 |

The WAL and object counters above are workload deltas from the round-1 before/after metric snapshots. The WAL baseline already contained 10,000 preload batches and 10,000 preload transactions.

### Row-cache and object deltas

Physical-index SST blocks were not counted in the shared row-block cache for this run; the cache counters below therefore describe row-block cache behavior.

| counter | before | after | delta |
|---|---:|---:|---:|
| shared row-block cache hits | 18452 | 63980 | +45528 |
| shared row-block cache misses | 275 | 2917 | +2642 |
| object reads | 14669 | 18214 | +3545 |
| object writes | 27308 | 30056 | +2748 |
| object deletes | 1 | 1 | +0 |
| object bytes read | 318418178 | 418588210 | +100170032 |
| object bytes written | 394386154 | 440715895 | +46329741 |

### CPU, memory, isolation, and cleanup

- Continuous resource samples: 109; peak NewerDB RSS 3,517,896 KiB; peak MinIO RSS 449,668 KiB; minimum sampled top-cgroup available memory 10,206,708 KiB.
- All captured container states had OOMKilled=false; the baseline exited 0; resource-sampler-errors.log and environment-pressure.log were empty.
- Saturation/release gauges: newerdb_active_connections was 256 while held and 0 after release. The 257th connection diagnostic returned a non-zero result as expected; the reconnect diagnostic succeeded.
- Cleanup passed: no run containers, custom network, or custom volume remained; post-run Docker contained 0 containers and 0 volumes, with only bridge, host, and none networks.

### Comparison with r18, r17, r16, r15, and r14

These are one-round diagnostic observations. They are not formal admission results and do not establish causality for the observed differences.

| run | TPS | overall p95 | operations | row-cache hits / misses | object reads / writes | durable bytes / objects | peak node RSS | min available |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| r14, 2 GiB cache | 434.800 | 138202us | 52221 | +99886 / +2626 | 4438 / 5451 | 706199156 / 16839 | 3057808 KiB | 10666168 KiB |
| r15, Manifest zstd | 358.729 | 290874us | 43076 | +81717 / +2678 | 4348 / 4116 | 446426645 / 19593 | 3528128 KiB | 10315520 KiB |
| r16, shared row/index cache | 217.512 | 1428099us | 26121 | +48425 / +2675 | 3750 / 3219 | 439400611 / 19114 | 3705548 KiB | 10081508 KiB |
| r17, BTreeSet access order | 36.166 | 4325718us | 4343 | +6110 / +1941 | 2725 / 836 | 439162349 / 17946 | 3574612 KiB | 10209672 KiB |
| r18, all-level L0 pruning | 21.705 | 5369133us | 2638 | +3384 / +1361 | 2164 / 662 | 437385481 / 17829 | 3631480 KiB | 10117476 KiB |
| r19, row cache + all-level L0 pruning | 204.575 | 748654us | 24588 | +45528 / +2642 | 3545 / 2748 | 433926674 / 18769 | 3517896 KiB | 10206708 KiB |

### Raw evidence

- Build log: target/v020-row-cache-l0-pruning-diagnostic-4c8g-r19/build.log
- Baseline JSON: target/v020-row-cache-l0-pruning-diagnostic-4c8g-r19/oltp-baseline.json
- Baseline TSV/log: target/v020-row-cache-l0-pruning-diagnostic-4c8g-r19/oltp-baseline.tsv and target/v020-row-cache-l0-pruning-diagnostic-4c8g-r19/oltp-baseline.log
- Per-round metrics: target/v020-row-cache-l0-pruning-diagnostic-4c8g-r19/metrics-round-1-before.prom and target/v020-row-cache-l0-pruning-diagnostic-4c8g-r19/metrics-round-1-after.prom
- Saturation/release metrics: target/v020-row-cache-l0-pruning-diagnostic-4c8g-r19/metrics-saturated.prom and target/v020-row-cache-l0-pruning-diagnostic-4c8g-r19/metrics-released.prom
- Connection/release evidence: target/v020-row-cache-l0-pruning-diagnostic-4c8g-r19/connection-257.log and target/v020-row-cache-l0-pruning-diagnostic-4c8g-r19/reconnect.log
- Resource/isolation evidence: target/v020-row-cache-l0-pruning-diagnostic-4c8g-r19/resource-samples.tsv, target/v020-row-cache-l0-pruning-diagnostic-4c8g-r19/docker-stats-saturated.tsv, target/v020-row-cache-l0-pruning-diagnostic-4c8g-r19/node-resource-config.json, target/v020-row-cache-l0-pruning-diagnostic-4c8g-r19/resource-sampler-errors.log, and target/v020-row-cache-l0-pruning-diagnostic-4c8g-r19/environment-pressure.log
- Container state: target/v020-row-cache-l0-pruning-diagnostic-4c8g-r19/node-container-state.json, target/v020-row-cache-l0-pruning-diagnostic-4c8g-r19/baseline-container-state.json, and target/v020-row-cache-l0-pruning-diagnostic-4c8g-r19/minio-container-state.json
- Durable/cleanup evidence: target/v020-row-cache-l0-pruning-diagnostic-4c8g-r19/durable-size.json and target/v020-row-cache-l0-pruning-diagnostic-4c8g-r19/cleanup-check.txt
- Comparison reports: .workflow/newerdb-v0-2/results/index-l0-pruning-diagnostic-4c8g-r18.md, .workflow/newerdb-v0-2/results/logn-index-cache-diagnostic-4c8g-r17.md, .workflow/newerdb-v0-2/results/index-cache-diagnostic-4c8g-r16.md, .workflow/newerdb-v0-2/results/manifest-zstd-diagnostic-4c8g-r15.md, and .workflow/newerdb-v0-2/results/sst-512k-tiered-cache2g-diagnostic-4c8g-r14.md

### Diagnostic disposition

NOT_ACCEPTED / PERFORMANCE_FAILED. Execution, functional checks, isolation, and cleanup passed, but the single diagnostic round missed both TPS and p95 thresholds. This run does not authorize formal admission.

### Scope boundary

This result covers only the configured arm64 10,000,000-row × 256-connection × 64-active × one-round × 120-second diagnostic under the exact 4 CPU / 8 GiB NewerDB cgroup. It is not the 3 × 600-second formal gate; same-node restart/readiness is not covered by this nonformal path. The intentionally excluded 1 TiB case is not part of v0.2. Credentials were injected ephemerally and are not recorded here.
