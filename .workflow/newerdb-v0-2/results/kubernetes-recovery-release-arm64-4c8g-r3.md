# Kubernetes release-artifact recovery qualification — arm64 4C/8GiB r3

## Decision

**NOT_ACCEPTED / ENVIRONMENT_SETUP_FAILED.**

The exact published arm64 image was pulled and verified, and the setup
prerequisites through MinIO bucket creation and NewerDB `admin init` passed.
The NewerDB Deployment apply then failed Kubernetes strict decoding before a
NewerDB Deployment was created or became Ready. The acceptance script was not
run, no PID1 `SIGKILL` was injected, and this run provides no recovery verdict
or release-artifact gate pass.

This result is separate from r2: r2 was a mechanism-only PASS using the local
stage image, while this r3 release-artifact qualification did not reach the
recovery gate.

## Image and qualification contract

- Kubernetes and Docker context: `orbstack`; host/node architecture: `arm64`.
- Qualification namespace: `newerdb-v020-r3-release-20260829`. The same
  namespace name was recreated for setup repair after the first setup cleanup;
  no second namespace was created and no fault injection occurred.
- Published source image:
  `ghcr.io/samuelsupe/newerdb@sha256:6b81d1628bf57e24d6dcf779a4a98d307eb1a289b471f74aeaba32acca4f4784`.
- OCI image manifest digest: `sha256:6b81d1628bf57e24d6dcf779a4a98d307eb1a289b471f74aeaba32acca4f4784`.
- OCI image config digest:
  `sha256:b873bedf7775fdff642106bb7d05f4a904b3f97b7d30f920bff3fbe57372c191`.
- The image was locally tagged as `newerdb:v020-release-arm64-r3` solely for
  the Kubernetes local-image path; no remote push was performed. The local
  tag reports `linux/arm64` and the exact published repo digest.
- Fixed local images were present for MinIO and MC:
  `minio/minio:RELEASE.2025-07-23T15-54-02Z` and
  `minio/mc:RELEASE.2025-08-13T08-35-41Z`.
- The r3 storage root and instance ID were
  `v020-k8s-4c8g-r3-release-arm64-20260829`, with bucket `newerdb` and the
  namespace-local MinIO endpoint.
- Credentials were generated as ephemeral printable hexadecimal values and
  injected through Secrets. No secret values are present in this report.
- The server certificate included SAN `newerdb.newerdb-v020-r3-release-20260829.svc`;
  client certificate and CA verification passed.

## Setup chronology

1. The first setup attempt created the namespace, Secrets, TLS material, and a
   Ready MinIO Pod. Its bucket Job encountered an initial MinIO connection
   refusal and timed out. Setup failure logs, Pod descriptions, events, and
   cleanup evidence were captured before deleting the exact namespace. The
   credential audit was clean and no fault injection occurred.
2. The same namespace was recreated with the same safe-hex credential and
   quoted Job-shell safeguards. MinIO reached Ready, service endpoints were
   present, and the bucket Job completed. Its log contains `Bucket created
   successfully \`local/newerdb\``.
3. The published image ran the exact r3 `admin init` contract and completed
   with `initialized v020-k8s-4c8g-r3-release-arm64-20260829 format-v1`.
   The matching `server.toml` ConfigMap was applied.
4. The 4 CPU/8GiB Recreate Deployment manifest was rejected before creation:
   `spec.template.spec.volumes[1].secret.name` is an unknown field under
   strict decoding (the Kubernetes field is `secretName`). Therefore no
   NewerDB Pod, readiness result, QoS result, runtime container ID, or
   published-image runtime identity was available for this r3 gate.

## Gate disposition

| Gate | Result | Evidence |
|---|---|---|
| Exact published arm64 pull and manifest/config verification | PASS | `target/v020-k8s-4c8g-r3-release-arm64-20260829/published-image-pull.log`, `published-image-manifest.raw.json`, `published-image-identity.txt` |
| Safe ephemeral credentials and TLS SAN | PASS | `credential-audit-recreate.txt`, `certificate-verification-recreate.txt` |
| MinIO Service/Deployment Ready | PASS in setup repair | `minio-rollout-recreate.log`, `minio-pod-ready-recreate.json`, `minio-endpoints-ready-recreate.yaml` |
| Bucket Job | PASS in setup repair | `minio-bucket-job-recreate.log`, `minio-bucket-job-wait-recreate.log` |
| Published-image `admin init` | PASS in setup repair | `admin-init-job-recreate.log`, `admin-init-job-wait-recreate.log` |
| 4C/8GiB NewerDB Deployment and Ready Pod | NOT ACCEPTED | `deployment-apply-recreate-error.txt`, `setup-recreate-failure-resources.yaml` |
| `bash -n` and `--syntax-only` | PASS; no recovery run | `kubernetes-restart-bash-n.log`, `kubernetes-restart-syntax-only.log` |
| Runtime PID1 `SIGKILL` and same-Pod recovery | NOT RUN | No fault was injected; no recovery verdict exists |

## Cleanup and evidence

Only the exact qualification namespace was deleted after each failed setup
attempt. The final namespace lookup returned `NotFound`, and the ephemeral
TLS directory was removed and verified absent. No credentials, certificate
keys, or absolute paths are included in this report.

Primary evidence is under:

- `target/v020-k8s-4c8g-r3-release-arm64-20260829/published-image-identity.txt`
- `target/v020-k8s-4c8g-r3-release-arm64-20260829/published-image-manifest.raw.json`
- `target/v020-k8s-4c8g-r3-release-arm64-20260829/credential-audit-recreate.txt`
- `target/v020-k8s-4c8g-r3-release-arm64-20260829/certificate-verification-recreate.txt`
- `target/v020-k8s-4c8g-r3-release-arm64-20260829/minio-bucket-job-recreate.log`
- `target/v020-k8s-4c8g-r3-release-arm64-20260829/admin-init-job-recreate.log`
- `target/v020-k8s-4c8g-r3-release-arm64-20260829/deployment-apply-recreate-error.txt`
- `target/v020-k8s-4c8g-r3-release-arm64-20260829/setup-recreate-failure-events.txt`
- `target/v020-k8s-4c8g-r3-release-arm64-20260829/setup-recreate-failure-resources.yaml`
- `target/v020-k8s-4c8g-r3-release-arm64-20260829/setup-recreate-failure-namespace-after-delete.txt`
- `target/v020-k8s-4c8g-r3-release-arm64-20260829/setup-recreate-failure-tls-dir-after-cleanup.txt`

No formal performance run, commit, push, Git tag, or publication was
performed.
