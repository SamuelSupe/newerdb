# NewerDB v0.1.0 release workflow report

## Documentation packet

Status: **completed**.

The release-facing README, Apache-2.0 license, Keep a Changelog entry, and
GitHub release notes have been prepared from current source and committed
evidence reports. The package is explicitly a preview/prerelease and carries
the bounded single-active object-store contract.

## Release validation

Status: **completed / GREEN**.

- `SKIP_DOCKER_BUILD=1 ./scripts/release-gate.sh` passed formatting, strict
  Clippy, workspace tests, and the release build.
- Workspace result: **215 passed, 0 failed, 1 ignored**; the ignored case is
  the daemon-backed `oltp_baseline` integration test.
- OrbStack Linux arm64 container/runtime smoke passed with non-root user
  `10001:10001`, direct daemon/CLI version checks, and the expected entrypoint.
- Publishable archive: `newerdb-0.1.0-aarch64-unknown-linux-gnu.tar.gz`.
- SHA-256:
  `67ccf4884e875d0c3519ab842c188245fc3019c482376b246440cb06f6c0bb75`.
- Full command output, archive contents, and deliberately skipped gates are in
  [`results/release-validation.md`](results/release-validation.md).

## Pending publication

- [x] OrbStack release gate and runnable artifact build.
- [x] Artifact checksums and validation record at
      `results/release-validation.md`.
- [ ] Selective local commit on `main` and annotated `v0.1.0` tag.
- [ ] GitHub repository creation/remote verification.
- [ ] Push of `main` and `v0.1.0`.
- [ ] Preview/prerelease publication and asset checksum verification.

## Claims intentionally not made

The release does not claim a 1 TiB dataset, a <=60-second takeover, a
customer latency SLO, long-duration soak, broad provider/WAN/multi-fault
coverage, replication, hot standby, multiple active writers, distributed
execution, or PostgreSQL/MySQL wire compatibility.
