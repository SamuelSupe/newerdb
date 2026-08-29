# 512 KiB SST block diagnostic — 4C8G arm64

## Result: NOT_COMPLETED

This is a diagnostic run only, not formal v0.2 release evidence. The run did
not reach the 120-second OLTP workload, so it cannot establish TPS, latency,
cache behavior under point reads, or object-read amplification.

## Command and scope

Exact command:

```text
NEWERDB_SATURATION_ROWS=10000000 NEWERDB_SATURATION_ROUNDS=1 \
NEWERDB_SATURATION_NODE_CPUS=4 NEWERDB_SATURATION_NODE_MEMORY=8g \
scripts/acceptance/minio-saturation-smoke.sh --duration-secs 120 \
  --run-id v020-sst-512k-diagnostic-4c8g-r1-20260827 \
  --results .workflow/newerdb-v0-2/results/sst-512k-diagnostic-4c8g-r1.md \
  --artifact-dir target/v020-sst-512k-diagnostic-4c8g-r1 \
  --cargo-home /tmp/newerdb-v020/cargo-home \
  --build-target /tmp/newerdb-v020/build-target
```

Contract requested: arm64, exact 4 CPU/8 GiB NewerDB cgroup, 10,000,000
preloaded rows, 256 held connections, 64 active workers, one 120-second
round, MinIO backend, 257th-connection rejection and reconnect/cleanup probes.

The daemon image used the current `TARGET_SST_BLOCK_BYTES = 512 KiB` build.

## Execution outcome

- Build: PASS (release binary and OLTP baseline built in OrbStack).
- Script syntax: PASS (`bash -n scripts/acceptance/minio-saturation-smoke.sh`).
- Focused compile/test: PASS (`cargo test -p newerdb-engine --test mvcc_retention`; 7 passed).
- NewerDB readiness: PASS.
- Exact container resources: PASS (`NanoCpus=4000000000`, `Memory=8589934592`,
  `MemorySwap=8589934592`, read-only root filesystem).
- 256 connections held: PASS.
- 257th connection rejection: PASS (client failed with protocol connection
  reset; see `connection-257.log`).
- Preload: INCOMPLETE. The baseline reached 9,500,000/10,000,000 rows before
  the harness preparation budget expired with status 124.
- OLTP workload: NOT_STARTED; no `oltp-baseline.json` was produced.
- Reconnect: NOT_MEASURED (the baseline never released its sessions).
- OOM: false in the captured node state; the node remained running.
- Cleanup: PASS; no run-specific containers, network, or volume remained.

The smoke harness has a fixed 1,800-second non-formal preparation budget. With
the 512 KiB block build, the 10M-row preload did not finish within that budget,
so this run ended before the diagnostic workload began. This is a preparation
time observation, not a throughput or latency result.

## Required workload metrics

| Metric | Result |
| --- | --- |
| TPS | NOT_MEASURED |
| p50 / p95 / p99 | NOT_MEASURED |
| Read p95 / update p95 | NOT_MEASURED |
| Workload errors / unrecovered errors / protocol errors | NOT_MEASURED |
| Cache hit / miss increment | NOT_MEASURED (pre-saturation snapshot was 0 / 0) |
| Workload object reads / read bytes | NOT_MEASURED |
| Peak workload RSS | NOT_MEASURED (preload peak sample about 4.11 GiB) |

## Evidence

All raw evidence is under:
`target/v020-sst-512k-diagnostic-4c8g-r1/`

- `oltp-baseline.log`: preload progress ending at 9.5M rows.
- `metrics-saturated.prom`: readiness, 256 active connections, 257th probe
  setup, and pre-workload counters.
- `resource-samples.tsv`: 4C8G node RSS/CPU and MinIO samples; captured peak
  node sample was about 4.11 GiB and `OOMKilled=false`.
- `node-resource-config.json`: exact cgroup resource evidence.
- `node-container-state.json`, `baseline-container-state.json`,
  `minio-container-state.json`: terminal container state snapshots.
- `connection-257.log`: rejected 257th connection diagnostic.
- `cleanup-check.txt`: empty run-specific container/network/volume listings.
- `daemon.log`: daemon-side saturation warning.

## Follow-up

To obtain the intended object-read/cache comparison, the harness needs an
authorized longer preload budget or a separately recorded preload phase; the
same 10M/4C8G workload must then run for the requested 120 seconds. This
report must not be promoted to formal or short qualification evidence.
