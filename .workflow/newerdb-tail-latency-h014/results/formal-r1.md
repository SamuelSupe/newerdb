## Result: FAIL

- Finished: 2026-08-25T09:20:00Z
- Failure phase: baseline-workload
- Exit status: 1
- The formal 256-connection/64-active gate did not complete all assertions.

### Failure diagnostics

- Build log: `./target/h014-formal-r1/build.log`
- Daemon log: `./target/h014-formal-r1/daemon.log`
- Baseline log: `./target/h014-formal-r1/oltp-baseline.log`

```text
514a9b2b5063816f473248ed94fa49c66f1bc06f20608b1aeca8dfa34042dcf2
    Finished `release` profile [optimized] target(s) in 0.21s
     Running tests/oltp_baseline.rs (/build/release/deps/oltp_baseline-e8043d18129bdf72)

running 1 test
test oltp_baseline has been running for over 60 seconds
Error: preload benchmark rows protocol request failed

Caused by:
    0: protocol I/O error: unexpected end of file
    1: unexpected end of file

Stack backtrace:
   0: <std::backtrace::Backtrace>::create
   1: <newerdb_protocol::codec::ProtocolError as anyhow::context::ext::StdError>::ext_context::<alloc::string::String>
   2: oltp_baseline::query_messages::{closure#0}
   3: oltp_baseline::query_ok::{closure#0}
   4: oltp_baseline::run_baseline::{closure#0}
   5: oltp_baseline::oltp_baseline::{closure#0}
   6: <tokio::runtime::park::CachedParkThread>::block_on::<core::pin::Pin<&mut dyn core::future::future::Future<Output = core::result::Result<(), anyhow::Error>>>>
   7: tokio::runtime::context::runtime::enter_runtime::<<tokio::runtime::scheduler::multi_thread::MultiThread>::block_on<core::pin::Pin<&mut dyn core::future::future::Future<Output = core::result::Result<(), anyhow::Error>>>>::{closure#0}, core::result::Result<(), anyhow::Error>>
   8: <tokio::runtime::runtime::Runtime>::block_on::<core::pin::Pin<&mut dyn core::future::future::Future<Output = core::result::Result<(), anyhow::Error>>>>
   9: <oltp_baseline::oltp_baseline::{closure#0} as core::ops::function::FnOnce<()>>::call_once
  10: test::__rust_begin_short_backtrace::<core::result::Result<(), alloc::string::String>, fn() -> core::result::Result<(), alloc::string::String>>
  11: test::run_test::{closure#0}
  12: std::sys::backtrace::__rust_begin_short_backtrace::<test::run_test::{closure#1}, ()>
  13: <std::thread::lifecycle::spawn_unchecked<test::run_test::{closure#1}, ()>::{closure#1} as core::ops::function::FnOnce<()>>::call_once::{shim:vtable#0}
  14: <std::sys::thread::unix::Thread>::new::thread_start
  15: <unknown>
  16: <unknown>
test oltp_baseline ... FAILED

failures:

failures:
    oltp_baseline

test result: FAILED. 0 passed; 1 failed; 0 ignored; 0 measured; 4 filtered out; finished in 753.64s

error: test failed, to rerun pass `-p newerdbd --test oltp_baseline`
```

### Formal gate decision

`NOT_ACCEPTED`: the run used the exact formal workload (`10,000,000` rows × `256` connections × `64` active workers × `3` rounds × `600s`, batch rows `1000`) but failed during the preload phase after `753.64s`. No formal round completed, so the median p95/TPS thresholds cannot be evaluated.

- First failure phase: `baseline-workload`.
- First failure: `preload benchmark rows protocol request failed` with protocol `unexpected end of file`.
- Source HEAD at launch: `0f4d084b0e405c2b9a8b88e48964da7083c9b111`; workspace dirty entry count: `69`.
- Fresh OrbStack release build target: `/tmp/newerdb-h014-formal-r1/build-target`.
- `newerdbd` SHA-256: `ef0a963733c4fa17ece3acfea4f00f939af3b155b2d6779843bc983b3653554e`.
- Build log: `./target/h014-formal-r1/build.log`.
- Preload-time query errors: `0`; no WAL commits or formal round JSON were produced.
- Peak sampled daemon RSS before failure: `5448616 KiB`; resource sampler diagnostics were empty.
- The script verified the daemon `read-only` root filesystem and rejected connection 257 while 256 sessions were held.
- Cleanup check passed with no remaining run containers, network, or volume.
- Release gauge/reconnect was not reached after the preload failure; `metrics-released.prom` and `reconnect.log` are absent, so those assertions remain unverified for this run.

The formal run was stopped by the failed baseline and was not retried or reduced. No production or test code was changed.
