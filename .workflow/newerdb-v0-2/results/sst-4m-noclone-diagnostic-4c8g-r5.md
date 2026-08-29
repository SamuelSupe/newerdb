# 4MiB SST + point-lookup no-clone diagnostic — r5

## Result: NOT_ACCEPTED / ENVIRONMENT_INTERRUPTED

This is not v0.2 release evidence and must not be interpreted as a product
failure or performance result.

Run id: `v020-sst-4m-noclone-diagnostic-4c8g-r5-20260827`.

The exact 4C8G arm64, 10M-row, 256-connection, 64-active, one-round
diagnostic was wrapped with `caffeinate -dimsu`. Preload reached approximately
8.3M rows, then the continuous competing-container sentinel terminated the
run with status `123`. Its evidence records:

```text
timestamp_epoch=1787834986
reverent_ptolemy  1259.74%  1.239GiB / 15.66GiB
```

The environment interruption occurred before any OLTP round. Consequently,
TPS, p50, p95, p99, read/update latency, cache deltas, and object-read
workload deltas are unavailable. No product attribution is valid.

## Evidence summary

- Build and NewerDB readiness: passed.
- Exact cgroup contract: `NanoCpus=4000000000`, `Memory=8589934592`,
  `MemorySwap=8589934592`, read-only root filesystem.
- 256 sessions held: passed.
- 257th connection rejection: passed.
- Preload progress at interruption: `8,300,000 / 10,000,000` rows.
- Baseline/OLTP round: not started; no round metrics exist.
- Peak sampled daemon RSS: `4,243,996 KiB` (4.047 GiB).
- Minimum sampled `MemAvailable`: `4,387,928 KiB` (4.185 GiB).
- OOM: false in captured node/baseline/MinIO state.
- Host power check: no `Sleep`, `Wake`, `DarkWake`, or `Clamshell` event was
  found in the r5 window `20:29:00–20:49:59 +0800`; see the raw check below.
- Cleanup: passed; run-specific containers, network, and volume listings are
  empty after cleanup.

The r5 interruption is therefore attributable to external competing
container pressure, not to an observed NewerDB behavior. The daemon's
preload behavior remains unqualified by this run.

## Candidate status

The 512KiB SST block-size candidate remains rejected for formal performance.
The point-lookup no-clone change remains retained and was covered by the
focused durable tests (16 passed, 0 failed, 21 filtered). This r5 run used the
retained no-clone change with the 4MiB block size.

## Raw evidence

Raw evidence is under `target/v020-sst-4m-noclone-diagnostic-4c8g-r5/`:

- `environment-pressure.log`: sentinel termination evidence above.
- `oltp-baseline.log`: preload progress through approximately 8.3M rows.
- `resource-samples.tsv`: RSS, CPU, and available-memory samples.
- `node-resource-config.json`: exact 4C8G contract.
- `node-container-state.json`, `baseline-container-state.json`,
  `minio-container-state.json`: state and OOM evidence.
- `connection-257.log`: connection-limit probe.
- `metrics-saturated.prom`: readiness and held-session gauges.
- `host-power-check.txt`: read-only pmset check for the r5 window.
- `cleanup-check.txt`: empty post-cleanup run-specific listings.

The intentionally excluded 1 TiB scenario is not part of this diagnostic or
the v0.2 scope.
