# OrbStack MinIO checkpoint/compaction writer-warm sharded-LRU diagnostic

## Result

Execution: PASS. The real arm64 run completed the exact 10,000,000-row preload, one 120-second workload round, 256-session saturation, 257th-connection rejection, release/reconnect, and cleanup. The runner exited 0; workload errors, unrecovered errors, and protocol errors were all zero.

Diagnostic gate: NOT_ACCEPTED / PERFORMANCE_FAILED. The one-round diagnostic measured TPS below 380.483 and overall p95 above 205440us. This is a product-performance result, not an environment/setup failure. No formal run or rerun was started.

- Finished: 2026-08-28T16:20:32Z
- Run ID: v020-write-warm-sharded-lru-diagnostic-4c8g-r23-20260828
- Environment: isolated arm64 Ubuntu 24.04 OrbStack VM newerdb-v020-perf8; top cgroup 8 CPU / 14 GiB.
- Launch wrapper: Mac caffeinate -dimsu around orb -m newerdb-v020-perf8.
- NewerDB contract: exact 4 CPU / 8 GiB, NanoCpus=4000000000, Memory=8589934592, MemorySwap=8589934592, read-only root filesystem.
- Code path: 512 KiB SST; 2 GiB row-block cache split across 64 shards with exact per-shard LRU; physical-index SST blocks remain outside the row cache; checkpoint/compaction row-SST writers warm the sharded cache; Manifest envelope zstd, level-sorted point lookup, and tiered L0 compaction remain enabled.
- Acceptance CA bundle was mounted read-only for the build and Cargo TLS configuration; isolated Cargo/build caches were reused.
- Build profile: release for the daemon, CLI, and OLTP baseline.
- Workload: 10,000,000 rows, 256 connections, 64 active workers, 1 round, 120 seconds, batch size 1,000.
- Preload: 10,000,000 rows in 1,845,740 ms.
- Connection checks: 256 authenticated sessions held; the 257th authenticated protocol connection was rejected; a fresh authenticated connection succeeded after release.
- Restart checks: NOT COVERED; this nonformal diagnostic does not invoke the formal same-node restart/readiness sequence.

### Preflight and image evidence

- Top cgroup CPU: cpu.max=800000 100000 (8 CPUs).
- Top cgroup memory: memory.max=15032385536 bytes (14 GiB); preflight memory.current=1350811648 bytes.
- Docker was clean before launch: 0 containers, 0 volumes, and only bridge, host, and none networks.
- Fixed arm64 image digests were present: Rust sha256:0e2bcaef56d041a486784e54104a81aebe0da44bd03019bd70bc0401e42e4a97; MinIO client sha256:a7fe349ef4bd8521fb8497f55c6042871b2ae640607cf99d9bede5e9bdf11727; MinIO server sha256:d249d1fb6966de4d8ad26c04754b545205ff15a62e4fd19ebd0f26fa5baacbc0.
- The CA bundle and isolated Cargo/build caches were readable/writable as required; the r23 report and artifact paths were absent before launch.

### OLTP result

| rows | connections | active | round | elapsed | operations | reads | updates | errors | unrecovered | protocol | TPS | p50 | p95 | p99 | read p50 | read p95 | read p99 | update p50 | update p95 | update p99 |
|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| 10000000 | 256 | 64 | 1 | 120348ms | 33874 | 16921 | 16953 | 0 | 0 | 0 | 281.4658671086015 | 95666us | 318635us | 5584887us | 91660us | 203663us | 4213042us | 101571us | 368951us | 8680129us |

### Diagnostic gate inputs

- TPS: 281.4658671086015 < 380.483 — FAIL.
- Overall p95: 318635us > 205440us — FAIL.
- Errors: 0; unrecovered errors: 0; protocol errors: 0 — PASS.
- Round variation: not applicable to a one-round diagnostic.

### Durable, cache, object-store, WAL, group, and checkpoint deltas

The exact before/after metric snapshots cover the full workload round. Preload counters are already present in the before snapshot.

| counter | before | after | delta |
|---|---:|---:|---:|
| queries | 10003 | 43877 | +33874 |
| commits | 0 | 16953 | +16953 |
| object reads | 14994 | 16773 | +1779 |
| object writes | 27705 | 30821 | +3116 |
| object deletes | 1 | 1 | +0 |
| object bytes read | 397675952 | 449847997 | +52172045 |
| object bytes written | 478576669 | 521669313 | +43092644 |
| row-block cache hits | 18700 | 84638 | +65938 |
| row-block cache misses | 11 | 526 | +515 |
| WAL batches | 10000 | 11388 | +1388 |
| WAL transactions | 10000 | 26947 | +16947 |
| group-commit batches | 0 | 1155 | +1155 |
| group-commit maximum transactions | 1 | 61 | gauge 61 after |
| checkpoint successes | 27 | 29 | +2 |
| checkpoint failures | 0 | 0 | +0 |
| checkpoint duration sum | 163.726963s | 177.612104s | +13.885141s |

Final durable size under the unique MinIO prefix was 514,696,207 bytes across 19,204 objects. The round-level WAL ratio was 12.209654 transactions per WAL batch.

### Preload and resource checkpoints

The closest sampled resource row at each requested progress boundary is shown below. The 10M row is the first post-preload sample and includes the first workload activity.

| boundary | observed progress | NewerDB RSS | MinIO RSS | top available memory | checkpoint in-progress | checkpoint successes | checkpoint failures | OOM |
|---|---|---:|---:|---:|---:|---:|---:|---|
| 1M | 1.0M | 1,296,164 KiB | 411,636 KiB | 12,510,568 KiB | 0 | 2 | 0 | false |
| 5M | 5.0M | 3,635,020 KiB | 426,440 KiB | 10,170,960 KiB | 0 | 12 | 0 | false |
| 8M | 8.0M | 6,152,552 KiB | 439,764 KiB | 7,631,368 KiB | 5 | 21 | 0 | false |
| 10M | 10.0M plus first workload sample | 6,200,876 KiB | 445,156 KiB | 7,592,744 KiB | 1 | 27 | 0 | false |

There were 142 resource-sample data rows. Peak NewerDB RSS was 6,200,876 KiB; peak MinIO RSS was 450,948 KiB; minimum sampled top-cgroup available memory was 7,544,108 KiB. Final top-cgroup memory.events reported low=0, high=0, max=0, oom=0, oom_kill=0, and oom_group_kill=0.

### Workload adjacent-sample timeline

The table uses adjacent samples from 16:18:33Z through 16:20:24Z. Rates are counter deltas divided by the sampled interval; object and cache columns are read/write and hit/miss per second. The full round totals above come from the before/after snapshots and cover the measured 120,348ms round.

| sample interval UTC | dt | queries/s | commits/s | object read/write/s | cache hit/miss/s | WAL batches/s | checkpoint state | success/failure delta | last duration at end | node CPU at end |
|---|---:|---:|---:|---:|---:|---:|---|---|---:|---:|
| 16:18:33–16:18:47 | 14s | 8.000 | 4.571 | 2.929 / 0.571 | 14.857 / 2.571 | 0.214 | 1→0 | +1 / +0 | 9.89399s | 102.02% |
| 16:18:47–16:19:01 | 14s | 7.571 | 3.000 | 1.429 / 0.643 | 13.286 / 1.286 | 0.214 | 0→0 | +0 / +0 | 9.89399s | 99.89% |
| 16:19:01–16:19:15 | 14s | 6.571 | 3.571 | 1.214 / 0.571 | 11.643 / 1.000 | 0.286 | 0→0 | +0 / +0 | 9.89399s | 100.04% |
| 16:19:15–16:19:29 | 14s | 622.286 | 313.286 | 26.286 / 77.929 | 1195.357 / 26.071 | 38.929 | 0→0 | +0 / +0 | 9.89399s | 73.20% |
| 16:19:29–16:19:43 | 14s | 474.357 | 237.857 | 70.857 / 50.571 | 926.929 / 2.286 | 16.357 | 0→0 | +1 / +0 | 3.99115s | 34.50% |
| 16:19:43–16:19:57 | 14s | 649.929 | 322.214 | 0.429 / 48.214 | 1270.286 / 0.286 | 24.071 | 0→0 | +0 / +0 | 3.99115s | 86.62% |
| 16:19:57–16:20:11 | 14s | 380.786 | 190.286 | 0.143 / 23.500 | 751.357 / 0.000 | 11.714 | 0→0 | +0 / +0 | 3.99115s | 97.00% |
| 16:20:11–16:20:24 | 13s | 279.308 | 143.692 | 0.231 / 15.538 | 551.000 / 0.000 | 7.692 | 0→0 | +0 / +0 | 3.99115s | 0.59% |

The first three sampled intervals, the first 42 seconds, remained a cold-start tail at 8.000, 7.571, and 6.571 queries/s; the cold start did not disappear. The first interval also began with checkpoint_in_progress=1 and ended at 0 with one success. The later sampled intervals reached 622.286, 474.357, 649.929, 380.786, and 279.308 queries/s. Because the sampler is periodic and the checkpoint transition is observed only at sample boundaries, this evidence cannot establish that checkpoint work caused the initial low throughput; no causal attribution is made.

### CPU, memory, isolation, and cleanup

- All captured node and MinIO container states had OOMKilled=false; the baseline exited 0.
- resource-sampler-errors.log and environment-pressure.log were empty.
- Saturation/release gauges recorded newerdb_active_connections=256 while held and 0 after release.
- The 257th connection diagnostic returned the expected non-zero protocol result; the reconnect diagnostic returned 1.
- Cleanup passed: cleanup-check.txt has empty container, network, and volume sections; post-run Docker had 0 containers and 0 volumes with only bridge, host, and none networks. No r23-named resource remained.

### Comparison with prior diagnostics

These are one-round diagnostic observations, not formal admission results and do not establish causality.

| run | candidate | TPS | overall p95 | operations | cache hits / misses delta | object reads / writes delta | peak node RSS |
|---|---|---:|---:|---:|---:|---:|---:|
| r14 | 2 GiB cache | 434.799578 | 138202us | 52221 | +99886 / +2626 | +4438 / +5451 | 3,057,808 KiB |
| r15 | Manifest zstd + 2ms group delay | 358.728985 | 290874us | 43076 | +81717 / +2678 | +4348 / +4116 | 3,528,128 KiB |
| r22 | 64-shard exact-LRU row cache | 328.261892 | 270938us | 39416 | +74515 / +2672 | +4154 / +3538 | 3,442,788 KiB |
| r23 | writer-warm 64-shard exact-LRU row cache | 281.465867 | 318635us | 33874 | +65938 / +515 | +1779 / +3116 | 6,200,876 KiB |

r23 reduced the workload cache-miss delta versus r22 (515 versus 2,672) and completed all functional/isolation checks, but throughput was lower and p95 higher than r22, r15, and r14. The single run does not identify the cause of that tradeoff.

### Raw evidence

- Build log: target/v020-write-warm-sharded-lru-diagnostic-4c8g-r23/build.log
- Baseline JSON/TSV/log: target/v020-write-warm-sharded-lru-diagnostic-4c8g-r23/oltp-baseline.json, target/v020-write-warm-sharded-lru-diagnostic-4c8g-r23/oltp-baseline.tsv, target/v020-write-warm-sharded-lru-diagnostic-4c8g-r23/oltp-baseline.log
- Per-round metrics: target/v020-write-warm-sharded-lru-diagnostic-4c8g-r23/metrics-round-1-before.prom and target/v020-write-warm-sharded-lru-diagnostic-4c8g-r23/metrics-round-1-after.prom
- Saturation/release metrics: target/v020-write-warm-sharded-lru-diagnostic-4c8g-r23/metrics-saturated.prom and target/v020-write-warm-sharded-lru-diagnostic-4c8g-r23/metrics-released.prom
- Resource timeline: target/v020-write-warm-sharded-lru-diagnostic-4c8g-r23/resource-samples.tsv
- Resource/isolation evidence: target/v020-write-warm-sharded-lru-diagnostic-4c8g-r23/docker-stats-saturated.tsv, target/v020-write-warm-sharded-lru-diagnostic-4c8g-r23/node-resource-config.json, target/v020-write-warm-sharded-lru-diagnostic-4c8g-r23/resource-sampler-errors.log, target/v020-write-warm-sharded-lru-diagnostic-4c8g-r23/environment-pressure.log
- Container states: target/v020-write-warm-sharded-lru-diagnostic-4c8g-r23/node-container-state.json, target/v020-write-warm-sharded-lru-diagnostic-4c8g-r23/baseline-container-state.json, target/v020-write-warm-sharded-lru-diagnostic-4c8g-r23/minio-container-state.json
- Connection/reconnect evidence: target/v020-write-warm-sharded-lru-diagnostic-4c8g-r23/connection-257.log and target/v020-write-warm-sharded-lru-diagnostic-4c8g-r23/reconnect.log
- Durable/cleanup evidence: target/v020-write-warm-sharded-lru-diagnostic-4c8g-r23/durable-size.json and target/v020-write-warm-sharded-lru-diagnostic-4c8g-r23/cleanup-check.txt

### Diagnostic disposition

NOT_ACCEPTED / PERFORMANCE_FAILED. Execution, functional checks, connection-limit checks, resource sampling, and cleanup passed. The first 42 sampled workload seconds retained a cold-start tail, the one-round TPS was 281.4658671086015, and overall p95 was 318635us, so the diagnostic thresholds were not met. This run does not authorize formal admission.

### Scope boundary

This result covers only the configured arm64 10,000,000-row × 256-connection × 64-active × one-round × 120-second diagnostic under the exact 4 CPU / 8 GiB NewerDB cgroup. It is not the 3 × 600-second formal gate; same-node restart/readiness is not covered by this nonformal path. Credentials were injected ephemerally and are not recorded here.
