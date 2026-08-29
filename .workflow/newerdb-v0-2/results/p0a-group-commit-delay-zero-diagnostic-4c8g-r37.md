# P0-A group-commit-delay-zero diagnostic - r37

## Disposition

- Execution: `PASS`. The single non-formal run completed the 10M-row preload,
  one 120-second OLTP round, connection-boundary checks, release/reconnect,
  durable-size verification, and cleanup. The runner and baseline exited `0`.
- Diagnostic gate: `NOT_ACCEPTED / PERFORMANCE_FAILED`. Observed TPS was
  `482.8981284195297`, above the comparison threshold `380.483`, but overall
  p95 was `238123us`, above `205440us`.
- Candidate admission: `NOT_ADMITTED`; no formal run, retry, same-node restart,
  or 1 TiB scenario was performed.
- Candidate under evaluation: `GROUP_COMMIT_DELAY` changed from `1ms` to
  `Duration::ZERO`. The shared worktree also contains the current P0-A
  instrumentation and other in-flight candidate changes, so this is an
  observational result and does not establish isolated causality. For context
  only, r36 measured `485.16352555336874` TPS / `249110us` p95; r37 had lower
  TPS but a lower p95. This comparison is not a causal or regression claim.

## Static and regression validation

Validation ran in a disposable arm64 Rust `1.97.1` layer with the repository
read-only, the CA bundle mounted, and independent Cargo/build caches:

- `cargo fmt --all -- --check`: PASS.
- `cargo check --locked -p newerdb-storage -p newerdb-engine -p newerdbd`: PASS.
- Strict clippy for all three packages, all targets, `-D warnings`: PASS.
- `group_commit` test: `5 passed`, `0 failed`.
- Sharded-cache focused test
  `sst_block_cache_tests::sst_block_cache_shard_enforces_lru_bound_and_rejects_oversize`:
  `1 passed`, `21 filtered`.
- Warm-cache focused test
  `current_checkpoint_evicts_idle_baseline_and_reloads_from_block_cache`:
  `1 passed`, `36 filtered`.
- Full `durable_recovery`: `37 passed`, `0 failed`, `0 ignored`.

## Scope and environment

- Run ID: `v020-p0a-group-commit-delay-zero-diagnostic-4c8g-r37-20260829`.
- Host wrapper: Mac `caffeinate -dimsu` around
  `orb -m newerdb-v020-perf8`.
- Environment: arm64/aarch64; top cgroup `cpu.max=800000 100000` (8 CPUs),
  `memory.max=15032385536` bytes (14 GiB). Preflight Docker was empty and had
  only the default `bridge`, `host`, and `none` networks.
- Fixed images were present by digest: Rust
  `sha256:0e2bcaef56d041a486784e54104a81aebe0da44bd03019bd70bc0401e42e4a97`,
  MinIO client
  `sha256:a7fe349ef4bd8521fb8497f55c6042871b2ae640607cf99d9bede5e9bdf11727`,
  and MinIO server
  `sha256:d249d1fb6966de4d8ad26c04754b545205ff15a62e4fd19ebd0f26fa5baacbc0`.
- CA bundle and independent Cargo/build caches were readable/writable.
- NewerDB container contract: exact `4` CPU / `8 GiB`, `MemorySwap=8 GiB`, and
  `ReadonlyRootfs=true`; MinIO was the only durable backend.
- Workload: `10,000,000` rows, `256` authenticated connections, `64` active
  workers, one `120s` round, release binaries, and batch size `1,000`.

## Preload and connection checks

Preload completed in `1,348,248ms` (`22m28.248s`). The baseline log is
authoritative for row counts; resource rows below are the nearest samples by
query counter.

| boundary | preload log | queries sample | node RSS | MinIO RSS | top available | checkpoint success/failure |
|---:|---:|---:|---:|---:|---:|---:|
| 1M | `1000000/10000000` | 1017 | 1,156,876 KiB | 408,816 KiB | 12,726,588 KiB | 1/0 |
| 5M | `5000000/10000000` | 5018 | 2,298,160 KiB | 430,216 KiB | 11,499,136 KiB | 9/0 |
| 8M | `8000000/10000000` | 8031 | 2,301,716 KiB | 441,248 KiB | 11,433,896 KiB | 15/0 |
| 10M | `10000000/10000000` | 9973 | 3,379,888 KiB | 439,780 KiB | 10,433,984 KiB | 19/0 |

All `256` authenticated sessions were held. The 257th authenticated protocol
connection was rejected with a non-zero client result as expected. After
release, the active gauge was `0` and a fresh authenticated connection
succeeded. Baseline state was `exited`, `ExitCode=0`, `OOMKilled=false`; node
and MinIO were running before cleanup with `OOMKilled=false`.

## OLTP result

| rows | connections | active | round | elapsed | operations | reads | updates | errors | TPS | p50 | p95 | p99 | read p50 | read p95 | read p99 | update p50 | update p95 | update p99 |
|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| 10000000 | 256 | 64 | 1 | 120116ms | 58004 | 28998 | 29006 | 0 | 482.8981284195297 | 88693us | 238123us | 380170us | 86659us | 174444us | 272521us | 96024us | 264852us | 455864us |

`unrecovered_errors=0`, `protocol_errors=0`, and `conflict_retries=0`.

## Workload counter deltas

The exact before/after metrics delta was `58,004` queries and `29,006`
commits. Counter values were:

| counter | before | after | workload delta |
|---|---:|---:|---:|
| queries | 10003 | 68007 | +58004 |
| commits | 0 | 29006 | +29006 |
| query duration sum | 926.172803s | 4501.414161s | +3575.241358s |
| row-block cache hits | 18358 | 128853 | +110495 |
| row-block cache misses | 276 | 3309 | +3033 |
| object reads | 14866 | 20405 | +5539 |
| object writes | 27602 | 34316 | +6714 |
| object deletes | 1 | 1 | +0 |
| object bytes read | 317767367 | 427260800 | +109493433 |
| object bytes written | 393744299 | 442808101 | +49063802 |
| WAL batches | 10000 | 13101 | +3101 |
| WAL transactions | 10000 | 39004 | +29004 |
| group-commit batches | 0 | 2655 | +2655 |
| group-commit max transactions gauge | 1 | 59 | +58 |
| durable publishes | 10000 | 13101 | +3101 |

Checkpoint counters increased by `+2` successes and `+0` failures; checkpoint
duration sum increased by `11.170117s`. Durable bytes under the unique MinIO
prefix were `434790981` across `21043` objects.

## P0-A phase timing deltas

These are cumulative timer counters sampled before and after the workload.
They confirm material remote-I/O and publish work, but concurrent operations
overlap, so the counters do not identify the p95 critical-path cause.

| operation | count delta | duration delta | mean accumulated time |
|---|---:|---:|---:|
| S3 stat | 8327 | 3.727731s | 447.668us |
| S3 GET | 5539 | 12.024990s | 2170.968us |
| immutable PUT | 3599 | 10.276986s | 2855.512us |
| head CAS | 3115 | 12.590510s | 4041.897us |
| durable publish | 3101 | 22.115170s | 7131.625us |

## Resource and checkpoint timeline

`resource-samples.tsv` contains `106` data rows plus its header. The header and
every data row have exactly `26` tab-separated columns; no malformed data rows
were found. The workload-adjacent samples were:

| sample queries | checkpoint in progress | checkpoint successes | node RSS |
|---:|---:|---:|---:|
| 10230 | 0 | 19 | 3,381,508 KiB |
| 12421 | 0 | 20 | 3,391,832 KiB |
| 22813 | 0 | 20 | 3,547,244 KiB |
| 31173 | 0 | 20 | 3,562,928 KiB |
| 37360 | 0 | 20 | 3,563,964 KiB |
| 43228 | 0 | 20 | 3,565,844 KiB |
| 51282 | 0 | 21 | 3,837,588 KiB |
| 61102 | 0 | 21 | 3,856,440 KiB |
| 68007 | 0 | 21 | 3,859,100 KiB |

The workload samples showed no in-progress checkpoint; two checkpoint successes
were observed during the round. Approximate sampled query rates across the
successive intervals were `156.500`, `692.800`, `597.143`, `442.000`,
`419.143`, `575.286`, `701.429`, and `493.214` q/s. Sampling is coarse and
does not support causal attribution for the p95 miss.

Peak sampled NewerDB RSS was `3,859,100 KiB`; peak MinIO RSS was `448,380 KiB`;
minimum top-cgroup available memory was `9,898,416 KiB`.
`resource-sampler-errors.log` and `environment-pressure.log` were empty, and
final cgroup `memory.events` low/high/max/oom/oom_kill/oom_group_kill and
sock_throttled counters were all `0`.

## Cleanup and raw evidence

The cleanup trap produced only the three headers in `cleanup-check.txt`. The
post-run VM check found `docker ps -aq` empty, no volumes, and only `bridge`,
`host`, and `none` networks. Credentials were generated and injected
ephemerally and are not recorded.

- Baseline JSON: `target/v020-p0a-group-commit-delay-zero-diagnostic-4c8g-r37-20260829/oltp-baseline.json`
- Baseline TSV: `target/v020-p0a-group-commit-delay-zero-diagnostic-4c8g-r37-20260829/oltp-baseline.tsv`
- Baseline log: `target/v020-p0a-group-commit-delay-zero-diagnostic-4c8g-r37-20260829/oltp-baseline.log`
- Saturation metrics: `target/v020-p0a-group-commit-delay-zero-diagnostic-4c8g-r37-20260829/metrics-saturated.prom`
- Release metrics: `target/v020-p0a-group-commit-delay-zero-diagnostic-4c8g-r37-20260829/metrics-released.prom`
- Round metrics: `target/v020-p0a-group-commit-delay-zero-diagnostic-4c8g-r37-20260829/metrics-round-1-before.prom`, `target/v020-p0a-group-commit-delay-zero-diagnostic-4c8g-r37-20260829/metrics-round-1-after.prom`
- Native 26-column resource samples: `target/v020-p0a-group-commit-delay-zero-diagnostic-4c8g-r37-20260829/resource-samples.tsv`
- Resource diagnostics: `target/v020-p0a-group-commit-delay-zero-diagnostic-4c8g-r37-20260829/resource-sampler-errors.log`, `target/v020-p0a-group-commit-delay-zero-diagnostic-4c8g-r37-20260829/environment-pressure.log`
- Container/resource state: `target/v020-p0a-group-commit-delay-zero-diagnostic-4c8g-r37-20260829/node-container-state.json`, `target/v020-p0a-group-commit-delay-zero-diagnostic-4c8g-r37-20260829/minio-container-state.json`, `target/v020-p0a-group-commit-delay-zero-diagnostic-4c8g-r37-20260829/baseline-container-state.json`, `target/v020-p0a-group-commit-delay-zero-diagnostic-4c8g-r37-20260829/node-resource-config.json`
- Durable-size evidence: `target/v020-p0a-group-commit-delay-zero-diagnostic-4c8g-r37-20260829/durable-size.json`
- Connection evidence: `target/v020-p0a-group-commit-delay-zero-diagnostic-4c8g-r37-20260829/connection-257.log`, `target/v020-p0a-group-commit-delay-zero-diagnostic-4c8g-r37-20260829/reconnect.log`
- Cleanup evidence: `target/v020-p0a-group-commit-delay-zero-diagnostic-4c8g-r37-20260829/cleanup-check.txt`

## Boundary

This is one non-formal diagnostic only. It is not the requested
`10M × 256 × 64 × 3 × 600s` release gate, does not provide same-node restart
evidence, and does not change the explicit v0.2 exclusion of the 1 TiB case.
P0-A formal requalification remains blocked until the formal performance and
stability evidence passes its admission thresholds.
