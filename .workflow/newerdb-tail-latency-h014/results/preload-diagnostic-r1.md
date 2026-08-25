# OrbStack MinIO connection-saturation smoke

## Result

PASS: a real read-only `newerdbd` process backed by a disposable OrbStack MinIO served every configured OLTP round and enforced the 256-connection limit.

- Finished: 2026-08-25T10:18:54Z
- Gate profile: `smoke`.
- Build profile: `release` for the daemon, CLI, and benchmark runner.
- Read-only root filesystem: `true` (daemon container inspection).
- Configured SQL connection limit: `256`; sustained authenticated SQL sessions: `256`; active workers: `64`.
- 257th authenticated protocol connection: rejected with a non-zero CLI result while all 256 sessions were held.
- Fresh authenticated connection after baseline release: succeeded.
- Verified dataset preload: `7000000` rows in `1124671 ms`.
- Saturation/release gauges: `newerdb_active_connections saturated=256`, released=0`.
- Error classification: `conflict_retries=0`, `unrecovered_errors=0`, `protocol_errors=0`.
- Durable bytes under the unique MinIO prefix after the workload: `517190768`.
- Peak daemon RSS from kernel `VmRSS` samples every 10 seconds: `5844888 KiB`.

### OLTP result

| rows | connections | active | round | duration | operations | errors | TPS | p50 | p95 | p99 | read p50 | read p95 | read p99 | update p50 | update p95 | update p99 |
|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| 7000000 | 256 | 64 | 1 | 60s | 11439 | 0 | 190.30629986357934 | 144184us | 574947us | 5258534us | 133439us | 574787us | 3235124us | 154917us | 3415011us | 6315155us |

### Durable/object-store and transaction counters

| round | query errors | commits | WAL batches | WAL transactions | tx/WAL batch | object reads | object writes | object deletes | object operations/commit |
|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| 1 | 0.0 | 5721.0 | 428.0 | 5703.0 | 13.324766355140186 | 6003.0 | 1092.0 | 0.0 | 1.2401678028316727 |

### CPU/memory observation

```text
newerdb-saturation-node-h014-preload-diagnostic-r1-20260825	24.47%	3.248GiB / 15.66GiB	20.74%
newerdb-saturation-minio-h014-preload-diagnostic-r1-20260825	5.84%	306.6MiB / 15.66GiB	1.91%
```
### Raw evidence

- Baseline JSON: `./target/h014-preload-diagnostic-r1/oltp-baseline.json`
- Baseline TSV: `./target/h014-preload-diagnostic-r1/oltp-baseline.tsv`
- Baseline log: `./target/h014-preload-diagnostic-r1/oltp-baseline.log`
- Saturation metrics: `./target/h014-preload-diagnostic-r1/metrics-saturated.prom`
- Release metrics: `./target/h014-preload-diagnostic-r1/metrics-released.prom`
- CPU/memory sample: `./target/h014-preload-diagnostic-r1/docker-stats-saturated.tsv`
- Continuous resource samples: `./target/h014-preload-diagnostic-r1/resource-samples.tsv`
- Resource-sampler diagnostics: `./target/h014-preload-diagnostic-r1/resource-sampler-errors.log`
- Durable-size evidence: `./target/h014-preload-diagnostic-r1/durable-size.json`
- 257th connection diagnostic: `./target/h014-preload-diagnostic-r1/connection-257.log`
- Post-release reconnect diagnostic: `./target/h014-preload-diagnostic-r1/reconnect.log`
- Cleanup check: `./target/h014-preload-diagnostic-r1/cleanup-check.txt`

### Scope boundary

This is a short 7000000-row × 256-connection × 64-active × one-round smoke only. It is not the requested 10,000,000-row × 256-connection × 64-active × 3-round × 600-second performance gate, nor a 1 TiB or three-round regression result.
MinIO credentials, bootstrap password, and per-run object-store prefix credentials were generated/injected ephemerally and are not recorded here. The MinIO volume, network, daemon, and client containers are removed by the trap; the raw benchmark artifacts remain under the target path above for inspection.

## Preload EOF diagnostic record

This run is diagnostic evidence only and does not unlock or replace the formal
10M-row gate.

- Source revision at launch: `0f4d084b0e405c2b9a8b88e48964da7083c9b111`;
  workspace dirty count at launch: `69`.
- OrbStack Docker server: `29.4.0`; image: `rust:1.97.1-bookworm`;
  isolated Cargo home: `/tmp/newerdb-h014-preload-diagnostic-r1/cargo-home`;
  isolated build target: `/tmp/newerdb-h014-preload-diagnostic-r1/build-target`.
- Diagnostic source change: after each successful `1000`-row INSERT, the
  test prints `preload progress rows=<done>/<total>` at each `100,000`-row
  boundary; an INSERT failure is wrapped with its exact `[start,end)` range.
  SQL, transaction, timeout, retry, and statistics behavior were unchanged.
- The corresponding OrbStack release `cargo check` passed; the non-ignored
  target tests passed `4`, failed `0`, with `1` ignored. The ignored test then
  completed successfully in the smoke (`1 passed, 0 failed, 0 ignored, 4
  filtered out`).
- The acceptance invocation explicitly set
  `NEWERDB_SATURATION_CLIENT_READ_TIMEOUT_SECS=3600`; the daemon config used
  `client_read_timeout_seconds=3600`, and the daemon was started with
  `RUST_LOG=warn`. The retained daemon log includes WARN records, including
  the expected connection-limit warning and transient MinIO retry warnings.
- The baseline log contains exactly `70` progress records, from
  `rows=100000/7000000` through `rows=7000000/7000000`; no INSERT failed and
  no `[start,end)` error range was emitted. The final preload time was
  `1124671 ms` (`18m44.671s`), followed by a verified 7M-row count.
- The one 60-second round completed with `11439` operations, `190.3063 TPS`,
  total p50/p95/p99 `144184/574947/5258534 us`, read p50/p95/p99
  `133439/574787/3235124 us`, and update p50/p95/p99
  `154917/3415011/6315155 us`. It recorded `0` query, unrecovered, and
  protocol errors.
- The run preserved the 256-held/257-rejected boundary, successful release
  reconnect, read-only-rootfs check, empty resource-sampler diagnostics, and
  cleanup evidence. Peak daemon RSS was `5844888 KiB`; peak MinIO RSS was
  `409816 KiB`.
- Fresh release daemon SHA-256:
  `ef0a963733c4fa17ece3acfea4f00f939af3b155b2d6779843bc983b3653554e`.
- Raw progress/error evidence is in
  `target/h014-preload-diagnostic-r1/oltp-baseline.log`; all raw metrics,
  daemon logs, resource samples, and cleanup output remain under
  `target/h014-preload-diagnostic-r1`.
