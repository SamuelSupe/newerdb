# OrbStack MinIO checkpoint-window diagnostic

## Result

Execution: PASS. The single arm64 run completed the exact 10,000,000-row preload, one 120-second workload round, 256-session saturation, 257th-connection rejection, release/reconnect, and cleanup. The runner exited 0; workload errors, unrecovered errors, and protocol errors were zero.

Diagnostic gate: NOT_ACCEPTED / PERFORMANCE_FAILED. The one-round TPS and overall p95 missed the diagnostic thresholds. This is a product-performance result, not an environment/setup failure. No formal run or rerun was started.

- Finished: 2026-08-28T17:59:54Z
- Run ID: `v020-checkpoint-window-diagnostic-4c8g-r25-20260829`
- Environment: isolated arm64 Ubuntu 24.04 OrbStack VM `newerdb-v020-perf8`; top cgroup 8 CPU / 14 GiB.
- Launch wrapper: Mac `caffeinate -dimsu` around `orb -m newerdb-v020-perf8`.
- NewerDB contract: exact 4 CPU / 8 GiB, `NanoCpus=4000000000`, `Memory=8589934592`, `MemorySwap=8589934592`, read-only root filesystem.
- Code path: 512 KiB SST; sequential remote lease ETag assertion, then immutable WAL PUT, then mutable database-head CAS; 64-shard exact-LRU row-block cache with physical-index blocks excluded; Manifest envelope zstd and all-level L0 range/Bloom pruning retained.
- Checkpoint candidate: minimum interval 1 minute; trigger at WAL >= 256 MiB; maximum interval 5 minutes.
- Acceptance CA bundle was mounted read-only for the build and Cargo TLS configuration; isolated Cargo/build caches were reused.
- Build profile: release for the daemon, CLI, and OLTP baseline.
- Workload: 10,000,000 rows, 256 connections, 64 active workers, 1 round, 120 seconds, batch size 1,000; nonformal diagnostic.
- Preload: 10,000,000 rows in 2,478,943 ms.
- Connection checks: 256 authenticated sessions held; the 257th authenticated protocol connection was rejected; a fresh authenticated connection succeeded after release.
- Restart checks: NOT COVERED; this nonformal diagnostic does not invoke the formal same-node restart/readiness sequence.

### Preflight and image evidence

- Top cgroup CPU: `cpu.max=800000 100000` (8 CPUs).
- Top cgroup memory: `memory.max=15032385536` bytes (14 GiB); preflight `memory.current=285315072` bytes.
- Docker was clean before launch: 0 containers, 0 volumes, and only `bridge`, `host`, and `none` networks.
- Fixed arm64 image digests were present: Rust `sha256:0e2bcaef56d041a486784e54104a81aebe0da44bd03019bd70bc0401e42e4a97`; MinIO client `sha256:a7fe349ef4bd8521fb8497f55c6042871b2ae640607cf99d9bede5e9bdf11727`; MinIO server `sha256:d249d1fb6966de4d8ad26c04754b545205ff15a62e4fd19ebd0f26fa5baacbc0`.
- The CA bundle and isolated Cargo/build caches were readable/writable as required; the r25 report and artifact paths were absent before launch.

### OLTP result

The baseline measured 121,358 ms elapsed for the configured 120-second round.

| rows | connections | active | round | elapsed | operations | reads | updates | errors | unrecovered | protocol | TPS | p50 | p95 | p99 | read p50 | read p95 | read p99 | update p50 | update p95 | update p99 |
|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| 10000000 | 256 | 64 | 1 | 121358ms | 717 | 352 | 365 | 0 | 0 | 0 | 5.908091 | 9631923us | 20487733us | 20488575us | 7577693us | 15492430us | 15630740us | 15436004us | 20488393us | 20488629us |

### Diagnostic gate inputs

- TPS: `5.908090885589395 < 380.483` — FAIL.
- Overall p95: `20487733us > 205440us` — FAIL.
- Errors: 0; unrecovered errors: 0; protocol errors: 0 — PASS.
- Round variation: not applicable to a one-round diagnostic.

### Durable, cache, object-store, WAL, group, and checkpoint deltas

The exact before/after metric snapshots cover the full workload round. Preload counters are already present in the before snapshot.

| counter | before | after | delta |
|---|---:|---:|---:|
| queries | 10003 | 10720 | +717 |
| commits | 0 | 365 | +365 |
| object reads | 11501 | 13144 | +1643 |
| object writes | 24567 | 24937 | +370 |
| object deletes | 1 | 1 | +0 |
| object bytes read | 145371380 | 177512908 | +32141528 |
| object bytes written | 218577345 | 240496763 | +21919418 |
| row-block cache hits | 8571 | 9323 | +752 |
| row-block cache misses | 258 | 754 | +496 |
| WAL batches | 10000 | 10021 | +21 |
| WAL transactions | 10000 | 10365 | +365 |
| group-commit batches | 0 | 16 | +16 |
| group-commit maximum transactions | 1 | 44 | gauge 44 after |
| checkpoint successes | 7 | 8 | +1 |
| checkpoint failures | 0 | 0 | +0 |
| checkpoint duration sum | 87.983729s | 96.391713s | +8.407984s |

The round-level WAL ratio was 17.380952 transactions per WAL batch. Final durable size under the unique MinIO prefix was 234,591,738 bytes across 14,644 objects.

### Preload and resource checkpoints

The baseline log records every 100,000-row preload boundary. The table gives the closest resource sample at each requested boundary.

| boundary | observed progress | NewerDB RSS | MinIO RSS | top available memory | checkpoint in-progress | checkpoint successes | checkpoint failures | last duration | OOM |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---|
| 1M | 1.0M | 1,768,232 KiB | 370,156 KiB | 12,135,292 KiB | 0 | 0 | 0 | 0s | false |
| 5M | 5.0M | 3,564,096 KiB | 424,304 KiB | 10,307,856 KiB | 0 | 3 | 0 | 15.8371s | false |
| 8M | 8.0M | 4,314,132 KiB | 429,592 KiB | 9,460,492 KiB | 0 | 6 | 0 | 6.93088s | false |
| 10M | 10.0M | 4,344,024 KiB | 411,804 KiB | 9,393,712 KiB | 0 | 7 | 0 | 12.8516s | false |

Preload samples observed successful checkpoints as the WAL threshold was reached: success totals advanced to 1, 2, 3, 4, 5, 6, and 7 during preload. The round added one success and no failures. In-progress samples occurred during preload; no resource sample showed an OOM or sampler/pressure error.

### Workload adjacent-sample timeline

The table uses adjacent 14-second samples from the first post-preload sample through the final sampler row. Rates are counter deltas divided by the adjacent interval; object and cache columns are read/write and hit/miss per second. The exact round totals above cover the full 121,358 ms baseline interval; the sampled window covers 112 seconds.

| sampled interval | dt | queries/s | commits/s | object read/write/s | cache hit/miss/s | WAL batches/s | checkpoint state | success delta | node CPU at end |
|---|---:|---:|---:|---:|---:|---:|---|---:|---:|
| s0–14 | 14s | 7.500 | 3.214 | 86.286 / 23.000 | 7.500 / 5.714 | 0.143 | 0→0 | +1 | 100.03% |
| s14–28 | 14s | 4.714 | 3.357 | 3.571 / 0.357 | 4.571 / 3.429 | 0.143 | 0→0 | +0 | 103.63% |
| s28–42 | 14s | 7.071 | 2.571 | 5.000 / 0.571 | 7.786 / 4.714 | 0.214 | 0→0 | +0 | 99.98% |
| s42–56 | 14s | 3.286 | 2.000 | 1.643 / 0.357 | 2.286 / 1.500 | 0.071 | 0→0 | +0 | 99.81% |
| s56–70 | 14s | 5.786 | 2.571 | 4.714 / 0.429 | 7.786 / 4.500 | 0.214 | 0→0 | +0 | 100.10% |
| s70–84 | 14s | 7.714 | 3.214 | 3.214 / 0.500 | 5.214 / 3.000 | 0.214 | 0→0 | +0 | 99.98% |
| s84–98 | 14s | 1.500 | 1.429 | 3.143 / 0.357 | 4.786 / 3.071 | 0.143 | 0→0 | +0 | 99.96% |
| s98–112 | 14s | 9.071 | 4.500 | 6.286 / 0.714 | 9.357 / 6.000 | 0.214 | 0→0 | +0 | 103.16% |

The first 42 sampled workload seconds were 7.500, 4.714, and 7.071 queries/s (6.429 queries/s weighted across those intervals). Every workload sample reported `checkpoint_in_progress=0`; the only workload success transition (`+1`) was observed in the first interval, without an in-progress sample. The sampling cadence cannot rule out an unsampled overlap, so no causal attribution is made. The sampled workload window totals were +653 queries, +320 commits, +1,594/+368 object reads/writes, +690/+447 cache hits/misses, and +19 WAL batches; these are partial-sample deltas, not the full-round totals.

### CPU, memory, isolation, and cleanup

- Continuous resource samples: 187; peak NewerDB RSS 4,440,200 KiB; peak MinIO RSS 451,792 KiB; minimum sampled top-cgroup available memory 9,380,668 KiB.
- All captured container states had `OOMKilled=false`; the baseline exited 0. `resource-sampler-errors.log` and `environment-pressure.log` were empty.
- Saturation/release gauges: `newerdb_active_connections` was 256 while held and 0 after release. The 257th connection diagnostic returned the expected non-zero result; the reconnect diagnostic succeeded.
- Cleanup passed: `cleanup-check.txt` has empty container, network, and volume sections; post-run Docker contained 0 containers and 0 volumes, with only `bridge`, `host`, and `none` networks. No r25-named resource remained.
- Final top-cgroup `memory.events`: `low=0 high=0 max=0 oom=0 oom_kill=0 oom_group_kill=0`.

### Comparison with prior diagnostics

These are one-round diagnostic observations, not formal admission results and do not establish causality.

| run | candidate summary | TPS | overall p95 | operations |
|---|---|---:|---:|---:|
| r14 | 2 GiB cache | 434.800 | 138202us | 52221 |
| r15 | Manifest zstd | 358.729 | 290874us | 43076 |
| r19 | row cache + all-level L0 pruning | 204.575 | 748654us | 24588 |
| r20 | checkpoint observability | 15.306 | 7123753us | 1863 |
| r21 | CLOCK/second-chance row-cache eviction | 28.361 | 4170222us | 3420 |
| r22 | 64-shard exact-LRU row-block cache | 328.262 | 270938us | 39416 |
| r23 | writer-warm sharded LRU | 281.466 | 318635us | 33874 |
| r24 | sequential lease/WAL ordering | 320.138 | 873924us | 38444 |
| r25 | checkpoint scheduling candidate | 5.908 | 20487733us | 717 |

r25 is below every listed prior diagnostic on throughput and has the highest p95. This is a single-run observation; it does not identify a cause. The round checkpoint delta was one success with no failure, while the workload sample intervals did not show an in-progress checkpoint.

### Raw evidence

- Build log: `target/v020-checkpoint-window-diagnostic-4c8g-r25/build.log`
- Baseline JSON/TSV/log: `target/v020-checkpoint-window-diagnostic-4c8g-r25/oltp-baseline.json`, `target/v020-checkpoint-window-diagnostic-4c8g-r25/oltp-baseline.tsv`, and `target/v020-checkpoint-window-diagnostic-4c8g-r25/oltp-baseline.log`
- Per-round metrics: `target/v020-checkpoint-window-diagnostic-4c8g-r25/metrics-round-1-before.prom` and `target/v020-checkpoint-window-diagnostic-4c8g-r25/metrics-round-1-after.prom`
- Saturation/release metrics: `target/v020-checkpoint-window-diagnostic-4c8g-r25/metrics-saturated.prom` and `target/v020-checkpoint-window-diagnostic-4c8g-r25/metrics-released.prom`
- Checkpoint/resource timeline: `target/v020-checkpoint-window-diagnostic-4c8g-r25/resource-samples.tsv`
- Connection/release evidence: `target/v020-checkpoint-window-diagnostic-4c8g-r25/connection-257.log` and `target/v020-checkpoint-window-diagnostic-4c8g-r25/reconnect.log`
- Resource/isolation evidence: `target/v020-checkpoint-window-diagnostic-4c8g-r25/docker-stats-saturated.tsv`, `target/v020-checkpoint-window-diagnostic-4c8g-r25/node-resource-config.json`, `target/v020-checkpoint-window-diagnostic-4c8g-r25/resource-sampler-errors.log`, and `target/v020-checkpoint-window-diagnostic-4c8g-r25/environment-pressure.log`
- Container states: `target/v020-checkpoint-window-diagnostic-4c8g-r25/node-container-state.json`, `target/v020-checkpoint-window-diagnostic-4c8g-r25/baseline-container-state.json`, and `target/v020-checkpoint-window-diagnostic-4c8g-r25/minio-container-state.json`
- Durable/cleanup evidence: `target/v020-checkpoint-window-diagnostic-4c8g-r25/durable-size.json` and `target/v020-checkpoint-window-diagnostic-4c8g-r25/cleanup-check.txt`

### Diagnostic disposition

NOT_ACCEPTED / PERFORMANCE_FAILED. Execution, functional checks, checkpoint observability, isolation, resource sampling, and cleanup passed, but the single diagnostic round measured TPS `5.908090885589395` below `380.483` and overall p95 `20487733us` above `205440us`. The round added one successful checkpoint and no failures; no sampled workload interval showed an in-progress checkpoint, and the sample cadence does not support causal attribution. This run does not authorize formal admission.

### Scope boundary

This result covers only the configured arm64 10,000,000-row × 256-connection × 64-active × one-round × 120-second diagnostic under the exact 4 CPU / 8 GiB NewerDB cgroup. It is not the 3 × 600-second formal gate; same-node restart/readiness is not covered by this nonformal path. Credentials were injected ephemerally and are not recorded here.
