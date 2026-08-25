# NewerDB v0.1.0 release validation

Date: 2026-08-25
Workspace: `.`
Runtime: OrbStack Docker context (`orbstack`), Linux arm64 (`aarch64`)
Release target: `aarch64-unknown-linux-gnu`

This result records the bounded release gate and the publishable Linux arm64
artifact. It does not claim the 1 TiB recovery gate, a long soak, or a
production SLO.

## Source and version

- Workspace version: `0.1.0` from `[workspace.package]` in `Cargo.toml`.
- Release binaries: `newerdb` and `newerdbd`.
- `bash -n scripts/package-release.sh`: PASS.

## Host release gate

Command: `SKIP_DOCKER_BUILD=1 ./scripts/release-gate.sh`

- PASS in 36.76 s.
- `cargo fmt --all -- --check`: PASS.
- `cargo clippy --workspace --all-targets --all-features -- -D warnings`:
  PASS after the three test-only lint fixes.
- `cargo test --workspace --all-targets --all-features`: PASS.
- `cargo build --locked --release -p newerdbd -p newerdb`: PASS.
- The script reports: `release-gate: PASS (bounded local checks only; 1 TiB
  and long-soak gates not run)`.

## Workspace tests and release build

- The final gate ran 215 tests with 0 failures and 1 ignored. The ignored test
  is the daemon-backed `oltp_baseline` case and explicitly requires a running
  `newerdbd`.
- Native host release binaries were built successfully; the publishable Linux
  binaries were taken from the validated OrbStack image below.

## Docker image and runtime smoke

Docker context and architecture:

```text
context: orbstack
server: linux/arm64
architecture: aarch64
```

First `docker build --pull=false --tag newerdb:release-gate .` attempt failed
in Cargo dependency download after 14.21 s because the host default CA path
did not trust the configured TLS chain. A temporary CA bundle from the macOS
system keychain was passed only through BuildKit's existing `cargo-ca` secret;
no repository file was changed.

Command:
`docker build --pull=false --secret id=cargo-ca,src=/tmp/newerdb-macos-system-ca.pem --tag newerdb:release-gate .`

- PASS in 151.61 s.
- This image was built before the subsequent test-only lint cleanup; the
  release binaries and production source used by the image are unchanged.
  Its build, architecture, and runtime evidence therefore remain applicable
  to this candidate. The gate was rerun with Docker disabled above.
- Image: `sha256:63ad39a1db0084e9d04804b70fa3d577c7a8766b710896a7a81583b1a5e4116d`.
- Image architecture: `arm64`, OS: `linux`.
- Image runtime user: `10001:10001`.
- Entrypoint: `/usr/local/bin/newerdbd`.

Runtime commands:

- `docker run --rm --entrypoint /usr/local/bin/newerdb newerdb:release-gate --version`
  -> `newerdb 0.1.0`.
- `docker run --rm --entrypoint /usr/local/bin/newerdbd newerdb:release-gate --version`
  -> `newerdbd 0.1.0`.
- `newerdbd --help` -> PASS; the required `--config` option and help/version
  options are available.

## Published artifact preparation

Linux binaries were copied from the successful `newerdb:release-gate` image and
identified with `file` as:

```text
ELF 64-bit LSB pie executable, ARM aarch64, dynamically linked
```

The image copies were version-checked inside the same arm64 container before
packaging. Running these Linux binaries directly on the macOS host is not a
valid check and was intentionally not treated as a failure.

Command: `scripts/package-release.sh aarch64-unknown-linux-gnu <image-binary-dir>`

Archive: `dist/newerdb-0.1.0-aarch64-unknown-linux-gnu.tar.gz`

- Size: 17,164,804 bytes.
- SHA-256: `67ccf4884e875d0c3519ab842c188245fc3019c482376b246440cb06f6c0bb75`.
- `dist/SHA256SUMS`: generated and verified with `sha256sum -c`.
- `tar -tzf`: PASS.
- Archive contains `bin/newerdb`, `bin/newerdbd`, `README.md`, `LICENSE`,
  architecture/operations/release docs, and `deploy/` manifests.
- The archive was extracted inside the arm64 Docker runtime; both extracted
  binaries returned `0.1.0`. GNU tar emitted only macOS xattr-header warnings
  while extracting; the archive and executables remained valid.

## Deliberately skipped or not release-gated here

- 1 TiB dataset/recovery and 60-second takeover evidence.
- Three 600-second formal rounds and long-duration soak/provider/WAN fault
  matrices.
- macOS arm64 and Linux amd64 artifacts; no unverified platform is packaged.
- The daemon-backed `oltp_baseline` integration test, because no configured
  object-store service was supplied for this bounded validation run.

## Post-publish GitHub CI hardening

The slow-runner mitigation for
`automatic_l0_compaction_preserves_l1_and_index_tombstones` was validated in
an OrbStack `linux/arm64` `rust:1.97.1-bookworm` container
(`aarch64-unknown-linux-gnu`):

- Exact test command: PASS, 1 passed, 0 failed, 36 filtered, 1m33.134s.
- `cargo fmt --all -- --check`: PASS, 0.233s.
- `cargo clippy --workspace --all-targets --all-features -- -D warnings`:
  PASS, 13.146s.
- `cargo test --workspace --all-targets --all-features`: PASS, 215 passed,
  0 failed, 1 ignored, 38.943s.

The lease renewal call is test-only hardening for slow CI runners; it does not
change production code paths or the published release binaries.

## Overall result

The bounded v0.1.0 release gate is GREEN: format, Clippy, workspace tests, and
release build all pass. The Linux arm64 artifact is internally consistent,
checksum-verified, and runnable in the same OrbStack architecture. This does
not promote the candidate to a production capacity/SLO guarantee; the 1 TiB,
60-second takeover, and long-soak evidence remain outside this gate.
