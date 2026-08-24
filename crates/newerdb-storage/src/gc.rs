use std::time::{Duration, SystemTime};

use serde::{Deserialize, Serialize};

use crate::{Storage, StorageError, snapshot::current_reachable_keys};

/// One unreachable immutable object considered by a garbage-collection pass.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GarbageObject {
    pub key: String,
    pub size_bytes: u64,
}

/// Auditable result of a mark, grace-period, re-mark, and sweep pass.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GarbageCollectionReport {
    pub candidates: Vec<GarbageObject>,
    pub deleted: Vec<GarbageObject>,
}

/// Conservative object-store garbage collector that never relies on local state.
#[derive(Clone, Debug)]
pub struct GarbageCollector {
    storage: Storage,
}

impl GarbageCollector {
    #[must_use]
    pub fn from_storage(storage: Storage) -> Self {
        Self { storage }
    }

    /// Delete immutable objects that are unreachable in two independent mark
    /// passes and older than `grace_period`. Objects without a trustworthy
    /// last-modified timestamp are retained.
    pub async fn collect(
        &self,
        grace_period: Duration,
    ) -> Result<GarbageCollectionReport, StorageError> {
        let first_mark = current_reachable_keys(&self.storage).await?;
        let mut candidates = Vec::new();
        for entry in self
            .storage
            .operator()
            .list_with("")
            .recursive(true)
            .await?
        {
            let key = entry.path().trim_end_matches('/');
            if key.is_empty() || !is_managed_immutable(key) || first_mark.contains(key) {
                continue;
            }
            let metadata = self.storage.operator().stat(key).await?;
            if !metadata.is_file() || !older_than_grace(&metadata, grace_period) {
                continue;
            }
            candidates.push(GarbageObject {
                key: key.to_owned(),
                size_bytes: metadata.content_length(),
            });
        }
        candidates.sort_by(|left, right| left.key.cmp(&right.key));

        let second_mark = current_reachable_keys(&self.storage).await?;
        let mut deleted = Vec::new();
        for candidate in &candidates {
            if second_mark.contains(&candidate.key) {
                continue;
            }
            self.storage.delete_object(&candidate.key).await?;
            deleted.push(candidate.clone());
        }
        Ok(GarbageCollectionReport {
            candidates,
            deleted,
        })
    }
}

fn older_than_grace(metadata: &opendal::Metadata, grace_period: Duration) -> bool {
    let Some(last_modified) = metadata.last_modified() else {
        return false;
    };
    let modified: SystemTime = last_modified.into();
    SystemTime::now()
        .duration_since(modified)
        .is_ok_and(|age| age >= grace_period)
}

fn is_managed_immutable(key: &str) -> bool {
    key.starts_with("_system/wal/")
        || key.starts_with("_system/manifests/")
        || key.starts_with("_system/sst/")
        || key.starts_with("_system/probes/")
        || (key.starts_with("databases/")
            && ["/wal/", "/manifests/", "/sst/", "/gc/"]
                .iter()
                .any(|segment| key.contains(segment)))
}
