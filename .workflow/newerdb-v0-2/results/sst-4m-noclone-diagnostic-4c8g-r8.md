# v0.2 4C8G SST 4MiB/no-clone diagnostic — r8

## Disposition

`NOT_ACCEPTED / ENVIRONMENT_SETUP_FAILED`

- Run ID: `v020-sst-4m-noclone-diagnostic-4c8g-r8-20260827`
- Finished: `2026-08-27T13:35:25Z`
- Failure phase: `build`
- Exit status: `1`
- Host wrapper: `caffeinate -dimsu orb -m newerdb-v020-perf ...`
- Target: arm64/aarch64, NewerDB `4 CPU/8 GiB`, current 4MiB SST/no-clone
  code, 10,000,000 rows, 256 connections, 64 active workers, one
  120-second round.

The exact run reached the OrbStack Rust build, but Cargo could not update the
crates.io index because the Rust image rejected the network certificate:

```text
failed to update registry `crates-io`
download of config.json failed
[60] SSL peer certificate or SSH remote key was not OK
(self-signed certificate in certificate chain (19))
```

No release binary was built. `newerdbd`, MinIO, the baseline, connection
probes, workload rounds, and product metrics did not start. This is a build
environment/CA failure, not NewerDB or capacity evidence.

## Preflight evidence

- VM top cgroup: `memory.max=15032385536` bytes (`14.000 GiB`).
- At the preflight sample: `memory.current=277303296` bytes; available
  `14755082240` bytes (`13.742 GiB`). Both required guards passed (`>=12 GiB`
  limit and `>=9 GiB` available).
- Docker daemon: reachable, server `29.1.3`, `container_count=0`,
  `unrelated_containers=0`.
- In-VM `bash -n` and `--syntax-only`: both exited `0`.
- Remote cache locations were supplied as `/var/tmp/newerdb-v020/cargo-home`
  and `/var/tmp/newerdb-v020/build-target`.

## Cleanup and retained evidence

The script cleanup trap completed. The retained
`target/v020-sst-4m-noclone-diagnostic-4c8g-r8/cleanup-check.txt` has empty
`containers-after-cleanup`, `networks-after-cleanup`, and
`volumes-after-cleanup` sections. No run-specific Docker resources remain.

Raw evidence is retained under
`target/v020-sst-4m-noclone-diagnostic-4c8g-r8/`:

- `build.log`: exact Cargo TLS/CA failure;
- `daemon.log`, `oltp-baseline.log`: `No such container` diagnostics;
- `node-container-state.json`, `baseline-container-state.json`,
  `minio-container-state.json`: `{"missing":true}`;
- `cleanup-check.txt`: empty post-cleanup resource listings.

No credentials were recorded. This result must not be used as v0.2
acceptance, performance, or capacity evidence. Rerun requires an explicit CA
bundle fix for the Rust build image.
