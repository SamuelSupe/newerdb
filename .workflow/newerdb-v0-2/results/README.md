# NewerDB v0.2.0 result schema

This directory records completed and attempted v0.2 evidence for the scoped
arm64 performance/recovery contract and dual-architecture functional release.

## Current disposition

- Workflow: `publishing_prerelease` by explicit user authorization; this does
  not convert failed or missing gates into `PASS`.
- Infrastructure: the exact 4C8G Kubernetes Guaranteed shape is configured.
  Formal performance separately used an arm64 Docker/equivalent cgroup with
  the NewerDB daemon set to exactly `4 CPU/8 GiB`.
- H-014 integration: checkpoint selective-clone and engine checks passed in
  OrbStack; formal r3/r4 are environment-contaminated, r5 is not started, and
  no optimization or capacity claim exists.
- Formal r2-r5 evidence is recorded. r3-r5 completed execution but did not
  pass release admission because p95 and, for r5, round stability failed.
  Kubernetes recovery r1 is `NOT_ACCEPTED / INJECTION_FAILED`; arm64 and amd64
  functional smoke pass. The 8C16G qualification remains superseded history.
- 1 TiB is intentionally excluded and is not a blocker.

## Status vocabulary

- `NOT_STARTED`: no qualifying evidence exists;
- `BLOCKED`: an infrastructure or required environment gate is unavailable;
- `INCONCLUSIVE`: evidence is incomplete, paired incorrectly, or contaminated;
- `NOT_ACCEPTED`: a completed gate misses one or more thresholds; and
- `PASS`: every applicable v0.2 condition is met and the evidence is complete.

## Contract metadata

Every result must record:

- source revision and immutable image/artifact digest;
- arm64 formal environment with an exact NewerDB Docker/equivalent cgroup of
  `4 CPU/8 GiB`;
- Kubernetes deployment/recovery environment with a Guaranteed NewerDB Pod
  whose CPU and memory requests equal limits at `4 CPU/8 GiB`;
- one active NewerDB instance and MinIO durable backend;
- dataset cardinality, table shape, point read/write mix, connections, active
  workers, rounds, durations, warm-up, seed, and client configuration;
- object-store root/configuration identifiers with credentials redacted; and
- timestamps, cleanup state, and any environment pressure or gate decision.

## Formal arm64 result

The formal workload is 10M rows in one table, 256 connections, 64 active
workers, and three 600-second rounds in an arm64 Docker or equivalent cgroup
with the NewerDB daemon set to exactly `4 CPU/8 GiB`. Record p50/p95/p99 and
TPS for each round, then calculate medians and round variation. `PASS` requires:

- median p95 `<=205.44 ms`;
- median TPS `>=380.483`;
- round-to-round variation `<=15%`;
- zero unrecovered errors and zero protocol errors in every round;
- 256 held connections with connection 257 rejected;
- successful reconnect and cleanup; and
- complete resource/object-store evidence without a competing non-task
  container using `>=1 GiB` memory or `>=100%` CPU.

No preload-only, short, or environment-contaminated attempt can produce
`PASS`.

## Kubernetes recovery result

Run this gate on the Kubernetes Guaranteed `4 CPU/8 GiB` Pod. Record the
pre-fault Pod UID, NewerDB container ID, restart count, data count,
point reads, and write marker. Then record the PID1 `SIGKILL`, unchanged Pod
UID, kubelet container restart, incremented restart count, SQL read/write
success time, post-recovery data validation, and cleanup. `PASS` requires the
same Pod container to recover SQL read/write within `60s` with data intact.

## Functional architecture result

Record arm64 and amd64 startup and point read/write checks separately, with
artifact/image digests and cleanup. The amd64 result is functional only; no
amd64 performance or capacity statement is permitted.

## Expected result files

- `formal-arm64.md` — full formal round and resource evidence;
- `kubernetes-recovery.md` — same-Pod kubelet restart and data validation;
- `functional-matrix.md` — arm64/amd64 functional checks; and
- `verification-summary.md` — integrated gate decisions and release handoff.

## Exclusions

Do not report 1 TiB, TPC-C/general transactions, AWS S3, Pod deletion, node
failure, multi-node HA, automatic leader election, local persistence, or amd64
performance. These are outside v0.2 and must remain visibly excluded from
release notes and claims.
