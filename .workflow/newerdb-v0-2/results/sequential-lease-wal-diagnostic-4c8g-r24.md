# OrbStack MinIO sequential lease/WAL diagnostic

## Result

Execution: PASS. The real arm64 run completed the exact 10,000,000-row preload, one 120-second workload round, 256-session saturation, 257th-connection rejection, release/reconnect, and cleanup. The runner exited 0; workload errors, unrecovered errors, and protocol errors were all zero.

Diagnostic gate: NOT_ACCEPTED / PERFORMANCE_FAILED. The one-round diagnostic measured TPS below 380.483 and overall p95 above 205440us. This is a product-performance result, not an environment/setup failure. No formal run or rerun was started.

- Finished: 2026-08-28T17:00:52Z
- Run ID: v020-sequential-lease-wal-diagnostic-4c8g-r24-20260829
- Environment: isolated arm64 Ubuntu 24.04 OrbStack VM newerdb-v020-perf8; top cgroup 8 CPU / 14 GiB.
- Launch wrapper: Mac caffeinate -dimsu around orb -m newerdb-v020-perf8.
- NewerDB contract: exact 4 CPU / 8 GiB, NanoCpus=4000000000, Memory=8589934592, MemorySwap=8589934592, read-only root filesystem.
- Code path: 512 KiB SST; 2 GiB row-only cache split across 64 shards with exact LRU; sequential remote lease ETag assertion before immutable WAL PUT before mutable database-head CAS; Manifest envelope zstd and tiered L0 compaction retained.
- Acceptance CA bundle was mounted read-only for the build and Cargo TLS configuration; isolated Cargo/build caches were reused.
- Build profile: release for the daemon, CLI, and OLTP baseline.
- Workload: 10,000,000 rows, 256 connections, 64 active workers, 1 round, 120 seconds, batch size 1,000.
- Preload: 10,000,000 rows in 1,462,452 ms.
- Connection checks: 256 authenticated sessions held; the 257th authenticated protocol connection was rejected; a fresh authenticated connection succeeded after release.
- Restart checks: NOT COVERED; this nonformal diagnostic does not invoke the formal same-node restart/readiness sequence.

### Preflight and image evidence

- Top cgroup CPU: cpu.max=800000 100000 (8 CPUs).
- Top cgroup memory: memory.max=15032385536 bytes (14 GiB); preflight memory.current=903217152 bytes.
- Docker was clean before launch: 0 containers, 0 volumes, and only bridge, host, and none networks.
- Fixed arm64 image digests were present: Rust sha256:0e2bcaef56d041a486784e54104a81aebe0da44bd03019bd70bc0401e42e4a97; MinIO client sha256:a7fe349ef4bd8521fb8497f55c6042871b2ae640607cf99d9bede5e9bdf11727; MinIO server sha256:d249d1fb6966de4d8ad26c04754b545205ff15a62e4fd19ebd0f26fa5baacbc0.
- The CA bundle and isolated Cargo/build caches were readable/writable as required; the r24 report and artifact paths were absent before launch.

### OLTP result

| rows | connections | active | round | elapsed | operations | reads | updates | errors | unrecovered | protocol | TPS | p50 | p95 | p99 | read p50 | read p95 | read p99 | update p50 | update p95 | update p99 |
|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| 10000000 | 256 | 64 | 1 | 120085ms | 38444 | 19222 | 19222 | 0 | 0 | 0 | 320.13779147846896 | 94303us | 873924us | 2014396us | 91639us | 549958us | 1325454us | 99481us | 1589243us | 2159231us |

### Diagnostic gate inputs

- TPS: 320.13779147846896 < 380.483 — FAIL.
- Overall p95: 873924us > 205440us — FAIL.
- Errors: 0; unrecovered errors: 0; protocol errors: 0 — PASS.
- Round variation: not applicable to a one-round diagnostic.

### Durable, cache, object-store, WAL, group, and checkpoint deltas

The exact before/after metric snapshots cover the full workload round. Preload counters are already present in the before snapshot.

| counter | before | after | delta |
|---|---:|---:|---:|
| queries | 10003 | 48447 | +38444 |
| commits | 0 | 19222 | +19222 |
| object reads | 15215 | 19748 | +4533 |
| object writes | 27595 | 31288 | +3693 |
| object deletes | 1 | 1 | +0 |
| object bytes read | 349955035 | 444829792 | +94874757 |
| object bytes written | 425585184 | 465730344 | +40145160 |
| row-block cache hits | 18408 | 90984 | +72576 |
| row-block cache misses | 276 | 2965 | +2689 |
| WAL batches | 10000 | 11761 | +1761 |
| WAL transactions | 10000 | 29213 | +19213 |
| group-commit batches | 0 | 1568 | +1568 |
| group-commit maximum transactions | 1 | 61 | gauge 61 after |
| checkpoint successes | 22 | 24 | +2 |
| checkpoint failures | 0 | 0 | +0 |
| checkpoint duration sum | 126.029343s | 131.288849s | +5.259506s |

Final durable size under the unique MinIO prefix was 458,538,678 bytes across 19,341 objects. The round-level WAL ratio was 10.910278 transactions per WAL batch.

### Preload and resource checkpoints

The closest sampled resource row at each requested progress boundary is shown below. The 10M row is the first post-preload sample and includes the first workload activity.

| boundary | observed progress | NewerDB RSS | MinIO RSS | top available memory | checkpoint in-progress | checkpoint successes | checkpoint failures | OOM |
|---|---|---:|---:|---:|---:|---:|---:|---|
| 1M | 1.0M | 1,209,472 KiB | 407,828 KiB | 12,585,308 KiB | 0 | 2 | 0 | false |
| 5M | 5.0M | 2,003,208 KiB | 432,544 KiB | 11,801,908 KiB | 0 | 10 | 0 | false |
| 8M | 8.0M | 3,020,824 KiB | 439,324 KiB | 10,716,200 KiB | 0 | 17 | 0 | false |
| 10M | 10.0M plus first workload sample | 3,028,792 KiB | 441,068 KiB | 10,813,296 KiB | 0 | 22 | 0 | false |

There were 114 resource-sample data rows. Peak NewerDB RSS was 3,396,416 KiB; peak MinIO RSS was 450,956 KiB; minimum sampled top-cgroup available memory was 10,422,596 KiB. Final top-cgroup memory.events reported low=0, high=0, max=0, oom=0, oom_kill=0, and oom_group_kill=0.

### Workload adjacent-sample timeline

The table uses adjacent samples from 16:58:55Z through 17:00:46Z. Rates are counter deltas divided by the sampled interval; object and cache columns are read/write and hit/miss per second. The full round totals above come from the before/after snapshots and cover the measured 120,085ms round.

| sample interval UTC | dt | queries/s | commits/s | object read/write/s | cache hit/miss/s | WAL batches/s | checkpoint state | success/failure delta | last duration at end | node CPU at end |
|---|---:|---:|---:|---:|---:|---:|---|---|---:|---:|
| 16:58:55–16:59:09 | 14s | 53.714 | 27.214 | 36.643 / 3.643 | 66.429 / 36.500 | 1.786 | 0→0 | +0 / +0 | 2.81498s | 117.54% |
| 16:59:09–16:59:23 | 14s | 57.571 | 28.357 | 30.857 / 4.143 | 82.714 / 30.571 | 1.929 | 0→0 | +0 / +0 | 2.81498s | 110.85% |
| 16:59:23–16:59:37 | 14s | 55.071 | 27.357 | 32.714 / 3.500 | 82.429 / 19.643 | 1.786 | 0→1 | +0 / +0 | 2.81498s | 103.62% |
| 16:59:37–16:59:51 | 14s | 413.571 | 209.786 | 75.786 / 84.357 | 747.357 / 65.071 | 36.643 | 1→0 | +1 / +0 | 3.73733s | 42.16% |
| 16:59:51–17:00:05 | 14s | 711.429 | 354.786 | 10.857 / 72.143 | 1384.286 / 10.714 | 36.071 | 0→0 | +0 / +0 | 3.73733s | 64.68% |
| 17:00:05–17:00:19 | 14s | 511.643 | 255.929 | 0.357 / 29.929 | 1002.286 / 0.214 | 14.929 | 0→0 | +0 / +0 | 3.73733s | 86.08% |
| 17:00:19–17:00:32 | 13s | 496.077 | 246.154 | 0.308 / 27.231 | 974.923 / 0.000 | 13.462 | 0→0 | +0 / +0 | 3.73733s | 94.47% |
| 17:00:32–17:00:46 | 14s | 447.143 | 226.429 | 107.143 / 38.286 | 874.643 / 0.357 | 18.929 | 0→0 | +1 / +0 | 1.52218s | 0.33% |

The first three sampled intervals, the first 42 seconds, were 53.714, 57.571, and 55.071 queries/s. The severe sub-10-qps cold-start tail seen in r23 did not recur; throughput rose to 413.571 queries/s in the fourth interval. A shorter warm-up effect remains, and the first sampled checkpoint transition occurred in the fourth interval. Because the sampler is periodic, this does not establish causality for the early rates.

### CPU, memory, isolation, and cleanup

- All captured node and MinIO container states had OOMKilled=false; the baseline exited 0.
- resource-sampler-errors.log and environment-pressure.log were empty.
- Saturation/release gauges recorded newerdb_active_connections=256 while held and 0 after release.
- The 257th connection diagnostic returned the expected non-zero protocol result; the reconnect diagnostic returned 1.
- Cleanup passed: cleanup-check.txt has empty container, network, and volume sections; post-run Docker had 0 containers and 0 volumes with only bridge, host, and none networks. No r24-named resource remained.

### Comparison with prior diagnostics

These are one-round diagnostic observations, not formal admission results and do not establish causality.

| run | candidate | TPS | overall p95 | operations | first 42s qps samples | cache hits / misses delta | peak node RSS |
|---|---|---:|---:|---:|---|---:|---:|
| r14 | 2 GiB cache | 434.799578 | 138202us | 52221 | not recorded | +99886 / +2626 | 3,057,808 KiB |
| r15 | Manifest zstd + 2ms group delay | 358.728985 | 290874us | 43076 | not recorded | +81717 / +2678 | 3,528,128 KiB |
| r22 | 64-shard exact-LRU row cache | 328.261892 | 270938us | 39416 | 30.846/28.000/23.643 | +74515 / +2672 | 3,442,788 KiB |
| r23 | writer-warm 64-shard exact-LRU row cache | 281.465867 | 318635us | 33874 | 8.000/7.571/6.571 | +65938 / +515 | 6,200,876 KiB |
| r24 | sequential lease/WAL ordering | 320.137791 | 873924us | 38444 | 53.714/57.571/55.071 | +72576 / +2689 | 3,396,416 KiB |

r24 eliminated r23's severe sub-10-qps first-42-second tail and improved TPS over r23, but it remained below r22, r15, and r14. Its overall p95 was worse than all three prior runs. The single run does not identify the cause of these differences.

### Raw evidence

- Build log: target/v020-sequential-lease-wal-diagnostic-4c8g-r24/build.log
- Baseline JSON/TSV/log: target/v020-sequential-lease-wal-diagnostic-4c8g-r24/oltp-baseline.json, target/v020-sequential-lease-wal-diagnostic-4c8g-r24/oltp-baseline.tsv, target/v020-sequential-lease-wal-diagnostic-4c8g-r24/oltp-baseline.log
- Per-round metrics: target/v020-sequential-lease-wal-diagnostic-4c8g-r24/metrics-round-1-before.prom and target/v020-sequential-lease-wal-diagnostic-4c8g-r24/metrics-round-1-after.prom
- Saturation/release metrics: target/v020-sequential-lease-wal-diagnostic-4c8g-r24/metrics-saturated.prom and target/v020-sequential-lease-wal-diagnostic-4c8g-r24/metrics-released.prom
- Resource timeline: target/v020-sequential-lease-wal-diagnostic-4c8g-r24/resource-samples.tsv
- Resource/isolation evidence: target/v020-sequential-lease-wal-diagnostic-4c8g-r24/docker-stats-saturated.tsv, target/v020-sequential-lease-wal-diagnostic-4c8g-r24/node-resource-config.json, target/v020-sequential-lease-wal-diagnostic-4c8g-r24/resource-sampler-errors.log, target/v020-sequential-lease-wal-diagnostic-4c8g-r24/environment-pressure.log
- Container states: target/v020-sequential-lease-wal-diagnostic-4c8g-r24/node-container-state.json, target/v020-sequential-lease-wal-diagnostic-4c8g-r24/baseline-container-state.json, target/v020-sequential-lease-wal-diagnostic-4c8g-r24/minio-container-state.json
- Connection/reconnect evidence: target/v020-sequential-lease-wal-diagnostic-4c8g-r24/connection-257.log and target/v020-sequential-lease-wal-diagnostic-4c8g-r24/reconnect.log
- Durable/cleanup evidence: target/v020-sequential-lease-wal-diagnostic-4c8g-r24/durable-size.json and target/v020-sequential-lease-wal-diagnostic-4c8g-r24/cleanup-check.txt

### Diagnostic disposition

NOT_ACCEPTED / PERFORMANCE_FAILED. Execution, functional checks, connection-limit checks, resource sampling, and cleanup passed. The first 42 sampled workload seconds improved materially over r23 but remained below steady-state rates, the one-round TPS was 320.13779147846896, and overall p95 was 873924us, so the diagnostic thresholds were not met. This run does not authorize formal admission.

### Scope boundary

This result covers only the configured arm64 10,000,000-row × 256-connection × 64-active × one-round × 120-second diagnostic under the exact 4 CPU / 8 GiB NewerDB cgroup. It is not the 3 × 600-second formal gate; same-node restart/readiness is not covered by this nonformal path. Credentials were injected ephemerally and are not recorded here.
