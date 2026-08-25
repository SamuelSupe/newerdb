# H-014 orchestration and evidence policy

This workflow is `in_progress`. It coordinates a measurement-first tail-
latency optimization and must not be treated as evidence that the current
implementation is already optimized.

## Authority and invariants

The control baseline is the recorded formal OrbStack MinIO run:

- 10M verified rows;
- 256 held/authenticated connections and 64 active workers;
- three consecutive 600-second rounds;
- median TPS `400.508` and median p95 `256.8 ms`;
- zero unrecovered/protocol errors.

The optimization must preserve single-active fencing, object-store durability,
WAL-before-head publication, SQL/MVCC semantics, cancellation, bounded query
memory, spill cleanup, and the 256-connection limit. Connection 257 must remain
rejected. A lower error count achieved by dropping work or hiding failures is
not an optimization.

## Ordered work lanes

Work proceeds through one ordered analysis lane:

```text
baseline/control
      |
      v
commit queue/WAL/head-CAS profile
      |
      v
object-store operation/retry/CAS profile
      |
      v
query/index/cache/spill/protocol profile
      |
      v
minimal candidate change + focused correctness gates
      |
      v
paired short qualification ---- fail/inconclusive --> stop
      |
      pass
      v
formal 10M x 256 x 64 x 3 x 600 gate
```

The first profile must separate queue wait, transaction validation, WAL
encoding/upload, head CAS, and client response time. The second must report
object-operation latency/bytes, retry and backoff time, concurrency, lease
safety margin, and checkpoint/compaction overlap. The third must separate
query planning/access path, row/index SST and cache work, MVCC, joins/grouping/
windows, spill, row encoding, and protocol batch delivery. Use monotonic
timestamps and the same measurement boundaries for control and candidate.

## Qualification policy

Use a paired control and candidate in the same OrbStack environment. The
short run may use the existing 100k-row/256-session/64-active/60-second
qualification or another predeclared reduced workload. It must retain the
connection rejection, cleanup/reconnect, and zero-error checks. Compare median
p95 and median TPS over the predeclared repetitions; a directional p95 gain
and no more than 5% TPS loss are required before a formal run is authorized.

The short run is not a replacement for the formal gate and must not be called
production evidence. If the short result is noisy, resource-limited, or lacks
paired control data, record `INCONCLUSIVE` and stop.

## Formal gate policy

Only a passing short qualification unlocks the formal test. The formal result
must reach median p95 `<=205.44 ms` (at least 20% below `256.8 ms`) and median
TPS `>=380.483` (no more than 5% below `400.508`), with zero unrecovered/
protocol errors and the 256/257 connection boundary intact. Record every round,
not only the median: p50/p95/p99, TPS, operations/bytes, WAL batches, object
latency, CPU/RSS, durable bytes, active-session gauge, reconnect, and cleanup.

The formal run is `PASS` only when every condition is met. Otherwise it is
`NOT_ACCEPTED` or `BLOCKED` with the exact failed phase. No result in this new
workflow currently establishes a pass.

## Environment and safety

All build/test/qualification/formal commands use OrbStack and a task-isolated
Rust 1.97.1 target/cache. Credentials, TLS material, node IDs, and object-store
roots remain injected and disposable. Preserve raw machine-readable samples,
the candidate revision, control revision, configuration hashes, and cleanup
output. Do not delete unrelated buckets, volumes, or workspace changes.

## Handoff

WP-001 owns the profile, candidate integration, focused verification, short
qualification, and gated formal handoff. `results/README.md` is the result
schema; it intentionally contains no claimed optimization result. The parent
workflow remains separate and must not be edited by this packet.

## Formal r1 execution record

The authorized formal attempt [`results/formal-r1.md`](results/formal-r1.md)
used the exact 10M-row × 256-connection × 64-active × three-round × 600-second
configuration with batch rows `1000`, a fresh OrbStack release build, and a
real disposable MinIO backend. The connection-257 rejection and read-only
rootfs checks passed, but the baseline failed during preload after `753.64s`
with a protocol `unexpected end of file`. No formal round completed, release
reconnect was not reached, and the result is `NOT_ACCEPTED`; raw artifacts are
retained under `target/h014-formal-r1`.

## Formal r2 execution record

The second authorized formal attempt [`results/formal-r2.md`](results/formal-r2.md)
again used the exact 10M-row × 256-connection × 64-active × three-round ×
600-second configuration with batch rows `1000`, a fresh OrbStack
`rust:1.97.1-bookworm` release build, and disposable MinIO. The syntax-only
acceptance check passed; the run explicitly used
`client_read_timeout_seconds=3600` and daemon `RUST_LOG=warn`. Readiness, all
256 held sessions, connection-257 rejection, and the read-only-rootfs check
passed. The OLTP baseline then failed during preload after `1193.30s` with a
protocol `unexpected end of file`, before any formal round. Release/reconnect
and takeover were not reached; the result is `NOT_ACCEPTED`, no retry or
workload reduction was performed, and raw artifacts are retained under
`target/h014-formal-r2`.
