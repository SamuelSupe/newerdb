# Kubernetes same-Pod recovery result — 4C/8GiB r1

## Decision

**NOT_ACCEPTED — `INJECTION_FAILED`; no Kubernetes recovery verdict.**

The one-time OrbStack Kubernetes run reached a ready NewerDB Pod and passed the
pre-fault SQL marker check. The acceptance script then issued its original
`kubectl exec ... kill -9 1` fault injection and received exit status `0`, but
the kubelet did not restart the NewerDB container. The Pod UID, container ID,
restart count, and start time were unchanged after the 60-second recovery
window, so post-fault SQL read/write and data validation were not observed.
This is a failed fault-injection attempt, not a product-wide capacity claim.

## Environment and setup

- Kubernetes context: `orbstack`; node architecture: `arm64`.
- Temporary namespace: `newerdb`; it was absent before the run and was deleted
  after evidence collection. The post-delete check returned `NotFound`.
- NewerDB image: `newerdb:v020-stage1-arm64`.
- NewerDB image ID: `sha256:214190bcd3550f6542bc66f43d6a2436c549b8868560b414aeae62a06a1325e0`.
- MinIO ran as a temporary Service/Deployment with an emptyDir backend and a
  unique per-run bucket/prefix. The bucket-init Job completed after one retry;
  the NewerDB admin-init Job completed and initialized `format-v1`.
- NewerDB Pod resource contract: requests=limits `4 CPU` and `8GiB`;
  Kubernetes QoS class `Guaranteed`.
- Startup, readiness, and liveness probes were present; the NewerDB container
  was `Ready` before fault injection.

## Recovery observations

| Observation | Before fault | After 60s window | Result |
|---|---|---|---|
| Pod | `newerdb-58d7c9647f-l78sb` | same Pod | UID unchanged |
| Pod UID | `5242b8c9-10d3-4044-b9f9-023ddf1bf5e4` | same | expected identity preserved |
| NewerDB container ID | `docker://ff995100eb229b55ef235afaa5a66feb8d8570d4cad9665f8b5278571adb8f00` | same | no replacement |
| restart count | `0` | `0` | **not incremented** |
| container start time | `2026-08-27T08:06:59Z` | same | container never restarted |
| SQL pre-fault marker | `982451653` inserted and read | — | passed |
| SQL post-fault read/write | — | not observed | **failed recovery gate** |
| post-recovery data marker | — | not validated | no post-fault SQL session |

The fault command itself returned status `0`, recorded in
`target/v020-k8s-4c8g-r1/restart/sigkill-kubectl-status.txt`, while the
acceptance result recorded `SQL read/write did not recover within 60 seconds`.
The unchanged container state demonstrates that this r1 run did not exercise
the required kubelet restart path. A subsequent runtime-specific injection
change must be validated in a new run; this report does not pre-judge that run.

## Cleanup and evidence

Cleanup passed for this run: events, Pod descriptions/logs, and final Pod JSON
were collected before deleting only the temporary `newerdb` namespace; the
namespace deletion and post-delete `NotFound` check are recorded in
`target/v020-k8s-4c8g-r1/namespace-delete.log` and
`target/v020-k8s-4c8g-r1/namespace-after-delete.txt`. Temporary credentials,
certificates, and private keys were removed and are not included in this
report.

Raw evidence:

- `target/v020-k8s-4c8g-r1/restart/pod-before.json`
- `target/v020-k8s-4c8g-r1/restart/pods-final.json`
- `target/v020-k8s-4c8g-r1/restart/sigkill-kubectl-status.txt`
- `target/v020-k8s-4c8g-r1/restart/sql-before.txt`
- `target/v020-k8s-4c8g-r1/kubernetes-restart.log`
- `target/v020-k8s-4c8g-r1/restart/events.txt`
- `target/v020-k8s-4c8g-r1/events-before-namespace-delete.txt`
- `target/v020-k8s-4c8g-r1/pod-newerdb-58d7c9647f-l78sb.describe.txt`
- `target/v020-k8s-4c8g-r1/pod-newerdb-58d7c9647f-l78sb.log`

The 1TiB scenario remains explicitly excluded from v0.2 and is not a blocker
for this recovery result. No formal performance result is claimed here.
