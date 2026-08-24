use std::{path::PathBuf, time::Duration};

use opendal::{Operator, layers::RetryLayer, services};

use crate::{BackendKind, Storage, StorageError};

/// Whether a storage operator is allowed to provide production fencing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BackendMode {
    /// S3-compatible storage with conditional object operations.
    Production,
    /// A development/test backend.  Lease CAS is process-local only.
    Development,
}

/// S3 or MinIO configuration.
#[derive(Debug, Clone)]
pub struct S3StorageConfig {
    /// Bucket name.
    pub bucket: String,
    /// Object prefix.  It is kept within the bucket and is not a local path.
    pub root: String,
    /// Signing region.
    pub region: String,
    /// Optional endpoint, including `http://` for MinIO.
    pub endpoint: Option<String>,
    /// Optional static access key.  Empty values let OpenDAL use its provider chain.
    pub access_key_id: Option<String>,
    /// Optional static secret key.  Empty values let OpenDAL use its provider chain.
    pub secret_access_key: Option<String>,
}

impl S3StorageConfig {
    /// Create a minimal AWS S3 configuration.
    #[must_use]
    pub fn new(bucket: impl Into<String>) -> Self {
        Self {
            bucket: bucket.into(),
            root: String::new(),
            region: "us-east-1".to_string(),
            endpoint: None,
            access_key_id: None,
            secret_access_key: None,
        }
    }

    /// Create a MinIO-compatible configuration.
    #[must_use]
    pub fn minio(
        endpoint: impl Into<String>,
        bucket: impl Into<String>,
        access_key_id: impl Into<String>,
        secret_access_key: impl Into<String>,
    ) -> Self {
        Self {
            bucket: bucket.into(),
            root: String::new(),
            region: "us-east-1".to_string(),
            endpoint: Some(endpoint.into()),
            access_key_id: Some(access_key_id.into()),
            secret_access_key: Some(secret_access_key.into()),
        }
    }

    /// Set the object prefix.
    #[must_use]
    pub fn with_root(mut self, root: impl Into<String>) -> Self {
        self.root = root.into();
        self
    }

    /// Set the signing region.
    #[must_use]
    pub fn with_region(mut self, region: impl Into<String>) -> Self {
        self.region = region.into();
        self
    }
}

/// Development-only local filesystem configuration.
#[derive(Debug, Clone)]
pub struct FsStorageConfig {
    /// Root directory used by the OpenDAL fs service.
    pub root: PathBuf,
}

impl FsStorageConfig {
    /// Construct an fs configuration.
    #[must_use]
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }
}

/// Supported durable storage backends.
#[derive(Debug, Clone)]
pub enum StorageConfig {
    /// Production S3-compatible object storage.
    S3(S3StorageConfig),
    /// Development/test filesystem storage.  It never claims distributed fencing.
    Fs(FsStorageConfig),
}

/// Short alias for [`S3StorageConfig`].
pub type S3Config = S3StorageConfig;

/// Short alias for [`FsStorageConfig`].
pub type FsConfig = FsStorageConfig;

/// Semantic alias used by callers that prefer an explicit backend name.
pub type StorageBackendConfig = StorageConfig;

impl StorageConfig {
    /// Return a production S3 configuration.
    #[must_use]
    pub fn s3(bucket: impl Into<String>) -> Self {
        Self::S3(S3StorageConfig::new(bucket))
    }

    /// Return a development filesystem configuration.
    #[must_use]
    pub fn fs(root: impl Into<PathBuf>) -> Self {
        Self::Fs(FsStorageConfig::new(root))
    }
}

/// Build an OpenDAL operator from a backend configuration.
pub fn build_operator(config: &StorageConfig) -> Result<Operator, StorageError> {
    opendal::install_default();
    let operator = match config {
        StorageConfig::S3(s3) => {
            if s3.bucket.trim().is_empty() {
                return Err(StorageError::InvalidConfiguration(
                    "S3 bucket cannot be empty".to_string(),
                ));
            }

            let mut builder = services::S3::default()
                .bucket(&s3.bucket)
                .root(&s3.root)
                .region(&s3.region);
            if let Some(endpoint) = &s3.endpoint {
                builder = builder.endpoint(endpoint);
            }
            if let Some(access_key_id) = &s3.access_key_id {
                builder = builder.access_key_id(access_key_id);
            }
            if let Some(secret_access_key) = &s3.secret_access_key {
                builder = builder.secret_access_key(secret_access_key);
            }
            // Keep the configured backoff delay below the lease safety margin
            // so retries cannot consume the entire safe commit window.
            Operator::new(builder)?.layer(
                RetryLayer::new()
                    .with_min_delay(Duration::from_millis(100))
                    .with_max_delay(Duration::from_secs(1))
                    .with_max_times(5)
                    .with_jitter(),
            )
        }
        StorageConfig::Fs(fs) => Operator::new(
            services::Fs::default().root(fs.root.to_str().ok_or_else(|| {
                StorageError::InvalidConfiguration("fs root is not UTF-8".into())
            })?),
        )?,
    };

    if matches!(config, StorageConfig::S3(_)) {
        validate_production_capabilities(&operator)?;
    }
    Ok(operator)
}

/// Build an operator and attach the storage-kernel semantics.
pub fn build_storage(config: &StorageConfig) -> Result<Storage, StorageError> {
    let operator = build_operator(config)?;
    let mode = match config {
        StorageConfig::S3(_) => BackendMode::Production,
        StorageConfig::Fs(_) => BackendMode::Development,
    };
    Storage::with_mode(operator, mode)
}

/// Validate the capabilities required for production durability and fencing.
pub fn validate_production_capabilities(operator: &Operator) -> Result<(), StorageError> {
    let capability = operator.info().capability();
    let mut missing = Vec::new();
    if !capability.read {
        missing.push("read");
    }
    if !capability.write {
        missing.push("write");
    }
    if !capability.stat {
        missing.push("stat");
    }
    if !capability.list {
        missing.push("list");
    }
    if !capability.delete {
        missing.push("delete");
    }
    if !capability.write_with_if_not_exists {
        missing.push("write_with_if_not_exists");
    }
    if !capability.write_with_if_match {
        missing.push("write_with_if_match");
    }
    if !capability.stat_with_if_match {
        missing.push("stat_with_if_match");
    }
    if missing.is_empty() {
        Ok(())
    } else {
        Err(StorageError::MissingCapabilities { missing })
    }
}

/// Infer the backend kind from an OpenDAL operator and reject unsafe
/// production-like operators when explicitly requested.
pub(crate) fn infer_backend_kind(
    operator: &Operator,
    mode: BackendMode,
) -> Result<BackendKind, StorageError> {
    let scheme = operator.info().scheme();
    match mode {
        BackendMode::Production => {
            if scheme != "s3" {
                return Err(StorageError::InvalidConfiguration(
                    "production storage requires an S3-compatible operator".to_string(),
                ));
            }
            validate_production_capabilities(operator)?;
            Ok(BackendKind::ProductionS3)
        }
        BackendMode::Development => Ok(BackendKind::Development),
    }
}

#[cfg(test)]
mod tests {
    use opendal::{Operator, services};

    use super::*;

    #[test]
    fn development_memory_operator_cannot_pass_production_validation() {
        let operator = Operator::new(services::Memory::default()).expect("memory operator");
        let error = validate_production_capabilities(&operator).expect_err("must reject memory");
        assert!(matches!(error, StorageError::MissingCapabilities { .. }));
        assert!(Storage::with_mode(operator, BackendMode::Production).is_err());
    }
}
