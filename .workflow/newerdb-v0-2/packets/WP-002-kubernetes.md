# WP-002 — Kubernetes deployment and recovery contract

## Packet ID

`WP-002-kubernetes`

## Objective

Define and validate the v0.2 arm64 Kubernetes shape: one active NewerDB Pod,
MinIO as its durable object store, a Guaranteed `4 CPU/8 GiB` Pod, and
same-Pod container restart recovery after a PID1 kill. The Guaranteed Pod
resource requirement belongs to Kubernetes deployment and recovery; the
formal performance resource contract is the separate Docker/equivalent-cgroup
contract in WP-004.

## Context and ownership

This packet owns the v0.2 Kubernetes deployment contract, resource and
architecture constraints, probes, and recovery evidence. It does not own
engine implementation, the formal workload thresholds, or release
publication. The current OrbStack total is `15.66 GiB`, which is sufficient
for the requested `8 GiB` Pod; no infrastructure resize is required. Keep the
4C8G deployment revalidation pending until runtime evidence exists, without
recasting any infrastructure state as a product failure.

## Deployment contract

- Schedule the NewerDB workload on `arm64` nodes and use an immutable arm64
  image reference for the deployment and recovery run.
- Run exactly one active NewerDB instance. Preserve the existing single-active
  fencing/lease behavior; do not add automatic leader election or a second
  active writer.
- The NewerDB Pod must be Kubernetes `Guaranteed`: every container in that Pod
  must have equal CPU and memory requests/limits, with the NewerDB workload
  reservation totaling `4 CPU` and `8 GiB`. Avoid unaccounted sidecars.
- Configure MinIO as the durable object-store backend and keep the object root,
  credentials, and endpoint injected by deployment secrets/configuration. Do
  not claim AWS S3 compatibility from this packet.
- Use readiness and liveness probes that distinguish startup from serving SQL;
  probe failures may restart the container but must not silently create a
  second active writer.
- Keep persistence and service wiring inside the declared MinIO boundary.
  Local persistent storage is out of scope for v0.2.

## Recovery acceptance

1. Seed and validate the 10M-row single-table point read/write dataset.
2. Capture the Pod UID, NewerDB container ID, restart count, and validation
   marker.
3. Send `SIGKILL` to PID1 of the NewerDB container without deleting the Pod.
4. Confirm kubelet restarts the same container in the same Pod: Pod UID stays
   unchanged, container restart count increments, and no replacement Pod or
   second active NewerDB appears.
5. Poll SQL read/write using the declared client until both operations succeed
   and the elapsed recovery time is `<=60s`.
6. Revalidate row count, point reads, and writes against MinIO-backed state.
   Preserve the timeline, container states, SQL results, and cleanup evidence.

## Do not test or claim

- Do not delete the Pod, fail a node, or infer behavior from a scheduler
  replacement; those are explicit v0.2 exclusions.
- Do not test multi-node HA, automatic election, local persistence, AWS S3,
  1 TiB, TPC-C, or general transactions.
- Do not call an infrastructure scheduling failure a NewerDB runtime failure.
- Do not claim recovery until the same-Pod/Pod-UID invariant and data
  validation both pass within 60 seconds.

## Expected output

- A reviewable deployment manifest/configuration summary with arm64 selector,
  Guaranteed resource proof, single-active settings, MinIO wiring, and probes.
- A recovery evidence record containing the Pod UID, restart count, PID1 fault,
  SQL recovery duration, before/after data validation, and cleanup state.
- A packet status of `PASS`, `BLOCKED`, or `NOT_ACCEPTED` with the exact
  infrastructure or runtime reason.

## Verification

The recovery run is executed by WP-004 after infrastructure approval. This
packet is not accepted from static YAML shape alone: the kubelet restart and
the 60-second SQL/data checks require runtime evidence on arm64.
