/// Immutable installation descriptor key.
pub const SYSTEM_INSTANCE_KEY: &str = "_system/instance";
/// Mutable system metadata head key.
pub const SYSTEM_HEAD_KEY: &str = "_system/head";
/// Global lease key.
pub const SYSTEM_LEASE_KEY: &str = "_system/lease/current";

/// Return an instance-level snapshot graph key.
#[must_use]
pub fn instance_snapshot_key(snapshot_id: &str) -> String {
    format!("_system/snapshots/{snapshot_id}")
}

/// Return an immutable system-catalog WAL batch key.
#[must_use]
pub fn system_wal_key(fencing_epoch: u64, sequence: u64) -> String {
    format!("_system/wal/{fencing_epoch:020}/{sequence:020}")
}

/// Return an immutable system-catalog manifest key.
#[must_use]
pub fn system_manifest_key(manifest_id: &str) -> String {
    format!("_system/manifests/{manifest_id}")
}

/// Return an immutable system-catalog checkpoint object key.
#[must_use]
pub fn system_sst_key(file_id: &str) -> String {
    format!("_system/sst/{file_id}")
}

/// Return the canonical database prefix.
#[must_use]
pub fn database_prefix(database_id: &str) -> String {
    format!("databases/{database_id}")
}

/// Return a database head key.
#[must_use]
pub fn database_head_key(database_id: &str) -> String {
    format!("databases/{database_id}/head")
}

/// Return an immutable WAL batch key.
#[must_use]
pub fn wal_key(database_id: &str, fencing_epoch: u64, sequence: u64) -> String {
    format!("databases/{database_id}/wal/{fencing_epoch:020}/{sequence:020}")
}

/// Return an immutable manifest key.
#[must_use]
pub fn manifest_key(database_id: &str, manifest_id: &str) -> String {
    format!("databases/{database_id}/manifests/{manifest_id}")
}

/// Return an immutable snapshot key.
#[must_use]
pub fn snapshot_key(database_id: &str, snapshot_id: &str) -> String {
    format!("databases/{database_id}/snapshots/{snapshot_id}")
}

/// Return an immutable SST object key.
#[must_use]
pub fn sst_key(database_id: &str, file_id: &str) -> String {
    format!("databases/{database_id}/sst/{file_id}")
}
