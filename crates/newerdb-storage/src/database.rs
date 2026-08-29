use std::sync::Arc;

use opendal::Operator;
use tokio::sync::Mutex;

use crate::ObjectKind;
use crate::error::StorageError;
use crate::keys::{
    SYSTEM_HEAD_KEY, SYSTEM_LEASE_KEY, database_head_key, manifest_key, snapshot_key,
    system_manifest_key, system_wal_key, wal_key,
};
use crate::lease::{LeaseStore, LeaseToken};
use crate::model::{
    DatabaseHead, Manifest, ManifestPointer, Snapshot, SystemHead, WalBatch, WalPointer,
    WalTransaction,
};
use crate::storage::{Storage, VersionedObject, decode_model, encode_model, sha256_hex};

const MANIFEST_ACTIVATION_CAS_RETRIES: usize = 8;

/// Database head and its compare-and-swap token.
pub type VersionedHead = VersionedObject<DatabaseHead>;

/// Result of a successful WAL-before-head commit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommitResult {
    /// New authoritative head.
    pub head: DatabaseHead,
    /// Immutable WAL key written before the head CAS.
    pub wal_key: String,
    /// Encoded WAL object bytes uploaded for this batch.
    pub wal_size_bytes: u64,
    /// Always false for a successful commit; a failed head CAS reports the
    /// orphan through [`StorageError::HeadCasConflict`].
    pub orphaned: bool,
}

/// Committed transactions recovered from the authoritative head chain.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Recovery {
    /// Authoritative head at the time of recovery.
    pub head: DatabaseHead,
    /// Active checkpoint, if the head references one.
    pub manifest: Option<Manifest>,
    /// Committed WAL batches in chronological order.
    pub batches: Vec<WalBatch>,
    /// Transactions in chronological commit order.  Orphan WAL objects are
    /// intentionally absent because they are not reachable from the head.
    pub transactions: Vec<WalTransaction>,
}

/// Committed system-catalog transactions recovered from `_system/head`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SystemRecovery {
    /// Authoritative system head.
    pub head: SystemHead,
    /// Active system manifest, if checkpointed.
    pub manifest: Option<Manifest>,
    /// Committed batches in chronological order after the active checkpoint.
    pub batches: Vec<WalBatch>,
    /// Committed transactions in chronological order after the active checkpoint.
    pub transactions: Vec<WalTransaction>,
}

/// Durable database metadata and WAL store.
#[derive(Clone, Debug)]
pub struct DatabaseStore {
    storage: Storage,
    database_id: String,
    // Disposable optimization state: every publication still uses the cached
    // ETag as a remote CAS token and clears the cache on any failed commit.
    head_cache: Arc<Mutex<Option<VersionedHead>>>,
    // A token is body-validated once, then its durable ETag is checked before
    // each mutable head publication. A renewed token must pass full body
    // validation again.
    validated_lease: Arc<Mutex<Option<LeaseToken>>>,
}

impl DatabaseStore {
    /// Create a database store from an OpenDAL operator.
    pub fn new(operator: Operator, database_id: impl Into<String>) -> Result<Self, StorageError> {
        Self::from_storage(Storage::from_operator(operator)?, database_id)
    }

    /// Alias for [`DatabaseStore::new`].
    pub fn from_operator(
        operator: Operator,
        database_id: impl Into<String>,
    ) -> Result<Self, StorageError> {
        Self::new(operator, database_id)
    }

    /// Create a database store from shared storage semantics.
    pub fn from_storage(
        storage: Storage,
        database_id: impl Into<String>,
    ) -> Result<Self, StorageError> {
        let database_id = database_id.into();
        if database_id.is_empty() || database_id.contains('/') {
            return Err(StorageError::InvalidConfiguration(
                "database id must be non-empty and must not contain '/'".to_string(),
            ));
        }
        Ok(Self {
            storage,
            database_id,
            head_cache: Arc::new(Mutex::new(None)),
            validated_lease: Arc::new(Mutex::new(None)),
        })
    }

    /// Return the shared storage handle.
    #[must_use]
    pub fn storage(&self) -> &Storage {
        &self.storage
    }

    /// Return the database identity.
    #[must_use]
    pub fn database_id(&self) -> &str {
        &self.database_id
    }

    /// Create an empty database head.  This operation is idempotent only when
    /// the existing head decodes to the same database identity.
    pub async fn create(&self, fencing_epoch: u64) -> Result<DatabaseHead, StorageError> {
        let head = DatabaseHead::new(self.database_id.clone(), fencing_epoch);
        let encoded = encode_model(ObjectKind::DatabaseHead, &head)?;
        let mut cache = self.head_cache.lock().await;
        match self
            .storage
            .write_immutable(&database_head_key(&self.database_id), encoded)
            .await
        {
            Ok(object) => {
                *cache = Some(VersionedObject {
                    value: head.clone(),
                    etag: object.etag,
                });
                Ok(head)
            }
            Err(StorageError::Conflict { .. }) => {
                let existing = self.read_head().await?;
                if existing.value.database_id != self.database_id {
                    return Err(StorageError::InvalidCommit(
                        "database head belongs to another database".to_string(),
                    ));
                }
                *cache = Some(existing.clone());
                Ok(existing.value)
            }
            Err(err) => {
                *cache = None;
                Err(err)
            }
        }
    }

    /// Alias for [`DatabaseStore::create`].
    pub async fn create_database(&self, fencing_epoch: u64) -> Result<DatabaseHead, StorageError> {
        self.create(fencing_epoch).await
    }

    /// Load the authoritative database head and its ETag.
    pub async fn load_head(&self) -> Result<VersionedHead, StorageError> {
        let mut cache = self.head_cache.lock().await;
        let head = match self.read_head().await {
            Ok(head) => head,
            Err(error) => {
                *cache = None;
                return Err(error);
            }
        };
        *cache = Some(head.clone());
        Ok(head)
    }

    async fn read_head(&self) -> Result<VersionedHead, StorageError> {
        let path = database_head_key(&self.database_id);
        let object = self.storage.read(&path).await?;
        let head: DatabaseHead = decode_model(ObjectKind::DatabaseHead, &object.data)?;
        if head.database_id != self.database_id {
            return Err(StorageError::InvalidCommit(
                "database head belongs to another database".to_string(),
            ));
        }
        if object.etag.is_none() {
            return Err(StorageError::MissingEtag { path });
        }
        Ok(VersionedObject {
            value: head,
            etag: object.etag,
        })
    }

    /// Load only the authoritative database head.
    pub async fn head(&self) -> Result<DatabaseHead, StorageError> {
        Ok(self.load_head().await?.value)
    }

    /// Fence a database head with a newly acquired lease epoch.
    ///
    /// The payload is otherwise unchanged.  The update is an ETag CAS, so a
    /// concurrent writer either wins before readiness or causes this call to
    /// fail closed; stale writers cannot continue using the old head token.
    pub async fn fence_head(
        &self,
        lease: &LeaseToken,
        now_ms: i64,
    ) -> Result<DatabaseHead, StorageError> {
        self.prepare_commit_lease(lease, now_ms).await?;
        let mut cache = self.head_cache.lock().await;
        let current = self.read_head().await?;
        if current.value.fencing_epoch > lease.record.fencing_epoch {
            *cache = Some(current);
            return Err(StorageError::Fenced);
        }
        if current.value.fencing_epoch == lease.record.fencing_epoch {
            *cache = Some(current.clone());
            return Ok(current.value);
        }
        let next = DatabaseHead {
            database_id: current.value.database_id,
            sequence: current.value.sequence,
            fencing_epoch: lease.record.fencing_epoch,
            wal: current.value.wal,
            manifest: current.value.manifest,
            updated_at_ms: now_ms,
        };
        let expected = current.etag.ok_or_else(|| StorageError::MissingEtag {
            path: database_head_key(&self.database_id),
        })?;
        let result = self
            .storage
            .write_if_match(
                &database_head_key(&self.database_id),
                &expected,
                encode_model(ObjectKind::DatabaseHead, &next)?,
            )
            .await
            .map_err(|err| match err {
                StorageError::Conflict { .. } => StorageError::Fenced,
                other => other,
            });
        let object = match result {
            Ok(object) => object,
            Err(error) => {
                *cache = None;
                return Err(error);
            }
        };
        *cache = Some(VersionedObject {
            value: next.clone(),
            etag: object.etag,
        });
        Ok(next)
    }

    /// Fence a database head using the local wall clock.
    pub async fn fence_head_now(&self, lease: &LeaseToken) -> Result<DatabaseHead, StorageError> {
        self.fence_head(lease, crate::storage::unix_time_ms()).await
    }

    /// Commit a full immutable WAL batch under a held lease.
    ///
    /// The WAL object is written first with create-if-absent semantics.  The
    /// database head is then advanced with ETag compare-and-swap.  A failed
    /// head CAS returns [`StorageError::HeadCasConflict`] and names the orphan
    /// WAL key; it never acknowledges that batch as committed.
    pub async fn commit<B: Into<WalBatch>>(
        &self,
        lease: &LeaseToken,
        batch: B,
    ) -> Result<CommitResult, StorageError> {
        self.commit_at(lease, batch, crate::storage::unix_time_ms())
            .await
    }

    /// Build and commit one WAL batch from already validated transactions.
    /// The authoritative head is read only once to allocate the next sequence
    /// and previous pointer used by the batch and its conditional publication.
    pub async fn commit_transactions(
        &self,
        lease: &LeaseToken,
        transactions: Vec<WalTransaction>,
    ) -> Result<CommitResult, StorageError> {
        self.commit_transactions_at(lease, transactions, crate::storage::unix_time_ms())
            .await
    }

    /// Deterministic timestamp variant of [`DatabaseStore::commit_transactions`].
    pub async fn commit_transactions_at(
        &self,
        lease: &LeaseToken,
        transactions: Vec<WalTransaction>,
        now_ms: i64,
    ) -> Result<CommitResult, StorageError> {
        if transactions.is_empty() {
            return Err(StorageError::InvalidCommit(
                "WAL batch must contain at least one transaction".to_string(),
            ));
        }
        self.validate_lease(lease, now_ms).await?;
        let mut cache = self.head_cache.lock().await;
        let head_version = match cache.clone() {
            Some(head) => head,
            None => self.read_head().await?,
        };
        let sequence = head_version
            .value
            .sequence
            .checked_add(1)
            .ok_or_else(|| StorageError::InvalidCommit("WAL sequence overflow".to_string()))?;
        let batch = WalBatch::new(
            self.database_id.clone(),
            lease.fencing_epoch(),
            sequence,
            head_version.value.wal.clone(),
            transactions,
        );
        match self
            .publish_batch_at(lease, batch, now_ms, head_version)
            .await
        {
            Ok((result, head)) => {
                *cache = Some(head);
                Ok(result)
            }
            Err(error) => {
                *cache = None;
                Err(error)
            }
        }
    }

    /// Commit with an explicit timestamp, useful for deterministic callers/tests.
    pub async fn commit_at<B: Into<WalBatch>>(
        &self,
        lease: &LeaseToken,
        batch: B,
        now_ms: i64,
    ) -> Result<CommitResult, StorageError> {
        let batch = batch.into();
        if batch.database_id != self.database_id {
            return Err(StorageError::InvalidCommit(
                "WAL database id does not match store".to_string(),
            ));
        }
        if batch.fencing_epoch != lease.record.fencing_epoch {
            return Err(StorageError::Fenced);
        }
        self.prepare_commit_lease(lease, now_ms).await?;

        let mut cache = self.head_cache.lock().await;
        let head_version = match cache.clone() {
            Some(head) => head,
            None => self.read_head().await?,
        };
        match self
            .publish_batch_at(lease, batch, now_ms, head_version)
            .await
        {
            Ok((result, head)) => {
                *cache = Some(head);
                Ok(result)
            }
            Err(error) => {
                *cache = None;
                Err(error)
            }
        }
    }

    async fn publish_batch_at(
        &self,
        lease: &LeaseToken,
        batch: WalBatch,
        now_ms: i64,
        head_version: VersionedHead,
    ) -> Result<(CommitResult, VersionedHead), StorageError> {
        let head = head_version.value;
        let expected_sequence = head
            .sequence
            .checked_add(1)
            .ok_or_else(|| StorageError::InvalidCommit("WAL sequence overflow".to_string()))?;
        if batch.sequence != expected_sequence {
            return Err(StorageError::InvalidCommit(format!(
                "expected sequence {expected_sequence}, got {}",
                batch.sequence
            )));
        }
        if batch.fencing_epoch < head.fencing_epoch {
            return Err(StorageError::Fenced);
        }
        validate_previous(&head, &batch)?;

        let wal_path = wal_key(&self.database_id, batch.fencing_epoch, batch.sequence);
        let wal_bytes = encode_model(ObjectKind::WalBatch, &batch)?;
        let wal_size_bytes = u64::try_from(wal_bytes.len()).map_err(|_| {
            StorageError::InvalidCommit("encoded WAL size is out of range".to_string())
        })?;
        let (lease_result, wal_result) = tokio::join!(
            self.storage.assert_etag(SYSTEM_LEASE_KEY, &lease.etag),
            self.storage.write_immutable(&wal_path, wal_bytes.clone())
        );
        lease_result.map_err(|error| match error {
            StorageError::Conflict { .. } => StorageError::Fenced,
            other => other,
        })?;
        match wal_result {
            Ok(_) => {}
            Err(StorageError::Conflict { .. }) => {
                // A retry may have already persisted the exact immutable WAL.
                // Different bytes at the same key are corruption, not an
                // idempotent retry.
                let existing = self.storage.read(&wal_path).await?;
                if existing.data != wal_bytes {
                    return Err(StorageError::InvalidCommit(
                        "immutable WAL key contains different bytes".to_string(),
                    ));
                }
            }
            Err(err) => return Err(err),
        }

        let pointer = WalPointer {
            key: wal_path.clone(),
            checksum: sha256_hex(&wal_bytes),
            sequence: batch.sequence,
            fencing_epoch: batch.fencing_epoch,
        };
        let next_head = DatabaseHead {
            database_id: self.database_id.clone(),
            sequence: batch.sequence,
            fencing_epoch: batch.fencing_epoch,
            wal: Some(pointer),
            manifest: head.manifest.clone(),
            updated_at_ms: now_ms,
        };
        let head_bytes = encode_model(ObjectKind::DatabaseHead, &next_head)?;
        let expected_etag = head_version.etag.ok_or_else(|| StorageError::MissingEtag {
            path: database_head_key(&self.database_id),
        })?;
        match self
            .storage
            .write_if_match(
                &database_head_key(&self.database_id),
                &expected_etag,
                head_bytes,
            )
            .await
        {
            Ok(object) => Ok((
                CommitResult {
                    head: next_head.clone(),
                    wal_key: wal_path,
                    wal_size_bytes,
                    orphaned: false,
                },
                VersionedObject {
                    value: next_head,
                    etag: object.etag,
                },
            )),
            Err(StorageError::Conflict { .. }) => {
                Err(StorageError::HeadCasConflict { wal_key: wal_path })
            }
            Err(err) => Err(err),
        }
    }

    /// Commit without a lease token when a caller already has a validated
    /// fencing epoch.  This is intentionally a convenience wrapper; callers
    /// that coordinate a distributed writer should use [`DatabaseStore::commit`].
    pub async fn commit_batch<B: Into<WalBatch>>(
        &self,
        batch: B,
        fencing_epoch: u64,
        holder_id: impl Into<String>,
    ) -> Result<CommitResult, StorageError> {
        if !self.storage.is_process_local() {
            return Err(StorageError::InvalidConfiguration(
                "commit_batch without a durable lease is development-only".to_string(),
            ));
        }
        let lease = LeaseToken {
            record: crate::model::LeaseRecord {
                holder_id: holder_id.into(),
                fencing_epoch,
                issued_at_ms: crate::storage::unix_time_ms(),
                expires_at_ms: i64::MAX,
            },
            etag: "synthetic-validated".to_string(),
        };
        self.commit(&lease, batch).await
    }

    /// Recover only WAL batches reachable from the authoritative head.
    pub async fn recover(&self) -> Result<Recovery, StorageError> {
        let head = self.load_head().await?.value;
        let checkpoint = if let Some(pointer) = &head.manifest {
            let object = self.storage.read(&pointer.key).await?;
            if sha256_hex(&object.data) != pointer.checksum {
                return Err(StorageError::InvalidCommit(format!(
                    "manifest checksum mismatch at {}",
                    pointer.key
                )));
            }
            let manifest: Manifest = decode_model(ObjectKind::Manifest, &object.data)?;
            if manifest.database_id != self.database_id
                || manifest.manifest_id.is_empty()
                || manifest.generation != pointer.generation
                || manifest.wal_sequence != pointer.wal_sequence
                || manifest.fencing_epoch != pointer.fencing_epoch
                || pointer.wal_sequence > head.sequence
                || pointer.fencing_epoch > head.fencing_epoch
            {
                return Err(StorageError::InvalidCommit(
                    "active manifest pointer is inconsistent with database head".to_string(),
                ));
            }
            Some(manifest)
        } else {
            None
        };
        let checkpoint_sequence = checkpoint
            .as_ref()
            .map_or(0, |manifest| manifest.wal_sequence);
        let mut batches_reverse = Vec::new();
        let mut pointer = head.wal.clone();
        let mut expected_sequence = head.sequence;
        let mut expected_epoch = head.fencing_epoch;
        while let Some(current_pointer) = pointer {
            if checkpoint.as_ref().is_some_and(|manifest| {
                manifest.wal_sequence == current_pointer.sequence
                    && manifest.base_wal.as_ref() == Some(&current_pointer)
            }) {
                expected_sequence = 0;
                break;
            }
            if current_pointer.sequence != expected_sequence {
                return Err(StorageError::InvalidCommit(format!(
                    "WAL pointer sequence {} does not match expected {expected_sequence}",
                    current_pointer.sequence
                )));
            }
            if current_pointer.fencing_epoch > expected_epoch {
                return Err(StorageError::InvalidCommit(
                    "WAL fencing epoch moves backwards from head".to_string(),
                ));
            }
            let object = self.storage.read(&current_pointer.key).await?;
            if sha256_hex(&object.data) != current_pointer.checksum {
                return Err(StorageError::InvalidCommit(format!(
                    "WAL checksum mismatch at {}",
                    current_pointer.key
                )));
            }
            let batch: WalBatch = decode_model(ObjectKind::WalBatch, &object.data)?;
            if batch.database_id != self.database_id
                || batch.sequence != current_pointer.sequence
                || batch.fencing_epoch != current_pointer.fencing_epoch
            {
                return Err(StorageError::InvalidCommit(format!(
                    "WAL metadata mismatch at {}",
                    current_pointer.key
                )));
            }
            if batch.sequence == 0 {
                return Err(StorageError::InvalidCommit(
                    "WAL sequence cannot be zero".to_string(),
                ));
            }
            let previous = batch.previous.clone();
            if let Some(manifest) = &checkpoint
                && batch.sequence == manifest.wal_sequence
                && manifest
                    .base_wal
                    .as_ref()
                    .is_some_and(|base| base != &current_pointer)
            {
                return Err(StorageError::InvalidCommit(
                    "manifest base WAL does not match the committed chain".to_string(),
                ));
            }
            if batch.sequence == 1 {
                if previous.is_some() {
                    return Err(StorageError::InvalidCommit(
                        "sequence-one WAL must not have a predecessor".to_string(),
                    ));
                }
            } else {
                let previous = previous.as_ref().ok_or_else(|| {
                    StorageError::InvalidCommit("WAL chain is truncated".to_string())
                })?;
                if previous.sequence != batch.sequence - 1
                    || previous.fencing_epoch > batch.fencing_epoch
                {
                    return Err(StorageError::InvalidCommit(
                        "WAL predecessor sequence or epoch is invalid".to_string(),
                    ));
                }
            }
            if batch.sequence > checkpoint_sequence {
                batches_reverse.push(batch);
            }
            pointer = previous;
            expected_sequence = expected_sequence.saturating_sub(1);
            expected_epoch = current_pointer.fencing_epoch;
        }
        if expected_sequence != 0 {
            return Err(StorageError::InvalidCommit(
                "database head references an incomplete WAL chain".to_string(),
            ));
        }
        batches_reverse.reverse();
        let transactions = batches_reverse
            .iter()
            .flat_map(|batch| batch.transactions.iter().cloned())
            .collect();
        Ok(Recovery {
            head,
            manifest: checkpoint,
            batches: batches_reverse,
            transactions,
        })
    }

    /// Persist an immutable manifest primitive.
    pub async fn put_manifest<M: Into<Manifest>>(
        &self,
        manifest: M,
    ) -> Result<Manifest, StorageError> {
        let manifest = manifest.into();
        if manifest.database_id != self.database_id {
            return Err(StorageError::InvalidCommit(
                "manifest database id does not match store".to_string(),
            ));
        }
        let path = manifest_key(&self.database_id, &manifest.manifest_id);
        let encoded = encode_model(ObjectKind::Manifest, &manifest)?;
        match self.storage.write_immutable(&path, encoded.clone()).await {
            Ok(_) => Ok(manifest),
            Err(StorageError::Conflict { .. }) => {
                let existing = self.load_manifest(&manifest.manifest_id).await?;
                if encode_model(ObjectKind::Manifest, &existing)? != encoded {
                    return Err(StorageError::InvalidCommit(
                        "manifest identity already contains different bytes".to_string(),
                    ));
                }
                Ok(existing)
            }
            Err(err) => Err(err),
        }
    }

    /// Atomically activate an already-persisted manifest in the database head.
    /// The active pointer is preserved by subsequent WAL commits.
    pub async fn activate_manifest(
        &self,
        lease: &LeaseToken,
        manifest: &Manifest,
        now_ms: i64,
    ) -> Result<DatabaseHead, StorageError> {
        let manifest = self.put_manifest(manifest).await?;
        self.activate_persisted_manifest(lease, &manifest, now_ms)
            .await
    }

    /// Atomically activate a manifest already persisted by [`Self::put_manifest`].
    /// A same-lease WAL commit racing the head CAS is retried while preserving its tail.
    pub async fn activate_persisted_manifest(
        &self,
        lease: &LeaseToken,
        manifest: &Manifest,
        now_ms: i64,
    ) -> Result<DatabaseHead, StorageError> {
        self.validate_lease(lease, now_ms).await?;
        if manifest.database_id != self.database_id
            || manifest.fencing_epoch != lease.record.fencing_epoch
        {
            return Err(StorageError::InvalidCommit(
                "manifest database id does not match store".to_string(),
            ));
        }
        let encoded_manifest = encode_model(ObjectKind::Manifest, manifest)?;
        let manifest_path = manifest_key(&self.database_id, &manifest.manifest_id);
        let pointer = ManifestPointer {
            key: manifest_path,
            checksum: sha256_hex(&encoded_manifest),
            generation: manifest.generation,
            wal_sequence: manifest.wal_sequence,
            fencing_epoch: manifest.fencing_epoch,
        };
        let mut cache = self.head_cache.lock().await;
        for attempt in 0..MANIFEST_ACTIVATION_CAS_RETRIES {
            let version = self.read_head().await?;
            if manifest.wal_sequence > version.value.sequence {
                return Err(StorageError::InvalidCommit(
                    "manifest cannot reference a future WAL sequence".to_string(),
                ));
            }
            if version.value.fencing_epoch != manifest.fencing_epoch {
                return Err(StorageError::Fenced);
            }
            let next = DatabaseHead {
                database_id: self.database_id.clone(),
                sequence: version.value.sequence,
                fencing_epoch: version.value.fencing_epoch,
                wal: version.value.wal,
                manifest: Some(pointer.clone()),
                updated_at_ms: now_ms,
            };
            let expected = version.etag.ok_or_else(|| StorageError::MissingEtag {
                path: database_head_key(&self.database_id),
            })?;
            match self
                .storage
                .write_if_match(
                    &database_head_key(&self.database_id),
                    &expected,
                    encode_model(ObjectKind::DatabaseHead, &next)?,
                )
                .await
            {
                Ok(object) => {
                    *cache = Some(VersionedObject {
                        value: next.clone(),
                        etag: object.etag,
                    });
                    return Ok(next);
                }
                Err(StorageError::Conflict { .. })
                    if attempt + 1 < MANIFEST_ACTIVATION_CAS_RETRIES =>
                {
                    *cache = None;
                }
                Err(StorageError::Conflict { .. }) => {
                    *cache = None;
                    return Err(StorageError::InvalidCommit(
                        "manifest activation CAS retry budget was exhausted".to_string(),
                    ));
                }
                Err(error) => {
                    *cache = None;
                    return Err(error);
                }
            }
        }
        unreachable!("manifest activation loop always returns")
    }

    /// Load an immutable manifest.
    pub async fn load_manifest(&self, manifest_id: &str) -> Result<Manifest, StorageError> {
        let path = manifest_key(&self.database_id, manifest_id);
        let object = self.storage.read(&path).await?;
        let manifest: Manifest = decode_model(ObjectKind::Manifest, &object.data)?;
        if manifest.database_id != self.database_id || manifest.manifest_id != manifest_id {
            return Err(StorageError::InvalidCommit(
                "manifest identity mismatch".to_string(),
            ));
        }
        Ok(manifest)
    }

    /// Persist an immutable snapshot marker.
    pub async fn put_snapshot<S: Into<Snapshot>>(
        &self,
        snapshot: S,
    ) -> Result<Snapshot, StorageError> {
        let snapshot = snapshot.into();
        if snapshot.database_id != self.database_id {
            return Err(StorageError::InvalidCommit(
                "snapshot database id does not match store".to_string(),
            ));
        }
        let path = snapshot_key(&self.database_id, &snapshot.snapshot_id);
        let encoded = encode_model(ObjectKind::Snapshot, &snapshot)?;
        match self.storage.write_immutable(&path, encoded.clone()).await {
            Ok(_) => Ok(snapshot),
            Err(StorageError::Conflict { .. }) => {
                let existing = self.load_snapshot(&snapshot.snapshot_id).await?;
                if encode_model(ObjectKind::Snapshot, &existing)? != encoded {
                    return Err(StorageError::InvalidCommit(
                        "snapshot identity already contains different bytes".to_string(),
                    ));
                }
                Ok(existing)
            }
            Err(err) => Err(err),
        }
    }

    /// Load an immutable snapshot marker.
    pub async fn load_snapshot(&self, snapshot_id: &str) -> Result<Snapshot, StorageError> {
        let path = snapshot_key(&self.database_id, snapshot_id);
        let object = self.storage.read(&path).await?;
        let snapshot: Snapshot = decode_model(ObjectKind::Snapshot, &object.data)?;
        if snapshot.database_id != self.database_id || snapshot.snapshot_id != snapshot_id {
            return Err(StorageError::InvalidCommit(
                "snapshot identity mismatch".to_string(),
            ));
        }
        Ok(snapshot)
    }

    /// Verify a lease before a caller starts constructing a batch.
    pub async fn assert_lease(
        &self,
        leases: &LeaseStore,
        token: &LeaseToken,
        now_ms: i64,
    ) -> Result<u64, StorageError> {
        leases.fence(token, now_ms).await
    }

    async fn validate_lease(&self, lease: &LeaseToken, now_ms: i64) -> Result<(), StorageError> {
        self.prepare_commit_lease(lease, now_ms).await?;
        self.storage
            .assert_etag(SYSTEM_LEASE_KEY, &lease.etag)
            .await
            .map_err(|error| match error {
                StorageError::Conflict { .. } => StorageError::Fenced,
                other => other,
            })
    }

    async fn prepare_commit_lease(
        &self,
        lease: &LeaseToken,
        now_ms: i64,
    ) -> Result<(), StorageError> {
        if !lease.is_valid_at(now_ms) {
            return Err(StorageError::LeaseExpired);
        }
        let mut validated = self.validated_lease.lock().await;
        if validated.as_ref() == Some(lease) {
            return Ok(());
        }

        let object = self.storage.read(SYSTEM_LEASE_KEY).await?;
        let current: crate::model::LeaseRecord =
            decode_model(ObjectKind::LeaseRecord, &object.data)?;
        if object.etag.as_deref() != Some(lease.etag.as_str())
            || current.holder_id != lease.record.holder_id
            || current.fencing_epoch != lease.record.fencing_epoch
        {
            *validated = None;
            return Err(StorageError::Fenced);
        }
        *validated = Some(lease.clone());
        Ok(())
    }
}

fn validate_previous(head: &DatabaseHead, batch: &WalBatch) -> Result<(), StorageError> {
    match (&head.wal, &batch.previous) {
        (None, None) if head.sequence == 0 => Ok(()),
        (Some(head_pointer), Some(previous))
            if head.sequence > 0
                && head_pointer == previous
                && previous.sequence == head.sequence =>
        {
            Ok(())
        }
        _ => Err(StorageError::InvalidCommit(
            "WAL predecessor does not match authoritative head".to_string(),
        )),
    }
}

/// Durable global catalog store whose commit point is `_system/head`.
///
/// It has the same WAL-before-head protocol as [`DatabaseStore`], but keeps
/// the well-known system key so catalog recovery is authoritative even before
/// user databases exist.
#[derive(Clone, Debug)]
pub struct SystemStore {
    storage: Storage,
}

impl SystemStore {
    /// Create a system store from an OpenDAL operator.
    pub fn new(operator: Operator) -> Result<Self, StorageError> {
        Ok(Self {
            storage: Storage::from_operator(operator)?,
        })
    }

    /// Alias for [`SystemStore::new`].
    pub fn from_operator(operator: Operator) -> Result<Self, StorageError> {
        Self::new(operator)
    }

    /// Create a system store from shared storage semantics.
    #[must_use]
    pub fn from_storage(storage: Storage) -> Self {
        Self { storage }
    }

    /// Return the shared storage handle.
    #[must_use]
    pub fn storage(&self) -> &Storage {
        &self.storage
    }

    /// Load the authoritative `_system/head` and its ETag.
    pub async fn load_head(&self) -> Result<VersionedObject<SystemHead>, StorageError> {
        let object = self.storage.read(SYSTEM_HEAD_KEY).await?;
        let head: SystemHead = decode_model(ObjectKind::SystemHead, &object.data)?;
        if object.etag.is_none() {
            return Err(StorageError::MissingEtag {
                path: SYSTEM_HEAD_KEY.to_string(),
            });
        }
        Ok(VersionedObject {
            value: head,
            etag: object.etag,
        })
    }

    /// Load only the authoritative system head.
    pub async fn head(&self) -> Result<SystemHead, StorageError> {
        Ok(self.load_head().await?.value)
    }

    /// Fence `_system/head` with a newly acquired lease epoch.
    pub async fn fence_head(
        &self,
        lease: &LeaseToken,
        now_ms: i64,
    ) -> Result<SystemHead, StorageError> {
        self.validate_lease(lease, now_ms).await?;
        let current = self.load_head().await?;
        if current.value.fencing_epoch > lease.record.fencing_epoch {
            return Err(StorageError::Fenced);
        }
        if current.value.fencing_epoch == lease.record.fencing_epoch {
            return Ok(current.value);
        }
        let next = SystemHead {
            instance_id: current.value.instance_id,
            format_version: current.value.format_version,
            sequence: current.value.sequence,
            fencing_epoch: lease.record.fencing_epoch,
            wal: current.value.wal,
            manifest: current.value.manifest,
            updated_at_ms: now_ms,
        };
        let expected = current.etag.ok_or_else(|| StorageError::MissingEtag {
            path: SYSTEM_HEAD_KEY.to_string(),
        })?;
        self.storage
            .write_if_match(
                SYSTEM_HEAD_KEY,
                &expected,
                encode_model(ObjectKind::SystemHead, &next)?,
            )
            .await
            .map_err(|err| match err {
                StorageError::Conflict { .. } => StorageError::Fenced,
                other => other,
            })?;
        Ok(next)
    }

    /// Fence `_system/head` using the local wall clock.
    pub async fn fence_head_now(&self, lease: &LeaseToken) -> Result<SystemHead, StorageError> {
        self.fence_head(lease, crate::storage::unix_time_ms()).await
    }

    /// Commit a system-catalog WAL batch before advancing `_system/head`.
    pub async fn commit<B: Into<WalBatch>>(
        &self,
        lease: &LeaseToken,
        batch: B,
    ) -> Result<SystemCommitResult, StorageError> {
        self.commit_at(lease, batch, crate::storage::unix_time_ms())
            .await
    }

    /// Commit a system-catalog batch with an explicit timestamp.
    pub async fn commit_at<B: Into<WalBatch>>(
        &self,
        lease: &LeaseToken,
        batch: B,
        now_ms: i64,
    ) -> Result<SystemCommitResult, StorageError> {
        let batch = batch.into();
        if batch.database_id != "_system" {
            return Err(StorageError::InvalidCommit(
                "system WAL database id must be _system".to_string(),
            ));
        }
        if batch.fencing_epoch != lease.record.fencing_epoch {
            return Err(StorageError::Fenced);
        }
        self.validate_lease(lease, now_ms).await?;
        let head_version = self.load_head().await?;
        let head = head_version.value;
        let expected_sequence = head.sequence.checked_add(1).ok_or_else(|| {
            StorageError::InvalidCommit("system WAL sequence overflow".to_string())
        })?;
        if batch.sequence != expected_sequence {
            return Err(StorageError::InvalidCommit(format!(
                "expected system sequence {expected_sequence}, got {}",
                batch.sequence
            )));
        }
        validate_system_previous(&head, &batch)?;
        if batch.fencing_epoch < head.fencing_epoch {
            return Err(StorageError::Fenced);
        }
        let path = system_wal_key(batch.fencing_epoch, batch.sequence);
        let bytes = encode_model(ObjectKind::WalBatch, &batch)?;
        match self.storage.write_immutable(&path, bytes.clone()).await {
            Ok(_) => {}
            Err(StorageError::Conflict { .. }) => {
                if self.storage.read(&path).await?.data != bytes {
                    return Err(StorageError::InvalidCommit(
                        "immutable system WAL key contains different bytes".to_string(),
                    ));
                }
            }
            Err(err) => return Err(err),
        }
        let pointer = WalPointer {
            key: path.clone(),
            checksum: sha256_hex(&bytes),
            sequence: batch.sequence,
            fencing_epoch: batch.fencing_epoch,
        };
        let next = SystemHead {
            instance_id: head.instance_id,
            format_version: head.format_version,
            sequence: batch.sequence,
            fencing_epoch: batch.fencing_epoch,
            wal: Some(pointer),
            manifest: head.manifest,
            updated_at_ms: now_ms,
        };
        let expected = head_version.etag.ok_or_else(|| StorageError::MissingEtag {
            path: SYSTEM_HEAD_KEY.to_string(),
        })?;
        match self
            .storage
            .write_if_match(
                SYSTEM_HEAD_KEY,
                &expected,
                encode_model(ObjectKind::SystemHead, &next)?,
            )
            .await
        {
            Ok(_) => Ok(SystemCommitResult {
                head: next,
                wal_key: path,
                orphaned: false,
            }),
            Err(StorageError::Conflict { .. }) => {
                Err(StorageError::HeadCasConflict { wal_key: path })
            }
            Err(err) => Err(err),
        }
    }

    /// Recover catalog transactions reachable from `_system/head` only.
    pub async fn recover(&self) -> Result<SystemRecovery, StorageError> {
        let head = self.load_head().await?.value;
        let checkpoint = if let Some(pointer) = &head.manifest {
            let object = self.storage.read(&pointer.key).await?;
            if sha256_hex(&object.data) != pointer.checksum {
                return Err(StorageError::InvalidCommit(format!(
                    "system manifest checksum mismatch at {}",
                    pointer.key
                )));
            }
            let manifest: Manifest = decode_model(ObjectKind::Manifest, &object.data)?;
            if manifest.database_id != "_system"
                || manifest.generation != pointer.generation
                || manifest.wal_sequence != pointer.wal_sequence
                || manifest.fencing_epoch != pointer.fencing_epoch
                || pointer.wal_sequence > head.sequence
                || pointer.fencing_epoch > head.fencing_epoch
            {
                return Err(StorageError::InvalidCommit(
                    "system manifest pointer is inconsistent with head".to_string(),
                ));
            }
            Some(manifest)
        } else {
            None
        };
        let checkpoint_sequence = checkpoint
            .as_ref()
            .map_or(0, |manifest| manifest.wal_sequence);
        let mut batches_reverse = Vec::new();
        let mut pointer = head.wal.clone();
        let mut expected_sequence = head.sequence;
        let mut expected_epoch = head.fencing_epoch;
        while let Some(current) = pointer {
            if checkpoint.as_ref().is_some_and(|manifest| {
                manifest.wal_sequence == current.sequence
                    && manifest.base_wal.as_ref() == Some(&current)
            }) {
                expected_sequence = 0;
                break;
            }
            if current.sequence != expected_sequence || current.fencing_epoch > expected_epoch {
                return Err(StorageError::InvalidCommit(
                    "invalid system WAL pointer sequence or epoch".to_string(),
                ));
            }
            let object = self.storage.read(&current.key).await?;
            if sha256_hex(&object.data) != current.checksum {
                return Err(StorageError::InvalidCommit(format!(
                    "system WAL checksum mismatch at {}",
                    current.key
                )));
            }
            let batch: WalBatch = decode_model(ObjectKind::WalBatch, &object.data)?;
            if batch.database_id != "_system"
                || batch.sequence != current.sequence
                || batch.fencing_epoch != current.fencing_epoch
            {
                return Err(StorageError::InvalidCommit(
                    "system WAL metadata mismatch".to_string(),
                ));
            }
            let previous = batch.previous.clone();
            if let Some(manifest) = &checkpoint
                && batch.sequence == manifest.wal_sequence
                && manifest
                    .base_wal
                    .as_ref()
                    .is_some_and(|base| base != &current)
            {
                return Err(StorageError::InvalidCommit(
                    "system manifest base WAL does not match the committed chain".to_string(),
                ));
            }
            if batch.sequence == 1 && previous.is_some() {
                return Err(StorageError::InvalidCommit(
                    "sequence-one system WAL must not have a predecessor".to_string(),
                ));
            }
            if batch.sequence > 1 {
                let previous = previous.as_ref().ok_or_else(|| {
                    StorageError::InvalidCommit("system WAL chain is truncated".to_string())
                })?;
                if previous.sequence != batch.sequence - 1
                    || previous.fencing_epoch > batch.fencing_epoch
                {
                    return Err(StorageError::InvalidCommit(
                        "invalid system WAL predecessor".to_string(),
                    ));
                }
            }
            if batch.sequence > checkpoint_sequence {
                batches_reverse.push(batch);
            }
            pointer = previous;
            expected_sequence = expected_sequence.saturating_sub(1);
            expected_epoch = current.fencing_epoch;
        }
        if expected_sequence != 0 {
            return Err(StorageError::InvalidCommit(
                "system head references an incomplete WAL chain".to_string(),
            ));
        }
        batches_reverse.reverse();
        let transactions = batches_reverse
            .iter()
            .flat_map(|batch| batch.transactions.iter().cloned())
            .collect();
        Ok(SystemRecovery {
            head,
            manifest: checkpoint,
            batches: batches_reverse,
            transactions,
        })
    }

    /// Persist an immutable system manifest primitive.
    pub async fn put_manifest<M: Into<Manifest>>(
        &self,
        manifest: M,
    ) -> Result<Manifest, StorageError> {
        let manifest = manifest.into();
        if manifest.database_id != "_system" {
            return Err(StorageError::InvalidCommit(
                "system manifest database id must be _system".to_string(),
            ));
        }
        let path = system_manifest_key(&manifest.manifest_id);
        let encoded = encode_model(ObjectKind::Manifest, &manifest)?;
        match self.storage.write_immutable(&path, encoded.clone()).await {
            Ok(_) => Ok(manifest),
            Err(StorageError::Conflict { .. }) => {
                let object = self.storage.read(&path).await?;
                let existing: Manifest = decode_model(ObjectKind::Manifest, &object.data)?;
                if encode_model(ObjectKind::Manifest, &existing)? != encoded {
                    return Err(StorageError::InvalidCommit(
                        "system manifest identity already contains different bytes".to_string(),
                    ));
                }
                Ok(existing)
            }
            Err(err) => Err(err),
        }
    }

    /// Atomically activate an immutable manifest in `_system/head`.
    pub async fn activate_manifest(
        &self,
        lease: &LeaseToken,
        manifest: &Manifest,
        now_ms: i64,
    ) -> Result<SystemHead, StorageError> {
        self.validate_lease(lease, now_ms).await?;
        if manifest.database_id != "_system" || manifest.fencing_epoch != lease.record.fencing_epoch
        {
            return Err(StorageError::InvalidCommit(
                "system manifest identity or epoch is invalid".to_string(),
            ));
        }
        let version = self.load_head().await?;
        if manifest.wal_sequence > version.value.sequence
            || manifest.fencing_epoch > version.value.fencing_epoch
        {
            return Err(StorageError::InvalidCommit(
                "system manifest cannot reference a future WAL sequence".to_string(),
            ));
        }
        let path = system_manifest_key(&manifest.manifest_id);
        let encoded = encode_model(ObjectKind::Manifest, manifest)?;
        match self.storage.write_immutable(&path, encoded.clone()).await {
            Ok(_) => {}
            Err(StorageError::Conflict { .. }) => {
                let existing = self.storage.read(&path).await?;
                if existing.data != encoded {
                    return Err(StorageError::InvalidCommit(
                        "system manifest identity already contains different bytes".to_string(),
                    ));
                }
            }
            Err(err) => return Err(err),
        }
        let next = SystemHead {
            instance_id: version.value.instance_id,
            format_version: version.value.format_version,
            sequence: version.value.sequence,
            fencing_epoch: version.value.fencing_epoch,
            wal: version.value.wal,
            manifest: Some(ManifestPointer {
                key: path,
                checksum: sha256_hex(&encoded),
                generation: manifest.generation,
                wal_sequence: manifest.wal_sequence,
                fencing_epoch: manifest.fencing_epoch,
            }),
            updated_at_ms: now_ms,
        };
        let expected = version.etag.ok_or_else(|| StorageError::MissingEtag {
            path: SYSTEM_HEAD_KEY.to_string(),
        })?;
        self.storage
            .write_if_match(
                SYSTEM_HEAD_KEY,
                &expected,
                encode_model(ObjectKind::SystemHead, &next)?,
            )
            .await
            .map_err(|err| match err {
                StorageError::Conflict { .. } => StorageError::Fenced,
                other => other,
            })?;
        Ok(next)
    }

    async fn validate_lease(&self, lease: &LeaseToken, now_ms: i64) -> Result<(), StorageError> {
        let object = self.storage.read(SYSTEM_LEASE_KEY).await?;
        let current: crate::model::LeaseRecord =
            decode_model(ObjectKind::LeaseRecord, &object.data)?;
        if object.etag.as_deref() != Some(lease.etag.as_str())
            || current.holder_id != lease.record.holder_id
            || current.fencing_epoch != lease.record.fencing_epoch
        {
            return Err(StorageError::Fenced);
        }
        if !lease.is_valid_at(now_ms) {
            return Err(StorageError::LeaseExpired);
        }
        Ok(())
    }
}

/// Result of a system-catalog commit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SystemCommitResult {
    /// New authoritative system head.
    pub head: SystemHead,
    /// Immutable WAL key written before the head CAS.
    pub wal_key: String,
    /// Always false for a successful commit.
    pub orphaned: bool,
}

fn validate_system_previous(head: &SystemHead, batch: &WalBatch) -> Result<(), StorageError> {
    match (&head.wal, &batch.previous) {
        (None, None) if head.sequence == 0 => Ok(()),
        (Some(current), Some(previous))
            if current == previous && previous.sequence == head.sequence =>
        {
            Ok(())
        }
        _ => Err(StorageError::InvalidCommit(
            "system WAL predecessor does not match authoritative head".to_string(),
        )),
    }
}

#[cfg(test)]
mod tests {
    use opendal::{Operator, services};

    use super::*;
    use crate::envelope::ObjectKind;
    use crate::instance::InstanceStore;
    use crate::lease::LeaseStore;
    use crate::model::{InstanceDescriptor, RowMutation, WalTransaction};
    use crate::storage::encode_model;
    use crate::{FaultInjector, FaultOperation};

    fn operator() -> Operator {
        Operator::new(services::Memory::default()).expect("memory operator")
    }

    async fn database_fixture() -> (DatabaseStore, LeaseStore) {
        let op = operator();
        let instance = InstanceStore::new(op.clone()).expect("instance store");
        instance
            .init(InstanceDescriptor::new("test-instance"))
            .await
            .expect("instance init");
        let leases = LeaseStore::new(op.clone()).expect("lease store");
        let db = DatabaseStore::new(op, "test-db").expect("database store");
        db.create(1).await.expect("database create");
        (db, leases)
    }

    async fn independent_database_fixture() -> (DatabaseStore, DatabaseStore, LeaseStore) {
        let op = operator();
        let instance = InstanceStore::new(op.clone()).expect("instance store");
        instance
            .init(InstanceDescriptor::new("test-instance"))
            .await
            .expect("instance init");
        let leases = LeaseStore::new(op.clone()).expect("lease store");
        let first = DatabaseStore::new(op.clone(), "test-db").expect("first database store");
        first.create(1).await.expect("database create");
        let second = DatabaseStore::new(op, "test-db").expect("second database store");
        (first, second, leases)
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
    async fn recovery_returns_only_head_reachable_transactions() {
        let (db, leases) = database_fixture().await;
        let lease = leases.acquire("holder-a", 0).await.expect("acquire");
        let result = db
            .commit_at(
                &lease,
                WalBatch::new(
                    "test-db",
                    lease.fencing_epoch(),
                    1,
                    None,
                    vec![transaction("tx-1")],
                ),
                100,
            )
            .await
            .expect("commit");

        let orphan = WalBatch::new(
            "test-db",
            lease.fencing_epoch(),
            2,
            Some(db.head().await.expect("head").wal.expect("wal")),
            vec![transaction("orphan")],
        );
        let orphan_path = wal_key("test-db", lease.fencing_epoch(), 2);
        db.storage
            .write_immutable(
                &orphan_path,
                encode_model(ObjectKind::WalBatch, &orphan).expect("encode orphan"),
            )
            .await
            .expect("persist orphan");

        let recovered = db.recover().await.expect("recover");
        assert_eq!(recovered.head, result.head);
        assert_eq!(recovered.transactions.len(), 1);
        assert_eq!(recovered.transactions[0].transaction_id, "tx-1");
        assert!(
            !recovered
                .transactions
                .iter()
                .any(|tx| tx.transaction_id == "orphan")
        );
    }

    #[tokio::test]
    async fn failed_head_cas_leaves_wal_as_explicit_orphan() {
        let (db, leases) = database_fixture().await;
        let lease = leases.acquire("holder-a", 0).await.expect("acquire");
        let old_head = db.load_head().await.expect("head");
        let batch = WalBatch::new(
            "test-db",
            lease.fencing_epoch(),
            1,
            None,
            vec![transaction("tx-orphan")],
        );
        let path = wal_key("test-db", lease.fencing_epoch(), 1);
        let wal_bytes = encode_model(ObjectKind::WalBatch, &batch).expect("encode");
        db.storage
            .write_immutable(&path, wal_bytes.clone())
            .await
            .expect("WAL first");

        // A competing writer advances the head after the WAL write.  The
        // original compare-and-swap must fail and cannot acknowledge the WAL.
        let competing = DatabaseHead {
            database_id: "test-db".to_string(),
            sequence: 1,
            fencing_epoch: lease.fencing_epoch(),
            wal: Some(WalPointer {
                key: "databases/test-db/wal/competing".to_string(),
                checksum: "competing".to_string(),
                sequence: 1,
                fencing_epoch: lease.fencing_epoch(),
            }),
            manifest: None,
            updated_at_ms: 2,
        };
        db.storage
            .write_if_match(
                &database_head_key("test-db"),
                old_head.etag.as_deref().expect("head etag"),
                encode_model(ObjectKind::DatabaseHead, &competing).expect("encode head"),
            )
            .await
            .expect("competing CAS");
        let attempted = db
            .storage
            .write_if_match(
                &database_head_key("test-db"),
                old_head.etag.as_deref().expect("stale etag"),
                encode_model(
                    ObjectKind::DatabaseHead,
                    &DatabaseHead {
                        database_id: "test-db".to_string(),
                        sequence: 1,
                        fencing_epoch: lease.fencing_epoch(),
                        wal: Some(WalPointer {
                            key: path.clone(),
                            checksum: crate::storage::sha256_hex(&wal_bytes),
                            sequence: 1,
                            fencing_epoch: lease.fencing_epoch(),
                        }),
                        manifest: None,
                        updated_at_ms: 3,
                    },
                )
                .expect("encode attempted head"),
            )
            .await;
        assert!(matches!(attempted, Err(StorageError::Conflict { .. })));
        assert!(db.storage.read(&path).await.is_ok());
        assert_eq!(
            db.head().await.expect("head").wal.expect("wal").key,
            competing.wal.expect("wal").key
        );
    }

    #[tokio::test]
    async fn active_manifest_is_preserved_and_recovery_returns_only_the_tail() {
        let (db, leases) = database_fixture().await;
        let lease = leases.acquire("holder-a", 0).await.expect("acquire");
        db.commit_at(
            &lease,
            WalBatch::new("test-db", lease.epoch(), 1, None, vec![transaction("tx-1")]),
            100,
        )
        .await
        .expect("first commit");
        let base_wal = db.head().await.expect("head").wal.expect("base WAL");
        let mut manifest = Manifest::new("test-db", "manifest-1", 1, 1, lease.epoch());
        manifest.base_wal = Some(base_wal);
        db.activate_manifest(&lease, &manifest, 200)
            .await
            .expect("activate manifest");
        let previous = db.head().await.expect("head").wal;
        db.commit_at(
            &lease,
            WalBatch::new(
                "test-db",
                lease.epoch(),
                2,
                previous,
                vec![transaction("tx-2")],
            ),
            300,
        )
        .await
        .expect("second commit");

        let recovered = db.recover().await.expect("recover tail");
        assert_eq!(
            recovered.manifest.expect("manifest").manifest_id,
            "manifest-1"
        );
        assert_eq!(recovered.transactions.len(), 1);
        assert_eq!(recovered.transactions[0].transaction_id, "tx-2");
    }

    #[tokio::test]
    async fn persisted_manifest_can_activate_after_a_newer_wal_commit() {
        let (db, leases) = database_fixture().await;
        let lease = leases.acquire("holder-a", 0).await.expect("acquire");
        db.commit_at(
            &lease,
            WalBatch::new("test-db", lease.epoch(), 1, None, vec![transaction("tx-1")]),
            100,
        )
        .await
        .expect("checkpoint-boundary commit");
        let base_wal = db.head().await.expect("head").wal.expect("base WAL");
        let mut manifest = Manifest::new("test-db", "manifest-1", 1, 1, lease.epoch());
        manifest.base_wal = Some(base_wal);
        db.put_manifest(&manifest)
            .await
            .expect("persist prepared manifest");

        let previous = db.head().await.expect("head").wal;
        db.commit_at(
            &lease,
            WalBatch::new(
                "test-db",
                lease.epoch(),
                2,
                previous,
                vec![transaction("tx-2")],
            ),
            200,
        )
        .await
        .expect("concurrent tail commit");
        let activated = db
            .activate_persisted_manifest(&lease, &manifest, 300)
            .await
            .expect("activate prepared manifest without replacing the WAL tail");
        assert_eq!(activated.sequence, 2);
        assert_eq!(activated.wal.as_ref().map(|wal| wal.sequence), Some(2));
        assert_eq!(
            activated
                .manifest
                .as_ref()
                .map(|pointer| pointer.wal_sequence),
            Some(1)
        );

        let recovered = db.recover().await.expect("recover concurrent tail");
        assert_eq!(recovered.transactions.len(), 1);
        assert_eq!(recovered.transactions[0].transaction_id, "tx-2");
    }

    #[tokio::test]
    async fn recovery_stops_at_manifest_base_without_reading_checkpoint_wal() {
        let (db, leases) = database_fixture().await;
        let lease = leases.acquire("holder-a", 0).await.expect("acquire");
        db.commit_at(
            &lease,
            WalBatch::new("test-db", lease.epoch(), 1, None, vec![transaction("tx-1")]),
            100,
        )
        .await
        .expect("checkpoint commit");
        let base_wal = db.head().await.expect("head").wal.expect("base WAL");

        let mut manifest = Manifest::new("test-db", "manifest-1", 1, 1, lease.epoch());
        manifest.base_wal = Some(base_wal.clone());
        db.activate_manifest(&lease, &manifest, 200)
            .await
            .expect("activate manifest");

        let previous = db.head().await.expect("head").wal;
        db.commit_at(
            &lease,
            WalBatch::new(
                "test-db",
                lease.epoch(),
                2,
                previous,
                vec![transaction("tx-2")],
            ),
            300,
        )
        .await
        .expect("tail commit");

        // A checkpoint makes the base WAL outside the recovery read set.  Its
        // removal must not turn a valid bounded-tail recovery into a failure.
        db.storage
            .delete_object(&base_wal.key)
            .await
            .expect("delete checkpoint WAL");

        let recovered = db.recover().await.expect("recover tail");
        assert_eq!(recovered.transactions.len(), 1);
        assert_eq!(recovered.transactions[0].transaction_id, "tx-2");
    }

    #[tokio::test]
    async fn system_recovery_stops_at_manifest_base_without_reading_checkpoint_wal() {
        let injector = FaultInjector::default();
        let storage = Storage::new(operator())
            .expect("storage")
            .with_fault_injector(injector.clone());
        InstanceStore::from_storage(storage.clone())
            .init(InstanceDescriptor::new("system-recovery-base-test"))
            .await
            .expect("instance init");
        let leases = LeaseStore::from_storage(storage.clone());
        let lease = leases.acquire("holder-a", 0).await.expect("acquire");
        let system = SystemStore::from_storage(storage.clone());
        system
            .commit_at(
                &lease,
                WalBatch::new("_system", lease.epoch(), 1, None, vec![transaction("tx-1")]),
                100,
            )
            .await
            .expect("checkpoint commit");
        let base_wal = system.head().await.expect("head").wal.expect("base WAL");
        let mut manifest = Manifest::new("_system", "manifest-1", 1, 1, lease.epoch());
        manifest.base_wal = Some(base_wal.clone());
        system
            .activate_manifest(&lease, &manifest, 200)
            .await
            .expect("activate manifest");
        let previous = system.head().await.expect("head").wal;
        system
            .commit_at(
                &lease,
                WalBatch::new(
                    "_system",
                    lease.epoch(),
                    2,
                    previous,
                    vec![transaction("tx-2")],
                ),
                300,
            )
            .await
            .expect("tail commit");

        let baseline = storage.metrics().snapshot();
        injector
            .fail_next(FaultOperation::Read, Some(base_wal.key.clone()))
            .await;
        let recovered = system.recover().await.expect("recover tail");
        assert_eq!(recovered.transactions.len(), 1);
        assert_eq!(recovered.transactions[0].transaction_id, "tx-2");
        let after = storage.metrics().snapshot();
        assert_eq!(
            after.reads - baseline.reads,
            3,
            "system recovery should read head, manifest, and tail WAL only"
        );
    }

    #[tokio::test]
    async fn higher_epoch_fences_head_and_rejects_expired_old_commit() {
        let (db, leases) = database_fixture().await;
        let first = leases.acquire("holder-a", 0).await.expect("first lease");
        let takeover_at = crate::lease::LEASE_TTL_MS + crate::lease::CLOCK_SKEW_MS + 1;
        let second = leases
            .acquire("holder-b", takeover_at)
            .await
            .expect("takeover lease");
        let fenced = db
            .fence_head(&second, takeover_at)
            .await
            .expect("fence head");
        assert_eq!(fenced.fencing_epoch, second.epoch());

        let old_commit = db
            .commit_at(
                &first,
                WalBatch::new(
                    "test-db",
                    first.epoch(),
                    1,
                    None,
                    vec![transaction("stale")],
                ),
                takeover_at,
            )
            .await;
        assert!(matches!(old_commit, Err(StorageError::LeaseExpired)));
    }

    #[tokio::test]
    async fn cached_head_commit_skips_head_read_and_recovers_in_order() {
        let injector = FaultInjector::default();
        let storage = Storage::new(operator())
            .expect("storage")
            .with_fault_injector(injector.clone());
        InstanceStore::from_storage(storage.clone())
            .init(InstanceDescriptor::new("test-instance"))
            .await
            .expect("instance init");
        let leases = LeaseStore::from_storage(storage.clone());
        let db = DatabaseStore::from_storage(storage, "test-db").expect("database store");
        db.create(1).await.expect("database create");
        let lease = leases.acquire("holder-a", 0).await.expect("lease");

        let first = db
            .commit_at(
                &lease,
                WalBatch::new("test-db", lease.epoch(), 1, None, vec![transaction("tx-1")]),
                100,
            )
            .await
            .expect("first commit");
        let second_batch = WalBatch::new(
            "test-db",
            lease.epoch(),
            2,
            first.head.wal.clone(),
            vec![transaction("tx-2")],
        );

        // A pending head-read fault must not be consumed by the second commit:
        // the store already has the ETag and payload from its first commit.
        injector
            .fail_next(FaultOperation::Read, Some(database_head_key("test-db")))
            .await;
        let second = db
            .commit_at(&lease, second_batch, 200)
            .await
            .expect("cached head commit");
        assert_eq!(second.head.sequence, 2);
        assert!(matches!(
            db.load_head().await,
            Err(StorageError::InjectedFault { .. })
        ));

        injector.clear().await;
        let recovered = db.recover().await.expect("recover commits");
        assert_eq!(recovered.head.sequence, 2);
        assert_eq!(
            recovered
                .transactions
                .iter()
                .map(|tx| tx.transaction_id.as_str())
                .collect::<Vec<_>>(),
            vec!["tx-1", "tx-2"]
        );
    }

    #[tokio::test]
    async fn stale_cached_head_cannot_confirm_after_independent_store_commit() {
        let (stale, writer, leases) = independent_database_fixture().await;
        let lease = leases.acquire("holder-a", 0).await.expect("lease");
        let first = stale
            .commit_at(
                &lease,
                WalBatch::new("test-db", lease.epoch(), 1, None, vec![transaction("tx-1")]),
                100,
            )
            .await
            .expect("first commit");
        let second_batch = WalBatch::new(
            "test-db",
            lease.epoch(),
            2,
            first.head.wal.clone(),
            vec![transaction("tx-2")],
        );

        writer
            .commit_at(&lease, second_batch.clone(), 200)
            .await
            .expect("independent writer commit");

        let stale_attempt = stale.commit_at(&lease, second_batch, 300).await;
        assert!(matches!(
            stale_attempt,
            Err(StorageError::HeadCasConflict { .. } | StorageError::Fenced)
        ));
        let recovered = stale.recover().await.expect("recover authoritative head");
        assert_eq!(recovered.head.sequence, 2);
        assert_eq!(
            recovered
                .transactions
                .iter()
                .map(|tx| tx.transaction_id.as_str())
                .collect::<Vec<_>>(),
            vec!["tx-1", "tx-2"]
        );
    }

    #[tokio::test]
    async fn cached_lease_etag_change_fences_and_expired_token_is_rejected() {
        let (db, leases) = database_fixture().await;
        let lease = leases.acquire("holder-a", 0).await.expect("lease");
        let first = db
            .commit_at(
                &lease,
                WalBatch::new("test-db", lease.epoch(), 1, None, vec![transaction("tx-1")]),
                100,
            )
            .await
            .expect("first commit");

        let renewed = leases.renew(&lease, 1_000).await.expect("renew lease");
        let stale_commit = db
            .commit_at(
                &lease,
                WalBatch::new(
                    "test-db",
                    lease.epoch(),
                    2,
                    first.head.wal.clone(),
                    vec![transaction("stale")],
                ),
                1_000,
            )
            .await;
        assert!(matches!(stale_commit, Err(StorageError::Fenced)));

        let expired_at = renewed.record.expires_at_ms - crate::lease::CLOCK_SKEW_MS + 1;
        let expired_commit = db
            .commit_at(
                &renewed,
                WalBatch::new(
                    "test-db",
                    renewed.epoch(),
                    2,
                    first.head.wal,
                    vec![transaction("expired")],
                ),
                expired_at,
            )
            .await;
        assert!(matches!(expired_commit, Err(StorageError::LeaseExpired)));

        let recovered = db.recover().await.expect("recover after rejected writes");
        assert_eq!(
            recovered
                .transactions
                .iter()
                .map(|tx| tx.transaction_id.as_str())
                .collect::<Vec<_>>(),
            vec!["tx-1"]
        );
    }
}
