# Fault-injection and commit-recovery matrix

Date: 2026-08-23

Environment: OrbStack Docker context (`orbstack`), Docker server `29.4.0`,
`rust:1.97.1-bookworm` container. The tests use a disposable OpenDAL FS
backend because the injector is deliberately test-only; production S3
capability and CAS behavior remains covered by the separate MinIO acceptance
run.

Commands:

```text
docker run --rm --name newerdb-fault-test \
  -v "$PWD:/workspace" -v /Users/livesite/.cargo/registry:/usr/local/cargo/registry \
  -v /Users/livesite/.cargo/git:/usr/local/cargo/git -w /workspace \
  -e CARGO_TARGET_DIR=/workspace/target rust:1.97.1-bookworm \
  cargo test -p newerdb-storage --lib --tests -- --nocapture
docker run --rm --name newerdb-fault-clippy \
  -v "$PWD:/workspace" -v /Users/livesite/.cargo/registry:/usr/local/cargo/registry \
  -v /Users/livesite/.cargo/git:/usr/local/cargo/git -w /workspace \
  -e CARGO_TARGET_DIR=/workspace/target rust:1.97.1-bookworm \
  cargo clippy -p newerdb-storage --all-targets --all-features -- -D warnings
```

Both commands passed. The test command ran 13 storage unit tests, 6 fault
injection tests, and 1 existing GC integration test (20 tests total).

## Cut-point results

| Cut point | Result | Evidence |
| --- | --- | --- |
| Immutable WAL write before upload | PASS | `wal_write_failure_keeps_head_unchanged_and_retry_commits`: injected `WriteImmutable` leaves database head at sequence 0 and no WAL object; clearing the rule permits a normal commit and recovery. |
| WAL persisted, database-head CAS fails | PASS | `head_cas_failure_leaves_orphan_uncommitted_and_retry_commits`: injected head `WriteIfMatch` leaves the WAL object as an orphan, keeps the authoritative head at sequence 0, and recovery returns no transaction. Retrying the exact immutable batch after clearing the rule publishes it successfully. |
| Lease-current renewal CAS fails | PASS at the safety boundary | `failed_lease_renewal_cas_cannot_commit_after_safety_deadline`: injected lease `WriteIfMatch` leaves the stored lease unchanged; after the configured expiry-minus-clock-skew deadline, the old token is rejected with `LeaseExpired` and no head advance. The daemon's renewal failure path must clear its in-memory token immediately; this low-level test does not emulate a daemon process. |
| Manifest activation head CAS fails | PASS | `manifest_head_cas_failure_does_not_publish_checkpoint`: the immutable manifest may remain, but the database head has no manifest pointer until a later successful CAS. |
| GC delete fails | PASS | `gc_delete_failure_does_not_report_object_as_deleted`: injected delete returns `InjectedFault`, leaves the orphan object present, and produces no successful deletion report; clearing the rule deletes it and reports it. |
| Head CAS succeeds, client response is unknown | PASS (response-drop simulation) | `successful_head_cas_with_lost_response_is_present_on_fresh_recovery`: the successful commit result is deliberately discarded, a fresh storage handle is opened, and recovery returns the committed head/WAL transaction. |

## Boundaries not covered by this deterministic matrix

- Real S3/MinIO packet loss or network partition during WAL upload, head CAS,
  lease renewal, or response delivery is not simulated here.
- Real process termination at each cut point (`SIGKILL`, container deletion,
  and restart from an empty local filesystem) is not simulated here. The
  separate OrbStack MinIO single-active handoff covers container replacement
  after committed data, while this matrix verifies the storage state-machine
  outcomes deterministically.
- No two concurrently running daemon processes are driven through a real
  partition in this test file; stale-holder fencing remains an integration
  acceptance concern.
