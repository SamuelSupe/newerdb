# OrbStack MinIO connection-saturation smoke

## Result

PASS: a real read-only `newerdbd` process backed by a disposable OrbStack MinIO served every configured OLTP round and enforced the 256-connection limit.

- Finished: 2026-08-25T09:00:36Z
- Gate profile: `smoke`.
- Build profile: `release` for the daemon, CLI, and benchmark runner.
- Read-only root filesystem: `true` (daemon container inspection).
- Configured SQL connection limit: `256`; sustained authenticated SQL sessions: `256`; active workers: `64`.
- 257th authenticated protocol connection: rejected with a non-zero CLI result while all 256 sessions were held.
- Fresh authenticated connection after baseline release: succeeded.
- Verified dataset preload: `1000000` rows in `120982 ms`.
- Saturation/release gauges: `newerdb_active_connections saturated=256`, released=0`.
- Error classification: `conflict_retries=0`, `unrecovered_errors=0`, `protocol_errors=0`.
- Durable bytes under the unique MinIO prefix after the workload: `19912974`.
- Peak daemon RSS from kernel `VmRSS` samples every 10 seconds: `3903752 KiB`.

### OLTP result

| rows | connections | active | round | duration | operations | errors | TPS | p50 | p95 | p99 | read p50 | read p95 | read p99 | update p50 | update p95 | update p99 |
|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| 1000000 | 256 | 64 | 1 | 60s | 25346 | 0 | 421.13460708555033 | 96009us | 245800us | 654948us | 91918us | 193761us | 529616us | 100698us | 298719us | 655351us |

### Durable/object-store and transaction counters

| round | query errors | commits | WAL batches | WAL transactions | tx/WAL batch | object reads | object writes | object deletes | object operations/commit |
|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| 1 | 0.0 | 12689.0 | 876.0 | 12688.0 | 14.484018264840183 | 151.0 | 1777.0 | 0.0 | 0.15194262747261408 |

### Workload counter deltas from round snapshots

The following values are the exact `metrics-round-1-after.prom - metrics-round-1-before.prom` deltas. They exclude post-workload reconnect and cleanup probes.

| metric | delta |
|---|---:|
| object reads | 151 |
| object read bytes | 4785419 |
| object writes | 1777 |
| object write bytes | 5736322 |
| object deletes | 0 |
| block-cache hits | 37933 |
| block-cache misses | 31 |
| WAL batches | 876 |
| WAL transactions | 12688 |
| group-commit batches | 807 |
| maximum transactions per WAL batch | 59 |

### Build provenance

- Source checkout HEAD at run launch: `0f4d084b0e405c2b9a8b88e48964da7083c9b111` (the workspace was mounted read-only into OrbStack).
- Fresh build target: `/tmp/newerdb-h014-short-qualification-r3/build-target`; the script executed `cargo build --release --workspace` plus the release OLTP test build.
- `newerdbd` SHA-256: `ef0a963733c4fa17ece3acfea4f00f939af3b155b2d6779843bc983b3653554e`.
- Build log: `./target/h014-short-qualification-r3/build.log`.

### Short-qualification comparison

| result | workload | TPS | total p95 | interpretation |
|---|---|---:|---:|---|
| r3 candidate | 1M rows × 256 connections × 64 active × 1 × 60s | 421.135 | 245.800 ms | directional short qualification passes; formal not run |
| r1 reference | 1M rows × 256 connections × 64 active × 1 × 60s | 78.569 | 1654.463 ms | previous short-run reference |
| r2 reference | 1M rows × 256 connections × 64 active × 1 × 60s | 17.174 | 6212.982 ms | previous candidate reference |
| formal target | 10M rows × 256 connections × 64 active × 3 × 600s | >=380.483 | <=205.440 ms | formal threshold, not yet verified |

Against r1, r3 improves TPS by `436.00%` and reduces p95 by `85.14%`; against r2, TPS improves by `2352.18%` and p95 reduces by `96.04%`. The short directionality and runtime-integrity checks pass, but r3 p95 is still `40.360 ms` (`19.65%`) above the formal threshold. This is not a formal PASS and no formal long test was run.

### CPU/memory observation

```text
newerdb-saturation-node-h014-short-qualification-r3-20260825	22.31%	3.248GiB / 15.66GiB	20.74%
newerdb-saturation-minio-h014-short-qualification-r3-20260825	4.72%	310.1MiB / 15.66GiB	1.93%
```
### Raw evidence

- Baseline JSON: `./target/h014-short-qualification-r3/oltp-baseline.json`
- Baseline TSV: `./target/h014-short-qualification-r3/oltp-baseline.tsv`
- Baseline log: `./target/h014-short-qualification-r3/oltp-baseline.log`
- Saturation metrics: `./target/h014-short-qualification-r3/metrics-saturated.prom`
- Release metrics: `./target/h014-short-qualification-r3/metrics-released.prom`
- CPU/memory sample: `./target/h014-short-qualification-r3/docker-stats-saturated.tsv`
- Continuous resource samples: `./target/h014-short-qualification-r3/resource-samples.tsv`
- Resource-sampler diagnostics: `./target/h014-short-qualification-r3/resource-sampler-errors.log`
- Durable-size evidence: `./target/h014-short-qualification-r3/durable-size.json`
- 257th connection diagnostic: `./target/h014-short-qualification-r3/connection-257.log`
- Post-release reconnect diagnostic: `./target/h014-short-qualification-r3/reconnect.log`
- Cleanup check: `./target/h014-short-qualification-r3/cleanup-check.txt`

### Scope boundary

This is a short 1000000-row × 256-connection × 64-active × one-round smoke only. It is not the requested 10,000,000-row × 256-connection × 64-active × 3-round × 600-second performance gate, nor a 1 TiB or three-round regression result.
MinIO credentials, bootstrap password, and per-run object-store prefix credentials were generated/injected ephemerally and are not recorded here. The MinIO volume, network, daemon, and client containers are removed by the trap; the raw benchmark artifacts remain under the target path above for inspection.
