# 512 KiB SST block + point-lookup no-clone diagnostic — 4C8G arm64

## Result: DIAGNOSTIC_PASS_NOT_FORMAL

The preflight durable point-lookup checks and the requested one-round
10M-row diagnostic completed successfully. This is not v0.2 release evidence:
it has one 120-second round rather than the required three 600-second rounds.

## Preflight behavior check

The OrbStack arm64 container command below compiled `newerdb-engine` and ran
the durable-recovery tests matching the `point` filter. Because checkpoint
names also match that filter, 16 related tests ran: 16 passed, 0 failed, 21
filtered out.

```text
docker run --rm --platform linux/arm64 \
  -v "$PWD:/workspace" \
  -v /tmp/newerdb-v020/cargo-home:/cargo-home \
  -v /tmp/newerdb-v020/build-target:/build \
  -w /workspace \
  -e CARGO_HOME=/cargo-home -e CARGO_TARGET_DIR=/build \
  rust:1.97.1-bookworm \
  cargo test --locked -p newerdb-engine --test durable_recovery point -- --nocapture
```

The passing set includes lazy checkpoint point DML, cold point reads, block
cache reload, row Bloom pruning, and secondary-index L0 overlay behavior.

## Diagnostic command and scope

```text
NEWERDB_SATURATION_ROWS=10000000 NEWERDB_SATURATION_ROUNDS=1 \
NEWERDB_SATURATION_NODE_CPUS=4 NEWERDB_SATURATION_NODE_MEMORY=8g \
scripts/acceptance/minio-saturation-smoke.sh --duration-secs 120 \
  --run-id v020-sst-512k-noclone-diagnostic-4c8g-r3-20260827 \
  --results .workflow/newerdb-v0-2/results/sst-512k-noclone-diagnostic-4c8g-r3.md \
  --artifact-dir target/v020-sst-512k-noclone-diagnostic-4c8g-r3 \
  --cargo-home /tmp/newerdb-v020/cargo-home \
  --build-target /tmp/newerdb-v020/build-target
```

Contract exercised: arm64, exact 4 CPU/8 GiB NewerDB cgroup, 10,000,000
preloaded rows, 256 held connections, 64 active workers, one 120-second
round, MinIO backend, 257th-connection rejection, reconnect, and cleanup.
The daemon used `TARGET_SST_BLOCK_BYTES = 512 KiB` and the point-lookup
candidate that avoids deep-copying the whole lazy table/file list. The 512KiB
block-size candidate is rejected for formal performance; the no-clone point
lookup fix is retained for the 4MiB follow-up.

## Execution outcome

- Build and run: PASS in OrbStack; 10M-row preload completed in 2,218,963 ms.
- NewerDB readiness: PASS.
- Exact container resources: PASS (`NanoCpus=4000000000`, `Memory=8589934592`,
  `MemorySwap=8589934592`, read-only root filesystem).
- 256 connections held: PASS.
- 257th connection rejection: PASS; see `connection-257.log`.
- Workload: PASS; one 120-second round completed in 120,153 ms.
- Errors: 0 unrecovered errors, 0 protocol errors, 0 query errors, 0 conflict
  retries.
- Reconnect: PASS; fresh authenticated `SELECT 1` succeeded after release.
- OOM: false; captured node state has `OOMKilled=false` and `ExitCode=0`.
- Cleanup: PASS; no run-specific containers, network, or volume remained.

## Workload metrics

| rows | connections | active | round | duration | operations | TPS | p50 | p95 | p99 | read p95 | update p95 |
| ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| 10,000,000 | 256 | 64 | 1 | 120.153s | 13,216 | 109.992 | 124,050us | 3,704,617us | 5,865,336us | 1,901,603us | 4,222,047us |

Read operations: 6,603. Update operations: 6,613. Read p50/p99 were
119,399us/3,479,812us; update p50/p99 were 130,966us/6,675,237us.

## Cache and object-store delta

The following are round-1 before/after counter deltas, not lifetime totals:

| metric | before | after | workload delta |
| --- | ---: | ---: | ---: |
| SST block-cache hits | 17,957 | 34,754 | +16,797 |
| SST block-cache misses | 292 | 9,114 | +8,822 |
| block-cache hit ratio | — | — | 65.5646% |
| object reads | 39,002 | 50,683 | +11,681 |
| object read bytes | 1,141,194,697 | 1,429,171,990 | +287,977,293 bytes (274.633 MiB) |
| object writes | 51,325 | 55,090 | +3,765 |
| object write bytes | 1,200,663,054 | 1,345,435,421 | +144,772,367 bytes (138.019 MiB) |

The workload committed 6,613 transactions; object operations per commit were
2.3357 including reads, writes, and deletes.

## Comparison with existing runs

The 4MiB comparison is round 1 of `formal-arm64-4c8g-r1` (10M rows,
256/64, 600 seconds, before the 512KiB candidate). It is not duration-matched
to the two 120-second diagnostics. `sst-512k-diagnostic-4c8g-r2` is the same
one-round 512KiB run before the point-lookup no-clone fix.

| run | duration | TPS | p95 | p99 | read p95 | update p95 | object reads | object read bytes | cache misses | peak RSS |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| 4MiB baseline, formal r1 round 1 | 600.309s | 123.918 | 1,071,571us | 1,953,261us | 714,404us | 1,305,587us | 50,642 | 6,425,621,195 | +46,125 | 6,413,244 KiB |
| 512KiB r2, before no-clone | 120.386s | 19.080 | 6,764,269us | 22,193,554us | 3,639,231us | 12,701,194us | 4,269 | 131,069,617 | +1,443 | 5,285,712 KiB |
| 512KiB r3, no-clone candidate | 120.153s | 109.992 | 3,704,617us | 5,865,336us | 1,901,603us | 4,222,047us | 11,681 | 287,977,293 | +8,822 | 5,402,228 KiB |

Against the duration-matched 512KiB r2, the no-clone candidate raised TPS
5.7648× (+476.48%), reduced p95 by 45.23%, and reduced object operations per
commit from 7.2695 to 2.3357. It did not make this one-round diagnostic a
formal performance pass; the 4MiB comparison is a separate 600-second run.

## Resource and cleanup evidence

- Peak daemon RSS from 10-second kernel `VmRSS` samples: 5,402,228 KiB
  (5.152 GiB).
- Minimum sampled `MemAvailable`: 1,181,572 KiB (1.127 GiB).
- Environment isolation: insufficient for performance qualification. This
  non-formal smoke used neither the later 9 GiB available-memory preflight nor
  the continuous competing-container sentinel; an empty
  `environment-pressure.log` is therefore not proof of no host competition.
- `cleanup-check.txt` has empty run-specific container, network, and volume
  listings.

## Raw evidence

Raw evidence is under `target/v020-sst-512k-noclone-diagnostic-4c8g-r3/`:

- `oltp-baseline.json` and `oltp-baseline.tsv`: complete workload metrics.
- `metrics-round-1-before.prom` / `metrics-round-1-after.prom`: cache and
  object-store counters used above.
- `resource-samples.tsv`: RSS, CPU, and MemAvailable samples.
- `node-resource-config.json`: exact 4C8G cgroup contract.
- `node-container-state.json`, `baseline-container-state.json`,
  `minio-container-state.json`: state and OOM evidence.
- `connection-257.log` and `reconnect.log`: saturation/reconnect probes.
- `cleanup-check.txt`: cleanup verification.

This report is diagnostic evidence only and must not be promoted to the v0.2
formal 3×600-second release gate. The intentionally excluded 1 TiB scenario
is not part of this run or the v0.2 scope.
