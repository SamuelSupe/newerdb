# P0-A phase-metrics diagnostic - r31

## Result

- Execution: `PASS`. The single arm64 run completed the 10M-row preload, one
  120-second OLTP round, connection-boundary checks, release/reconnect, durable
  size check, and cleanup. The runner and baseline exited `0`.
- Diagnostic gate: `NOT_ACCEPTED / PERFORMANCE_FAILED`. TPS passed the comparison
  threshold (`395.5794648939194 >= 380.483`), but overall p95 missed it
  (`217610us > 205440us`). This non-formal run does not authorize release admission.
- Run ID: `v020-p0a-phase-metrics-diagnostic-4c8g-r31-20260829`.
- Finished: `2026-08-29T09:17:38Z`.
- No retry, formal run, same-node restart, or 1 TiB scenario was performed.

## Scope and environment

- Host wrapper: Mac `caffeinate -dimsu` around `orb -m newerdb-v020-perf8`.
- Environment: arm64/aarch64; top cgroup `cpu.max=800000 100000` (8 CPUs),
  `memory.max=15032385536` bytes (14 GiB). Preflight Docker was empty and had
  only the default `bridge`, `host`, and `none` networks.
- Fixed images were present by digest: Rust
  `sha256:0e2bcaef56d041a486784e54104a81aebe0da44bd03019bd70bc0401e42e4a97`,
  MinIO client `sha256:a7fe349ef4bd8521fb8497f55c6042871b2ae640607cf99d9bede5e9bdf11727`,
  and MinIO server
  `sha256:d249d1fb6966de4d8ad26c04754b545205ff15a62e4fd19ebd0f26fa5baacbc0`.
- CA bundle and independent Cargo/build caches were readable/writable.
- NewerDB contract: exact `4` CPU / `8 GiB`, `MemorySwap=8 GiB`, and
  `ReadonlyRootfs=true`; MinIO was the only durable backend.
- Workload: `10,000,000` rows, `256` authenticated connections, `64` active
  workers, one `120s` round, release binaries, and batch size `1,000`.
- Code path included the behavior-neutral P0-A phase counters for S3 stat/GET,
  immutable PUT, head CAS, and durable publish. Their cumulative timers overlap
  concurrent operations and are attribution evidence, not critical-path proof.

## Preload and connection checks

Preload completed in `1,359,902ms` (`22m39.902s`). The baseline log recorded
all requested boundaries; resource rows below are the nearest samples by query
counter, while the baseline log is authoritative for row counts.

| boundary | preload log | queries sample | node RSS | MinIO RSS | top available | checkpoint success/failure |
|---:|---:|---:|---:|---:|---:|---:|
| 1M | `1000000/10000000` | 1101 | 1,200,600 KiB | 423,572 KiB | 12,588,688 KiB | 2/0 |
| 5M | `5000000/10000000` | 5000 | 2,209,236 KiB | 426,628 KiB | 11,624,344 KiB | 9/0 |
| 8M | `8000000/10000000` | 8020 | 2,208,928 KiB | 444,872 KiB | 11,546,700 KiB | 16/0 |
| 10M | `10000000/10000000` | 9904 | 3,384,084 KiB | 441,272 KiB | 10,399,316 KiB | 20/0 |

All `256` authenticated sessions were held. The 257th connection was rejected
with a non-zero client result as expected. After release, the active gauge was
`0` and a fresh authenticated connection succeeded. Baseline state was
`exited`, `ExitCode=0`, `OOMKilled=false`; node and MinIO states were running
before cleanup with `OOMKilled=false`.

## OLTP result

| rows | connections | active | round | duration | operations | errors | TPS | p50 | p95 | p99 | read p50 | read p95 | read p99 | update p50 | update p95 | update p99 |
|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| 10000000 | 256 | 64 | 1 | 120s | 47498 | 0 | 395.5794648939194 | 88911us | 217610us | 2793094us | 88191us | 165174us | 1277886us | 90112us | 242644us | 3679040us |

`errors=0`, `unrecovered_errors=0`, `protocol_errors=0`, and
`conflict_retries=0`.

## Workload counter deltas

The exact before/after metrics delta was `47,498` queries and `23,741`
commits. Object and transaction counters were:

| counter | before | after | workload delta |
|---|---:|---:|---:|
| row-block cache hits | 18,386 | 108,640 | +90,254 |
| row-block cache misses | 275 | 3,010 | +2,735 |
| object reads | 14,837 | 19,907 | +5,070 |
| object writes | 27,472 | 32,958 | +5,486 |
| object deletes | 1 | 1 | +0 |
| object bytes read | 326,050,920 | 428,597,551 | +102,546,631 |
| object bytes written | 401,989,147 | 449,490,601 | +47,501,454 |
| WAL batches | 10,000 | 12,500 | +2,500 |
| WAL transactions | 10,000 | 33,737 | +23,737 |
| group-commit batches | 0 | 2,142 | +2,142 |
| group-commit max transactions | 1 | 57 | 57 |
| durable publishes | 10,000 | 12,500 | +2,500 |

Checkpoint counters increased by `+2` successes and `+0` failures; checkpoint
duration sum increased by `8.370669s`. Durable bytes under the unique MinIO
prefix were `441,845,617` across `20,284` objects.

## Phase timing deltas

These are cumulative timer counters sampled before and after the workload.

| operation | count delta | duration delta | mean accumulated time |
|---|---:|---:|---:|
| S3 stat | 6,943 | 3.871022s | 557.543us |
| S3 GET | 5,070 | 10.740483s | 2,118.438us |
| immutable PUT | 2,972 | 7.750102s | 2,607.706us |
| head CAS | 2,514 | 9.228930s | 3,671.014us |
| durable publish | 2,500 | 17.401642s | 6,960.657us |

The phase counters confirm material remote-I/O/publish work, but they overlap
concurrent operations and do not identify the p95 critical-path cause.

## Resource and checkpoint timeline

`resource-samples.tsv` contains `106` data rows plus its header. The header and
every data row have exactly `26` tab-separated columns, including the new
storage and durable-publish counters. Peak sampled NewerDB RSS was
`3,739,976 KiB`; peak MinIO RSS was `459,792 KiB`; minimum top-cgroup available
memory was `9,967,648 KiB`. `resource-sampler-errors.log` and
`environment-pressure.log` are both empty, and final cgroup
`memory.events` max/oom/oom_kill counters are all `0`.

The sampled workload intervals after the 10M boundary measured approximately
`14.000`, `24.286`, `27.500`, `98.786`, `700.067`, `609.214`, `484.214`,
`435.786`, and `640.214` q/s. A checkpoint in-progress sample occurred during
preload and then completed; workload samples showed no in-progress checkpoint.
Sampling is coarse and does not support causal attribution for the p95 miss.

## Cleanup and raw evidence

The cleanup trap produced only the three headers in `cleanup-check.txt`. A
post-run VM check found `docker ps -aq` empty, no volumes, and only
`bridge`, `host`, and `none` networks. Credentials were generated and injected
ephemerally and are not recorded.

- Baseline JSON: `target/v020-p0a-phase-metrics-diagnostic-4c8g-r31-20260829/oltp-baseline.json`
- Baseline TSV: `target/v020-p0a-phase-metrics-diagnostic-4c8g-r31-20260829/oltp-baseline.tsv`
- Baseline log: `target/v020-p0a-phase-metrics-diagnostic-4c8g-r31-20260829/oltp-baseline.log`
- Saturation metrics: `target/v020-p0a-phase-metrics-diagnostic-4c8g-r31-20260829/metrics-saturated.prom`
- Release metrics: `target/v020-p0a-phase-metrics-diagnostic-4c8g-r31-20260829/metrics-released.prom`
- Round metrics: `target/v020-p0a-phase-metrics-diagnostic-4c8g-r31-20260829/metrics-round-1-before.prom`, `metrics-round-1-after.prom`
- Native 26-column resource samples: `target/v020-p0a-phase-metrics-diagnostic-4c8g-r31-20260829/resource-samples.tsv`
- Resource diagnostics: `target/v020-p0a-phase-metrics-diagnostic-4c8g-r31-20260829/resource-sampler-errors.log`, `environment-pressure.log`
- Container/resource state: `target/v020-p0a-phase-metrics-diagnostic-4c8g-r31-20260829/node-container-state.json`, `minio-container-state.json`, `baseline-container-state.json`, `node-resource-config.json`
- Durable-size evidence: `target/v020-p0a-phase-metrics-diagnostic-4c8g-r31-20260829/durable-size.json`
- Connection evidence: `target/v020-p0a-phase-metrics-diagnostic-4c8g-r31-20260829/connection-257.log`, `reconnect.log`
- Cleanup evidence: `target/v020-p0a-phase-metrics-diagnostic-4c8g-r31-20260829/cleanup-check.txt`

## Boundary

This is one non-formal diagnostic only. It is not the requested
`10M × 256 × 64 × 3 × 600s` release gate, does not provide same-node restart
evidence, and does not change the explicit v0.2 exclusion of the 1 TiB case.
