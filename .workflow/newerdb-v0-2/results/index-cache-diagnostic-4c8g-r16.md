# OrbStack MinIO shared-index-cache diagnostic

## Result

Execution: `PASS`. A real read-only NewerDB process backed by disposable OrbStack MinIO completed the exact 10,000,000-row preload, one 120-second workload round, 256-session saturation, 257th-connection rejection, release/reconnect, and cleanup. The runner exited `0`; workload `errors`, `unrecovered_errors`, and `protocol_errors` were all zero.

Diagnostic gate: `NOT_ACCEPTED / PERFORMANCE_FAILED`. TPS was below the diagnostic threshold and overall p95 was above it. This is a product performance result, not an environment/setup failure. No formal run or rerun was started.

- Finished: 2026-08-28T07:09:22Z
- Run ID: `v020-index-cache-diagnostic-4c8g-r16-20260828`
- Environment: isolated arm64 Ubuntu 24.04 OrbStack VM `newerdb-v020-perf8`; top cgroup `8 CPU / 14 GiB`.
- Launch wrapper: Mac `caffeinate -dimsu` around `orb -m newerdb-v020-perf8`.
- NewerDB contract: exact `4 CPU / 8 GiB`, `NanoCpus=4000000000`, `Memory=8589934592`, `MemorySwap=8589934592`, read-only root filesystem.
- Code path: `512 KiB SST + level-sorted binary point lookup + tiered L0 promotion (max32/full reset L1) + shared 2 GiB row/physical-index SST LRU + uncached compaction index reads + Manifest envelope zstd + parallel lease-ETag/WAL commit path + 2ms group commit delay`.
- Acceptance CA bundle: mounted read-only for the build and used by Cargo/TLS configuration.
- Workload: `10000000` rows, `256` connections, `64` active workers, `1` round, `120s`, batch size `1000`.
- Preload: `10000000` rows in `1359456ms`.
- Connection checks: `256` authenticated sessions held; the 257th authenticated protocol connection was rejected; a fresh authenticated connection succeeded after release.
- Restart checks: `NOT COVERED`; this nonformal diagnostic path does not invoke the formal same-node restart/readiness sequence.

### Preflight and image evidence

- Top cgroup CPU: `cpu.max=800000 100000` (8 CPUs).
- Top cgroup memory: `memory.max=15032385536` (14 GiB); preflight `memory.current=602439680` bytes.
- Docker was clean before launch: no containers, no volumes, and only default `bridge`, `host`, and `none` networks.
- Fixed arm64 image digests were present: Rust `sha256:0e2bcaef56d041a486784e54104a81aebe0da44bd03019bd70bc0401e42e4a97`, MinIO client `sha256:a7fe349ef4bd8521fb8497f55c6042871b2ae640607cf99d9bede5e9bdf11727`, MinIO server `sha256:d249d1fb6966de4d8ad26c04754b545205ff15a62e4fd19ebd0f26fa5baacbc0`.
- The CA bundle and isolated Cargo/build caches were present; the r16 report and artifact paths did not exist before launch.

### OLTP result

| rows | connections | active | round | duration | operations | errors | TPS | p50 | p95 | p99 | read p50 | read p95 | read p99 | update p50 | update p95 | update p99 |
|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| 10000000 | 256 | 64 | 1 | 120s | 26121 | 0 | 217.511668 | 86765us | 1428099us | 4991543us | 86293us | 1108679us | 3469890us | 87616us | 3305350us | 5189382us |

### Diagnostic gate inputs

- TPS: `217.511668 < 380.483` — `FAIL`.
- Overall p95: `1428099us > 205440us` — `FAIL`.
- Errors: `0`; unrecovered errors: `0`; protocol errors: `0` — `PASS`.
- Round variation: not applicable to a one-round diagnostic.

### Durable/object-store and transaction counters

| round | query errors | commits | WAL batches | WAL transactions | tx/WAL batch | group batches | group max transactions | object reads | object writes | object deletes | object operations/commit |
|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| 1 | 0 | 13064 | 1361 | 12960 | 9.522410 | 1159 | 46 | 3750 | 3219 | 0 | 0.533451 |

### Cache and object deltas

| counter | before | after | delta |
|---|---:|---:|---:|
| shared row/index block-cache hits | 18450 | 66875 | +48425 |
| shared row/index block-cache misses | 275 | 2950 | +2675 |
| object reads | 14871 | 18621 | +3750 |
| object writes | 27430 | 30649 | +3219 |
| object deletes | 1 | 1 | +0 |
| object bytes read | 324285911 | 424781470 | +100495559 |
| object bytes written | 400321479 | 446343423 | +46021944 |

### Comparison with r15 and r14

The following are one-round diagnostic observations. They are not formal admission results and do not establish causality for the observed differences.

| run | TPS | overall p95 | operations | cache hits delta / misses delta | object reads / writes delta | object bytes read / written delta | durable bytes / objects | peak node RSS | min available |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| r14, 2 GiB cache | 434.800 | 138202us | 52221 | +99886 / +2626 | 4438 / 5451 | 145478659 / 95714485 | 706199156 / 16839 | 3057808 KiB | 10666168 KiB |
| r15, Manifest zstd | 358.729 | 290874us | 43076 | +81717 / +2678 | 4348 / 4116 | 94450736 / 40307979 | 446426645 / 19593 | 3528128 KiB | 10315520 KiB |
| r16, shared row/index cache | 217.512 | 1428099us | 26121 | +48425 / +2675 | 3750 / 3219 | 100495559 / 46021944 | 439400611 / 19114 | 3705548 KiB | 10081508 KiB |

### CPU, memory, isolation, and cleanup

- Continuous resource samples: `107`; peak daemon RSS was `3705548 KiB`, peak MinIO RSS was `461856 KiB`, and minimum sampled top-cgroup available memory was `10081508 KiB`.
- All captured container states had `OOMKilled=false`; the baseline exited `0`; `resource-sampler-errors.log` and `environment-pressure.log` were empty.
- Saturation/release gauges: `newerdb_active_connections` was `256` while held and `0` after release. The 257th connection diagnostic returned a non-zero result as expected; the reconnect diagnostic returned `1`.
- Cleanup passed: no run containers, custom network, or custom volume remained; the post-run Docker network list contained only default `bridge`, `host`, and `none`.

### Diagnostic disposition

`NOT_ACCEPTED / PERFORMANCE_FAILED`: execution, functional checks, isolation, and cleanup passed, but the single diagnostic round missed both TPS and p95 thresholds. This run does not authorize formal admission.

### Raw evidence

- Build log: `target/v020-index-cache-diagnostic-4c8g-r16/build.log`
- Baseline log/result: `target/v020-index-cache-diagnostic-4c8g-r16/oltp-baseline.log`, `target/v020-index-cache-diagnostic-4c8g-r16/oltp-baseline.json`, `target/v020-index-cache-diagnostic-4c8g-r16/oltp-baseline.tsv`
- Per-round metrics: `target/v020-index-cache-diagnostic-4c8g-r16/metrics-round-1-before.prom`, `target/v020-index-cache-diagnostic-4c8g-r16/metrics-round-1-after.prom`, `target/v020-index-cache-diagnostic-4c8g-r16/metrics-saturated.prom`, `target/v020-index-cache-diagnostic-4c8g-r16/metrics-released.prom`
- Connection/release evidence: `target/v020-index-cache-diagnostic-4c8g-r16/connection-257.log`, `target/v020-index-cache-diagnostic-4c8g-r16/reconnect.log`
- Resource/isolation evidence: `target/v020-index-cache-diagnostic-4c8g-r16/resource-samples.tsv`, `target/v020-index-cache-diagnostic-4c8g-r16/docker-stats-saturated.tsv`, `target/v020-index-cache-diagnostic-4c8g-r16/node-resource-config.json`, `target/v020-index-cache-diagnostic-4c8g-r16/resource-sampler-errors.log`, `target/v020-index-cache-diagnostic-4c8g-r16/environment-pressure.log`
- Container state: `target/v020-index-cache-diagnostic-4c8g-r16/node-container-state.json`, `target/v020-index-cache-diagnostic-4c8g-r16/baseline-container-state.json`, `target/v020-index-cache-diagnostic-4c8g-r16/minio-container-state.json`
- Durable/cleanup evidence: `target/v020-index-cache-diagnostic-4c8g-r16/durable-size.json`, `target/v020-index-cache-diagnostic-4c8g-r16/cleanup-check.txt`
- Comparison reports: `.workflow/newerdb-v0-2/results/manifest-zstd-diagnostic-4c8g-r15.md`, `.workflow/newerdb-v0-2/results/sst-512k-tiered-cache2g-diagnostic-4c8g-r14.md`

### Scope boundary

This result covers only the configured arm64 `10000000`-row × `256`-connection × `64`-active × one-round × `120s` diagnostic under the exact `4 CPU / 8 GiB` NewerDB cgroup. It is not the `3 × 600s` formal gate; same-node restart/readiness is not covered by this nonformal path. The intentionally excluded 1 TiB case is not part of v0.2. Credentials were injected ephemerally and are not recorded here.
