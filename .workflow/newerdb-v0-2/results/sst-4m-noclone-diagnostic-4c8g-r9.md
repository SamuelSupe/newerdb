# v0.2 4C8G SST 4MiB/no-clone diagnostic — r9

## Disposition

`NOT_ACCEPTED / ENVIRONMENT_UNDERSIZED`

- Run ID: `v020-sst-4m-noclone-diagnostic-4c8g-r9-20260827`
- Finished: `2026-08-27T13:43:40Z`
- Host wrapper: `caffeinate -dimsu orb -m newerdb-v020-perf ...`
- Target: arm64/aarch64, current 4MiB SST/no-clone code, 10,000,000 rows,
  256 connections, 64 active workers, one 120-second round.
- NewerDB container contract: `NanoCpus=4000000000`, `Memory=8589934592`,
  `MemorySwap=8589934592`, `ReadonlyRootfs=true`.

The dedicated VM's top cgroup reported `cpu.max=600000 100000`, i.e. a
6-CPU quota. With the requested NewerDB container pinned to 4 CPUs, only two
quota CPUs remained for the 64-worker client, MinIO, and VM/system work. The
run was stopped during preload on this environment-sizing basis; no OLTP
round completed. The result has no TPS or latency attribution and is not a
product or capacity failure.

## Observed progress before the stop

- CA-enabled release build completed; `newerdbd` became ready.
- 256 authenticated sessions were held and the 257th connection was rejected.
- Preload reached `1,800,000 / 10,000,000` rows.
- No workload round completed; TPS, p50/p95/p99, error totals, and durable
  workload counters are unavailable.
- Captured node/baseline/MinIO states had `OOMKilled=false`; they were
  running when the stop signal was handled.

These observations are diagnostic only. They do not qualify the 10M-row
performance gate.

## Cleanup and retained evidence

The run-specific cleanup trap completed. The retained
`target/v020-sst-4m-noclone-diagnostic-4c8g-r9/cleanup-check.txt` has empty
`containers-after-cleanup`, `networks-after-cleanup`, and
`volumes-after-cleanup` sections; `docker ps -a` is empty afterward. No
unrelated VM workloads were stopped.

Raw evidence is retained under
`target/v020-sst-4m-noclone-diagnostic-4c8g-r9/`:

- `build.log`: CA-enabled release build output;
- `node-resource-config.json`: exact NewerDB 4C8G/read-only contract;
- `metrics-saturated.prom`, `connection-257.log`: readiness and
  256/257-connection observations;
- `oltp-baseline.log`: preload progress through 1.8M rows;
- `resource-samples.tsv`, `docker-stats-saturated.tsv`: resource samples;
- `environment-pressure.log`: empty competing-container sentinel output;
- `node-container-state.json`, `baseline-container-state.json`,
  `minio-container-state.json`: captured state/OOM evidence;
- `cleanup-check.txt`: empty post-cleanup resource listings.

No credentials were recorded. This report must not be used as v0.2
acceptance, performance, or capacity evidence. A qualifying rerun requires a
dedicated environment with at least an 8-CPU top quota while retaining the
exact 4C8G NewerDB cgroup.
