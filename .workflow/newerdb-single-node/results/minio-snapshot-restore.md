# H-006 MinIO snapshot/restore acceptance

- Run ID: `1787500448-61763`
- Docker context: `orbstack`
- Docker server: `29.4.0`
- Images: `rust:1.97.1-bookworm`, `minio/minio:RELEASE.2025-07-23T15-54-02Z`, `minio/mc:RELEASE.2025-08-13T08-35-41Z`
- Build profile: `release` (workspace binaries built inside OrbStack)
- Started UTC: `2026-08-23T15:54:08Z`; finished UTC: `2026-08-23T15:57:35Z`; elapsed seconds: `207`.
- Evidence report: `/Users/livesite/Documents/ChatGPT/newerdb/.workflow/newerdb-single-node/results/minio-snapshot-restore.md`
- Lease timing: source stop completed UTC `2026-08-23T15:55:07Z`; wait requested `40` seconds; wait completed UTC `2026-08-23T15:55:47Z` after `40` seconds; compact started UTC `2026-08-23T15:55:47Z`.
- Source prefix: `acceptance/minio-snapshot-restore-1787500448-61763/source`
- Target prefix: `acceptance/minio-snapshot-restore-1787500448-61763/target`
- Scope: focused real-MinIO snapshot/restore handoff; not the 1 TiB/60-second gate, scale, performance, or soak acceptance.

## Result: PASS

- Source initial rootfs read-only: `true`; source write rootfs read-only: `true`; target daemon rootfs read-only: `true`; source isolation verifier rootfs read-only: `true`.
- Durable checkpoint: source daemon was stopped safely, the lease/skew window was waited, and release `admin compact` completed before snapshot creation.
- Snapshot A: `01a02f55-d409-78a3-b6ee-ca243a67c7ef`; Snapshot B: `01a02f57-4798-7701-97d6-a21ae3fbf41d`.
- Snapshot list before prune contained exactly two markers; `keep_last=1,max_age_seconds=0` deleted Snapshot A and retained Snapshot B.
- Marker verification before prune: `2`; after prune: `1`; old marker absent and retained marker present.
- Restore output: `restored snapshot=01a02f57-4798-7701-97d6-a21ae3fbf41d instance=snapshot-restore-1787500448-61763 target-prefix=acceptance/minio-snapshot-restore-1787500448-61763/target`
- Target fresh recovery returned all snapshot rows, accepted a target-only write, and read it back.
- Source verifier retained source rows and did not observe the target-only row; source/target object prefixes remained isolated.

### Phase completion

`build` -> `minio` -> `admin-init` -> `source-write` -> `checkpoint` -> `snapshot-a` -> `snapshot-b-input` -> `snapshot-b` -> `prune` -> `restore` -> `target-recovery` -> `isolation` -> `complete`

### Checkpoint and prune evidence

```text
compaction checkpoint completed; gc-candidates=0 gc-deleted=0 gc-bytes=0
snapshot retention completed; retained=1 deleted=1
deleted	01a02f55-d409-78a3-b6ee-ca243a67c7ef
```

### Snapshot list after prune

```text
01a02f57-4798-7701-97d6-a21ae3fbf41d	snapshot-restore-1787500448-61763	1787500644256	1	7
```

### Snapshot marker listing

#### Before prune
```text
local/newerdb/acceptance/minio-snapshot-restore-1787500448-61763/source/_system/snapshots/01a02f55-d409-78a3-b6ee-ca243a67c7ef
local/newerdb/acceptance/minio-snapshot-restore-1787500448-61763/source/_system/snapshots/01a02f57-4798-7701-97d6-a21ae3fbf41d
```

#### After prune
```text
local/newerdb/acceptance/minio-snapshot-restore-1787500448-61763/source/_system/snapshots/01a02f57-4798-7701-97d6-a21ae3fbf41d
```

### Source/target admin checks

```text
source: ok instance=snapshot-restore-1787500448-61763 format-v1 system-sequence=2 fencing-epoch=4 databases=1
target: ok instance=snapshot-restore-1787500448-61763 format-v1 system-sequence=2 fencing-epoch=4 databases=1
```

### Target recovery query

```text
ID	NOTE
1	snapshot-base-1
2	snapshot-base-2
3	snapshot-base-3
4	snapshot-newer-4
5	target-only-5
```

## Cleanup
- PASS: named source/target daemons, MinIO container, network, and volume were removed; no matching resources remain.
