# P0-A baseline diagnostic (r29)

## Disposition

**Execution: `PASS`.** The single real arm64 run completed the exact
10,000,000-row preload, one 120-second workload round, 256-session
saturation, 257th-connection rejection, release/reconnect, and cleanup. The
runner exited `0`; the baseline exited `0` and all captured container states
reported `OOMKilled=false`.

**Diagnostic gate: `NOT_ACCEPTED / PERFORMANCE_FAILED`.** The product result
measured TPS `101.45336358104488` (required `>=380.483`) and overall p95
`4089944us` (required `<=205440us`). Errors, unrecovered errors, and protocol
errors were all zero. This is a product-performance diagnostic result, not an
environment/setup failure. It is not formal or release-admission evidence;
no formal run or rerun was started.

- Finished: 2026-08-29T07:18:59Z
- Run ID: `v020-p0a-baseline-diagnostic-4c8g-r29-20260829`.
- HEAD at launch: `4fd54636603216843587538af86ee7b33499d68b`.
- Launch wrapper: Mac `caffeinate -dimsu` around `orb -m newerdb-v020-perf8`.
- Architecture: `aarch64`; top cgroup `cpu.max=800000 100000` (8 CPU),
  `memory.max=15032385536` bytes (14 GiB).
- Preflight cgroup `memory.current=212414464` bytes and available
  `14472628 KiB` (about 13.8 GiB), above the required 9 GiB.
- Docker was uncontended at preflight: `0` containers, `0` volumes, and only
  the default `bridge`, `host`, and `none` networks.
- Fixed arm64 images were present by digest: Rust
  `sha256:0e2bcaef56d041a486784e54104a81aebe0da44bd03019bd70bc0401e42e4a97`;
  MinIO client
  `sha256:a7fe349ef4bd8521fb8497f55c6042871b2ae640607cf99d9bede5e9bdf11727`;
  MinIO server
  `sha256:d249d1fb6966de4d8ad26c04754b545205ff15a62e4fd19ebd0f26fa5baacbc0`.
- CA bundle `/etc/ssl/certs/ca-certificates.crt` was readable and mounted
  read-only; Cargo cache `/var/tmp/newerdb-v020-perf8/cargo-home` and build
  cache `/var/tmp/newerdb-v020-perf8/build-target` were writable and reused.
- Exact NewerDB container contract: `NanoCpus=4000000000`,
  `Memory=8589934592`, `MemorySwap=8589934592`, `ReadonlyRootfs=true`.
- Workload: `10,000,000` rows, `256` authenticated connections, `64` active
  workers, `1 × 120s`, batch size `1,000`, release binaries, MinIO S3
  durability.
- Build profile: `release` for the daemon, CLI, and benchmark runner.

## Preload and connection checks

Preload completed in `1377565ms` (`22m57.565s`). The baseline log recorded all
requested progress boundaries:

| boundary | observed preload progress | nearest resource observation |
|---:|---:|---|
| 1M | `1000000/10000000` | `1058` queries; NewerDB RSS `1223568 KiB`; MinIO RSS `419620 KiB`; available `12462536 KiB`; checkpoint success/failure `2/0` |
| 5M | `5000000/10000000` | `5038` queries; NewerDB RSS `1998016 KiB`; MinIO RSS `425032 KiB`; available `11828120 KiB`; checkpoint success/failure `10/0` |
| 8M | `8000000/10000000` | `8032` queries; NewerDB RSS `2066728 KiB`; MinIO RSS `438040 KiB`; available `11728056 KiB`; checkpoint success/failure `16/0` |
| 10M | `10000000/10000000` | `9951` queries at the last pre-round sample; NewerDB RSS `3231032 KiB`; MinIO RSS `442472 KiB`; available `10520732 KiB`; checkpoint success/failure `20/0` |

The resource samples are periodic; the progress column is authoritative from
the baseline log, while resource columns are the nearest sample by query
count.

- All `256` authenticated sessions were held; saturated gauge:
  `newerdb_active_connections=256`.
- The 257th authenticated protocol connection was rejected with a non-zero
  client result; diagnostic was `protocol handshake` / connection reset by
  peer, as expected at the connection boundary.
- After the baseline released its sessions, the gauge was `0` and a fresh
  authenticated `SELECT 1` reconnect succeeded.
- Workload errors: `0`; unrecovered errors: `0`; protocol errors: `0`;
  conflict retries: `0`.

### OLTP result

| rows | connections | active | round | duration | operations | errors | TPS | p50 | p95 | p99 | read p50 | read p95 | read p99 | update p50 | update p95 | update p99 |
|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| 10000000 | 256 | 64 | 1 | 120s | 12181 | 0 | 101.45336358104488 | 85663us | 4089944us | 5324656us | 86002us | 2596864us | 3751818us | 85326us | 4788245us | 5765211us |

### Durable/object-store and transaction counters

| round | query errors | commits | WAL batches | WAL transactions | tx/WAL batch | object reads | object writes | object deletes | object operations/commit |
|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| 1 | 0.0 | 6083.0 | 843.0 | 5942.0 | 7.048635824436536 | 3447.0 | 2183.0 | 0.0 | 0.9255301660364952 |

### CPU/memory observation

```text
newerdb-saturation-node-v020-p0a-baseline-diagnostic-4c8g-r29-20260829	23.88%	577.1MiB / 8GiB	7.04%
newerdb-saturation-minio-v020-p0a-baseline-diagnostic-4c8g-r29-20260829	4.79%	312.8MiB / 15.66GiB	1.95%
```

- Continuous sampler: `108` samples; peak NewerDB RSS `3610152 KiB`; peak
  MinIO RSS `469532 KiB`; minimum sampled available memory `10180372 KiB`.
- `resource-sampler-errors.log` and `environment-pressure.log` were empty.
- Captured NewerDB, baseline, and MinIO states all had `OOMKilled=false`; the
  baseline exited `0`. Post-run top-cgroup counters were
  `low=0 high=0 max=0 oom=0 oom_kill=0 oom_group_kill=0 sock_throttled=0`.

### Cache/object/WAL/group/checkpoint evidence

Round-1 metrics before→after (all deltas are workload deltas):

| counter | before | after | delta |
|---|---:|---:|---:|
| row-block cache hits | 18450 | 39388 | +20938 |
| row-block cache misses | 276 | 2921 | +2645 |
| object reads | 14754 | 18201 | +3447 |
| object writes | 27438 | 29621 | +2183 |
| object deletes | 1 | 1 | +0 |
| WAL batches | 10000 | 10843 | +843 |
| WAL transactions | 10000 | 15942 | +5942 |
| group-commit batches | 0 | 695 | +695 |
| checkpoint successes | 20 | 22 | +2 |
| checkpoint failures | 0 | 0 | +0 |

- Transactions per WAL batch: `7.048635824436536`; group-commit maximum
  transactions gauge: `54`; object operations per commit:
  `0.9255301660364952`.
- Object bytes read/written deltas: `99732686` / `45210985`; final unique
  MinIO prefix: `439138874` bytes across `18602` objects.
- Checkpoint duration sum increased `139.262878→148.557033s`; last duration
  was `2.467225s`, with `checkpoint_in_progress=0` at round end.

### Cleanup

Cleanup passed: `cleanup-check.txt` has empty container, network, and volume
sections. Post-run Docker contained `0` containers, `0` volumes, and `0`
run-specific networks; only `bridge`, `host`, and `none` remained.

### Raw evidence

- Baseline JSON: `target/v020-p0a-baseline-diagnostic-4c8g-r29/oltp-baseline.json`
- Baseline TSV: `target/v020-p0a-baseline-diagnostic-4c8g-r29/oltp-baseline.tsv`
- Baseline log: `target/v020-p0a-baseline-diagnostic-4c8g-r29/oltp-baseline.log`
- Saturation metrics: `target/v020-p0a-baseline-diagnostic-4c8g-r29/metrics-saturated.prom`
- Release metrics: `target/v020-p0a-baseline-diagnostic-4c8g-r29/metrics-released.prom`
- CPU/memory sample: `target/v020-p0a-baseline-diagnostic-4c8g-r29/docker-stats-saturated.tsv`
- NewerDB cgroup contract: `target/v020-p0a-baseline-diagnostic-4c8g-r29/node-resource-config.json`
- Continuous resource samples: `target/v020-p0a-baseline-diagnostic-4c8g-r29/resource-samples.tsv`
- Resource-sampler diagnostics: `target/v020-p0a-baseline-diagnostic-4c8g-r29/resource-sampler-errors.log`
- Competing-container evidence: `target/v020-p0a-baseline-diagnostic-4c8g-r29/environment-pressure.log`
- Daemon container state: `target/v020-p0a-baseline-diagnostic-4c8g-r29/node-container-state.json`
- Baseline container state: `target/v020-p0a-baseline-diagnostic-4c8g-r29/baseline-container-state.json`
- MinIO container state: `target/v020-p0a-baseline-diagnostic-4c8g-r29/minio-container-state.json`
- Durable-size evidence: `target/v020-p0a-baseline-diagnostic-4c8g-r29/durable-size.json`
- 257th connection diagnostic: `target/v020-p0a-baseline-diagnostic-4c8g-r29/connection-257.log`
- Post-release reconnect diagnostic: `target/v020-p0a-baseline-diagnostic-4c8g-r29/reconnect.log`
- Cleanup check: `target/v020-p0a-baseline-diagnostic-4c8g-r29/cleanup-check.txt`

### Scope boundary

This is a short 10000000-row × 256-connection × 64-active × one-round smoke only. It is not the requested 10,000,000-row × 256-connection × 64-active × 3-round × 600-second performance gate. The intentionally excluded 1 TiB case is not part of v0.2.
MinIO credentials, bootstrap password, and per-run object-store prefix credentials were generated/injected ephemerally and are not recorded here. The MinIO volume, network, daemon, and client containers are removed by the trap; the raw benchmark artifacts remain under the target path above for inspection.
