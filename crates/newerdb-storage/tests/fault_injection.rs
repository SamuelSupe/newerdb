use std::{
    fs,
    path::{Path, PathBuf},
    time::Duration,
};

use newerdb_storage::{
    CLOCK_SKEW_MS, DatabaseStore, FaultInjector, FaultOperation, GarbageCollector,
    InstanceDescriptor, InstanceStore, LEASE_TTL_MS, LeaseStore, Manifest, ObjectKind, RowMutation,
    SYSTEM_LEASE_KEY, Storage, StorageError, WalBatch, WalTransaction, database_head_key,
    manifest_key, wal_key,
};
use opendal::{Operator, services};
use uuid::Uuid;

struct TempRoot {
    path: PathBuf,
}

impl TempRoot {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!("newerdb-storage-fault-{}", Uuid::now_v7()));
        fs::create_dir_all(&path).expect("fault-injection test root should be created");
        Self { path }
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempRoot {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

struct Fixture {
    root: TempRoot,
    storage: Storage,
    injector: FaultInjector,
    leases: LeaseStore,
    lease: newerdb_storage::LeaseToken,
    database: DatabaseStore,
}

impl Fixture {
    async fn new() -> Self {
        let root = TempRoot::new();
        let operator = Operator::new(
            services::Fs::default().root(root.path().to_str().expect("UTF-8 test path")),
        )
        .expect("FS operator should initialize");
        let injector = FaultInjector::default();
        let storage = Storage::new(operator)
            .expect("FS storage should initialize")
            .with_fault_injector(injector.clone());
        InstanceStore::from_storage(storage.clone())
            .init(InstanceDescriptor::new("fault-injection-instance"))
            .await
            .expect("instance descriptor should initialize");
        let leases = LeaseStore::from_storage(storage.clone());
        let lease = leases
            .acquire("fault-holder", 0)
            .await
            .expect("initial lease should be acquired");
        let database = DatabaseStore::from_storage(storage.clone(), "fault-db")
            .expect("database store should initialize");
        database
            .create(lease.epoch())
            .await
            .expect("database head should initialize");
        Self {
            root,
            storage,
            injector,
            leases,
            lease,
            database,
        }
    }

    fn reopen(&self) -> Storage {
        let operator = Operator::new(
            services::Fs::default().root(self.root.path().to_str().expect("UTF-8 test path")),
        )
        .expect("fresh FS operator should initialize");
        Storage::new(operator).expect("fresh storage should initialize")
    }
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

fn first_batch(lease: &newerdb_storage::LeaseToken, id: &str) -> WalBatch {
    WalBatch::new("fault-db", lease.epoch(), 1, None, vec![transaction(id)])
}

#[tokio::test]
async fn wal_write_failure_keeps_head_unchanged_and_retry_commits() {
    let fixture = Fixture::new().await;
    let wal_path = wal_key("fault-db", fixture.lease.epoch(), 1);
    fixture
        .injector
        .fail_next(FaultOperation::WriteImmutable, Some(wal_path.clone()))
        .await;

    let before = fixture
        .database
        .load_head()
        .await
        .expect("head should be readable before fault")
        .value;
    let failed = fixture
        .database
        .commit_at(
            &fixture.lease,
            first_batch(&fixture.lease, "wal-before-write"),
            100,
        )
        .await;
    assert!(matches!(
        failed,
        Err(StorageError::InjectedFault {
            operation: "write_immutable",
            path
        }) if path == wal_path
    ));
    let after = fixture
        .database
        .load_head()
        .await
        .expect("head should remain readable after fault")
        .value;
    assert_eq!(after, before, "failed WAL write must not advance the head");
    assert!(
        fixture.storage.operator().stat(&wal_path).await.is_err(),
        "a WAL rejected before upload must not exist"
    );

    fixture.injector.clear().await;
    fixture
        .database
        .commit_at(
            &fixture.lease,
            first_batch(&fixture.lease, "wal-after-write-retry"),
            101,
        )
        .await
        .expect("the same cut point should recover after clearing the rule");
    let recovered = fixture
        .database
        .recover()
        .await
        .expect("successful retry should be recoverable");
    assert_eq!(recovered.transactions.len(), 1);
    assert_eq!(
        recovered.transactions[0].transaction_id,
        "wal-after-write-retry"
    );
}

#[tokio::test]
async fn head_cas_failure_leaves_orphan_uncommitted_and_retry_commits() {
    let fixture = Fixture::new().await;
    let head_path = database_head_key("fault-db");
    let wal_path = wal_key("fault-db", fixture.lease.epoch(), 1);
    let batch = first_batch(&fixture.lease, "orphaned");
    fixture
        .injector
        .fail_next(FaultOperation::WriteIfMatch, Some(head_path.clone()))
        .await;

    let failed = fixture
        .database
        .commit_at(&fixture.lease, batch.clone(), 100)
        .await;
    assert!(matches!(
        failed,
        Err(StorageError::InjectedFault {
            operation: "write_if_match",
            path
        }) if path == head_path
    ));
    assert!(
        fixture.storage.operator().stat(&wal_path).await.is_ok(),
        "WAL-before-head must remain as an orphan after a failed head CAS"
    );
    let head = fixture
        .database
        .head()
        .await
        .expect("head should be readable");
    assert_eq!(head.sequence, 0);
    assert!(head.wal.is_none());
    let recovery = fixture
        .database
        .recover()
        .await
        .expect("orphan WAL must not make recovery fail");
    assert!(
        recovery.transactions.is_empty(),
        "unreachable WAL must not be reported as committed"
    );

    fixture.injector.clear().await;
    fixture
        .database
        .commit_at(&fixture.lease, batch, 101)
        .await
        .expect("retry should accept the exact immutable orphan and publish its head");
    let recovery = fixture
        .database
        .recover()
        .await
        .expect("retry should be recoverable");
    assert_eq!(recovery.transactions.len(), 1);
    assert_eq!(recovery.transactions[0].transaction_id, "orphaned");
}

#[tokio::test]
async fn failed_lease_renewal_cas_cannot_commit_after_safety_deadline() {
    let fixture = Fixture::new().await;
    fixture
        .injector
        .fail_next(
            FaultOperation::WriteIfMatch,
            Some(SYSTEM_LEASE_KEY.to_owned()),
        )
        .await;
    let failed = fixture.leases.renew(&fixture.lease, 1_000).await;
    assert!(matches!(
        failed,
        Err(StorageError::InjectedFault {
            operation: "write_if_match",
            path
        }) if path == SYSTEM_LEASE_KEY
    ));
    let current = fixture
        .leases
        .load()
        .await
        .expect("lease should remain readable");
    assert_eq!(current.value.expires_at_ms, LEASE_TTL_MS);

    let batch = first_batch(&fixture.lease, "unsafe-after-renew-failure");
    let unsafe_at = LEASE_TTL_MS - CLOCK_SKEW_MS + 1;
    let commit = fixture
        .database
        .commit_at(&fixture.lease, batch, unsafe_at)
        .await;
    assert!(matches!(commit, Err(StorageError::LeaseExpired)));
    assert_eq!(fixture.database.head().await.expect("head").sequence, 0);
}

#[tokio::test]
async fn manifest_head_cas_failure_does_not_publish_checkpoint() {
    let fixture = Fixture::new().await;
    fixture
        .database
        .commit_at(
            &fixture.lease,
            first_batch(&fixture.lease, "manifest-base"),
            100,
        )
        .await
        .expect("manifest base commit should succeed");
    let base_wal = fixture
        .database
        .head()
        .await
        .expect("head")
        .wal
        .expect("base WAL");
    let manifest = {
        let mut manifest = Manifest::new("fault-db", "manifest-fault", 1, 1, fixture.lease.epoch());
        manifest.base_wal = Some(base_wal);
        manifest
    };
    let head_path = database_head_key("fault-db");
    fixture
        .injector
        .fail_next(FaultOperation::WriteIfMatch, Some(head_path.clone()))
        .await;
    let failed = fixture
        .database
        .activate_manifest(&fixture.lease, &manifest, 200)
        .await;
    assert!(matches!(
        failed,
        Err(StorageError::InjectedFault {
            operation: "write_if_match",
            path
        }) if path == head_path
    ));
    assert!(
        fixture
            .database
            .head()
            .await
            .expect("head")
            .manifest
            .is_none(),
        "failed manifest head CAS must not publish a checkpoint"
    );
    assert!(
        fixture
            .storage
            .operator()
            .stat(&manifest_key("fault-db", "manifest-fault"))
            .await
            .is_ok(),
        "the immutable manifest may remain as an unpublished orphan"
    );

    fixture.injector.clear().await;
    fixture
        .database
        .activate_manifest(&fixture.lease, &manifest, 201)
        .await
        .expect("cleared fault should permit manifest activation");
    assert_eq!(
        fixture
            .database
            .head()
            .await
            .expect("head")
            .manifest
            .expect("active manifest")
            .key,
        manifest_key("fault-db", "manifest-fault")
    );
}

#[tokio::test]
async fn gc_delete_failure_does_not_report_object_as_deleted() {
    let fixture = Fixture::new().await;
    let orphan_path = wal_key("fault-db", fixture.lease.epoch(), 99);
    fixture
        .storage
        .put_immutable(&orphan_path, ObjectKind::WalBatch, b"orphan")
        .await
        .expect("orphan WAL should be written");
    fixture
        .injector
        .fail_next(FaultOperation::Delete, Some(orphan_path.clone()))
        .await;

    let collector = GarbageCollector::from_storage(fixture.storage.clone());
    let failed = collector.collect(Duration::ZERO).await;
    assert!(matches!(
        failed,
        Err(StorageError::InjectedFault {
            operation: "delete",
            path
        }) if path == orphan_path
    ));
    assert!(
        fixture.storage.operator().stat(&orphan_path).await.is_ok(),
        "a failed delete must leave the object present and unreported"
    );

    fixture.injector.clear().await;
    let report = collector
        .collect(Duration::ZERO)
        .await
        .expect("cleared delete fault should allow GC to finish");
    assert!(
        report
            .deleted
            .iter()
            .any(|object| object.key == orphan_path)
    );
    assert!(fixture.storage.operator().stat(&orphan_path).await.is_err());
}

#[tokio::test]
async fn successful_head_cas_with_lost_response_is_present_on_fresh_recovery() {
    let fixture = Fixture::new().await;
    fixture.injector.clear().await;
    let batch = first_batch(&fixture.lease, "response-unknown");
    let _client_response_lost = fixture
        .database
        .commit_at(&fixture.lease, batch, 100)
        .await
        .expect("head CAS should succeed before simulating a lost response");

    let fresh_storage = fixture.reopen();
    let fresh_database = DatabaseStore::from_storage(fresh_storage, "fault-db")
        .expect("fresh database store should initialize");
    let recovery = fresh_database
        .recover()
        .await
        .expect("fresh recovery should read the authoritative head and WAL");
    assert_eq!(recovery.head.sequence, 1);
    assert_eq!(recovery.transactions.len(), 1);
    assert_eq!(recovery.transactions[0].transaction_id, "response-unknown");
}
