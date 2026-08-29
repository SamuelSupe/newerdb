## Result: FAIL

- Finished: 2026-08-25T14:49:36Z
- Failure phase: baseline-workload
- Exit status: 1
- The formal 256-connection/64-active gate did not complete all assertions.

### Failure diagnostics

- Build log: `target/h014-formal-r3/build.log`
- Daemon log: `target/h014-formal-r3/daemon.log`
- Baseline log: `target/h014-formal-r3/oltp-baseline.log`
- Daemon container state (including OOM and exit status): `target/h014-formal-r3/node-container-state.json`
- Baseline container state: `target/h014-formal-r3/baseline-container-state.json`
- MinIO container state: `target/h014-formal-r3/minio-container-state.json`

```text
[2m2026-08-25T14:36:17.592577Z[0m [33m WARN[0m connection limit reached [3mpeer[0m[2m=[0m192.168.207.5:52522
[2m2026-08-25T14:37:14.001204Z[0m [33m WARN[0m will retry Stat (attempt 1) after 0.123376176s because: Unexpected (temporary) at stat => send http request

Context:
   url: http://minio:9000/newerdb/acceptance/minio-saturation-h014-formal-r3-20260825/_system/manifests/01a0395a-998b-7551-94a4-8dfbddffca4b
   called: reqwest::send
   service: s3
   path: _system/manifests/01a0395a-998b-7551-94a4-8dfbddffca4b

Source:
   error sending request for url (http://minio:9000/newerdb/acceptance/minio-saturation-h014-formal-r3-20260825/_system/manifests/01a0395a-998b-7551-94a4-8dfbddffca4b): client error (SendRequest): connection error: Connection reset by peer (os error 104)

preload progress rows=900000/10000000
preload progress rows=1000000/10000000
preload progress rows=1100000/10000000
preload progress rows=1200000/10000000
preload progress rows=1300000/10000000
preload progress rows=1400000/10000000
preload progress rows=1500000/10000000
preload progress rows=1600000/10000000
preload progress rows=1700000/10000000
preload progress rows=1800000/10000000
preload progress rows=1900000/10000000
preload progress rows=2000000/10000000
preload progress rows=2100000/10000000
preload progress rows=2200000/10000000
preload progress rows=2300000/10000000
preload progress rows=2400000/10000000
preload progress rows=2500000/10000000
preload progress rows=2600000/10000000
preload progress rows=2700000/10000000
preload progress rows=2800000/10000000
preload progress rows=2900000/10000000
preload progress rows=3000000/10000000
preload progress rows=3100000/10000000
preload progress rows=3200000/10000000
preload progress rows=3300000/10000000
preload progress rows=3400000/10000000
preload progress rows=3500000/10000000
preload progress rows=3600000/10000000
preload progress rows=3700000/10000000
preload progress rows=3800000/10000000
preload progress rows=3900000/10000000
preload progress rows=4000000/10000000
preload progress rows=4100000/10000000
preload progress rows=4200000/10000000
preload progress rows=4300000/10000000
preload progress rows=4400000/10000000
preload progress rows=4500000/10000000
preload progress rows=4600000/10000000
preload progress rows=4700000/10000000
preload progress rows=4800000/10000000
preload progress rows=4900000/10000000
preload progress rows=5000000/10000000
preload progress rows=5100000/10000000
preload progress rows=5200000/10000000
preload progress rows=5300000/10000000
Error: preload benchmark rows [5377000,5378000)

Caused by:
    0: preload benchmark rows protocol request failed
    1: protocol I/O error: unexpected end of file
test oltp_baseline ... FAILED

failures:

failures:
    oltp_baseline

    2: unexpected end of file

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
test result: FAILED. 0 passed; 1 failed; 0 ignored; 0 measured; 4 filtered out; finished in 797.42s

error: test failed, to rerun pass `-p newerdbd --test oltp_baseline`
```

### Provenance and formal decision

- Command: `NEWERDB_SATURATION_CLIENT_READ_TIMEOUT_SECS=3600 scripts/acceptance/minio-saturation-smoke.sh --formal --run-id h014-formal-r3-20260825 --results .workflow/newerdb-tail-latency-h014/results/formal-r3.md --artifact-dir target/h014-formal-r3 --cargo-home /tmp/newerdb-h014-formal-r2/cargo-home --build-target /tmp/newerdb-h014-formal-r3/build-target`.
- Workload: 10,000,000 rows, 256 connections, 64 active workers, three 600-second rounds, 1,000-row insert batches, and the script's 60-second takeover configuration. No 1 TiB run was performed because the user explicitly excluded it.
- Environment: OrbStack Docker server 29.4.0; release build and baseline ran from `rust:1.97.1-bookworm`; MinIO used the disposable acceptance image and object prefix for `h014-formal-r3-20260825`; the r2 Cargo cache and a new r3 build target were used.
- Source state: `HEAD=d0451dc6dca980fbc71610636808d419d11fb8f1` plus the uncommitted candidate changes present in `crates/newerdb-engine/src/engine.rs`, `crates/newerdb-engine/src/mvcc.rs`, and `scripts/acceptance/minio-saturation-smoke.sh` at launch.
- Reached checks: readiness, all 256 held sessions, 257th-connection rejection, and cleanup. The baseline failed at rows `[5377000,5378000)` after `797.42s`; no workload round started, so there are no TPS, p50/p95/p99, reconnect, or takeover values to compare with H-014 thresholds (`median TPS >=380.483`, `median p95 <=205.44 ms`).
- Failure evidence: `node-container-state.json` records `Status=exited`, `OOMKilled=true`, `ExitCode=137`; `baseline-container-state.json` records `ExitCode=101`, `OOMKilled=false`; `minio-container-state.json` records MinIO still running at capture. The daemon log has the expected connection-limit warning and one retryable MinIO connection reset, with no panic. Resource sampling recorded a pre-kill node RSS peak of `3,959,260 KiB` and no sampler errors.
- Environment classification: `environment-contaminated`. The unrelated `graphdb-v120-start-barrier-writer` joined after the NewerDB node started, at approximately `2026-08-25T14:44:19Z`, and reached about `6.45 GiB` while overlapping the node OOM window. The observed node OOM is therefore not an isolated product-capacity verdict.
- Decision: `NOT_ACCEPTED` for the script attempt, with the formal gate `BLOCKED` pending a clean resource window. The formal latency/TPS gate is unmeasured, and this attempt must not be used as an isolated product-capacity conclusion. No retry or workload reduction was performed. Raw evidence remains under `target/h014-formal-r3`.
