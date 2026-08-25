# WP-002 — release validation handoff

Status: pending.

The release coordinator must run the current release gate in OrbStack after
the documentation changes are integrated. The validation result belongs at
`.workflow/newerdb-release-v0-1/results/release-validation.md` and must state
the exact command, container/toolchain provenance, artifact names, checksums,
and any failed or skipped gate. It must not rewrite the evidence claims in
the release notes.
