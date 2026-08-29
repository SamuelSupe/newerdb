# WP-003 — v0.2.0 release and publication

## Packet ID

`WP-003-release`

## Objective

Prepare functional arm64 and amd64 release artifacts and perform the
user-authorized v0.2.0 prerelease sequence while preserving every failed or
missing acceptance gate in the public record.

## Context and ownership

This packet owns release metadata, artifact manifests/checksums, GitHub Release
notes, and GHCR publication verification. The user explicitly authorized a
prerelease on 2026-08-29; that authorization does not turn a blocked formal,
recovery, or functional gate into `PASS`. The workflow is
`publishing_prerelease`, and stable admission remains blocked.

## Entry criteria

Before the authorized prerelease, the packet must record the disposition of:

- WP-001 implementation integration and checkpoint/MVCC correctness;
- WP-002 arm64 Guaranteed `4 CPU/8 GiB` deployment and same-Pod restart
  contract, including its unaccepted injection result;
- WP-004 arm64 formal results and their failed p95/stability disposition;
- WP-004 PID1 `SIGKILL` recovery attempt and missing <=60s recovery proof; and
- arm64 and amd64 functional artifact checks.

## Artifact contract

- Build and identify functional artifacts for arm64 and amd64 using immutable
  revisions and checksums/digests.
- State explicitly that the performance claim applies only to arm64 in Docker
  or an equivalent cgroup with the NewerDB daemon set to exactly `4 CPU` and
  `8 GiB`, using the MinIO single-active topology. The Kubernetes Guaranteed
  Pod requirement applies only to deployment and same-Pod recovery.
- Do not describe amd64 as performance-qualified; functional compatibility is
  the only amd64 release claim.
- Keep credentials, signing material, registry tokens, and machine-local paths
  out of release notes and committed workflow documents.

## Publication sequence

1. Reconcile the final accepted evidence and review the staged file set.
2. Commit the bounded v0.2 prerelease on `main` with unmet gates disclosed.
3. Create the exact tag `v0.2.0` from that commit.
4. Publish a GitHub prerelease whose notes contain the scoped contract, failed
   gates, and every explicit exclusion.
5. Publish the arm64 and amd64 functional image to GHCR under the versioned
   `0.2.0` tag only; do not publish `latest`.
6. Verify branch/tag refs, release metadata, image manifests, digests, and
   that no secret or excluded capability was published.

If any step fails, stop and preserve the local evidence. Do not force-push,
retag, or claim partial publication as a release pass.

## Required release boundary

Release notes must exclude 1 TiB, TPC-C/general transactions, AWS S3, Pod
deletion/node failure, multi-node HA/automatic leader election, local
persistence, and amd64 performance. They must also state that H-014's
contaminated formal attempts do not establish a capacity claim until the
clean v0.2 arm64 gate passes.

## Expected output

- A release manifest with both functional architectures, checksums/digests,
  source revision, and accepted gate references.
- GitHub Release notes and GHCR verification record.
- An explicit publication-complete result only when every external write and
  post-write verification succeeds. This is not release-admission `PASS`.

## Verification

WP-004 owns runtime gate evidence. This packet may publish only when every
acceptance status is disclosed in the prerelease. Artifact creation or
publication is not a release-admission pass.
