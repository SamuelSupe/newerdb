# r27 single-CAS lease-renewal diagnostic

## Disposition

- Execution: **FAIL**.
- Release/diagnostic disposition: **NOT_ACCEPTED / ENVIRONMENT_SUSPENDED**.
- This run is invalid for product-performance attribution and cannot be used to evaluate the single-CAS lease-renewal optimization.

The non-formal diagnostic was configured for 10,000,000 preload rows, 256 held connections, 64 active connections, and one 120-second workload round. It failed during preload before a workload round or a complete acceptance assertion set was produced.

## Evidence summary

| Item | Evidence | Result |
| --- | --- | --- |
| Baseline process | Started `2026-08-28T18:46:35.957218264Z`; container state finished `2026-08-29T00:06:33.380754892Z` with exit code 101 | Execution failure |
| Test runtime | `oltp_baseline` reported `finished in 622.58s` | Runtime and wall-clock evidence are discontinuous |
| Last telemetry | `resource-samples.tsv` contains 43 data samples; last epoch `1787943384` = `2026-08-28T18:56:24Z` | No samples for about 5h10m before process failure |
| Failure point | Preload timed out at rows `[4641000,4642000)` with `deadline has elapsed` | Preload stopped at about 4.641M/10M |
| Resume-side daemon event | At `2026-08-29T00:06:39.813068Z`, daemon logged `lease renewal failed; node fenced itself`, error `57P03: node is not the current lease holder` | Consistent with the post-gap environment interruption; causality is not isolated |
| Resource/pressure | Node and MinIO state both report `OOMKilled=false`; `resource-sampler-errors.log` and `environment-pressure.log` are empty | No recorded OOM or pressure evidence |
| Cleanup | `cleanup-check.txt` contains only the three section headers and no entries | No recorded run-container, custom-network, or volume residue |

The gap between the final sample and the baseline failure, followed by the fencing event after the gap, makes this an environment-suspended execution. Because there is no continuous telemetry across that interval, the timeout and fencing event must not be attributed to the lease-renewal code or to product performance.

## Relevant excerpts

From `target/v020-single-cas-renewal-diagnostic-4c8g-r27/daemon.log`:

```text
2026-08-29T00:06:39.813068Z WARN lease renewal failed; node fenced itself error=57P03: node is not the current lease holder
```

From `target/v020-single-cas-renewal-diagnostic-4c8g-r27/oltp-baseline.log`:

```text
Error: preload benchmark rows [4641000,4642000)
Caused by:
    0: preload benchmark rows timed out
    1: deadline has elapsed
test oltp_baseline ... FAILED
test result: FAILED. 0 passed; 1 failed; 0 ignored; 0 measured; 4 filtered out; finished in 622.58s
```

The 257th-connection probe recorded a protocol handshake reset in `target/v020-single-cas-renewal-diagnostic-4c8g-r27/connection-257.log`; since the run failed before the complete assertion sequence, it is not counted as a completed release-gate result.

## What was not measured

- No complete 10M preload, 120-second workload, TPS, p50, p95, p99, round variation, or workload error result.
- No `oltp-baseline.json` or `oltp-baseline.tsv` was produced.
- No valid conclusion about the single-CAS renewal optimization, lease-renewal I/O reduction, or product capacity can be drawn.
- No formal run, retry, or same-node recovery claim was made.

## Implementation context (not run evidence)

The current lease contract in `crates/newerdb-storage/src/lease.rs:11-34` is TTL 30s, renewal cadence 10s, safety window 5s, and clock-skew allowance 5s. `renew` passes the token's existing ETag directly to the conditional write path (`crates/newerdb-storage/src/lease.rs:206-266`); this is the candidate under this diagnostic. The post-gap `57P03` log cannot validate or invalidate that change.

## Artifact index

All raw evidence is under `target/v020-single-cas-renewal-diagnostic-4c8g-r27/`:

- `build.log`
- `daemon.log`
- `oltp-baseline.log`
- `node-container-state.json`
- `baseline-container-state.json`
- `minio-container-state.json`
- `node-resource-config.json`
- `resource-samples.tsv`
- `docker-stats-saturated.tsv`
- `connection-257.log`
- `resource-sampler-errors.log`
- `environment-pressure.log`
- `cleanup-check.txt`
