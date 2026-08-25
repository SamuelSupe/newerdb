## Result: FAIL

- Finished: 2026-08-25T09:49:52Z
- Failure phase: baseline-workload
- Exit status: 1
- The formal 256-connection/64-active gate did not complete all assertions.

### Failure diagnostics

- Build log: `./target/h014-formal-r2/build.log`
- Daemon log: `./target/h014-formal-r2/daemon.log`
- Baseline log: `./target/h014-formal-r2/oltp-baseline.log`

```text
c6235fae77bdd022214068b3241bcd8d9856ad47a8f5b0a5890ccfe48bd63f1d
    Finished `release` profile [optimized] target(s) in 0.17s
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

test result: FAILED. 0 passed; 1 failed; 0 ignored; 0 measured; 4 filtered out; finished in 1193.30s

error: test failed, to rerun pass `-p newerdbd --test oltp_baseline`
```

## Formal gate decision

`NOT_ACCEPTED` — the exact formal workload did not reach its first measured
round. The first failing phase was `baseline-workload`, so no latency/TPS
threshold, release/reconnect, or takeover claim can be made from this run.

### Execution provenance

- Run ID: `h014-formal-r2-20260825`.
- Workload: `10,000,000` rows, `256` connections, `64` active workers,
  `3 × 600s`, batch rows `1000`.
- OrbStack Docker server: `29.4.0`; build image: `rust:1.97.1-bookworm`.
- Fresh isolated build inputs: Cargo home
  `/tmp/newerdb-h014-formal-r2/cargo-home`; target
  `/tmp/newerdb-h014-formal-r2/build-target`.
- Source revision at launch: `0f4d084b0e405c2b9a8b88e48964da7083c9b111`;
  workspace dirty count at launch: `69`.
- Daemon binary SHA-256: `c6235fae77bdd022214068b3241bcd8d9856ad47a8f5b0a5890ccfe48bd63f1d`.
- The acceptance script `--syntax-only` check passed (exit `0`). The command
  explicitly set `NEWERDB_SATURATION_CLIENT_READ_TIMEOUT_SECS=3600`; the
  generated daemon config therefore used `client_read_timeout_seconds=3600`.
  The daemon was started with `RUST_LOG=warn`; the retained daemon log includes
  a `WARN connection limit reached` record, confirming the warn filter was
  active.
- Exact invocation used the `--formal` profile with the values above and wrote
  raw evidence to `target/h014-formal-r2`.

### Assertions reached before failure

- The daemon readiness check passed.
- All `256` SQL sessions were held.
- The `257th` connection was rejected with a non-zero CLI result; its retained
  diagnostic is `target/h014-formal-r2/connection-257.log`.
- The daemon container read-only-rootfs inspection passed.
- Resource sampler diagnostics were empty; peak sampled daemon RSS was
  `4,324,128 KiB`.
- Cleanup completed; `target/h014-formal-r2/cleanup-check.txt` contains no
  remaining container, network, or volume entries.

### First failure and omitted gates

The detached OLTP baseline failed after `1193.30s` while preloading benchmark
rows: `preload benchmark rows protocol request failed`, caused by protocol
I/O `unexpected end of file`. The baseline test summary was `0 passed, 1
failed` (four filtered tests), exit status `101`, and the acceptance script
returned exit status `1`. No formal round JSON/TSV was produced, so p50/p95/p99,
TPS, object/WAL/cache deltas, and the formal median thresholds are unmeasured.
Release/reconnect and the `<=60s` takeover probe were not reached. Per the
formal-r2 instruction, no retry or workload reduction was performed.
