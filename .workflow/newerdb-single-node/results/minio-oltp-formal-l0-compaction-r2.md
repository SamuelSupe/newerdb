## Result: FAIL

- Finished: 2026-08-24T13:46:09Z
- Failure phase: baseline-workload
- Exit status: 1
- The formal 256-connection/64-active gate did not complete all assertions.

### Failure diagnostics

- Build log: `./target/minio-oltp-formal-l0-compaction-r2-20260824/build.log`
- Daemon log: `./target/minio-oltp-formal-l0-compaction-r2-20260824/daemon.log`
- Baseline log: `./target/minio-oltp-formal-l0-compaction-r2-20260824/oltp-baseline.log`

```text
e700e010e9ef9fbf3e8e6fbe16ad934ed57590e42d79f2b63ce7c1812a38ce7f
    Finished `release` profile [optimized] target(s) in 0.14s
     Running tests/oltp_baseline.rs (/build/release/deps/oltp_baseline-e8043d18129bdf72)

running 1 test
test oltp_baseline has been running for over 60 seconds
test oltp_baseline ... FAILED

failures:

failures:
    oltp_baseline

test result: FAILED. 0 passed; 1 failed; 0 ignored; 0 measured; 4 filtered out; finished in 919.93s

Error: verify benchmark row count timed out

Caused by:
    deadline has elapsed

Stack backtrace:
   0: <std::backtrace::Backtrace>::create
   1: <tokio::time::error::Elapsed as anyhow::context::ext::StdError>::ext_context::<alloc::string::String>
   2: oltp_baseline::query_messages::{closure#0}
   3: oltp_baseline::run_baseline::{closure#0}
   4: oltp_baseline::oltp_baseline::{closure#0}
   5: <tokio::runtime::park::CachedParkThread>::block_on::<core::pin::Pin<&mut dyn core::future::future::Future<Output = core::result::Result<(), anyhow::Error>>>>
   6: tokio::runtime::context::runtime::enter_runtime::<<tokio::runtime::scheduler::multi_thread::MultiThread>::block_on<core::pin::Pin<&mut dyn core::future::future::Future<Output = core::result::Result<(), anyhow::Error>>>>::{closure#0}, core::result::Result<(), anyhow::Error>>
   7: <tokio::runtime::runtime::Runtime>::block_on::<core::pin::Pin<&mut dyn core::future::future::Future<Output = core::result::Result<(), anyhow::Error>>>>
   8: <oltp_baseline::oltp_baseline::{closure#0} as core::ops::function::FnOnce<()>>::call_once
   9: test::__rust_begin_short_backtrace::<core::result::Result<(), alloc::string::String>, fn() -> core::result::Result<(), alloc::string::String>>
  10: test::run_test::{closure#0}
  11: std::sys::backtrace::__rust_begin_short_backtrace::<test::run_test::{closure#1}, ()>
  12: <std::thread::lifecycle::spawn_unchecked<test::run_test::{closure#1}, ()>::{closure#1} as core::ops::function::FnOnce<()>>::call_once::{shim:vtable#0}
  13: <std::sys::thread::unix::Thread>::new::thread_start
  14: <unknown>
  15: <unknown>
error: test failed, to rerun pass `-p newerdbd --test oltp_baseline`
```
