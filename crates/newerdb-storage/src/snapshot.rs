use std::{
    collections::{BTreeMap, BTreeSet},
    time::Duration,
};

use uuid::Uuid;

use crate::{
    DatabaseHead, InstanceDescriptor, InstanceSnapshot, LeaseRecord, Manifest, ObjectKind,
    SnapshotHead, SnapshotObject, Storage, StorageError, SystemHead, WalBatch, WalPointer,
    database_head_key, instance_snapshot_key,
    keys::{SYSTEM_HEAD_KEY, SYSTEM_INSTANCE_KEY, SYSTEM_LEASE_KEY},
    storage::{decode_model, encode_model, sha256_hex},
};

const CAPTURE_ATTEMPTS: usize = 4;

/// Bounds how many instance snapshots continue to pin immutable objects.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SnapshotRetentionPolicy {
    /// Always retain this many newest snapshots.
    pub keep_last: usize,
    /// Also retain snapshots no older than this duration.
    pub max_age: Option<Duration>,
}

impl SnapshotRetentionPolicy {
    /// Construct a retention policy with at least one active safeguard.
    pub fn new(keep_last: usize, max_age: Option<Duration>) -> Result<Self, StorageError> {
        if keep_last == 0 && max_age.is_none() {
            return Err(StorageError::InvalidConfiguration(
                "snapshot retention requires keep_last or max_age".to_string(),
            ));
        }
        Ok(Self { keep_last, max_age })
    }
}

/// Auditable result of deleting expired snapshot markers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SnapshotPruneReport {
    /// Snapshot identities kept by count or age.
    pub retained: Vec<String>,
    /// Snapshot identities whose marker objects were deleted.
    pub deleted: Vec<String>,
}

/// Online instance snapshot graphs and restore into an empty object prefix.
#[derive(Clone, Debug)]
pub struct SnapshotStore {
    storage: Storage,
}

impl SnapshotStore {
    /// Construct an instance snapshot store.
    #[must_use]
    pub fn from_storage(storage: Storage) -> Self {
        Self { storage }
    }

    /// Capture stable system and database heads plus their immutable reachable objects.
    pub async fn create(
        &self,
        snapshot_id: Option<&str>,
    ) -> Result<InstanceSnapshot, StorageError> {
        let snapshot_id = snapshot_id.map_or_else(|| Uuid::now_v7().to_string(), str::to_owned);
        validate_snapshot_id(&snapshot_id)?;
        let instance_bytes = self.storage.read(SYSTEM_INSTANCE_KEY).await?.data;
        let instance: InstanceDescriptor =
            decode_model(ObjectKind::InstanceDescriptor, &instance_bytes)?;
        let instance_object = snapshot_object(SYSTEM_INSTANCE_KEY, &instance_bytes)?;

        for _ in 0..CAPTURE_ATTEMPTS {
            let (system_head, mut objects, system_etag) = self.capture_system_head().await?;
            let database_keys = self.database_head_keys().await?;
            let mut database_heads = Vec::with_capacity(database_keys.len());
            for key in database_keys {
                let (head, database_objects) = self.capture_database_head(&key).await?;
                database_heads.push(head);
                merge_objects(&mut objects, database_objects)?;
            }
            let current_system = self.storage.read(SYSTEM_HEAD_KEY).await?;
            if current_system.etag != system_etag || current_system.data != system_head.data {
                continue;
            }
            database_heads.sort_by(|left, right| left.key.cmp(&right.key));
            let snapshot = InstanceSnapshot {
                snapshot_id: snapshot_id.clone(),
                instance_id: instance.instance_id.clone(),
                instance: instance_object,
                system_head,
                database_heads,
                objects: objects.into_values().collect(),
                created_at_ms: crate::storage::unix_time_ms(),
            };
            self.write_snapshot(&snapshot).await?;
            return Ok(snapshot);
        }
        Err(StorageError::InvalidCommit(
            "system catalog changed repeatedly while capturing snapshot".to_string(),
        ))
    }

    /// Load and validate one instance-level snapshot graph.
    pub async fn load(&self, snapshot_id: &str) -> Result<InstanceSnapshot, StorageError> {
        validate_snapshot_id(snapshot_id)?;
        let object = self
            .storage
            .read(&instance_snapshot_key(snapshot_id))
            .await?;
        let snapshot: InstanceSnapshot = decode_model(ObjectKind::Snapshot, &object.data)?;
        if snapshot.snapshot_id != snapshot_id {
            return Err(StorageError::InvalidCommit(
                "snapshot object identity does not match its key".to_string(),
            ));
        }
        Ok(snapshot)
    }

    /// List all instance-level snapshots under the source prefix.
    pub async fn list(&self) -> Result<Vec<InstanceSnapshot>, StorageError> {
        let mut snapshots = Vec::new();
        for entry in self.storage.operator().list("_system/snapshots/").await? {
            if entry.metadata().is_dir() {
                continue;
            }
            let path = entry.path().trim_end_matches('/');
            let Some(snapshot_id) = path.rsplit('/').next() else {
                continue;
            };
            if snapshot_id.is_empty() {
                continue;
            }
            snapshots.push(self.load(snapshot_id).await?);
        }
        snapshots.sort_by(|left, right| {
            left.created_at_ms
                .cmp(&right.created_at_ms)
                .then_with(|| left.snapshot_id.cmp(&right.snapshot_id))
        });
        Ok(snapshots)
    }

    /// Delete expired snapshot markers. Their immutable object graphs become
    /// eligible for the normal two-mark garbage collector.
    pub async fn prune(
        &self,
        policy: SnapshotRetentionPolicy,
    ) -> Result<SnapshotPruneReport, StorageError> {
        let snapshots = self.list().await?;
        let keep_from = snapshots.len().saturating_sub(policy.keep_last);
        let max_age_ms = policy
            .max_age
            .map(|age| {
                i64::try_from(age.as_millis()).map_err(|_| {
                    StorageError::InvalidConfiguration(
                        "snapshot retention max_age is out of range".to_string(),
                    )
                })
            })
            .transpose()?;
        let now_ms = crate::storage::unix_time_ms();
        let mut report = SnapshotPruneReport {
            retained: Vec::new(),
            deleted: Vec::new(),
        };
        for (index, snapshot) in snapshots.into_iter().enumerate() {
            let retained_by_count = index >= keep_from;
            let retained_by_age = max_age_ms.is_some_and(|max_age_ms| {
                now_ms.saturating_sub(snapshot.created_at_ms) <= max_age_ms
            });
            if retained_by_count || retained_by_age {
                report.retained.push(snapshot.snapshot_id);
            } else {
                self.storage
                    .delete_object(&instance_snapshot_key(&snapshot.snapshot_id))
                    .await?;
                report.deleted.push(snapshot.snapshot_id);
            }
        }
        Ok(report)
    }

    /// Restore a snapshot to a separately configured, completely empty prefix.
    pub async fn restore(
        &self,
        snapshot_id: &str,
        target: &Storage,
    ) -> Result<InstanceSnapshot, StorageError> {
        let target_entries = target.operator().list("").await?;
        if target_entries
            .iter()
            .any(|entry| !entry.path().trim_matches('/').is_empty())
        {
            return Err(StorageError::InvalidConfiguration(
                "snapshot restore target prefix is not empty".to_string(),
            ));
        }
        let snapshot = self.load(snapshot_id).await?;
        self.copy_object(&snapshot.instance, target).await?;
        for object in &snapshot.objects {
            self.copy_object(object, target).await?;
        }
        for head in &snapshot.database_heads {
            write_snapshot_head(target, head, ObjectKind::DatabaseHead).await?;
        }
        seed_restored_lease(target, &snapshot).await?;
        write_snapshot_head(target, &snapshot.system_head, ObjectKind::SystemHead).await?;
        let encoded = encode_model(ObjectKind::Snapshot, &snapshot)?;
        target
            .write_immutable(&instance_snapshot_key(snapshot_id), encoded)
            .await?;
        Ok(snapshot)
    }

    async fn capture_system_head(
        &self,
    ) -> Result<
        (
            SnapshotHead,
            BTreeMap<String, SnapshotObject>,
            Option<String>,
        ),
        StorageError,
    > {
        let object = self.storage.read(SYSTEM_HEAD_KEY).await?;
        let head: SystemHead = decode_model(ObjectKind::SystemHead, &object.data)?;
        let mut objects = BTreeMap::new();
        collect_reachable(
            &self.storage,
            head.wal.as_ref(),
            head.manifest.as_ref(),
            &mut objects,
        )
        .await?;
        Ok((
            snapshot_head(SYSTEM_HEAD_KEY, object.data),
            objects,
            object.etag,
        ))
    }

    async fn capture_database_head(
        &self,
        path: &str,
    ) -> Result<(SnapshotHead, BTreeMap<String, SnapshotObject>), StorageError> {
        for _ in 0..CAPTURE_ATTEMPTS {
            let object = self.storage.read(path).await?;
            let head: DatabaseHead = decode_model(ObjectKind::DatabaseHead, &object.data)?;
            if database_head_key(&head.database_id) != path {
                return Err(StorageError::InvalidCommit(
                    "database head identity does not match its key".to_string(),
                ));
            }
            let mut objects = BTreeMap::new();
            collect_reachable(
                &self.storage,
                head.wal.as_ref(),
                head.manifest.as_ref(),
                &mut objects,
            )
            .await?;
            let current = self.storage.read(path).await?;
            if current.etag == object.etag && current.data == object.data {
                return Ok((snapshot_head(path, object.data), objects));
            }
        }
        Err(StorageError::InvalidCommit(format!(
            "database head {path} changed repeatedly while capturing snapshot"
        )))
    }

    async fn database_head_keys(&self) -> Result<Vec<String>, StorageError> {
        let mut database_ids = BTreeSet::new();
        for entry in self.storage.operator().list("databases/").await? {
            let remainder = entry
                .path()
                .strip_prefix("databases/")
                .unwrap_or(entry.path())
                .trim_matches('/');
            if let Some(database_id) = remainder.split('/').next()
                && !database_id.is_empty()
            {
                database_ids.insert(database_id.to_string());
            }
        }
        Ok(database_ids
            .into_iter()
            .map(|database_id| database_head_key(&database_id))
            .collect())
    }

    async fn write_snapshot(&self, snapshot: &InstanceSnapshot) -> Result<(), StorageError> {
        let path = instance_snapshot_key(&snapshot.snapshot_id);
        let encoded = encode_model(ObjectKind::Snapshot, snapshot)?;
        match self.storage.write_immutable(&path, encoded.clone()).await {
            Ok(_) => Ok(()),
            Err(StorageError::Conflict { .. }) => {
                if self.storage.read(&path).await?.data == encoded {
                    Ok(())
                } else {
                    Err(StorageError::InvalidCommit(
                        "snapshot identity already contains a different graph".to_string(),
                    ))
                }
            }
            Err(error) => Err(error),
        }
    }

    async fn copy_object(
        &self,
        object: &SnapshotObject,
        target: &Storage,
    ) -> Result<(), StorageError> {
        let bytes = self.storage.read(&object.key).await?.data;
        if sha256_hex(&bytes) != object.checksum
            || u64::try_from(bytes.len()).ok() != Some(object.size_bytes)
        {
            return Err(StorageError::InvalidCommit(format!(
                "snapshot object {} no longer matches its checksum",
                object.key
            )));
        }
        target.write_immutable(&object.key, bytes).await?;
        Ok(())
    }
}

pub(crate) async fn current_reachable_keys(
    storage: &Storage,
) -> Result<BTreeSet<String>, StorageError> {
    let snapshots = SnapshotStore::from_storage(storage.clone());
    let mut reachable = BTreeSet::from([
        SYSTEM_INSTANCE_KEY.to_owned(),
        SYSTEM_HEAD_KEY.to_owned(),
        SYSTEM_LEASE_KEY.to_owned(),
    ]);
    let (system_head, objects, _) = snapshots.capture_system_head().await?;
    reachable.insert(system_head.key);
    reachable.extend(objects.into_keys());
    for head_key in snapshots.database_head_keys().await? {
        let (head, objects) = snapshots.capture_database_head(&head_key).await?;
        reachable.insert(head.key);
        reachable.extend(objects.into_keys());
    }
    for snapshot in snapshots.list().await? {
        reachable.insert(instance_snapshot_key(&snapshot.snapshot_id));
        reachable.insert(snapshot.instance.key);
        reachable.insert(snapshot.system_head.key);
        reachable.extend(snapshot.database_heads.into_iter().map(|head| head.key));
        reachable.extend(snapshot.objects.into_iter().map(|object| object.key));
    }
    Ok(reachable)
}

async fn seed_restored_lease(
    target: &Storage,
    snapshot: &InstanceSnapshot,
) -> Result<(), StorageError> {
    let system: SystemHead = decode_model(ObjectKind::SystemHead, &snapshot.system_head.data)?;
    let mut epoch = system.fencing_epoch;
    for head in &snapshot.database_heads {
        let database: DatabaseHead = decode_model(ObjectKind::DatabaseHead, &head.data)?;
        epoch = epoch.max(database.fencing_epoch);
    }
    let lease = LeaseRecord {
        holder_id: "snapshot-restore".to_owned(),
        fencing_epoch: epoch,
        issued_at_ms: 0,
        expires_at_ms: 0,
    };
    target
        .write_immutable(
            SYSTEM_LEASE_KEY,
            encode_model(ObjectKind::LeaseRecord, &lease)?,
        )
        .await?;
    Ok(())
}

async fn collect_reachable(
    storage: &Storage,
    wal: Option<&WalPointer>,
    manifest_pointer: Option<&crate::ManifestPointer>,
    output: &mut BTreeMap<String, SnapshotObject>,
) -> Result<(), StorageError> {
    let manifest = if let Some(pointer) = manifest_pointer {
        let bytes = read_checksummed(storage, &pointer.key, &pointer.checksum).await?;
        let manifest: Manifest = decode_model(ObjectKind::Manifest, &bytes)?;
        insert_snapshot_object(output, snapshot_object(&pointer.key, &bytes)?)?;
        for file in &manifest.files {
            let metadata = storage.operator().stat(&file.key).await?;
            if !metadata.is_file() || metadata.content_length() != file.size_bytes {
                return Err(StorageError::InvalidCommit(format!(
                    "snapshot SST metadata mismatch at {}",
                    file.key
                )));
            }
            insert_snapshot_object(
                output,
                SnapshotObject {
                    key: file.key.clone(),
                    checksum: file.checksum.clone(),
                    size_bytes: file.size_bytes,
                },
            )?;
        }
        for file in &manifest.index_files {
            let metadata = storage.operator().stat(&file.key).await?;
            if !metadata.is_file() || metadata.content_length() != file.size_bytes {
                return Err(StorageError::InvalidCommit(format!(
                    "snapshot index SST metadata mismatch at {}",
                    file.key
                )));
            }
            insert_snapshot_object(
                output,
                SnapshotObject {
                    key: file.key.clone(),
                    checksum: file.checksum.clone(),
                    size_bytes: file.size_bytes,
                },
            )?;
        }
        Some(manifest)
    } else {
        None
    };

    let base = manifest
        .as_ref()
        .and_then(|manifest| manifest.base_wal.as_ref());
    let mut pointer = wal.cloned();
    while let Some(current) = pointer {
        let bytes = read_checksummed(storage, &current.key, &current.checksum).await?;
        let batch: WalBatch = decode_model(ObjectKind::WalBatch, &bytes)?;
        insert_snapshot_object(output, snapshot_object(&current.key, &bytes)?)?;
        if base == Some(&current) {
            break;
        }
        pointer = batch.previous;
    }
    Ok(())
}

async fn read_checksummed(
    storage: &Storage,
    path: &str,
    expected_checksum: &str,
) -> Result<Vec<u8>, StorageError> {
    let bytes = storage.read(path).await?.data;
    if sha256_hex(&bytes) != expected_checksum {
        return Err(StorageError::InvalidCommit(format!(
            "snapshot source checksum mismatch at {path}"
        )));
    }
    Ok(bytes)
}

fn snapshot_object(path: &str, bytes: &[u8]) -> Result<SnapshotObject, StorageError> {
    Ok(SnapshotObject {
        key: path.to_string(),
        checksum: sha256_hex(bytes),
        size_bytes: u64::try_from(bytes.len()).map_err(|_| {
            StorageError::InvalidCommit("snapshot object size is out of range".to_string())
        })?,
    })
}

fn snapshot_head(path: &str, data: Vec<u8>) -> SnapshotHead {
    SnapshotHead {
        key: path.to_string(),
        checksum: sha256_hex(&data),
        data,
    }
}

fn insert_snapshot_object(
    objects: &mut BTreeMap<String, SnapshotObject>,
    object: SnapshotObject,
) -> Result<(), StorageError> {
    if let Some(existing) = objects.get(&object.key)
        && existing != &object
    {
        return Err(StorageError::InvalidCommit(format!(
            "object {} has conflicting snapshot references",
            object.key
        )));
    }
    objects.insert(object.key.clone(), object);
    Ok(())
}

fn merge_objects(
    target: &mut BTreeMap<String, SnapshotObject>,
    source: BTreeMap<String, SnapshotObject>,
) -> Result<(), StorageError> {
    for object in source.into_values() {
        insert_snapshot_object(target, object)?;
    }
    Ok(())
}

async fn write_snapshot_head(
    target: &Storage,
    head: &SnapshotHead,
    expected_kind: ObjectKind,
) -> Result<(), StorageError> {
    if sha256_hex(&head.data) != head.checksum {
        return Err(StorageError::InvalidCommit(format!(
            "snapshot head {} has an invalid checksum",
            head.key
        )));
    }
    let envelope = crate::decode_envelope(&head.data)?;
    if envelope.header.object_kind != expected_kind {
        return Err(StorageError::InvalidCommit(format!(
            "snapshot head {} has the wrong object kind",
            head.key
        )));
    }
    target.write_immutable(&head.key, head.data.clone()).await?;
    Ok(())
}

fn validate_snapshot_id(snapshot_id: &str) -> Result<(), StorageError> {
    if snapshot_id.is_empty() || snapshot_id.contains('/') {
        return Err(StorageError::InvalidConfiguration(
            "snapshot id must be non-empty and cannot contain '/'".to_string(),
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::{fs, path::PathBuf, time::Duration};

    use opendal::{Operator, services};
    use uuid::Uuid;

    use super::*;
    use crate::storage::{decode_model, sha256_hex};
    use crate::{
        DatabaseStore, FaultInjector, FaultOperation, GarbageCollector, InstanceDescriptor,
        InstanceStore, LeaseStore, Manifest, ManifestFile, ManifestIndexFile, ObjectKind,
        RowMutation, Storage, StorageError, SystemStore, WalBatch, WalTransaction,
        database_head_key, manifest_key, sst_key,
    };

    struct TempRoot(PathBuf);

    impl Drop for TempRoot {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn memory_storage() -> Storage {
        let operator = Operator::new(services::Memory::default()).expect("memory operator");
        Storage::new(operator).expect("memory storage")
    }

    fn fs_storage() -> (Storage, TempRoot) {
        let root =
            std::env::temp_dir().join(format!("newerdb-storage-snapshot-{}", Uuid::now_v7()));
        let operator = Operator::new(
            services::Fs::default().root(root.to_str().expect("temporary root is UTF-8")),
        )
        .expect("FS operator");
        (Storage::new(operator).expect("FS storage"), TempRoot(root))
    }

    fn transaction(id: &str) -> WalTransaction {
        WalTransaction {
            transaction_id: id.to_string(),
            row_mutations: vec![RowMutation::Put {
                table: "t".to_string(),
                key: id.as_bytes().to_vec(),
                value: b"v".to_vec(),
            }],
            index_mutations: Vec::new(),
            committed_at_ms: 1,
        }
    }

    #[tokio::test]
    async fn snapshot_is_fixed_and_restores_its_reference_graph_to_empty_fs() {
        let injector = FaultInjector::default();
        let source = memory_storage().with_fault_injector(injector.clone());
        let descriptor = InstanceDescriptor::new("source-instance");
        InstanceStore::from_storage(source.clone())
            .init(descriptor.clone())
            .await
            .expect("instance init");
        let leases = LeaseStore::from_storage(source.clone());
        let lease = leases.acquire("holder-a", 0).await.expect("lease");
        let db = DatabaseStore::from_storage(source.clone(), "test-db").expect("database store");
        db.create(lease.epoch()).await.expect("database create");
        db.commit_at(
            &lease,
            WalBatch::new("test-db", lease.epoch(), 1, None, vec![transaction("tx-1")]),
            100,
        )
        .await
        .expect("first commit");

        let sst_path = sst_key("test-db", "sst-1");
        let mut sst_payload = Vec::with_capacity(1 << 20);
        let mut random = 0x8a5c_91d4_73e2_b601_u64;
        for _ in 0..(1 << 20) {
            random = random
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            sst_payload.push(u8::try_from(random >> 56).expect("shifted value fits in u8"));
        }
        let sst = source
            .put_immutable(&sst_path, ObjectKind::Sst, &sst_payload)
            .await
            .expect("SST write");
        let mut manifest = Manifest::new("test-db", "manifest-1", 1, 0, lease.epoch());
        manifest.files.push(ManifestFile {
            file_id: "sst-1".to_string(),
            table_id: "t".to_string(),
            key: sst_path.clone(),
            level: 0,
            min_key: None,
            max_key: None,
            bloom_filter: Vec::new(),
            bloom_hashes: 0,
            row_count: 1,
            size_bytes: u64::try_from(sst.data.len()).expect("SST size fits in u64"),
            checksum: sha256_hex(&sst.data),
        });
        db.activate_manifest(&lease, &manifest, 200)
            .await
            .expect("activate manifest");

        let snapshots = SnapshotStore::from_storage(source.clone());
        let before_snapshot = source.metrics().snapshot();
        injector
            .fail_next(FaultOperation::Read, Some(sst_path.clone()))
            .await;
        let snapshot = snapshots
            .create(Some("snapshot-1"))
            .await
            .expect("create snapshot");
        injector.clear().await;
        let after_snapshot = source.metrics().snapshot();
        assert!(
            after_snapshot.bytes_read - before_snapshot.bytes_read
                < u64::try_from(sst.data.len()).expect("SST size fits in u64"),
            "snapshot creation must not GET the large SST object"
        );
        let listed = snapshots.list().await.expect("list snapshots");
        assert_eq!(listed, vec![snapshot.clone()]);
        let snapshot_sst = snapshot
            .objects
            .iter()
            .find(|object| object.key == sst_path)
            .expect("snapshot graph should reference the SST");
        assert_eq!(snapshot_sst.checksum, sha256_hex(&sst.data));
        assert_eq!(
            snapshot_sst.size_bytes,
            u64::try_from(sst.data.len()).expect("SST size fits in u64")
        );
        assert!(
            snapshot
                .objects
                .iter()
                .any(|object| object.key == manifest_key("test-db", "manifest-1"))
        );
        let snapshot_head: DatabaseHead =
            decode_model(ObjectKind::DatabaseHead, &snapshot.database_heads[0].data)
                .expect("decode snapshot database head");
        assert_eq!(snapshot_head.sequence, 1);
        assert_eq!(
            snapshot_head
                .manifest
                .as_ref()
                .map(|pointer| pointer.wal_sequence),
            Some(0)
        );

        let tail = db
            .commit_at(
                &lease,
                WalBatch::new(
                    "test-db",
                    lease.epoch(),
                    2,
                    db.head().await.expect("head").wal,
                    vec![transaction("tx-2")],
                ),
                300,
            )
            .await
            .expect("tail commit");
        let loaded = snapshots.load("snapshot-1").await.expect("load snapshot");
        let loaded_head: DatabaseHead =
            decode_model(ObjectKind::DatabaseHead, &loaded.database_heads[0].data)
                .expect("decode loaded snapshot head");
        assert_eq!(loaded_head.sequence, 1);
        assert_eq!(db.head().await.expect("current head").sequence, 2);

        // Restore must use the immutable graph captured in the snapshot, not
        // the source's mutable heads or a later orphan/tail object.
        source
            .delete_object(&database_head_key("test-db"))
            .await
            .expect("remove source database head");
        source
            .delete_object(crate::SYSTEM_HEAD_KEY)
            .await
            .expect("remove source system head");
        source
            .delete_object(&tail.wal_key)
            .await
            .expect("remove source tail WAL");

        let (target, target_root) = fs_storage();
        assert!(
            fs::read_dir(&target_root.0)
                .expect("read empty target")
                .next()
                .is_none()
        );
        snapshots
            .restore("snapshot-1", &target)
            .await
            .expect("restore snapshot");

        assert_eq!(
            InstanceStore::from_storage(target.clone())
                .load()
                .await
                .expect("restored instance"),
            descriptor
        );
        let restored_system = SystemStore::from_storage(target.clone())
            .head()
            .await
            .expect("restored system head");
        let snapshot_system: SystemHead =
            decode_model(ObjectKind::SystemHead, &snapshot.system_head.data)
                .expect("decode snapshot system head");
        assert_eq!(restored_system, snapshot_system);
        let max_snapshot_epoch = std::iter::once(snapshot_system.fencing_epoch)
            .chain(snapshot.database_heads.iter().map(|head| {
                decode_model::<DatabaseHead>(ObjectKind::DatabaseHead, &head.data)
                    .expect("decode snapshot database head")
                    .fencing_epoch
            }))
            .max()
            .expect("snapshot system head epoch");
        let restored_lease = LeaseStore::from_storage(target.clone())
            .acquire("new-holder", crate::CLOCK_SKEW_MS + 1)
            .await
            .expect("acquire lease after restore");
        assert!(restored_lease.epoch() > max_snapshot_epoch);

        let restored_db = DatabaseStore::from_storage(target.clone(), "test-db")
            .expect("restored database store");
        assert_eq!(
            restored_db.head().await.expect("restored database head"),
            snapshot_head
        );
        let recovered = restored_db
            .recover()
            .await
            .expect("recover restored database");
        assert_eq!(recovered.transactions.len(), 1);
        assert_eq!(recovered.transactions[0].transaction_id, "tx-1");
        assert_eq!(
            target
                .operator()
                .read(&sst_path)
                .await
                .expect("restored SST")
                .to_vec(),
            sst.data
        );
        assert!(
            target
                .operator()
                .read(&manifest_key("test-db", "manifest-1"))
                .await
                .is_ok()
        );
        assert!(
            SnapshotStore::from_storage(target.clone())
                .load("snapshot-1")
                .await
                .is_ok()
        );
    }

    #[tokio::test]
    async fn snapshot_and_gc_retain_replaced_physical_index_sst() {
        let (source, _root) = fs_storage();
        InstanceStore::from_storage(source.clone())
            .init(InstanceDescriptor::new("physical-index-snapshot"))
            .await
            .expect("instance init");
        let leases = LeaseStore::from_storage(source.clone());
        let lease = leases.acquire("holder-a", 0).await.expect("lease");
        let db = DatabaseStore::from_storage(source.clone(), "test-db").expect("database store");
        db.create(lease.epoch()).await.expect("database create");
        db.commit_at(
            &lease,
            WalBatch::new("test-db", lease.epoch(), 1, None, vec![transaction("tx-1")]),
            100,
        )
        .await
        .expect("seed commit");

        let row_path = sst_key("test-db", "row-sst-1");
        let row = source
            .put_immutable(&row_path, ObjectKind::Sst, b"row-v1")
            .await
            .expect("row SST write");
        let index_path = sst_key("test-db", "index-sst-1");
        let index = source
            .put_immutable(&index_path, ObjectKind::Sst, b"index-v1")
            .await
            .expect("physical index SST write");
        let mut first_manifest = Manifest::new("test-db", "manifest-1", 1, 1, lease.epoch());
        first_manifest.base_wal = db.head().await.expect("database head").wal;
        first_manifest.files.push(ManifestFile {
            file_id: "row-sst-1".to_string(),
            table_id: "t".to_string(),
            key: row_path.clone(),
            level: 1,
            min_key: None,
            max_key: None,
            bloom_filter: Vec::new(),
            bloom_hashes: 0,
            row_count: 1,
            size_bytes: u64::try_from(row.data.len()).expect("row SST size fits"),
            checksum: sha256_hex(&row.data),
        });
        first_manifest.index_files.push(ManifestIndexFile {
            file_id: "index-sst-1".to_string(),
            table_id: "t".to_string(),
            index_id: "idx".to_string(),
            key: index_path.clone(),
            level: 1,
            min_key: None,
            max_key: None,
            bloom_filter: Vec::new(),
            bloom_hashes: 0,
            entry_count: 0,
            size_bytes: u64::try_from(index.data.len()).expect("index SST size fits"),
            checksum: sha256_hex(&index.data),
        });
        db.activate_manifest(&lease, &first_manifest, 200)
            .await
            .expect("first manifest activation");

        let snapshots = SnapshotStore::from_storage(source.clone());
        let snapshot = snapshots
            .create(Some("physical-index-snapshot-1"))
            .await
            .expect("snapshot creation");
        assert!(
            snapshot
                .objects
                .iter()
                .any(|object| object.key == index_path),
            "snapshot graph must pin physical index SSTs"
        );

        let replacement_path = sst_key("test-db", "index-sst-2");
        let replacement = source
            .put_immutable(&replacement_path, ObjectKind::Sst, b"index-v2")
            .await
            .expect("replacement index SST write");
        let orphan_path = sst_key("test-db", "index-sst-orphan");
        source
            .put_immutable(&orphan_path, ObjectKind::Sst, b"orphan-index")
            .await
            .expect("orphan index SST write");
        let mut second_manifest = first_manifest.clone();
        second_manifest.manifest_id = "manifest-2".to_string();
        second_manifest.generation = 2;
        second_manifest.index_files = vec![ManifestIndexFile {
            file_id: "index-sst-2".to_string(),
            table_id: "t".to_string(),
            index_id: "idx".to_string(),
            key: replacement_path.clone(),
            level: 1,
            min_key: None,
            max_key: None,
            bloom_filter: Vec::new(),
            bloom_hashes: 0,
            entry_count: 0,
            size_bytes: u64::try_from(replacement.data.len()).expect("replacement size fits"),
            checksum: sha256_hex(&replacement.data),
        }];
        db.activate_manifest(&lease, &second_manifest, 300)
            .await
            .expect("replacement manifest activation");

        let latest_snapshot = snapshots
            .create(Some("physical-index-snapshot-2"))
            .await
            .expect("latest snapshot creation");
        assert!(
            latest_snapshot
                .objects
                .iter()
                .any(|object| object.key == replacement_path),
            "latest snapshot graph must pin the replacement index SST"
        );

        let before_prune = GarbageCollector::from_storage(source.clone())
            .collect(Duration::ZERO)
            .await
            .expect("GC should complete while the old snapshot is retained");
        assert!(
            !before_prune
                .deleted
                .iter()
                .any(|object| object.key == index_path),
            "old snapshot must retain the replaced index SST before pruning"
        );
        assert!(
            before_prune
                .deleted
                .iter()
                .any(|object| object.key == orphan_path),
            "unreferenced index SST should remain GC-managed"
        );
        assert!(source.read_object(&index_path).await.is_ok());
        assert!(source.read_object(&replacement_path).await.is_ok());

        let prune = snapshots
            .prune(
                SnapshotRetentionPolicy::new(1, None)
                    .expect("keep_last=1 retention policy should be valid"),
            )
            .await
            .expect("snapshot pruning should complete");
        assert_eq!(prune.deleted, vec![snapshot.snapshot_id.clone()]);
        assert_eq!(prune.retained, vec![latest_snapshot.snapshot_id.clone()]);
        assert!(snapshots.load(&snapshot.snapshot_id).await.is_err());
        assert!(snapshots.load(&latest_snapshot.snapshot_id).await.is_ok());

        let after_prune = GarbageCollector::from_storage(source.clone())
            .collect(Duration::ZERO)
            .await
            .expect("GC should complete after old snapshot marker pruning");
        assert!(
            after_prune
                .deleted
                .iter()
                .any(|object| object.key == index_path),
            "two-mark GC should delete the index SST pinned only by the old snapshot"
        );
        assert!(source.read_object(&index_path).await.is_err());
        assert!(source.read_object(&replacement_path).await.is_ok());
        assert!(
            source
                .read_object(&instance_snapshot_key(&latest_snapshot.snapshot_id))
                .await
                .is_ok(),
            "keep_last=1 must retain the latest snapshot marker"
        );
    }

    #[tokio::test]
    async fn snapshot_restore_rejects_non_empty_target_without_overwrite() {
        let source = memory_storage();
        InstanceStore::from_storage(source.clone())
            .init(InstanceDescriptor::new("source-instance"))
            .await
            .expect("instance init");
        let db = DatabaseStore::from_storage(source.clone(), "test-db").expect("database store");
        db.create(0).await.expect("database create");
        let snapshot = SnapshotStore::from_storage(source.clone());
        snapshot
            .create(Some("snapshot-1"))
            .await
            .expect("create snapshot");

        let (target, _target_root) = fs_storage();
        target
            .operator()
            .write("sentinel", b"keep".to_vec())
            .await
            .expect("write target sentinel");
        let result = snapshot.restore("snapshot-1", &target).await;
        assert!(matches!(
            result,
            Err(StorageError::InvalidConfiguration(message))
                if message.contains("not empty")
        ));
        assert_eq!(
            target
                .operator()
                .read("sentinel")
                .await
                .expect("sentinel")
                .to_vec(),
            b"keep"
        );
        assert!(
            target
                .operator()
                .read(crate::SYSTEM_INSTANCE_KEY)
                .await
                .is_err()
        );
    }
}
