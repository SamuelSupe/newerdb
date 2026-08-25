## Result: FAIL

- Finished: 2026-08-24T13:20:55Z
- Failure phase: report
- Exit status: 1
- The formal 256-connection/64-active gate did not complete all assertions.

### Failure diagnostics

- Build log: `./target/minio-oltp-formal-median-stability-20260824/build.log`
- Daemon log: `./target/minio-oltp-formal-median-stability-20260824/daemon.log`
- Baseline log: `./target/minio-oltp-formal-median-stability-20260824/oltp-baseline.log`

### Baseline summary
```json
[
  {
    "round": 1,
    "operations": 18240,
    "errors": 0,
    "unrecovered_errors": 0,
    "conflict_retries": 0,
    "protocol_errors": 0,
    "sqlstate_errors": {},
    "rollback_sqlstate_errors": {},
    "metrics": {
      "query_errors_total": 0.0,
      "commits_total": 9120.0
    }
  },
  {
    "round": 2,
    "operations": 259658,
    "errors": 0,
    "unrecovered_errors": 0,
    "conflict_retries": 1,
    "protocol_errors": 0,
    "sqlstate_errors": {
      "40001": 1
    },
    "rollback_sqlstate_errors": {
      "25P01": 1
    },
    "metrics": {
      "query_errors_total": 2.0,
      "commits_total": 129823.0
    }
  },
  {
    "round": 3,
    "operations": 248267,
    "errors": 0,
    "unrecovered_errors": 0,
    "conflict_retries": 1,
    "protocol_errors": 0,
    "sqlstate_errors": {
      "40001": 1
    },
    "rollback_sqlstate_errors": {
      "25P01": 1
    },
    "metrics": {
      "query_errors_total": 2.0,
      "commits_total": 124134.0
    }
  }
]
```

```text
8c6c8e1a0c4bda2a331ed0718556dc5aad2369e237fd5a45113bba195b2918f2
    Finished `release` profile [optimized] target(s) in 0.13s
     Running tests/oltp_baseline.rs (/build/release/deps/oltp_baseline-e8043d18129bdf72)

running 1 test
test oltp_baseline has been running for over 60 seconds
OLTP baseline complete: JSON=/results/oltp-baseline.json TSV=/results/oltp-baseline.tsv
test oltp_baseline ... ok

test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 4 filtered out; finished in 2672.68s

```
