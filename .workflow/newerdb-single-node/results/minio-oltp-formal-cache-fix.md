## Result: FAIL

- Finished: 2026-08-24T09:15:23Z
- Failure phase: baseline-workload
- Exit status: 1
- The formal 256-connection/64-active gate did not complete all assertions.

### Failure diagnostics

- Build log: `./target/minio-oltp-formal-cache-fix-20260824/build.log`
- Daemon log: `./target/minio-oltp-formal-cache-fix-20260824/daemon.log`
- Baseline log: `./target/minio-oltp-formal-cache-fix-20260824/oltp-baseline.log`

```text
05dc40a588846c5830d67b2d8bb9372c8cff4232d5fa08adcd1e7777c322eb15
    Finished `release` profile [optimized] target(s) in 0.15s
     Running tests/oltp_baseline.rs (/build/release/deps/oltp_baseline-e8043d18129bdf72)

running 1 test
test oltp_baseline has been running for over 60 seconds
Error: OLTP worker lost a protocol connection after 64 protocol errors: run OLTP operation protocol request failed

Stack backtrace:
   0: <std::backtrace::Backtrace>::create
   1: <anyhow::Error>::msg::<alloc::string::String>
   2: oltp_baseline::run_baseline::{closure#0}
   3: oltp_baseline::oltp_baseline::{closure#0}
   4: <tokio::runtime::park::CachedParkThread>::block_on::<core::pin::Pin<&mut dyn core::future::future::Future<Output = core::result::Result<(), anyhow::Error>>>>
   5: tokio::runtime::context::runtime::enter_runtime::<<tokio::runtime::scheduler::multi_thread::MultiThread>::block_on<core::pin::Pin<&mut dyn core::future::future::Future<Output = core::result::Result<(), anyhow::Error>>>>::{closure#0}, core::result::Result<(), anyhow::Error>>
   6: <tokio::runtime::runtime::Runtime>::block_on::<core::pin::Pin<&mut dyn core::future::future::Future<Output = core::result::Result<(), anyhow::Error>>>>
   7: <oltp_baseline::oltp_baseline::{closure#0} as core::ops::function::FnOnce<()>>::call_once
   8: test::__rust_begin_short_backtrace::<core::result::Result<(), alloc::string::String>, fn() -> core::result::Result<(), alloc::string::String>>
   9: test::run_test::{closure#0}
  10: std::sys::backtrace::__rust_begin_short_backtrace::<test::run_test::{closure#1}, ()>
  11: <std::thread::lifecycle::spawn_unchecked<test::run_test::{closure#1}, ()>::{closure#1} as core::ops::function::FnOnce<()>>::call_once::{shim:vtable#0}
  12: <std::sys::thread::unix::Thread>::new::thread_start
  13: <unknown>
  14: <unknown>
test oltp_baseline ... FAILED

failures:

failures:
    oltp_baseline

test result: FAILED. 0 passed; 1 failed; 0 ignored; 0 measured; 4 filtered out; finished in 894.20s

error: test failed, to rerun pass `-p newerdbd --test oltp_baseline`
```
