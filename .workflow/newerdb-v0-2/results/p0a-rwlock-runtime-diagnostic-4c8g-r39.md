# P0-A per-database runtime `RwLock` variance diagnostic — r39

## Result and admission boundary

**Execution PASS.** The one authorized non-formal run completed the exact
10,000,000-row preload, held 256 authenticated sessions, rejected the 257th
connection, completed one 120-second workload round, released the sessions,
reconnected successfully, captured durable size, and cleaned all run
resources. The runner and baseline exited with status 0.

**Diagnostic comparison: `PASS` (single-round only).** TPS was
`438.6632081838687`, above `380.483`, and p95 was `205232us`, below the
`205440us` comparison limit by 208us. This is variance-confirmation evidence,
not formal release evidence. Candidate admission remains
`NOT_ADMITTED`: the RwLock candidate is not promoted from a one-round smoke,
and formal requalification remains blocked. No formal run, retry, same-node
restart, or 1 TiB scenario was started.

## Candidate, environment, and static validation

r39 repeats the r38 per-database runtime-handle candidate. Each
`DatabaseRuntime` uses `Arc<RwLock<...>>`; read-only query, BEGIN, DML
validation, and access paths take shared reads, while checkpoint, restore,
commit application, eviction, and DDL take exclusive writes. The commit-worker
empty-batch path releases its read guard before acquiring the write guard.
`GROUP_COMMIT_DELAY=Duration::ZERO` remains in the shared worktree. This run
is observational variance evidence and does not isolate either candidate from
other current worktree changes.

The run used the required Mac `caffeinate -dimsu` wrapper around OrbStack VM
`newerdb-v020-perf8`: arm64/aarch64, top cgroup `cpu.max=800000 100000` (8
CPUs), `memory.max=15032385536` bytes (14 GiB), exact NewerDB `4 CPU/8 GiB`,
MinIO durability, read-only CA bundle, and independent Cargo/build caches.
The profile was exactly 10M rows, 256 connections, 64 active workers, and one
120-second round.

The disposable arm64 Rust 1.97.1 preflight layer passed:

- `cargo fmt --all -- --check`;
- `cargo check --locked -p newerdb-storage -p newerdb-engine -p newerdbd`;
- strict clippy for all three packages, all targets, with `-D warnings`;
- `cargo test --locked -p newerdb-engine group_commit -- --nocapture`:
  4 selected tests passed, 1 test filtered;
- shard focused test
  `sst_block_cache_tests::sst_block_cache_shard_enforces_lru_bound_and_rejects_oversize`:
  1 passed, 21 filtered;
- warm focused test
  `current_checkpoint_evicts_idle_baseline_and_reloads_from_block_cache`:
  1 passed, 36 filtered;
- complete `durable_recovery`: 37 passed, 0 failed, 0 ignored (17.03s).

## Preload and connection evidence

Preload completed in `1342516ms`. The baseline log is authoritative for row
counts; the nearest valid native 26-column samples at each requested boundary
were:

| boundary | queries | NewerDB RSS (KiB) | MinIO RSS (KiB) | top-cgroup available (KiB) | checkpoint in-progress/success/failure |
|---|---:|---:|---:|---:|---:|
| 1M | 1015 | 1313664 | 414236 | 12564720 | 0/1/0 |
| 5M | 5030 | 2149800 | 425868 | 11665780 | 0/9/0 |
| 8M | 7960 | 2170992 | 436392 | 11627116 | 0/15/0 |
| 10M | 9988 | 3399852 | 439480 | 10453624 | 0/19/0 |

All 256 sessions were held while the 257th authenticated protocol connection
was rejected with the expected non-zero client result. After release, the
active gauge reached zero and a fresh authenticated connection succeeded.
Baseline state was `exited`, `ExitCode=0`, `OOMKilled=false`; node and MinIO
were running before cleanup with `OOMKilled=false`.

## Workload result

| rows | connections | active | round | elapsed | operations | reads | updates | errors | TPS | p50 | p95 | p99 | read p50 | read p95 | read p99 | update p50 | update p95 | update p99 |
|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| 10000000 | 256 | 64 | 1 | 120089ms | 52679 | 26345 | 26334 | 0 | 438.6632081838687 | 87035us | 205232us | 459335us | 86391us | 142719us | 234600us | 88248us | 259794us | 5601504us |

The round recorded `errors=0`, `unrecovered_errors=0`, `protocol_errors=0`,
and `conflict_retries=0`.

## Resource and checkpoint timeline

There were 106 valid data rows with all 26 native sample columns and no
malformed rows. Workload-adjacent samples were:

| timestamp | queries | commits | checkpoint in-progress/success/failure | NewerDB RSS (KiB) | available (KiB) |
|---:|---:|---:|---:|---:|---:|
| 1788014715 | 10228 | 65 | 0/19/0 | 3401320 | 10424432 |
| 1788014729 | 10612 | 257 | 1/19/0 | 3434144 | 10417744 |
| 1788014743 | 13880 | 1937 | 0/20/0 | 3402916 | 10357560 |
| 1788014757 | 24357 | 7159 | 0/20/0 | 3493144 | 10238040 |
| 1788014771 | 32916 | 11420 | 0/20/0 | 3507032 | 10353176 |
| 1788014785 | 39992 | 14957 | 0/20/0 | 3511980 | 10316580 |
| 1788014799 | 44723 | 17339 | 0/21/0 | 3766768 | 10010360 |
| 1788014812 | 55303 | 22624 | 0/21/0 | 3767412 | 9979308 |
| 1788014826 | 62682 | 26334 | 0/21/0 | 3772032 | 10068100 |

The coarse adjacent-interval query rates were 27.429, 233.429, 748.357,
611.357, 505.429, 337.929, 813.846, and 527.071 queries/second. One
interval included a checkpoint transition; these samples are observational and
do not prove a checkpoint or lock-level cause for latency.

Peak NewerDB RSS was `3967704 KiB`, peak MinIO RSS was `449748 KiB`, and
minimum top-cgroup available memory was `9787712 KiB`. The resource-sampler
and environment-pressure logs were both empty. Final cgroup `memory.events`
values for `low`, `high`, `max`, `oom`, `oom_kill`, `oom_group_kill`, and
`sock_throttled` were all zero.

## Metrics and phase deltas

The workload counter deltas from `metrics-round-1-before.prom` to
`metrics-round-1-after.prom` were:

| counter | workload delta |
|---|---:|
| queries / commits | +52679 / +26334 |
| query errors | +0 |
| row-block cache hits / misses | +100108 / +2995 |
| object reads / writes / deletes | +5463 / +6503 / +0 |
| object bytes read / written | +108197517 / +48393380 |
| WAL batches / transactions | +3008 / +26333 |
| group-commit batches / max transactions | +2527 / 62 |
| checkpoint successes / failures | +2 / +0 |
| checkpoint duration sum | +12.153140s |

Instrumented storage/publish deltas were:

| phase | count delta | duration delta | mean observed duration |
|---|---:|---:|---:|
| S3 stat | +8115 | +4.086534s | 503.578us |
| S3 GET | +5463 | +13.795822s | 2525.320us |
| immutable PUT | +3481 | +9.589692s | 2754.867us |
| head CAS | +3022 | +12.010849s | 3974.470us |
| durable publish | +3008 | +22.053977s | 7331.774us |

These cumulative counters overlap concurrent operations and are contributor
evidence only; they do not provide p95 causal attribution.

Durable-size verification succeeded at `435805047` bytes across `20964`
objects.

## Evidence and cleanup

Raw evidence is retained under the relative artifact directory
`target/v020-p0a-rwlock-runtime-diagnostic-4c8g-r39-20260829/`, including
`oltp-baseline.json`, `oltp-baseline.tsv`, `oltp-baseline.log`,
`metrics-saturated.prom`, `metrics-released.prom`,
`metrics-round-1-before.prom`, `metrics-round-1-after.prom`,
`resource-samples.tsv`, `resource-sampler-errors.log`,
`environment-pressure.log`, `node-resource-config.json`, the three
container-state JSON files, `durable-size.json`, `connection-257.log`,
`reconnect.log`, and `cleanup-check.txt`.

The cleanup check contained only its three section headers. After cleanup,
Docker had zero containers and zero volumes, and only the default `bridge`,
`host`, and `none` networks remained. No secrets or machine-local absolute
paths are recorded in this report.

## Comparison and next action

Compared with r38, r39 had lower TPS (`438.6632081838687` versus
`523.3632490161314`) but slightly lower p95 (`205232us` versus `208471us`),
crossing the p95 comparison line by only 208us. This is a one-round variance
observation, not causal or regression proof. The RwLock plus zero-delay
candidate remains unadmitted until the exact formal `3x600s` gate passes;
P0-A formal requalification remains blocked. The next action is to review the
variance and bottleneck evidence before selecting another focused candidate;
do not start formal directly. The intentionally excluded 1 TiB scenario
remains outside v0.2.
