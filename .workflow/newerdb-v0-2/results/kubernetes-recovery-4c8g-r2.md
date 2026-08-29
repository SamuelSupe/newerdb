# Kubernetes same-Pod recovery qualification — 4C/8GiB r2

## Decision

**PASS — P0-B same-Pod PID1 `SIGKILL` recovery qualified.**

Exactly one invocation of `scripts/acceptance/kubernetes-restart.sh` completed
with status `0`. The fault was one runtime `docker kill --signal KILL`; the
Pod was not deleted or replaced. The same Pod became Ready and SQL read/write
recovered in `37s` (within the `60s` gate).

This was a functional recovery qualification only; it makes no performance
claim.

## Environment and setup

- Kubernetes context: `orbstack`; node: `orbstack`; node architecture:
  `arm64`.
- Namespace used by the sole active attempt:
  `newerdb-v020-r2q-20260829`.
  (`newerdb-v020-qual-r2` was not present, and no second namespace was
  created.)
- NewerDB image: `newerdb:v020-stage1-arm64` (arm64).
- MinIO used the fixed local images
  `minio/minio:RELEASE.2025-07-23T15-54-02Z` and
  `minio/mc:RELEASE.2025-08-13T08-35-41Z`, with an emptyDir data volume and a
  single Ready MinIO Pod.
- Ephemeral random credentials were injected through Kubernetes Secrets.
  An initial bucket Job apply failed because an unquoted setup heredoc expanded
  unset container variables; the correctly quoted retry then exposed
  control-character credentials. That setup failure was recorded, credentials
  were regenerated as printable random values, MinIO was restarted, and the
  bucket Job was rerun successfully. No fault injection occurred during setup
  repair.
- The bucket Job completed with `Bucket created successfully
  \`local/newerdb\``. The exact admin-init Job completed with:
  `initialized v020-k8s-4c8g-r2-qualification-20260829 format-v1`.
- `server.toml` configured the S3 root
  `newerdb/v020-k8s-4c8g-r2-qualification-20260829`, bucket `newerdb`, and
  endpoint `http://minio.newerdb-v020-r2q-20260829.svc:9000`.
- NewerDB was deployed as one `Recreate` replica with the local arm64 image,
  equal requests/limits of `4 CPU` and `8Gi`, read-only root filesystem,
  `/livez` startup/liveness probes, `/readyz` readiness probe, TLS Secret, and
  ConfigMap mounts. The Pod reported Kubernetes QoS `Guaranteed`.
- The TLS server certificate was verified against the ephemeral CA and had
  the required SAN `newerdb.newerdb-v020-r2q-20260829.svc` (plus the cluster
  local name). The host CLI was `target/release/newerdb`, Mach-O arm64,
  version `newerdb 0.2.0`.
- Both preflight checks passed: `bash -n scripts/acceptance/kubernetes-restart.sh`
  and `scripts/acceptance/kubernetes-restart.sh --syntax-only`.

## Recovery observations

| Observation | Before fault | After recovery | Result |
|---|---|---|---|
| Pod | `newerdb-58d7c9647f-29ggh` | same Pod | PASS |
| Pod UID | `b941faab-3f82-48e8-9d86-a1f71297517d` | same UID | PASS |
| Runtime container ID | `docker://60846d4389dfe6343c7cb5ddc5fd34bcb9e190f13abac364be845f93deb1f25d` | `docker://78ce581a8b007b0164c90d76c65a4f576f7d4c816de2289759196795e94ef27a` | changed as required |
| `restartCount` | `0` | `3` | increased as required |
| Pod readiness | Ready | Ready | PASS |
| Fault | — | one `docker kill --signal KILL` | status `0` |
| SQL before fault | inserted/read `982451653` | — | PASS |
| SQL after recovery | — | read `982451653`, updated, read `982451654` | PASS |
| Recovery elapsed | — | `37s` | <= `60s` |

The post-fault check observed three container restarts before the final Ready
state. A transient previous-container log reported `57P03: node is not the
current lease holder`; the declared SQL read/write and marker checks still
passed inside the recovery window. The table was dropped by the acceptance
cleanup SQL.

## Cleanup and evidence

Only the qualification namespace was deleted. The delete returned status `0`,
the subsequent namespace lookup returned `NotFound`, and the ephemeral TLS
directory was removed and verified absent. No credentials, certificate keys,
or secret values are included in this report.

Primary evidence is under:

- `target/v020-k8s-4c8g-r2-qualification-20260829/restart/result.json`
- `target/v020-k8s-4c8g-r2-qualification-20260829/restart/pod-before.json`
- `target/v020-k8s-4c8g-r2-qualification-20260829/restart/pod-after.json`
- `target/v020-k8s-4c8g-r2-qualification-20260829/restart/runtime-container-before.json`
- `target/v020-k8s-4c8g-r2-qualification-20260829/restart/runtime-container-after.json`
- `target/v020-k8s-4c8g-r2-qualification-20260829/restart/sigkill.log`
- `target/v020-k8s-4c8g-r2-qualification-20260829/restart/sigkill-runtime-status.txt`
- `target/v020-k8s-4c8g-r2-qualification-20260829/restart/sql-before.txt`
- `target/v020-k8s-4c8g-r2-qualification-20260829/restart/sql-after.txt`
- `target/v020-k8s-4c8g-r2-qualification-20260829/restart/events.txt`
- `target/v020-k8s-4c8g-r2-qualification-20260829/resources-before-cleanup.yaml`
- `target/v020-k8s-4c8g-r2-qualification-20260829/events-before-cleanup.txt`
- `target/v020-k8s-4c8g-r2-qualification-20260829/pod-newerdb-58d7c9647f-29ggh.describe.txt`
- `target/v020-k8s-4c8g-r2-qualification-20260829/pod-newerdb-58d7c9647f-29ggh.log`
- `target/v020-k8s-4c8g-r2-qualification-20260829/admin-init-job.log`
- `target/v020-k8s-4c8g-r2-qualification-20260829/minio-bucket-job-apply-initial.log`
- `target/v020-k8s-4c8g-r2-qualification-20260829/minio-bucket-job-apply-fixed2.log`
- `target/v020-k8s-4c8g-r2-qualification-20260829/minio-bucket-job-wait-fixed2.log`
- `target/v020-k8s-4c8g-r2-qualification-20260829/minio-bucket-job-fixed2.log`
- `target/v020-k8s-4c8g-r2-qualification-20260829/minio-bucket-job-initial.log`
- `target/v020-k8s-4c8g-r2-qualification-20260829/namespace-delete.log`
- `target/v020-k8s-4c8g-r2-qualification-20260829/namespace-after-delete.txt`
- `target/v020-k8s-4c8g-r2-qualification-20260829/tls-dir-after-cleanup.txt`

No commit, push, tag, publication, or formal performance run was performed.
