# OrbStack MinIO connection-saturation smoke

## Result

PASS: a real read-only `newerdbd` process backed by a disposable OrbStack MinIO served every configured OLTP round and enforced the 256-connection limit.

- Finished: 2026-08-25T08:22:03Z
- Gate profile: `smoke`.
- Build profile: `release` for the daemon, CLI, and benchmark runner.
- Read-only root filesystem: `true` (daemon container inspection).
- Configured SQL connection limit: `256`; sustained authenticated SQL sessions: `256`; active workers: `64`.
- 257th authenticated protocol connection: rejected with a non-zero CLI result while all 256 sessions were held.
- Fresh authenticated connection after baseline release: succeeded.
- Verified dataset preload: `1000000` rows in `179192 ms`.
- Saturation/release gauges: `newerdb_active_connections saturated=256`, released=0`.
- Error classification: `conflict_retries=0`, `unrecovered_errors=0`, `protocol_errors=0`.
- Durable bytes under the unique MinIO prefix after the workload: `24876758`.
- Peak daemon RSS from kernel `VmRSS` samples every 10 seconds: `2457744 KiB`.

### OLTP result

| rows | connections | active | round | duration | operations | errors | TPS | p50 | p95 | p99 | read p50 | read p95 | read p99 | update p50 | update p95 | update p99 |
|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| 1000000 | 256 | 64 | 1 | 60s | 4820 | 0 | 78.56934025937565 | 740644us | 1654463us | 1862407us | 486824us | 1071360us | 1366449us | 1112708us | 1806296us | 2061499us |

### Durable/object-store and transaction counters

| round | query errors | commits | WAL batches | WAL transactions | tx/WAL batch | object reads | object writes | object deletes | object operations/commit |
|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| 1 | 0.0 | 2417.0 | 128.0 | 2417.0 | 18.8828125 | 494.0 | 284.0 | 0.0 | 0.321886636326024 |

### Workload counter deltas from round snapshots

The following values are the exact `metrics-round-1-after.prom - metrics-round-1-before.prom` deltas. They exclude post-workload reconnect and cleanup probes.

| metric | delta |
|---|---:|
| object reads | 494 |
| object read bytes | 10514927 |
| object writes | 284 |
| object write bytes | 3147968 |
| object deletes | 0 |
| block-cache hits | 8220 |
| block-cache misses | 29 |
| WAL batches | 128 |
| WAL transactions | 2417 |
| group-commit batches | 126 |
| maximum transactions per WAL batch | 44 |

### H-014 qualification boundary

This is one current-worktree short run. It validates the runtime-integrity checks for this run, but is not a paired control/candidate comparison and therefore does not establish directional p95 improvement or unlock the formal gate. The recorded 10M baseline is directional reference only because its workload shape differs.

### CPU/memory observation

```text
newerdb-saturation-node-h014-short-qualification-r1-20260825	2.60%	1.758GiB / 15.66GiB	11.22%
newerdb-saturation-minio-h014-short-qualification-r1-20260825	18.49%	94.51MiB / 15.66GiB	0.59%
```
### Raw evidence

- Baseline JSON: `./target/h014-short-qualification-r1/oltp-baseline.json`
- Baseline TSV: `./target/h014-short-qualification-r1/oltp-baseline.tsv`
- Baseline log: `./target/h014-short-qualification-r1/oltp-baseline.log`
- Saturation metrics: `./target/h014-short-qualification-r1/metrics-saturated.prom`
- Release metrics: `./target/h014-short-qualification-r1/metrics-released.prom`
- CPU/memory sample: `./target/h014-short-qualification-r1/docker-stats-saturated.tsv`
- Continuous resource samples: `./target/h014-short-qualification-r1/resource-samples.tsv`
- Resource-sampler diagnostics: `./target/h014-short-qualification-r1/resource-sampler-errors.log`
- Durable-size evidence: `./target/h014-short-qualification-r1/durable-size.json`
- 257th connection diagnostic: `./target/h014-short-qualification-r1/connection-257.log`
- Post-release reconnect diagnostic: `./target/h014-short-qualification-r1/reconnect.log`
- Cleanup check: `./target/h014-short-qualification-r1/cleanup-check.txt`

### Scope boundary

This is a short 1000000-row × 256-connection × 64-active × one-round smoke only. It is not the requested 10,000,000-row × 256-connection × 64-active × 3-round × 600-second performance gate, nor a 1 TiB or three-round regression result.
MinIO credentials, bootstrap password, and per-run object-store prefix credentials were generated/injected ephemerally and are not recorded here. The MinIO volume, network, daemon, and client containers are removed by the trap; the raw benchmark artifacts remain under the target path above for inspection.
