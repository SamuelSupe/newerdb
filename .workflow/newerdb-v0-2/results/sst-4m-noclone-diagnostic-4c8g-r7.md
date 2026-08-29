# v0.2 4C8G SST 4MiB/no-clone diagnostic — r7

## Disposition

`NOT_ACCEPTED / ENVIRONMENT_SETUP_FAILED`

All three r7 invocations stopped during initialization. No build, `newerdbd`,
MinIO workload, connection-saturation check, or product result was produced.

| attempt | finished (UTC) | exit | observed phase | disposition |
|---|---|---:|---|---|
| 1 | 2026-08-27T13:10:10Z | 125 | image/CA setup | setup failed before build/NewerDB; the cleanup trap found no run containers |
| 2 | 2026-08-27T13:24:50Z | 1 | initialization preflight | the old nested `/proc/meminfo` probe reported about 9 GiB available; stopped before build/NewerDB |
| 3 | 2026-08-27T13:26:16Z | 1 | initialization preflight | repeated the same old nested-memory preflight failure; stopped before build/NewerDB |

The second and third attempts used the pre-cgroup-aware script. They are
environment/setup failures, not performance or capacity evidence. The current
script contains the cgroup-aware memory probes; r8 is the first eligible
rerun.

## Retained evidence

The final init-only artifact directory is
`target/v020-sst-4m-noclone-diagnostic-4c8g-r7/`. Its cleanup check contains
empty `containers-after-cleanup`, `networks-after-cleanup`, and
`volumes-after-cleanup` sections. The retained daemon and baseline logs only
contain Docker's `No such container` diagnostics; container-state files record
`{"missing":true}`. No credentials or product logs are present.

## Scope metadata

- Target: arm64 OrbStack, NewerDB `4 CPU/8 GiB`, current 4MiB SST/no-clone
  code path.
- Intended workload: 10,000,000 rows, 256 connections, 64 active workers,
  one 120-second round.
- This report records setup failure only and must not be used as v0.2
  acceptance or capacity evidence.
