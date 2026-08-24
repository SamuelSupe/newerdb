use std::time::Duration;

use opendal::Operator;

use crate::ObjectKind;
use crate::error::StorageError;
use crate::keys::SYSTEM_LEASE_KEY;
use crate::model::LeaseRecord;
use crate::storage::{Storage, VersionedObject, decode_model, encode_model};

/// Default lease lifetime.
pub const LEASE_TTL: Duration = Duration::from_secs(30);
/// Recommended renewal cadence.
pub const LEASE_RENEW: Duration = Duration::from_secs(10);
/// Safety window retained before expiry.
pub const LEASE_SAFETY: Duration = Duration::from_secs(5);
/// Maximum tolerated wall-clock skew for expiry decisions.
pub const CLOCK_SKEW: Duration = Duration::from_secs(5);

/// Descriptive alias for [`LEASE_RENEW`].
pub const LEASE_RENEW_INTERVAL: Duration = LEASE_RENEW;
/// Descriptive alias for [`LEASE_SAFETY`].
pub const LEASE_SAFETY_MARGIN: Duration = LEASE_SAFETY;
/// Descriptive alias for [`CLOCK_SKEW`].
pub const CLOCK_SKEW_ALLOWANCE: Duration = CLOCK_SKEW;

/// Millisecond forms of the lease constants, convenient for persisted records.
pub const LEASE_TTL_MS: i64 = 30_000;
/// Millisecond renewal cadence.
pub const LEASE_RENEW_MS: i64 = 10_000;
/// Millisecond safety window.
pub const LEASE_SAFETY_MS: i64 = 5_000;
/// Millisecond clock-skew allowance.
pub const CLOCK_SKEW_MS: i64 = 5_000;

/// Lease record plus the ETag needed for renewal/fencing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LeaseToken {
    /// Durable lease record.
    pub record: LeaseRecord,
    /// Holder's current object ETag.
    pub etag: String,
}

impl LeaseToken {
    /// Holder identity.
    #[must_use]
    pub fn holder_id(&self) -> &str {
        &self.record.holder_id
    }

    /// Fencing epoch carried by this token.
    #[must_use]
    pub const fn fencing_epoch(&self) -> u64 {
        self.record.fencing_epoch
    }

    /// Short alias for [`LeaseToken::fencing_epoch`].
    #[must_use]
    pub const fn epoch(&self) -> u64 {
        self.fencing_epoch()
    }

    /// Whether the token is valid at a wall-clock timestamp.
    #[must_use]
    pub fn is_valid_at(&self, now_ms: i64) -> bool {
        now_ms <= self.record.expires_at_ms.saturating_sub(CLOCK_SKEW_MS)
    }
}

/// Lease and ETag pair returned by a raw load.
pub type VersionedLease = VersionedObject<LeaseRecord>;

/// Durable lease manager.
#[derive(Clone, Debug)]
pub struct LeaseStore {
    storage: Storage,
}

/// Backwards-compatible semantic name for the lease manager.
pub type LeaseManager = LeaseStore;

impl LeaseStore {
    /// Create a lease manager from an OpenDAL operator.
    pub fn new(operator: Operator) -> Result<Self, StorageError> {
        Ok(Self {
            storage: Storage::from_operator(operator)?,
        })
    }

    /// Alias for [`LeaseStore::new`].
    pub fn from_operator(operator: Operator) -> Result<Self, StorageError> {
        Self::new(operator)
    }

    /// Create a lease manager from a configured storage handle.
    #[must_use]
    pub fn from_storage(storage: Storage) -> Self {
        Self { storage }
    }

    /// Return the shared storage handle.
    #[must_use]
    pub fn storage(&self) -> &Storage {
        &self.storage
    }

    /// Read the current lease record and its version token.
    pub async fn load(&self) -> Result<VersionedLease, StorageError> {
        let object = self.storage.read(SYSTEM_LEASE_KEY).await?;
        Ok(VersionedObject {
            value: decode_model(ObjectKind::LeaseRecord, &object.data)?,
            etag: object.etag,
        })
    }

    /// Acquire the global lease at the supplied wall-clock timestamp.
    pub async fn acquire(
        &self,
        holder_id: impl Into<String>,
        now_ms: i64,
    ) -> Result<LeaseToken, StorageError> {
        let holder_id = holder_id.into();
        if holder_id.is_empty() {
            return Err(StorageError::InvalidConfiguration(
                "lease holder id cannot be empty".to_string(),
            ));
        }
        let candidate = LeaseRecord {
            holder_id: holder_id.clone(),
            fencing_epoch: 1,
            issued_at_ms: now_ms,
            expires_at_ms: now_ms.saturating_add(LEASE_TTL_MS),
        };
        let encoded = encode_model(ObjectKind::LeaseRecord, &candidate)?;
        match self
            .storage
            .write_immutable(SYSTEM_LEASE_KEY, encoded)
            .await
        {
            Ok(object) => {
                let etag = object.etag.ok_or_else(|| StorageError::MissingEtag {
                    path: SYSTEM_LEASE_KEY.to_string(),
                })?;
                return Ok(LeaseToken {
                    record: candidate,
                    etag,
                });
            }
            Err(StorageError::Conflict { .. }) => {}
            Err(err) => return Err(err),
        }

        let current = self.load().await?;
        if current.etag.is_none() {
            return Err(StorageError::MissingEtag {
                path: SYSTEM_LEASE_KEY.to_string(),
            });
        }
        let current_record = current.value;
        if current_record.expires_at_ms.saturating_add(CLOCK_SKEW_MS) >= now_ms {
            return Err(StorageError::Conflict {
                path: SYSTEM_LEASE_KEY.to_string(),
            });
        }

        let next_epoch = current_record
            .fencing_epoch
            .checked_add(1)
            .ok_or_else(|| StorageError::InvalidCommit("lease epoch overflow".to_string()))?;
        let candidate = LeaseRecord {
            holder_id,
            fencing_epoch: next_epoch,
            issued_at_ms: now_ms,
            expires_at_ms: now_ms.saturating_add(LEASE_TTL_MS),
        };
        let encoded = encode_model(ObjectKind::LeaseRecord, &candidate)?;
        let expected_etag = current.etag.ok_or_else(|| StorageError::MissingEtag {
            path: SYSTEM_LEASE_KEY.to_string(),
        })?;
        match self
            .storage
            .write_if_match(SYSTEM_LEASE_KEY, &expected_etag, encoded)
            .await
        {
            Ok(object) => Ok(LeaseToken {
                record: candidate,
                etag: object.etag.ok_or_else(|| StorageError::MissingEtag {
                    path: SYSTEM_LEASE_KEY.to_string(),
                })?,
            }),
            Err(StorageError::Conflict { .. }) => Err(StorageError::Fenced),
            Err(err) => Err(err),
        }
    }

    /// Acquire using the local wall clock.
    pub async fn acquire_now(
        &self,
        holder_id: impl Into<String>,
    ) -> Result<LeaseToken, StorageError> {
        self.acquire(holder_id, crate::storage::unix_time_ms())
            .await
    }

    /// Renew a held lease and retain its fencing epoch.
    pub async fn renew(&self, token: &LeaseToken, now_ms: i64) -> Result<LeaseToken, StorageError> {
        let current = self.load().await?;
        if current.etag.as_deref() != Some(token.etag.as_str())
            || current.value.holder_id != token.record.holder_id
            || current.value.fencing_epoch != token.record.fencing_epoch
        {
            return Err(StorageError::Fenced);
        }
        if !token.is_valid_at(now_ms) {
            return Err(StorageError::LeaseExpired);
        }
        self.renew_inner(current.value, current.etag, now_ms).await
    }

    /// Renew using the local wall clock.
    pub async fn renew_now(&self, token: &LeaseToken) -> Result<LeaseToken, StorageError> {
        self.renew(token, crate::storage::unix_time_ms()).await
    }

    /// Verify that a lease still fences writes and return its epoch.
    pub async fn fence(&self, token: &LeaseToken, now_ms: i64) -> Result<u64, StorageError> {
        let current = self.load().await?;
        if current.etag.as_deref() != Some(token.etag.as_str())
            || current.value.holder_id != token.record.holder_id
            || current.value.fencing_epoch != token.record.fencing_epoch
        {
            return Err(StorageError::Fenced);
        }
        if !token.is_valid_at(now_ms) {
            return Err(StorageError::LeaseExpired);
        }
        Ok(current.value.fencing_epoch)
    }

    /// Verify a lease using the local wall clock.
    pub async fn fence_now(&self, token: &LeaseToken) -> Result<u64, StorageError> {
        self.fence(token, crate::storage::unix_time_ms()).await
    }

    /// Alias for [`LeaseStore::fence`] that reads naturally at a write site.
    pub async fn assert_held(&self, token: &LeaseToken, now_ms: i64) -> Result<u64, StorageError> {
        self.fence(token, now_ms).await
    }

    async fn renew_inner(
        &self,
        current: LeaseRecord,
        etag: Option<String>,
        now_ms: i64,
    ) -> Result<LeaseToken, StorageError> {
        if current.expires_at_ms.saturating_sub(CLOCK_SKEW_MS) < now_ms {
            return Err(StorageError::LeaseExpired);
        }
        let expected_etag = etag.ok_or_else(|| StorageError::MissingEtag {
            path: SYSTEM_LEASE_KEY.to_string(),
        })?;
        let renewed = LeaseRecord {
            holder_id: current.holder_id,
            fencing_epoch: current.fencing_epoch,
            issued_at_ms: current.issued_at_ms,
            expires_at_ms: now_ms.saturating_add(LEASE_TTL_MS),
        };
        let encoded = encode_model(ObjectKind::LeaseRecord, &renewed)?;
        let object = self
            .storage
            .write_if_match(SYSTEM_LEASE_KEY, &expected_etag, encoded)
            .await
            .map_err(|err| match err {
                StorageError::Conflict { .. } => StorageError::Fenced,
                other => other,
            })?;
        Ok(LeaseToken {
            record: renewed,
            etag: object.etag.ok_or_else(|| StorageError::MissingEtag {
                path: SYSTEM_LEASE_KEY.to_string(),
            })?,
        })
    }
}

#[cfg(test)]
mod tests {
    use opendal::{Operator, services};

    use super::*;
    use crate::instance::InstanceStore;
    use crate::model::InstanceDescriptor;

    #[tokio::test]
    async fn same_holder_acquire_conflicts_but_token_renew_succeeds() {
        let operator = Operator::new(services::Memory::default()).expect("memory operator");
        InstanceStore::new(operator.clone())
            .expect("instance store")
            .init(InstanceDescriptor::new("test-instance"))
            .await
            .expect("instance init");
        let leases = LeaseStore::new(operator).expect("lease store");
        let first = leases.acquire("holder-a", 0).await.expect("first lease");

        let second_acquire = leases.acquire("holder-a", 1_000).await;
        assert!(matches!(second_acquire, Err(StorageError::Conflict { .. })));

        let renewed = leases.renew(&first, 1_000).await.expect("renew lease");
        assert_eq!(renewed.fencing_epoch(), first.fencing_epoch());
        assert!(renewed.record.expires_at_ms > first.record.expires_at_ms);
    }

    #[tokio::test]
    async fn stale_etag_is_fenced_after_new_holder_acquires() {
        let operator = Operator::new(services::Memory::default()).expect("memory operator");
        InstanceStore::new(operator.clone())
            .expect("instance store")
            .init(InstanceDescriptor::new("test-instance"))
            .await
            .expect("instance init");
        let leases = LeaseStore::new(operator).expect("lease store");
        let first = leases.acquire("holder-a", 0).await.expect("first lease");
        let second = leases
            .acquire("holder-b", LEASE_TTL_MS + CLOCK_SKEW_MS + 1)
            .await
            .expect("second lease");
        assert!(second.fencing_epoch() > first.fencing_epoch());
        assert!(matches!(
            leases.fence(&first, LEASE_TTL_MS + CLOCK_SKEW_MS + 1).await,
            Err(StorageError::Fenced)
        ));
    }
}
