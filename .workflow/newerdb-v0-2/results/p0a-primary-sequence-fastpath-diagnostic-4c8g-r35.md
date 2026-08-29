# P0-A primary-key checkpoint-sequence fast-path diagnostic — r35

## Disposition

- **Execution:** `PASS`. The single non-formal run completed the exact preload,
  workload, connection-boundary checks, release/reconnect, durable-size check,
  and cleanup; the runner and baseline exited successfully.
- **Diagnostic gate:** `NOT_ACCEPTED / PERFORMANCE_FAILED`.
- Observed TPS was `422.2594483883738`, above the comparison threshold of
  `380.483`, but overall p95 was `247007us`, above the `205440us` threshold.
- **Candidate admission:** `NOT_ADMITTED`.
- This result is not formal admission evidence. No retry, formal run, or
  same-node restart was performed.

The candidate under test makes `execute_cancellable` capture
`checkpoint_read_sequence` only for `QueryAccessPath::Secondary`; a primary-key
point lookup skips the runtime checkpoint-read lock, while secondary access
retains the existing sequence assertion. The run completed cleanly, but one
non-formal run does not establish a causal performance effect. Relative to r34
(`445.6816417984462` TPS, `244035us` p95), r35 had lower TPS and a slightly
higher p95; these are observational comparisons, not a regression attribution.

## Static and regression validation

Before the run, the arm64 disposable Rust 1.97.1 environment passed:

- `cargo fmt --all -- --check`;
- `cargo check --locked -p newerdb-storage -p newerdb-engine -p newerdbd`;
- strict `cargo clippy --locked -p newerdb-storage -p newerdb-engine -p newerdbd --all-targets -- -D warnings`;
- sharded-cache focused test: `1` passed, `21` filtered;
- warm-cache focused test: `1` passed, `36` filtered; and
- complete `durable_recovery`: `37` passed, `0` failed.

The validation repository mount was read-only. No workload was run in the
validation container, and its disposable container was removed afterward.

## Run and environment

- Run: `v020-p0a-primary-sequence-fastpath-diagnostic-4c8g-r35-20260829`.
- Finished: `2026-08-29T12:08:32Z`.
- Architecture: arm64/aarch64 in isolated `newerdb-v020-perf8`, executed via
  the required Mac `caffeinate -dimsu` and OrbStack wrapper.
- Top runtime cgroup: `8 CPU / 14 GiB`; exact NewerDB contract: `4 CPU / 8
  GiB`, `MemorySwap=8 GiB`, and `ReadonlyRootfs=true`.
- MinIO was the only durable backend; credentials were generated and injected
  ephemerally.
- Build: release daemon, CLI, and benchmark runner.
- Workload: `10000000` preload rows, `256` configured connections, `64` active
  workers, one `120s` round, batch size `1000`.

## Preload and connection checks

The baseline log recorded every requested boundary and completed
`10000000/10000000` rows in `1292655ms`. The table gives the nearest resource
sample by query counter; the baseline log is authoritative for row counts.

| boundary | preload log | queries sample | NewerDB RSS | MinIO RSS | top available | checkpoint success/failure |
|---:|---|---:|---:|---:|---:|---:|
| 1M | `1000000/10000000` | 1021 | 1086468 KiB | 450728 KiB | 12697160 KiB | 1/0 |
| 5M | `5000000/10000000` | 4974 | 2462976 KiB | 423676 KiB | 11398132 KiB | 9/0 |
| 8M | `8000000/10000000` | 7991 | 2441284 KiB | 436712 KiB | 11248080 KiB | 15/0 |
| 10M | `10000000/10000000` | 9960 | 3581268 KiB | 436764 KiB | 10315292 KiB | 19/0 |

All `256` authenticated sessions were held. The 257th authenticated protocol
connection was rejected with a non-zero client result (`Broken pipe` during
protocol handshake). After baseline release, the active gauge reached `0` and
a fresh authenticated connection succeeded. The baseline exited `0` with
`OOMKilled=false`; node and MinIO states were running with `OOMKilled=false`
before cleanup.

## OLTP result

| rows | connections | active | round | duration | operations | reads | updates | errors | TPS | p50 | p95 | p99 | read p50 | read p95 | read p99 | update p50 | update p95 | update p99 |
|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| 10000000 | 256 | 64 | 1 | 120115ms | 50720 | 25352 | 25368 | 0 | 422.2594483883738 | 87210us | 247007us | 2354170us | 86056us | 157206us | 389233us | 89796us | 313485us | 4065056us |

`unrecovered_errors=0`, `conflict_retries=0`, `protocol_errors=0`, and
`sqlstate_errors={}`.

## Metrics and phase deltas

The round-before and round-after Prometheus snapshots contain complete
cumulative counter values. These are workload deltas; cumulative durations
overlap concurrent operations and are evidence about activity, not
critical-path latency attribution.

| counter | before | after | workload delta |
|---|---:|---:|---:|
| queries | 10003 | 60723 | +50720 |
| commits | 0 | 25368 | +25368 |
| query duration sum | 872.843325s | 4908.910954s | +4036.067629s |
| row/block-cache hits | 18358 | 114542 | +96184 |
| row/block-cache misses | 274 | 3266 | +2992 |
| object reads | 15004 | 20255 | +5251 |
| object writes | 27669 | 33022 | +5353 |
| object deletes | 1 | 1 | +0 |
| object bytes read | 320728667 | 428238563 | +107509896 |
| object bytes written | 396741151 | 443888174 | +47147023 |
| WAL batches | 10000 | 12448 | +2448 |
| WAL transactions | 10000 | 35365 | +25365 |
| group-commit batches | 0 | 2146 | +2146 |
| group-commit max transactions | 1 | 63 | 62 gauge change |
| durable publishes | 10000 | 12448 | +2448 |

Checkpoint counters increased by `+2` successes and `+0` failures; checkpoint
duration sum increased by `8.279386s`. Round-level counters were
`10.361519607843137` transactions per WAL batch and
`0.41800693787448756` object operations per commit.

The phase timing deltas were:

| phase | count delta | duration delta | mean accumulated time |
|---|---:|---:|---:|
| S3 stat | +6802 | +3.808585s | 559.921us |
| S3 GET | +5251 | +13.948143s | 2656.283us |
| immutable PUT | +2891 | +8.278016s | 2863.375us |
| head CAS | +2462 | +9.067392s | 3682.937us |
| durable publish | +2448 | +16.890838s | 6899.852us |

Workload-adjacent sampled query rates were approximately
`28.929`, `27.929`, `701.333`, `649.786`, `521.214`, `422.571`, `527.786`,
and `676.571` q/s. The first two intervals are the transition into the round;
all sampled workload intervals had `checkpoint_in_progress=0`. Sampling is
coarse and does not support causal attribution for the p95 miss or for the
candidate.

## Resource and cleanup evidence

- `resource-samples.tsv` contains the native 26-column header, `102` valid
  data rows, and no malformed rows.
- Peak sampled NewerDB RSS: `3921100 KiB`; peak MinIO RSS: `456748 KiB`.
- Minimum top-cgroup available memory: `9825620 KiB`.
- `resource-sampler-errors.log` and `environment-pressure.log` are empty.
- Final top-cgroup `memory.events` counters
  `low/high/max/oom/oom_kill/oom_group_kill/sock_throttled` are all `0`.
- Durable-size evidence succeeded: `436278398` bytes across `20408` objects.
- `cleanup-check.txt` contains only its three section headers. Post-run Docker
  checks found `0` containers and `0` volumes; only the default `bridge`,
  `host`, and `none` networks remained.

The diagnostic completed without product, protocol, OOM, or cleanup errors,
but failed the p95 performance threshold. No release admission is granted.

## Raw evidence and boundary

Raw evidence is retained under
`target/v020-p0a-primary-sequence-fastpath-diagnostic-4c8g-r35-20260829/`:

- `oltp-baseline.json`, `oltp-baseline.tsv`, `oltp-baseline.log`;
- `metrics-round-1-before.prom`, `metrics-round-1-after.prom`,
  `metrics-saturated.prom`, `metrics-released.prom`;
- `resource-samples.tsv`, `docker-stats-saturated.tsv`,
  `node-resource-config.json`;
- `node-container-state.json`, `baseline-container-state.json`,
  `minio-container-state.json`;
- `durable-size.json`, `connection-257.log`, `reconnect.log`;
- `build.log`, `daemon.log`, `cleanup-check.txt`;
- `resource-sampler-errors.log`, `environment-pressure.log`.

This was one non-formal diagnostic only. Same-node restart was not covered,
the `10M × 256 × 64 × 3 × 600s` formal gate remains blocked, the `1 TiB`
scenario remains excluded from v0.2, and no retry or formal run was started.
