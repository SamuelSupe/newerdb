## Result: FAIL

- Finished: 2026-08-24T12:08:04Z
- Failure phase: report
- Exit status: 1
- The formal 256-connection/64-active gate did not complete all assertions.

### Failure diagnostics

- Build log: `./target/minio-oltp-formal-detached-cache-20260824/build.log`
- Daemon log: `./target/minio-oltp-formal-detached-cache-20260824/daemon.log`
- Baseline log: `./target/minio-oltp-formal-detached-cache-20260824/oltp-baseline.log`

### Baseline summary
```json
[
  {
    "round": 1,
    "operations": 259395,
    "errors": 0,
    "unrecovered_errors": 0,
    "conflict_retries": 0,
    "protocol_errors": 0,
    "sqlstate_errors": {},
    "rollback_sqlstate_errors": {},
    "metrics": {
      "query_errors_total": 0.0,
      "commits_total": 129694.0
    }
  },
  {
    "round": 2,
    "operations": 233476,
    "errors": 0,
    "unrecovered_errors": 0,
    "conflict_retries": 0,
    "protocol_errors": 0,
    "sqlstate_errors": {},
    "rollback_sqlstate_errors": {},
    "metrics": {
      "query_errors_total": 0.0,
      "commits_total": 116736.0
    }
  },
  {
    "round": 3,
    "operations": 255951,
    "errors": 0,
    "unrecovered_errors": 0,
    "conflict_retries": 0,
    "protocol_errors": 0,
    "sqlstate_errors": {},
    "rollback_sqlstate_errors": {},
    "metrics": {
      "query_errors_total": 0.0,
      "commits_total": 127962.0
    }
  }
]
```

```text
d244eb0de197fa1451928c3535ec69b1d692de2de506b78f2c94b8c7ac492808
    Finished `release` profile [optimized] target(s) in 0.15s
     Running tests/oltp_baseline.rs (/build/release/deps/oltp_baseline-e8043d18129bdf72)

running 1 test
test oltp_baseline has been running for over 60 seconds
OLTP baseline complete: JSON=/results/oltp-baseline.json TSV=/results/oltp-baseline.tsv
test oltp_baseline ... ok

test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 4 filtered out; finished in 2644.75s

```
