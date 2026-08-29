# P0-A manifest single-key lookup diagnostic — r34

## Disposition

- **Execution:** `PASS`. The single non-formal run completed the exact preload,
  workload, connection-boundary checks, release/reconnect, durable-size check,
  and cleanup; the runner and baseline exited successfully.
- **Diagnostic gate:** `NOT_ACCEPTED / PERFORMANCE_FAILED`.
- Observed TPS was `445.6816417984462`, above the `380.483` threshold, but
  overall p95 was `244035us`, above the `205440us` threshold.
- This result is not formal admission evidence. No retry, formal run, or
  same-node restart was performed.

The candidate adds a single-key fast path to `manifest_files_for_keys`, using
`manifest_file_indices_for_key` to collect L0 and per-level files directly.
The multi-key path retains the helper plus `BTreeSet` de-duplication and sort
semantics. The candidate completed an end-to-end diagnostic, but this single
run does not establish a causal performance effect. Relative to r31
(`395.5794648939194` TPS, `217610us` p95), r34 had higher TPS but a higher p95;
relative to r33 (`321.1363902442965` TPS, `1022994us` p95), both metrics
improved. These comparisons are observational and are not regression or
causal attribution.

## Run and environment

- Run: `v020-p0a-manifest-single-key-diagnostic-4c8g-r34-20260829`.
- Finished: `2026-08-29T11:34:02Z`.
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

The baseline log recorded the exact requested preload boundaries and completed
with `10000000/10000000` rows in `1297750ms`. The table gives the nearest
resource sample by query counter; the baseline log is authoritative for row
counts.

| boundary | preload log | nearest sampled queries | NewerDB RSS | MinIO RSS | top available | checkpoint success/failure |
|---:|---|---:|---:|---:|---:|---:|
| 1M | `1000000/10000000` | 1010 | 1255668 KiB | 413756 KiB | 12395420 KiB | 1/0 |
| 5M | `5000000/10000000` | 5035 | 2109600 KiB | 425896 KiB | 11726080 KiB | 9/0 |
| 8M | `8000000/10000000` | 8035 | 2121568 KiB | 439224 KiB | 11560272 KiB | 15/0 |
| 10M | `10000000/10000000` | 9929 | 3738744 KiB | 441112 KiB | 10123464 KiB | 19/0 |

All `256` authenticated sessions were held. The 257th authenticated protocol
connection was rejected with a non-zero client result. After baseline release,
the active gauge reached `0` and a fresh authenticated connection succeeded.
The baseline exited `0` with `OOMKilled=false`; node and MinIO were running
with `OOMKilled=false` before cleanup.

## OLTP result

| rows | connections | active | round | duration | operations | reads | updates | errors | TPS | p50 | p95 | p99 | read p50 | read p95 | read p99 | update p50 | update p95 | update p99 |
|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| 10000000 | 256 | 64 | 1 | 120072ms | 53514 | 26750 | 26764 | 0 | 445.6816417984462 | 88238us | 244035us | 690994us | 86600us | 159051us | 360135us | 92411us | 266720us | 4782824us |

`unrecovered_errors=0`, `conflict_retries=0`, and `protocol_errors=0`.

## Metrics and phase deltas

The round-before and round-after Prometheus snapshots contain the complete
counter values. These are workload deltas; cumulative durations overlap
concurrent operations and are evidence about activity, not critical-path
latency attribution.

| counter | before | after | workload delta |
|---|---:|---:|---:|
| queries | 10003 | 63517 | +53514 |
| commits | 0 | 26764 | +26764 |
| query duration sum | 878.072932s | 4586.608420s | +3708.535488s |
| row/block-cache hits | 18368 | 120094 | +101726 |
| row/block-cache misses | 275 | 3268 | +2993 |
| object reads | 14922 | 20273 | +5351 |
| object writes | 27634 | 32941 | +5307 |
| object deletes | 1 | 1 | +0 |
| object bytes read | 319323403 | 427505239 | +108181836 |
| object bytes written | 395340489 | 443158953 | +47818464 |
| WAL batches | 10000 | 12409 | +2409 |
| WAL transactions | 10000 | 36759 | +26759 |
| group-commit batches | 0 | 2159 | +2159 |
| group-commit max transactions | 1 | 60 | +59 gauge change |
| durable publishes | 10000 | 12409 | +2409 |

Checkpoint counters increased by `+2` successes and `+0` failures; checkpoint
duration sum increased by `16.025334s`. Round-level counters were
`11.107928601079285` transactions per WAL batch and
`0.39822149155582126` object operations per commit.

The phase timing deltas were:

| phase | count delta | duration delta | mean accumulated time |
|---|---:|---:|---:|
| S3 stat | +6809 | +3.135109s | 460.381us |
| S3 GET | +5351 | +11.960166s | 2235.495us |
| immutable PUT | +2884 | +10.150037s | 3520.124us |
| head CAS | +2423 | +8.423349s | 3476.458us |
| durable publish | +2409 | +15.824462s | 6568.050us |

The first sampled workload intervals after the 10M boundary measured
approximately `24.500`, `75.214`, `752.000`, `661.786`, `503.643`, `449.214`,
`438.357`, and `680.071` queries/s. The sampled workload intervals all had
`checkpoint_in_progress=0`; the checkpoint successes observed in the round
are not enough to explain the p95. Sampling is coarse and no causal claim is
made for the candidate, cache, or remote I/O.

## Resource and cleanup evidence

- `resource-samples.tsv` contains the native 26-column header, `102` valid
  data rows, and no malformed rows.
- Peak sampled NewerDB RSS: `3868060 KiB`; peak MinIO RSS: `468196 KiB`.
- Minimum top-cgroup available memory: `9849496 KiB`.
- `resource-sampler-errors.log` and `environment-pressure.log` are empty.
- Final top-cgroup `memory.events` counters
  `low/high/max/oom/oom_kill/oom_group_kill/sock_throttled` are all `0`.
- Durable-size evidence is successful: `435572659` bytes across `20365`
  objects.
- `cleanup-check.txt` contains only its three section headers. Post-run
  Docker checks found `0` containers and `0` volumes; only the default
  `bridge`, `host`, and `none` networks remained.

The diagnostic completed without product, protocol, OOM, or cleanup errors,
but failed the p95 performance threshold. No release admission is granted.

## Raw evidence and boundary

Raw evidence is retained under
`target/v020-p0a-manifest-single-key-diagnostic-4c8g-r34-20260829/`:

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
remains excluded from v0.2, and no retry or formal run was started.
