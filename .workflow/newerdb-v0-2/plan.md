# NewerDB v0.2.0 delivery workflow

## Goal

Deliver an honest, runnable NewerDB v0.2.0 release for the explicitly scoped
arm64 single-active deployment. The release must support a real MinIO-backed
10M-row single-table point read/write workload and a same-Pod container restart
recovery check. Functional artifacts may target arm64 and amd64, but the
performance statement is arm64-only.

## Success criteria

- Integrate the existing H-014 checkpoint selective-clone changes and retain
  their correctness boundaries. H-014's current formal gate is blocked and
  does not provide a product-capacity or optimization claim.
- Run the formal arm64 gate in Docker or an equivalent arm64 cgroup with the
  NewerDB daemon set to exactly `4 CPU` and `8 GiB`, single-active NewerDB,
  and MinIO as the durable object store: 10M rows, 256 connections, 64 active
  workers, and three 600-second rounds.
- Accept the formal gate only when median p95 is `<=205.44 ms`, median TPS is
  `>=380.483`, per-round variation is `<=15%`, every round has zero
  unrecovered/protocol errors, the 256/257 connection boundary is intact, and
  reconnect/cleanup checks pass.
- For the Kubernetes recovery gate, after a PID1 `SIGKILL`, verify that
  kubelet restarts the NewerDB container in the same Guaranteed Pod, SQL
  read/write recovers within `60s`, and persisted data validates before and
  after the restart.
- Produce functional arm64 and amd64 artifacts. Do not attach a performance
  claim to amd64.
- Stable release admission and a `latest` container tag require every gate to
  pass. The user explicitly authorized a `v0.2.0` GitHub prerelease on
  2026-08-29 with failed and missing gates disclosed.

## Current context

- The v0.1 code and release documentation are the starting point.
- H-014 has a passing short qualification and passing focused/full
  `newerdb-engine` checks in OrbStack, including checkpoint selective-clone
  coverage. Its r3/r4 formal attempts are environment-contaminated, its r5
  attempt is not started, and no optimization or capacity claim is valid.
- The acceptance guard now rejects non-task containers using `>=1 GiB` memory
  or `>=100%` CPU; its fast preflight was verified without creating NewerDB
  resources.
- The user replaced the earlier `8 CPU/16 GiB` resource shape with exact
  `4 CPU/8 GiB` limits for both formal performance and the Kubernetes
  Guaranteed Pod. The current `15.66 GiB` OrbStack total is sufficient to
  attempt this scoped gate without resizing OrbStack. The earlier 8C16G short
  qualification remains historical evidence only and must not satisfy the new
  contract.
- A 4C8G short-qualification result is recorded separately and is not the
  10M-row formal performance evidence. Formal r3-r5 are the relevant completed
  executions and remain unaccepted.

## Constraints and exclusions

- v0.2's performance contract is only arm64, with one active NewerDB and
  MinIO-backed durability. Run formal performance under an exact NewerDB
  `4 CPU/8 GiB` Docker or equivalent cgroup. The Kubernetes deployment and
  same-Pod recovery gate separately requires a Guaranteed Pod with those
  `4 CPU/8 GiB` resources.
- Functional arm64+amd64 coverage is required; amd64 performance evidence is
  explicitly out of scope.
- Exclude 1 TiB, TPC-C/general transactions, AWS S3, Pod deletion or node
  failure, multi-node HA or automatic leader election, local persistence, and
  any claim beyond the single-table point read/write workload.
- Do not embed secrets, credentials, machine-local absolute paths, or raw
  benchmark dumps in committed workflow artifacts.
- External publication is limited to the user-authorized `v0.2.0` prerelease
  and versioned GHCR tag. Do not claim production readiness or publish
  `latest` until all gates pass.

## Work packets

1. `WP-001-implementation`: integrate H-014 implementation and correctness
   boundaries without making an unverified performance claim.
2. `WP-002-kubernetes`: define the arm64 Guaranteed Pod, MinIO dependency,
   single-active behavior, probes, and same-Pod restart contract.
3. `WP-003-release`: prepare dual-architecture functional artifacts and the
   gated main/tag/GitHub/GHCR publication handoff.
4. `WP-004-verification`: execute the arm64 formal, Kubernetes recovery, and
   arm64+amd64 functional gates and assemble machine-readable evidence.

## Integration policy

Each packet owns only its named concern and must adapt to concurrent changes.
The integration pass accepts only evidence that matches this contract. A
blocked infrastructure gate is recorded as `BLOCKED`; it is not converted into
a product failure. Missing formal or recovery evidence blocks stable admission
but is disclosed rather than hidden in the authorized prerelease.

## Verification

This documentation packet performs only static workflow validation:
`jq empty state.json` and `git diff --check`. Runtime testing belongs to
WP-004 and is not implied by creating these documents. The final workflow is
not complete until WP-004 supplies the formal, recovery, functional, and
cleanup evidence described above.

## Reusable artifacts

Keep the workflow directory as the reusable v0.2 delivery recipe. Store only
human-readable packet instructions, status, result schema, and links to
committed evidence; keep credentials and bulky raw logs outside the committed
workflow documents.
