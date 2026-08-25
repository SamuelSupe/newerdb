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
- [`preload-diagnostic-r1.md`](preload-diagnostic-r1.md): diagnostic 7M-row preload completed with 70 progress checkpoints, verified count, and one 60-second smoke round; not a formal gate.
