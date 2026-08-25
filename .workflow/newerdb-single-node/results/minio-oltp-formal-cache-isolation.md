## Result: FAIL

- Finished: 2026-08-24T11:15:12Z
- Failure phase: baseline-workload
- Exit status: 1
- The formal 256-connection/64-active gate did not complete all assertions.

### Failure diagnostics

- Build log: `./target/minio-oltp-formal-cache-isolation-20260824/build.log`
- Daemon log: `./target/minio-oltp-formal-cache-isolation-20260824/daemon.log`
- Baseline log: `./target/minio-oltp-formal-cache-isolation-20260824/oltp-baseline.log`

```text
384fd9b549cc1b1c72a1f401fb80ec24d447e44792f0f7c5fa6638219b5571bd
    Finished `release` profile [optimized] target(s) in 0.13s
     Running tests/oltp_baseline.rs (/build/release/deps/oltp_baseline-e8043d18129bdf72)

running 1 test
test oltp_baseline has been running for over 60 seconds
time="2026-08-24T19:15:12+08:00" level=error msg="error waiting for container: unexpected EOF"
```
