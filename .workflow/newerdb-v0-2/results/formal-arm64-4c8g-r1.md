## Result: FAIL

- Finished: 2026-08-27T09:28:58Z
- Failure phase: formal-process-restart
- Exit status: 1
- The formal 256-connection/64-active gate did not complete all assertions.

### Failure diagnostics

- Build log: `target/v020-formal-4c8g-r1/build.log`
- Daemon log: `target/v020-formal-4c8g-r1/daemon.log`
- Baseline log: `target/v020-formal-4c8g-r1/oltp-baseline.log`
- Daemon container state (including OOM and exit status): `target/v020-formal-4c8g-r1/node-container-state.json`
- Baseline container state: `target/v020-formal-4c8g-r1/baseline-container-state.json`
- MinIO container state: `target/v020-formal-4c8g-r1/minio-container-state.json`
- Competing-container evidence: `target/v020-formal-4c8g-r1/environment-pressure.log`

### Baseline summary
```json
[
  {
    "round": 1,
    "operations": 74389,
    "errors": 0,
    "unrecovered_errors": 0,
    "conflict_retries": 0,
    "protocol_errors": 0,
    "sqlstate_errors": {},
    "rollback_sqlstate_errors": {},
    "metrics": {
      "query_errors_total": 0.0,
      "commits_total": 37201.0
    }
  },
  {
    "round": 2,
    "operations": 76978,
    "errors": 0,
    "unrecovered_errors": 0,
    "conflict_retries": 2,
    "protocol_errors": 0,
    "sqlstate_errors": {
      "40001": 2
    },
    "rollback_sqlstate_errors": {
      "25P01": 2
    },
    "metrics": {
      "query_errors_total": 4.0,
      "commits_total": 38487.0
    }
  },
  {
    "round": 3,
    "operations": 78489,
    "errors": 0,
    "unrecovered_errors": 0,
    "conflict_retries": 0,
    "protocol_errors": 0,
    "sqlstate_errors": {},
    "rollback_sqlstate_errors": {},
    "metrics": {
      "query_errors_total": 0.0,
      "commits_total": 39252.0
    }
  }
]
```

```text
Error: recover durable engine

Caused by:
    57P03: node is not the current lease holder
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
preload progress rows=6300000/10000000
preload progress rows=6400000/10000000
preload progress rows=6500000/10000000
preload progress rows=6600000/10000000
preload progress rows=6700000/10000000
preload progress rows=6800000/10000000
preload progress rows=6900000/10000000
preload progress rows=7000000/10000000
preload progress rows=7100000/10000000
preload progress rows=7200000/10000000
preload progress rows=7300000/10000000
preload progress rows=7400000/10000000
preload progress rows=7500000/10000000
preload progress rows=7600000/10000000
preload progress rows=7700000/10000000
preload progress rows=7800000/10000000
preload progress rows=7900000/10000000
preload progress rows=8000000/10000000
preload progress rows=8100000/10000000
preload progress rows=8200000/10000000
preload progress rows=8300000/10000000
preload progress rows=8400000/10000000
preload progress rows=8500000/10000000
preload progress rows=8600000/10000000
preload progress rows=8700000/10000000
preload progress rows=8800000/10000000
preload progress rows=8900000/10000000
preload progress rows=9000000/10000000
preload progress rows=9100000/10000000
preload progress rows=9200000/10000000
preload progress rows=9300000/10000000
preload progress rows=9400000/10000000
preload progress rows=9500000/10000000
preload progress rows=9600000/10000000
preload progress rows=9700000/10000000
preload progress rows=9800000/10000000
preload progress rows=9900000/10000000
preload progress rows=10000000/10000000
OLTP baseline complete: JSON=/results/oltp-baseline.json TSV=/results/oltp-baseline.tsv
test oltp_baseline ... ok

test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 4 filtered out; finished in 3379.84s

```
