# WP-001 — release documentation

## Scope

Produce the GitHub-facing v0.1.0 preview documentation from current source,
deployment files, and committed evidence reports. No source code, scripts,
tests, generated binaries, Git metadata, or remote state is changed by this
packet.

## Acceptance checklist

- [x] README identifies NewerDB as bounded single-active OLTP backed by an
      S3-compatible object store.
- [x] README commands match the `newerdbd` and `newerdb` argument surfaces.
- [x] README distinguishes the accepted historical formal baseline from the
      latest H014 short and NOT_ACCEPTED formal candidate runs.
- [x] README states unsupported distributed/HA/wire-compatibility boundaries.
- [x] Apache-2.0 license text is present.
- [x] Changelog and release notes identify v0.1.0 as preview/prerelease.
- [x] No credentials or machine-local target paths are included.

## Evidence interpretation

The accepted formal result is a real OrbStack MinIO run at 10M rows, 256
connections, 64 active workers, and three 600-second rounds: median 400.508
TPS, median p95 256.8 ms, zero unrecovered/protocol errors, and a 38-second
same-dataset takeover. This is capacity evidence, not a customer SLO.

The current H014 candidate has a 1M-row one-round short result of 421.135 TPS,
245.8 ms p95, and zero errors. Its formal 10M attempts were NOT_ACCEPTED during
preload because of protocol EOF. A separate 7M diagnostic completed at 190.3
TPS and 574.947 ms p95 with zero errors; its report records transient MinIO
connection-reset warnings. The 1 TiB/60-second gate and long-stability,
provider, WAN, multi-fault, and customer-SLO evidence remain open.
