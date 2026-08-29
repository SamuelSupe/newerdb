# H-014 orchestration and evidence policy

This workflow is currently `BLOCKED` on a clean OrbStack resource window. It
coordinates a measurement-first tail-latency optimization and must not be
treated as evidence that the current implementation is already optimized.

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
`NOT_ACCEPTED` or `BLOCKED` with the exact failed phase. The latest formal
gate is `BLOCKED`: r3 and r4 both returned script `NOT_ACCEPTED` while
unrelated graphdb containers overlapped the node OOM windows, so neither is a
clean product-capacity verdict. Formal r5 is `NOT_STARTED`; no formal-r5
result file exists.

## Environment and safety

All build/test/qualification/formal commands use OrbStack and a task-isolated
Rust 1.97.1 target/cache. Credentials, TLS material, node IDs, and object-store
roots remain injected and disposable. Preserve raw machine-readable samples,
the candidate revision, control revision, configuration hashes, and cleanup
output. The formal acceptance script's competition sentinel rejects a non-task
container using `>=1 GiB` memory or `>=100%` CPU. It was verified by a fast
preflight to name both large-memory and high-CPU competitors before build,
without starting or leaking NewerDB resources. Do not delete unrelated
buckets, volumes, or workspace changes.

The sentinel validation used this OrbStack command (the `1 GiB` available-
memory override was only used to reach the competition check):

```text
NEWERDB_SATURATION_MIN_AVAILABLE_GIB=1 \
scripts/acceptance/minio-saturation-smoke.sh --formal \
  --run-id h014-sentinel-cpu-memory-20260826b \
  --results target/h014-sentinel-cpu-memory-20260826b/sentinel.md \
  --artifact-dir target/h014-sentinel-cpu-memory-20260826b
```

It exited `1` in `initialization` before build or disposable resource
creation. The error named `graphdb-v120-fsync2ms-isolated-writer-20260825T164811Z`
at about `6.492 GiB` and multiple low-memory competitors above `100%` CPU,
including `dreamy_heisenberg`, `interesting_tu`, and `musing_cray`. The
run-id's containers, network, and volume were absent after cleanup. The
OrbStack syntax-only check also passed.

## Handoff

WP-001 owns the profile, candidate integration, focused verification, short
qualification, and gated formal handoff. `results/README.md` is the result
schema; it intentionally contains no claimed optimization result. The parent
workflow remains separate and must not be edited by this packet. The checkpoint
selective-clone fix and focused/full `newerdb-engine` checks passed in OrbStack,
but no clean formal evidence exists, so optimization and production-capacity
claims remain false.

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

## Formal r3 execution record

The third authorized formal attempt [`results/formal-r3.md`](results/formal-r3.md)
used the exact 10M-row × 256-connection × 64-active × three-round ×
600-second configuration with batch rows `1000`, a fresh OrbStack
`rust:1.97.1-bookworm` release build, and disposable MinIO. It was invoked as:

```text
NEWERDB_SATURATION_CLIENT_READ_TIMEOUT_SECS=3600 \
scripts/acceptance/minio-saturation-smoke.sh --formal \
  --run-id h014-formal-r3-20260825 \
  --results .workflow/newerdb-tail-latency-h014/results/formal-r3.md \
  --artifact-dir target/h014-formal-r3 \
  --cargo-home /tmp/newerdb-h014-formal-r2/cargo-home \
  --build-target /tmp/newerdb-h014-formal-r3/build-target
```

Readiness, all 256 held sessions, connection-257 rejection, and cleanup
completed. The baseline failed during preload at rows `[5377000,5378000)`
after `797.42s` with an unexpected EOF. The retained container state shows
`node: OOMKilled=true, ExitCode=137` and `baseline: OOMKilled=false,
ExitCode=101`; the daemon log contains no panic and only one retryable MinIO
connection-reset warning. No formal round, reconnect, or takeover was
reached. The unrelated `graphdb-v120-start-barrier-writer` joined after the
node started at approximately `2026-08-25T14:44:19Z` and reached about
`6.45 GiB` while overlapping the OOM window. R3 is therefore an
`environment-contaminated` script attempt with result `NOT_ACCEPTED`, not an
isolated product-capacity verdict; no retry or workload reduction was
performed. The 1 TiB scenario was not run by explicit user exclusion and is
not a blocker for this record. Raw artifacts are retained under
`target/h014-formal-r3`.

## Formal r4 execution record

The fourth formal attempt [`results/formal-r4.md`](results/formal-r4.md) used
the exact 10M-row × 256-connection × 64-active × three-round × 600-second
configuration with batch rows `1000`, OrbStack Docker, and the default 9 GiB
available-memory preflight. The preflight measured `9,707,688 KiB` available,
but the run was not isolated: `graphdb-wal-perf-writer` started at
`2026-08-25T15:32:43.924Z`, after the r4 node started at
`2026-08-25T15:21:20.592Z` and before its OOM finish at
`2026-08-25T15:36:00.344Z`; it reached about `7.08 GiB`.

Readiness, all 256 held sessions, connection-257 rejection, and cleanup
completed. The baseline failed during preload at rows `[6234000,6235000)`
after `877.27s`; the node state records `OOMKilled=true, ExitCode=137` and
the baseline `ExitCode=101`. No formal round, reconnect, takeover, or
latency/TPS threshold was measured. R4 is an `environment-contaminated`
script attempt with result `NOT_ACCEPTED`; the prior isolated-resource
product-capacity interpretation is withdrawn. The formal gate remains
`BLOCKED`, no retry or workload reduction was performed, and raw artifacts are
retained under `target/h014-formal-r4`.

## Current gate disposition

The external resource matrix remained active after r4, preventing the
required five-minute window with no non-task container using `>=1 GiB` memory
or `>=100%` CPU and with `MemAvailable >= 9 GiB`. Formal r5 was consequently
`NOT_STARTED`, and no `formal-r5.md` was created. The user explicitly
excluded the 1 TiB scenario; that scenario is not a blocker for this
disposition.
