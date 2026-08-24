use opendal::Operator;

use crate::ObjectKind;
use crate::error::StorageError;
use crate::keys::{SYSTEM_HEAD_KEY, SYSTEM_INSTANCE_KEY};
use crate::model::{InstanceDescriptor, SystemHead};
use crate::storage::{Storage, VersionedObject, decode_model, encode_model};

/// Durable installation metadata store.
#[derive(Clone, Debug)]
pub struct InstanceStore {
    storage: Storage,
}

impl InstanceStore {
    /// Create an instance store from an OpenDAL operator.
    pub fn new(operator: Operator) -> Result<Self, StorageError> {
        Ok(Self {
            storage: Storage::from_operator(operator)?,
        })
    }

    /// Alias for [`InstanceStore::new`] useful at call sites that spell out
    /// the source of the operator.
    pub fn from_operator(operator: Operator) -> Result<Self, StorageError> {
        Self::new(operator)
    }

    /// Create an instance store from a configured storage handle.
    #[must_use]
    pub fn from_storage(storage: Storage) -> Self {
        Self { storage }
    }

    /// Return the shared storage handle.
    #[must_use]
    pub fn storage(&self) -> &Storage {
        &self.storage
    }

    /// Create the immutable instance descriptor and initial system head.
    ///
    /// Repeating initialization with byte-for-byte equal metadata is
    /// idempotent.  A different descriptor is rejected and never overwrites
    /// the installation identity.
    pub async fn init<D: Into<InstanceDescriptor>>(
        &self,
        descriptor: D,
    ) -> Result<InstanceDescriptor, StorageError> {
        let descriptor = descriptor.into();
        let encoded = encode_model(ObjectKind::InstanceDescriptor, &descriptor)?;
        match self
            .storage
            .write_immutable(SYSTEM_INSTANCE_KEY, encoded.clone())
            .await
        {
            Ok(_) => {}
            Err(StorageError::Conflict { .. }) => {
                let existing = self.load().await?;
                if existing != descriptor {
                    return Err(StorageError::InstanceMismatch);
                }
            }
            Err(err) => return Err(err),
        }

        let head = SystemHead::new(descriptor.instance_id.clone());
        let head_bytes = encode_model(ObjectKind::SystemHead, &head)?;
        match self
            .storage
            .write_immutable(SYSTEM_HEAD_KEY, head_bytes)
            .await
        {
            Ok(_) => {}
            Err(StorageError::Conflict { .. }) => {
                let existing = self.load_system_head().await?;
                if existing.instance_id != descriptor.instance_id {
                    return Err(StorageError::InstanceMismatch);
                }
            }
            Err(err) => return Err(err),
        }
        Ok(descriptor)
    }

    /// Load the immutable instance descriptor.
    pub async fn load(&self) -> Result<InstanceDescriptor, StorageError> {
        let object = self.storage.read(SYSTEM_INSTANCE_KEY).await?;
        decode_model(ObjectKind::InstanceDescriptor, &object.data)
    }

    /// Load the initial system head.
    pub async fn load_system_head(&self) -> Result<SystemHead, StorageError> {
        let object = self.storage.read(SYSTEM_HEAD_KEY).await?;
        decode_model(ObjectKind::SystemHead, &object.data)
    }

    /// Alias for [`InstanceStore::load_system_head`].
    pub async fn system_head(&self) -> Result<SystemHead, StorageError> {
        self.load_system_head().await
    }

    /// Load the system head together with its version token.
    pub async fn load_system_head_versioned(
        &self,
    ) -> Result<VersionedObject<SystemHead>, StorageError> {
        let object = self.storage.read(SYSTEM_HEAD_KEY).await?;
        Ok(VersionedObject {
            value: decode_model(ObjectKind::SystemHead, &object.data)?,
            etag: object.etag,
        })
    }
}
