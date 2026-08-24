# OrbStack MinIO `admin compact` acceptance result

Date: 2026-08-23

Status: **passed for the implemented checkpoint/compact path**. The test
covered active-lease fail-closed behavior, post-expiry checkpoint creation,
fresh-local recovery, and continued writes. It does not establish full
layered LSM compaction, retention policy, or performance behavior.

## Environment and command

- OrbStack Docker server `29.4.0`.
- Linux build container `rust:1.97.1-bookworm`; the workspace build completed
  in an isolated temporary `CARGO_TARGET_DIR` mounted at `/build`.
- MinIO image `minio/minio:RELEASE.2025-07-23T15-54-02Z`, OpenDAL `0.58.2`
  S3 backend, bucket `newerdb`, root `acceptance/single-active`.
- All four credentials (MinIO user/password and bootstrap user/password) were
  random values injected into the shell environment. They were not printed,
  written to configuration, or recorded here.
- Command:

  ```sh
  export NEWERDB_ACCEPTANCE_MINIO_USER="ndb$(openssl rand -hex 10)"
  export NEWERDB_ACCEPTANCE_MINIO_PASSWORD="$(openssl rand -hex 24)"
  export NEWERDB_ACCEPTANCE_USER="user$(openssl rand -hex 8)"
  export NEWERDB_ACCEPTANCE_PASSWORD="$(openssl rand -hex 24)"
  scripts/acceptance/minio-single-active.sh
  ```

  The generated values are process-environment inputs only and are not
  persisted or printed.

## Observed evidence

The script initialized and checked `acceptance-instance-v1`, then started A
against the MinIO root. A became ready and committed four independent rows:
`batch-1-on-a`, `batch-2-on-a`, `batch-3-on-a`, and `batch-4-on-a`.

While A held the lease, `admin compact` failed closed with exit code `1` and:

```text
Error: 57P03: node is not the current lease holder
```

The active-lease assertion is intentionally based on this fail-closed error,
not on an assumption that the bucket has no checkpoint objects: A's automatic
60-second checkpoint may legitimately create `manifests/` and `sst/` objects
before the admin attempt. A concurrent B also exited with code `1` and never
became ready.

After A was killed and removed, its disposable scratch directory was deleted.
The run waited 36 seconds for the 30-second lease and 5-second skew window.
The MinIO container was still `running` and `mc ready` succeeded. Post-expiry
compact completed with:

```text
compaction checkpoint completed; gc-candidates=0 gc-deleted=0 gc-bytes=0
```

The MinIO object assertions passed for both `manifests/` and `sst/` under the
configured root. The script then waited another 36 seconds for the compact
command's lease to expire, removed/recreated B's local scratch directory, and
started B with empty local state. B became ready, recovered all four A rows,
inserted `continued-on-b`, and read the recovered plus new rows.

The script's exit status was `0`. A post-run check showed no matching
acceptance containers, networks, or MinIO volumes; the temporary build target,
configs, scratch directories, and root were removed by the trap cleanup.

## Notes and remaining scope

- The first post-expiry attempt exposed two test-harness issues: object-list
  assertions assumed a leading slash, and the script did not wait for the
  compact command's lease after it fenced its local engine. Both were fixed in
  the acceptance script before the passing run.
- An intermediate run also returned an OpenDAL/reqwest `Unexpected (temporary)`
  error while `stat`-ing `_system/lease/current` after the wait:
  `XX001: durable storage failure: OpenDAL operation failed: Unexpected
  (temporary) at stat ... reqwest::send ... path: _system/lease/current`.
  The later run recorded MinIO as `running`, passed `mc ready`, and completed
  compact successfully; no production code was changed for that transient.
- Luna MAX designed and reviewed the script, but its separate local thread
  could not access OrbStack's Docker socket (`permission denied ...
  ~/.orbstack/run/docker.sock`). The successful runtime run was executed in
  the current OrbStack-enabled checkout; no model substitution was made.
- This result does not verify crash cut points, stale-holder network
  partitions, full LSM compaction/GC retention, TLS/security, or performance.
