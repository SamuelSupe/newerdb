# P0-A lease precheck diagnostic — r40

## Result and disposition

**Execution PASS.** The single authorized non-formal run completed the exact
10,000,000-row preload, held 256 authenticated sessions, rejected the 257th
connection, completed one 120-second workload round, released the sessions,
reconnected successfully, captured durable size, and cleaned the run
resources. The runner and baseline exited with status 0.

**Diagnostic gate: `NOT_ACCEPTED / PERFORMANCE_FAILED`.** The run measured
`328.30786944835893` TPS, below the `380.483` comparison threshold, and
`551047us` overall p95, above the `205440us` threshold. Update p95 was
`1388952us`. The candidate was not admitted and was reverted after the run;
the shared worktree now retains the original lease-validation path. This was
not the formal `3x600s` gate. No formal run or retry was started.

## Candidate, safety boundary, and environment

r40 tested one focused change in `commit_transactions_at`: the pre-publication
`validate_lease(lease, now_ms)` call was temporarily reduced to
`prepare_commit_lease(lease, now_ms)`. This removed the precheck's remote lease
ETag stat while retaining local expiry validation and the token/body validation
performed when the cached lease changes. The existing `publish_batch_at`
authoritative `storage.assert_etag` remained in place, running in parallel with
immutable WAL publication and completing before the head CAS. No WAL ordering,
head CAS, snapshot, MVCC, or recovery boundary was changed. Because this run
missed both diagnostic thresholds and provided no acceptance evidence, the
candidate was reverted to `validate_lease` after collection; the revert is not
a claim of a correctness failure.

The run used the required Mac `caffeinate -dimsu` wrapper around OrbStack VM
`newerdb-v020-perf8`: arm64/aarch64, top cgroup `cpu.max=800000 100000` (8
CPUs), `memory.max=15032385536` bytes (14 GiB), exact NewerDB `4 CPU/8 GiB`,
MinIO durability, read-only CA bundle, and independent Cargo/build caches.
The profile was exactly 10M rows, 256 connections, 64 active workers, and one
120-second round.

Before the run, the disposable arm64 Rust 1.97.1 layer passed:

- `cargo fmt --all -- --check`;
- `cargo check --locked -p newerdb-storage -p newerdb-engine -p newerdbd`;
- strict clippy for all three packages, all targets, with `-D warnings`;
- full storage tests: 21 unit, 6 fault-injection, 1 GC, and 0 doc tests;
- `group_commit`: 5 passed;
- `mvcc_retention`: 7 passed;
- complete `durable_recovery`: 37 passed, 0 failed.

After the r40 candidate was reverted, the required disposable-layer
`cargo fmt`, three-package `cargo check`, and strict three-package clippy
checks also passed. No long test or workload was rerun after the revert.

### OLTP result

| rows | connections | active | round | duration | operations | errors | TPS | p50 | p95 | p99 | read p50 | read p95 | read p99 | update p50 | update p95 | update p99 |
|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| 10000000 | 256 | 64 | 1 | 120s | 39421 | 0 | 328.30786944835893 | 87904us | 551047us | 2395287us | 86176us | 261339us | 1438553us | 96245us | 1388952us | 2767155us |

### Durable/object-store and transaction counters

| round | query errors | commits | WAL batches | WAL transactions | tx/WAL batch | object reads | object writes | object deletes | object operations/commit |
|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| 1 | 0.0 | 19713.0 | 2153.0 | 19713.0 | 9.156061309800279 | 5301.0 | 4695.0 | 0.0 | 0.5070765484705524 |

## Preload, native samples, and resource evidence

The baseline log reached all requested row boundaries. The nearest valid native
26-column samples were:

| boundary | queries | NewerDB RSS (KiB) | MinIO RSS (KiB) | top-cgroup available (KiB) | checkpoint in-progress/success/failure |
|---|---:|---:|---:|---:|---:|
| 1M | 1024 | 1289400 | 407644 | 12584768 | 0/1/0 |
| 5M | 5023 | 2143696 | 427032 | 11657360 | 0/9/0 |
| 8M | 7985 | 2295932 | 436364 | 11517188 | 0/15/0 |
| 10M/workload transition | 10005 | 3582376 | 440656 | 10207500 | 0/18/0 |

There were 104 valid data rows in `resource-samples.tsv`; its header had all
26 native columns and no malformed rows. Peak NewerDB RSS was `3864036 KiB`,
peak MinIO RSS was `485796 KiB`, and minimum top-cgroup available memory was
`9894672 KiB`. The resource-sampler and environment-pressure logs were empty.
The baseline exited with code 0 and `OOMKilled=false`; final cgroup
`memory.events` values for `low`, `high`, `max`, `oom`, `oom_kill`,
`oom_group_kill`, and `sock_throttled` were all zero.

All 256 sessions were held while the 257th authenticated protocol connection
was rejected with the expected non-zero client result. After release, a fresh
authenticated connection succeeded and the active gauge reached zero.

### Last sampled container snapshot

```text
newerdb-saturation-node-v020-p0a-lease-precheck-diagnostic-4c8g-r40-20260829	29.28%	653.6MiB / 8GiB	7.98%
newerdb-saturation-minio-v020-p0a-lease-precheck-diagnostic-4c8g-r40-20260829	4.26%	316MiB / 15.66GiB	1.97%
```
## Phase deltas and raw evidence

The round deltas from `metrics-round-1-before.prom` to
`metrics-round-1-after.prom` were:

| counter | workload delta |
|---|---:|
| queries / commits | +39421 / +19713 |
| query errors | +0 |
| row-block cache hits / misses | +74322 / +2774 |
| object reads / writes / deletes | +5301 / +4695 / +0 |
| object bytes read / written | +101758868 / +45238346 |
| WAL batches / transactions | +2153 / +19713 |
| group-commit batches / max transactions | +1779 / 62 |
| checkpoint successes / failures | +2 / +0 |
| checkpoint duration | +9.237674s |

The instrumented storage and publish deltas were:

| phase | count delta | duration delta | mean observed duration |
|---|---:|---:|---:|
| S3 stat | +4358 | +1.921320s | 440.83us |
| S3 GET | +5301 | +15.911730s | 3001.08us |
| immutable PUT | +2528 | +6.964943s | 2755.91us |
| head CAS | +2167 | +7.682145s | 3545.43us |
| durable publish | +2153 | +13.739638s | 6383.76us |

These cumulative counters overlap concurrent operations and are contributor
evidence only; they do not prove that lease validation, remote I/O, or any
individual phase caused the p95 result.

Durable-size verification succeeded at `439882163` bytes across `20164`
objects.

- Baseline JSON: `target/v020-p0a-lease-precheck-diagnostic-4c8g-r40-20260829/oltp-baseline.json`
- Baseline TSV: `target/v020-p0a-lease-precheck-diagnostic-4c8g-r40-20260829/oltp-baseline.tsv`
- Baseline log: `target/v020-p0a-lease-precheck-diagnostic-4c8g-r40-20260829/oltp-baseline.log`
- Saturation metrics: `target/v020-p0a-lease-precheck-diagnostic-4c8g-r40-20260829/metrics-saturated.prom`
- Release metrics: `target/v020-p0a-lease-precheck-diagnostic-4c8g-r40-20260829/metrics-released.prom`
- CPU/memory sample: `target/v020-p0a-lease-precheck-diagnostic-4c8g-r40-20260829/docker-stats-saturated.tsv`
- NewerDB cgroup contract: `target/v020-p0a-lease-precheck-diagnostic-4c8g-r40-20260829/node-resource-config.json`
- Continuous resource samples: `target/v020-p0a-lease-precheck-diagnostic-4c8g-r40-20260829/resource-samples.tsv`
- Resource-sampler diagnostics: `target/v020-p0a-lease-precheck-diagnostic-4c8g-r40-20260829/resource-sampler-errors.log`
- Competing-container evidence: `target/v020-p0a-lease-precheck-diagnostic-4c8g-r40-20260829/environment-pressure.log`
- Daemon container state: `target/v020-p0a-lease-precheck-diagnostic-4c8g-r40-20260829/node-container-state.json`
- Baseline container state: `target/v020-p0a-lease-precheck-diagnostic-4c8g-r40-20260829/baseline-container-state.json`
- MinIO container state: `target/v020-p0a-lease-precheck-diagnostic-4c8g-r40-20260829/minio-container-state.json`
- Durable-size evidence: `target/v020-p0a-lease-precheck-diagnostic-4c8g-r40-20260829/durable-size.json`
- 257th connection diagnostic: `target/v020-p0a-lease-precheck-diagnostic-4c8g-r40-20260829/connection-257.log`
- Post-release reconnect diagnostic: `target/v020-p0a-lease-precheck-diagnostic-4c8g-r40-20260829/reconnect.log`
- Cleanup check: `target/v020-p0a-lease-precheck-diagnostic-4c8g-r40-20260829/cleanup-check.txt`

## Comparison, rollback, and next action

Compared with r39 (`438.6632081838687` TPS / `205232us` p95), r40 measured
lower TPS and materially higher p95. The comparison is observational and does
not establish causality, but r40 supplies no basis to retain the lease-precheck
candidate; it has been reverted to `validate_lease`. R39 remains the latest
single-round comparison pass, but the r38/r39 variance means it is not a
reproducible exit and does not authorize formal requalification. P0-A formal
remains blocked; the next action is a new focused diagnosis/candidate, not a
direct formal run. This diagnostic is not the formal 3×600s gate, and the
intentionally excluded 1 TiB scenario remains outside v0.2.
