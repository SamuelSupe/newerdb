## Result: FAIL

- Finished: 2026-08-24T09:51:53Z
- Failure phase: baseline-workload
- Exit status: 130
- The formal 256-connection/64-active gate did not complete all assertions.

### Failure diagnostics

- Build log: `./target/minio-oltp-formal-two-phase-20260824/build.log`
- Daemon log: `./target/minio-oltp-formal-two-phase-20260824/daemon.log`
- Baseline log: `./target/minio-oltp-formal-two-phase-20260824/oltp-baseline.log`

```text
21b63adadd2e59b268f10d438d625a6f920321e564d6f457042c91471f900d15
    Finished `release` profile [optimized] target(s) in 0.31s
     Running tests/oltp_baseline.rs (/build/release/deps/oltp_baseline-e8043d18129bdf72)

running 1 test
test oltp_baseline has been running for over 60 seconds

got 3 SIGTERM/SIGINTs, forcefully exiting
```
