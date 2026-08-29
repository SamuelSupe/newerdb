## Result: FAIL

- Finished: 2026-08-25T15:36:03Z
- Failure phase: baseline-workload
- Exit status: 1
- The formal 256-connection/64-active gate did not complete all assertions.

### Failure diagnostics

- Build log: `target/h014-formal-r4/build.log`
- Daemon log: `target/h014-formal-r4/daemon.log`
- Baseline log: `target/h014-formal-r4/oltp-baseline.log`
- Daemon container state (including OOM and exit status): `target/h014-formal-r4/node-container-state.json`
- Baseline container state: `target/h014-formal-r4/baseline-container-state.json`
- MinIO container state: `target/h014-formal-r4/minio-container-state.json`

```text
[2m2026-08-25T15:21:26.092729Z[0m [33m WARN[0m connection limit reached [3mpeer[0m[2m=[0m192.168.207.5:50166
[2m2026-08-25T15:22:22.686678Z[0m [33m WARN[0m will retry Stat (attempt 1) after 0.101125629s because: Unexpected (temporary) at stat => send http request

Context:
   url: http://minio:9000/newerdb/acceptance/minio-saturation-h014-formal-r4-20260825/_system/manifests/01a03983-ee5a-7630-9c60-04e5e1505a48
   called: reqwest::send
   service: s3
   path: _system/manifests/01a03983-ee5a-7630-9c60-04e5e1505a48

Source:
   error sending request for url (http://minio:9000/newerdb/acceptance/minio-saturation-h014-formal-r4-20260825/_system/manifests/01a03983-ee5a-7630-9c60-04e5e1505a48): client error (SendRequest): connection error: Connection reset by peer (os error 104)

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
preload progress rows=5400000/10000000
preload progress rows=5500000/10000000
preload progress rows=5600000/10000000
preload progress rows=5700000/10000000
preload progress rows=5800000/10000000
preload progress rows=5900000/10000000
preload progress rows=6000000/10000000
preload progress rows=6100000/10000000
preload progress rows=6200000/10000000
Error: preload benchmark rows [6234000,6235000)

Caused by:
    0: preload benchmark rows protocol request failed
    1: protocol I/O error: unexpected end of file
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
test oltp_baseline ... FAILED

failures:

failures:
    oltp_baseline

test result: FAILED. 0 passed; 1 failed; 0 ignored; 0 measured; 4 filtered out; finished in 877.27s

error: test failed, to rerun pass `-p newerdbd --test oltp_baseline`
```

### Provenance and formal decision

- Command: `NEWERDB_SATURATION_CLIENT_READ_TIMEOUT_SECS=3600 scripts/acceptance/minio-saturation-smoke.sh --formal --run-id h014-formal-r4-20260825 --results .workflow/newerdb-tail-latency-h014/results/formal-r4.md --artifact-dir target/h014-formal-r4 --cargo-home /tmp/newerdb-h014-formal-r2/cargo-home --build-target /tmp/newerdb-h014-formal-r4/build-target`.
- Workload: 10,000,000 rows, 256 connections, 64 active workers, three 600-second rounds, 1,000-row insert batches, and the script's 60-second takeover configuration. No 1 TiB run was performed because the user explicitly excluded it.
- Resource classification: the script's default `NEWERDB_SATURATION_MIN_AVAILABLE_GIB=9` was used without an override. The preceding read-only preflight measured `MemAvailable=9,707,688 KiB` against `9,437,184 KiB` required, with 16,817,168,384 Docker memory bytes, 18 CPUs, and 703,229,380 KiB repository free space. However, r4 was not isolated: `graphdb-wal-perf-writer` started at `2026-08-25T15:32:43.924Z`, after the r4 node started at `2026-08-25T15:21:20.592Z` and before the node OOM finished at `2026-08-25T15:36:00.344Z`; it reached about `7.08 GiB` during the overlap. The prior statement that r4 provided an isolated-resource decision is withdrawn. For comparison, r3's OOM window also overlapped the unrelated graphdb writer that joined at `2026-08-25T14:44:19Z` and consumed about `6.45 GiB`.
- Environment/source: OrbStack Docker server 29.4.0; `rust:1.97.1-bookworm`; r2 Cargo cache and new r4 build target; `HEAD=d0451dc6dca980fbc71610636808d419d11fb8f1` plus the uncommitted candidate changes present at launch.
- Reached checks: readiness, all 256 held sessions, 257th-connection rejection, and cleanup. Preload reached `[6234000,6235000)` after `877.27s`; no workload round, reconnect, takeover, or H-014 TPS/p95 measurement started.
- Failure evidence: `node-container-state.json` records `Status=exited`, `OOMKilled=true`, `ExitCode=137`; `baseline-container-state.json` records `ExitCode=101`, `OOMKilled=false`; `minio-container-state.json` records MinIO still running at capture. The daemon log has one retryable MinIO connection reset and no panic. Resource sampling recorded a node RSS peak of `5,624,672 KiB`; cleanup verification has no remaining matching containers, networks, or volumes.
- Environment classification: `environment-contaminated`. The node OOM occurred while the unrelated `graphdb-wal-perf-writer` was active at approximately `7.08 GiB`, so this attempt is not an isolated product-capacity verdict.
- Decision: `NOT_ACCEPTED` for the script attempt, with the latest formal gate `BLOCKED` by the contaminated external resource matrix. Formal latency/TPS thresholds remain unmeasured; no product-capacity or optimization claim is established. No retry or workload reduction was performed. Raw evidence remains under `target/h014-formal-r4`.
