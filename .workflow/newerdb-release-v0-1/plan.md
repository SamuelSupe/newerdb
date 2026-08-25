# NewerDB v0.1.0 release documentation plan

## Goal

Package the current checkout as an honest, runnable v0.1.0 preview for the
GitHub repository `SamuelSupe/newerdb`. The release documentation must make
the supported single-active object-store boundary and the remaining
production-evidence gaps visible before a user runs the software.

## Success criteria

- `README.md` has a concise product position, v0.1.0/CI/release/license
  badges, architecture diagram, source-backed quickstart, SQL example,
  performance evidence, production boundary, documentation map, and roadmap.
- `LICENSE` contains the standard Apache License 2.0 text because the
  workspace metadata declares `Apache-2.0`.
- `CHANGELOG.md` follows Keep a Changelog and labels the release as a preview.
- `docs/releases/v0.1.0.md` is suitable for GitHub release notes and does not
  claim production readiness, an SLO, a 1 TiB proof, or an accepted latest
  formal H014 run.
- This workflow records the evidence links, release handoff, and remaining
  verification items without embedding credentials or machine-local secrets.

## Evidence sources

- `Cargo.toml` — workspace version `0.1.0`, edition/toolchain, and license.
- `Dockerfile`, `docs/operations.md`, `deploy/`, and the CLI/daemon source —
  runnable commands and deployment shape.
- `.workflow/newerdb-single-node/results/minio-oltp-formal-l0-compaction-r3.md`
  — accepted historical 10M/256/64/3x600 MinIO baseline and 38s takeover.
- `.workflow/newerdb-tail-latency-h014/results/short-qualification-r3.md` —
  latest 1M/256/64/60 short qualification.
- `.workflow/newerdb-tail-latency-h014/results/formal-r1.md` and
  `formal-r2.md` — latest formal candidate NOT_ACCEPTED during preload.
- `.workflow/newerdb-tail-latency-h014/results/preload-diagnostic-r1.md` —
  7M diagnostic result and transient MinIO reset note.
- `.workflow/newerdb-single-node/final-report.md` — capability matrix and
  explicitly unverified production gates.

## Handoff boundaries

The documentation packet owns only the release-facing Markdown, `LICENSE`,
and this workflow directory. Runtime validation, packaging, Git operations,
GitHub repository creation, and release publication remain pending handoffs.
