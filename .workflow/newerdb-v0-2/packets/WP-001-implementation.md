# WP-001 — implementation integration

## Packet ID

`WP-001-implementation`

## Objective

Integrate the existing H-014 implementation work into the v0.2 release line,
preserving checkpoint clone semantics and the safety guards required before a
formal arm64 run. This packet may establish correctness evidence, but it must
not claim the H-014 performance target without a clean v0.2 formal result.

## Context

H-014 currently records a passing checkpoint selective-clone regression and
focused/full `newerdb-engine` checks in OrbStack. Its formal r3/r4 attempts
were environment-contaminated by unrelated graphdb resource pressure; r5 was
not started. The acceptance sentinel now rejects non-task containers using
`>=1 GiB` memory or `>=100%` CPU.

## Files and ownership

- Integrate the existing changes in the NewerDB engine/MVCC implementation and
  its focused regression coverage.
- Preserve the acceptance script's guard behavior; changes to that script
  require a separate, explicit review because this packet does not own it.
- Record implementation evidence under the v0.2 result handoff, without
  copying secrets, absolute paths, or bulky logs.

## Do

1. Reconcile the H-014 changes with the current v0.2 source without reverting
   concurrent work.
2. Verify that checkpoint export selects full rows only for the requested
   table, incremental changes exclude rows already represented by the full
   clone, and non-target tables are not cloned as full rows.
3. Preserve MVCC visibility, WAL durability, single-active fencing,
   cancellation, bounded-memory behavior, and connection-limit semantics.
4. Keep the CPU/memory competition guard as an environment gate. It is not a
   benchmark result and must not be weakened to unlock a run.
5. Hand off the exact source revision, focused behavior evidence, and any
   unresolved implementation risks to WP-004.

## Do not

- Do not reinterpret H-014's contaminated OOM attempts as a product-capacity
  result or assert the formal p95/TPS target from a short run.
- Do not broaden v0.2 to multi-node HA, automatic leader election, local
  persistence, AWS S3, TPC-C/general transactions, or the excluded 1 TiB case.
- Do not change the required arm64 formal cgroup (`4 CPU/8 GiB`) or the
  Kubernetes Guaranteed Pod resources (`4 CPU/8 GiB`) to avoid changing the
  acceptance contract.
- Do not include credentials, tokens, machine-local paths, or unreviewed
  generated artifacts in the workflow documents.

## Expected output

- Integrated implementation revision and a concise change summary.
- Focused checkpoint clone evidence and relevant engine verification results.
- Explicit `PASS`, `INCONCLUSIVE`, or `BLOCKED` status for this packet, with
  unresolved risks handed to WP-004.

## Verification

Runtime verification belongs in the unified OrbStack/Kubernetes pass owned by
WP-004. The packet is accepted only when the semantic invariants are preserved
and no unsupported performance claim is introduced. A passing implementation
packet does not authorize release publication by itself.
