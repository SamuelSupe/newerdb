# H-014 result schema

No optimization result is claimed yet. This directory is reserved for raw and
human-readable evidence produced after the short qualification and, only if
authorized, the formal long run.

## Required metadata

- date/time and OrbStack image/toolchain;
- control and candidate revisions;
- exact workspace, Cargo target/cache isolation, configuration hashes, and
  object-store backend/root (credentials redacted);
- dataset cardinality, connection count, active-worker count, duration,
  warm-up, repetitions, client mix, and seed;
- code/config changes and the measured hot-path hypothesis.

## Required measurements

Capture separate control/candidate values for:

- p50, p95, and p99 latency plus median and per-round values;
- TPS, completed operations, unrecovered errors, and protocol errors;
- active-session gauge, 256-connection success, connection 257 rejection,
  reconnect, and cleanup;
- commit queue wait, validation, WAL encode/upload, database-head CAS, and
  response completion;
- object-operation count/latency/bytes, retries/backoff, ETag/CAS waits, and
  checkpoint/compaction overlap;
- query access path, SST/index/cache hits/misses, MVCC, join/group/window,
  spill, serialization, and protocol batch timing; and
- CPU, RSS, durable bytes, WAL batch counts, and resource limits.

## Decision record

Use one of these explicit statuses:

- `NOT_STARTED`: no qualifying run yet;
- `INCONCLUSIVE`: missing paired control, noisy data, or incomplete evidence;
- `BLOCKED`: short qualification did not authorize the formal run, or a
  required environment gate was unavailable;
- `NOT_ACCEPTED`: formal run completed but one or more thresholds failed; or
- `PASS`: formal median p95 is `<=205.44 ms`, median TPS is `>=380.483`, every
  round has zero unrecovered/protocol errors, and the 256/257 connection
  boundary plus cleanup/reconnect checks pass.

The formal thresholds are compared with the recorded baseline median p95
`256.8 ms` and median TPS `400.508`; a short qualification is directional and
cannot itself produce `PASS`.

## Evidence index

- [`short-qualification-r1.md`](short-qualification-r1.md): 1M-row reference smoke.
- [`short-qualification-r2.md`](short-qualification-r2.md): 1M-row candidate smoke, not accepted on directional performance.
- [`short-qualification-r3.md`](short-qualification-r3.md): 1M-row directional short qualification pass; formal p95 still unverified.
- [`formal-r1.md`](formal-r1.md): formal 10M-row attempt, `NOT_ACCEPTED` during preload with protocol unexpected EOF; no formal round completed.
- [`formal-r2.md`](formal-r2.md): formal 10M-row attempt, `NOT_ACCEPTED` during preload with protocol unexpected EOF after 1193.30s; no formal round completed.
- [`formal-r3.md`](formal-r3.md): formal 10M-row attempt, script `NOT_ACCEPTED` during preload after 5.377M rows; the node was OOM-killed (`ExitCode=137`) while an unrelated graphdb writer consumed about 6.45 GiB, so the attempt is `environment-contaminated` and is not an isolated product-capacity verdict.
- [`formal-r4.md`](formal-r4.md): formal 10M-row attempt, script `NOT_ACCEPTED` during preload after 6.234M rows; an unrelated graphdb writer reached about 7.08 GiB during the node OOM window, so the attempt is also `environment-contaminated` and is not an isolated product-capacity verdict.
- [`preload-diagnostic-r1.md`](preload-diagnostic-r1.md): diagnostic 7M-row preload completed with 70 progress checkpoints, verified count, and one 60-second smoke round; not a formal gate.

## Latest formal decision

The latest formal gate is `BLOCKED`: the r3 and r4 script attempts are both
`NOT_ACCEPTED`, but both are `environment-contaminated` by unrelated graphdb
containers that overlapped the node OOM windows. R3 stopped at rows
`[5377000,5378000)` and r4 at `[6234000,6235000)`; neither reached a formal
round, so no TPS/p95, reconnect, or takeover result exists. R4's apparent
preflight isolation is explicitly withdrawn because
`graphdb-wal-perf-writer` started at `2026-08-25T15:32:43.924Z` and reached
about `7.08 GiB` before the r4 node OOM at `15:36:00.344Z`.

The checkpoint selective-clone fix and the focused/full `newerdb-engine`
checks passed in OrbStack, and the competition sentinel's fast preflight was
verified to reject a non-task container using `>=1 GiB` memory or `>=100%` CPU
without leaving NewerDB resources behind. There is nevertheless no clean
formal result, so `optimization_claim=false` and no production-capacity claim
is established.
Formal r5 is `NOT_STARTED` because the required uncontended resource window
was unavailable; no `formal-r5.md` is created.

The 1 TiB scenario was intentionally not run because the user excluded it; it
is not a blocker for this gate. A clean 10M-row formal run remains required
before making a capacity or latency claim.

## Competition sentinel validation

The OrbStack syntax-only command passed:

```text
docker run --rm --read-only -v "$PWD:/workspace:ro" -w /workspace \
  --entrypoint bash rust:1.97.1-bookworm \
  scripts/acceptance/minio-saturation-smoke.sh --syntax-only
```

The preflight-only formal command exited `1` in `initialization` before build
or MinIO/NewerDB creation. The temporary `MemAvailable` threshold override
was used only to reach the sentinel:

```text
NEWERDB_SATURATION_MIN_AVAILABLE_GIB=1 \
scripts/acceptance/minio-saturation-smoke.sh --formal \
  --run-id h014-sentinel-cpu-memory-20260826b \
  --results target/h014-sentinel-cpu-memory-20260826b/sentinel.md \
  --artifact-dir target/h014-sentinel-cpu-memory-20260826b
```

The error named the GraphDB writer at `6.492 GiB` and multiple low-memory
containers above `100%` CPU. The run-id's containers, network, and volume were
absent after cleanup. This validates the combined guard: `>=1 GiB` memory OR
`>=100%` CPU.
