# NewerDB v0.2.0 orchestration

## Current phase

**`publishing_prerelease` — user-authorized v0.2.0 preview publication.** The
resource contract is now exactly `4 CPU/8 GiB` for both formal cgroup runs and
the Kubernetes Guaranteed Pod. Current OrbStack capacity is `15.66 GiB`, so
no infrastructure resize is required for this resource shape. Formal 4C8G
execution exists but has not passed release admission, and the same-Pod
Kubernetes recovery gate remains unaccepted.

On 2026-08-29 the user explicitly authorized committing and publishing v0.2.
This overrides the workflow's publication hold only for a GitHub prerelease.
It does not convert failed or missing acceptance evidence into a pass, authorize
production-readiness claims, or permit a `latest` container tag. The release
notes, GitHub prerelease flag, artifacts, and checksums must preserve those
boundaries.

## Release contract

The only performance claim permitted by this workflow is for arm64 in Docker
or an equivalent cgroup with the NewerDB daemon set to exactly `4 CPU` and
`8 GiB`, one active NewerDB, and MinIO as the durable object store. The
measured workload is a 10M-row single-table point read/write workload. The
formal gate is 256 connections, 64 active workers, three 600-second rounds,
median p95 `<=205.44 ms`, median TPS `>=380.483`, per-round variation `<=15%`,
zero unrecovered/protocol errors, the 256/257 connection boundary, reconnect,
and cleanup. The Kubernetes Guaranteed Pod requirement is separate and
applies only to deployment and same-Pod PID1 `SIGKILL` recovery.

Kubernetes recovery is a PID1 `SIGKILL` of the NewerDB container followed by a
kubelet restart of that container in the same Pod. SQL read/write must recover
within `60s`, and data must validate before and after the restart. Functional
artifacts must cover arm64 and amd64; amd64 has no performance promise.

## Ordered handoffs

1. **WP-001 — implementation integration.** Integrate the existing H-014
   checkpoint selective-clone changes and retain the CPU/memory competition
   guard. Preserve SQL, MVCC, WAL, fencing, cancellation, connection, and
   cleanup semantics. No performance claim is made at this stage.
2. **WP-002 — Kubernetes contract.** Produce the arm64 deployment shape with
   a Guaranteed `4 CPU/8 GiB` Pod, single-active behavior, MinIO durability,
   probes, and same-Pod kubelet restart semantics. This Kubernetes resource
   contract is separate from the Docker/equivalent-cgroup formal performance
   environment. Record the 4C8G deployment revalidation without recasting any
   infrastructure state as a product defect.
3. **WP-004 — verification.** After the formal exact-cgroup preflight passes
   and the 4C8G Kubernetes deployment is revalidated for recovery, execute the
   arm64 formal workload, same-Pod recovery check, and arm64+amd64 functional
   matrix. Preserve raw machine-readable evidence and cleanup checks.
4. **WP-003 — release and publication.** The user-authorized prerelease may
   commit on `main`, create tag `v0.2.0`, publish a GitHub prerelease, and push
   the versioned GHCR artifact after bounded validation and artifact checks.
   It must not be described as release admission or production ready.

## Branching rules

- The current `15.66 GiB` OrbStack capacity is sufficient for the exact
  `4 CPU/8 GiB` contract, so no resize approval or smaller substitute is
  required. Keep stable admission blocked until the Kubernetes recovery and
  exact 4C8G arm64 formal gates pass; the authorized prerelease remains
  `publishing_prerelease`.
- If H-014 correctness integration fails, stop before release packaging and
  record the failing semantic boundary. H-014's contaminated formal attempts
  cannot be promoted to v0.2 performance evidence.
- If any formal threshold, error, connection, reconnect, cleanup, or round
  variation check fails, stable release admission remains blocked. Missing
  data is not a pass. The 2026-08-29 user authorization permits only the
  explicitly labeled prerelease described above.
- If PID1 restart is not performed by kubelet in the same Pod, or SQL/data
  validation exceeds 60 seconds, the recovery gate fails. Pod deletion and
  node-failure behavior are outside this release contract.
- If either arm64 or amd64 functional coverage fails, no dual-architecture
  functional release is allowed. Missing amd64 performance data is expected
  and must not be described as a regression or a guarantee.
- Only when every required gate is `PASS` may WP-003 promote beyond prerelease
  or publish a `latest` container tag.

## H-014 integration record

The source workflow `.workflow/newerdb-tail-latency-h014` is currently
`BLOCKED`. Its checkpoint selective-clone regression and focused/full
`newerdb-engine` checks passed in OrbStack. Formal r3/r4 attempts were
environment-contaminated by unrelated graphdb containers, and formal r5 was
not started. The H-014 optimization and capacity claims are false until the
clean v0.2 arm64 formal gate passes.

The acceptance competition sentinel rejects a non-task container using
`>=1 GiB` memory or `>=100%` CPU. Its fast preflight named both a large-memory
GraphDB writer and high-CPU low-memory competitors before build, with no
NewerDB resource leak. This guard is an environment safety check, not a
performance result.

## Evidence and integration policy

Each packet owns only its named files and evidence. Agents must preserve
concurrent changes and use repository-relative paths. Integrate only results
that identify architecture, resource requests/limits, dataset, connection
mix, round timing, errors, recovery timeline, image/artifact digest, and
cleanup state. Credentials and secrets remain injected at runtime and never
enter these documents.

The results schema in `results/README.md` distinguishes `NOT_STARTED`,
`BLOCKED`, `INCONCLUSIVE`, `NOT_ACCEPTED`, and `PASS`. A formal run that does
not complete all rounds is not a performance pass. A successful build alone is
not a release authorization.

## Scope exclusions

Do not silently expand this workflow to 1 TiB, TPC-C or general transactions,
AWS S3, Pod deletion, node failure, multi-node HA, automatic leader election,
local persistence, or amd64 performance. These exclusions are deliberate and
must be repeated in release notes and result summaries.

## Verification of this workflow packet

This documentation pass is complete only after `jq empty state.json` and
`git diff --check` succeed. It does not run the formal workload or Kubernetes
tests; those are owned by WP-004 after the 4C8G deployment revalidation.
