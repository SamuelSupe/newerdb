# OrbStack MinIO single-active acceptance result

Date: 2026-08-23

Status: **passed for the expanded physical-index and system-catalog checkpoint
handoff milestone**. WP-006 remains `in_progress`; the complete fault-cut-point,
security, scale, and performance matrix is not complete.

## Environment and invocation

- OrbStack Docker server `29.4.0`.
- Linux build and disposable client/daemon containers used
  `rust:1.97.1-bookworm`; `cargo build --workspace` completed in the container.
- MinIO used `minio/minio:RELEASE.2025-07-23T15-54-02Z`; the storage path used
  OpenDAL `0.58.2` S3 with the endpoint reachable only inside the disposable
  Docker network.
- The run used
  [`scripts/acceptance/minio-single-active.sh`](../../../scripts/acceptance/minio-single-active.sh).
  MinIO credentials and the bootstrap account were generated randomly at
  runtime, injected through environment variables, and are not recorded here.
- A and B used read-only daemon containers, an ephemeral `/tmp`, and disposable
  scratch directories. The only retained state was the MinIO volume.

## Observed run

The script completed all assertions, exited `0`, and printed `PASS`. The key
command semantics and results were:

| Stage | Observed result |
| --- | --- |
| Object-store initialization | `admin init` and the initial `admin check` succeeded; the system head started at sequence `0`. |
| Node A workload | A became ready, created `accounts(id, region, note)`, committed six independent rows, created the non-unique `accounts_region_idx`, and verified `EXPLAIN ... WHERE region = 'west'` contained `SecondaryIndexLookup`. The indexed equality query returned the two west rows. |
| Active lease guard | `admin compact` while A held the lease failed closed with SQLSTATE `57P03` and `node is not the current lease holder`. |
| Pre-expiry takeover guard | B started before expiry but did not become ready and exited with code `1`. |
| A destruction | A was killed and removed; its scratch directory was deleted and checked absent. The run waited `36s` for the configured 30s lease plus the 5s clock-skew window. |
| Post-expiry checkpoint | `admin compact` acquired the expired lease and returned `compaction checkpoint completed; gc-candidates=0 gc-deleted=0 gc-bytes=0`. The script asserted both `_system/manifests/` and `_system/sst/`, plus database `manifests/` and `sst/` objects. |
| Fresh B recovery | After another `36s` lease window, B's scratch was emptied and B started from that empty directory. B became ready and recovered all six committed A rows. |
| Fresh physical-index read | B's `EXPLAIN ... WHERE region = 'west'` again contained `SecondaryIndexLookup`; the equality query returned the expected west rows. |
| Indexed DML after recovery | `UPDATE ... SET region = 'moved' ... WHERE region = 'west'` moved both rows; querying the old key found no old values. `DELETE ... WHERE region = 'east'` removed both east rows; querying that key found neither deleted value. B then inserted `id=7, region='west', note='continued-on-b'` and read the retained, moved, and new rows without the deleted rows reappearing. |
| Post-recovery validation | `admin check` succeeded with `ok instance=acceptance-instance-v1 format-v1 system-sequence=5 fencing-epoch=3 databases=1`. |
| Cleanup | Acceptance containers, network, MinIO volume, build target, scratch directories, and temporary root were cleaned up. A post-run container/network/volume check found no `newerdb-acceptance-*` leftovers. |

This run demonstrates the expanded single-active handoff: a new server with no
local state can recover the durable system catalog, database checkpoint, and
secondary-index metadata from MinIO, execute an indexed equality read, apply
indexed-column UPDATE/DELETE and a subsequent INSERT, and preserve the
no-resurrection invariant. The script uses object-path assertions and does not
parse private Manifest JSON or claim a particular number of SST blocks read.

## Remaining evidence

- WAL upload/head-CAS crash cut points, orphan-WAL GC, and unknown commit-result
  handling.
- The same-round [MinIO stale-holder network partition acceptance](minio-network-partition.md)
  already passed the Docker-network partition, renewal loss, takeover, stale
  ETag, reconnect, and post-fencing write assertions. A broader WAN,
  packet-loss, and provider-behavior matrix remains open beyond that
  deterministic partition.
- TLS downgrade rejection, authentication/authorization limits, malformed
  frames, cancellation, slow clients, and connection-limit tests.
- Ten-minute mixed OLTP performance baseline with 256 connections/64 active
  sessions and checkpoint/compaction/GC measurements.
- This acceptance does not establish the 1 TiB/10M-row takeover target or
  production-scale compaction latency.
