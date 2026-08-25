# v0.1.0 release orchestration

## Current phase

**`ready_for_publish`** — documentation and the bounded local release
validation are complete; GitHub delivery remains pending.

## Ordered handoffs

1. **WP-001 — documentation and evidence (completed here).** Verify the
   workspace metadata, runnable command paths, deployment boundary, and
   recorded acceptance evidence; write the release-facing documents.
2. **WP-002 — release validation (completed).**
   `SKIP_DOCKER_BUILD=1 ./scripts/release-gate.sh` passed formatting, strict
   Clippy, workspace tests, and the release build: 215 passed, 0 failed, and
   1 ignored. The OrbStack Linux arm64 runtime smoke also passed. The
   publishable `aarch64-unknown-linux-gnu` archive and checksum are recorded
   in [`release-validation.md`](results/release-validation.md):
   `67ccf4884e875d0c3519ab842c188245fc3019c482376b246440cb06f6c0bb75`.
   This evidence does not close the unverified scale, soak, provider/WAN, or
   customer-SLO gates.
3. **WP-003 — GitHub delivery (pending).** On `main`, review the staged set,
   commit the current version as `release: NewerDB v0.1.0`, create tag
   `v0.1.0`, create/use `SamuelSupe/newerdb`, push the branch and tag, publish
   the release as a preview/prerelease, and verify remote refs/assets.

## Publication guardrails

- The user explicitly authorized creating and publishing the GitHub project.
- `v0.1.0` is a preview release; the release must not be marked as production
  ready or used as evidence for an SLO.
- Do not publish credentials, target logs, local absolute paths, or generated
  raw benchmark artifacts. Link only to committed evidence reports.
- Do not describe the latest H014 formal candidate as passing: both recorded
  formal attempts were NOT_ACCEPTED during 10M-row preload with unexpected
  EOF. The historical formal baseline is a separate accepted result.
- Verify `main`, `v0.1.0`, and the release asset checksums after publication.
