# P0-A phase-metrics diagnostic - r30

## Result

- Execution: PASS for the configured workload. The inner one-round OLTP baseline exited 0 after completing the 10M-row preload and the 120-second round.
- Harness finalization: FAIL after the baseline had succeeded. The acceptance wrapper exited 1 at its post-baseline BASELINE_STATUS read with an unbound-variable error, before writing release metrics, durable-size evidence, or the reconnect result. This is an evidence-collection defect, not a product failure.
- Diagnostic gate: NOT_ACCEPTED / PERFORMANCE_FAILED. The observed one-round result missed the comparison thresholds, but this run is non-formal and does not close release admission.
- Run ID: v020-p0a-phase-metrics-diagnostic-4c8g-r30-20260829
- Finished: 2026-08-29T08:36:04Z

## Scope and environment

- Host execution used the required Mac caffeinate -dimsu orb -m newerdb-v020-perf8 wrapper.
- Preflight passed on arm64/aarch64: top cgroup cpu.max=800000 100000 (8 CPUs), memory.max=15032385536 bytes (14 GiB), Docker had 0 containers and 0 volumes, and only bridge, host, and none networks. The CA bundle and independent Cargo/build caches were available, and the fixed arm64 Rust, MinIO, and MC images were present.
- NewerDB used the exact 4 CPU / 8 GiB container contract and read-only root filesystem. Evidence: target/v020-p0a-phase-metrics-diagnostic-4c8g-r30-20260829/node-resource-config.json.
- Workload contract: 10,000,000 preload rows, 256 SQL connections, 64 active workers, one 120-second round, and MinIO S3 durability. No retry, formal run, process restart, or 1 TiB scenario was performed.

## Workload evidence

- Release build passed. Preload reached 10,000,000 rows in 1,354,977 ms.
- All 256 sessions were held. The 257th authenticated connection was rejected with a non-zero client result; evidence: target/v020-p0a-phase-metrics-diagnostic-4c8g-r30-20260829/connection-257.log.
- The baseline completed one 120,084 ms round with 44,796 operations: 22,392 reads and 22,404 updates. Errors, unrecovered errors, conflict retries, and protocol errors were all 0. Evidence: target/v020-p0a-phase-metrics-diagnostic-4c8g-r30-20260829/oltp-baseline.json and target/v020-p0a-phase-metrics-diagnostic-4c8g-r30-20260829/oltp-baseline.tsv.
- Observed TPS was 373.037133800545, p50 89,160 us, p95 245,514 us, and p99 2,899,689 us. The comparison thresholds are TPS >=380.483 and p95 <=205,440 us, so the one-round observation missed both.
- The wrapper failure is captured in target/v020-p0a-phase-metrics-diagnostic-4c8g-r30-20260829/harness-finalization.txt. Because it happened before finalization, metrics-released.prom, durable-size.json, and a post-release reconnect artifact were not produced.

## Exact before/after phase counters

The round snapshots are the exact workload delta. Durations are cumulative counter seconds; mean time is cumulative duration divided by request count, not a per-transaction critical-path measurement.

| operation | before count / seconds | after count / seconds | workload delta | mean |
|---|---:|---:|---:|---:|
| S3 stat | 30,023 / 20.432628 | 36,000 / 23.446523 | 5,977 / 3.013895 s | 504.249 us |
| S3 GET | 14,844 / 5.599486 | 19,794 / 17.182922 | 4,950 / 11.583436 s | 2,340.088 us |
| immutable PUT | 17,317 / 95.912395 | 19,862 / 102.967019 | 2,545 / 7.054624 s | 2,771.954 us |
| head CAS | 10,161 / 45.202274 | 12,253 / 53.306148 | 2,092 / 8.103874 s | 3,873.745 us |
| durable publish | 10,000 / 97.715143 | 12,078 / 112.890752 | 2,078 / 15.175609 s | 7,302.988 us |

The workload delta was 44,796 queries and 22,404 commits. Durable publish increased by 2,078, equal to the WAL-batch increase, or 10.7825 commits per publish. Its cumulative timer was 15.175609 s: 12.637% of the 120.084 s wall interval and 677.362 us per commit when divided by all commits. These counters show material remote-publish work, but counters overlap across concurrent operations and do not prove the p95 cause.

## Checkpoint and adjacent-sample timeline

The read-only corrected observer file target/v020-p0a-phase-metrics-diagnostic-4c8g-r30-20260829/resource-samples-corrected2.tsv contains 92 valid data rows with the 26-column schema, including storage and durable-publish counters. It captured nine adjacent 12-second workload intervals with query rates:

24.667, 24.417, 80.083, 751.000, 656.667, 489.583, 421.583, 404.750, and 750.833 q/s.

The exact baseline TPS over 120.084 s was 373.037. The corrected observer covers 108 s of that interval, so its interval average is not a replacement for baseline TPS. The first three observed intervals were slow, followed by higher rates; this suggests a shorter warm-up tail than r29, but is not causal proof.

One sampled checkpoint transition changed checkpoint_in_progress 0 to 1 and then 1 to 0. Success increased 21 to 22 and failure stayed 0. The interval before completion was 404.750 q/s; the interval completing it was 750.833 q/s. No throughput drop coincided with this sampled window. Sampling is coarse and cannot rule out an effect on individual latency.

The corrected observer started at 2026-08-29T08:17:31Z around mid-preload and had a gap from 08:19:07Z to 08:33:05Z. Its sampled peak NewerDB RSS was 3,679,224 KiB, peak MinIO RSS 457,272 KiB, and minimum top-cgroup available memory 10,140,444 KiB.

## Sampling limitation

The native target/v020-p0a-phase-metrics-diagnostic-4c8g-r30-20260829/resource-samples.tsv retains its header and malformed early rows. The new parser supplied 26 format placeholders but only 21 values, producing awk: run time error: not enough arguments passed to printf; those rows have 48 fields and are excluded from calculations.

The corrected observer was started read-only after the native sampler stopped. It did not start or alter the workload. Its source, 92-row coverage, and gap are explicitly recorded so it is not mistaken for native continuous-sampler output. The observer error file target/v020-p0a-phase-metrics-diagnostic-4c8g-r30-20260829/manual-resource-sampler-errors.log is empty.

## Resource, isolation, and cleanup

- Pre-cleanup state files record NewerDB and MinIO running with OOMKilled=false, and the baseline exited 0: target/v020-p0a-phase-metrics-diagnostic-4c8g-r30-20260829/node-container-state.json, minio-container-state.json, and baseline-container-state.json.
- Final top-cgroup memory.events had low=0, high=0, max=0, oom=0, oom_kill=0, and oom_group_kill=0. environment-pressure.log and resource-sampler-errors.log are empty.
- target/v020-p0a-phase-metrics-diagnostic-4c8g-r30-20260829/cleanup-check.txt has no run container, network, or volume entries. A final VM check found docker ps -a=0, volumes=0, and only bridge, host, and none networks.

## Interpretation and boundary

r29 showed a long low-throughput warm-up followed by a burst. r30's valid adjacent samples show the low-throughput period ending earlier, while exact one-round p95 remained 245,514 us and TPS remained below the comparison threshold. The phase counters show S3 GET, immutable PUT, head CAS, and durable publish mean cumulative timers of 2.340 ms, 2.772 ms, 3.874 ms, and 7.303 ms respectively. They support remote I/O as a measurable contributor, but neither this run nor the checkpoint sample identifies a single root cause. The next optimization should retain phase attribution and separately measure cold block restore/cache and commit-queue waits.

This was only a non-formal diagnostic. It does not close the 10M x 256 x 64 x 3 x 600s release gate, does not provide same-node restart evidence, and does not change the explicit v0.2 exclusion of the 1 TiB scenario.

## Raw evidence

- target/v020-p0a-phase-metrics-diagnostic-4c8g-r30-20260829/oltp-baseline.json
- target/v020-p0a-phase-metrics-diagnostic-4c8g-r30-20260829/oltp-baseline.tsv
- target/v020-p0a-phase-metrics-diagnostic-4c8g-r30-20260829/metrics-round-1-before.prom
- target/v020-p0a-phase-metrics-diagnostic-4c8g-r30-20260829/metrics-round-1-after.prom
- target/v020-p0a-phase-metrics-diagnostic-4c8g-r30-20260829/resource-samples.tsv (native sampler malformed rows retained)
- target/v020-p0a-phase-metrics-diagnostic-4c8g-r30-20260829/resource-samples-corrected2.tsv (read-only corrected observer)
- target/v020-p0a-phase-metrics-diagnostic-4c8g-r30-20260829/daemon.log
- target/v020-p0a-phase-metrics-diagnostic-4c8g-r30-20260829/oltp-baseline.log
- target/v020-p0a-phase-metrics-diagnostic-4c8g-r30-20260829/cleanup-check.txt
