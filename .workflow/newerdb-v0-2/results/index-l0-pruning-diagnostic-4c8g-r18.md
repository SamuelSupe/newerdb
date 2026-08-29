# OrbStack MinIO index-L0-pruning diagnostic

## Result

Execution: `PASS`. A real read-only NewerDB process backed by disposable OrbStack MinIO completed the exact 10,000,000-row preload, one 120-second workload round, 256-session saturation, 257th-connection rejection, release/reconnect, and cleanup. The runner exited `0`; workload `errors`, `unrecovered_errors`, and `protocol_errors` were all zero.

Diagnostic gate: `NOT_ACCEPTED / PERFORMANCE_FAILED`. TPS was below the diagnostic threshold and overall p95 was above it. This is a product performance result, not an environment/setup failure. No formal run or rerun was started.

- Finished: 2026-08-28T08:20:34Z
- Run ID: `v020-index-l0-pruning-diagnostic-4c8g-r18-20260828`
- Environment: isolated arm64 Ubuntu 24.04 OrbStack VM `newerdb-v020-perf8`; top cgroup `8 CPU / 14 GiB`.
- Launch wrapper: Mac `caffeinate -dimsu` around `orb -m newerdb-v020-perf8`.
- NewerDB contract: exact `4 CPU / 8 GiB`, `NanoCpus=4000000000`, `Memory=8589934592`, `MemorySwap=8589934592`, read-only root filesystem.
- Code path: `512 KiB SST + level-sorted binary point lookup + tiered L0 promotion (max32/full reset L1) + shared 2 GiB row/physical-index SST LRU with BTreeSet O(log n) access-order maintenance + uncached compaction index reads + all-level manifest index containment checks + Manifest envelope zstd + parallel lease-ETag/WAL commit path + 2ms group commit delay`.
- Acceptance CA bundle: mounted read-only for the build and used by Cargo/TLS configuration.
- Workload: `10000000` rows, `256` connections, `64` active workers, `1` round, `120s`, batch size `1000`.
- Preload: `10000000` rows in `1367931ms`.
- Connection checks: `256` authenticated sessions held; the 257th authenticated protocol connection was rejected; a fresh authenticated connection succeeded after release.
- Restart checks: `NOT COVERED`; this nonformal diagnostic path does not invoke the formal same-node restart/readiness sequence.

### Preflight and image evidence

- Top cgroup CPU: `cpu.max=800000 100000` (8 CPUs).
- Top cgroup memory: `memory.max=15032385536` (14 GiB); preflight `memory.current=1598136320` bytes.
- Docker was clean before launch: no containers, no volumes, and only default `bridge`, `host`, and `none` networks.
- Fixed arm64 image digests were present: Rust `sha256:0e2bcaef56d041a486784e54104a81aebe0da44bd03019bd70bc0401e42e4a97`, MinIO client `sha256:a7fe349ef4bd8521fb8497f55c6042871b2ae640607cf99d9bede5e9bdf11727`, MinIO server `sha256:d249d1fb6966de4d8ad26c04754b545205ff15a62e4fd19ebd0f26fa5baacbc0`.
- The CA bundle and isolated Cargo/build caches were present; the r18 report and artifact paths did not exist before launch.

### OLTP result

| rows | connections | active | round | duration | operations | errors | TPS | p50 | p95 | p99 | read p50 | read p95 | read p99 | update p50 | update p95 | update p99 |
|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| 10000000 | 256 | 64 | 1 | 120s | 2638 | 0 | 21.705199 | 2944125us | 5369133us | 6160508us | 2390967us | 3378981us | 4311160us | 3434841us | 5632486us | 6606063us |

### Diagnostic gate inputs

- TPS: `21.705199 < 380.483` — `FAIL`.
- Overall p95: `5369133us > 205440us` — `FAIL`.
- Errors: `0`; unrecovered errors: `0`; protocol errors: `0` — `PASS`.
- Round variation: not applicable to a one-round diagnostic.

### Durable/object-store and transaction counters

| round | query errors | commits | WAL batches | WAL transactions | tx/WAL batch | group batches | group max transactions | object reads | object writes | object deletes | object operations/commit |
|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| 1 | 0 | 1331 | 85 | 1162 | 13.670588 | 72 | 33 | 2164 | 662 | 0 | 2.123216 |

### Cache and object deltas

| counter | before | after | delta |
|---|---:|---:|---:|
| shared row/index block-cache hits | 18401 | 21785 | +3384 |
| shared row/index block-cache misses | 275 | 1636 | +1361 |
| object reads | 14882 | 17046 | +2164 |
| object writes | 27427 | 28089 | +662 |
| object deletes | 1 | 1 | +0 |
| object bytes read | 323662971 | 396158327 | +72495356 |
| object bytes written | 399511884 | 443531529 | +44019645 |

### Comparison with r17, r16, r15, and r14

The following are one-round diagnostic observations. They are not formal admission results and do not establish causality for the observed differences.

| run | TPS | overall p95 | operations | cache hits delta / misses delta | object reads / writes delta | object bytes read / written delta | durable bytes / objects | peak node RSS | min available |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| r14, 2 GiB cache | 434.800 | 138202us | 52221 | +99886 / +2626 | 4438 / 5451 | 145478659 / 95714485 | 706199156 / 16839 | 3057808 KiB | 10666168 KiB |
| r15, Manifest zstd | 358.729 | 290874us | 43076 | +81717 / +2678 | 4348 / 4116 | 94450736 / 40307979 | 446426645 / 19593 | 3528128 KiB | 10315520 KiB |
| r16, shared row/index cache | 217.512 | 1428099us | 26121 | +48425 / +2675 | 3750 / 3219 | 100495559 / 46021944 | 439400611 / 19114 | 3705548 KiB | 10081508 KiB |
| r17, BTreeSet access order | 36.166 | 4325718us | 4343 | +6110 / +1941 | 2725 / 836 | 84592084 / 44023548 | 439162349 / 17946 | 3574612 KiB | 10209672 KiB |
| r18, all-level L0 pruning | 21.705 | 5369133us | 2638 | +3384 / +1361 | 2164 / 662 | 72495356 / 44019645 | 437385481 / 17829 | 3631480 KiB | 10117476 KiB |

### CPU, memory, isolation, and cleanup

- Continuous resource samples: `107`; peak daemon RSS was `3631480 KiB`, peak MinIO RSS was `450944 KiB`, and minimum sampled top-cgroup available memory was `10117476 KiB`.
- All captured container states had `OOMKilled=false`; the baseline exited `0`; `resource-sampler-errors.log` and `environment-pressure.log` were empty.
- Daemon logs contain one transient MinIO connection-reset retry during object-store startup and the expected connection-limit warning; no panic or fatal error was recorded.
- Saturation/release gauges: `newerdb_active_connections` was `256` while held and `0` after release. The 257th connection diagnostic returned a non-zero result as expected; the reconnect diagnostic returned `1`.
- Cleanup passed: no run containers, custom network, or custom volume remained; the post-run Docker network list contained only default `bridge`, `host`, and `none`.

### Diagnostic disposition

`NOT_ACCEPTED / PERFORMANCE_FAILED`: execution, functional checks, isolation, and cleanup passed, but the single diagnostic round missed both TPS and p95 thresholds. This run does not authorize formal admission.

### Raw evidence

- Build log: `target/v020-index-l0-pruning-diagnostic-4c8g-r18/build.log`
- Baseline log/result: `target/v020-index-l0-pruning-diagnostic-4c8g-r18/oltp-baseline.log`, `target/v020-index-l0-pruning-diagnostic-4c8g-r18/oltp-baseline.json`, `target/v020-index-l0-pruning-diagnostic-4c8g-r18/oltp-baseline.tsv`
- Per-round metrics: `target/v020-index-l0-pruning-diagnostic-4c8g-r18/metrics-round-1-before.prom`, `target/v020-index-l0-pruning-diagnostic-4c8g-r18/metrics-round-1-after.prom`, `target/v020-index-l0-pruning-diagnostic-4c8g-r18/metrics-saturated.prom`, `target/v020-index-l0-pruning-diagnostic-4c8g-r18/metrics-released.prom`
- Connection/release evidence: `target/v020-index-l0-pruning-diagnostic-4c8g-r18/connection-257.log`, `target/v020-index-l0-pruning-diagnostic-4c8g-r18/reconnect.log`
- Resource/isolation evidence: `target/v020-index-l0-pruning-diagnostic-4c8g-r18/resource-samples.tsv`, `target/v020-index-l0-pruning-diagnostic-4c8g-r18/docker-stats-saturated.tsv`, `target/v020-index-l0-pruning-diagnostic-4c8g-r18/node-resource-config.json`, `target/v020-index-l0-pruning-diagnostic-4c8g-r18/resource-sampler-errors.log`, `target/v020-index-l0-pruning-diagnostic-4c8g-r18/environment-pressure.log`
- Container state: `target/v020-index-l0-pruning-diagnostic-4c8g-r18/node-container-state.json`, `target/v020-index-l0-pruning-diagnostic-4c8g-r18/baseline-container-state.json`, `target/v020-index-l0-pruning-diagnostic-4c8g-r18/minio-container-state.json`
- Durable/cleanup evidence: `target/v020-index-l0-pruning-diagnostic-4c8g-r18/durable-size.json`, `target/v020-index-l0-pruning-diagnostic-4c8g-r18/cleanup-check.txt`
- Comparison reports: `.workflow/newerdb-v0-2/results/logn-index-cache-diagnostic-4c8g-r17.md`, `.workflow/newerdb-v0-2/results/index-cache-diagnostic-4c8g-r16.md`, `.workflow/newerdb-v0-2/results/manifest-zstd-diagnostic-4c8g-r15.md`, `.workflow/newerdb-v0-2/results/sst-512k-tiered-cache2g-diagnostic-4c8g-r14.md`

### Scope boundary

This result covers only the configured arm64 `10000000`-row × `256`-connection × `64`-active × one-round × `120s` diagnostic under the exact `4 CPU / 8 GiB` NewerDB cgroup. It is not the `3 × 600s` formal gate; same-node restart/readiness is not covered by this nonformal path. The intentionally excluded 1 TiB case is not part of v0.2. Credentials were injected ephemerally and are not recorded here.
