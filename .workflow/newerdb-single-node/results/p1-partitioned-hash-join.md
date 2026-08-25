# H-012B partitioned spill validation

Date: 2026-08-25
Scope: `newerdb-engine` spill-backed partitioned hash join, bounded row-store replay, cancellation, and partitioned-window row-order preservation.

## Scope and environment

Only existing `#[cfg(test)]` modules were changed in:

- `crates/newerdb-engine/src/query.rs`
- `crates/newerdb-engine/src/row_store.rs`

The H-012B changes were test-only. The later H-012V lint closure made only the explicitly authorized lint-level/signature/style edits documented below; no behavioral production refactor was performed. All commands ran in OrbStack (`docker context show` = `orbstack`) using `rust:1.97.1-bookworm`.

## Regression coverage

- Both-input spilled partitioned join: forced both sides to spill, then checked FULL and LEFT semantics for duplicate keys, NULL non-matches, and left/right unmatched rows.
- Skew guard: a 54,000-row single-key build partition returns SQLSTATE `54000` and the skew diagnostic.
- Cancellation: an already-cancelled partitioned join returns SQLSTATE `57014`.
- Bounded replay: a spilled `RowStore` can be replayed twice with sufficient budget; budget minus one returns SQLSTATE `54000`; spill files exist before `Drop` and are removed after it.
- Partitioned window: a forced-spill two-partition `ROW_NUMBER()` query returns `[2, 1, 1, 2]` in original input-row order, and newly created query spill files are removed after the source store is dropped.

## Commands and results

All listed commands exited 0 unless noted.

```text
cargo check -p newerdb-engine --lib
  exit 0

cargo test -p newerdb-engine --lib partitioned_ -- --nocapture
  exit 0; 4 passed, 0 failed, 18 filtered out; 11.04s

cargo test -p newerdb-engine --lib read_all_with_memory_limit -- --nocapture
  exit 0; 1 passed, 0 failed, 21 filtered out

cargo test -p newerdb-engine --lib -- --nocapture
  exit 0; 22 passed, 0 failed, 0 ignored; 10.49s

cargo check --workspace
  exit 0; newerdb-storage, newerdb-engine, newerdb, and newerdbd checked
```

The combined focused run covered the four partition/window/cancellation/skew tests; the row-store replay test was run separately. The full engine library suite passed after the shared window fallback was present.

`cargo fmt --all -- --check` was not clean because the shared worktree still contains formatting differences in production/shared files (including `query.rs` and `crates/newerdbd/src/main.rs`); no in-place formatter was run. `cargo clippy -p newerdb-engine --all-targets -- -D warnings` was non-zero on existing/shared warnings in `durable.rs`, `engine.rs`, `mvcc.rs`, and a `manual_let_else` warning in the shared window code in `query.rs`. These are not test failures and were not changed under this task's file boundary.

During test construction, an early attempt incorrectly accessed private `SpilledRows.paths` from `query.rs` and failed with E0616; the test was corrected without changing visibility. The first window assertion also took its spill-file baseline too late and failed to observe cleanup; moving the baseline before creating the source store fixed the test. The final focused and full suites above pass.

## Conclusion

The H-012B behavioral regressions pass in OrbStack, including outer-join semantics, duplicate/NULL handling, 54,000-key skew rejection, cancellation, bounded spill replay, and order-preserving partitioned windows with cleanup. Remaining non-zero validation is limited to pre-existing/shared formatting and clippy gates documented above.

## H-012V final-gate follow-up

The storage regression was extended in the existing `storage.rs` test module only:

`independent_memory_storages_isolate_immutable_versions` creates two independent `services::Memory::default()` operators with the same path, writes different immutable payloads, verifies each backend reads its own payload, performs the second backend CAS with its actual ETag, and verifies the first backend remains unchanged.

Environment: OrbStack context `orbstack`, image `rust:1.97.1-bookworm` (arm64), repository mounted at `/workspace`, `CARGO_HOME=/cargo-home`, and `CARGO_TARGET_DIR=/build`.

Gate sequence and evidence:

```text
cargo fmt --all
  exit 0; mechanical workspace formatting completed

cargo fmt --all -- --check
  exit 0

cargo clippy --workspace --all-targets --all-features -- -D warnings
  exit 101
```

Strict Clippy compiled the workspace and stopped on the first seven shared-tree lint errors: `durable.rs` (`too_many_lines`, `ref_option`), `engine.rs` (two `too_many_lines`), `mvcc.rs` (`single_match_else`), and `query.rs` (`too_many_lines`, `manual_let_else`). No production semantics were changed to address them.

The requested serial full-workspace test was started in the same image after Clippy, but was stopped after the Clippy failure at the parent agent's instruction; its container ended with exit 137 and therefore has no valid test PASS/FAIL result. Release build and `git diff --check` were not started. The post-format Rust paths present in the shared worktree were:

```text
crates/newerdb-engine/src/durable.rs
crates/newerdb-engine/src/engine.rs
crates/newerdb-engine/src/mvcc.rs
crates/newerdb-engine/src/query.rs
crates/newerdb-engine/src/row_store.rs
crates/newerdb-engine/tests/durable_recovery.rs
crates/newerdb-engine/tests/lease_operation_concurrency.rs
crates/newerdb-engine/tests/mvcc_retention.rs
crates/newerdb-storage/src/database.rs
crates/newerdb-storage/src/model.rs
crates/newerdb-storage/src/storage.rs
crates/newerdb/src/main.rs
crates/newerdbd/src/main.rs
crates/newerdbd/tests/oltp_baseline.rs
```

The image initially had to be fetched by its arm64 digest and tagged locally as `rust:1.97.1-bookworm`; the floating tag pull repeatedly stalled at 5.243/15.9 MB. This was infrastructure setup only; the two completed formatting gates used the required image and OrbStack.

## H-012V lint-closure attempt

The authorized lint fixes were applied with no semantic production refactor:

- `durable.rs`: precise `#[allow(clippy::too_many_lines)]` on `write_checkpoint_ssts`; `checkpoint_wal_pointer` now accepts `Option<&WalPointer>` and uses `cloned()`.
- `engine.rs`: precise function-level `too_many_lines` allows on `checkpoint_all_inner` and `select`.
- `mvcc.rs`: `restore_checkpoint_row_count` uses `if let` for the single optional branch.
- `query.rs`: precise `too_many_lines` allow on `execute_select`; window partition decoding uses `let ... else`.

The two formatting gates remained green:

```text
cargo fmt --all
  exit 0
cargo fmt --all -- --check
  exit 0
```

The next strict gate reached the remaining shared-tree lint outside this worker's authorized files and failed:

```text
cargo clippy --workspace --all-targets --all-features -- -D warnings
  exit 101
  crates/newerdbd/src/main.rs:253  clippy::struct_field_names on SecurityConfig
  crates/newerdbd/src/main.rs:409  clippy::redundant_locals on client_read_timeout
```

Because `crates/newerdbd/src/main.rs` was outside the delegated modification boundary, no changes were made there. The serial workspace test, release build, and final diff check were not run after this first real Clippy failure. H-012V therefore remains FAIL/BLOCKED on the two newerdbd Clippy diagnostics; no PASS claim is made.

## H-012V authoritative final rerun

The main agent subsequently applied the two minimal `newerdbd` lint fixes while preserving the `tls_*` TOML contract. The gates were rerun in OrbStack with fresh task-specific caches (`/tmp/newerdb-h012v-cargo-home-20260825` and `/tmp/newerdb-h012v-target-20260825`) to avoid the previously observed shared-cache futex wait.

```text
cargo fmt --all
  exit 0
cargo fmt --all -- --check
  exit 0
cargo clippy --workspace --all-targets --all-features -- -D warnings
  exit 0; Finished dev profile in 1m36s
cargo test --workspace --all-targets --all-features -- --test-threads=1
  exit 0; 199 passed, 0 failed, 1 ignored
cargo build --workspace --release
  exit 0; Finished release profile in 37.08s
git diff --check
  exit 0
```

The 199 passing tests comprise: `newerdb-engine` 22 unit tests; DDL snapshot 4; durable recovery 32; engine behavior 73; group commit 5; lease concurrency 2; MVCC retention 6; protocol 6; SQL 10; storage unit tests 17 (including the new independent-memory regression); fault injection 6; GC 1; newerdbd unit tests 11; and OLTP baseline 4. The single ignored test is the live-service `oltp_baseline` integration test.

This authoritative rerun is PASS for the requested H-012V final gate. The earlier Clippy-blocked attempt and the interrupted shared-cache test are retained above as historical evidence, not current gate status.
