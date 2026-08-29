# 4MiB SST block + point-lookup no-clone diagnostic — 4C8G arm64 (r4)

## Result: NOT_ACCEPTED / ENVIRONMENT_INTERRUPTED

The focused durable point-lookup preflight passed, and the requested 10M-row
diagnostic reached 4,237,000 preloaded rows. The run crossed two macOS
Maintenance Sleep intervals and resumed from Deep Idle at the exact wall-clock
second at which the baseline timed out and the daemon lost its lease. No OLTP
round completed, so this run supplies no TPS or latency result and is not v0.2
release evidence.

The sleep/wake interruption invalidates attribution: the preload timeout and
lease/fencing messages cannot be classified as a product defect or a clean
workload result. This run is not accepted for performance or stability claims.

## Preflight behavior check

The OrbStack arm64 container command compiled `newerdb-engine` and ran the
durable-recovery tests matching the `point` filter. Because checkpoint names
also match that filter, 16 related tests ran: 16 passed, 0 failed, 21
filtered out, finished in 3.89s.

The passing set includes lazy checkpoint point DML, cold point reads, block
cache reload, row Bloom pruning, and secondary-index L0 overlay behavior.

## Diagnostic command and scope

```text
NEWERDB_SATURATION_ROWS=10000000 NEWERDB_SATURATION_ROUNDS=1 \
NEWERDB_SATURATION_NODE_CPUS=4 NEWERDB_SATURATION_NODE_MEMORY=8g \
scripts/acceptance/minio-saturation-smoke.sh --duration-secs 120 \
  --run-id v020-sst-4m-noclone-diagnostic-4c8g-r4-20260827 \
  --results .workflow/newerdb-v0-2/results/sst-4m-noclone-diagnostic-4c8g-r4.md \
  --artifact-dir target/v020-sst-4m-noclone-diagnostic-4c8g-r4 \
  --cargo-home "$CARGO_HOME" \
  --build-target "$BUILD_TARGET"
```

Contract requested: arm64, exact 4 CPU/8 GiB NewerDB cgroup, 10,000,000
preloaded rows, 256 held connections, 64 active workers, one 120-second
round, and MinIO. The daemon used `TARGET_SST_BLOCK_BYTES = 4 MiB` and the
point-lookup candidate that avoids deep-copying the whole lazy table/file list.
The 512KiB block-size candidate remains rejected for formal performance; the
no-clone point-lookup fix is retained for this 4MiB follow-up.

## Execution outcome

- Build: PASS in OrbStack; release artifacts compiled successfully.
- OrbStack preflight: PASS; server `29.4.0`, arm64, 18 host CPUs, 16 GiB configured memory.
- Available-memory preflight: PASS; sampled `MemAvailable` was 9,621,872 KiB (about 9.18 GiB), above the 9 GiB requirement.
- Competing-container preflight/sentinel: PASS; no run termination from `environment-pressure.log` (the file is empty).
- NewerDB readiness: PASS.
- Exact container resources: PASS (`NanoCpus=4000000000`, `Memory=8589934592`, `MemorySwap=8589934592`, read-only root filesystem).
- 256 connections held: PASS.
- 257th connection rejection: PASS; `connection-257.log` records the expected protocol handshake rejection.
- Preload: interrupted at rows `[4237000,4238000)`; after wake, the benchmark reported `preload benchmark rows timed out` / `deadline has elapsed` at 656.54s of its active timer.
- OLTP workload: NOT STARTED; no round metrics were produced.
- Reconnect and post-baseline recovery: NOT RUN because the baseline failed before release.
- Baseline container: exit 101, `OOMKilled=false`.
- NewerDB and MinIO: no OOM was recorded; the harness cleanup check is empty.

The daemon log records lease-renewal/fencing warnings at
`2026-08-27T12:20:38Z`. The host power log records the corresponding
interruption in local time:

```text
2026-08-27 20:19:06 +0800 Sleep  Entering Sleep state due to 'Maintenance Sleep'
2026-08-27 20:19:54 +0800 Sleep  Entering Sleep state due to 'Maintenance Sleep'
2026-08-27 20:20:38 +0800 Wake   Wake from Deep Idle
```

The final wake timestamp is the same instant as the baseline timeout and lease
expiry (`2026-08-27T12:20:38Z`). Therefore the observed timeout is environment
interruption evidence, not a product-performance verdict.

The resource sampler independently shows the same interruption: sample gaps
occurred from 19:53:39 to 20:09:57 and from 20:10:11 to 20:18:26 local time.
These gaps align with the preceding Clamshell Sleep/DarkWake and the two
Maintenance Sleep intervals, so the r4 preload result is not attributable to
the daemon or the benchmark alone.

## Partial resource evidence (not qualification evidence)

The sampler captured 42 samples before the failed baseline was cleaned up:

| metric | value |
| --- | ---: |
| rows reached | 4,237,000 / 10,000,000 |
| peak daemon RSS | 2,252,992 KiB (2.149 GiB) |
| minimum sampled `MemAvailable` | 6,846,724 KiB (6.530 GiB) |
| node OOM | false |
| environment-pressure log | empty |

The captured pre-workload saturation metrics show readiness `1`, 256 active
connections, and zero query errors at the connection-limit probe. They are
not OLTP round metrics and must not be interpreted as throughput evidence.

## Comparison with existing diagnostics

The 4MiB comparison baseline is round 1 of `formal-arm64-4c8g-r1` (10M rows,
256/64, 600 seconds, before the no-clone change). The 512KiB comparison is
`sst-512k-noclone-diagnostic-4c8g-r3`, a one-round 120-second diagnostic.

| run | preload/workload outcome | TPS | p95 |
| --- | --- | ---: | ---: |
| 4MiB baseline, formal r1 round 1 | completed workload | 123.918 | 1,071,571us |
| 512KiB r3, no-clone candidate | completed one round | 109.992 | 3,704,617us |
| 4MiB r4, no-clone candidate | stopped at 4.237M-row preload | unavailable | unavailable |

The r4 result cannot establish a performance comparison. The focused durable
behavior tests pass, but the host sleep/wake interruption invalidates the
10M-row preload outcome; no product regression or improvement can be inferred.

## Raw evidence

Raw evidence is under `target/v020-sst-4m-noclone-diagnostic-4c8g-r4/`:

- `oltp-baseline.log`: exact preload progress and timeout stack.
- `build.log`: release build output.
- `node-resource-config.json`: exact 4C8G cgroup contract.
- `node-container-state.json`, `baseline-container-state.json`,
  `minio-container-state.json`: state, exit, and OOM evidence.
- `resource-samples.tsv`: RSS, CPU, and available-memory samples.
- `metrics-saturated.prom`: readiness and 256-connection probe metrics.
- `connection-257.log`: connection-limit rejection evidence.
- `environment-pressure.log`: empty; the run was interrupted by host sleep, not by the competing-container sentinel.
- Host power evidence: `pmset -g log` recorded the sleep/wake sequence quoted above.
- `cleanup-check.txt`: empty run-specific container, network, and volume listings.

This report is not accepted diagnostic evidence and must not be promoted to the
v0.2 formal 3x600-second release gate. The intentionally excluded 1 TiB
scenario is not part of this run or the v0.2 scope.
