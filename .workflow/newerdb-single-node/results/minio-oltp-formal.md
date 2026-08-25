## Result: FAIL

- Finished: 2026-08-24T07:22:47Z
- Failure phase: baseline-workload
- Exit status: 1
- The formal 256-connection/64-active gate did not complete all assertions.

### Failure diagnostics

- Build log: `./target/minio-oltp-formal-1787555556-18422/build.log`
- Daemon log: `./target/minio-oltp-formal-1787555556-18422/daemon.log`
- Baseline log: `./target/minio-oltp-formal-1787555556-18422/oltp-baseline.log`

```text
13c007fcd2606b3d8d73d1054f2687a1aa4d882fe600df719d158f7978e661e6
    Finished `release` profile [optimized] target(s) in 0.13s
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

test result: FAILED. 0 passed; 1 failed; 0 ignored; 0 measured; 4 filtered out; finished in 599.20s

error: test failed, to rerun pass `-p newerdbd --test oltp_baseline`
```
