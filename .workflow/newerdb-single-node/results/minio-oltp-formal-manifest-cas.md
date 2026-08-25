## Result: FAIL

- Finished: 2026-08-24T10:41:30Z
- Failure phase: report
- Exit status: 1
- The formal 256-connection/64-active gate did not complete all assertions.

### Failure diagnostics

- Build log: `./target/minio-oltp-formal-manifest-cas-20260824/build.log`
- Daemon log: `./target/minio-oltp-formal-manifest-cas-20260824/daemon.log`
- Baseline log: `./target/minio-oltp-formal-manifest-cas-20260824/oltp-baseline.log`

### Baseline summary
```json
[
  {
    "round": 1,
    "operations": 184517,
    "errors": 0,
    "unrecovered_errors": 0,
    "conflict_retries": 0,
    "protocol_errors": 0,
    "sqlstate_errors": {},
    "rollback_sqlstate_errors": {},
    "metrics": {
      "query_errors_total": 0.0,
      "commits_total": 92255.0
    }
  },
  {
    "round": 2,
    "operations": 175554,
    "errors": 0,
    "unrecovered_errors": 0,
    "conflict_retries": 0,
    "protocol_errors": 0,
    "sqlstate_errors": {},
    "rollback_sqlstate_errors": {},
    "metrics": {
      "query_errors_total": 0.0,
      "commits_total": 87777.0
    }
  },
  {
    "round": 3,
    "operations": 172721,
    "errors": 0,
    "unrecovered_errors": 0,
    "conflict_retries": 0,
    "protocol_errors": 0,
    "sqlstate_errors": {},
    "rollback_sqlstate_errors": {},
    "metrics": {
      "query_errors_total": 0.0,
      "commits_total": 86364.0
    }
  }
]
```

```text
c448845af4ff5e00e06a98edff40cf891952ee6bfa631e4c13a3bfd9fb588e29
    Finished `release` profile [optimized] target(s) in 0.13s
     Running tests/oltp_baseline.rs (/build/release/deps/oltp_baseline-e8043d18129bdf72)

running 1 test
test oltp_baseline has been running for over 60 seconds
OLTP baseline complete: JSON=/results/oltp-baseline.json TSV=/results/oltp-baseline.tsv
test oltp_baseline ... ok

test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 4 filtered out; finished in 2659.21s

```
