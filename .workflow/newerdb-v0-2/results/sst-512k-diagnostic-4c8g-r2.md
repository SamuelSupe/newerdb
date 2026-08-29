# 512 KiB SST block diagnostic — 4C8G arm64

## Result: DIAGNOSTIC_PASS_NOT_FORMAL

The diagnostic completed its requested 10M-row, one-round workload. It is
intentionally not formal v0.2 release evidence: it ran one 120-second round,
not the required three 600-second rounds, and no release-gate decision is
derived from it.

## Command and scope

Exact command:

```text
NEWERDB_SATURATION_ROWS=10000000 NEWERDB_SATURATION_ROUNDS=1 \
NEWERDB_SATURATION_NODE_CPUS=4 NEWERDB_SATURATION_NODE_MEMORY=8g \
scripts/acceptance/minio-saturation-smoke.sh --duration-secs 120 \
  --run-id v020-sst-512k-diagnostic-4c8g-r2-20260827 \
  --results .workflow/newerdb-v0-2/results/sst-512k-diagnostic-4c8g-r2.md \
  --artifact-dir target/v020-sst-512k-diagnostic-4c8g-r2 \
  --cargo-home /tmp/newerdb-v020/cargo-home \
  --build-target /tmp/newerdb-v020/build-target
```

Contract exercised: arm64, exact 4 CPU/8 GiB NewerDB cgroup, 10,000,000
preloaded rows, 256 held connections, 64 active workers, one 120-second
round, MinIO backend, 257th-connection rejection, reconnect, and cleanup.
The daemon image used the current `TARGET_SST_BLOCK_BYTES = 512 KiB` build.

## Execution outcome

- Build and run: PASS in OrbStack; 10M-row preload completed in 2,116,531 ms.
- NewerDB readiness: PASS.
- Exact container resources: PASS (`NanoCpus=4000000000`, `Memory=8589934592`,
  `MemorySwap=8589934592`, read-only root filesystem).
- 256 connections held: PASS.
- 257th connection rejection: PASS; see `connection-257.log`.
- Workload: PASS; one 120-second round completed in 120,386 ms.
- Errors: 0 unrecovered errors, 0 protocol errors, 0 query errors, 0 conflict
  retries.
- Reconnect: PASS; fresh authenticated `SELECT 1` succeeded after release.
- OOM: false; daemon state captured before cleanup was running with exit code 0,
  and cleanup then removed the run-specific container.
- Cleanup: PASS; no run-specific containers, network, or volume remained.

## Workload metrics

| rows | connections | active | round | duration | operations | TPS | p50 | p95 | p99 | read p95 | update p95 |
| ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| 10,000,000 | 256 | 64 | 1 | 120.386s | 2,297 | 19.080 | 2,872,125us | 6,764,269us | 22,193,554us | 3,639,231us | 12,701,194us |

Read operations: 1,158. Update operations: 1,139. Read p50/p99 were
1,578,210us/12,841,055us; update p50/p99 were 3,967,374us/22,194,920us.

## Cache and object-store delta

Metrics are the round-1 before/after delta, not lifetime counters:

| metric | before | after | workload delta |
| --- | ---: | ---: | ---: |
| SST block-cache hits | 17,961 | 20,675 | +2,714 |
| SST block-cache misses | 293 | 1,736 | +1,443 |
| block-cache hit ratio | — | — | 65.2875% |
| object reads | 39,015 | 43,284 | +4,269 |
| object read bytes | 1,141,402,057 | 1,272,471,674 | +131,069,617 bytes (124.998 MiB) |
| object writes | 50,132 | 54,143 | +4,011 |
| object write bytes | 1,174,863,637 | 1,345,147,132 | +170,283,495 bytes (162.395 MiB) |

The workload committed 1,139 transactions; workload object operations per
commit were 7.2695 including reads, writes, and deletes. This result provides
the requested 512KiB diagnostic signal: point workload activity still caused
4,269 object reads and 131,069,617 object-read bytes in one 120-second round,
with 1,443 cache misses.

## Resource evidence

- Peak daemon RSS from 10-second kernel `VmRSS` samples: 5,285,712 KiB
  (5.041 GiB).
- Minimum sampled `MemAvailable`: 3,631,400 KiB (3.463 GiB).
- Captured node state: `OOMKilled=false`, `ExitCode=0`.
- No competing-container pressure was recorded.

## Evidence

Raw evidence is under `target/v020-sst-512k-diagnostic-4c8g-r2/`:

- `oltp-baseline.json` and `oltp-baseline.tsv`: complete workload metrics.
- `metrics-round-1-before.prom` / `metrics-round-1-after.prom`: cache and
  object-store counters used for the deltas above.
- `resource-samples.tsv`: RSS, CPU, and MemAvailable samples.
- `node-resource-config.json`: exact 4C8G cgroup contract.
- `node-container-state.json`, `baseline-container-state.json`,
  `minio-container-state.json`: container state and OOM evidence.
- `connection-257.log` and `reconnect.log`: saturation/reconnect probes.
- `cleanup-check.txt`: empty run-specific resource listings.

This report is diagnostic evidence only and must not be promoted to the v0.2
formal 3×600-second release gate. The intentionally excluded 1 TiB scenario
is not part of this run or the v0.2 scope.
