# P0-A single authoritative lease assertion diagnostic

## Disposition

Execution: `PASS`. The real arm64 run completed the exact 10,000,000-row preload, one 120-second workload round, 256-session saturation, 257th-connection rejection, release/reconnect, and cleanup. The runner exited 0 and the baseline container exited 0 without OOM.

Diagnostic gate: `NOT_ACCEPTED / PERFORMANCE_FAILED`. The one-round result measured TPS `35.24214103468169` below the diagnostic floor `380.483` and overall p95 `3230603us` above the ceiling `205440us`. This is a product-performance result, not an environment/setup failure. It is not formal or release admission, and no rerun or formal run was started.

This run was the single authorized nonformal P0-A diagnostic for the cached group-commit path. The candidate changes the commit preparation call from `validate_lease` to `prepare_commit_lease` and relies on the authoritative lease assertion already present in `publish_batch_at`; that assertion runs in parallel with the immutable WAL publish and completes before the mutable head CAS. The focused unit contract for this historical candidate was validated before the run; the candidate was subsequently reverted, and this report records only the workload evidence.

## Run contract and environment

- Run ID: `v020-single-lease-assert-diagnostic-4c8g-r28-20260829`.
- Finished: `2026-08-29T04:23:43Z`.
- Launch wrapper: Mac `caffeinate -dimsu` around `orb -m newerdb-v020-perf8`.
- Environment: isolated arm64/aarch64 OrbStack VM `newerdb-v020-perf8`, top cgroup `8 CPU / 14 GiB`.
- Exact NewerDB container contract: `4 CPU / 8 GiB`, read-only root filesystem.
- Fixed arm64 Rust, MinIO, and MC images were used by digest; the acceptance CA bundle was mounted read-only and the isolated Cargo/build caches were reused.
- Workload: `10,000,000` preloaded rows, `256` authenticated connections, `64` active workers, `1 × 120s` round, release binaries.

## Connection and execution checks

- Preload: `10,000,000` rows in `1,340,672 ms`.
- Baseline round: `120,991 ms` elapsed.
- Saturation gauge: `newerdb_active_connections=256`; release gauge: `0`.
- All `256` authenticated sessions were held.
- The 257th authenticated protocol connection was rejected with a non-zero client result; diagnostic: `protocol handshake` / connection reset by peer.
- A fresh authenticated connection after release succeeded (`SELECT 1` returned `1`).
- Baseline errors: `0`; query errors: `0`; conflict retries: `0`; unrecovered errors: `0`; protocol errors: `0`.

## OLTP result

| rows | connections | active | round | elapsed | operations | reads | updates | errors | TPS | p50 | p95 | p99 | read p50 | read p95 | read p99 | update p50 | update p95 | update p99 |
|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| 10000000 | 256 | 64 | 1 | 120991ms | 4264 | 2128 | 2136 | 0 | 35.24214103468169 | 1792568us | 3230603us | 3485623us | 1182602us | 2200384us | 2770004us | 2509134us | 3403999us | 3567683us |

### Diagnostic gate inputs

| criterion | observed | threshold | result |
|---|---:|---:|---|
| TPS | `35.24214103468169` | `>=380.483` | FAIL |
| overall p95 | `3230603us` | `<=205440us` | FAIL |
| workload errors | `0` | `0` | PASS |
| unrecovered errors | `0` | `0` | PASS |
| protocol errors | `0` | `0` | PASS |
| round variation | not applicable | 3-round formal only | N/A |

## Durable, cache, object-store, WAL, group, and checkpoint evidence

The exact round-start and round-end metric snapshots cover the full workload round; preload counters are already present in the start snapshot.

| counter | before | after | delta |
|---|---:|---:|---:|
| queries | 10003 | 14267 | +4264 |
| query errors | 0 | 0 | +0 |
| commits | 0 | 2136 | +2136 |
| row-block cache hits | 18390 | 24368 | +5978 |
| row-block cache misses | 276 | 2145 | +1869 |
| object reads | 14936 | 17542 | +2606 |
| object writes | 27526 | 28277 | +751 |
| object deletes | 1 | 1 | +0 |
| object bytes read | — | — | +82731371 |
| object bytes written | — | — | +43622314 |
| WAL batches | 10000 | 10143 | +143 |
| WAL transactions | 10000 | 11943 | +1943 |
| transactions per WAL batch | — | — | 13.587413 |
| group-commit batches | 0 | 120 | +120 |
| group-commit maximum transactions | 1 | 60 | gauge 60 after |
| object operations per commit | — | — | 1.571629 |
| checkpoint successes | 20 | 22 | +2 |
| checkpoint failures | 0 | 0 | +0 |
| checkpoint duration sum | 117.174160s | 125.612133s | +8.437973s |

The final durable prefix contained `441471334` bytes across `17962` objects. No checkpoint failure was recorded. The sampled workload contained one `checkpoint_in_progress=0→1→0` transition with one success; periodic samples are insufficient to attribute the latency result to that checkpoint.

## Preload and resource boundaries

The table records the closest sampler row to each requested preload boundary. Progress is read from the baseline container log, while RSS and memory are from the continuous sampler.

| requested boundary | observed progress | NewerDB RSS | MinIO RSS | top-cgroup available | checkpoint in-progress | checkpoint successes | checkpoint failures | last duration | OOM |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---|
| 1M | 1.3M | 1352848 KiB | 433288 KiB | 11833788 KiB | 0 | 2 | 0 | 2.59123s | false |
| 5M | 5.2M | 2084760 KiB | 426472 KiB | 11738080 KiB | 0 | 10 | 0 | 2.83415s | false |
| 8M | 8.2M | 2166972 KiB | 442564 KiB | 11633760 KiB | 0 | 16 | 0 | 2.86295s | false |
| 10M | 10.0M | 3384052 KiB | 442512 KiB | 10412288 KiB | 0 | 20 | 0 | 3.63903s | false |

The sampler captured `105` data rows. Across the full run, peak NewerDB RSS was `3645220 KiB`, peak MinIO RSS was `462632 KiB`, and minimum sampled top-cgroup available memory was `10084584 KiB`. The sampler error and competing-container/pressure files were both empty. All captured node, MinIO, and baseline states reported `OOMKilled=false`; final top-cgroup `memory.events` was `low=0 high=0 max=0 oom=0 oom_kill=0 oom_group_kill=0 sock_throttled=0`.

### Sampled workload timeline

Nine continuous samples covered the post-preload workload window. Adjacent query rates were `34.786`, `36.143`, `32.071`, `31.933`, `33.786`, `38.571`, `36.571`, and `36.429 queries/s`. The `32.071→31.933 queries/s` pair contained the sampled checkpoint `0→1→0` transition; later samples had no in-progress checkpoint. This periodic observation does not establish causality.

## Comparison with prior candidates

| run | candidate | TPS | overall p95 | operations |
|---|---|---:|---:|---:|
| r14 | 2 GiB cache / tiered L0 | 434.800 | 138202us | 52221 |
| r26 | incremental MVCC pruning | 353.479 | 239681us | 42439 |
| r28 | single authoritative lease assertion | 35.242 | 3230603us | 4264 |

r28 is materially slower than both r26 and r14: approximately one-tenth of r26 TPS and 13.5× its p95, and approximately one-twelfth of r14 TPS and 23.4× its p95. This is strong evidence of a candidate hot-path performance regression in this run, but a single nonformal run does not by itself establish causal attribution. Reference reports: `.workflow/newerdb-v0-2/results/mvcc-incremental-prune-diagnostic-4c8g-r26-20260829.md` and `.workflow/newerdb-v0-2/results/sst-512k-tiered-cache2g-diagnostic-4c8g-r14.md`.

## Cleanup and raw evidence

- Baseline container exited `0`; node, MinIO, and baseline states all reported `OOMKilled=false`.
- `cleanup-check.txt` contains no entries under its container, network, or volume sections.
- Post-run Docker state: `0` containers, `0` volumes, and only `bridge`, `host`, and `none` networks; no r28-named resource remained.
- Baseline JSON: `target/v020-single-lease-assert-diagnostic-4c8g-r28-20260829/oltp-baseline.json`
- Baseline TSV: `target/v020-single-lease-assert-diagnostic-4c8g-r28-20260829/oltp-baseline.tsv`
- Baseline log: `target/v020-single-lease-assert-diagnostic-4c8g-r28-20260829/oltp-baseline.log`
- Saturation metrics: `target/v020-single-lease-assert-diagnostic-4c8g-r28-20260829/metrics-saturated.prom`
- Round-start metrics: `target/v020-single-lease-assert-diagnostic-4c8g-r28-20260829/metrics-round-1-before.prom`
- Round-end metrics: `target/v020-single-lease-assert-diagnostic-4c8g-r28-20260829/metrics-round-1-after.prom`
- Release metrics: `target/v020-single-lease-assert-diagnostic-4c8g-r28-20260829/metrics-released.prom`
- Continuous resource samples: `target/v020-single-lease-assert-diagnostic-4c8g-r28-20260829/resource-samples.tsv`
- CPU/memory sample: `target/v020-single-lease-assert-diagnostic-4c8g-r28-20260829/docker-stats-saturated.tsv`
- NewerDB cgroup contract: `target/v020-single-lease-assert-diagnostic-4c8g-r28-20260829/node-resource-config.json`
- Resource sampler diagnostics: `target/v020-single-lease-assert-diagnostic-4c8g-r28-20260829/resource-sampler-errors.log`
- Competing-container evidence: `target/v020-single-lease-assert-diagnostic-4c8g-r28-20260829/environment-pressure.log`
- Daemon state: `target/v020-single-lease-assert-diagnostic-4c8g-r28-20260829/node-container-state.json`
- Baseline state: `target/v020-single-lease-assert-diagnostic-4c8g-r28-20260829/baseline-container-state.json`
- MinIO state: `target/v020-single-lease-assert-diagnostic-4c8g-r28-20260829/minio-container-state.json`
- Durable-size evidence: `target/v020-single-lease-assert-diagnostic-4c8g-r28-20260829/durable-size.json`
- 257th connection diagnostic: `target/v020-single-lease-assert-diagnostic-4c8g-r28-20260829/connection-257.log`
- Reconnect diagnostic: `target/v020-single-lease-assert-diagnostic-4c8g-r28-20260829/reconnect.log`
- Cleanup check: `target/v020-single-lease-assert-diagnostic-4c8g-r28-20260829/cleanup-check.txt`

## Scope boundary

This report covers only the configured arm64 `10,000,000`-row × `256`-connection × `64`-active × one-round × `120`-second nonformal diagnostic under the exact `4 CPU / 8 GiB` NewerDB cgroup. It is not the 3 × 600-second formal gate, does not cover same-Pod restart/readiness, and does not authorize formal admission. The intentionally excluded 1 TiB case is not part of v0.2. Credentials were injected ephemerally and are not recorded here.
