use std::{fs, path::PathBuf, time::Duration};

use newerdb_storage::{
    DatabaseStore, GarbageCollectionReport, GarbageCollector, GarbageObject, InstanceDescriptor,
    InstanceStore, Manifest, ManifestFile, ObjectKind, RowMutation, SnapshotStore, Storage,
    WalBatch, WalTransaction, database_head_key, manifest_key, sst_key, wal_key,
};
use opendal::{Operator, services};
use sha2::{Digest, Sha256};
use uuid::Uuid;

struct TempRoot(PathBuf);

impl Drop for TempRoot {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn fs_storage() -> (Storage, TempRoot) {
    let root = std::env::temp_dir().join(format!("newerdb-storage-gc-{}", Uuid::now_v7()));
    let operator = Operator::new(
        services::Fs::default().root(root.to_str().expect("temporary root should be UTF-8")),
    )
    .expect("FS operator");
    (Storage::new(operator).expect("FS storage"), TempRoot(root))
}

fn checksum(bytes: &[u8]) -> String {
    let mut digest = Sha256::new();
    digest.update(bytes);
    hex::encode(digest.finalize())
}

fn transaction(id: &str) -> WalTransaction {
    WalTransaction {
        transaction_id: id.to_owned(),
        row_mutations: vec![RowMutation::Put {
            table: "items".to_owned(),
            key: id.as_bytes().to_vec(),
            value: b"value".to_vec(),
        }],
        index_mutations: Vec::new(),
        committed_at_ms: 1,
    }
}

async fn seed_reachable_graph(storage: &Storage) {
    InstanceStore::from_storage(storage.clone())
        .init(InstanceDescriptor::new("gc-instance"))
        .await
        .expect("instance initialization");
    let leases = newerdb_storage::LeaseStore::from_storage(storage.clone());
    let lease = leases.acquire("gc-holder", 0).await.expect("lease");
    let database = DatabaseStore::from_storage(storage.clone(), "gc-db").expect("database");
    database.create(lease.epoch()).await.expect("database head");

    let first = database
        .commit_at(
            &lease,
            WalBatch::new("gc-db", lease.epoch(), 1, None, vec![transaction("tx-1")]),
            100,
        )
        .await
        .expect("first WAL commit");
    let old_sst_key = sst_key("gc-db", "old-sst");
    let old_sst = storage
        .put_immutable(&old_sst_key, ObjectKind::Sst, b"old-sst")
        .await
        .expect("old SST");
    let mut old_manifest = Manifest::new("gc-db", "old-manifest", 1, 1, lease.epoch());
    old_manifest.base_wal = first.head.wal.clone();
    old_manifest.files.push(ManifestFile {
        file_id: "old-sst".to_owned(),
        table_id: "items".to_owned(),
        key: old_sst_key,
        level: 0,
        min_key: None,
        max_key: None,
        bloom_filter: Vec::new(),
        bloom_hashes: 0,
        row_count: 1,
        size_bytes: old_sst.data.len() as u64,
        checksum: checksum(&old_sst.data),
    });
    database
        .activate_manifest(&lease, &old_manifest, 200)
        .await
        .expect("old manifest activation");

    SnapshotStore::from_storage(storage.clone())
        .create(Some("fixed-old"))
        .await
        .expect("instance snapshot");

    let second = database
        .commit_at(
            &lease,
            WalBatch::new(
                "gc-db",
                lease.epoch(),
                2,
                first.head.wal.clone(),
                vec![transaction("tx-2")],
            ),
            300,
        )
        .await
        .expect("second WAL commit");
    let current_sst_key = sst_key("gc-db", "current-sst");
    let current_sst = storage
        .put_immutable(&current_sst_key, ObjectKind::Sst, b"current-sst")
        .await
        .expect("current SST");
    let mut current_manifest = Manifest::new("gc-db", "current-manifest", 2, 1, lease.epoch());
    current_manifest.base_wal = first.head.wal;
    current_manifest.files.push(ManifestFile {
        file_id: "current-sst".to_owned(),
        table_id: "items".to_owned(),
        key: current_sst_key,
        level: 0,
        min_key: None,
        max_key: None,
        bloom_filter: Vec::new(),
        bloom_hashes: 0,
        row_count: 1,
        size_bytes: current_sst.data.len() as u64,
        checksum: checksum(&current_sst.data),
    });
    database
        .activate_manifest(&lease, &current_manifest, 400)
        .await
        .expect("current manifest activation");

    assert_eq!(second.head.sequence, 2);
}

async fn put_orphan(
    storage: &Storage,
    key: String,
    kind: ObjectKind,
    payload: &[u8],
) -> GarbageObject {
    let object = storage
        .put_immutable(&key, kind, payload)
        .await
        .expect("orphan object");
    GarbageObject {
        key,
        size_bytes: object.data.len() as u64,
    }
}

fn assert_report_objects(report: &GarbageCollectionReport, expected: &[GarbageObject]) {
    let mut expected = expected.to_vec();
    expected.sort_by(|left, right| left.key.cmp(&right.key));
    assert_eq!(report.candidates, expected);
    assert_eq!(report.deleted, expected);
    assert_eq!(
        report
            .deleted
            .iter()
            .map(|object| object.size_bytes)
            .sum::<u64>(),
        expected.iter().map(|object| object.size_bytes).sum::<u64>()
    );
}

#[tokio::test]
async fn gc_retains_reachable_snapshot_and_protected_objects_and_reports_orphans() {
    let (storage, _root) = fs_storage();
    seed_reachable_graph(&storage).await;

    let orphan_wal = put_orphan(
        &storage,
        wal_key("gc-db", 99, 99),
        ObjectKind::WalBatch,
        b"orphan-wal",
    )
    .await;
    let orphan_manifest = put_orphan(
        &storage,
        manifest_key("gc-db", "orphan-manifest"),
        ObjectKind::Manifest,
        b"orphan-manifest",
    )
    .await;
    let orphan_sst = put_orphan(
        &storage,
        sst_key("gc-db", "orphan-sst"),
        ObjectKind::Sst,
        b"orphan-sst",
    )
    .await;
    let unmanaged = storage
        .put_immutable("unmanaged/orphan", ObjectKind::Sst, b"unmanaged")
        .await
        .expect("unmanaged object");

    let report = GarbageCollector::from_storage(storage.clone())
        .collect(Duration::ZERO)
        .await
        .expect("GC pass");
    assert_report_objects(&report, &[orphan_wal, orphan_manifest, orphan_sst]);

    for key in [
        newerdb_storage::SYSTEM_INSTANCE_KEY.to_owned(),
        newerdb_storage::SYSTEM_HEAD_KEY.to_owned(),
        newerdb_storage::SYSTEM_LEASE_KEY.to_owned(),
        newerdb_storage::instance_snapshot_key("fixed-old"),
        database_head_key("gc-db"),
        wal_key("gc-db", 1, 1),
        wal_key("gc-db", 1, 2),
        manifest_key("gc-db", "old-manifest"),
        manifest_key("gc-db", "current-manifest"),
        sst_key("gc-db", "old-sst"),
        sst_key("gc-db", "current-sst"),
        "unmanaged/orphan".to_owned(),
    ] {
        assert!(
            storage.operator().stat(&key).await.is_ok(),
            "reachable or protected object {key} should remain"
        );
    }
    for orphan in report.deleted {
        assert!(
            storage.operator().stat(&orphan.key).await.is_err(),
            "deleted object {} should be absent",
            orphan.key
        );
    }
    assert_eq!(
        storage
            .operator()
            .stat("unmanaged/orphan")
            .await
            .expect("unmanaged object should remain")
            .content_length(),
        unmanaged.data.len() as u64
    );
}
