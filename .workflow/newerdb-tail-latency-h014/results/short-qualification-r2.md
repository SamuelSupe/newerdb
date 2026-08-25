# OrbStack MinIO connection-saturation smoke

## Result

PASS: a real read-only `newerdbd` process backed by a disposable OrbStack MinIO served every configured OLTP round and enforced the 256-connection limit.

- Finished: 2026-08-25T08:48:52Z
- Gate profile: `smoke`.
- Build profile: `release` for the daemon, CLI, and benchmark runner.
- Read-only root filesystem: `true` (daemon container inspection).
- Configured SQL connection limit: `256`; sustained authenticated SQL sessions: `256`; active workers: `64`.
- 257th authenticated protocol connection: rejected with a non-zero CLI result while all 256 sessions were held.
- Fresh authenticated connection after baseline release: succeeded.
- Verified dataset preload: `1000000` rows in `156280 ms`.
- Saturation/release gauges: `newerdb_active_connections saturated=256`, released=0`.
- Error classification: `conflict_retries=0`, `unrecovered_errors=0`, `protocol_errors=0`.
- Durable bytes under the unique MinIO prefix after the workload: `18417721`.
- Peak daemon RSS from kernel `VmRSS` samples every 10 seconds: `3055412 KiB`.

### OLTP result

| rows | connections | active | round | duration | operations | errors | TPS | p50 | p95 | p99 | read p50 | read p95 | read p99 | update p50 | update p95 | update p99 |
|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| 1000000 | 256 | 64 | 1 | 60s | 1067 | 0 | 17.17391332350871 | 3737745us | 6212982us | 7232718us | 2209391us | 4400400us | 5156326us | 5168160us | 7139656us | 7558229us |

### Durable/object-store and transaction counters

| round | query errors | commits | WAL batches | WAL transactions | tx/WAL batch | object reads | object writes | object deletes | object operations/commit |
|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| 1 | 0.0 | 536.0 | 33.0 | 451.0 | 13.666666666666666 | 320.0 | 96.0 | 0.0 | 0.7761194029850746 |

### Workload counter deltas from round snapshots

The following values are the exact `metrics-round-1-after.prom - metrics-round-1-before.prom` deltas. They exclude post-workload reconnect and cleanup probes.

| metric | delta |
|---|---:|
| object reads | 320 |
| object read bytes | 8361532 |
| object writes | 96 |
| object write bytes | 5723218 |
| object deletes | 0 |
| block-cache hits | 1280 |
| block-cache misses | 23 |
| WAL batches | 33 |
| WAL transactions | 451 |
| group-commit batches | 31 |
| maximum transactions per WAL batch | 49 |

### Build provenance

- Source checkout HEAD at run launch: `0f4d084b0e405c2b9a8b88e48964da7083c9b111` (the workspace was mounted read-only into OrbStack).
- Fresh build target: `/tmp/newerdb-h014-short-qualification-r2/build-target`; the target was dedicated to this run and the script executed `cargo build --release --workspace` plus the release OLTP test build.
- `newerdbd` SHA-256: `5a39f05a214a678cbcf18433cc1b4017eafd0ef6d50be47080240b7b99abebbb`.
- Build log: `./target/h014-short-qualification-r2/build.log`.

### Short-qualification comparison

| result | workload | TPS | total p95 | interpretation |
|---|---|---:|---:|---|
| r2 candidate | 1M rows × 256 connections × 64 active × 1 × 60s | 17.174 | 6212.982 ms | runtime checks pass; performance qualification fails |
| r1 reference | 1M rows × 256 connections × 64 active × 1 × 60s | 78.569 | 1654.463 ms | previous short-run reference |
| formal target | 10M rows × 256 connections × 64 active × 3 × 600s | >=380.483 | <=205.440 ms | formal threshold, not met or authorized |

Against r1, r2 is `-78.14%` TPS and `+275.53%` total p95. This does not establish the required directional improvement, so the H-014 short qualification is `NOT_ACCEPTED` and the formal run remains blocked. The formal target is shown for comparison only; this one-round short run cannot replace it.

### CPU/memory observation

```text
newerdb-saturation-node-h014-short-qualification-r2-20260825	24.31%	2.959GiB / 15.66GiB	18.89%
newerdb-saturation-minio-h014-short-qualification-r2-20260825	7.65%	213.2MiB / 15.66GiB	1.33%
```
### Raw evidence

- Baseline JSON: `./target/h014-short-qualification-r2/oltp-baseline.json`
- Baseline TSV: `./target/h014-short-qualification-r2/oltp-baseline.tsv`
- Baseline log: `./target/h014-short-qualification-r2/oltp-baseline.log`
- Saturation metrics: `./target/h014-short-qualification-r2/metrics-saturated.prom`
- Release metrics: `./target/h014-short-qualification-r2/metrics-released.prom`
- CPU/memory sample: `./target/h014-short-qualification-r2/docker-stats-saturated.tsv`
- Continuous resource samples: `./target/h014-short-qualification-r2/resource-samples.tsv`
- Resource-sampler diagnostics: `./target/h014-short-qualification-r2/resource-sampler-errors.log`
- Durable-size evidence: `./target/h014-short-qualification-r2/durable-size.json`
- 257th connection diagnostic: `./target/h014-short-qualification-r2/connection-257.log`
- Post-release reconnect diagnostic: `./target/h014-short-qualification-r2/reconnect.log`
- Cleanup check: `./target/h014-short-qualification-r2/cleanup-check.txt`

### Scope boundary

This is a short 1000000-row × 256-connection × 64-active × one-round smoke only. It is not the requested 10,000,000-row × 256-connection × 64-active × 3-round × 600-second performance gate, nor a 1 TiB or three-round regression result.
MinIO credentials, bootstrap password, and per-run object-store prefix credentials were generated/injected ephemerally and are not recorded here. The MinIO volume, network, daemon, and client containers are removed by the trap; the raw benchmark artifacts remain under the target path above for inspection.
