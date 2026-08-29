# OrbStack MinIO CLOCK-cache timeline diagnostic

## Result

Execution: PASS. A real read-only NewerDB process backed by disposable OrbStack MinIO completed the exact 10,000,000-row preload, one 120-second workload round, 256-session saturation, 257th-connection rejection, release/reconnect, and cleanup. The runner exited 0; workload errors, unrecovered errors, and protocol errors were all zero.

Diagnostic gate: NOT_ACCEPTED / PERFORMANCE_FAILED. TPS and overall p95 both missed the diagnostic thresholds. This is a product-performance result, not an environment/setup failure. No formal run or rerun was started.

- Finished: 2026-08-28T10:30:25Z
- Run ID: `v020-clock-cache-timeline-diagnostic-4c8g-r21-20260828`
- Environment: isolated arm64 Ubuntu 24.04 OrbStack VM `newerdb-v020-perf8`; top cgroup 8 CPU / 14 GiB.
- Launch wrapper: Mac `caffeinate -dimsu` around `orb -m newerdb-v020-perf8`.
- NewerDB contract: exact 4 CPU / 8 GiB, `NanoCpus=4000000000`, `Memory=8589934592`, `MemorySwap=8589934592`, read-only root filesystem.
- Code path: 512 KiB SST; Manifest envelope zstd; 2 GiB row-block cache; physical-index SST blocks excluded from that cache; all-level L0 range/Bloom pruning; row-cache miss eviction uses VecDeque/generation second-chance (CLOCK) behavior with amortized O(1) eviction.
- Acceptance CA bundle was mounted read-only for build and Cargo TLS configuration; isolated Cargo/build caches were reused.
- Build profile: release for the daemon, CLI, and benchmark runner.
- Workload: 10,000,000 rows, 256 connections, 64 active workers, 1 round, 120 seconds, batch size 1,000.
- Preload: 10,000,000 rows in 1,347,817 ms.
- Connection checks: 256 authenticated sessions held; the 257th authenticated protocol connection was rejected; a fresh authenticated connection succeeded after release.
- Restart checks: NOT COVERED; this nonformal diagnostic path does not invoke the formal same-node restart/readiness sequence.

### Preflight and image evidence

- Top cgroup CPU: `cpu.max=800000 100000` (8 CPUs).
- Top cgroup memory: `memory.max=15032385536` bytes (14 GiB); preflight `memory.current=905302016` bytes and available memory was approximately 13.144 GiB.
- Docker was clean before launch: 0 containers, 0 volumes, and only default `bridge`, `host`, and `none` networks.
- Fixed arm64 image digests were present: Rust `sha256:0e2bcaef56d041a486784e54104a81aebe0da44bd03019bd70bc0401e42e4a97`; MinIO client `sha256:a7fe349ef4bd8521fb8497f55c6042871b2ae640607cf99d9bede5e9bdf11727`; MinIO server `sha256:d249d1fb6966de4d8ad26c04754b545205ff15a62e4fd19ebd0f26fa5baacbc0`.
- The CA bundle and isolated Cargo/build caches were readable/writable as required; the r21 report and artifact paths were absent before launch.

### OLTP result

| rows | connections | active | round | duration | operations | errors | TPS | p50 | p95 | p99 | read p50 | read p95 | read p99 | update p50 | update p95 | update p99 |
|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| 10000000 | 256 | 64 | 1 | 120s | 3420 | 0 | 28.361378550223442 | 2216262us | 4170222us | 4440472us | 1627062us | 2459942us | 3100218us | 2906315us | 4326041us | 4976324us |

The baseline measured 120,586 ms elapsed for the configured 120-second round. It recorded 1,709 read operations and 1,711 update operations.

### Diagnostic gate inputs

- TPS: `28.361378550223442 < 380.483` — FAIL.
- Overall p95: `4170222us > 205440us` — FAIL.
- Errors: 0; unrecovered errors: 0; protocol errors: 0 — PASS.
- Round variation: not applicable to a one-round diagnostic.

### Durable/object-store, cache, WAL, and checkpoint counters

The exact before/after metric snapshots cover the whole workload round. The counters below are deltas for that round; the preload counters are already present in the before snapshot.

| counter | before | after | delta |
|---|---:|---:|---:|
| queries | 10003 | 13423 | +3420 |
| commits | 0 | 1711 | +1711 |
| object reads | 14964 | 17378 | +2414 |
| object writes | 27462 | 28172 | +710 |
| object deletes | 1 | 1 | +0 |
| object bytes read | 325449627 | 403703179 | +78253552 |
| object bytes written | 401333377 | 445178912 | +43845535 |
| shared row-block cache hits | 18404 | 22982 | +4578 |
| shared row-block cache misses | 275 | 1916 | +1641 |
| WAL batches | 10000 | 10115 | +115 |
| WAL transactions | 10000 | 11523 | +1523 |
| group-commit batches | 0 | 100 | +100 |
| group-commit maximum transactions | 1 | 44 | gauge 44 after |
| checkpoint successes | 20 | 22 | +2 |
| checkpoint failures | 0 | 0 | +0 |
| checkpoint duration sum | 114.197314s | 122.662736s | +8.465422s |

The round-level WAL ratio was 13.243478 transactions per WAL batch; group-commit maximum was 44 transactions. Final durable size under the unique MinIO prefix was 439,014,485 bytes across 17,884 objects.

### Workload adjacent-sample timeline

The sampler emitted 105 data rows. The table uses adjacent samples after the preload boundary (`10:28:32Z` through `10:30:10Z`), so it reports 98 seconds of observed workload intervals. Exact round totals above come from the before/after metric snapshots and cover the full 120,586 ms round; the final approximately 22 seconds had no later sampler row before the baseline exited. Rates are counter deltas divided by the adjacent sample interval. Object and cache columns are `read/write` and `hit/miss` per second.

| sample interval UTC | dt | queries/s | commits/s | object read/write/s | cache hit/miss/s | WAL batches/s | checkpoint in-progress | success/failure delta | last duration at end | node CPU at end |
|---|---:|---:|---:|---:|---:|---:|---|---|---:|---:|
| 10:28:32–10:28:46 | 14s | 25.429 | 11.643 | 19.071 / 1.500 | 29.929 / 18.929 | 0.714 | 0→0 | +0 / +0 | 2.67234s | 99.84% |
| 10:28:46–10:29:00 | 14s | 28.857 | 15.143 | 66.786 / 28.857 | 35.286 / 18.143 | 0.857 | 0→1 | +0 / +0 | 2.67234s | 152.19% |
| 10:29:00–10:29:14 | 14s | 27.857 | 14.500 | 12.786 / 8.143 | 37.000 / 12.500 | 0.929 | 1→0 | +1 / +0 | 6.75697s | 104.37% |
| 10:29:14–10:29:28 | 14s | 29.500 | 14.214 | 12.857 / 2.214 | 40.071 / 12.714 | 1.071 | 0→0 | +0 / +0 | 6.75697s | 104.88% |
| 10:29:28–10:29:42 | 14s | 28.786 | 14.786 | 10.643 / 2.143 | 40.929 / 10.357 | 1.000 | 0→0 | +0 / +0 | 6.75697s | 101.49% |
| 10:29:42–10:29:56 | 14s | 28.571 | 14.143 | 8.357 / 2.071 | 41.071 / 8.214 | 1.000 | 0→0 | +0 / +0 | 6.75697s | 101.86% |
| 10:29:56–10:30:10 | 14s | 28.286 | 14.357 | 13.500 / 2.214 | 42.714 / 8.214 | 0.929 | 0→0 | +1 / +0 | 1.70845s | 101.59% |

The one sampled in-progress checkpoint window spans `10:28:46–10:29:14Z` (the two rows with `0→1` and `1→0` state). Its weighted observed query rate was 28.357 queries/s, versus 28.114 queries/s across the five observed intervals without an in-progress state. The second checkpoint success was observed as `+1` in the final row without an in-progress sample. The lowest sampled rate, 25.429 queries/s, occurred in the first listed interval with no in-progress state. Therefore no observed throughput decline overlaps a sampled checkpoint window; the sampler cadence cannot exclude an unsampled transient, and no causal performance attribution is made.

### CPU, memory, isolation, and cleanup

- Continuous resource samples: 105; peak NewerDB RSS 3,639,296 KiB; peak MinIO RSS 450,648 KiB; minimum sampled top-cgroup available memory 10,165,952 KiB (approximately 9.69 GiB).
- All captured container states had `OOMKilled=false`; the baseline exited 0; `resource-sampler-errors.log` and `environment-pressure.log` were empty.
- Saturation/release gauges: `newerdb_active_connections` was 256 while held and 0 after release. The 257th connection diagnostic returned the expected non-zero result; the reconnect diagnostic succeeded.
- Cleanup passed: the artifact cleanup check had empty container/network/volume sections; post-run Docker contained 0 containers and 0 volumes, with only `bridge`, `host`, and `none` networks. No r21-named container remained.

### Comparison with prior diagnostics

These are one-round diagnostic observations, not formal admission results. They do not establish causality for the observed differences.

| run | candidate summary | TPS | overall p95 | operations |
|---|---|---:|---:|---:|
| r14 | 2 GiB cache | 434.800 | 138202us | 52221 |
| r15 | Manifest zstd | 358.729 | 290874us | 43076 |
| r19 | row cache + all-level L0 pruning | 204.575 | 748654us | 24588 |
| r20 | checkpoint observability | 15.3065 | 7123753us | 1863 |
| r21 | CLOCK/second-chance row-cache eviction | 28.3614 | 4170222us | 3420 |

r21 is higher throughput and lower p95 than r20, but remains far below r19, r15, and r14 and misses both diagnostic thresholds. This single-run improvement over r20 is not sustained recovery; no performance attribution is made beyond the measured result.

### Raw evidence

- Build log: `target/v020-clock-cache-timeline-diagnostic-4c8g-r21/build.log`
- Baseline JSON: `target/v020-clock-cache-timeline-diagnostic-4c8g-r21/oltp-baseline.json`
- Baseline TSV/log: `target/v020-clock-cache-timeline-diagnostic-4c8g-r21/oltp-baseline.tsv` and `target/v020-clock-cache-timeline-diagnostic-4c8g-r21/oltp-baseline.log`
- Per-round metrics: `target/v020-clock-cache-timeline-diagnostic-4c8g-r21/metrics-round-1-before.prom` and `target/v020-clock-cache-timeline-diagnostic-4c8g-r21/metrics-round-1-after.prom`
- Saturation/release metrics: `target/v020-clock-cache-timeline-diagnostic-4c8g-r21/metrics-saturated.prom` and `target/v020-clock-cache-timeline-diagnostic-4c8g-r21/metrics-released.prom`
- Checkpoint/resource timeline: `target/v020-clock-cache-timeline-diagnostic-4c8g-r21/resource-samples.tsv`
- Connection/release evidence: `target/v020-clock-cache-timeline-diagnostic-4c8g-r21/connection-257.log` and `target/v020-clock-cache-timeline-diagnostic-4c8g-r21/reconnect.log`
- Resource/isolation evidence: `target/v020-clock-cache-timeline-diagnostic-4c8g-r21/docker-stats-saturated.tsv`, `target/v020-clock-cache-timeline-diagnostic-4c8g-r21/node-resource-config.json`, `target/v020-clock-cache-timeline-diagnostic-4c8g-r21/resource-sampler-errors.log`, and `target/v020-clock-cache-timeline-diagnostic-4c8g-r21/environment-pressure.log`
- Container state: `target/v020-clock-cache-timeline-diagnostic-4c8g-r21/node-container-state.json`, `target/v020-clock-cache-timeline-diagnostic-4c8g-r21/baseline-container-state.json`, and `target/v020-clock-cache-timeline-diagnostic-4c8g-r21/minio-container-state.json`
- Durable/cleanup evidence: `target/v020-clock-cache-timeline-diagnostic-4c8g-r21/durable-size.json` and `target/v020-clock-cache-timeline-diagnostic-4c8g-r21/cleanup-check.txt`
- Comparison reports: `.workflow/newerdb-v0-2/results/checkpoint-timeline-diagnostic-4c8g-r20.md`, `.workflow/newerdb-v0-2/results/row-cache-l0-pruning-diagnostic-4c8g-r19.md`, `.workflow/newerdb-v0-2/results/manifest-zstd-diagnostic-4c8g-r15.md`, and `.workflow/newerdb-v0-2/results/sst-512k-tiered-cache2g-diagnostic-4c8g-r14.md`

### Diagnostic disposition

NOT_ACCEPTED / PERFORMANCE_FAILED. Execution, functional checks, isolation, resource sampling, checkpoint observability, and cleanup passed, but the single diagnostic round missed both TPS and p95 thresholds. The sampled timeline does not show a throughput decline overlapping a checkpoint in-progress window, but it cannot prove absence of an unsampled transient. This run does not authorize formal admission.

### Scope boundary

This result covers only the configured arm64 10,000,000-row × 256-connection × 64-active × one-round × 120-second diagnostic under the exact 4 CPU / 8 GiB NewerDB cgroup. It is not the 3 × 600-second formal gate; same-node restart/readiness is not covered by this nonformal path. The intentionally excluded 1 TiB case is not part of v0.2. Credentials were injected ephemerally and are not recorded here.
