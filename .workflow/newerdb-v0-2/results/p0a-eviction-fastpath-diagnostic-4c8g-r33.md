# P0-A checkpoint-row eviction fast path diagnostic — r33

## Disposition

- **Execution:** `PASS` — the single non-formal run completed all workload,
  release/reconnect, and cleanup steps.
- **Diagnostic gate:** `NOT_ACCEPTED / PERFORMANCE_FAILED`.
- Observed TPS was `321.1363902442965`, below the `380.483` threshold; overall
  p95 was `1022994us`, above the `205440us` threshold.
- This run is not formal admission evidence. It was not retried and no formal
  workload was started.

The candidate adds `evict_checkpoint_keys_and_loaded_rows_if_idle` to the
point-access completion path. It collects checkpoint keys and loaded tables
under one lazy-table read lock, evicts only when the snapshot/checkpoint-load
guards allow it, and takes the lazy-table write lock only when loaded files
actually need clearing. The existing commit-worker path remains separate.
The candidate was exercised end to end, but the result does not prove a causal
performance effect. Relative to r31 (`395.5794648939194` TPS,
`217610us` p95), r33 was slower (`321.1363902442965` TPS, `1022994us` p95);
this comparison is not a causal regression attribution.

## Run and environment

- Run: `v020-p0a-eviction-fastpath-diagnostic-4c8g-r33-20260829`
- Finished: `2026-08-29T10:53:01Z`.
- Architecture: arm64/aarch64 in isolated `newerdb-v020-perf8`, executed via
  the required Mac `caffeinate -dimsu` and OrbStack wrapper.
- Top runtime cgroup: `8 CPU / 14 GiB`; exact NewerDB container contract:
  `4 CPU / 8 GiB`, `ReadonlyRootfs=true`, and swap equal to the memory limit.
- Profile: one non-formal smoke round, `10000000` preload rows, `256`
  configured connections, `64` active workers, and `120s` workload.
- Build: release daemon, CLI, and benchmark runner. MinIO was the only
  durable backend; credentials were generated and injected ephemerally.

## Preload and connection checks

Preload completed with the exact `10000000/10000000` row marker in
`1341622ms`. The resource sampler recorded the nearest observations to the
requested row boundaries:

| boundary | nearest sampled queries | NewerDB RSS | MinIO RSS | top available | checkpoint success/failure |
|---|---:|---:|---:|---:|---:|
| 1M | 1145 | 1314416 KiB | 459628 KiB | 11629428 KiB | 2/0 |
| 5M | 5029 | 2053184 KiB | 425272 KiB | 11750944 KiB | 9/0 |
| 8M | 8001 | 2068620 KiB | 437732 KiB | 11644876 KiB | 15/0 |
| 10M | 9915 | 3361172 KiB | 441188 KiB | 10472368 KiB | 19/0 |

All `256` authenticated sessions were held. The `257th` authenticated
protocol connection was rejected with a non-zero client result. After release,
the active gauge reached `0` and a fresh authenticated connection succeeded.
The baseline exited `0` with `OOMKilled=false`; node and MinIO were running
with `OOMKilled=false` before cleanup.

## OLTP result

| rows | connections | active | round | duration | operations | reads | updates | errors | TPS | p50 | p95 | p99 | read p50 | read p95 | read p99 | update p50 | update p95 | update p99 |
|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| 10000000 | 256 | 64 | 1 | 120297ms | 38632 | 19300 | 19332 | 0 | 321.1363902442965 | 93132us | 1022994us | 1656785us | 87205us | 223252us | 673358us | 106253us | 1192390us | 1877687us |

`unrecovered_errors=0`, `conflict_retries=0`, and `protocol_errors=0`.

## Metrics and phase deltas

The round-before and round-after Prometheus snapshots contain the complete
counter values. The following are workload deltas; durations are cumulative
seconds and overlap concurrent operations.

| counter | before | after | workload delta |
|---|---:|---:|---:|
| queries | 10003 | 48635 | +38632 |
| commits | 0 | 19332 | +19332 |
| query duration sum | 921.412531s | 5960.084191s | +5038.671660s |
| row/block-cache hits | 18345 | 90857 | +72512 |
| row/block-cache misses | 275 | 3234 | +2959 |
| object reads | 15156 | 18695 | +3539 |
| object writes | 27662 | 31083 | +3421 |
| object deletes | 1 | 1 | +0 |
| object bytes read | 335201131 | 422818563 | +87617432 |
| object bytes written | 411085783 | 438958567 | +27872784 |
| WAL batches | 10000 | 11497 | +1497 |
| WAL transactions | 10000 | 29332 | +19332 |
| group-commit batches | 0 | 1333 | +1333 |
| group-commit max transactions | 1 | 63 | +62 |
| durable publishes | 10000 | 11497 | +1497 |

Phase timing counters were:

| phase | count delta | duration delta |
|---|---:|---:|
| storage stat | +3181 | +2.327062s |
| storage GET | +3539 | +24.913989s |
| immutable PUT | +1911 | +5.990292s |
| head CAS | +1510 | +6.358540s |
| durable publish | +1497 | +12.170808s |

Checkpoint counters increased by `+1` success and `+0` failures; checkpoint
duration increased by `+4.708099s`. Round-level counters were
`12.913827655310621` transactions per WAL batch and
`0.3600248292985723` object operations per commit.

The first sampled workload intervals showed approximately `67.1`, `102.3`,
`100.1`, and `96.2` queries/s before a later sampled burst of approximately
`699.4` queries/s. A checkpoint in-progress sample occurred during the
preload/workload transition and was followed by a successful checkpoint. The
sampling is coarse and does not identify the p95 critical-path cause.

## Resource and cleanup evidence

- `resource-samples.tsv` has the native 26-column header, `105` valid data
  rows, and no malformed rows.
- Peak NewerDB RSS: `3726416 KiB`; peak MinIO RSS: `459628 KiB`.
- Minimum top-cgroup available memory: `10085220 KiB`.
- `resource-sampler-errors.log` and `environment-pressure.log` are empty.
- Final top-cgroup `memory.events` counters
  `low/high/max/oom/oom_kill/oom_group_kill/sock_throttled` are all `0`.
- Durable-size evidence is successful: `449307716` bytes across `19421`
  objects.
- Post-run Docker cleanup found `0` containers and `0` volumes; only the
  default `bridge`, `host`, and `none` networks remained. The cleanup check
  contains only its three section headers.

The run completed without a product error, but failed both diagnostic
performance thresholds. No attribution is made to checkpoint eviction,
cache behavior, remote I/O, or any individual phase.

## Raw evidence and boundary

Raw evidence is retained under
`target/v020-p0a-eviction-fastpath-diagnostic-4c8g-r33-20260829/`:

- `oltp-baseline.json`, `oltp-baseline.tsv`, `oltp-baseline.log`
- `metrics-round-1-before.prom`, `metrics-round-1-after.prom`,
  `metrics-saturated.prom`, `metrics-released.prom`
- `resource-samples.tsv`, `docker-stats-saturated.tsv`,
  `node-resource-config.json`
- `node-container-state.json`, `baseline-container-state.json`,
  `minio-container-state.json`
- `durable-size.json`, `connection-257.log`, `reconnect.log`
- `build.log`, `daemon.log`, `cleanup-check.txt`
- `resource-sampler-errors.log`, `environment-pressure.log`

This was one non-formal diagnostic only. Same-node restart was not covered,
the `10M × 256 × 64 × 3 × 600s` formal gate was not run, the `1 TiB` scenario
remains excluded from v0.2, and no release admission is granted.
