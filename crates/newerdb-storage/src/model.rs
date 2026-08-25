use serde::{Deserialize, Serialize};

/// Format version of the stable storage models.
pub const MODEL_FORMAT_VERSION: u16 = 1;

/// Immutable installation descriptor stored at `_system/instance`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstanceDescriptor {
    /// Stable installation identity.
    pub instance_id: String,
    /// Model format version.
    pub format_version: u16,
    /// Creation timestamp in Unix milliseconds.
    pub created_at_ms: i64,
}

impl InstanceDescriptor {
    /// Construct a descriptor with the current wall clock time.
    #[must_use]
    pub fn new(instance_id: impl Into<String>) -> Self {
        Self {
            instance_id: instance_id.into(),
            format_version: MODEL_FORMAT_VERSION,
            created_at_ms: crate::storage::unix_time_ms(),
        }
    }
}

impl From<&InstanceDescriptor> for InstanceDescriptor {
    fn from(value: &InstanceDescriptor) -> Self {
        value.clone()
    }
}

/// System metadata head accompanying an instance descriptor.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SystemHead {
    /// Installation identity this head belongs to.
    pub instance_id: String,
    /// Model format version.
    pub format_version: u16,
    /// Latest system-catalog WAL sequence, zero before the first commit.
    pub sequence: u64,
    /// Current system fencing epoch.
    pub fencing_epoch: u64,
    /// Latest committed system-catalog WAL object.
    pub wal: Option<WalPointer>,
    /// Active system-catalog manifest, if checkpointed.
    pub manifest: Option<ManifestPointer>,
    /// Last update timestamp in Unix milliseconds.
    pub updated_at_ms: i64,
}

impl SystemHead {
    /// Construct the initial system head.
    #[must_use]
    pub fn new(instance_id: impl Into<String>) -> Self {
        Self {
            instance_id: instance_id.into(),
            format_version: MODEL_FORMAT_VERSION,
            sequence: 0,
            fencing_epoch: 0,
            wal: None,
            manifest: None,
            updated_at_ms: crate::storage::unix_time_ms(),
        }
    }
}

/// Durable lease record used for fencing writers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LeaseRecord {
    /// Holder identity.
    pub holder_id: String,
    /// Monotonically increasing fencing epoch.
    pub fencing_epoch: u64,
    /// Lease grant timestamp in Unix milliseconds.
    pub issued_at_ms: i64,
    /// Lease expiry timestamp in Unix milliseconds.
    pub expires_at_ms: i64,
}

/// Reference to an immutable WAL object.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WalPointer {
    /// Object key.
    pub key: String,
    /// SHA-256 of the complete envelope bytes, encoded as lowercase hex.
    pub checksum: String,
    /// Sequence represented by the object.
    pub sequence: u64,
    /// Fencing epoch at which it was written.
    pub fencing_epoch: u64,
}

/// Authoritative mutable database head.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DatabaseHead {
    /// Database identity.
    pub database_id: String,
    /// Latest WAL sequence, zero before the first commit.
    pub sequence: u64,
    /// Fencing epoch of the latest commit.
    pub fencing_epoch: u64,
    /// Pointer to the latest committed WAL batch.
    pub wal: Option<WalPointer>,
    /// Active manifest pointer preserved across WAL commits.
    pub manifest: Option<ManifestPointer>,
    /// Last update timestamp in Unix milliseconds.
    pub updated_at_ms: i64,
}

impl DatabaseHead {
    /// Construct an empty database head.
    #[must_use]
    pub fn new(database_id: impl Into<String>, fencing_epoch: u64) -> Self {
        Self {
            database_id: database_id.into(),
            sequence: 0,
            fencing_epoch,
            wal: None,
            manifest: None,
            updated_at_ms: crate::storage::unix_time_ms(),
        }
    }
}

/// Pointer from a mutable head to an immutable manifest.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ManifestPointer {
    /// Immutable manifest object key.
    pub key: String,
    /// SHA-256 of the complete manifest envelope.
    pub checksum: String,
    /// Manifest generation.
    pub generation: u64,
    /// WAL sequence included by the manifest.
    pub wal_sequence: u64,
    /// Fencing epoch that produced the manifest.
    pub fencing_epoch: u64,
}

/// A mutation against a logical row key.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum RowMutation {
    /// Insert or replace a row value.
    Put {
        /// Logical table name.
        table: String,
        /// Stable row key bytes.
        key: Vec<u8>,
        /// Encoded row value bytes.
        value: Vec<u8>,
    },
    /// Delete a row.
    Delete {
        /// Logical table name.
        table: String,
        /// Stable row key bytes.
        key: Vec<u8>,
    },
}

/// Explicit row mutation kind useful to callers building generic mutation pipelines.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RowMutationKind {
    /// Insert or replace.
    Put,
    /// Delete.
    Delete,
}

impl RowMutation {
    /// Return the mutation kind without exposing serde representation details.
    #[must_use]
    pub const fn kind(&self) -> RowMutationKind {
        match self {
            Self::Put { .. } => RowMutationKind::Put,
            Self::Delete { .. } => RowMutationKind::Delete,
        }
    }
}

/// A mutation against a secondary index.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum IndexMutation {
    /// Add an index entry.
    Put {
        /// Index name.
        index: String,
        /// Encoded index key.
        key: Vec<u8>,
        /// Referenced row key.
        row_key: Vec<u8>,
    },
    /// Remove an index entry.
    Delete {
        /// Index name.
        index: String,
        /// Encoded index key.
        key: Vec<u8>,
        /// Referenced row key.
        row_key: Vec<u8>,
    },
}

/// Explicit index mutation kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IndexMutationKind {
    /// Add an index entry.
    Put,
    /// Remove an index entry.
    Delete,
}

impl IndexMutation {
    /// Return the mutation kind.
    #[must_use]
    pub const fn kind(&self) -> IndexMutationKind {
        match self {
            Self::Put { .. } => IndexMutationKind::Put,
            Self::Delete { .. } => IndexMutationKind::Delete,
        }
    }
}

/// One transaction contained in an immutable WAL batch.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WalTransaction {
    /// Stable transaction identity.
    pub transaction_id: String,
    /// Row mutations in commit order.
    pub row_mutations: Vec<RowMutation>,
    /// Secondary-index mutations in commit order.
    pub index_mutations: Vec<IndexMutation>,
    /// Commit timestamp in Unix milliseconds.
    pub committed_at_ms: i64,
}

impl WalTransaction {
    /// Construct an empty transaction.
    #[must_use]
    pub fn new(transaction_id: impl Into<String>) -> Self {
        Self {
            transaction_id: transaction_id.into(),
            row_mutations: Vec::new(),
            index_mutations: Vec::new(),
            committed_at_ms: crate::storage::unix_time_ms(),
        }
    }
}

/// An immutable full WAL batch.  The previous pointer forms a singly-linked
/// commit chain rooted at the authoritative database head.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WalBatch {
    /// Database identity.
    pub database_id: String,
    /// Fencing epoch held by the writer.
    pub fencing_epoch: u64,
    /// Strictly increasing sequence number.
    pub sequence: u64,
    /// Previously committed WAL batch, if any.
    pub previous: Option<WalPointer>,
    /// Transactions included in this batch.
    pub transactions: Vec<WalTransaction>,
}

impl WalBatch {
    /// Construct a batch.
    #[must_use]
    pub fn new(
        database_id: impl Into<String>,
        fencing_epoch: u64,
        sequence: u64,
        previous: Option<WalPointer>,
        transactions: Vec<WalTransaction>,
    ) -> Self {
        Self {
            database_id: database_id.into(),
            fencing_epoch,
            sequence,
            previous,
            transactions,
        }
    }
}

impl From<&WalBatch> for WalBatch {
    fn from(value: &WalBatch) -> Self {
        value.clone()
    }
}

/// One immutable SST/manifest file entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ManifestFile {
    /// Stable file identity.
    pub file_id: String,
    /// Logical table identity represented by the file.
    pub table_id: String,
    /// Object key for the SST payload.
    pub key: String,
    /// Level in the LSM tree.
    pub level: u32,
    /// Inclusive lower key, if known.
    pub min_key: Option<Vec<u8>>,
    /// Inclusive upper key, if known.
    pub max_key: Option<Vec<u8>>,
    /// Bloom filter over logical row keys. Older v1 manifests omit it and
    /// conservatively fall back to the key range.
    #[serde(default)]
    pub bloom_filter: Vec<u8>,
    /// Number of Bloom hashes used by [`ManifestFile::bloom_filter`].
    #[serde(default)]
    pub bloom_hashes: u8,
    /// Number of row entries, including tombstones in incremental SSTs.
    pub row_count: u64,
    /// Stored file size.
    pub size_bytes: u64,
    /// SHA-256 checksum of the object envelope.
    pub checksum: String,
}

/// Block-level secondary-index summary used to prune immutable SST reads.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ManifestIndexSummary {
    /// Logical table identity represented by the SST.
    pub table_id: String,
    /// Stable secondary-index identity.
    pub index_id: String,
    /// SST object key described by this summary.
    pub file_key: String,
    /// Inclusive lower encoded index key, if the SST contains rows.
    pub min_key: Option<Vec<u8>>,
    /// Inclusive upper encoded index key, if the SST contains rows.
    pub max_key: Option<Vec<u8>>,
    /// Bloom filter over encoded index keys.
    pub bloom_filter: Vec<u8>,
    /// Number of Bloom hashes used to build the filter.
    pub bloom_hashes: u8,
}

/// Immutable physical secondary-index SST referenced by a manifest.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ManifestIndexFile {
    /// Stable file identity.
    pub file_id: String,
    /// Logical table identity indexed by the file.
    pub table_id: String,
    /// Stable secondary-index identity.
    pub index_id: String,
    /// Object key for the index SST payload.
    pub key: String,
    /// Level in the index LSM tree.
    pub level: u32,
    /// Inclusive lower encoded index key, if the file is non-empty.
    pub min_key: Option<Vec<u8>>,
    /// Inclusive upper encoded index key, if the file is non-empty.
    pub max_key: Option<Vec<u8>>,
    /// Bloom filter over encoded index keys.
    pub bloom_filter: Vec<u8>,
    /// Number of Bloom hashes used by `bloom_filter`.
    pub bloom_hashes: u8,
    /// Number of physical index entries, including delete markers.
    pub entry_count: u64,
    /// Stored file size.
    pub size_bytes: u64,
    /// SHA-256 checksum of the object envelope.
    pub checksum: String,
}

/// Immutable manifest describing a checkpoint.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Manifest {
    /// Database identity.
    pub database_id: String,
    /// Stable manifest identity.
    pub manifest_id: String,
    /// Monotonically increasing manifest generation.
    pub generation: u64,
    /// WAL sequence included in this checkpoint.
    pub wal_sequence: u64,
    /// Fencing epoch that produced the checkpoint.
    pub fencing_epoch: u64,
    /// WAL pointer at the checkpoint boundary, if known.
    pub base_wal: Option<WalPointer>,
    /// Referenced immutable files.
    pub files: Vec<ManifestFile>,
    /// Optional per-index SST summaries. Missing summaries require a
    /// conservative SST read, preserving compatibility with earlier v1 data.
    #[serde(default)]
    pub index_summaries: Vec<ManifestIndexSummary>,
    /// Optional physical secondary-index SSTs. An index absent from this list
    /// has no complete physical checkpoint and must use the conservative row
    /// SST path used by earlier v1 manifests.
    #[serde(default)]
    pub index_files: Vec<ManifestIndexFile>,
    /// Exact visible row counts at `wal_sequence`, keyed by logical table id.
    /// Older manifests omit this map and require a row scan for `COUNT(*)`.
    #[serde(default)]
    pub table_row_counts: std::collections::BTreeMap<String, u64>,
    /// Creation timestamp.
    pub created_at_ms: i64,
}

impl Manifest {
    /// Construct an empty manifest.
    #[must_use]
    pub fn new(
        database_id: impl Into<String>,
        manifest_id: impl Into<String>,
        generation: u64,
        wal_sequence: u64,
        fencing_epoch: u64,
    ) -> Self {
        Self {
            database_id: database_id.into(),
            manifest_id: manifest_id.into(),
            generation,
            wal_sequence,
            fencing_epoch,
            base_wal: None,
            files: Vec::new(),
            index_summaries: Vec::new(),
            index_files: Vec::new(),
            table_row_counts: std::collections::BTreeMap::new(),
            created_at_ms: crate::storage::unix_time_ms(),
        }
    }
}

impl From<&Manifest> for Manifest {
    fn from(value: &Manifest) -> Self {
        value.clone()
    }
}

/// Immutable snapshot marker sufficient for later checkpoint integration.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Snapshot {
    /// Database identity.
    pub database_id: String,
    /// Stable snapshot identity.
    pub snapshot_id: String,
    /// Referenced manifest identity, if checkpointed.
    pub manifest_id: Option<String>,
    /// WAL sequence visible to this snapshot.
    pub wal_sequence: u64,
    /// Fencing epoch at creation.
    pub fencing_epoch: u64,
    /// Creation timestamp.
    pub created_at_ms: i64,
}

impl Snapshot {
    /// Construct a snapshot marker.
    #[must_use]
    pub fn new(
        database_id: impl Into<String>,
        snapshot_id: impl Into<String>,
        wal_sequence: u64,
        fencing_epoch: u64,
    ) -> Self {
        Self {
            database_id: database_id.into(),
            snapshot_id: snapshot_id.into(),
            manifest_id: None,
            wal_sequence,
            fencing_epoch,
            created_at_ms: crate::storage::unix_time_ms(),
        }
    }
}

impl From<&Snapshot> for Snapshot {
    fn from(value: &Snapshot) -> Self {
        value.clone()
    }
}

/// A checksummed reference to an immutable object pinned by an instance snapshot.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SnapshotObject {
    /// Object key relative to the instance root.
    pub key: String,
    /// SHA-256 of the complete stored object bytes.
    pub checksum: String,
    /// Stored object size.
    pub size_bytes: u64,
}

/// Exact bytes of a mutable commit head captured by a snapshot.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SnapshotHead {
    /// Object key relative to the instance root.
    pub key: String,
    /// SHA-256 of `data`.
    pub checksum: String,
    /// Versioned head bytes observed while its reachable graph was collected.
    pub data: Vec<u8>,
}

/// Instance-level object reference graph used for restore into a new prefix.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstanceSnapshot {
    /// Stable snapshot identity.
    pub snapshot_id: String,
    /// Source installation identity.
    pub instance_id: String,
    /// Immutable instance descriptor.
    pub instance: SnapshotObject,
    /// Captured system catalog commit head.
    pub system_head: SnapshotHead,
    /// Captured per-database commit heads.
    pub database_heads: Vec<SnapshotHead>,
    /// Immutable WAL, manifest and SST objects reachable from the captured heads.
    pub objects: Vec<SnapshotObject>,
    /// Creation timestamp in Unix milliseconds.
    pub created_at_ms: i64,
}
