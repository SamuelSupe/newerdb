# P0-A group-commit-delay diagnostic - r36

## Disposition

- Execution: `PASS`. The single non-formal run completed the 10M-row preload,
  one 120-second OLTP round, connection-boundary checks, release/reconnect,
  durable-size verification, and cleanup. The runner and baseline exited `0`.
- Diagnostic gate: `NOT_ACCEPTED / PERFORMANCE_FAILED`. Observed TPS was
  `485.16352555336874`, above the comparison threshold `380.483`, but overall
  p95 was `249110us`, above `205440us`.
- Candidate admission: `NOT_ADMITTED`; no formal run, retry, same-node restart,
  or 1 TiB scenario was performed.
- Candidate under evaluation: `GROUP_COMMIT_DELAY` changed from `2ms` to
  `1ms`. The shared worktree also contains the current P0-A instrumentation and
  other in-flight candidate changes, so this is an observational result and
  does not establish isolated causality. For context only, r35 measured
  `422.2594483883738` TPS / `247007us` p95; r36 improved TPS but had a
  `2103us` higher p95. This comparison is not a causal or regression claim.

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

- Run ID: `v020-p0a-group-commit-delay-diagnostic-4c8g-r36-20260829`.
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

Preload completed in `1,363,244ms` (`22m43.244s`). The baseline log is
authoritative for row counts; resource rows below are the nearest samples by
query counter.

| boundary | preload log | queries sample | node RSS | MinIO RSS | top available | checkpoint success/failure |
|---:|---:|---:|---:|---:|---:|---:|
| 1M | `1000000/10000000` | 1012 | 1,147,152 KiB | 410,620 KiB | 12,694,244 KiB | 1/0 |
| 5M | `5000000/10000000` | 5012 | 2,076,780 KiB | 425,184 KiB | 11,794,608 KiB | 9/0 |
| 8M | `8000000/10000000` | 8012 | 2,146,624 KiB | 435,696 KiB | 11,697,252 KiB | 15/0 |
| 10M | `10000000/10000000` | 9930 | 3,351,240 KiB | 439,492 KiB | 10,488,964 KiB | 19/0 |

All `256` authenticated sessions were held. The 257th authenticated protocol
connection was rejected with a non-zero client result as expected. After
release, the active gauge was `0` and a fresh authenticated connection
succeeded. Baseline state was `exited`, `ExitCode=0`, `OOMKilled=false`; node
and MinIO were running before cleanup with `OOMKilled=false`.

## OLTP result

| rows | connections | active | round | elapsed | operations | reads | updates | errors | TPS | p50 | p95 | p99 | read p50 | read p95 | read p99 | update p50 | update p95 | update p99 |
|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| 10000000 | 256 | 64 | 1 | 120122ms | 58279 | 29133 | 29146 | 0 | 485.16352555336874 | 93316us | 249110us | 449092us | 87688us | 167495us | 288309us | 103193us | 291422us | 479912us |

`unrecovered_errors=0`, `protocol_errors=0`, and `conflict_retries=0`.

## Workload counter deltas

The exact before/after metrics delta was `58,279` queries and `29,146`
commits. Counter values were:

| counter | before | after | workload delta |
|---|---:|---:|---:|
| queries | 10003 | 68282 | +58279 |
| commits | 0 | 29146 | +29146 |
| query duration sum | 943.116928s | 4250.589884s | +3307.472956s |
| row-block cache hits | 18349 | 129382 | +111033 |
| row-block cache misses | 274 | 3294 | +3020 |
| object reads | 14831 | 19941 | +5110 |
| object writes | 27592 | 32632 | +5040 |
| object deletes | 1 | 1 | +0 |
| object bytes read | 317422153 | 426642673 | +109220520 |
| object bytes written | 393427643 | 441869661 | +48442018 |
| WAL batches | 10000 | 12258 | +2258 |
| WAL transactions | 10000 | 39137 | +29137 |
| group-commit batches | 0 | 2018 | +2018 |
| group-commit max transactions gauge | 1 | 60 | +59 |
| durable publishes | 10000 | 12258 | +2258 |

Checkpoint counters increased by `+2` successes and `+0` failures; checkpoint
duration sum increased by `13.898360s`. Durable bytes under the unique MinIO
prefix were `434377534` across `20201` objects.

## P0-A phase timing deltas

These are cumulative timer counters sampled before and after the workload.
They confirm material remote-I/O and publish work, but concurrent operations
overlap, so the counters do not identify the p95 critical-path cause.

| operation | count delta | duration delta | mean accumulated time |
|---|---:|---:|---:|
| S3 stat | 6222 | 3.814225s | 613.022us |
| S3 GET | 5110 | 9.675781s | 1893.499us |
| immutable PUT | 2768 | 10.749997s | 3883.669us |
| head CAS | 2272 | 9.710253s | 4273.879us |
| durable publish | 2258 | 18.566647s | 8222.607us |

## Resource and checkpoint timeline

`resource-samples.tsv` contains `108` data rows plus its header. The header and
every data row have exactly `26` tab-separated columns; no malformed data rows
were found. The workload-adjacent samples were:

| sample queries | checkpoint in progress | checkpoint successes | node RSS |
|---:|---:|---:|---:|
| 10102 | 0 | 19 | 3,351,240 KiB |
| 10239 | 1 | 19 | 3,352,996 KiB |
| 19533 | 0 | 20 | 3,378,728 KiB |
| 28465 | 0 | 20 | 3,460,320 KiB |
| 34839 | 0 | 20 | 3,463,576 KiB |
| 40731 | 0 | 20 | 3,467,524 KiB |
| 46227 | 0 | 21 | 3,842,800 KiB |
| 56243 | 0 | 21 | 3,854,312 KiB |
| 64589 | 0 | 21 | 3,858,924 KiB |
| 68282 | 0 | 21 | 3,859,880 KiB |

One early workload sample captured `checkpoint_in_progress=1`, followed by a
success and resolution. Approximate sampled query rates over the subsequent
intervals were `714.923`, `638.000`, `455.286`, `420.857`, `392.571`,
`715.429`, `596.143`, and `263.786` q/s; the first transition interval was
`10.538` q/s. Sampling is coarse and does not support causal attribution for
the p95 miss.

Peak sampled NewerDB RSS was `3,859,880 KiB`; peak MinIO RSS was `455,076 KiB`;
minimum top-cgroup available memory was `9,878,628 KiB`.
`resource-sampler-errors.log` and `environment-pressure.log` were empty, and
final cgroup `memory.events` low/high/max/oom/oom_kill/oom_group_kill and
sock_throttled counters were all `0`.

## Cleanup and raw evidence

The cleanup trap produced only the three headers in `cleanup-check.txt`. The
post-run VM check found `docker ps -aq` empty, no volumes, and only `bridge`,
`host`, and `none` networks. Credentials were generated and injected
ephemerally and are not recorded.

- Baseline JSON: `target/v020-p0a-group-commit-delay-diagnostic-4c8g-r36-20260829/oltp-baseline.json`
- Baseline TSV: `target/v020-p0a-group-commit-delay-diagnostic-4c8g-r36-20260829/oltp-baseline.tsv`
- Baseline log: `target/v020-p0a-group-commit-delay-diagnostic-4c8g-r36-20260829/oltp-baseline.log`
- Saturation metrics: `target/v020-p0a-group-commit-delay-diagnostic-4c8g-r36-20260829/metrics-saturated.prom`
- Release metrics: `target/v020-p0a-group-commit-delay-diagnostic-4c8g-r36-20260829/metrics-released.prom`
- Round metrics: `target/v020-p0a-group-commit-delay-diagnostic-4c8g-r36-20260829/metrics-round-1-before.prom`, `target/v020-p0a-group-commit-delay-diagnostic-4c8g-r36-20260829/metrics-round-1-after.prom`
- Native 26-column resource samples: `target/v020-p0a-group-commit-delay-diagnostic-4c8g-r36-20260829/resource-samples.tsv`
- Resource diagnostics: `target/v020-p0a-group-commit-delay-diagnostic-4c8g-r36-20260829/resource-sampler-errors.log`, `target/v020-p0a-group-commit-delay-diagnostic-4c8g-r36-20260829/environment-pressure.log`
- Container/resource state: `target/v020-p0a-group-commit-delay-diagnostic-4c8g-r36-20260829/node-container-state.json`, `target/v020-p0a-group-commit-delay-diagnostic-4c8g-r36-20260829/minio-container-state.json`, `target/v020-p0a-group-commit-delay-diagnostic-4c8g-r36-20260829/baseline-container-state.json`, `target/v020-p0a-group-commit-delay-diagnostic-4c8g-r36-20260829/node-resource-config.json`
- Durable-size evidence: `target/v020-p0a-group-commit-delay-diagnostic-4c8g-r36-20260829/durable-size.json`
- Connection evidence: `target/v020-p0a-group-commit-delay-diagnostic-4c8g-r36-20260829/connection-257.log`, `target/v020-p0a-group-commit-delay-diagnostic-4c8g-r36-20260829/reconnect.log`
- Cleanup evidence: `target/v020-p0a-group-commit-delay-diagnostic-4c8g-r36-20260829/cleanup-check.txt`

## Boundary

This is one non-formal diagnostic only. It is not the requested
`10M × 256 × 64 × 3 × 600s` release gate, does not provide same-node restart
evidence, and does not change the explicit v0.2 exclusion of the 1 TiB case.
P0-A formal requalification remains blocked until the formal performance and
stability evidence passes its admission thresholds.
