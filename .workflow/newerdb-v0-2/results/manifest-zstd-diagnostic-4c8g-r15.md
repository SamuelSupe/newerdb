# OrbStack MinIO Manifest-zstd diagnostic

## Result

Execution: `PASS`. The exact arm64 diagnostic completed with a real read-only NewerDB process, 10,000,000-row preload, one 120-second workload round, 256-session saturation, 257th-connection rejection, release/reconnect, and cleanup. The runner exited `0`; workload `errors`, `unrecovered_errors`, and `protocol_errors` were all zero.

Diagnostic gate: `NOT_ACCEPTED / PERFORMANCE_FAILED`. TPS was below the diagnostic threshold and overall p95 was above it. This is a product performance result, not an environment/setup failure. No formal run or rerun was started.

- Finished: 2026-08-28T06:20:02Z
- Run ID: `v020-manifest-zstd-diagnostic-4c8g-r15-20260828`
- Environment: isolated arm64 Ubuntu 24.04 OrbStack VM `newerdb-v020-perf8`; top cgroup `8 CPU / 14 GiB`.
- Launch wrapper: Mac `caffeinate -dimsu` around `orb -m newerdb-v020-perf8`.
- NewerDB contract: exact `4 CPU / 8 GiB`, read-only root filesystem.
- Code path: `512 KiB SST + level-sorted binary point lookup + tiered L0 promotion (max32/full reset L1) + 2 GiB SST block cache + Manifest envelope zstd + 2ms group commit delay`; commit lease-ETag assertion and immutable WAL PUT were issued in parallel before mutable database-head CAS.
- Acceptance CA bundle: mounted read-only for the build and used by Cargo/TLS configuration.
- Workload: `10000000` rows, `256` connections, `64` active workers, `1` round, `120s`, batch size `1000`.
- Preload: `10000000` rows in `1432230ms`.
- Connection checks: `256` authenticated sessions held; the 257th authenticated protocol connection was rejected; a fresh authenticated connection succeeded after release.
- Restart checks: `NOT COVERED`; this nonformal diagnostic path does not invoke the formal same-node restart/readiness sequence.

### Preflight and image evidence

- Top cgroup CPU: `cpu.max=800000 100000` (8 CPUs).
- Top cgroup memory: `memory.max=15032385536` (14 GiB); preflight current `385765376` bytes; sampled minimum available memory during the run `10315520 KiB`.
- Docker was clean before launch: no containers, no volumes, and only default `bridge`, `host`, and `none` networks.
- Fixed arm64 image digests were present: Rust `sha256:0e2bcaef56d041a486784e54104a81aebe0da44bd03019bd70bc0401e42e4a97`, MinIO client `sha256:a7fe349ef4bd8521fb8497f55c6042871b2ae640607cf99d9bede5e9bdf11727`, MinIO server `sha256:d249d1fb6966de4d8ad26c04754b545205ff15a62e4fd19ebd0f26fa5baacbc0`.
- The CA bundle and isolated Cargo/build caches were present; the r15 report and artifact paths did not exist before launch.

### OLTP result

| rows | connections | active | round | duration | operations | errors | TPS | p50 | p95 | p99 | read p50 | read p95 | read p99 | update p50 | update p95 | update p99 |
|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| 10000000 | 256 | 64 | 1 | 120s | 43076 | 0 | 358.728985 | 87886us | 290874us | 4548951us | 87223us | 201902us | 726433us | 89232us | 345553us | 4837754us |

### Diagnostic gate inputs

- TPS: `358.728985 < 380.483` — `FAIL`.
- Overall p95: `290874us > 205440us` — `FAIL`.
- Errors: `0`; unrecovered errors: `0`; protocol errors: `0` — `PASS`.
- Round variation: not applicable to a one-round diagnostic.

### Durable/object-store and transaction counters

| round | query errors | commits | WAL batches | WAL transactions | tx/WAL batch | object reads | object writes | object deletes | object operations/commit |
|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| 1 | 0 | 21529 | 1977 | 21526 | 10.888214 | 4348 | 4116 | 0 | 0.393144 |

### Cache and object deltas

| counter | before | after | delta |
|---|---:|---:|---:|
| block-cache hits | 18439 | 100156 | +81717 |
| block-cache misses | 275 | 2953 | +2678 |
| object reads | 15149 | 19497 | +4348 |
| object writes | 27636 | 31752 | +4116 |
| object deletes | 1 | 1 | +0 |
| object bytes read | 337659480 | 432110216 | +94450736 |
| object bytes written | 413443598 | 453751577 | +40307979 |

### Manifest object evidence

- r15 `durable-size.json` records the total unique prefix, not a manifest-only listing: `19593` objects and `446426645` bytes. The nonformal smoke does not persist `mc` object inventory, and cleanup removed the disposable MinIO state; therefore r15 manifest-only object count, last-object size, and peak-object size are **not measured** and are not inferred from total-prefix bytes.
- The retained r5 inventory provides the comparison baseline: `49` manifest objects total (`1` system manifest plus `48` database manifests). The final database manifest was `42MiB`; the observed database-manifest peak was `43MiB`. These are `mc ls` human-readable sizes from `target/v020-formal-4c8g-parallel-lease-wal-r5/object-inventory.txt`, not r15 measurements.

### CPU, memory, isolation, and cleanup

- Continuous resource samples: `112`; peak daemon RSS was `3528128 KiB`, peak MinIO RSS was `475276 KiB`, and minimum sampled top-cgroup available memory was `10315520 KiB`.
- All captured container states had `OOMKilled=false`; the baseline exited `0`; `resource-sampler-errors.log` and `environment-pressure.log` were empty.
- Saturation/release gauges: `newerdb_active_connections` was `256` while held and `0` after release. The 257th connection diagnostic returned a non-zero result as expected; the reconnect diagnostic returned `1`.
- Cleanup passed: no run containers, custom network, or custom volume remained; the post-run Docker network list contained only default `bridge`, `host`, and `none`.

### Diagnostic disposition

`NOT_ACCEPTED / PERFORMANCE_FAILED`: execution, functional checks, isolation, and cleanup passed, but the single diagnostic round missed both TPS and p95 thresholds. The absence of a r15 manifest-only inventory is an evidence limitation recorded above, not a performance pass. This run does not authorize formal admission.

### Raw evidence

- Build log: `target/v020-manifest-zstd-diagnostic-4c8g-r15/build.log`
- Baseline log/result: `target/v020-manifest-zstd-diagnostic-4c8g-r15/oltp-baseline.log`, `target/v020-manifest-zstd-diagnostic-4c8g-r15/oltp-baseline.json`, `target/v020-manifest-zstd-diagnostic-4c8g-r15/oltp-baseline.tsv`
- Per-round metrics: `target/v020-manifest-zstd-diagnostic-4c8g-r15/metrics-round-1-before.prom`, `target/v020-manifest-zstd-diagnostic-4c8g-r15/metrics-round-1-after.prom`, `target/v020-manifest-zstd-diagnostic-4c8g-r15/metrics-saturated.prom`, `target/v020-manifest-zstd-diagnostic-4c8g-r15/metrics-released.prom`
- Connection/release evidence: `target/v020-manifest-zstd-diagnostic-4c8g-r15/connection-257.log`, `target/v020-manifest-zstd-diagnostic-4c8g-r15/reconnect.log`
- Resource/isolation evidence: `target/v020-manifest-zstd-diagnostic-4c8g-r15/resource-samples.tsv`, `target/v020-manifest-zstd-diagnostic-4c8g-r15/docker-stats-saturated.tsv`, `target/v020-manifest-zstd-diagnostic-4c8g-r15/node-resource-config.json`, `target/v020-manifest-zstd-diagnostic-4c8g-r15/resource-sampler-errors.log`, `target/v020-manifest-zstd-diagnostic-4c8g-r15/environment-pressure.log`
- Container state: `target/v020-manifest-zstd-diagnostic-4c8g-r15/node-container-state.json`, `target/v020-manifest-zstd-diagnostic-4c8g-r15/baseline-container-state.json`, `target/v020-manifest-zstd-diagnostic-4c8g-r15/minio-container-state.json`
- Durable/cleanup evidence: `target/v020-manifest-zstd-diagnostic-4c8g-r15/durable-size.json`, `target/v020-manifest-zstd-diagnostic-4c8g-r15/cleanup-check.txt`

### Scope boundary

This result covers only the configured arm64 `10000000`-row × `256`-connection × `64`-active × one-round × `120s` diagnostic under the exact `4 CPU / 8 GiB` NewerDB cgroup. It is not the `3 × 600s` formal gate; same-node restart/readiness is not covered by this nonformal path. The intentionally excluded 1 TiB case is not part of v0.2. Credentials were injected ephemerally and are not recorded here.
