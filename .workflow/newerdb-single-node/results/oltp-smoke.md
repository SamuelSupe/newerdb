# OrbStack MinIO OLTP smoke

## Result

PASS: a real `newerdbd` process served the ignored OLTP baseline against a
disposable MinIO instance. The run used one round with 2,000 preloaded rows,
four authenticated TCP connections, two active workers, and five seconds of
mixed point `SELECT` and transactional `UPDATE` traffic. It is a smoke run,
not the formal performance gate.

The run was performed on 2026-08-23 with OrbStack Docker server `29.4.0`,
using `rust:1.97.1-bookworm`,
`minio/minio:RELEASE.2025-07-23T15-54-02Z`, and
`minio/mc:RELEASE.2025-08-13T08-35-41Z`. MinIO was the only durable backend;
the daemon used an empty disposable scratch directory and was run read-only
with a temporary `/tmp`.

## Workload evidence

The runner completed with one passing ignored integration test and no SQL or
protocol errors:

| metric | value |
| --- | ---: |
| preload rows | 2,000 |
| preload time | 271 ms |
| connections / active | 4 / 2 |
| round duration | 5,005 ms |
| operations | 938 |
| reads / updates | 469 / 469 |
| errors | 0 |
| TPS | 187.386 |
| p50 / p95 / p99 | 9,675 / 24,152 / 32,228 us |
| committed transactions | 469 |
| object reads / writes / deletes | 1,407 / 938 / 0 |
| object bytes read / written | 426,422 / 380,850 |
| object operations per commit | 5.000000 |

The object counters are round deltas from the daemon's Prometheus endpoint,
not client-side estimates. The before/after snapshots and machine-readable
reports are retained in [the smoke artifacts](./oltp-smoke-1787461296-39705/):

- `oltp-baseline.json`
- `oltp-baseline.tsv`
- `metrics-round-1-before.prom`
- `metrics-round-1-after.prom`

## Reproducibility and cleanup

The final run prebuilt the daemon, CLI, and ignored baseline test in OrbStack
before acquiring the lease, then ran the existing
`scripts/acceptance/oltp-baseline.sh --no-run` runner with:

```text
--rows 2000 --connections 4 --active 2 --rounds 1 --duration-secs 5 --batch-rows 250
```

The runner was extended to accept an optional prebuilt Cargo target and Cargo
home (`NEWERDB_OLTP_BUILD_TARGET` and `NEWERDB_OLTP_CARGO_HOME`). This keeps a
cold dependency build outside the active-node lease window while preserving
the runner's external-daemon contract; the default behavior is unchanged.

The temporary MinIO container, daemon container, Docker network, MinIO volume,
build target, Cargo home, config, and scratch directory were removed by the
run's `EXIT` cleanup. A post-run `docker ps -a`, `docker network ls`, and
`docker volume ls` check found no names matching `newerdb-oltp-smoke` or
`newerdb-lease-probe`. Credentials were generated in the shell and injected
only as environment variables; no password or access key is recorded here or
in the JSON/TSV artifacts.

## Scope boundary

This does **not** validate the requested 10,000,000-row × 256-connection ×
64-active × 3-round × 600-second performance baseline, the 1 TiB target, or
the three-round regression threshold. Formal performance and long-duration
fault-injection evidence remain outstanding.

The first cold-start attempt also showed that leaving a daemon lease-holder
running while a fresh benchmark container downloads and compiles the complete
Rust dependency graph can yield `57P03` before the workload starts. It produced
no benchmark result and all temporary resources were cleaned. The successful
run above compiles first and starts the daemon only for the live workload.
