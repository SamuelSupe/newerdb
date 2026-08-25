# H-014 tail-latency optimization workflow

Status: `in_progress`. This packet defines an optimization and measurement
gate; it does not claim that tail latency has already improved.

## Objective

Reduce OLTP tail latency on the existing formal workload while preserving
throughput, correctness, connection-capacity behavior, and the single-active
object-store durability boundary. The formal comparison is against the
recorded 10M-row, 256-connection, 64-active-worker, three-round, 600-second
baseline:

| Metric | Baseline |
| --- | ---: |
| Median TPS | 400.508 |
| Median p95 latency | 256.8 ms |
| Unrecovered/protocol errors | 0 |
| Held connections | 256 |

The baseline is a comparison point, not a new result produced by this packet.

## Gates

### Short qualification

Before any formal long run, execute a paired control/candidate qualification in
the same OrbStack environment, with the same dataset shape, client mix, active
worker limit, connection limit, credentials, object-store root, warm-up, and
measurement window. The qualification may use the existing 100k-row,
256-session, 64-active, 60-second boundary or an explicitly recorded smaller
reproducible equivalent.

The short gate must show a directional tail improvement against its paired
control (predeclare the exact sample and comparison before running), no more
than a 5% TPS regression, zero unrecovered/protocol errors, and the 257th
connection rejected while 256 connections are held. A failed or inconclusive
qualification stops the workflow; no formal long run is authorized.

### Formal acceptance

Only after the short gate passes may the candidate run the complete
10M×256×64×3×600 workload. Accept the optimization only when all of these hold:

- median p95 latency is at most `205.44 ms` (`256.8 ms × 0.80`, at least 20%
  lower than baseline);
- median TPS is at least `380.483` (`400.508 × 0.95`, no more than 5% below
  baseline);
- every round has zero unrecovered and protocol errors;
- 256 held connections remain supported, connection 257 is rejected, and
  active-session cleanup/reconnect behavior remains green; and
- the result records p50/p95/p99, TPS, object operations/bytes, WAL grouping,
  CPU/RSS, durable bytes, round-level values, and the exact candidate revision.

Any unmet condition is `NOT_ACCEPTED`, even if p95 improves. A passing short
qualification is directional evidence only and cannot be reported as formal
capacity or production-SLO evidence.

## Required analysis order

Profile and measure before changing behavior, in this order:

1. commit path: queue wait, batch formation, validation, WAL serialization,
   upload, database-head CAS, and response completion;
2. object-store path: per-operation latency and bytes, retries/backoff,
   concurrency, ETag/CAS waits, checkpoint/compaction overlap, and lease
   safety margin; and
3. query hot path: access-path choice, row-SST/index lookup, cache hit/miss,
   MVCC visibility, joins/grouping/windows, spill, serialization, and protocol
   batch delivery.

Every proposed change must identify the measured phase, correctness invariant,
rollback path, and expected p95 impact. Preserve durable formats, WAL-before-
head publication, fencing, SQL/MVCC semantics, cancellation, and bounded
memory/spill cleanup. Do not trade tail latency for hidden retries, dropped
errors, fewer measured operations, or a weaker 256-connection boundary.

## Execution sequence

1. Freeze the baseline definition and capture a paired control profile.
2. Instrument or inspect the commit, object-store, and query paths in the
   stated order; record hypotheses and a minimal candidate change.
3. Implement the candidate in the normal source workflow, then run focused
   correctness/unit tests and strict formatting/Clippy checks.
4. Run the short paired qualification. Keep the workflow `in_progress` until
   its evidence is complete.
5. Run the formal long test only after the short gate passes; use one isolated
   OrbStack target/cache and preserve raw samples plus a human-readable result.
6. Update this packet's result only with observed evidence. A missing,
   resource-limited, or failed run remains open/failed rather than being
   rewritten as an optimization success.

## Explicit non-goals

This packet does not authorize replication, multiple active writers, a new
durable format, a local durable fallback, broad SQL changes, or a customer SLO
claim. The 1 TiB dataset/takeover, long-stability/soak, and broad provider/WAN
security evidence remain separate gates.
