# P0-A per-database runtime `RwLock` diagnostic — r38

## Result and release disposition

**Execution PASS.** The single non-formal diagnostic completed successfully: the
10,000,000-row preload, 256 held sessions, 257th-connection rejection, one
120-second workload round, fresh reconnect, durable-size capture, and cleanup
all completed with exit status 0.

**Diagnostic gate: `NOT_ACCEPTED / PERFORMANCE_FAILED`.** TPS passed the
comparison threshold (`523.3632490161314 >= 380.483`), but p95 missed the
diagnostic threshold (`208471us > 205440us`). The candidate is not admitted and
formal requalification remains blocked. This was not a formal `3x600s` gate;
no formal rerun, same-node restart, or 1 TiB run was started.

## Candidate and scope

r38 evaluates the per-database runtime lock change: `DatabaseRuntime` uses an
`Arc<RwLock<...>>`; read-only query, BEGIN, DML validation, and access paths use
shared reads, while checkpoint, restore, commit application, eviction, and DDL
use exclusive writes. The commit-worker empty-batch path releases its read
guard before taking the write guard. The current worktree also retains
`GROUP_COMMIT_DELAY=Duration::ZERO` and the native phase/resource
instrumentation. No production or script file was changed for this run.

The run used arm64/aarch64 perf8 with an 8-CPU, 14-GiB top cgroup and an exact
4-CPU/8-GiB NewerDB container. It was launched through the Mac
`caffeinate -dimsu` wrapper and OrbStack, with the fixed arm64 Rust/MinIO/MC
images, the read-only CA bundle, and independent Cargo/build caches. The
profile was exactly 10M rows, 256 connections, 64 active workers, and one
120-second round.

## Static and regression validation

Before the run, the disposable arm64 Rust 1.97.1 layer passed:

- `cargo fmt --all -- --check`;
- `cargo check --locked -p newerdb-storage -p newerdb-engine -p newerdbd`;
- strict clippy for all three packages, all targets, with `-D warnings`;
- `cargo test --locked -p newerdb-engine --test group_commit -- --nocapture`:
  5 passed, 0 failed;
- shard focused test `sst_block_cache_shard_enforces_lru_bound_and_rejects_oversize`:
  1 passed, 21 filtered;
- warm focused test `current_checkpoint_evicts_idle_baseline_and_reloads_from_block_cache`:
  1 passed, 36 filtered;
- complete `durable_recovery`: 37 passed, 0 failed, 0 ignored (17.72s).

## Workload result

| rows | connections | active | round | duration | operations | errors | TPS | p50 | p95 | p99 | read p50 | read p95 | read p99 | update p50 | update p95 | update p99 |
|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| 10000000 | 256 | 64 | 1 | 120119ms | 62866 | 0 | 523.3632490161314 | 88614us | 208471us | 354677us | 87079us | 142359us | 230798us | 93175us | 287320us | 373019us |

The workload contained 31,427 reads and 31,439 updates. Conflict retries,
unrecovered errors, and protocol errors were all zero. The 256-session
saturation boundary was held, the 257th authenticated connection was rejected,
and a fresh authenticated reconnect after release succeeded. Baseline exited
0 and was not OOM-killed.

## Preload and resource boundaries

The nearest valid native 26-column samples at the requested preload boundaries
were:

| boundary | queries | NewerDB RSS (KiB) | MinIO RSS (KiB) | top-cgroup available (KiB) | checkpoint in-progress/success/failure |
|---|---:|---:|---:|---:|---:|
| 1M | 1020 | 1269676 | 410244 | 12219800 | 0/1/0 |
| 5M | 5027 | 2125804 | 424520 | 11767256 | 0/9/0 |
| 8M | 8064 | 2171704 | 436984 | 11655036 | 1/15/0 |
| 10M | 10102 | 3267804 | 435724 | 10570496 | 1/19/0 |

There were 107 valid data rows in `resource-samples.tsv`; its header contained
26 columns and no malformed data rows. Peak NewerDB RSS was 3,875,740 KiB,
peak MinIO RSS was 454,816 KiB, and minimum top-cgroup available memory was
9,916,084 KiB. The sampler-error and environment-pressure logs were empty.
Final cgroup `memory.events` counters (`low`, `high`, `max`, `oom`,
`oom_kill`, `oom_group_kill`, and `sock_throttled`) were all zero.

Workload-adjacent samples showed coarse interval rates of 220.571, 746.857,
638.000, 526.143, 362.643, 606.286, 656.133, and 602.429 queries/second.
One interval included a checkpoint transition and another included a later
transition, but these coarse samples do not establish a causal latency or
throughput attribution.

## Phase and counter deltas

The round deltas from the before/after Prometheus captures were:

| metric | delta |
|---|---:|
| queries / commits | +62866 / +31439 |
| query errors | +0 |
| row-block cache hits / misses | +119958 / +3035 |
| object reads / writes / deletes | +5661 / +6935 / +0 |
| object bytes read / written | +110530821 / +50284200 |
| WAL batches / transactions | +3188 / +31432 |
| group-commit batches / max transactions | +2650 / 62 |
| checkpoint successes / failures | +2 / +0 |
| checkpoint duration | +15.792696s |

Instrumented phase deltas were:

| phase | count delta | duration delta | mean observed duration |
|---|---:|---:|---:|
| S3 stat | +8595 | +4.037793s | 469.767us |
| S3 GET | +5661 | +10.140998s | 1791.624us |
| immutable PUT | +3733 | +10.093246s | 2703.526us |
| head CAS | +3202 | +12.276651s | 3834.681us |
| durable publish | +3188 | +22.488797s | 7053.763us |

These counters overlap across operations and are contributor evidence only; they
do not prove that remote I/O or any individual phase caused the p95 result.

The durable prefix ended at `432579475` bytes across `21087` objects. The
durable-size status was successful.

## Evidence and cleanup

Raw evidence is retained under the relative artifact directory
`target/v020-p0a-rwlock-runtime-diagnostic-4c8g-r38-20260829/`, including:

- `oltp-baseline.json`, `oltp-baseline.tsv`, and `oltp-baseline.log`;
- `metrics-saturated.prom` and `metrics-released.prom`;
- `resource-samples.tsv`, `resource-sampler-errors.log`, and
  `environment-pressure.log`;
- `node-resource-config.json` and the three container-state JSON files;
- `durable-size.json`, `connection-257.log`, `reconnect.log`, and
  `cleanup-check.txt`.

After the run, Docker had zero containers and zero volumes; only the default
`bridge`, `host`, and `none` networks remained. The cleanup check contained no
residual run resources. No formal run or retry was started.

## Comparison and next action

Relative to r37, r38 measured higher TPS and lower p95 in this single
non-formal run, but the comparison is observational and does not establish
causality or a regression boundary. The p95 miss keeps the RwLock candidate
unadmitted and P0-A formal requalification blocked. The next action is a new,
focused candidate or bottleneck diagnosis followed by one non-formal
validation; do not proceed directly to formal. The intentionally excluded
1 TiB scenario remains outside v0.2.
