//! Durable object storage primitives used by NewerDB.
//!
//! The crate deliberately keeps the storage contract small: all durable state
//! is represented by versioned objects in an OpenDAL operator.  WAL objects
//! are immutable and a database head is the only commit point.  The file
//! system backend is useful for development and tests only; production
//! fencing requires an S3-compatible backend with conditional writes.

#![allow(clippy::doc_markdown)]
#![allow(clippy::too_many_lines)]

mod config;
mod database;
mod envelope;
mod error;
mod gc;
mod instance;
mod keys;
mod lease;
mod model;
mod snapshot;
mod storage;

/// Re-export the OpenDAL operator type so callers do not need a second direct
/// dependency merely to construct an in-memory test operator.
pub use opendal::{Operator, services};

pub use config::{
    BackendMode, FsConfig, FsStorageConfig, S3Config, S3StorageConfig, StorageBackendConfig,
    StorageConfig, build_operator, build_storage, validate_production_capabilities,
};
pub use database::{
    CommitResult, DatabaseStore, Recovery, SystemCommitResult, SystemRecovery, SystemStore,
    VersionedHead,
};
pub use envelope::{
    ENVELOPE_FORMAT_V1, ENVELOPE_HEADER_LEN, ENVELOPE_MAGIC, Envelope, EnvelopeHeader, ObjectKind,
    decode_envelope, encode_envelope,
};
pub use error::StorageError;
pub use gc::{GarbageCollectionReport, GarbageCollector, GarbageObject};
pub use instance::InstanceStore;
pub use keys::*;
pub use lease::{
    CLOCK_SKEW, CLOCK_SKEW_ALLOWANCE, CLOCK_SKEW_MS, LEASE_RENEW, LEASE_RENEW_INTERVAL,
    LEASE_RENEW_MS, LEASE_SAFETY, LEASE_SAFETY_MARGIN, LEASE_SAFETY_MS, LEASE_TTL, LEASE_TTL_MS,
    LeaseManager, LeaseStore, LeaseToken, VersionedLease,
};
pub use model::InstanceSnapshot;
pub use model::{
    DatabaseHead, IndexMutation, IndexMutationKind, InstanceDescriptor, LeaseRecord, Manifest,
    ManifestFile, ManifestIndexFile, ManifestIndexSummary, ManifestPointer, RowMutation,
    RowMutationKind, Snapshot, SnapshotHead, SnapshotObject, SystemHead, WalBatch, WalPointer,
    WalTransaction,
};
pub use snapshot::{SnapshotPruneReport, SnapshotRetentionPolicy, SnapshotStore};
pub use storage::{
    BackendKind, FaultInjector, FaultOperation, ObjectBytes, Storage, StorageMetrics,
    StorageMetricsSnapshot, VersionedObject, decode_object, encode_object,
};
