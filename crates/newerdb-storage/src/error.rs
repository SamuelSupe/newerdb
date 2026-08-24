use thiserror::Error;

/// Errors returned by the durable storage kernel.
#[derive(Debug, Error)]
pub enum StorageError {
    /// An OpenDAL operation failed.
    #[error("OpenDAL operation failed: {0}")]
    OpenDal(#[from] opendal::Error),

    /// A model could not be encoded or decoded.
    #[error("model serialization failed: {0}")]
    Serialization(#[from] serde_json::Error),

    /// Compression or decompression failed.
    #[error("compression failed: {0}")]
    Compression(#[from] std::io::Error),

    /// An object envelope is malformed or corrupt.
    #[error("invalid object envelope: {0}")]
    InvalidEnvelope(String),

    /// The selected backend cannot provide the required storage semantics.
    #[error(
        "storage backend does not satisfy the production capability contract: missing {missing:?}"
    )]
    MissingCapabilities { missing: Vec<&'static str> },

    /// The immutable instance descriptor already exists with another value.
    #[error("instance descriptor is already initialized with another value")]
    InstanceMismatch,

    /// A conditional write lost a race with another writer.
    #[error("conditional write conflict for object {path}")]
    Conflict { path: String },

    /// A WAL object was persisted but the head could not be advanced.
    #[error("database head CAS failed after WAL write; WAL is orphaned: {wal_key}")]
    HeadCasConflict { wal_key: String },

    /// An operation was attempted without a usable ETag.
    #[error("ETag is missing for conditional object {path}; refusing unsafe write")]
    MissingEtag { path: String },

    /// The lease is no longer held by this process or holder.
    #[error("lease is not held by {holder} at fencing epoch {epoch}")]
    LeaseNotHeld { holder: String, epoch: u64 },

    /// The lease has expired (including the configured clock-skew allowance).
    #[error("lease has expired")]
    LeaseExpired,

    /// A lease update was rejected, so the caller must stop issuing writes.
    #[error("lease fencing failed")]
    Fenced,

    /// A durable object was not found.
    #[error("object not found: {path}")]
    NotFound { path: String },

    /// A model does not satisfy the commit-chain invariants.
    #[error("invalid WAL or database-head invariant: {0}")]
    InvalidCommit(String),

    /// A configuration value is invalid.
    #[error("invalid storage configuration: {0}")]
    InvalidConfiguration(String),

    /// A development/test fault injector deliberately stopped an operation.
    #[error("injected storage fault during {operation} for object {path}")]
    InjectedFault {
        /// Logical object operation selected by the rule.
        operation: &'static str,
        /// Object key matched by the rule.
        path: String,
    },
}

impl StorageError {
    pub(crate) fn is_not_found(err: &opendal::Error) -> bool {
        err.kind() == opendal::ErrorKind::NotFound
    }

    pub(crate) fn is_condition_not_match(err: &opendal::Error) -> bool {
        matches!(
            err.kind(),
            opendal::ErrorKind::ConditionNotMatch | opendal::ErrorKind::AlreadyExists
        )
    }
}
