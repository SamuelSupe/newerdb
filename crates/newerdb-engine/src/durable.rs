use std::{
    collections::{BTreeSet, HashMap, HashSet, hash_map::DefaultHasher},
    hash::{Hash, Hasher},
    sync::{
        Arc, Mutex as StdMutex, Weak,
        atomic::{AtomicU64, AtomicUsize, Ordering},
    },
};

use chrono::Utc;
use newerdb_storage::{
    CLOCK_SKEW_MS, DatabaseStore, IndexMutation, InstanceStore, LEASE_SAFETY_MS, LeaseStore,
    LeaseToken, Manifest, ManifestFile, ManifestIndexFile, ManifestIndexSummary, ObjectKind,
    RowMutation, Storage, SystemStore, WalBatch, WalPointer, WalTransaction, sst_key,
    system_sst_key,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::{
    sync::{Mutex, RwLock},
    task::JoinSet,
};
use uuid::Uuid;

use crate::{
    Catalog, ColumnDefinition, DatabaseRuntime, EngineError, EngineResult, EvalContext, Key,
    Mutation, Row,
};
use newerdb_sql::Expr;

const CATALOG_TABLE: &str = "__NEWERDB_CATALOG";
const CATALOG_KEY: &[u8] = b"catalog-v1";
const TARGET_SST_BLOCK_BYTES: usize = 512 * 1024;
const DEFAULT_SST_BLOCK_CACHE_BYTES: usize = 2 * 1024 * 1024 * 1024;
const SST_BLOCK_CACHE_SHARDS: usize = 64;
const L0_COMPACTION_TRIGGER_FILES: usize = 8;
const MAX_SST_LEVEL: u32 = 32;
const RECOVERY_STAT_CONCURRENCY: usize = 64;

pub(crate) type CheckpointEntry = (Key, Option<Row>);
type CheckpointEntryBlocks = Vec<Vec<CheckpointEntry>>;
type CheckpointSsts = (
    Vec<ManifestFile>,
    Vec<ManifestIndexSummary>,
    Vec<ManifestIndexFile>,
    HashMap<Uuid, HashSet<String>>,
);

#[derive(Debug, Clone, Serialize, Deserialize)]
struct SstIndexEntry {
    sequence: u64,
    key: Vec<u8>,
    row_key: Vec<u8>,
    present: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct SstIndexBlock {
    database_id: Uuid,
    table_id: Uuid,
    index_id: Uuid,
    sequence: u64,
    entries: Vec<SstIndexEntry>,
}

#[derive(Debug, Clone, Default)]
pub struct BootstrapIdentity {
    pub username: Option<String>,
    pub password: Option<String>,
}

pub(crate) struct CheckpointTable {
    pub table_id: Uuid,
    pub row_count: Option<u64>,
    pub full_rows: Option<Vec<(Key, Row)>>,
    pub compact: bool,
    pub compact_l0: bool,
    pub changes: Vec<CheckpointEntry>,
    pub indexes: Vec<CheckpointIndex>,
}

pub(crate) struct CheckpointIndex {
    pub index_id: Uuid,
    pub column_positions: Vec<usize>,
    pub table_name: String,
    pub columns: Vec<ColumnDefinition>,
    pub key_expressions: Vec<Expr>,
    pub predicate: Option<Expr>,
}

pub(crate) struct PreparedCheckpoint {
    database_id: Uuid,
    store: DatabaseStore,
    manifest: Manifest,
    table_ids: Vec<Uuid>,
    loaded_files: HashMap<Uuid, HashSet<String>>,
}

#[derive(Debug)]
pub(crate) struct DurableState {
    storage: Storage,
    leases: LeaseStore,
    system: SystemStore,
    lease: RwLock<Option<LeaseToken>>,
    lease_operation: RwLock<()>,
    databases: RwLock<HashMap<Uuid, DatabaseStore>>,
    lazy_tables: RwLock<HashMap<(Uuid, Uuid), LazyTable>>,
    checkpoint_loads: StdMutex<HashMap<Uuid, Arc<AtomicUsize>>>,
    block_cache: SstBlockCache,
    block_loads: StdMutex<HashMap<String, Weak<Mutex<()>>>>,
    wal_tail_bytes: AtomicU64,
}

#[derive(Debug)]
pub(crate) struct CheckpointLoadGuard {
    active: Arc<AtomicUsize>,
}

impl Drop for CheckpointLoadGuard {
    fn drop(&mut self) {
        let previous = self.active.fetch_sub(1, Ordering::AcqRel);
        debug_assert!(previous > 0, "checkpoint load guard underflow");
    }
}

#[derive(Debug, Clone)]
struct LazyTable {
    sequence: u64,
    files: Vec<ManifestFile>,
    loaded_files: std::collections::HashSet<String>,
    index_summaries: HashMap<Uuid, HashMap<String, ManifestIndexSummary>>,
    index_files: HashMap<Uuid, Vec<ManifestIndexFile>>,
}

fn l0_compaction_target_level(table: &LazyTable) -> Option<u32> {
    (2..=MAX_SST_LEVEL).find(|level| {
        !table.files.iter().any(|file| file.level == *level)
            && !table
                .index_files
                .values()
                .flatten()
                .any(|file| file.level == *level)
    })
}

fn l0_compaction_source_level(level: u32, target_level: u32) -> bool {
    level == 0 || (level >= 2 && level < target_level)
}

fn retained_after_l0_compaction(level: u32, target_level: u32) -> bool {
    level == 1 || level > target_level
}

fn merge_latest_index_entry(
    entries: &mut std::collections::BTreeMap<(Vec<u8>, Vec<u8>), SstIndexEntry>,
    entry: SstIndexEntry,
) -> EngineResult<()> {
    let key = (entry.key.clone(), entry.row_key.clone());
    match entries.get(&key) {
        Some(existing) if existing.sequence > entry.sequence => Ok(()),
        Some(existing)
            if existing.sequence == entry.sequence && existing.present != entry.present =>
        {
            Err(EngineError::new(
                "XX001",
                "conflicting index SST entries share a key and sequence",
            ))
        }
        _ => {
            entries.insert(key, entry);
            Ok(())
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct SstTableBlock {
    database_id: Uuid,
    table_id: Uuid,
    sequence: u64,
    #[serde(default)]
    bloom_filter: Vec<u8>,
    #[serde(default)]
    bloom_hashes: u8,
    rows: Vec<(Key, Row)>,
    #[serde(default)]
    tombstones: Vec<Key>,
}

#[derive(Debug, Serialize, Deserialize)]
struct SystemCatalogCheckpoint {
    sequence: u64,
    catalog: Catalog,
}

pub(crate) struct LoadedCheckpointBlock {
    pub sequence: u64,
    pub rows: Vec<(Key, Row)>,
    pub tombstones: Vec<Key>,
}

#[derive(Debug)]
struct CachedSstBlock {
    block: Arc<SstTableBlock>,
    checksum: String,
    bytes: usize,
    last_access: u64,
}

#[derive(Debug)]
struct SstBlockCacheShard {
    max_bytes: usize,
    current_bytes: usize,
    access_clock: u64,
    entries: HashMap<String, CachedSstBlock>,
}

impl SstBlockCacheShard {
    fn new(max_bytes: usize) -> Self {
        Self {
            max_bytes,
            current_bytes: 0,
            access_clock: 0,
            entries: HashMap::new(),
        }
    }

    fn get(&mut self, key: &str, checksum: &str) -> Option<Arc<SstTableBlock>> {
        let entry = self.entries.get_mut(key)?;
        if entry.checksum != checksum {
            return None;
        }
        self.access_clock = self.access_clock.saturating_add(1);
        entry.last_access = self.access_clock;
        Some(entry.block.clone())
    }

    fn insert(&mut self, key: String, checksum: String, block: Arc<SstTableBlock>, bytes: usize) {
        if bytes > self.max_bytes {
            return;
        }
        if let Some(previous) = self.entries.remove(&key) {
            self.current_bytes = self.current_bytes.saturating_sub(previous.bytes);
        }
        while self.current_bytes.saturating_add(bytes) > self.max_bytes {
            let Some(oldest) = self
                .entries
                .iter()
                .min_by_key(|(_, entry)| entry.last_access)
                .map(|(key, _)| key.clone())
            else {
                break;
            };
            if let Some(removed) = self.entries.remove(&oldest) {
                self.current_bytes = self.current_bytes.saturating_sub(removed.bytes);
            }
        }
        self.access_clock = self.access_clock.saturating_add(1);
        self.current_bytes = self.current_bytes.saturating_add(bytes);
        self.entries.insert(
            key,
            CachedSstBlock {
                block,
                checksum,
                bytes,
                last_access: self.access_clock,
            },
        );
    }

    fn usage(&self) -> (usize, usize) {
        (self.current_bytes, self.max_bytes)
    }
}

#[derive(Debug)]
struct SstBlockCache {
    max_bytes: usize,
    shards: Vec<Mutex<SstBlockCacheShard>>,
}

impl SstBlockCache {
    fn new(max_bytes: usize) -> Self {
        let bytes_per_shard = max_bytes / SST_BLOCK_CACHE_SHARDS;
        let remainder = max_bytes % SST_BLOCK_CACHE_SHARDS;
        let shards = (0..SST_BLOCK_CACHE_SHARDS)
            .map(|index| {
                let shard_bytes = bytes_per_shard + usize::from(index < remainder);
                Mutex::new(SstBlockCacheShard::new(shard_bytes))
            })
            .collect();
        Self { max_bytes, shards }
    }

    fn shard(&self, key: &str) -> &Mutex<SstBlockCacheShard> {
        let mut hasher = DefaultHasher::new();
        key.hash(&mut hasher);
        let index = usize::try_from(hasher.finish()).unwrap_or(usize::MAX) % self.shards.len();
        &self.shards[index]
    }

    async fn get(&self, key: &str, checksum: &str) -> Option<Arc<SstTableBlock>> {
        self.shard(key).lock().await.get(key, checksum)
    }

    async fn insert(&self, key: String, checksum: String, block: Arc<SstTableBlock>, bytes: usize) {
        self.shard(&key)
            .lock()
            .await
            .insert(key, checksum, block, bytes);
    }

    async fn usage(&self) -> (usize, usize) {
        let mut current_bytes = 0_usize;
        for shard in &self.shards {
            let (shard_bytes, _) = shard.lock().await.usage();
            current_bytes = current_bytes.saturating_add(shard_bytes);
        }
        (current_bytes, self.max_bytes)
    }
}

pub(crate) struct DurableRecovery {
    pub state: Arc<DurableState>,
    pub catalog: Catalog,
    pub runtimes: HashMap<Uuid, DatabaseRuntime>,
}

impl DurableState {
    pub async fn recover(
        storage: Storage,
        node_id: &str,
        bootstrap: BootstrapIdentity,
    ) -> EngineResult<DurableRecovery> {
        Self::recover_at(storage, node_id, bootstrap, now_ms()).await
    }

    pub async fn recover_at(
        storage: Storage,
        node_id: &str,
        bootstrap: BootstrapIdentity,
        recovery_time_ms: i64,
    ) -> EngineResult<DurableRecovery> {
        storage
            .verify_runtime_semantics()
            .await
            .map_err(storage_error)?;
        InstanceStore::from_storage(storage.clone())
            .load()
            .await
            .map_err(storage_error)?;

        let leases = LeaseStore::from_storage(storage.clone());
        let lease = leases
            .acquire(node_id, recovery_time_ms)
            .await
            .map_err(storage_error)?;
        let system = SystemStore::from_storage(storage.clone());
        system
            .fence_head(&lease, recovery_time_ms)
            .await
            .map_err(storage_error)?;
        let recovery = system.recover().await.map_err(storage_error)?;

        let checkpoint_catalog =
            recover_catalog_checkpoint(&storage, recovery.manifest.as_ref()).await?;
        let mut catalog = recover_catalog(checkpoint_catalog, &recovery.transactions)?;
        let mut must_persist_catalog = false;
        if catalog.is_none() {
            if recovery.head.sequence != 0 {
                return Err(EngineError::new(
                    "XX001",
                    "system head has committed state but no recoverable catalog",
                ));
            }
            let mut initial = Catalog::default();
            initial.create_database("NEWERDB")?;
            if let (Some(username), Some(password)) = (bootstrap.username, bootstrap.password) {
                let password_hash = crate::hash_password(&password)?;
                initial.create_user(&username, password_hash)?;
                initial.grant_instance_admin(&username)?;
            }
            catalog = Some(initial);
            must_persist_catalog = true;
        }
        let catalog = catalog.expect("catalog was initialized");

        let state = Arc::new(Self {
            storage,
            leases,
            system,
            lease: RwLock::new(Some(lease)),
            lease_operation: RwLock::new(()),
            databases: RwLock::new(HashMap::new()),
            lazy_tables: RwLock::new(HashMap::new()),
            checkpoint_loads: StdMutex::new(HashMap::new()),
            block_cache: SstBlockCache::new(DEFAULT_SST_BLOCK_CACHE_BYTES),
            block_loads: StdMutex::new(HashMap::new()),
            wal_tail_bytes: AtomicU64::new(0),
        });

        let mut runtimes = HashMap::new();
        for database in catalog.databases.values() {
            let store = if must_persist_catalog {
                state.prepare_database(database.id).await?
            } else {
                state.open_existing_database(database.id).await?
            };
            let recovered = store.recover().await.map_err(storage_error)?;
            let mut runtime = DatabaseRuntime::default();
            if let Some(manifest) = &recovered.manifest {
                restore_manifest(&state, database.id, manifest, &mut runtime).await?;
            }
            for batch in recovered.batches {
                state.add_wal_tail_bytes(estimated_wal_bytes(&batch));
                let mutations = decode_batch_mutations(&batch)?;
                if recovered.manifest.is_some() {
                    let table_ids = mutations
                        .iter()
                        .map(Mutation::table_id)
                        .collect::<HashSet<_>>();
                    runtime.invalidate_row_counts(&table_ids);
                }
                runtime.apply(batch.sequence, &mutations)?;
            }
            runtimes.insert(database.id, runtime);
        }

        if must_persist_catalog {
            state.commit_catalog(&catalog).await?;
        }

        Ok(DurableRecovery {
            state,
            catalog,
            runtimes,
        })
    }

    pub async fn prepare_database(&self, database_id: Uuid) -> EngineResult<DatabaseStore> {
        if let Some(store) = self.databases.read().await.get(&database_id).cloned() {
            return Ok(store);
        }
        let _lease_operation = self.lease_operation.read().await;
        let lease = self.write_lease().await?;
        let store = DatabaseStore::from_storage(self.storage.clone(), database_id.to_string())
            .map_err(storage_error)?;
        store
            .create(lease.fencing_epoch())
            .await
            .map_err(storage_error)?;
        store
            .fence_head(&lease, now_ms())
            .await
            .map_err(storage_error)?;
        self.databases
            .write()
            .await
            .insert(database_id, store.clone());
        Ok(store)
    }

    async fn open_existing_database(&self, database_id: Uuid) -> EngineResult<DatabaseStore> {
        let _lease_operation = self.lease_operation.read().await;
        let lease = self.write_lease().await?;
        let store = DatabaseStore::from_storage(self.storage.clone(), database_id.to_string())
            .map_err(storage_error)?;
        store.load_head().await.map_err(storage_error)?;
        store
            .fence_head(&lease, now_ms())
            .await
            .map_err(storage_error)?;
        self.databases
            .write()
            .await
            .insert(database_id, store.clone());
        Ok(store)
    }

    pub async fn commit_catalog(&self, catalog: &Catalog) -> EngineResult<u64> {
        let _lease_operation = self.lease_operation.read().await;
        let lease = self.write_lease().await?;
        let head = self.system.head().await.map_err(storage_error)?;
        let transaction = WalTransaction {
            transaction_id: Uuid::now_v7().to_string(),
            row_mutations: vec![RowMutation::Put {
                table: CATALOG_TABLE.to_owned(),
                key: CATALOG_KEY.to_vec(),
                value: serde_json::to_vec(catalog).map_err(|error| {
                    EngineError::new("XX001", format!("encode catalog WAL: {error}"))
                })?,
            }],
            index_mutations: Vec::new(),
            committed_at_ms: now_ms(),
        };
        let batch = WalBatch::new(
            "_system",
            lease.fencing_epoch(),
            head.sequence
                .checked_add(1)
                .ok_or_else(|| EngineError::new("XX001", "catalog sequence overflow"))?,
            head.wal,
            vec![transaction],
        );
        let result = match self.system.commit(&lease, batch).await {
            Ok(result) => result,
            Err(error) => {
                self.clear_lease_on_fencing_error(&error).await;
                return Err(storage_error(error));
            }
        };
        Ok(result.head.sequence)
    }

    pub async fn checkpoint_catalog(&self, catalog: &Catalog) -> EngineResult<()> {
        let lease = self.write_lease().await?;
        let head = self.system.head().await.map_err(storage_error)?;
        if head
            .manifest
            .as_ref()
            .is_some_and(|manifest| manifest.wal_sequence == head.sequence)
        {
            return Ok(());
        }
        let file_id = Uuid::now_v7().to_string();
        let path = system_sst_key(&file_id);
        let payload = serde_json::to_vec(&SystemCatalogCheckpoint {
            sequence: head.sequence,
            catalog: catalog.clone(),
        })
        .map_err(|error| EngineError::new("XX001", format!("encode catalog SST: {error}")))?;
        let object = self
            .storage
            .put_immutable(&path, ObjectKind::Sst, &payload)
            .await
            .map_err(storage_error)?;
        let generation = head.manifest.as_ref().map_or(Ok(1), |pointer| {
            pointer
                .generation
                .checked_add(1)
                .ok_or_else(|| EngineError::new("XX001", "catalog manifest generation overflow"))
        })?;
        let mut manifest = Manifest::new(
            "_system",
            Uuid::now_v7().to_string(),
            generation,
            head.sequence,
            lease.fencing_epoch(),
        );
        manifest.base_wal = head.wal;
        manifest.files.push(ManifestFile {
            file_id,
            table_id: CATALOG_TABLE.to_owned(),
            key: path,
            level: 1,
            min_key: None,
            max_key: None,
            bloom_filter: Vec::new(),
            bloom_hashes: 0,
            row_count: 1,
            size_bytes: u64::try_from(object.data.len())
                .map_err(|_| EngineError::new("XX001", "catalog SST size overflow"))?,
            checksum: sha256_hex(&object.data),
        });
        self.system
            .put_manifest(manifest.clone())
            .await
            .map_err(storage_error)?;

        let _lease_operation = self.lease_operation.read().await;
        let current_lease = self.write_lease().await?;
        if current_lease.fencing_epoch() != lease.fencing_epoch() {
            return Err(fenced_error());
        }
        match self
            .system
            .activate_manifest(&current_lease, &manifest, now_ms())
            .await
        {
            Ok(_) => Ok(()),
            Err(error) => {
                self.clear_lease_on_fencing_error(&error).await;
                Err(storage_error(error))
            }
        }
    }

    pub async fn commit_database_transactions(
        &self,
        database_id: Uuid,
        transactions: Vec<WalTransaction>,
    ) -> EngineResult<u64> {
        if transactions.is_empty() {
            return Err(EngineError::new(
                "XX001",
                "durable commit batch must contain at least one transaction",
            ));
        }
        let _lease_operation = self.lease_operation.read().await;
        let lease = self.write_lease().await?;
        let store = self
            .databases
            .read()
            .await
            .get(&database_id)
            .cloned()
            .ok_or_else(|| EngineError::new("3D000", "database store is not available"))?;
        let result = match store.commit_transactions(&lease, transactions).await {
            Ok(result) => result,
            Err(error) => {
                self.clear_lease_on_fencing_error(&error).await;
                return Err(storage_error(error));
            }
        };
        self.add_wal_tail_bytes(result.wal_size_bytes);
        Ok(result.head.sequence)
    }

    pub async fn checkpoint_base_sequence(&self, database_id: Uuid) -> EngineResult<u64> {
        let store = self
            .databases
            .read()
            .await
            .get(&database_id)
            .cloned()
            .ok_or_else(|| EngineError::new("3D000", "database store is not available"))?;
        Ok(store
            .head()
            .await
            .map_err(storage_error)?
            .manifest
            .map_or(0, |manifest| manifest.wal_sequence))
    }

    pub async fn checkpoint_full_table_ids(
        &self,
        database_id: Uuid,
        tables: &[(Uuid, Vec<Uuid>)],
    ) -> HashSet<Uuid> {
        let lazy_tables = self.lazy_tables.read().await;
        tables
            .iter()
            .filter_map(|(table_id, indexes)| {
                let Some(table) = lazy_tables.get(&(database_id, *table_id)) else {
                    return Some(*table_id);
                };
                if indexes
                    .iter()
                    .any(|index_id| !table.index_files.contains_key(index_id))
                {
                    return Some(*table_id);
                }
                let l0_files = table.files.iter().filter(|file| file.level == 0).count();
                (table.files.is_empty()
                    || table.files.iter().all(|file| file.level == 0)
                    || (l0_files >= L0_COMPACTION_TRIGGER_FILES
                        && l0_compaction_target_level(table).is_none()))
                .then_some(*table_id)
            })
            .collect()
    }

    pub async fn checkpoint_l0_compaction_table_ids(
        &self,
        database_id: Uuid,
        tables: &[(Uuid, Vec<Uuid>)],
    ) -> HashSet<Uuid> {
        let lazy_tables = self.lazy_tables.read().await;
        tables
            .iter()
            .filter_map(|(table_id, indexes)| {
                let table = lazy_tables.get(&(database_id, *table_id))?;
                (indexes
                    .iter()
                    .all(|index_id| table.index_files.contains_key(index_id))
                    && table.files.iter().any(|file| file.level > 0)
                    && l0_compaction_target_level(table).is_some()
                    && table.files.iter().filter(|file| file.level == 0).count()
                        >= L0_COMPACTION_TRIGGER_FILES)
                    .then_some(*table_id)
            })
            .collect()
    }

    pub async fn checkpoint_runtime_full_table_ids(
        &self,
        database_id: Uuid,
        full_table_ids: &HashSet<Uuid>,
    ) -> HashSet<Uuid> {
        let lazy_tables = self.lazy_tables.read().await;
        full_table_ids
            .iter()
            .filter(|table_id| !lazy_tables.contains_key(&(database_id, **table_id)))
            .copied()
            .collect()
    }

    #[allow(clippy::too_many_lines)]
    async fn write_checkpoint_ssts(
        &self,
        database_id: Uuid,
        sequence: u64,
        tables: Vec<CheckpointTable>,
        index_changes: &[(u64, IndexMutation)],
    ) -> EngineResult<CheckpointSsts> {
        let mut previous = self
            .lazy_tables
            .read()
            .await
            .iter()
            .filter_map(|((database, table), lazy)| {
                (*database == database_id).then_some((*table, lazy.clone()))
            })
            .collect::<HashMap<_, _>>();
        let mut files = Vec::new();
        let mut index_summaries = Vec::new();
        let mut index_files = Vec::new();
        let mut loaded_files = HashMap::new();
        for CheckpointTable {
            table_id,
            row_count: _,
            full_rows,
            compact,
            compact_l0,
            changes,
            indexes,
        } in tables
        {
            let (table_files, table_summaries, mut table_loaded) = if let Some(rows) = full_rows {
                index_files.extend(
                    self.write_full_index_ssts(database_id, table_id, sequence, 1, &rows, &indexes)
                        .await?,
                );
                let (files, summaries) = self
                    .write_sst_entries(
                        database_id,
                        table_id,
                        sequence,
                        1,
                        rows.into_iter()
                            .map(|(key, row)| (key, Some(row)))
                            .collect(),
                        &indexes,
                    )
                    .await?;
                let loaded = files.iter().map(|file| file.key.clone()).collect();
                (files, summaries, loaded)
            } else if compact {
                let previous = previous.remove(&table_id).ok_or_else(|| {
                    EngineError::new("XX001", "compaction is missing its previous table manifest")
                })?;
                let rows = self
                    .merge_checkpoint_rows(
                        database_id,
                        table_id,
                        sequence,
                        previous.sequence,
                        previous.files.clone(),
                        changes,
                    )
                    .await?
                    .into_iter()
                    .filter_map(|(key, row)| row.map(|row| (key, row)))
                    .collect::<Vec<_>>();
                index_files.extend(
                    self.write_full_index_ssts(database_id, table_id, sequence, 1, &rows, &indexes)
                        .await?,
                );
                let (files, summaries) = self
                    .write_sst_entries(
                        database_id,
                        table_id,
                        sequence,
                        1,
                        rows.into_iter()
                            .map(|(key, row)| (key, Some(row)))
                            .collect(),
                        &indexes,
                    )
                    .await?;
                (files, summaries, HashSet::new())
            } else if compact_l0 {
                let previous = previous.remove(&table_id).ok_or_else(|| {
                    EngineError::new(
                        "XX001",
                        "L0 compaction is missing its previous table manifest",
                    )
                })?;
                let compacted_l0_level =
                    l0_compaction_target_level(&previous).ok_or_else(|| {
                        EngineError::new("XX001", "L0 compaction has no available target level")
                    })?;
                let compacted_changes = self
                    .merge_checkpoint_rows(
                        database_id,
                        table_id,
                        sequence,
                        previous.sequence,
                        previous
                            .files
                            .iter()
                            .filter(|file| {
                                l0_compaction_source_level(file.level, compacted_l0_level)
                            })
                            .cloned()
                            .collect(),
                        changes,
                    )
                    .await?;
                let active_indexes = indexes
                    .iter()
                    .map(|index| index.index_id)
                    .collect::<HashSet<_>>();
                let retained_row_keys = previous
                    .files
                    .iter()
                    .filter(|file| retained_after_l0_compaction(file.level, compacted_l0_level))
                    .map(|file| file.key.clone())
                    .collect::<HashSet<_>>();
                let compacted_index_files = self
                    .write_compacted_l0_index_ssts(
                        database_id,
                        table_id,
                        sequence,
                        &previous,
                        index_changes,
                        &indexes,
                    )
                    .await?;
                files.extend(
                    previous
                        .files
                        .iter()
                        .filter(|file| retained_after_l0_compaction(file.level, compacted_l0_level))
                        .cloned(),
                );
                index_summaries.extend(
                    previous
                        .index_summaries
                        .into_values()
                        .flat_map(HashMap::into_values)
                        .filter(|summary| retained_row_keys.contains(&summary.file_key)),
                );
                index_files.extend(
                    previous
                        .index_files
                        .iter()
                        .filter(|(index_id, _)| active_indexes.contains(index_id))
                        .flat_map(|(_, files)| files.iter())
                        .filter(|file| retained_after_l0_compaction(file.level, compacted_l0_level))
                        .cloned(),
                );
                index_files.extend(compacted_index_files);
                let (files, summaries) = self
                    .write_sst_entries(
                        database_id,
                        table_id,
                        sequence,
                        compacted_l0_level,
                        compacted_changes,
                        &indexes,
                    )
                    .await?;
                let mut loaded = previous.loaded_files;
                loaded.retain(|key| retained_row_keys.contains(key));
                loaded.extend(files.iter().map(|file| file.key.clone()));
                (files, summaries, loaded)
            } else {
                let previous = previous.remove(&table_id).ok_or_else(|| {
                    EngineError::new(
                        "XX001",
                        "incremental checkpoint is missing its previous table manifest",
                    )
                })?;
                let mut loaded = previous.loaded_files;
                files.extend(previous.files);
                let active_indexes = indexes
                    .iter()
                    .map(|index| index.index_id)
                    .collect::<HashSet<_>>();
                index_files.extend(
                    previous
                        .index_files
                        .into_iter()
                        .filter(|(index_id, _)| active_indexes.contains(index_id))
                        .flat_map(|(_, files)| files),
                );
                index_summaries.extend(
                    previous
                        .index_summaries
                        .into_values()
                        .flat_map(HashMap::into_values),
                );
                let (files, summaries) = self
                    .write_sst_entries(database_id, table_id, sequence, 0, changes, &indexes)
                    .await?;
                index_files.extend(
                    self.write_incremental_index_ssts(
                        database_id,
                        table_id,
                        sequence,
                        index_changes,
                        &indexes,
                    )
                    .await?,
                );
                loaded.extend(files.iter().map(|file| file.key.clone()));
                (files, summaries, loaded)
            };
            loaded_files
                .entry(table_id)
                .or_insert_with(HashSet::new)
                .extend(table_loaded.drain());
            files.extend(table_files);
            index_summaries.extend(table_summaries);
        }
        Ok((files, index_summaries, index_files, loaded_files))
    }

    async fn merge_checkpoint_rows(
        &self,
        database_id: Uuid,
        table_id: Uuid,
        sequence: u64,
        previous_sequence: u64,
        files: Vec<ManifestFile>,
        changes: Vec<CheckpointEntry>,
    ) -> EngineResult<Vec<CheckpointEntry>> {
        let mut rows = std::collections::BTreeMap::<Key, (u64, Option<Row>)>::new();
        for file in &files {
            let block = self
                .read_sst_file_uncached(database_id, table_id, previous_sequence, file)
                .await?;
            for (key, row) in &block.rows {
                let current = rows.entry(key.clone()).or_insert((0, None));
                if block.sequence >= current.0 {
                    *current = (block.sequence, Some(row.clone()));
                }
            }
            for key in &block.tombstones {
                let current = rows.entry(key.clone()).or_insert((0, None));
                if block.sequence >= current.0 {
                    *current = (block.sequence, None);
                }
            }
        }
        for (key, row) in changes {
            rows.insert(key, (sequence, row));
        }
        Ok(rows.into_iter().map(|(key, (_, row))| (key, row)).collect())
    }

    async fn write_full_index_ssts(
        &self,
        database_id: Uuid,
        table_id: Uuid,
        sequence: u64,
        level: u32,
        rows: &[(Key, Row)],
        indexes: &[CheckpointIndex],
    ) -> EngineResult<Vec<ManifestIndexFile>> {
        let mut files = Vec::new();
        for index in indexes {
            let entries = rows
                .iter()
                .map(|(row_key, row)| {
                    Ok(
                        encode_checkpoint_index_key(row, index)?.map(|key| SstIndexEntry {
                            sequence,
                            key,
                            row_key: row_key.0.clone(),
                            present: true,
                        }),
                    )
                })
                .collect::<EngineResult<Vec<_>>>()?
                .into_iter()
                .flatten()
                .collect();
            files.extend(
                self.write_index_sst_entries(
                    database_id,
                    table_id,
                    index.index_id,
                    sequence,
                    level,
                    entries,
                )
                .await?,
            );
        }
        Ok(files)
    }

    async fn write_incremental_index_ssts(
        &self,
        database_id: Uuid,
        table_id: Uuid,
        sequence: u64,
        changes: &[(u64, IndexMutation)],
        indexes: &[CheckpointIndex],
    ) -> EngineResult<Vec<ManifestIndexFile>> {
        let mut files = Vec::new();
        for index in indexes {
            let index_id = index.index_id.to_string();
            let mut latest = std::collections::BTreeMap::new();
            for (mutation_sequence, mutation) in changes {
                let (candidate, key, row_key, present) = match mutation {
                    IndexMutation::Put {
                        index,
                        key,
                        row_key,
                    } => (index, key, row_key, true),
                    IndexMutation::Delete {
                        index,
                        key,
                        row_key,
                    } => (index, key, row_key, false),
                };
                if candidate == &index_id {
                    latest.insert(
                        (key.clone(), row_key.clone()),
                        SstIndexEntry {
                            sequence: *mutation_sequence,
                            key: key.clone(),
                            row_key: row_key.clone(),
                            present,
                        },
                    );
                }
            }
            if !latest.is_empty() {
                files.extend(
                    self.write_index_sst_entries(
                        database_id,
                        table_id,
                        index.index_id,
                        sequence,
                        0,
                        latest.into_values().collect(),
                    )
                    .await?,
                );
            }
        }
        Ok(files)
    }

    async fn write_compacted_l0_index_ssts(
        &self,
        database_id: Uuid,
        table_id: Uuid,
        sequence: u64,
        previous: &LazyTable,
        changes: &[(u64, IndexMutation)],
        indexes: &[CheckpointIndex],
    ) -> EngineResult<Vec<ManifestIndexFile>> {
        let compacted_level = l0_compaction_target_level(previous).ok_or_else(|| {
            EngineError::new("XX001", "index L0 compaction has no available target level")
        })?;
        let mut files = Vec::new();
        for index in indexes {
            let mut latest = std::collections::BTreeMap::new();
            if let Some(previous_files) = previous.index_files.get(&index.index_id) {
                for file in previous_files
                    .iter()
                    .filter(|file| l0_compaction_source_level(file.level, compacted_level))
                {
                    let block = self
                        .read_index_sst_file(
                            database_id,
                            table_id,
                            index.index_id,
                            previous.sequence,
                            file,
                        )
                        .await?;
                    for entry in &block.entries {
                        merge_latest_index_entry(&mut latest, entry.clone())?;
                    }
                }
            }
            let index_id = index.index_id.to_string();
            for (mutation_sequence, mutation) in changes {
                let (candidate, key, row_key, present) = match mutation {
                    IndexMutation::Put {
                        index,
                        key,
                        row_key,
                    } => (index, key, row_key, true),
                    IndexMutation::Delete {
                        index,
                        key,
                        row_key,
                    } => (index, key, row_key, false),
                };
                if candidate == &index_id {
                    merge_latest_index_entry(
                        &mut latest,
                        SstIndexEntry {
                            sequence: *mutation_sequence,
                            key: key.clone(),
                            row_key: row_key.clone(),
                            present,
                        },
                    )?;
                }
            }
            if !latest.is_empty() {
                files.extend(
                    self.write_index_sst_entries(
                        database_id,
                        table_id,
                        index.index_id,
                        sequence,
                        compacted_level,
                        latest.into_values().collect(),
                    )
                    .await?,
                );
            }
        }
        Ok(files)
    }

    async fn write_sst_entries(
        &self,
        database_id: Uuid,
        table_id: Uuid,
        sequence: u64,
        level: u32,
        mut entries: Vec<CheckpointEntry>,
        indexes: &[CheckpointIndex],
    ) -> EngineResult<(Vec<ManifestFile>, Vec<ManifestIndexSummary>)> {
        let mut files = Vec::new();
        let mut index_summaries = Vec::new();
        entries.sort_unstable_by(|left, right| left.0.cmp(&right.0));
        let mut blocks = split_sst_entries(entries)?;
        if level > 0 && blocks.is_empty() {
            blocks.push(Vec::new());
        }
        for entries in blocks {
            let file_id = Uuid::now_v7().to_string();
            let path = sst_key(&database_id.to_string(), &file_id);
            let row_count = u64::try_from(entries.len())
                .map_err(|_| EngineError::new("XX001", "SST row count overflow"))?;
            let min_key = entries.iter().map(|(key, _)| key.0.clone()).min();
            let max_key = entries.iter().map(|(key, _)| key.0.clone()).max();
            let bloom_hashes = 7;
            let bloom_filter = build_bloom_filter(
                entries.iter().map(|(key, _)| key.0.as_slice()),
                bloom_hashes,
            );
            let (rows, tombstones): (Vec<_>, Vec<_>) =
                entries
                    .into_iter()
                    .fold((Vec::new(), Vec::new()), |mut output, (key, row)| {
                        match row {
                            Some(row) => output.0.push((key, row)),
                            None => output.1.push(key),
                        }
                        output
                    });
            index_summaries.extend(build_manifest_index_summaries(
                table_id, &path, &rows, indexes,
            )?);
            let payload = serde_json::to_vec(&SstTableBlock {
                database_id,
                table_id,
                sequence,
                bloom_filter: bloom_filter.clone(),
                bloom_hashes,
                rows,
                tombstones,
            })
            .map_err(|error| EngineError::new("XX001", format!("encode SST: {error}")))?;
            let object = self
                .storage
                .put_immutable(&path, ObjectKind::Sst, &payload)
                .await
                .map_err(storage_error)?;
            files.push(ManifestFile {
                file_id,
                table_id: table_id.to_string(),
                key: path,
                level,
                min_key,
                max_key,
                bloom_filter: if level == 1 { Vec::new() } else { bloom_filter },
                bloom_hashes: if level == 1 { 0 } else { bloom_hashes },
                row_count,
                size_bytes: u64::try_from(object.data.len())
                    .map_err(|_| EngineError::new("XX001", "SST size overflow"))?,
                checksum: sha256_hex(&object.data),
            });
        }
        Ok((files, index_summaries))
    }

    async fn write_index_sst_entries(
        &self,
        database_id: Uuid,
        table_id: Uuid,
        index_id: Uuid,
        sequence: u64,
        level: u32,
        entries: Vec<SstIndexEntry>,
    ) -> EngineResult<Vec<ManifestIndexFile>> {
        let mut blocks = split_index_entries(entries)?;
        if level > 0 && blocks.is_empty() {
            blocks.push(Vec::new());
        }
        let mut files = Vec::new();
        for entries in blocks {
            let file_id = Uuid::now_v7().to_string();
            let path = sst_key(&database_id.to_string(), &file_id);
            let min_key = entries.iter().map(|entry| entry.key.clone()).min();
            let max_key = entries.iter().map(|entry| entry.key.clone()).max();
            let bloom_hashes = 7;
            let bloom_filter = build_bloom_filter(
                entries.iter().map(|entry| entry.key.as_slice()),
                bloom_hashes,
            );
            let entry_count = u64::try_from(entries.len())
                .map_err(|_| EngineError::new("XX001", "index SST entry count overflow"))?;
            let payload = serde_json::to_vec(&SstIndexBlock {
                database_id,
                table_id,
                index_id,
                sequence,
                entries,
            })
            .map_err(|error| EngineError::new("XX001", format!("encode index SST: {error}")))?;
            let object = self
                .storage
                .put_immutable(&path, ObjectKind::Sst, &payload)
                .await
                .map_err(storage_error)?;
            files.push(ManifestIndexFile {
                file_id,
                table_id: table_id.to_string(),
                index_id: index_id.to_string(),
                key: path,
                level,
                min_key,
                max_key,
                bloom_filter,
                bloom_hashes,
                entry_count,
                size_bytes: u64::try_from(object.data.len())
                    .map_err(|_| EngineError::new("XX001", "index SST size overflow"))?,
                checksum: sha256_hex(&object.data),
            });
        }
        Ok(files)
    }

    pub async fn prepare_checkpoint_database(
        &self,
        database_id: Uuid,
        sequence: u64,
        tables: Vec<CheckpointTable>,
    ) -> EngineResult<PreparedCheckpoint> {
        let lease = self.write_lease().await?;
        let store = self
            .databases
            .read()
            .await
            .get(&database_id)
            .cloned()
            .ok_or_else(|| EngineError::new("3D000", "database store is not available"))?;
        let recovered = store.recover().await.map_err(storage_error)?;
        let head = recovered.head;
        if head.sequence < sequence {
            return Err(EngineError::new(
                "XX001",
                "database storage is behind the checkpoint runtime sequence",
            ));
        }
        let generation = head.manifest.as_ref().map_or(Ok(1), |pointer| {
            pointer
                .generation
                .checked_add(1)
                .ok_or_else(|| EngineError::new("XX001", "database manifest generation overflow"))
        })?;
        let index_changes = recovered
            .batches
            .iter()
            .filter(|batch| batch.sequence <= sequence)
            .flat_map(|batch| {
                batch.transactions.iter().flat_map(move |transaction| {
                    transaction
                        .index_mutations
                        .iter()
                        .cloned()
                        .map(move |mutation| (batch.sequence, mutation))
                })
            })
            .collect::<Vec<_>>();
        let checkpoint_table_ids: Vec<_> = tables.iter().map(|table| table.table_id).collect();
        let table_row_counts = tables
            .iter()
            .filter_map(|table| {
                table
                    .row_count
                    .map(|count| (table.table_id.to_string(), count))
            })
            .collect();
        let (files, index_summaries, index_files, loaded_files) = self
            .write_checkpoint_ssts(database_id, sequence, tables, &index_changes)
            .await?;
        let mut manifest = Manifest::new(
            database_id.to_string(),
            Uuid::now_v7().to_string(),
            generation,
            sequence,
            lease.fencing_epoch(),
        );
        manifest.base_wal = checkpoint_wal_pointer(
            sequence,
            head.sequence,
            head.wal.as_ref(),
            recovered.manifest.as_ref(),
            &recovered.batches,
        )?;
        manifest.files = files;
        manifest.index_summaries = index_summaries;
        manifest.index_files = index_files;
        manifest.table_row_counts = table_row_counts;
        store
            .put_manifest(manifest.clone())
            .await
            .map_err(storage_error)?;
        Ok(PreparedCheckpoint {
            database_id,
            store,
            manifest,
            table_ids: checkpoint_table_ids,
            loaded_files,
        })
    }

    pub async fn activate_checkpoint_database(
        &self,
        prepared: PreparedCheckpoint,
    ) -> EngineResult<()> {
        let PreparedCheckpoint {
            database_id,
            store,
            manifest,
            table_ids,
            loaded_files,
        } = prepared;
        let _lease_operation = self.lease_operation.read().await;
        let current_lease = self.write_lease().await?;
        if current_lease.fencing_epoch() != manifest.fencing_epoch {
            return Err(fenced_error());
        }
        match store
            .activate_persisted_manifest(&current_lease, &manifest, now_ms())
            .await
        {
            Ok(_) => {
                self.install_checkpoint_manifest(database_id, &manifest, &table_ids, &loaded_files)
                    .await?;
                Ok(())
            }
            Err(error) => {
                self.clear_lease_on_fencing_error(&error).await;
                Err(storage_error(error))
            }
        }
    }

    pub async fn load_checkpoint_table(
        &self,
        database_id: Uuid,
        table_id: Uuid,
    ) -> EngineResult<Option<Vec<LoadedCheckpointBlock>>> {
        let (sequence, files) = {
            let lazy_tables = self.lazy_tables.read().await;
            let Some(lazy) = lazy_tables.get(&(database_id, table_id)) else {
                return Ok(None);
            };
            (
                lazy.sequence,
                lazy.files
                    .iter()
                    .filter(|file| !lazy.loaded_files.contains(&file.key))
                    .cloned()
                    .collect::<Vec<_>>(),
            )
        };
        let mut blocks = Vec::new();
        for file in &files {
            let block = self
                .read_sst_file(database_id, table_id, sequence, file)
                .await?;
            blocks.push(loaded_checkpoint_block(&block));
        }
        Ok(Some(blocks))
    }

    pub async fn load_checkpoint_keys(
        &self,
        database_id: Uuid,
        table_id: Uuid,
        keys: &[Key],
    ) -> EngineResult<Option<Vec<LoadedCheckpointBlock>>> {
        let (sequence, files) = {
            let lazy_tables = self.lazy_tables.read().await;
            let Some(lazy) = lazy_tables.get(&(database_id, table_id)) else {
                return Ok(None);
            };
            (lazy.sequence, manifest_files_for_keys(lazy, keys))
        };
        let mut blocks = Vec::new();
        for file in &files {
            let block = self
                .read_sst_file(database_id, table_id, sequence, file)
                .await?;
            blocks.push(loaded_checkpoint_keys(&block, keys));
        }
        Ok(Some(blocks))
    }

    pub async fn lookup_checkpoint_index(
        &self,
        database_id: Uuid,
        table_id: Uuid,
        index_id: Uuid,
        key: &[u8],
        read_sequence: u64,
    ) -> EngineResult<Option<Vec<Key>>> {
        let (sequence, files) = {
            let lazy_tables = self.lazy_tables.read().await;
            let Some(lazy) = lazy_tables.get(&(database_id, table_id)) else {
                return Ok(Some(Vec::new()));
            };
            let Some(files) = lazy.index_files.get(&index_id) else {
                return Ok(None);
            };
            (
                lazy.sequence,
                files
                    .iter()
                    .filter(|file| manifest_index_file_contains(file, key))
                    .cloned()
                    .collect::<Vec<_>>(),
            )
        };
        let mut entries = std::collections::BTreeMap::<Vec<u8>, (u64, bool)>::new();
        for file in &files {
            let block = self
                .read_index_sst_file(database_id, table_id, index_id, sequence, file)
                .await?;
            for entry in block
                .entries
                .iter()
                .filter(|entry| entry.key == key && entry.sequence <= read_sequence)
            {
                match entries.get(&entry.row_key) {
                    Some((sequence, present)) if *sequence == entry.sequence => {
                        if *present != entry.present {
                            return Err(EngineError::new(
                                "XX001",
                                "conflicting index SST entries share a key and sequence",
                            ));
                        }
                    }
                    Some((sequence, _)) if *sequence > entry.sequence => {}
                    _ => {
                        entries.insert(entry.row_key.clone(), (entry.sequence, entry.present));
                    }
                }
            }
        }
        Ok(Some(
            entries
                .into_iter()
                .filter_map(|(row_key, (_, present))| present.then_some(Key(row_key)))
                .collect(),
        ))
    }

    pub async fn load_checkpoint_index_summary(
        &self,
        database_id: Uuid,
        table_id: Uuid,
        index_id: Uuid,
        key: &[u8],
    ) -> EngineResult<Option<(Vec<LoadedCheckpointBlock>, Vec<String>)>> {
        let (sequence, files) = {
            let lazy_tables = self.lazy_tables.read().await;
            let Some(lazy) = lazy_tables.get(&(database_id, table_id)) else {
                return Ok(None);
            };
            let summaries = lazy.index_summaries.get(&index_id);
            (
                lazy.sequence,
                lazy.files
                    .iter()
                    .filter(|file| {
                        !lazy.loaded_files.contains(&file.key)
                            && (file.level == 0
                                || summaries
                                    .and_then(|summaries| summaries.get(&file.key))
                                    .is_none_or(|summary| {
                                        manifest_index_summary_contains(summary, key)
                                    }))
                    })
                    .cloned()
                    .collect::<Vec<_>>(),
            )
        };
        let mut blocks = Vec::new();
        let mut loaded = Vec::new();
        for file in &files {
            let block = self
                .read_sst_file(database_id, table_id, sequence, file)
                .await?;
            blocks.push(loaded_checkpoint_block(&block));
            loaded.push(file.key.clone());
        }
        Ok(Some((blocks, loaded)))
    }

    async fn read_index_sst_file(
        &self,
        database_id: Uuid,
        table_id: Uuid,
        index_id: Uuid,
        sequence: u64,
        file: &ManifestIndexFile,
    ) -> EngineResult<Arc<SstIndexBlock>> {
        let encoded = self
            .storage
            .read_immutable_object(&file.key)
            .await
            .map_err(storage_error)?
            .data;
        if u64::try_from(encoded.len()).ok() != Some(file.size_bytes)
            || sha256_hex(&encoded) != file.checksum
        {
            return Err(EngineError::new(
                "XX001",
                format!("index SST checksum mismatch at {}", file.key),
            ));
        }
        let envelope = newerdb_storage::decode_envelope(&encoded).map_err(storage_error)?;
        if envelope.header.object_kind != ObjectKind::Sst {
            return Err(EngineError::new(
                "XX001",
                format!("manifest object {} is not an index SST", file.key),
            ));
        }
        let block: SstIndexBlock = serde_json::from_slice(&envelope.payload)
            .map_err(|error| EngineError::new("XX001", format!("decode index SST: {error}")))?;
        validate_index_sst_block(&block, database_id, table_id, index_id, sequence, file)?;
        Ok(Arc::new(block))
    }

    async fn read_sst_file(
        &self,
        database_id: Uuid,
        table_id: Uuid,
        sequence: u64,
        file: &ManifestFile,
    ) -> EngineResult<Arc<SstTableBlock>> {
        if let Some(block) = self.block_cache.get(&file.key, &file.checksum).await {
            self.storage.metrics().record_block_cache_access(true);
            validate_cached_sst_block(&block, database_id, table_id, sequence, file)?;
            return Ok(block);
        }
        let load_lock = self.block_load_lock(&file.key);
        let _load_guard = load_lock.lock().await;
        if let Some(block) = self.block_cache.get(&file.key, &file.checksum).await {
            self.storage.metrics().record_block_cache_access(true);
            validate_cached_sst_block(&block, database_id, table_id, sequence, file)?;
            return Ok(block);
        }
        self.storage.metrics().record_block_cache_access(false);
        let (block, payload_bytes) = self
            .read_sst_file_from_storage(database_id, table_id, sequence, file)
            .await?;
        self.block_cache
            .insert(
                file.key.clone(),
                file.checksum.clone(),
                block.clone(),
                payload_bytes,
            )
            .await;
        Ok(block)
    }

    fn block_load_lock(&self, key: &str) -> Arc<Mutex<()>> {
        let mut loads = self
            .block_loads
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(load) = loads.get(key).and_then(Weak::upgrade) {
            return load;
        }
        if loads.len() >= 4_096 {
            loads.retain(|_, load| load.strong_count() != 0);
        }
        let load = Arc::new(Mutex::new(()));
        loads.insert(key.to_owned(), Arc::downgrade(&load));
        load
    }

    async fn read_sst_file_uncached(
        &self,
        database_id: Uuid,
        table_id: Uuid,
        sequence: u64,
        file: &ManifestFile,
    ) -> EngineResult<Arc<SstTableBlock>> {
        self.read_sst_file_from_storage(database_id, table_id, sequence, file)
            .await
            .map(|(block, _)| block)
    }

    async fn read_sst_file_from_storage(
        &self,
        database_id: Uuid,
        table_id: Uuid,
        sequence: u64,
        file: &ManifestFile,
    ) -> EngineResult<(Arc<SstTableBlock>, usize)> {
        let encoded = self
            .storage
            .read_immutable_object(&file.key)
            .await
            .map_err(storage_error)?
            .data;
        if sha256_hex(&encoded) != file.checksum {
            return Err(EngineError::new(
                "XX001",
                format!("SST checksum mismatch at {}", file.key),
            ));
        }
        let envelope = newerdb_storage::decode_envelope(&encoded).map_err(storage_error)?;
        if envelope.header.object_kind != ObjectKind::Sst {
            return Err(EngineError::new(
                "XX001",
                format!("manifest object {} is not an SST", file.key),
            ));
        }
        let payload_bytes = envelope.payload.len();
        let block: SstTableBlock = serde_json::from_slice(&envelope.payload)
            .map_err(|error| EngineError::new("XX001", format!("decode SST: {error}")))?;
        validate_sst_block(&block, database_id, table_id, sequence, file)?;
        let block = Arc::new(block);
        Ok((block, payload_bytes))
    }

    pub async fn mark_checkpoint_table_loaded(&self, database_id: Uuid, table_id: Uuid) {
        if let Some(lazy) = self
            .lazy_tables
            .write()
            .await
            .get_mut(&(database_id, table_id))
        {
            lazy.loaded_files
                .extend(lazy.files.iter().map(|file| file.key.clone()));
        }
    }

    pub async fn mark_checkpoint_files_loaded(
        &self,
        database_id: Uuid,
        table_id: Uuid,
        files: &[String],
    ) {
        let mut lazy_tables = self.lazy_tables.write().await;
        let key = (database_id, table_id);
        if let Some(lazy) = lazy_tables.get_mut(&key) {
            lazy.loaded_files.extend(files.iter().cloned());
        }
    }

    pub fn pin_checkpoint_load(&self, database_id: Uuid) -> CheckpointLoadGuard {
        let mut loads = self
            .checkpoint_loads
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let active = loads
            .entry(database_id)
            .or_insert_with(|| Arc::new(AtomicUsize::new(0)))
            .clone();
        active.fetch_add(1, Ordering::AcqRel);
        CheckpointLoadGuard { active }
    }

    fn checkpoint_load_active(&self, database_id: Uuid) -> bool {
        self.checkpoint_loads
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(&database_id)
            .is_some_and(|active| active.load(Ordering::Acquire) != 0)
    }

    pub async fn evict_checkpoint_rows_if_idle(
        &self,
        database_id: Uuid,
        runtime: &mut DatabaseRuntime,
    ) -> usize {
        self.evict_checkpoint_rows(database_id, runtime, false)
            .await
    }

    pub async fn evict_loaded_checkpoint_rows_if_idle(
        &self,
        database_id: Uuid,
        runtime: &mut DatabaseRuntime,
    ) -> usize {
        self.evict_checkpoint_rows(database_id, runtime, true).await
    }

    async fn evict_checkpoint_rows(
        &self,
        database_id: Uuid,
        runtime: &mut DatabaseRuntime,
        loaded_only: bool,
    ) -> usize {
        // A statement may need several lazy tables before it can register its MVCC snapshot.
        // The load pin closes that interval. Once registered, only snapshots older than a
        // table's checkpoint still require its pre-checkpoint runtime versions.
        if self.checkpoint_load_active(database_id) {
            return 0;
        }
        let oldest_snapshot = runtime.oldest_active_snapshot();
        let tables = self
            .lazy_tables
            .read()
            .await
            .iter()
            .filter_map(|((database, table), lazy)| {
                (*database == database_id
                    && (!loaded_only || !lazy.loaded_files.is_empty())
                    && oldest_snapshot.is_none_or(|oldest| oldest >= lazy.sequence))
                .then_some((*table, lazy.sequence))
            })
            .collect::<Vec<_>>();
        let mut evicted = 0;
        for (table_id, sequence) in &tables {
            evicted += runtime.evict_checkpoint_table(*table_id, *sequence);
        }
        let mut lazy_tables = self.lazy_tables.write().await;
        for (table_id, _) in tables {
            if let Some(lazy) = lazy_tables.get_mut(&(database_id, table_id)) {
                lazy.loaded_files.clear();
            }
        }
        evicted
    }

    pub async fn evict_checkpoint_keys(
        &self,
        database_id: Uuid,
        table_id: Uuid,
        keys: &[Key],
        runtime: &mut DatabaseRuntime,
    ) -> usize {
        let sequence = self
            .lazy_tables
            .read()
            .await
            .get(&(database_id, table_id))
            .filter(|lazy| lazy.loaded_files.is_empty())
            .map(|lazy| lazy.sequence);
        sequence.map_or(0, |sequence| {
            runtime.evict_checkpoint_keys(table_id, sequence, keys)
        })
    }

    pub async fn evict_checkpoint_keys_and_loaded_rows_if_idle(
        &self,
        database_id: Uuid,
        table_id: Uuid,
        keys: &[Key],
        runtime: &mut DatabaseRuntime,
    ) -> usize {
        let oldest_snapshot = runtime.oldest_active_snapshot();
        let checkpoint_load_active = self.checkpoint_load_active(database_id);
        let (key_sequence, loaded_tables) = {
            let lazy_tables = self.lazy_tables.read().await;
            let key_sequence = lazy_tables
                .get(&(database_id, table_id))
                .filter(|lazy| lazy.loaded_files.is_empty())
                .map(|lazy| lazy.sequence)
                .filter(|sequence| oldest_snapshot.is_none_or(|oldest| oldest >= *sequence));
            let loaded_tables = if checkpoint_load_active {
                Vec::new()
            } else {
                lazy_tables
                    .iter()
                    .filter_map(|((database, table), lazy)| {
                        (*database == database_id
                            && !lazy.loaded_files.is_empty()
                            && oldest_snapshot.is_none_or(|oldest| oldest >= lazy.sequence))
                        .then_some((*table, lazy.sequence))
                    })
                    .collect::<Vec<_>>()
            };
            (key_sequence, loaded_tables)
        };

        let mut evicted = key_sequence.map_or(0, |sequence| {
            runtime.evict_checkpoint_keys(table_id, sequence, keys)
        });
        for (loaded_table_id, sequence) in &loaded_tables {
            evicted += runtime.evict_checkpoint_table(*loaded_table_id, *sequence);
        }
        if !loaded_tables.is_empty() {
            let mut lazy_tables = self.lazy_tables.write().await;
            for (loaded_table_id, _) in loaded_tables {
                if let Some(lazy) = lazy_tables.get_mut(&(database_id, loaded_table_id)) {
                    lazy.loaded_files.clear();
                }
            }
        }
        evicted
    }

    pub async fn remove_checkpoint_table(&self, database_id: Uuid, table_id: Uuid) {
        self.lazy_tables
            .write()
            .await
            .remove(&(database_id, table_id));
    }

    async fn install_checkpoint_manifest(
        &self,
        database_id: Uuid,
        manifest: &Manifest,
        table_ids: &[Uuid],
        loaded_files: &HashMap<Uuid, HashSet<String>>,
    ) -> EngineResult<()> {
        let mut tables = table_ids
            .iter()
            .copied()
            .map(|table_id| (table_id, Vec::new()))
            .collect::<HashMap<_, _>>();
        group_manifest_files(database_id, manifest, &mut tables)?;
        let mut index_summaries = group_manifest_index_summaries(manifest, &tables)?;
        let mut physical_indexes = group_manifest_index_files(database_id, manifest)?;
        for table_id in physical_indexes.keys() {
            tables.entry(*table_id).or_default();
        }
        let mut lazy_tables = self.lazy_tables.write().await;
        lazy_tables.retain(|(database, _), _| *database != database_id);
        for (table_id, files) in tables {
            lazy_tables.insert(
                (database_id, table_id),
                LazyTable {
                    sequence: manifest.wal_sequence,
                    files,
                    loaded_files: loaded_files.get(&table_id).cloned().unwrap_or_default(),
                    index_summaries: index_summaries.remove(&table_id).unwrap_or_default(),
                    index_files: physical_indexes.remove(&table_id).unwrap_or_default(),
                },
            );
        }
        Ok(())
    }

    pub async fn renew(&self) -> EngineResult<u64> {
        let _lease_operation = self.lease_operation.write().await;
        let current = self.lease.read().await.clone().ok_or_else(fenced_error)?;
        match self.leases.renew_now(&current).await {
            Ok(next) => {
                let epoch = next.fencing_epoch();
                *self.lease.write().await = Some(next);
                Ok(epoch)
            }
            Err(error) => {
                *self.lease.write().await = None;
                Err(storage_error(error))
            }
        }
    }

    pub async fn fence(&self) {
        let _lease_operation = self.lease_operation.write().await;
        *self.lease.write().await = None;
    }

    pub async fn epoch(&self) -> Option<u64> {
        self.lease
            .read()
            .await
            .as_ref()
            .map(LeaseToken::fencing_epoch)
    }

    pub fn wal_tail_bytes(&self) -> u64 {
        self.wal_tail_bytes.load(Ordering::Relaxed)
    }

    pub async fn block_cache_usage(&self) -> (usize, usize) {
        self.block_cache.usage().await
    }

    pub fn acknowledge_wal_tail_bytes(&self, bytes: u64) {
        self.wal_tail_bytes
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |current| {
                Some(current.saturating_sub(bytes))
            })
            .expect("WAL byte acknowledgement always returns a value");
    }

    fn add_wal_tail_bytes(&self, bytes: u64) {
        self.wal_tail_bytes.fetch_add(bytes, Ordering::Relaxed);
    }

    async fn write_lease(&self) -> EngineResult<LeaseToken> {
        let token = self.lease.read().await.clone().ok_or_else(fenced_error)?;
        let safe_deadline = token
            .record
            .expires_at_ms
            .saturating_sub(CLOCK_SKEW_MS)
            .saturating_sub(LEASE_SAFETY_MS);
        if now_ms() > safe_deadline {
            return Err(EngineError::new(
                "57P03",
                "lease safety window is too small to begin a commit",
            )
            .retryable());
        }
        Ok(token)
    }

    async fn clear_lease_on_fencing_error(&self, error: &newerdb_storage::StorageError) {
        if matches!(
            error,
            newerdb_storage::StorageError::Fenced
                | newerdb_storage::StorageError::LeaseExpired
                | newerdb_storage::StorageError::HeadCasConflict { .. }
                | newerdb_storage::StorageError::Conflict { .. }
        ) {
            *self.lease.write().await = None;
        }
    }
}

async fn restore_manifest(
    state: &DurableState,
    database_id: Uuid,
    manifest: &Manifest,
    runtime: &mut DatabaseRuntime,
) -> EngineResult<()> {
    runtime.restore_checkpoint_sequence(manifest.wal_sequence)?;
    let mut tables: HashMap<Uuid, Vec<ManifestFile>> = HashMap::new();
    group_manifest_files(database_id, manifest, &mut tables)?;
    let mut physical_indexes = group_manifest_index_files(database_id, manifest)?;
    for table_id in physical_indexes.keys() {
        tables.entry(*table_id).or_default();
    }
    verify_manifest_sst_objects(state, &manifest.files, &manifest.index_files).await?;
    let mut index_summaries = group_manifest_index_summaries(manifest, &tables)?;
    for table_id in tables.keys() {
        runtime.restore_checkpoint_row_count(
            *table_id,
            manifest
                .table_row_counts
                .get(&table_id.to_string())
                .copied(),
        );
    }
    for table_id in manifest.table_row_counts.keys() {
        let table_id = Uuid::parse_str(table_id).map_err(|error| {
            EngineError::new(
                "XX001",
                format!("invalid table id in manifest row counts: {error}"),
            )
        })?;
        if !tables.contains_key(&table_id) {
            return Err(EngineError::new(
                "XX001",
                "manifest row count references an unknown table",
            ));
        }
    }
    let mut lazy_tables = state.lazy_tables.write().await;
    for (table_id, files) in tables {
        lazy_tables.insert(
            (database_id, table_id),
            LazyTable {
                sequence: manifest.wal_sequence,
                files,
                loaded_files: std::collections::HashSet::new(),
                index_summaries: index_summaries.remove(&table_id).unwrap_or_default(),
                index_files: physical_indexes.remove(&table_id).unwrap_or_default(),
            },
        );
    }
    Ok(())
}

fn group_manifest_files(
    database_id: Uuid,
    manifest: &Manifest,
    tables: &mut HashMap<Uuid, Vec<ManifestFile>>,
) -> EngineResult<()> {
    let mut keys = HashSet::new();
    let expected_prefix = format!("databases/{database_id}/sst/");
    for file in &manifest.files {
        let table_id = Uuid::parse_str(&file.table_id).map_err(|error| {
            EngineError::new("XX001", format!("invalid table id in manifest: {error}"))
        })?;
        if file.file_id.is_empty()
            || file.key != sst_key(&database_id.to_string(), &file.file_id)
            || !file.key.starts_with(&expected_prefix)
            || file.level > MAX_SST_LEVEL
            || file.size_bytes == 0
            || file.min_key.is_some() != file.max_key.is_some()
            || (file.row_count == 0) != file.min_key.is_none()
            || file.bloom_filter.is_empty() != (file.bloom_hashes == 0)
            || file
                .min_key
                .as_ref()
                .zip(file.max_key.as_ref())
                .is_some_and(|(minimum, maximum)| minimum > maximum)
            || file.checksum.len() != 64
            || !file.checksum.bytes().all(|byte| byte.is_ascii_hexdigit())
        {
            return Err(EngineError::new(
                "XX001",
                format!("manifest contains invalid SST metadata for {}", file.key),
            ));
        }
        if !keys.insert(file.key.clone()) {
            return Err(EngineError::new(
                "XX001",
                "manifest references one SST more than once",
            ));
        }
        tables.entry(table_id).or_default().push(file.clone());
    }
    for files in tables.values_mut() {
        for level in 1..=MAX_SST_LEVEL {
            let mut ranges = files
                .iter()
                .filter(|file| file.level == level)
                .filter_map(|file| Some((file.min_key.as_ref()?, file.max_key.as_ref()?)))
                .collect::<Vec<_>>();
            ranges.sort_unstable_by(|left, right| left.0.cmp(right.0));
            if ranges.windows(2).any(|pair| pair[0].1 >= pair[1].0) {
                return Err(EngineError::new(
                    "XX001",
                    format!("level-{level} SST key ranges overlap"),
                ));
            }
        }
        files.sort_unstable_by(|left, right| {
            left.level
                .cmp(&right.level)
                .then_with(|| left.min_key.cmp(&right.min_key))
                .then_with(|| left.key.cmp(&right.key))
        });
    }
    Ok(())
}

async fn verify_manifest_sst_objects(
    state: &DurableState,
    files: &[ManifestFile],
    index_files: &[ManifestIndexFile],
) -> EngineResult<()> {
    let mut files = files
        .iter()
        .map(|file| (file.key.clone(), file.size_bytes))
        .chain(
            index_files
                .iter()
                .map(|file| (file.key.clone(), file.size_bytes)),
        );
    let mut pending = JoinSet::new();
    let spawn = |pending: &mut JoinSet<EngineResult<()>>, (key, size_bytes): (String, u64)| {
        let operator = state.storage.operator().clone();
        pending.spawn(async move {
            let metadata = operator.stat(&key).await.map_err(|error| {
                EngineError::new("XX001", format!("stat manifest SST {key}: {error}"))
            })?;
            if !metadata.is_file() || metadata.content_length() != size_bytes {
                return Err(EngineError::new(
                    "XX001",
                    format!("manifest SST size or type mismatch at {key}"),
                ));
            }
            Ok(())
        });
    };
    for _ in 0..RECOVERY_STAT_CONCURRENCY {
        let Some(file) = files.next() else {
            break;
        };
        spawn(&mut pending, file);
    }
    while let Some(result) = pending.join_next().await {
        result.map_err(|error| {
            EngineError::new("XX001", format!("join SST metadata verification: {error}"))
        })??;
        if let Some(file) = files.next() {
            spawn(&mut pending, file);
        }
    }
    Ok(())
}

type ManifestIndexFiles = HashMap<Uuid, HashMap<Uuid, Vec<ManifestIndexFile>>>;

fn group_manifest_index_files(
    database_id: Uuid,
    manifest: &Manifest,
) -> EngineResult<ManifestIndexFiles> {
    let mut grouped = ManifestIndexFiles::new();
    let mut keys = manifest
        .files
        .iter()
        .map(|file| file.key.clone())
        .collect::<HashSet<_>>();
    let expected_prefix = format!("databases/{database_id}/sst/");
    for file in &manifest.index_files {
        let table_id = Uuid::parse_str(&file.table_id).map_err(|error| {
            EngineError::new(
                "XX001",
                format!("invalid index SST table id in manifest: {error}"),
            )
        })?;
        let index_id = Uuid::parse_str(&file.index_id).map_err(|error| {
            EngineError::new(
                "XX001",
                format!("invalid index SST index id in manifest: {error}"),
            )
        })?;
        if file.file_id.is_empty()
            || file.key != sst_key(&database_id.to_string(), &file.file_id)
            || !file.key.starts_with(&expected_prefix)
            || file.level > MAX_SST_LEVEL
            || file.size_bytes == 0
            || file.min_key.is_some() != file.max_key.is_some()
            || (file.entry_count == 0) != file.min_key.is_none()
            || (file.entry_count == 0) != file.bloom_filter.is_empty()
            || (file.entry_count > 0 && file.bloom_hashes == 0)
            || file
                .min_key
                .as_ref()
                .zip(file.max_key.as_ref())
                .is_some_and(|(minimum, maximum)| minimum > maximum)
            || file.checksum.len() != 64
            || !file.checksum.bytes().all(|byte| byte.is_ascii_hexdigit())
            || !keys.insert(file.key.clone())
        {
            return Err(EngineError::new(
                "XX001",
                format!(
                    "manifest contains invalid index SST metadata for {}",
                    file.key
                ),
            ));
        }
        grouped
            .entry(table_id)
            .or_default()
            .entry(index_id)
            .or_default()
            .push(file.clone());
    }
    for indexes in grouped.values() {
        for files in indexes.values() {
            for level in 1..=MAX_SST_LEVEL {
                let mut ranges = files
                    .iter()
                    .filter(|file| file.level == level)
                    .filter_map(|file| Some((file.min_key.as_ref()?, file.max_key.as_ref()?)))
                    .collect::<Vec<_>>();
                ranges.sort_unstable_by(|left, right| left.0.cmp(right.0));
                if ranges.windows(2).any(|pair| pair[0].1 > pair[1].0) {
                    return Err(EngineError::new(
                        "XX001",
                        format!("level-{level} index SST key ranges overlap"),
                    ));
                }
            }
        }
    }
    Ok(grouped)
}

type ManifestIndexSummaries = HashMap<Uuid, HashMap<Uuid, HashMap<String, ManifestIndexSummary>>>;

fn group_manifest_index_summaries(
    manifest: &Manifest,
    tables: &HashMap<Uuid, Vec<ManifestFile>>,
) -> EngineResult<ManifestIndexSummaries> {
    let mut grouped = ManifestIndexSummaries::new();
    for summary in &manifest.index_summaries {
        let table_id = Uuid::parse_str(&summary.table_id).map_err(|error| {
            EngineError::new(
                "XX001",
                format!("invalid index-summary table id in manifest: {error}"),
            )
        })?;
        let index_id = Uuid::parse_str(&summary.index_id).map_err(|error| {
            EngineError::new(
                "XX001",
                format!("invalid index id in manifest summary: {error}"),
            )
        })?;
        let referenced = tables
            .get(&table_id)
            .is_some_and(|files| files.iter().any(|file| file.key == summary.file_key));
        if !referenced {
            return Err(EngineError::new(
                "XX001",
                "index summary references an SST outside its table",
            ));
        }
        if summary
            .min_key
            .as_ref()
            .zip(summary.max_key.as_ref())
            .is_some_and(|(minimum, maximum)| minimum > maximum)
        {
            return Err(EngineError::new(
                "XX001",
                "index summary has an inverted key range",
            ));
        }
        let previous = grouped
            .entry(table_id)
            .or_default()
            .entry(index_id)
            .or_default()
            .insert(summary.file_key.clone(), summary.clone());
        if previous.is_some() {
            return Err(EngineError::new(
                "XX001",
                "manifest contains duplicate index summaries for one SST",
            ));
        }
    }
    Ok(grouped)
}

fn build_bloom_filter<'a>(keys: impl Iterator<Item = &'a [u8]>, hashes: u8) -> Vec<u8> {
    let keys = keys.collect::<Vec<_>>();
    if keys.is_empty() || hashes == 0 {
        return Vec::new();
    }
    let bit_count = keys.len().saturating_mul(10).max(64);
    let byte_count = bit_count.div_ceil(8);
    let bit_count = byte_count.saturating_mul(8);
    let mut filter = vec![0_u8; byte_count];
    for key in keys {
        let digest = Sha256::digest(key);
        let first = u64::from_le_bytes(digest[..8].try_into().expect("SHA-256 prefix length"));
        let second =
            u64::from_le_bytes(digest[8..16].try_into().expect("SHA-256 prefix length")) | 1;
        for hash in 0..hashes {
            let position = first.wrapping_add(u64::from(hash).wrapping_mul(second))
                % u64::try_from(bit_count).expect("Bloom filter bit count fits u64");
            let position = usize::try_from(position).expect("Bloom filter position fits usize");
            filter[position / 8] |= 1 << (position % 8);
        }
    }
    filter
}

fn bloom_filter_might_contain(filter: &[u8], hashes: u8, key: &[u8]) -> bool {
    if filter.is_empty() || hashes == 0 {
        return true;
    }
    let bit_count = filter.len().saturating_mul(8);
    let digest = Sha256::digest(key);
    let first = u64::from_le_bytes(digest[..8].try_into().expect("SHA-256 prefix length"));
    let second = u64::from_le_bytes(digest[8..16].try_into().expect("SHA-256 prefix length")) | 1;
    (0..hashes).all(|hash| {
        let position = first.wrapping_add(u64::from(hash).wrapping_mul(second))
            % u64::try_from(bit_count).expect("Bloom filter bit count fits u64");
        let position = usize::try_from(position).expect("Bloom filter position fits usize");
        filter[position / 8] & (1 << (position % 8)) != 0
    })
}

fn estimated_wal_bytes(batch: &WalBatch) -> u64 {
    serde_json::to_vec(batch)
        .ok()
        .and_then(|bytes| u64::try_from(bytes.len()).ok())
        .unwrap_or(u64::MAX)
}

fn checkpoint_wal_pointer(
    sequence: u64,
    head_sequence: u64,
    head_wal: Option<&WalPointer>,
    active_manifest: Option<&Manifest>,
    batches: &[WalBatch],
) -> EngineResult<Option<WalPointer>> {
    if sequence == 0 {
        return Ok(None);
    }
    let pointer = if sequence == head_sequence {
        head_wal.cloned()
    } else if active_manifest.is_some_and(|manifest| manifest.wal_sequence == sequence) {
        active_manifest.and_then(|manifest| manifest.base_wal.clone())
    } else {
        let next_sequence = sequence
            .checked_add(1)
            .ok_or_else(|| EngineError::new("XX001", "checkpoint sequence overflow"))?;
        batches
            .iter()
            .find(|batch| batch.sequence == next_sequence)
            .and_then(|batch| batch.previous.clone())
    };
    match pointer {
        Some(pointer) if pointer.sequence == sequence => Ok(Some(pointer)),
        _ => Err(EngineError::new(
            "XX001",
            "checkpoint WAL boundary is missing from the committed chain",
        )),
    }
}

fn loaded_checkpoint_block(block: &SstTableBlock) -> LoadedCheckpointBlock {
    LoadedCheckpointBlock {
        sequence: block.sequence,
        rows: block.rows.clone(),
        tombstones: block.tombstones.clone(),
    }
}

fn loaded_checkpoint_keys(block: &SstTableBlock, keys: &[Key]) -> LoadedCheckpointBlock {
    let keys = keys.iter().collect::<BTreeSet<_>>();
    let mut rows = Vec::new();
    let mut tombstones = Vec::new();
    for key in keys {
        if let Ok(position) = block
            .rows
            .binary_search_by(|(candidate, _)| candidate.cmp(key))
        {
            rows.push(block.rows[position].clone());
        }
        if let Ok(position) = block
            .tombstones
            .binary_search_by(|candidate| candidate.cmp(key))
        {
            tombstones.push(block.tombstones[position].clone());
        }
    }
    LoadedCheckpointBlock {
        sequence: block.sequence,
        rows,
        tombstones,
    }
}

fn validate_sst_block(
    block: &SstTableBlock,
    database_id: Uuid,
    table_id: Uuid,
    manifest_sequence: u64,
    file: &ManifestFile,
) -> EngineResult<()> {
    if block.database_id != database_id
        || block.table_id != table_id
        || block.sequence > manifest_sequence
    {
        return Err(EngineError::new("XX001", "SST metadata mismatch"));
    }
    let entry_count = block.rows.len().saturating_add(block.tombstones.len());
    if u64::try_from(entry_count).ok() != Some(file.row_count) {
        return Err(EngineError::new("XX001", "SST entry count mismatch"));
    }
    if block.rows.windows(2).any(|pair| pair[0].0 >= pair[1].0)
        || block.tombstones.windows(2).any(|pair| pair[0] >= pair[1])
    {
        return Err(EngineError::new("XX001", "SST keys are not sorted"));
    }
    let mut keys = HashSet::with_capacity(entry_count);
    for key in block
        .rows
        .iter()
        .map(|(key, _)| key)
        .chain(block.tombstones.iter())
    {
        if !keys.insert(key.0.as_slice())
            || !manifest_file_contains(file, &key.0)
            || !bloom_filter_might_contain(&block.bloom_filter, block.bloom_hashes, &key.0)
        {
            return Err(EngineError::new(
                "XX001",
                "SST key range, Bloom filter, or uniqueness mismatch",
            ));
        }
    }
    Ok(())
}

fn validate_cached_sst_block(
    block: &SstTableBlock,
    database_id: Uuid,
    table_id: Uuid,
    manifest_sequence: u64,
    file: &ManifestFile,
) -> EngineResult<()> {
    if block.database_id != database_id
        || block.table_id != table_id
        || block.sequence > manifest_sequence
    {
        return Err(EngineError::new("XX001", "SST metadata mismatch"));
    }
    let entry_count = block.rows.len().saturating_add(block.tombstones.len());
    if u64::try_from(entry_count).ok() != Some(file.row_count) {
        return Err(EngineError::new("XX001", "SST entry count mismatch"));
    }
    let min_key = block
        .rows
        .first()
        .map(|(key, _)| &key.0)
        .into_iter()
        .chain(block.tombstones.first().map(|key| &key.0))
        .min();
    let max_key = block
        .rows
        .last()
        .map(|(key, _)| &key.0)
        .into_iter()
        .chain(block.tombstones.last().map(|key| &key.0))
        .max();
    if min_key != file.min_key.as_ref() || max_key != file.max_key.as_ref() {
        return Err(EngineError::new(
            "XX001",
            "SST key bounds do not match its manifest metadata",
        ));
    }
    Ok(())
}

fn validate_index_sst_block(
    block: &SstIndexBlock,
    database_id: Uuid,
    table_id: Uuid,
    index_id: Uuid,
    manifest_sequence: u64,
    file: &ManifestIndexFile,
) -> EngineResult<()> {
    if block.database_id != database_id
        || block.table_id != table_id
        || block.index_id != index_id
        || block.sequence > manifest_sequence
        || u64::try_from(block.entries.len()).ok() != Some(file.entry_count)
    {
        return Err(EngineError::new("XX001", "index SST metadata mismatch"));
    }
    let min_key = block.entries.iter().map(|entry| &entry.key).min();
    let max_key = block.entries.iter().map(|entry| &entry.key).max();
    if min_key != file.min_key.as_ref() || max_key != file.max_key.as_ref() {
        return Err(EngineError::new(
            "XX001",
            "index SST key bounds do not match its manifest metadata",
        ));
    }
    let mut entries = HashSet::with_capacity(block.entries.len());
    for entry in &block.entries {
        if entry.sequence > block.sequence
            || entry.row_key.is_empty()
            || !entries.insert((entry.key.as_slice(), entry.row_key.as_slice()))
            || !manifest_index_file_contains(file, &entry.key)
            || !bloom_filter_might_contain(&file.bloom_filter, file.bloom_hashes, &entry.key)
        {
            return Err(EngineError::new(
                "XX001",
                "index SST key range, Bloom filter, sequence, or uniqueness mismatch",
            ));
        }
    }
    Ok(())
}

fn manifest_file_contains(file: &ManifestFile, key: &[u8]) -> bool {
    file.min_key.as_deref().is_none_or(|minimum| key >= minimum)
        && file.max_key.as_deref().is_none_or(|maximum| key <= maximum)
        && bloom_filter_might_contain(&file.bloom_filter, file.bloom_hashes, key)
}

fn manifest_files_for_keys(lazy: &LazyTable, keys: &[Key]) -> Vec<ManifestFile> {
    if let [key] = keys {
        return manifest_file_indices_for_key(lazy, key)
            .into_iter()
            .map(|index| lazy.files[index].clone())
            .collect();
    }

    let mut selected = BTreeSet::new();
    for key in keys {
        selected.extend(manifest_file_indices_for_key(lazy, key));
    }

    selected
        .into_iter()
        .map(|index| lazy.files[index].clone())
        .collect()
}

fn manifest_file_indices_for_key(lazy: &LazyTable, key: &Key) -> Vec<usize> {
    let mut selected = Vec::new();
    let l0_end = lazy.files.partition_point(|file| file.level == 0);
    for (index, file) in lazy.files[..l0_end].iter().enumerate() {
        if !lazy.loaded_files.contains(&file.key) && manifest_file_contains(file, &key.0) {
            selected.push(index);
        }
    }

    for level in 1..=MAX_SST_LEVEL {
        let start = lazy.files.partition_point(|file| file.level < level);
        let end = lazy.files.partition_point(|file| file.level <= level);
        let files = &lazy.files[start..end];
        let upper = files.partition_point(|file| {
            file.min_key
                .as_deref()
                .is_none_or(|minimum| minimum <= key.0.as_slice())
        });
        let Some(offset) = upper.checked_sub(1) else {
            continue;
        };
        let file = &files[offset];
        if file.row_count != 0
            && !lazy.loaded_files.contains(&file.key)
            && manifest_file_contains(file, &key.0)
        {
            selected.push(start + offset);
        }
    }
    selected
}

fn manifest_index_file_contains(file: &ManifestIndexFile, key: &[u8]) -> bool {
    file.min_key.as_deref().is_none_or(|minimum| key >= minimum)
        && file.max_key.as_deref().is_none_or(|maximum| key <= maximum)
        && bloom_filter_might_contain(&file.bloom_filter, file.bloom_hashes, key)
}

fn manifest_index_summary_contains(summary: &ManifestIndexSummary, key: &[u8]) -> bool {
    summary
        .min_key
        .as_deref()
        .is_none_or(|minimum| key >= minimum)
        && summary
            .max_key
            .as_deref()
            .is_none_or(|maximum| key <= maximum)
        && bloom_filter_might_contain(&summary.bloom_filter, summary.bloom_hashes, key)
}

fn encode_checkpoint_index_key(
    row: &Row,
    index: &CheckpointIndex,
) -> EngineResult<Option<Vec<u8>>> {
    let values = if index.key_expressions.is_empty() {
        index
            .column_positions
            .iter()
            .map(|position| {
                row.get(*position).cloned().ok_or_else(|| {
                    EngineError::new("XX001", "checkpoint row is narrower than index")
                })
            })
            .collect::<EngineResult<Vec<_>>>()?
    } else {
        let mut context = EvalContext::empty();
        for (column, value) in index.columns.iter().zip(row) {
            context.bind_qualified(&index.table_name, &column.name, value);
        }
        if let Some(predicate) = &index.predicate
            && context.evaluate(predicate)?.as_predicate()? != Some(true)
        {
            return Ok(None);
        }
        index
            .key_expressions
            .iter()
            .map(|expression| context.evaluate(expression))
            .collect::<EngineResult<Vec<_>>>()?
    };
    serde_json::to_vec(&values)
        .map(Some)
        .map_err(|error| EngineError::new("XX001", format!("encode checkpoint index key: {error}")))
}

fn build_manifest_index_summaries(
    table_id: Uuid,
    file_key: &str,
    rows: &[(Key, Row)],
    indexes: &[CheckpointIndex],
) -> EngineResult<Vec<ManifestIndexSummary>> {
    indexes
        .iter()
        .map(|index| {
            let keys = rows
                .iter()
                .map(|(_, row)| encode_checkpoint_index_key(row, index))
                .collect::<EngineResult<Vec<_>>>()?
                .into_iter()
                .flatten()
                .collect::<Vec<_>>();
            let bloom_hashes = 7;
            Ok(ManifestIndexSummary {
                table_id: table_id.to_string(),
                index_id: index.index_id.to_string(),
                file_key: file_key.to_owned(),
                min_key: keys.iter().min().cloned(),
                max_key: keys.iter().max().cloned(),
                bloom_filter: build_bloom_filter(keys.iter().map(Vec::as_slice), bloom_hashes),
                bloom_hashes,
            })
        })
        .collect()
}

async fn recover_catalog_checkpoint(
    storage: &Storage,
    manifest: Option<&Manifest>,
) -> EngineResult<Option<Catalog>> {
    let Some(manifest) = manifest else {
        return Ok(None);
    };
    let [file] = manifest.files.as_slice() else {
        return Err(EngineError::new(
            "XX001",
            "system catalog manifest must reference exactly one SST",
        ));
    };
    if file.file_id.is_empty()
        || file.table_id != CATALOG_TABLE
        || file.key != system_sst_key(&file.file_id)
        || file.level != 1
        || file.min_key.is_some()
        || file.max_key.is_some()
        || !file.bloom_filter.is_empty()
        || file.bloom_hashes != 0
        || file.row_count != 1
        || file.size_bytes == 0
        || !manifest.index_summaries.is_empty()
        || !manifest.index_files.is_empty()
    {
        return Err(EngineError::new(
            "XX001",
            "system catalog manifest contains invalid SST metadata",
        ));
    }
    let encoded = storage
        .read_immutable_object(&file.key)
        .await
        .map_err(storage_error)?
        .data;
    if u64::try_from(encoded.len()).ok() != Some(file.size_bytes)
        || sha256_hex(&encoded) != file.checksum
    {
        return Err(EngineError::new(
            "XX001",
            "system catalog SST size or checksum mismatch",
        ));
    }
    let envelope = newerdb_storage::decode_envelope(&encoded).map_err(storage_error)?;
    if envelope.header.object_kind != ObjectKind::Sst {
        return Err(EngineError::new(
            "XX001",
            "system catalog checkpoint object is not an SST",
        ));
    }
    let checkpoint: SystemCatalogCheckpoint = serde_json::from_slice(&envelope.payload)
        .map_err(|error| EngineError::new("XX001", format!("decode catalog SST: {error}")))?;
    if checkpoint.sequence != manifest.wal_sequence {
        return Err(EngineError::new(
            "XX001",
            "system catalog SST sequence does not match its manifest",
        ));
    }
    Ok(Some(checkpoint.catalog))
}

fn recover_catalog(
    mut catalog: Option<Catalog>,
    transactions: &[WalTransaction],
) -> EngineResult<Option<Catalog>> {
    for transaction in transactions {
        for mutation in &transaction.row_mutations {
            if let RowMutation::Put { table, key, value } = mutation
                && table == CATALOG_TABLE
                && key == CATALOG_KEY
            {
                catalog = Some(serde_json::from_slice(value).map_err(|error| {
                    EngineError::new("XX001", format!("decode catalog WAL: {error}"))
                })?);
            }
        }
    }
    Ok(catalog)
}

pub(crate) fn encode_mutation(mutation: &Mutation) -> EngineResult<RowMutation> {
    Ok(match mutation {
        Mutation::Put { table_id, key, row } => RowMutation::Put {
            table: table_id.to_string(),
            key: key.0.clone(),
            value: serde_json::to_vec(row)
                .map_err(|error| EngineError::new("XX001", format!("encode row WAL: {error}")))?,
        },
        Mutation::Delete { table_id, key } => RowMutation::Delete {
            table: table_id.to_string(),
            key: key.0.clone(),
        },
    })
}

fn decode_batch_mutations(batch: &WalBatch) -> EngineResult<Vec<Mutation>> {
    let mut mutations = Vec::new();
    for transaction in &batch.transactions {
        for mutation in &transaction.row_mutations {
            mutations.push(match mutation {
                RowMutation::Put { table, key, value } => Mutation::Put {
                    table_id: Uuid::parse_str(table).map_err(|error| {
                        EngineError::new("XX001", format!("invalid table id in WAL: {error}"))
                    })?,
                    key: crate::Key(key.clone()),
                    row: serde_json::from_slice(value).map_err(|error| {
                        EngineError::new("XX001", format!("decode row WAL: {error}"))
                    })?,
                },
                RowMutation::Delete { table, key } => Mutation::Delete {
                    table_id: Uuid::parse_str(table).map_err(|error| {
                        EngineError::new("XX001", format!("invalid table id in WAL: {error}"))
                    })?,
                    key: crate::Key(key.clone()),
                },
            });
        }
    }
    Ok(mutations)
}

fn storage_error(error: newerdb_storage::StorageError) -> EngineError {
    match error {
        newerdb_storage::StorageError::Fenced
        | newerdb_storage::StorageError::LeaseExpired
        | newerdb_storage::StorageError::HeadCasConflict { .. }
        | newerdb_storage::StorageError::Conflict { .. } => fenced_error(),
        other => EngineError::new("XX001", format!("durable storage failure: {other}")),
    }
}

fn fenced_error() -> EngineError {
    EngineError::new("57P03", "node is not the current lease holder").retryable()
}

fn now_ms() -> i64 {
    Utc::now().timestamp_millis()
}

fn sha256_hex(bytes: &[u8]) -> String {
    let mut digest = Sha256::new();
    digest.update(bytes);
    hex::encode(digest.finalize())
}

#[cfg(test)]
mod sst_block_cache_tests {
    use super::*;

    fn block() -> Arc<SstTableBlock> {
        Arc::new(SstTableBlock {
            database_id: Uuid::nil(),
            table_id: Uuid::nil(),
            sequence: 0,
            bloom_filter: Vec::new(),
            bloom_hashes: 0,
            rows: Vec::new(),
            tombstones: Vec::new(),
        })
    }

    #[test]
    fn sst_block_cache_shard_enforces_lru_bound_and_rejects_oversize() {
        let mut cache = SstBlockCacheShard::new(8);
        let block = block();
        cache.insert("a".to_owned(), "sum-a".to_owned(), block.clone(), 4);
        cache.insert("b".to_owned(), "sum-b".to_owned(), block.clone(), 4);
        assert_eq!(cache.usage(), (8, 8));

        assert!(cache.get("a", "sum-a").is_some());
        cache.insert("c".to_owned(), "sum-c".to_owned(), block.clone(), 4);
        assert!(
            cache.get("a", "sum-a").is_some(),
            "recently used entry should stay"
        );
        assert!(
            cache.get("b", "sum-b").is_none(),
            "least recently used entry should evict"
        );
        assert!(cache.get("c", "sum-c").is_some());
        assert_eq!(cache.usage(), (8, 8));

        assert!(
            cache.get("a", "different-sum").is_none(),
            "a cached object must not be reused for different manifest content"
        );

        cache.insert("oversize".to_owned(), "sum-oversize".to_owned(), block, 9);
        assert!(cache.get("oversize", "sum-oversize").is_none());
        assert_eq!(cache.usage(), (8, 8));
    }
}

fn split_sst_entries(entries: Vec<CheckpointEntry>) -> EngineResult<CheckpointEntryBlocks> {
    if entries.is_empty() {
        return Ok(Vec::new());
    }
    let mut blocks = Vec::new();
    let mut block = Vec::new();
    let mut block_bytes = 0_usize;
    for entry in entries {
        let entry_bytes = serde_json::to_vec(&entry)
            .map_err(|error| EngineError::new("XX001", format!("size SST entry: {error}")))?
            .len();
        if !block.is_empty() && block_bytes.saturating_add(entry_bytes) > TARGET_SST_BLOCK_BYTES {
            blocks.push(std::mem::take(&mut block));
            block_bytes = 0;
        }
        block_bytes = block_bytes.saturating_add(entry_bytes);
        block.push(entry);
    }
    blocks.push(block);
    Ok(blocks)
}

fn split_index_entries(mut entries: Vec<SstIndexEntry>) -> EngineResult<Vec<Vec<SstIndexEntry>>> {
    if entries.is_empty() {
        return Ok(Vec::new());
    }
    entries.sort_unstable_by(|left, right| {
        left.key
            .cmp(&right.key)
            .then_with(|| left.row_key.cmp(&right.row_key))
    });
    let mut blocks = Vec::new();
    let mut block = Vec::new();
    let mut block_bytes = 0_usize;
    for entry in entries {
        let entry_bytes = serde_json::to_vec(&entry)
            .map_err(|error| EngineError::new("XX001", format!("size index SST entry: {error}")))?
            .len();
        if !block.is_empty() && block_bytes.saturating_add(entry_bytes) > TARGET_SST_BLOCK_BYTES {
            blocks.push(std::mem::take(&mut block));
            block_bytes = 0;
        }
        block_bytes = block_bytes.saturating_add(entry_bytes);
        block.push(entry);
    }
    blocks.push(block);
    Ok(blocks)
}

#[cfg(test)]
mod tests {
    use super::{bloom_filter_might_contain, build_bloom_filter};

    #[test]
    fn bloom_filter_has_no_false_negatives_for_nine_unaligned_keys() {
        let keys = [
            b"alpha".as_slice(),
            b"bravo".as_slice(),
            b"charlie".as_slice(),
            b"delta".as_slice(),
            b"echo".as_slice(),
            b"foxtrot".as_slice(),
            b"golf".as_slice(),
            b"hotel".as_slice(),
            b"india".as_slice(),
        ];
        assert_eq!(keys.len(), 9);
        assert_ne!(keys.len() * 10 % 8, 0);
        let filter = build_bloom_filter(keys.iter().copied(), 7);

        for key in keys {
            assert!(bloom_filter_might_contain(&filter, 7, key));
        }
    }

    #[test]
    fn empty_and_legacy_bloom_filters_are_conservative() {
        assert!(bloom_filter_might_contain(&[], 7, b"missing"));
        assert!(bloom_filter_might_contain(&[0_u8; 8], 0, b"missing"));
        assert!(build_bloom_filter(std::iter::empty(), 7).is_empty());
        assert!(build_bloom_filter([b"key".as_slice()].into_iter(), 0).is_empty());
    }
}
