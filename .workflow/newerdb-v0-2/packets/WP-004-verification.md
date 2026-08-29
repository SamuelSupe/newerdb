# WP-004 — v0.2 verification and evidence

## Packet ID

`WP-004-verification`

## Objective

Execute the v0.2 acceptance matrix in the declared environment and produce
evidence strong enough for or against release publication. This is the final
runtime gate; it must not silently shrink the workload or broaden the product
claim.

## Entry conditions

- For Kubernetes recovery, the 4C8G deployment shape is reviewed and an arm64
  environment can schedule the Guaranteed NewerDB Pod requesting `4 CPU/8 GiB`.
- For formal performance, an arm64 Docker or equivalent-cgroup environment can
  provide an exact NewerDB `4 CPU/8 GiB` cgroup with MinIO.
- WP-001 implementation integration is accepted.
- WP-002 deployment shape is reviewed, with MinIO reachable and credentials
  injected out of band.
- The competition sentinel reports no non-task container using `>=1 GiB`
  memory or `>=100%` CPU. Preserve its evidence rather than overriding it.

The current OrbStack total is `15.66 GiB`, which is sufficient for the exact
4C8G Kubernetes request; no resize is required. If the 4C8G deployment is not
schedulable for an environment-specific reason, mark only the Kubernetes
deployment/recovery gates `BLOCKED` by infrastructure. Do not lower the
request or call the result a product failure. The formal gate has its separate
Docker/equivalent-cgroup resource preflight and must not silently substitute a
smaller cgroup.

## Formal arm64 gate

Run the real MinIO-backed single-active NewerDB workload with:

- 10,000,000 rows in one table;
- point reads and writes;
- 256 connections, 64 active workers;
- three consecutive 600-second rounds; and
- an arm64 Docker or equivalent cgroup with the NewerDB daemon set to exactly
  `4 CPU/8 GiB`.

Record every round's p50/p95/p99, TPS, operations, unrecovered errors,
protocol errors, active sessions, reconnect, connection-257 rejection, and
cleanup. The gate is `PASS` only if median p95 is `<=205.44 ms`, median TPS is
`>=380.483`, round-to-round variation is `<=15%`, every round has zero
unrecovered/protocol errors, and all boundary/reconnect/cleanup checks pass.

Do not treat a preload-only result, a short qualification, or an
environment-contaminated run as a formal pass. Preserve container state,
resource samples, object-store metrics, and the exact source/configuration
revision.

## Kubernetes recovery gate

On the same arm64 deployment:

1. Validate the dataset and record row count, representative point reads, and
   a write marker.
2. Record Pod UID, container ID, and restart count.
3. Kill only the NewerDB PID1 with `SIGKILL`; do not delete the Pod.
4. Confirm kubelet restarts the container in the same Pod (unchanged Pod UID,
   incremented restart count, no second active writer).
5. Confirm SQL read and write succeed within `60s` of the fault.
6. Validate the full data marker and representative reads after recovery.

Any replacement Pod, missing data, or recovery over 60 seconds is a failed
gate. Pod deletion and node failure are not alternate recovery evidence.

## Functional matrix

Build and smoke-check functional artifacts on both arm64 and amd64. Record
architecture, source revision, image/artifact digest, startup, SQL point
read/write, and cleanup. Functional amd64 evidence is required, but no amd64
performance threshold or capacity statement may be inferred.

## Evidence outputs

Keep the following repository-relative result records under `results/`:

- `formal-arm64.md` — complete formal rounds and resource/object-store data;
- `kubernetes-recovery.md` — PID1 fault, same-Pod restart timeline, SQL and
  data validation;
- `functional-matrix.md` — arm64 and amd64 functional checks; and
- `verification-summary.md` — accepted/rejected/blocked gate matrix and
  release recommendation.

Each record must state the environment and its applicable resource contract:
the exact NewerDB cgroup for formal performance, or the Guaranteed Pod
requests/limits for Kubernetes recovery. Also record topology, dataset,
workload, source/configuration revision, timestamps, errors, cleanup, and
exclusions. Do not include secrets or machine-local absolute paths.

## Exclusions

Do not run or claim 1 TiB, TPC-C/general transactions, AWS S3, Pod deletion,
node failure, multi-node HA, automatic leader election, local persistence, or
amd64 performance. The 1 TiB omission is intentional and is not a v0.2
blocker.

## Expected decision

Set the packet to `PASS` only when the formal arm64, Kubernetes recovery, and
dual-architecture functional gates all pass. Otherwise preserve the exact
status: `BLOCKED` for infrastructure/evidence unavailability,
`INCONCLUSIVE` for incomplete or contaminated evidence, or `NOT_ACCEPTED` for
a completed gate that misses a threshold. WP-003 may publish only on `PASS`.
