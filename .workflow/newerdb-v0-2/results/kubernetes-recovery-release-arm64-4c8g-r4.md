# Kubernetes release-artifact recovery qualification — arm64 4C/8GiB r4

## Decision

**PASS — published arm64 release-artifact P0-B same-Pod recovery qualified.**

The exact published arm64 image reached a single Ready Guaranteed NewerDB Pod.
The current `scripts/acceptance/kubernetes-restart.sh` was invoked exactly
once. Its one runtime `docker kill --signal KILL` completed successfully, and
the same Pod recovered SQL read/write plus the durable marker in `36s`, within
the `60s` gate. The r2 result remains mechanism evidence for the nonrelease
stage image; this r4 result is the authoritative published-artifact result.

This was a functional recovery qualification only; it makes no performance
claim and does not close the P0-A formal-performance gate.

## Image and setup

- Kubernetes and Docker context: `orbstack`; node architecture: `arm64`.
- Fresh qualification namespace: `newerdb-v020-r4-release-20260829`.
- Published source image:
  `ghcr.io/samuelsupe/newerdb@sha256:6b81d1628bf57e24d6dcf779a4a98d307eb1a289b471f74aeaba32acca4f4784`.
- OCI manifest digest:
  `sha256:6b81d1628bf57e24d6dcf779a4a98d307eb1a289b471f74aeaba32acca4f4784`.
- OCI config digest:
  `sha256:b873bedf7775fdff642106bb7d05f4a904b3f97b7d30f920bff3fbe57372c191`.
- The image was locally tagged `newerdb:v020-release-arm64-r3` solely for
  the local Kubernetes image path, with `imagePullPolicy: Never`; the Pod
  imageID and runtime image ID matched the published manifest. No remote push
  was performed.
- Fixed local images were present for MinIO and MC:
  `minio/minio:RELEASE.2025-07-23T15-54-02Z` and
  `minio/mc:RELEASE.2025-08-13T08-35-41Z`.
- MinIO used a single emptyDir-backed Pod and Service. Printable hexadecimal
  credentials were injected from Secrets without writing secret values here.
- The server certificate SAN included
  `newerdb.newerdb-v020-r4-release-20260829.svc`; CA, server, and client
  certificate verification passed.
- The r4 storage root and instance ID were
  `v020-k8s-4c8g-r4-release-arm64-20260829`, bucket `newerdb`, and endpoint
  `http://minio.newerdb-v020-r4-release-20260829.svc:9000`.
- The bucket Job completed and the published-image admin-init Job logged:
  `initialized v020-k8s-4c8g-r4-release-arm64-20260829 format-v1`.
- The ConfigMap used the matching root, bucket, endpoint, TLS paths, and
  client-CA setting. The Deployment passed server-side validation with the
  corrected Kubernetes field `secretName`.

## Deployment gate

The NewerDB Deployment used `Recreate`, one replica, requests equal to limits
of `4 CPU` and `8Gi`, a read-only root filesystem, `/livez` liveness/startup
probes, `/readyz` readiness, TLS/ConfigMap mounts, and a scratch emptyDir.

Before fault injection:

- Pod: `newerdb-568786bc9c-lshjm`, UID
  `74bf81cc-5107-4741-bc1d-8b6180aa42e2`.
- Exactly one Pod was Running and Ready; QoS was `Guaranteed`.
- Container ID was
  `docker://8b04b02e2e5a20ceeab11a20b2082c0b2ec66494afc79061dafd2c2a37efdb42`.
- Host `docker inspect` succeeded. The Pod imageID was
  `docker-pullable://newerdb@sha256:6b81d1628bf57e24d6dcf779a4a98d307eb1a289b471f74aeaba32acca4f4784`,
  and the runtime image ID was the same manifest digest.
- `bash -n scripts/acceptance/kubernetes-restart.sh` and
  `scripts/acceptance/kubernetes-restart.sh --syntax-only` both passed.

## Recovery observations

| Observation | Before fault | After recovery | Result |
|---|---|---|---|
| Pod | `newerdb-568786bc9c-lshjm` | same Pod | PASS |
| Pod UID | `74bf81cc-5107-4741-bc1d-8b6180aa42e2` | unchanged | PASS |
| Container ID | `docker://8b04b02e2e5a20ceeab11a20b2082c0b2ec66494afc79061dafd2c2a37efdb42` | `docker://cc45d3627f42fa6dfb6139b663ec4cec9fe52187e1800751485665ada4a0a6d0` | changed |
| Container start time | `2026-08-29T06:10:33Z` | `2026-08-29T06:11:45Z` | changed |
| `restartCount` | `0` | `1` | increased |
| Readiness | Ready | Ready | PASS |
| Fault | — | one `docker kill --signal KILL` | runtime status `0` |
| SQL before fault | marker `982451653` inserted/read | — | PASS |
| SQL after recovery | — | marker `982451653` read; updated/read as `982451654` | PASS |
| Recovery elapsed | — | `36s` | `<=60s` |

The acceptance cleanup dropped the temporary table. No fault action was
retried.

## Cleanup and evidence

Final Pod, Deployment, Service, event, log, and describe evidence was captured
before teardown. Only the exact r4 namespace was deleted; deletion returned
status `0`, the subsequent namespace lookup returned `NotFound`, and the
ephemeral TLS directory was removed and verified absent. No credentials,
certificate keys, or absolute paths are included in this report.

Primary evidence is under:

- `target/v020-k8s-4c8g-r4-release-arm64-20260829/published-image-pull.log`
- `target/v020-k8s-4c8g-r4-release-arm64-20260829/published-image-manifest.raw.json`
- `target/v020-k8s-4c8g-r4-release-arm64-20260829/published-image-identity.txt`
- `target/v020-k8s-4c8g-r4-release-arm64-20260829/credential-audit.txt`
- `target/v020-k8s-4c8g-r4-release-arm64-20260829/certificate-verification.txt`
- `target/v020-k8s-4c8g-r4-release-arm64-20260829/admin-init-job.log`
- `target/v020-k8s-4c8g-r4-release-arm64-20260829/deployment-dry-run.log`
- `target/v020-k8s-4c8g-r4-release-arm64-20260829/setup-ready.txt`
- `target/v020-k8s-4c8g-r4-release-arm64-20260829/restart/result.json`
- `target/v020-k8s-4c8g-r4-release-arm64-20260829/restart/pod-before.json`
- `target/v020-k8s-4c8g-r4-release-arm64-20260829/restart/pod-after.json`
- `target/v020-k8s-4c8g-r4-release-arm64-20260829/restart/runtime-container-before.json`
- `target/v020-k8s-4c8g-r4-release-arm64-20260829/restart/runtime-container-after.json`
- `target/v020-k8s-4c8g-r4-release-arm64-20260829/restart/sigkill.log`
- `target/v020-k8s-4c8g-r4-release-arm64-20260829/restart/sigkill-runtime-status.txt`
- `target/v020-k8s-4c8g-r4-release-arm64-20260829/restart/sql-before.txt`
- `target/v020-k8s-4c8g-r4-release-arm64-20260829/restart/sql-after.txt`
- `target/v020-k8s-4c8g-r4-release-arm64-20260829/restart/sql-cleanup.txt`
- `target/v020-k8s-4c8g-r4-release-arm64-20260829/resources-before-cleanup.yaml`
- `target/v020-k8s-4c8g-r4-release-arm64-20260829/events-before-cleanup.txt`
- `target/v020-k8s-4c8g-r4-release-arm64-20260829/namespace-after-delete.txt`
- `target/v020-k8s-4c8g-r4-release-arm64-20260829/tls-dir-after-cleanup.txt`

No formal performance run, commit, push, Git tag, or publication was
performed.
