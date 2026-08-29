use std::collections::{HashMap, VecDeque};
use std::sync::OnceLock;
use std::sync::{
    Arc,
    atomic::{AtomicU64, Ordering},
};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use opendal::{Operator, options};
use sha2::{Digest, Sha256};
use tokio::sync::Mutex;
use uuid::Uuid;

static LOCAL_VERSIONS: OnceLock<Arc<Mutex<HashMap<String, String>>>> = OnceLock::new();

use crate::config::{BackendMode, infer_backend_kind};
use crate::error::StorageError;

/// Backend semantics used by the storage kernel.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BackendKind {
    /// S3-compatible backend with server-side conditional writes.
    ProductionS3,
    /// Development/test backend with process-local conditional emulation.
    Development,
}

/// Raw object bytes and the observed ETag.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ObjectBytes {
    /// Object bytes.
    pub data: Vec<u8>,
    /// ETag returned by the backend, or a process-local content ETag for dev backends.
    pub etag: Option<String>,
}

/// An object and its version token.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VersionedObject<T> {
    /// Decoded value.
    pub value: T,
    /// ETag used for a subsequent compare-and-swap.
    pub etag: Option<String>,
}

/// Per-process logical object operation counters. These counters are
/// disposable observability state and never participate in recovery.
#[derive(Clone, Debug, Default)]
pub struct StorageMetrics {
    inner: Arc<StorageMetricsInner>,
}

#[derive(Debug, Default)]
struct StorageMetricsInner {
    reads: AtomicU64,
    writes: AtomicU64,
    deletes: AtomicU64,
    bytes_read: AtomicU64,
    bytes_written: AtomicU64,
    block_cache_hits: AtomicU64,
    block_cache_misses: AtomicU64,
    stat_total: AtomicU64,
    stat_duration_us_total: AtomicU64,
    get_total: AtomicU64,
    get_duration_us_total: AtomicU64,
    immutable_put_total: AtomicU64,
    immutable_put_duration_us_total: AtomicU64,
    head_cas_total: AtomicU64,
    head_cas_duration_us_total: AtomicU64,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct StorageMetricsSnapshot {
    pub reads: u64,
    pub writes: u64,
    pub deletes: u64,
    pub bytes_read: u64,
    pub bytes_written: u64,
    pub block_cache_hits: u64,
    pub block_cache_misses: u64,
    pub stat_total: u64,
    pub stat_duration_us_total: u64,
    pub get_total: u64,
    pub get_duration_us_total: u64,
    pub immutable_put_total: u64,
    pub immutable_put_duration_us_total: u64,
    pub head_cas_total: u64,
    pub head_cas_duration_us_total: u64,
}

/// Logical object operation understood by [`FaultInjector`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FaultOperation {
    /// Complete-object read.
    Read,
    /// Immutable create-if-absent write.
    WriteImmutable,
    /// Conditional replacement using an observed ETag.
    WriteIfMatch,
    /// Object deletion.
    Delete,
}

impl FaultOperation {
    const fn as_str(self) -> &'static str {
        match self {
            Self::Read => "read",
            Self::WriteImmutable => "write_immutable",
            Self::WriteIfMatch => "write_if_match",
            Self::Delete => "delete",
        }
    }
}

#[derive(Debug)]
struct FaultRule {
    operation: FaultOperation,
    path: Option<String>,
}

/// Explicit, disposable object-operation fault injection for recovery tests.
///
/// Rules are consumed by the first matching operation. A path-less rule
/// matches any object key for that operation; an exact path rule only matches
/// that key. The injector is disabled unless it is attached with
/// [`Storage::with_fault_injector`].
#[derive(Clone, Debug, Default)]
pub struct FaultInjector {
    rules: Arc<Mutex<VecDeque<FaultRule>>>,
}

impl FaultInjector {
    /// Fail the next matching operation, optionally restricted to one exact key.
    pub async fn fail_next(&self, operation: FaultOperation, path: Option<String>) {
        self.rules
            .lock()
            .await
            .push_back(FaultRule { operation, path });
    }

    /// Remove every pending rule.
    pub async fn clear(&self) {
        self.rules.lock().await.clear();
    }

    async fn check(&self, operation: FaultOperation, path: &str) -> Result<(), StorageError> {
        let mut rules = self.rules.lock().await;
        let Some(index) = rules.iter().position(|rule| {
            rule.operation == operation && rule.path.as_deref().is_none_or(|key| key == path)
        }) else {
            return Ok(());
        };
        rules.remove(index);
        Err(StorageError::InjectedFault {
            operation: operation.as_str(),
            path: path.to_owned(),
        })
    }
}

impl StorageMetrics {
    #[must_use]
    pub fn snapshot(&self) -> StorageMetricsSnapshot {
        StorageMetricsSnapshot {
            reads: self.inner.reads.load(Ordering::Relaxed),
            writes: self.inner.writes.load(Ordering::Relaxed),
            deletes: self.inner.deletes.load(Ordering::Relaxed),
            bytes_read: self.inner.bytes_read.load(Ordering::Relaxed),
            bytes_written: self.inner.bytes_written.load(Ordering::Relaxed),
            block_cache_hits: self.inner.block_cache_hits.load(Ordering::Relaxed),
            block_cache_misses: self.inner.block_cache_misses.load(Ordering::Relaxed),
            stat_total: self.inner.stat_total.load(Ordering::Relaxed),
            stat_duration_us_total: self.inner.stat_duration_us_total.load(Ordering::Relaxed),
            get_total: self.inner.get_total.load(Ordering::Relaxed),
            get_duration_us_total: self.inner.get_duration_us_total.load(Ordering::Relaxed),
            immutable_put_total: self.inner.immutable_put_total.load(Ordering::Relaxed),
            immutable_put_duration_us_total: self
                .inner
                .immutable_put_duration_us_total
                .load(Ordering::Relaxed),
            head_cas_total: self.inner.head_cas_total.load(Ordering::Relaxed),
            head_cas_duration_us_total: self
                .inner
                .head_cas_duration_us_total
                .load(Ordering::Relaxed),
        }
    }

    /// Record a logical SST block-cache lookup. Engine caches are disposable;
    /// these counters are observability only and never affect recovery.
    pub fn record_block_cache_access(&self, hit: bool) {
        if hit {
            self.inner.block_cache_hits.fetch_add(1, Ordering::Relaxed);
        } else {
            self.inner
                .block_cache_misses
                .fetch_add(1, Ordering::Relaxed);
        }
    }

    fn record_read(&self, bytes: usize) {
        self.inner.reads.fetch_add(1, Ordering::Relaxed);
        self.inner
            .bytes_read
            .fetch_add(u64::try_from(bytes).unwrap_or(u64::MAX), Ordering::Relaxed);
    }

    fn record_write(&self, bytes: usize) {
        self.inner.writes.fetch_add(1, Ordering::Relaxed);
        self.inner
            .bytes_written
            .fetch_add(u64::try_from(bytes).unwrap_or(u64::MAX), Ordering::Relaxed);
    }

    fn record_delete(&self) {
        self.inner.deletes.fetch_add(1, Ordering::Relaxed);
    }

    fn record_stat(&self, duration: Duration) {
        self.inner.stat_total.fetch_add(1, Ordering::Relaxed);
        self.inner
            .stat_duration_us_total
            .fetch_add(duration_us(duration), Ordering::Relaxed);
    }

    fn record_get(&self, duration: Duration) {
        self.inner.get_total.fetch_add(1, Ordering::Relaxed);
        self.inner
            .get_duration_us_total
            .fetch_add(duration_us(duration), Ordering::Relaxed);
    }

    fn record_immutable_put(&self, duration: Duration) {
        self.inner
            .immutable_put_total
            .fetch_add(1, Ordering::Relaxed);
        self.inner
            .immutable_put_duration_us_total
            .fetch_add(duration_us(duration), Ordering::Relaxed);
    }

    fn record_head_cas(&self, duration: Duration) {
        self.inner.head_cas_total.fetch_add(1, Ordering::Relaxed);
        self.inner
            .head_cas_duration_us_total
            .fetch_add(duration_us(duration), Ordering::Relaxed);
    }
}

fn duration_us(duration: Duration) -> u64 {
    u64::try_from(duration.as_micros()).unwrap_or(u64::MAX)
}

/// Shared OpenDAL storage handle.
#[derive(Clone)]
pub struct Storage {
    operator: Operator,
    kind: BackendKind,
    scope: Arc<str>,
    /// FS and memory backends do not expose ETag If-Match.  This map provides
    /// a deliberately process-local emulation for development and tests.
    local_versions: Arc<Mutex<HashMap<String, String>>>,
    metrics: StorageMetrics,
    fault_injector: Option<FaultInjector>,
}

impl std::fmt::Debug for Storage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Storage")
            .field("operator", &self.operator)
            .field("kind", &self.kind)
            .finish_non_exhaustive()
    }
}

impl Storage {
    /// Construct storage semantics by inferring S3 production or development
    /// process-local behavior from the operator scheme.
    pub fn new(operator: Operator) -> Result<Self, StorageError> {
        Self::from_operator(operator)
    }

    /// Infer production semantics for S3 and development semantics for every
    /// other OpenDAL service.  Applications requiring production safety should
    /// use [`Storage::with_mode`] or [`crate::build_storage`].
    pub fn from_operator(operator: Operator) -> Result<Self, StorageError> {
        let mode = if operator.info().scheme() == "s3" {
            BackendMode::Production
        } else {
            BackendMode::Development
        };
        Self::with_mode(operator, mode)
    }

    /// Attach explicit backend semantics to an operator.
    pub fn with_mode(operator: Operator, mode: BackendMode) -> Result<Self, StorageError> {
        let kind = infer_backend_kind(&operator, mode)?;
        Ok(Self {
            scope: format!(
                "{}|{}|{}",
                operator.info().scheme(),
                operator.info().name(),
                operator.info().root()
            )
            .into(),
            operator,
            kind,
            local_versions: LOCAL_VERSIONS
                .get_or_init(|| Arc::new(Mutex::new(HashMap::new())))
                .clone(),
            metrics: StorageMetrics::default(),
            fault_injector: None,
        })
    }

    /// Attach an explicit fault injector. This is intended for deterministic
    /// failure/recovery verification and has no configuration or environment
    /// variable that could accidentally enable it in production.
    #[must_use]
    pub fn with_fault_injector(mut self, injector: FaultInjector) -> Self {
        self.fault_injector = Some(injector);
        self
    }

    /// Return the underlying OpenDAL operator.
    #[must_use]
    pub fn operator(&self) -> &Operator {
        &self.operator
    }

    /// Return backend semantics.
    #[must_use]
    pub const fn kind(&self) -> BackendKind {
        self.kind
    }

    #[must_use]
    pub fn metrics(&self) -> StorageMetrics {
        self.metrics.clone()
    }

    /// True when all conditional writes are process-local emulation.
    #[must_use]
    pub const fn is_process_local(&self) -> bool {
        matches!(self.kind, BackendKind::Development)
    }

    fn version_key(&self, path: &str) -> String {
        format!("{}|{path}", self.scope)
    }

    /// Persist a typed immutable object with create-if-absent semantics.
    pub async fn put_immutable(
        &self,
        path: &str,
        kind: crate::ObjectKind,
        payload: &[u8],
    ) -> Result<ObjectBytes, StorageError> {
        let encoded = crate::encode_envelope(kind, payload)?;
        self.write_immutable(path, encoded).await
    }

    /// Read and validate a typed object envelope.
    pub async fn get_enveloped(
        &self,
        path: &str,
        expected_kind: crate::ObjectKind,
    ) -> Result<crate::Envelope, StorageError> {
        let object = self.read(path).await?;
        let envelope = crate::decode_envelope(&object.data)?;
        if envelope.header.object_kind != expected_kind {
            return Err(StorageError::InvalidEnvelope(format!(
                "expected object kind {expected_kind}, got {}",
                envelope.header.object_kind
            )));
        }
        Ok(envelope)
    }

    /// Read the complete stored object, including a typed envelope when the
    /// caller must validate an external checksum over the encoded bytes.
    pub async fn read_object(&self, path: &str) -> Result<ObjectBytes, StorageError> {
        self.read(path).await
    }

    /// Read an immutable, independently checksummed object without first
    /// resolving an ETag. Mutable heads and leases must continue to use
    /// [`Storage::read_object`] so their bytes stay paired with a version token.
    pub async fn read_immutable_object(&self, path: &str) -> Result<ObjectBytes, StorageError> {
        self.inject_fault(FaultOperation::Read, path).await?;
        let started = Instant::now();
        let data = self.operator.read(path).await;
        self.metrics.record_get(started.elapsed());
        let data = data.map_err(|err| map_read_error(path, err))?.to_vec();
        self.metrics.record_read(data.len());
        Ok(ObjectBytes { data, etag: None })
    }

    pub(crate) async fn read(&self, path: &str) -> Result<ObjectBytes, StorageError> {
        self.inject_fault(FaultOperation::Read, path).await?;
        let (data, etag) = if self.is_process_local() {
            let started = Instant::now();
            let data = self.operator.read(path).await;
            self.metrics.record_get(started.elapsed());
            let data = data.map_err(|err| map_read_error(path, err))?.to_vec();
            let etag = self.observe_local_etag(path, &data).await;
            (data, Some(etag))
        } else {
            // Observe an ETag before reading and, when supported, bind the GET
            // to that version.  This prevents a head payload from being paired
            // with a newer ETag during a concurrent commit.
            let started = Instant::now();
            let meta = self.operator.stat(path).await;
            self.metrics.record_stat(started.elapsed());
            let meta = meta.map_err(|err| map_read_error(path, err))?;
            let etag = meta.etag().map(str::to_owned);
            let data = if let Some(expected) = &etag {
                if self.operator.info().capability().read_with_if_match {
                    let started = Instant::now();
                    let data = self
                        .operator
                        .read_options(
                            path,
                            options::ReadOptions {
                                if_match: Some(expected.clone()),
                                ..Default::default()
                            },
                        )
                        .await;
                    self.metrics.record_get(started.elapsed());
                    data.map_err(|err| map_read_error(path, err))?.to_vec()
                } else {
                    let started = Instant::now();
                    let data = self.operator.read(path).await;
                    self.metrics.record_get(started.elapsed());
                    data.map_err(|err| map_read_error(path, err))?.to_vec()
                }
            } else {
                let started = Instant::now();
                let data = self.operator.read(path).await;
                self.metrics.record_get(started.elapsed());
                data.map_err(|err| map_read_error(path, err))?.to_vec()
            };
            (data, etag)
        };
        self.metrics.record_read(data.len());
        Ok(ObjectBytes { data, etag })
    }

    /// Verify that a mutable object's version still matches a previously
    /// validated ETag without downloading its body again.
    pub(crate) async fn assert_etag(
        &self,
        path: &str,
        expected_etag: &str,
    ) -> Result<(), StorageError> {
        self.inject_fault(FaultOperation::Read, path).await?;
        if expected_etag.is_empty() {
            return Err(StorageError::MissingEtag {
                path: path.to_string(),
            });
        }
        if self.is_process_local() {
            let started = Instant::now();
            let data = self.operator.read(path).await;
            self.metrics.record_get(started.elapsed());
            let data = data.map_err(|err| map_read_error(path, err))?.to_vec();
            if content_etag(&data) != expected_etag {
                return Err(StorageError::Conflict {
                    path: path.to_string(),
                });
            }
            self.metrics.record_read(data.len());
            return Ok(());
        }

        let started = Instant::now();
        let meta = self.operator.stat(path).await;
        self.metrics.record_stat(started.elapsed());
        let meta = meta.map_err(|err| map_read_error(path, err))?;
        let current_etag = meta.etag().ok_or_else(|| StorageError::MissingEtag {
            path: path.to_string(),
        })?;
        if current_etag != expected_etag {
            return Err(StorageError::Conflict {
                path: path.to_string(),
            });
        }
        Ok(())
    }

    pub(crate) async fn write_immutable(
        &self,
        path: &str,
        data: Vec<u8>,
    ) -> Result<ObjectBytes, StorageError> {
        self.inject_fault(FaultOperation::WriteImmutable, path)
            .await?;
        if self.is_process_local() {
            let version_key = self.version_key(path);
            let mut versions = self.local_versions.lock().await;
            let started = Instant::now();
            let stat = self.operator.stat(path).await;
            self.metrics.record_stat(started.elapsed());
            match stat {
                Ok(_) => {
                    return Err(StorageError::Conflict {
                        path: path.to_string(),
                    });
                }
                Err(err) if StorageError::is_not_found(&err) => {
                    versions.remove(&version_key);
                }
                Err(err) => return Err(err.into()),
            }
            let etag = content_etag(&data);
            let started = Instant::now();
            let result = self
                .operator
                .write_options(
                    path,
                    data.clone(),
                    options::WriteOptions {
                        if_not_exists: true,
                        ..Default::default()
                    },
                )
                .await;
            self.metrics.record_immutable_put(started.elapsed());
            result.map_err(|err| {
                if StorageError::is_condition_not_match(&err) {
                    StorageError::Conflict {
                        path: path.to_string(),
                    }
                } else {
                    err.into()
                }
            })?;
            versions.insert(version_key, etag.clone());
            self.metrics.record_write(data.len());
            Ok(ObjectBytes {
                data,
                etag: Some(etag),
            })
        } else {
            let started = Instant::now();
            let meta = self
                .operator
                .write_options(
                    path,
                    data.clone(),
                    options::WriteOptions {
                        if_not_exists: true,
                        ..Default::default()
                    },
                )
                .await;
            self.metrics.record_immutable_put(started.elapsed());
            let meta = meta.map_err(|err| {
                if StorageError::is_condition_not_match(&err) {
                    StorageError::Conflict {
                        path: path.to_string(),
                    }
                } else {
                    err.into()
                }
            })?;
            let etag = meta
                .etag()
                .map(str::to_owned)
                .ok_or_else(|| StorageError::MissingEtag {
                    path: path.to_string(),
                })?;
            self.metrics.record_write(data.len());
            Ok(ObjectBytes {
                data,
                etag: Some(etag),
            })
        }
    }

    pub(crate) async fn write_if_match(
        &self,
        path: &str,
        expected_etag: &str,
        data: Vec<u8>,
    ) -> Result<ObjectBytes, StorageError> {
        self.inject_fault(FaultOperation::WriteIfMatch, path)
            .await?;
        if expected_etag.is_empty() {
            return Err(StorageError::MissingEtag {
                path: path.to_string(),
            });
        }
        if self.is_process_local() {
            let version_key = self.version_key(path);
            let mut versions = self.local_versions.lock().await;
            let started = Instant::now();
            let current_data = self.operator.read(path).await;
            self.metrics.record_get(started.elapsed());
            let current_data = current_data
                .map_err(|err| map_read_error(path, err))?
                .to_vec();
            let current = content_etag(&current_data);
            versions.insert(version_key.clone(), current.clone());
            if current != expected_etag {
                return Err(StorageError::Conflict {
                    path: path.to_string(),
                });
            }
            let etag = content_etag(&data);
            let started = Instant::now();
            let result = self.operator.write(path, data.clone()).await;
            self.metrics.record_head_cas(started.elapsed());
            result.map_err(|err| {
                if StorageError::is_condition_not_match(&err) {
                    StorageError::Conflict {
                        path: path.to_string(),
                    }
                } else {
                    err.into()
                }
            })?;
            versions.insert(version_key, etag.clone());
            self.metrics.record_write(data.len());
            Ok(ObjectBytes {
                data,
                etag: Some(etag),
            })
        } else {
            let started = Instant::now();
            let meta = self
                .operator
                .write_options(
                    path,
                    data.clone(),
                    options::WriteOptions {
                        if_match: Some(expected_etag.to_string()),
                        ..Default::default()
                    },
                )
                .await;
            self.metrics.record_head_cas(started.elapsed());
            let meta = meta.map_err(|err| {
                if StorageError::is_condition_not_match(&err) {
                    StorageError::Conflict {
                        path: path.to_string(),
                    }
                } else {
                    err.into()
                }
            })?;
            let etag = meta
                .etag()
                .map(str::to_owned)
                .ok_or_else(|| StorageError::MissingEtag {
                    path: path.to_string(),
                })?;
            self.metrics.record_write(data.len());
            Ok(ObjectBytes {
                data,
                etag: Some(etag),
            })
        }
    }

    pub(crate) async fn delete(&self, path: &str) -> Result<(), StorageError> {
        self.inject_fault(FaultOperation::Delete, path).await?;
        self.operator
            .delete(path)
            .await
            .map_err(StorageError::from)?;
        self.local_versions
            .lock()
            .await
            .remove(&self.version_key(path));
        self.metrics.record_delete();
        Ok(())
    }

    /// Delete a durable object by key.  Deletion is exposed for cleanup and
    /// garbage-collection paths; commit objects remain immutable by policy.
    pub async fn delete_object(&self, path: &str) -> Result<(), StorageError> {
        self.delete(path).await
    }

    /// Exercise the consistency and conditional-operation contract used by a
    /// production writer. The probe is transient and never becomes part of a
    /// database commit graph.
    pub async fn verify_runtime_semantics(&self) -> Result<(), StorageError> {
        if self.is_process_local() {
            return Ok(());
        }
        let path = format!("_system/probes/{}", Uuid::now_v7());
        let first = self
            .write_immutable(&path, b"newerdb-probe-v1".to_vec())
            .await?;
        let result = self.verify_runtime_semantics_at(&path, first).await;
        let cleanup = self.delete(&path).await;
        result?;
        cleanup?;
        let started = Instant::now();
        let stat = self.operator.stat(&path).await;
        self.metrics.record_stat(started.elapsed());
        match stat {
            Err(error) if StorageError::is_not_found(&error) => {}
            Err(error) => return Err(error.into()),
            Ok(_) => {
                return Err(StorageError::InvalidConfiguration(
                    "object store failed delete visibility probe".to_string(),
                ));
            }
        }
        Ok(())
    }

    async fn verify_runtime_semantics_at(
        &self,
        path: &str,
        first: ObjectBytes,
    ) -> Result<(), StorageError> {
        if self.read(path).await?.data != first.data {
            return Err(StorageError::InvalidConfiguration(
                "object store failed strong read-after-write probe".to_string(),
            ));
        }
        let started = Instant::now();
        let range = self.operator.read_with(path).range(0..7).await;
        self.metrics.record_get(started.elapsed());
        if range?.to_vec() != b"newerdb" {
            return Err(StorageError::InvalidConfiguration(
                "object store failed range-read probe".to_string(),
            ));
        }
        let prefix = "_system/probes/";
        let entries = self.operator.list(prefix).await?;
        if !entries.iter().any(|entry| entry.path() == path) {
            return Err(StorageError::InvalidConfiguration(
                "object store failed strong list-after-write probe".to_string(),
            ));
        }
        let etag = first.etag.ok_or_else(|| StorageError::MissingEtag {
            path: path.to_string(),
        })?;
        self.write_if_match(path, &etag, b"newerdb-probe-v2".to_vec())
            .await?;
        if !matches!(
            self.write_if_match(path, &etag, b"stale-cas-must-fail".to_vec())
                .await,
            Err(StorageError::Conflict { .. })
        ) {
            return Err(StorageError::InvalidConfiguration(
                "object store accepted a stale ETag conditional write".to_string(),
            ));
        }
        if self.read(path).await?.data != b"newerdb-probe-v2" {
            return Err(StorageError::InvalidConfiguration(
                "object store returned stale data after conditional write".to_string(),
            ));
        }
        Ok(())
    }

    async fn observe_local_etag(&self, path: &str, data: &[u8]) -> String {
        let etag = content_etag(data);
        self.local_versions
            .lock()
            .await
            .insert(self.version_key(path), etag.clone());
        etag
    }

    async fn inject_fault(
        &self,
        operation: FaultOperation,
        path: &str,
    ) -> Result<(), StorageError> {
        if let Some(injector) = &self.fault_injector {
            injector.check(operation, path).await?;
        }
        Ok(())
    }
}

pub(crate) fn encode_model<T: serde::Serialize>(
    kind: crate::ObjectKind,
    value: &T,
) -> Result<Vec<u8>, StorageError> {
    let payload = serde_json::to_vec(value)?;
    crate::encode_envelope(kind, &payload)
}

/// Encode a serde model in a typed NewerDB object envelope.
pub fn encode_object<T: serde::Serialize>(
    kind: crate::ObjectKind,
    value: &T,
) -> Result<Vec<u8>, StorageError> {
    encode_model(kind, value)
}

pub(crate) fn decode_model<T: serde::de::DeserializeOwned>(
    kind: crate::ObjectKind,
    encoded: &[u8],
) -> Result<T, StorageError> {
    let envelope = crate::decode_envelope(encoded)?;
    if envelope.header.object_kind != kind {
        return Err(StorageError::InvalidEnvelope(format!(
            "expected object kind {kind}, got {}",
            envelope.header.object_kind
        )));
    }
    Ok(serde_json::from_slice(&envelope.payload)?)
}

/// Decode and validate a typed NewerDB object envelope into a serde model.
pub fn decode_object<T: serde::de::DeserializeOwned>(
    kind: crate::ObjectKind,
    encoded: &[u8],
) -> Result<T, StorageError> {
    decode_model(kind, encoded)
}

pub(crate) fn content_etag(data: &[u8]) -> String {
    let mut digest = Sha256::new();
    digest.update(data);
    format!("\"{}\"", hex::encode(digest.finalize()))
}

pub(crate) fn sha256_hex(data: &[u8]) -> String {
    let mut digest = Sha256::new();
    digest.update(data);
    hex::encode(digest.finalize())
}

pub(crate) fn unix_time_ms() -> i64 {
    let millis = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis();
    i64::try_from(millis).unwrap_or(i64::MAX)
}

fn map_read_error(path: &str, err: opendal::Error) -> StorageError {
    if StorageError::is_not_found(&err) {
        StorageError::NotFound {
            path: path.to_string(),
        }
    } else {
        err.into()
    }
}

#[cfg(test)]
mod tests {
    use opendal::{Operator, services};
    use uuid::Uuid;

    use super::{Storage, StorageMetricsSnapshot};

    fn assert_monotonic(previous: StorageMetricsSnapshot, current: StorageMetricsSnapshot) {
        assert!(current.reads >= previous.reads, "read counter regressed");
        assert!(current.writes >= previous.writes, "write counter regressed");
        assert!(
            current.deletes >= previous.deletes,
            "delete counter regressed"
        );
        assert!(
            current.bytes_read >= previous.bytes_read,
            "read byte total regressed"
        );
        assert!(
            current.bytes_written >= previous.bytes_written,
            "write byte total regressed"
        );
        assert!(
            current.stat_total >= previous.stat_total,
            "stat counter regressed"
        );
        assert!(
            current.stat_duration_us_total >= previous.stat_duration_us_total,
            "stat duration total regressed"
        );
        assert!(
            current.get_total >= previous.get_total,
            "get counter regressed"
        );
        assert!(
            current.get_duration_us_total >= previous.get_duration_us_total,
            "get duration total regressed"
        );
        assert!(
            current.immutable_put_total >= previous.immutable_put_total,
            "immutable PUT counter regressed"
        );
        assert!(
            current.immutable_put_duration_us_total >= previous.immutable_put_duration_us_total,
            "immutable PUT duration total regressed"
        );
        assert!(
            current.head_cas_total >= previous.head_cas_total,
            "head CAS counter regressed"
        );
        assert!(
            current.head_cas_duration_us_total >= previous.head_cas_duration_us_total,
            "head CAS duration total regressed"
        );
    }

    #[tokio::test]
    async fn storage_metrics_are_monotonic_for_immutable_cas_and_delete() {
        let operator = Operator::new(services::Memory::default()).expect("memory operator");
        let storage = Storage::new(operator).expect("memory storage");
        let path = format!("metrics/{}", Uuid::now_v7());
        let first_data = b"immutable-v1".to_vec();
        let replacement_data = b"cas-v2".to_vec();
        let first_len = u64::try_from(first_data.len()).expect("test data length fits in u64");
        let replacement_len =
            u64::try_from(replacement_data.len()).expect("test data length fits in u64");

        let before = storage.metrics().snapshot();
        assert_eq!(before, StorageMetricsSnapshot::default());

        let created = storage
            .write_immutable(&path, first_data.clone())
            .await
            .expect("immutable write");
        let after_write = storage.metrics().snapshot();
        assert_monotonic(before, after_write);
        assert_eq!(after_write.writes, 1);
        assert_eq!(after_write.bytes_written, first_len);
        assert_eq!(after_write.stat_total, 1);
        assert_eq!(after_write.get_total, 0);
        assert_eq!(after_write.immutable_put_total, 1);
        assert_eq!(after_write.head_cas_total, 0);

        let read = storage
            .read(&path)
            .await
            .expect("read after immutable write");
        assert_eq!(read.data, first_data);
        let after_read = storage.metrics().snapshot();
        assert_monotonic(after_write, after_read);
        assert_eq!(after_read.reads, 1);
        assert_eq!(after_read.bytes_read, first_len);
        assert_eq!(after_read.writes, 1);
        assert_eq!(after_read.bytes_written, first_len);
        assert_eq!(after_read.get_total, 1);

        let first_etag = created.etag.as_deref().expect("immutable write ETag");
        let updated = storage
            .write_if_match(&path, first_etag, replacement_data.clone())
            .await
            .expect("successful CAS");
        assert_eq!(updated.data, replacement_data);
        let after_cas = storage.metrics().snapshot();
        assert_monotonic(after_read, after_cas);
        assert_eq!(after_cas.reads, 1);
        assert_eq!(after_cas.bytes_read, first_len);
        assert_eq!(after_cas.writes, 2);
        assert_eq!(after_cas.bytes_written, first_len + replacement_len);
        assert_eq!(after_cas.get_total, 2);
        assert_eq!(after_cas.immutable_put_total, 1);
        assert_eq!(after_cas.head_cas_total, 1);

        let stale_cas = storage
            .write_if_match(&path, first_etag, b"stale-cas".to_vec())
            .await;
        assert!(matches!(
            stale_cas,
            Err(crate::StorageError::Conflict { .. })
        ));
        let after_stale_cas = storage.metrics().snapshot();
        assert_monotonic(after_cas, after_stale_cas);
        assert_eq!(after_stale_cas.reads, after_cas.reads);
        assert_eq!(after_stale_cas.bytes_read, after_cas.bytes_read);
        assert_eq!(after_stale_cas.writes, after_cas.writes);
        assert_eq!(after_stale_cas.bytes_written, after_cas.bytes_written);
        assert_eq!(after_stale_cas.deletes, after_cas.deletes);
        assert_eq!(after_stale_cas.get_total, after_cas.get_total + 1);
        assert_eq!(
            after_stale_cas.immutable_put_total,
            after_cas.immutable_put_total
        );
        assert_eq!(after_stale_cas.head_cas_total, after_cas.head_cas_total);

        storage.delete(&path).await.expect("delete object");
        let after_delete = storage.metrics().snapshot();
        assert_monotonic(after_stale_cas, after_delete);
        assert_eq!(after_delete.reads, 1);
        assert_eq!(after_delete.bytes_read, first_len);
        assert_eq!(after_delete.writes, 2);
        assert_eq!(after_delete.bytes_written, first_len + replacement_len);
        assert_eq!(after_delete.deletes, 1);
        assert_eq!(after_delete.get_total, 3);
        assert_eq!(after_delete.immutable_put_total, 1);
        assert_eq!(after_delete.head_cas_total, 1);
    }

    #[tokio::test]
    async fn independent_memory_storages_isolate_immutable_versions() {
        let path = format!("isolated-memory/{}/object", Uuid::now_v7());
        let storage_a = Storage::new(
            Operator::new(services::Memory::default()).expect("first memory operator"),
        )
        .expect("first memory storage");
        let storage_b = Storage::new(
            Operator::new(services::Memory::default()).expect("second memory operator"),
        )
        .expect("second memory storage");
        let data_a = b"backend-a".to_vec();
        let data_b = b"backend-b".to_vec();

        storage_a
            .write_immutable(&path, data_a.clone())
            .await
            .expect("first backend immutable write");
        let created_b = storage_b
            .write_immutable(&path, data_b.clone())
            .await
            .expect("second empty backend immutable write");

        assert_eq!(
            storage_a.read(&path).await.expect("read backend A").data,
            data_a
        );
        assert_eq!(
            storage_b.read(&path).await.expect("read backend B").data,
            data_b
        );

        let etag_b = created_b.etag.as_deref().expect("second backend ETag");
        let replacement_b = b"backend-b-cas".to_vec();
        storage_b
            .write_if_match(&path, etag_b, replacement_b.clone())
            .await
            .expect("CAS using the second backend ETag");
        assert_eq!(
            storage_a
                .read(&path)
                .await
                .expect("read backend A after CAS")
                .data,
            data_a
        );
        assert_eq!(
            storage_b
                .read(&path)
                .await
                .expect("read backend B after CAS")
                .data,
            replacement_b
        );
    }
}
