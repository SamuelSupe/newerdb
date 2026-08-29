use std::{
    fs,
    path::{Path, PathBuf},
    time::Duration,
};

use chrono::Utc;
use newerdb_engine::{
    BootstrapIdentity, Engine, EngineError, EngineResult, IndexState, Privilege, Row, Session,
    StatementResult, Value,
};
use newerdb_sql::{Statement, parse_one};
use newerdb_storage::{
    CLOCK_SKEW_MS, DatabaseStore, FaultInjector, FaultOperation, GarbageCollector, IndexMutation,
    InstanceDescriptor, InstanceStore, LEASE_TTL_MS, ObjectKind, RowMutation, SnapshotStore,
    Storage, StorageConfig, StorageMetrics, StorageMetricsSnapshot, SystemStore, WalBatch,
    build_operator, build_storage, database_head_key, decode_envelope, decode_object,
    encode_object, manifest_key, system_manifest_key, system_sst_key, system_wal_key,
};
use sha2::{Digest, Sha256};
use uuid::Uuid;

struct TempFs {
    root: PathBuf,
}

impl TempFs {
    fn new() -> Self {
        let root = std::env::temp_dir().join(format!("newerdb-engine-durable-{}", Uuid::new_v4()));
        fs::create_dir_all(&root).expect("temporary durable storage root should be created");
        Self { root }
    }

    fn path(&self) -> &Path {
        &self.root
    }
}

impl Drop for TempFs {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

fn parse(sql: &str) -> Statement {
    parse_one(sql).unwrap_or_else(|error| panic!("{sql} should parse: {error}"))
}

fn checksum(bytes: &[u8]) -> String {
    let mut digest = Sha256::new();
    digest.update(bytes);
    hex::encode(digest.finalize())
}

async fn rewrite_active_manifest_without_row_bloom(storage: &Storage, database_id: Uuid) -> String {
    let database = DatabaseStore::from_storage(storage.clone(), database_id.to_string())
        .expect("database store should initialize");
    let mut head = database
        .head()
        .await
        .expect("database head should be readable");
    let current_pointer = head
        .manifest
        .as_ref()
        .expect("database head should reference a manifest")
        .clone();
    let current = storage
        .read_object(&current_pointer.key)
        .await
        .expect("current manifest should be readable");
    let envelope = decode_envelope(&current.data).expect("current manifest envelope should decode");
    let mut payload: serde_json::Value =
        serde_json::from_slice(&envelope.payload).expect("current manifest JSON should decode");
    for file in payload
        .get_mut("files")
        .and_then(serde_json::Value::as_array_mut)
        .expect("manifest should contain files")
    {
        let object = file
            .as_object_mut()
            .expect("manifest file should be a JSON object");
        object.remove("bloom_filter");
        object.remove("bloom_hashes");
    }
    let legacy_payload = serde_json::to_vec(&payload).expect("legacy manifest JSON should encode");
    let legacy_id = format!("legacy-v1-{}", Uuid::now_v7());
    let legacy_key = manifest_key(&database_id.to_string(), &legacy_id);
    let legacy = storage
        .put_immutable(&legacy_key, ObjectKind::Manifest, &legacy_payload)
        .await
        .expect("legacy manifest should be persisted");

    let pointer = head
        .manifest
        .as_mut()
        .expect("database head should reference a manifest");
    pointer.key.clone_from(&legacy_key);
    pointer.checksum = checksum(&legacy.data);
    storage
        .operator()
        .write(
            &database_head_key(&database_id.to_string()),
            encode_object(ObjectKind::DatabaseHead, &head)
                .expect("legacy database head should encode"),
        )
        .await
        .expect("legacy database head should be activated");
    legacy_key
}

async fn execute(
    engine: &Engine,
    session: &mut Session,
    sql: &str,
) -> EngineResult<StatementResult> {
    let statement = parse(sql);
    engine.execute(session, &statement, &[]).await
}

async fn execute_with_parameters(
    engine: &Engine,
    session: &mut Session,
    sql: &str,
    parameters: &[Value],
) -> EngineResult<StatementResult> {
    let statement = parse(sql);
    engine.execute(session, &statement, parameters).await
}

fn query_rows(result: StatementResult) -> Vec<Row> {
    match result {
        StatementResult::Query { rows, .. } => rows,
        StatementResult::Command { tag, .. } => panic!("expected query, got {tag}"),
        StatementResult::QuerySpilled { .. } => {
            panic!("expected materialized query, got spilled query")
        }
    }
}

fn assert_sqlstate(error: &EngineError, sqlstate: &str) {
    assert_eq!(error.sqlstate, sqlstate, "unexpected engine error: {error}");
}

async fn read_manifest(storage: &Storage, database_id: Uuid) -> newerdb_storage::Manifest {
    let store = DatabaseStore::from_storage(storage.clone(), database_id.to_string())
        .expect("database store should initialize");
    let head = store
        .head()
        .await
        .expect("database head should be readable");
    let manifest_key = head
        .manifest
        .expect("checkpoint head should reference a manifest")
        .key;
    let bytes = storage
        .read_object(&manifest_key)
        .await
        .expect("manifest should be readable")
        .data;
    decode_object::<newerdb_storage::Manifest>(ObjectKind::Manifest, &bytes)
        .expect("manifest should decode")
}

async fn read_system_manifest(
    storage: &Storage,
) -> (newerdb_storage::SystemHead, newerdb_storage::Manifest) {
    let head = SystemStore::from_storage(storage.clone())
        .head()
        .await
        .expect("system head should be readable");
    let pointer = head
        .manifest
        .as_ref()
        .expect("system head should reference a catalog manifest");
    let bytes = storage
        .read_object(&pointer.key)
        .await
        .expect("system catalog manifest should be readable")
        .data;
    let manifest = decode_object::<newerdb_storage::Manifest>(ObjectKind::Manifest, &bytes)
        .expect("system catalog manifest should decode");
    (head, manifest)
}

async fn manifest_file_count(storage: &Storage, database_id: Uuid) -> usize {
    read_manifest(storage, database_id).await.files.len()
}

async fn setup_large_lazy_checkpoint() -> (TempFs, StorageConfig, Uuid) {
    let temp_fs = TempFs::new();
    let storage_config = StorageConfig::fs(temp_fs.path());
    InstanceStore::new(
        build_operator(&storage_config).expect("filesystem operator should initialize"),
    )
    .expect("instance store should initialize")
    .init(InstanceDescriptor::new("lazy-sst-read-test"))
    .await
    .expect("fresh filesystem should initialize the instance descriptor");

    let engine_a = Engine::recover(
        build_storage(&storage_config).expect("node A storage should initialize"),
        "node-a",
        BootstrapIdentity::default(),
    )
    .await
    .expect("node A should recover the durable catalog");
    let mut session_a = engine_a
        .open_session(1, "NEWERDB", "test_user")
        .await
        .expect("node A session should open");
    execute(
        &engine_a,
        &mut session_a,
        "CREATE TABLE lazy_rows (id BIGINT PRIMARY KEY, note TEXT NOT NULL)",
    )
    .await
    .expect("lazy table should be created");

    let mut parameters = Vec::with_capacity(8);
    for (id, letter) in [(1_i64, 'a'), (2, 'b'), (3, 'c'), (4, 'd')] {
        parameters.push(Value::BigInt(id));
        parameters.push(Value::String(letter.to_string().repeat(2_500_000)));
    }
    execute_with_parameters(
        &engine_a,
        &mut session_a,
        "INSERT INTO lazy_rows VALUES ($1, $2), ($3, $4), ($5, $6), ($7, $8)",
        &parameters,
    )
    .await
    .expect("large rows should commit");
    engine_a
        .checkpoint_all()
        .await
        .expect("checkpoint should persist multiple SST blocks");
    let database_id = engine_a
        .catalog_snapshot()
        .await
        .database("NEWERDB")
        .expect("catalog should contain NEWERDB")
        .id;
    (temp_fs, storage_config, database_id)
}

async fn setup_empty_durable_engine(
    instance_name: &str,
) -> (TempFs, StorageConfig, Engine, StorageMetrics) {
    let temp_fs = TempFs::new();
    let storage_config = StorageConfig::fs(temp_fs.path());
    InstanceStore::new(
        build_operator(&storage_config).expect("filesystem operator should initialize"),
    )
    .expect("instance store should initialize")
    .init(InstanceDescriptor::new(instance_name))
    .await
    .expect("fresh filesystem should initialize the instance descriptor");

    let storage = build_storage(&storage_config).expect("durable storage should initialize");
    let metrics = storage.metrics();
    let engine = Engine::recover(storage, "node-a", BootstrapIdentity::default())
        .await
        .expect("durable engine should recover");
    (temp_fs, storage_config, engine, metrics)
}

async fn setup_large_index_checkpoint(
    index_before_checkpoint: bool,
) -> (TempFs, StorageConfig, Engine, Uuid, Uuid, Uuid) {
    setup_large_index_checkpoint_with_definition(
        index_before_checkpoint,
        "indexed_sst_token",
        "token",
        true,
    )
    .await
}

async fn setup_large_index_checkpoint_with_definition(
    index_before_checkpoint: bool,
    index_name: &str,
    index_columns: &str,
    id_is_primary_key: bool,
) -> (TempFs, StorageConfig, Engine, Uuid, Uuid, Uuid) {
    let temp_fs = TempFs::new();
    let storage_config = StorageConfig::fs(temp_fs.path());
    InstanceStore::new(
        build_operator(&storage_config).expect("filesystem operator should initialize"),
    )
    .expect("instance store should initialize")
    .init(InstanceDescriptor::new("secondary-index-sst-test"))
    .await
    .expect("fresh filesystem should initialize the instance descriptor");

    let engine_a = Engine::recover(
        build_storage(&storage_config).expect("node A storage should initialize"),
        "node-a",
        BootstrapIdentity::default(),
    )
    .await
    .expect("node A should recover the durable catalog");
    let mut session_a = engine_a
        .open_session(1, "NEWERDB", "test_user")
        .await
        .expect("node A session should open");
    let table_definition = if id_is_primary_key {
        "id BIGINT PRIMARY KEY, token TEXT NOT NULL, note TEXT NOT NULL"
    } else {
        "id BIGINT NOT NULL, token TEXT NOT NULL, note TEXT NOT NULL"
    };
    execute(
        &engine_a,
        &mut session_a,
        &format!("CREATE TABLE indexed_sst_rows ({table_definition})"),
    )
    .await
    .expect("indexed SST table should be created");
    if index_before_checkpoint {
        execute(
            &engine_a,
            &mut session_a,
            &format!("CREATE INDEX {index_name} ON indexed_sst_rows ({index_columns})"),
        )
        .await
        .expect("secondary index should be ready before checkpoint");
    }

    let rows = [
        (1_i64, "old", 'a'),
        (2, "keep", 'b'),
        (3, "delete-me", 'c'),
        (4, "filler", 'd'),
    ];
    let mut parameters = Vec::with_capacity(rows.len() * 3);
    for (id, token, letter) in rows {
        parameters.push(Value::BigInt(id));
        parameters.push(Value::String(token.to_owned()));
        parameters.push(Value::String(letter.to_string().repeat(2_500_000)));
    }
    execute_with_parameters(
        &engine_a,
        &mut session_a,
        "INSERT INTO indexed_sst_rows VALUES ($1, $2, $3), ($4, $5, $6), ($7, $8, $9), ($10, $11, $12)",
        &parameters,
    )
    .await
    .expect("large indexed rows should commit");
    engine_a
        .checkpoint_all()
        .await
        .expect("indexed rows should checkpoint into multiple SST blocks");
    if !index_before_checkpoint {
        execute(
            &engine_a,
            &mut session_a,
            &format!("CREATE INDEX {index_name} ON indexed_sst_rows ({index_columns})"),
        )
        .await
        .expect("secondary index should be ready after checkpoint");
    }

    let catalog = engine_a.catalog_snapshot().await;
    let database = catalog
        .database("NEWERDB")
        .expect("catalog should contain NEWERDB");
    let table = &database.schemas["PUBLIC"].tables["INDEXED_SST_ROWS"];
    let index_id = table
        .indexes
        .get(&index_name.to_uppercase())
        .expect("secondary index should be in the catalog")
        .id;
    (
        temp_fs,
        storage_config,
        engine_a,
        database.id,
        table.id,
        index_id,
    )
}

async fn setup_lazy_foreign_key_checkpoint(
    child_present: bool,
) -> (TempFs, StorageConfig, Uuid, Uuid, Uuid) {
    let temp_fs = TempFs::new();
    let storage_config = StorageConfig::fs(temp_fs.path());
    InstanceStore::new(
        build_operator(&storage_config).expect("filesystem operator should initialize"),
    )
    .expect("instance store should initialize")
    .init(InstanceDescriptor::new("lazy-foreign-key-test"))
    .await
    .expect("fresh filesystem should initialize the instance descriptor");

    let engine_a = Engine::recover(
        build_storage(&storage_config).expect("node A storage should initialize"),
        "node-a",
        BootstrapIdentity::default(),
    )
    .await
    .expect("node A should recover the durable catalog");
    let mut session_a = engine_a
        .open_session(1, "NEWERDB", "test_user")
        .await
        .expect("node A session should open");
    execute(
        &engine_a,
        &mut session_a,
        "CREATE TABLE lazy_fk_parents (id BIGINT PRIMARY KEY, label TEXT NOT NULL, padding TEXT NOT NULL)",
    )
    .await
    .expect("lazy parent table should be created");
    execute(
        &engine_a,
        &mut session_a,
        "CREATE TABLE lazy_fk_children (id BIGINT PRIMARY KEY, parent_id BIGINT REFERENCES lazy_fk_parents(id), note TEXT NOT NULL)",
    )
    .await
    .expect("lazy child table should be created");

    let rows = [(1_i64, 'a'), (2, 'b'), (3, 'c'), (4, 'd')];
    let mut parameters = Vec::with_capacity(rows.len() * 3);
    for (id, letter) in rows {
        parameters.push(Value::BigInt(id));
        parameters.push(Value::String(format!("parent-{id}")));
        parameters.push(Value::String(letter.to_string().repeat(2_500_000)));
    }
    execute_with_parameters(
        &engine_a,
        &mut session_a,
        "INSERT INTO lazy_fk_parents VALUES ($1, $2, $3), ($4, $5, $6), ($7, $8, $9), ($10, $11, $12)",
        &parameters,
    )
    .await
    .expect("large lazy parent rows should commit");
    if child_present {
        execute(
            &engine_a,
            &mut session_a,
            "INSERT INTO lazy_fk_children VALUES (1, 2, 'existing child')",
        )
        .await
        .expect("existing lazy child row should commit");
    }
    engine_a
        .checkpoint_all()
        .await
        .expect("parent and child rows should checkpoint");

    let catalog = engine_a.catalog_snapshot().await;
    let database = catalog
        .database("NEWERDB")
        .expect("catalog should contain NEWERDB");
    let schema = &database.schemas["PUBLIC"];
    let parent_id = schema.tables["LAZY_FK_PARENTS"].id;
    let child_id = schema.tables["LAZY_FK_CHILDREN"].id;
    (temp_fs, storage_config, database.id, parent_id, child_id)
}

async fn assert_lazy_point_selects(
    engine: &Engine,
    session: &mut Session,
    metrics: &StorageMetrics,
    baseline: StorageMetricsSnapshot,
    sst_count: usize,
) -> StorageMetricsSnapshot {
    assert_eq!(
        query_rows(
            execute(engine, session, "SELECT id FROM lazy_rows WHERE id = 1")
                .await
                .expect("point SELECT should succeed"),
        ),
        vec![vec![Value::BigInt(1)]]
    );
    let after_select = metrics.snapshot();
    let select_reads = after_select.reads - baseline.reads;
    assert!(select_reads > 0 && select_reads < sst_count as u64);
    assert_eq!(
        after_select.block_cache_misses - baseline.block_cache_misses,
        1,
        "the first complete primary-key lookup should miss the block cache"
    );
    assert_eq!(
        after_select.block_cache_hits, baseline.block_cache_hits,
        "the first complete primary-key lookup should not report a cache hit"
    );
    assert_eq!(
        query_rows(
            execute(engine, session, "SELECT id FROM lazy_rows WHERE id = 1")
                .await
                .expect("repeated point SELECT should succeed"),
        ),
        vec![vec![Value::BigInt(1)]]
    );
    let after_repeat = metrics.snapshot();
    assert_eq!(after_repeat.reads, after_select.reads);
    assert_eq!(
        after_repeat.block_cache_misses, after_select.block_cache_misses,
        "a repeated primary-key lookup should not miss the block cache"
    );
    assert_eq!(
        after_repeat.block_cache_hits - after_select.block_cache_hits,
        1,
        "a repeated primary-key lookup should hit the block cache"
    );
    after_select
}

async fn assert_lazy_point_dml(
    engine: &Engine,
    session: &mut Session,
    metrics: &StorageMetrics,
    after_select: StorageMetricsSnapshot,
) -> StorageMetricsSnapshot {
    execute(engine, session, "BEGIN")
        .await
        .expect("UPDATE transaction should begin");
    assert_eq!(
        query_rows(
            execute(
                engine,
                session,
                "UPDATE lazy_rows SET note = note WHERE id = 2 RETURNING id",
            )
            .await
            .expect("point UPDATE should succeed"),
        ),
        vec![vec![Value::BigInt(2)]]
    );
    let after_update = metrics.snapshot();
    assert_eq!(after_update.reads - after_select.reads, 1);
    execute(engine, session, "ROLLBACK")
        .await
        .expect("UPDATE transaction should roll back");

    execute(engine, session, "BEGIN")
        .await
        .expect("DELETE transaction should begin");
    assert_eq!(
        query_rows(
            execute(
                engine,
                session,
                "DELETE FROM lazy_rows WHERE id = 3 RETURNING id",
            )
            .await
            .expect("point DELETE should succeed"),
        ),
        vec![vec![Value::BigInt(3)]]
    );
    let after_delete = metrics.snapshot();
    assert_eq!(after_delete.reads - after_update.reads, 1);
    execute(engine, session, "ROLLBACK")
        .await
        .expect("DELETE transaction should roll back");
    after_delete
}

#[allow(clippy::too_many_lines)]
#[tokio::test]
async fn durable_engine_recovers_committed_rows_and_fences_stale_node() {
    let temp_fs = TempFs::new();
    let storage_config = StorageConfig::fs(temp_fs.path());

    let instance_operator =
        build_operator(&storage_config).expect("filesystem operator should initialize");
    InstanceStore::new(instance_operator)
        .expect("instance store should initialize")
        .init(InstanceDescriptor::new("durable-recovery-test"))
        .await
        .expect("fresh filesystem should initialize the instance descriptor");

    let storage_a = build_storage(&storage_config).expect("node A storage should initialize");
    let bootstrap = BootstrapIdentity {
        username: Some("admin".to_owned()),
        password: Some("admin-password".to_owned()),
    };
    let engine_a = Engine::recover(storage_a, "node-a", bootstrap)
        .await
        .expect("node A should recover and acquire the lease");
    assert!(
        engine_a
            .catalog_snapshot()
            .await
            .users
            .contains_key("ADMIN")
    );
    engine_a
        .authenticate("admin", "admin-password")
        .await
        .expect("bootstrap admin should authenticate on node A");
    assert_eq!(engine_a.fencing_epoch().await, Some(1));

    let mut session_a = engine_a
        .open_session(1, "NEWERDB", "admin")
        .await
        .expect("node A session should open");
    execute(
        &engine_a,
        &mut session_a,
        "CREATE TABLE durable_rows (id BIGINT PRIMARY KEY, note TEXT NOT NULL)",
    )
    .await
    .expect("durable table creation should succeed");
    execute(&engine_a, &mut session_a, "BEGIN")
        .await
        .expect("durable transaction should begin");
    execute(
        &engine_a,
        &mut session_a,
        "INSERT INTO durable_rows VALUES (1, 'committed on node A')",
    )
    .await
    .expect("durable insert should succeed");
    execute(&engine_a, &mut session_a, "COMMIT")
        .await
        .expect("durable transaction should commit");
    assert!(
        engine_a.wal_tail_bytes() > 0,
        "durable commit should expose a non-empty WAL tail"
    );

    engine_a
        .checkpoint_all()
        .await
        .expect("checkpoint should persist the first committed row as SST");
    assert_eq!(
        engine_a.wal_tail_bytes(),
        0,
        "successful checkpoint should acknowledge the WAL tail"
    );

    execute(&engine_a, &mut session_a, "BEGIN")
        .await
        .expect("tail transaction should begin");
    execute(
        &engine_a,
        &mut session_a,
        "INSERT INTO durable_rows VALUES (2, 'committed after checkpoint')",
    )
    .await
    .expect("tail insert should succeed");
    execute(&engine_a, &mut session_a, "COMMIT")
        .await
        .expect("tail transaction should commit");
    assert!(
        engine_a.wal_tail_bytes() > 0,
        "post-checkpoint commit should expose a WAL tail"
    );

    let takeover_at = Utc::now().timestamp_millis() + LEASE_TTL_MS + CLOCK_SKEW_MS + 1;
    let storage_b = build_storage(&storage_config).expect("node B storage should initialize");
    let engine_b = Engine::recover_at(
        storage_b,
        "node-b",
        BootstrapIdentity::default(),
        takeover_at,
    )
    .await
    .expect("node B should take over after the simulated lease expiry");
    assert!(
        engine_b.wal_tail_bytes() > 0,
        "recovery should reconstruct the uncheckpointed WAL tail estimate"
    );
    assert_eq!(engine_b.fencing_epoch().await, Some(2));
    assert_eq!(engine_a.fencing_epoch().await, Some(1));

    execute(&engine_a, &mut session_a, "BEGIN")
        .await
        .expect("stale node can begin an in-memory transaction before commit fencing");
    execute(
        &engine_a,
        &mut session_a,
        "INSERT INTO durable_rows VALUES (3, 'must not commit')",
    )
    .await
    .expect("stale node mutation should be accepted before durable commit validation");
    let error = execute(&engine_a, &mut session_a, "COMMIT")
        .await
        .expect_err("stale node must be fenced at durable commit");
    assert_sqlstate(&error, "57P03");
    assert!(error.retryable);

    drop(session_a);
    drop(engine_a);

    assert!(
        engine_b
            .catalog_snapshot()
            .await
            .users
            .contains_key("ADMIN")
    );
    engine_b
        .authenticate("admin", "admin-password")
        .await
        .expect("recovered bootstrap admin should authenticate on node B");
    let mut session_b = engine_b
        .open_session(2, "NEWERDB", "admin")
        .await
        .expect("node B session should open");
    assert_eq!(
        query_rows(
            execute(
                &engine_b,
                &mut session_b,
                "SELECT id, note FROM durable_rows ORDER BY id",
            )
            .await
            .expect("node B should query recovered rows"),
        ),
        vec![
            vec![
                Value::BigInt(1),
                Value::String("committed on node A".to_owned()),
            ],
            vec![
                Value::BigInt(2),
                Value::String("committed after checkpoint".to_owned()),
            ],
        ]
    );
}

#[tokio::test]
async fn recovery_fails_closed_when_catalog_database_head_is_missing() {
    let temp_fs = TempFs::new();
    let storage_config = StorageConfig::fs(temp_fs.path());
    let instance_operator =
        build_operator(&storage_config).expect("filesystem operator should initialize");
    InstanceStore::new(instance_operator)
        .expect("instance store should initialize")
        .init(InstanceDescriptor::new("missing-database-head-test"))
        .await
        .expect("fresh filesystem should initialize the instance descriptor");

    let engine_a = Engine::recover(
        build_storage(&storage_config).expect("node A storage should initialize"),
        "node-a",
        BootstrapIdentity::default(),
    )
    .await
    .expect("node A should persist the initial catalog and database head");
    let database_id = engine_a
        .catalog_snapshot()
        .await
        .database("NEWERDB")
        .expect("catalog should reference NEWERDB")
        .id;
    let storage = build_storage(&storage_config).expect("test storage should initialize");
    storage
        .delete_object(&database_head_key(&database_id.to_string()))
        .await
        .expect("test should delete the database head object");

    let takeover_at = Utc::now().timestamp_millis() + LEASE_TTL_MS + CLOCK_SKEW_MS + 1;
    let recovered = Engine::recover_at(
        build_storage(&storage_config).expect("node B storage should initialize"),
        "node-b",
        BootstrapIdentity::default(),
        takeover_at,
    )
    .await;
    assert!(
        recovered.is_err(),
        "recovery must fail closed on a missing head"
    );
}

#[tokio::test]
async fn recovery_fails_closed_when_manifest_sst_is_missing() {
    let temp_fs = TempFs::new();
    let storage_config = StorageConfig::fs(temp_fs.path());
    InstanceStore::new(
        build_operator(&storage_config).expect("filesystem operator should initialize"),
    )
    .expect("instance store should initialize")
    .init(InstanceDescriptor::new("missing-manifest-sst-test"))
    .await
    .expect("fresh filesystem should initialize the instance descriptor");

    let engine_a = Engine::recover(
        build_storage(&storage_config).expect("node A storage should initialize"),
        "node-a",
        BootstrapIdentity::default(),
    )
    .await
    .expect("node A should recover the durable catalog");
    let mut session_a = engine_a
        .open_session(1, "NEWERDB", "test_user")
        .await
        .expect("node A session should open");
    execute(
        &engine_a,
        &mut session_a,
        "CREATE TABLE checkpoint_rows (id BIGINT PRIMARY KEY, note TEXT)",
    )
    .await
    .expect("checkpoint table should be created");
    execute(
        &engine_a,
        &mut session_a,
        "INSERT INTO checkpoint_rows VALUES (1, 'checkpoint')",
    )
    .await
    .expect("checkpoint row should commit");
    engine_a
        .checkpoint_all()
        .await
        .expect("checkpoint should persist a manifest and SST");

    let database_id = engine_a
        .catalog_snapshot()
        .await
        .database("NEWERDB")
        .expect("catalog should reference NEWERDB")
        .id;
    let durable_store = DatabaseStore::from_storage(
        build_storage(&storage_config).expect("test storage should initialize"),
        database_id.to_string(),
    )
    .expect("database store should initialize");
    let head = durable_store
        .head()
        .await
        .expect("database head should be readable");
    let manifest_key = head
        .manifest
        .expect("checkpoint head should reference a manifest")
        .key;
    let manifest_bytes = durable_store
        .storage()
        .operator()
        .read(&manifest_key)
        .await
        .expect("manifest should be readable")
        .to_vec();
    let manifest =
        decode_object::<newerdb_storage::Manifest>(ObjectKind::Manifest, &manifest_bytes)
            .expect("manifest should decode");
    let sst_key = manifest
        .files
        .first()
        .expect("checkpoint manifest should reference an SST")
        .key
        .clone();
    durable_store
        .storage()
        .delete_object(&sst_key)
        .await
        .expect("test should delete the manifest-referenced SST");

    let recovered = Engine::recover_at(
        build_storage(&storage_config).expect("node B storage should initialize"),
        "node-b",
        BootstrapIdentity::default(),
        Utc::now().timestamp_millis() + LEASE_TTL_MS + CLOCK_SKEW_MS + 1,
    )
    .await
    .expect_err("recovery must fail closed when a manifest SST is missing");
    assert_sqlstate(&recovered, "XX001");
}

#[tokio::test]
async fn fresh_recovery_lazily_reads_candidate_sst_blocks_for_point_dml() {
    let (_temp_fs, storage_config, database_id) = setup_large_lazy_checkpoint().await;
    let storage_b = build_storage(&storage_config).expect("node B storage should initialize");
    let metrics = storage_b.metrics();
    let engine_b = Engine::recover_at(
        storage_b.clone(),
        "node-b",
        BootstrapIdentity::default(),
        Utc::now().timestamp_millis() + LEASE_TTL_MS + CLOCK_SKEW_MS + 1,
    )
    .await
    .expect("fresh node B recovery should succeed");
    let sst_count = manifest_file_count(&storage_b, database_id).await;
    assert!(
        sst_count >= 2,
        "checkpoint should produce multiple SST blocks"
    );
    let baseline = metrics.snapshot();
    let mut session_b = engine_b
        .open_session(2, "NEWERDB", "test_user")
        .await
        .expect("node B session should open");
    let after_select =
        assert_lazy_point_selects(&engine_b, &mut session_b, &metrics, baseline, sst_count).await;
    let after_dml = assert_lazy_point_dml(&engine_b, &mut session_b, &metrics, after_select).await;

    let before_full_scan = metrics.snapshot();
    let cached_blocks = before_full_scan.block_cache_misses - baseline.block_cache_misses;
    assert!(
        cached_blocks <= sst_count as u64,
        "cached block misses cannot exceed manifest file count"
    );
    let expected_remaining_misses = sst_count as u64 - cached_blocks;
    assert!(
        after_dml.block_cache_misses >= baseline.block_cache_misses,
        "block-cache miss counters should be monotonic"
    );
    assert_eq!(
        query_rows(
            execute(
                &engine_b,
                &mut session_b,
                "SELECT id FROM lazy_rows ORDER BY id",
            )
            .await
            .expect("full table scan should succeed"),
        ),
        vec![
            vec![Value::BigInt(1)],
            vec![Value::BigInt(2)],
            vec![Value::BigInt(3)],
            vec![Value::BigInt(4)],
        ]
    );
    let after_full_scan = metrics.snapshot();
    assert_eq!(
        after_full_scan.reads - before_full_scan.reads,
        expected_remaining_misses,
        "each uncached SST block should issue one object read"
    );
    assert_eq!(
        after_full_scan.block_cache_misses - before_full_scan.block_cache_misses,
        expected_remaining_misses,
        "the first full scan should miss once per remaining SST block"
    );

    let before_second_scan = after_full_scan;
    assert_eq!(
        query_rows(
            execute(
                &engine_b,
                &mut session_b,
                "SELECT id FROM lazy_rows ORDER BY id",
            )
            .await
            .expect("repeated full table scan should succeed"),
        ),
        vec![
            vec![Value::BigInt(1)],
            vec![Value::BigInt(2)],
            vec![Value::BigInt(3)],
            vec![Value::BigInt(4)],
        ]
    );
    let after_second_scan = metrics.snapshot();
    assert_eq!(after_second_scan.reads, before_second_scan.reads);
    assert_eq!(
        after_second_scan.block_cache_misses,
        before_second_scan.block_cache_misses
    );
    assert_eq!(
        after_second_scan.block_cache_hits - before_second_scan.block_cache_hits,
        sst_count as u64,
        "a repeated full table scan should hit every cached SST block"
    );
}

#[tokio::test]
#[allow(clippy::too_many_lines)]
async fn fresh_recovery_prunes_secondary_index_sst_blocks_for_equality_lookup() {
    let (_temp_fs, storage_config, _engine_a, database_id, table_id, index_id) =
        setup_large_index_checkpoint(true).await;
    let storage_b = build_storage(&storage_config).expect("node B storage should initialize");
    let manifest = read_manifest(&storage_b, database_id).await;
    assert!(
        manifest.files.len() >= 2,
        "indexed checkpoint should produce multiple SST blocks"
    );
    let summaries = manifest
        .index_summaries
        .iter()
        .filter(|summary| summary.index_id == index_id.to_string())
        .collect::<Vec<_>>();
    let index_files = manifest
        .index_files
        .iter()
        .filter(|file| file.index_id == index_id.to_string())
        .collect::<Vec<_>>();
    assert!(
        !index_files.is_empty(),
        "READY index must have physical SSTs"
    );
    assert!(index_files.iter().all(|file| {
        file.table_id == table_id.to_string() && file.level == 1 && file.entry_count > 0
    }));
    assert_eq!(
        summaries.len(),
        manifest.files.len(),
        "READY index should have one summary for every checkpoint SST"
    );
    for file in &manifest.files {
        let file_summaries = summaries
            .iter()
            .filter(|summary| summary.file_key == file.key)
            .collect::<Vec<_>>();
        assert_eq!(file_summaries.len(), 1);
        let summary = file_summaries[0];
        assert_eq!(summary.table_id, table_id.to_string());
        assert_eq!(summary.index_id, index_id.to_string());
        assert!(summary.min_key.is_some());
        assert!(summary.max_key.is_some());
    }

    let metrics = storage_b.metrics();
    let engine_b = Engine::recover_at(
        storage_b,
        "node-b",
        BootstrapIdentity::default(),
        Utc::now().timestamp_millis() + LEASE_TTL_MS + CLOCK_SKEW_MS + 1,
    )
    .await
    .expect("fresh node B recovery should succeed");
    let baseline = metrics.snapshot();
    let mut session_b = engine_b
        .open_session(2, "NEWERDB", "test_user")
        .await
        .expect("node B session should open");
    assert_eq!(
        query_rows(
            execute(
                &engine_b,
                &mut session_b,
                "SELECT id FROM indexed_sst_rows WHERE token = 'keep'",
            )
            .await
            .expect("secondary-index equality lookup should succeed"),
        ),
        vec![vec![Value::BigInt(2)]]
    );
    let after_first = metrics.snapshot();
    let first_reads = after_first.reads - baseline.reads;
    assert_eq!(
        first_reads,
        index_files.len() as u64 + 1,
        "the physical index and one matching row SST should be read"
    );
    assert!(first_reads < manifest.files.len() as u64 + index_files.len() as u64);
    assert_eq!(
        after_first.block_cache_misses - baseline.block_cache_misses,
        1,
        "only the matching row SST should enter the row-block cache"
    );
    assert_eq!(after_first.block_cache_hits, baseline.block_cache_hits);

    assert_eq!(
        query_rows(
            execute(
                &engine_b,
                &mut session_b,
                "SELECT id FROM indexed_sst_rows WHERE token = 'keep'",
            )
            .await
            .expect("repeated secondary-index lookup should succeed"),
        ),
        vec![vec![Value::BigInt(2)]]
    );
    let after_repeat = metrics.snapshot();
    assert_eq!(
        after_repeat.reads - after_first.reads,
        index_files.len() as u64,
        "a repeated lookup should reread physical index blocks but reuse the matching row SST"
    );
    assert_eq!(
        after_repeat.block_cache_misses,
        after_first.block_cache_misses
    );
    assert_eq!(
        after_repeat.block_cache_hits - after_first.block_cache_hits,
        1,
        "the repeated lookup should hit the matching row block"
    );
}

#[allow(clippy::too_many_lines)]
#[tokio::test]
async fn fresh_recovery_applies_post_checkpoint_secondary_index_wal_mutations() {
    let (_temp_fs, storage_config, engine_a, database_id, table_id, index_id) =
        setup_large_index_checkpoint(true).await;
    let mut session_a = engine_a
        .open_session(3, "NEWERDB", "test_user")
        .await
        .expect("node A mutation session should open");
    execute(
        &engine_a,
        &mut session_a,
        "UPDATE indexed_sst_rows SET token = 'moved' WHERE id = 1",
    )
    .await
    .expect("post-checkpoint UPDATE should commit");
    execute(
        &engine_a,
        &mut session_a,
        "DELETE FROM indexed_sst_rows WHERE id = 3",
    )
    .await
    .expect("post-checkpoint DELETE should commit");

    let storage_b = build_storage(&storage_config).expect("node B storage should initialize");
    let manifest = read_manifest(&storage_b, database_id).await;
    let summaries = manifest
        .index_summaries
        .iter()
        .filter(|summary| summary.index_id == index_id.to_string())
        .collect::<Vec<_>>();
    let index_files = manifest
        .index_files
        .iter()
        .filter(|file| file.index_id == index_id.to_string())
        .collect::<Vec<_>>();
    assert!(!index_files.is_empty());
    assert!(index_files.iter().all(|file| file.level == 1));
    assert_eq!(summaries.len(), manifest.files.len());
    for summary in summaries {
        assert_eq!(summary.table_id, table_id.to_string());
        assert_eq!(summary.index_id, index_id.to_string());
        assert!(
            manifest
                .files
                .iter()
                .any(|file| file.key == summary.file_key)
        );
    }

    let metrics = storage_b.metrics();
    let engine_b = Engine::recover_at(
        storage_b,
        "node-b",
        BootstrapIdentity::default(),
        Utc::now().timestamp_millis() + LEASE_TTL_MS + CLOCK_SKEW_MS + 1,
    )
    .await
    .expect("fresh node B recovery should succeed");
    let baseline = metrics.snapshot();
    let mut session_b = engine_b
        .open_session(4, "NEWERDB", "test_user")
        .await
        .expect("node B query session should open");

    assert_eq!(
        query_rows(
            execute(
                &engine_b,
                &mut session_b,
                "SELECT id FROM indexed_sst_rows WHERE token = 'moved'",
            )
            .await
            .expect("moved equality lookup should succeed"),
        ),
        vec![vec![Value::BigInt(1)]]
    );
    let after_moved = metrics.snapshot();
    assert_eq!(after_moved.reads, baseline.reads);
    assert_eq!(after_moved.block_cache_misses, baseline.block_cache_misses);

    assert_eq!(
        query_rows(
            execute(
                &engine_b,
                &mut session_b,
                "SELECT id FROM indexed_sst_rows WHERE token = 'old'",
            )
            .await
            .expect("old equality lookup should succeed"),
        ),
        Vec::<Row>::new()
    );
    let after_old = metrics.snapshot();
    assert_eq!(
        after_old.reads - after_moved.reads,
        index_files.len() as u64 + 1
    );
    assert_eq!(
        after_old.block_cache_misses - after_moved.block_cache_misses,
        1
    );

    assert_eq!(
        query_rows(
            execute(
                &engine_b,
                &mut session_b,
                "SELECT id FROM indexed_sst_rows WHERE token = 'delete-me'",
            )
            .await
            .expect("deleted equality lookup should succeed"),
        ),
        Vec::<Row>::new()
    );
    let after_delete = metrics.snapshot();
    assert_eq!(
        after_delete.reads - after_old.reads,
        index_files.len() as u64 + 1,
        "the physical index and matching row block should be read"
    );
    assert_eq!(
        after_delete.block_cache_misses - after_old.block_cache_misses,
        1
    );
    assert_eq!(
        after_delete.block_cache_hits - after_old.block_cache_hits,
        0
    );
}

#[tokio::test]
async fn fresh_recovery_loads_all_sst_blocks_when_index_has_no_checkpoint_summaries() {
    let (_temp_fs, storage_config, _engine_a, database_id, table_id, index_id) =
        setup_large_index_checkpoint(false).await;
    let storage_b = build_storage(&storage_config).expect("node B storage should initialize");
    let manifest = read_manifest(&storage_b, database_id).await;
    assert!(manifest.files.len() >= 2);
    assert!(
        manifest
            .index_summaries
            .iter()
            .all(|summary| summary.index_id != index_id.to_string())
    );
    assert!(
        manifest
            .index_files
            .iter()
            .all(|file| file.index_id != index_id.to_string()),
        "a manifest without a physical index must use the legacy row-SST fallback"
    );
    assert!(
        manifest
            .files
            .iter()
            .all(|file| file.table_id == table_id.to_string())
    );

    let metrics = storage_b.metrics();
    let engine_b = Engine::recover_at(
        storage_b,
        "node-b",
        BootstrapIdentity::default(),
        Utc::now().timestamp_millis() + LEASE_TTL_MS + CLOCK_SKEW_MS + 1,
    )
    .await
    .expect("fresh node B recovery should succeed");
    let baseline = metrics.snapshot();
    let mut session_b = engine_b
        .open_session(5, "NEWERDB", "test_user")
        .await
        .expect("node B query session should open");
    assert_eq!(
        query_rows(
            execute(
                &engine_b,
                &mut session_b,
                "SELECT id FROM indexed_sst_rows WHERE token = 'keep'",
            )
            .await
            .expect("conservative equality lookup should succeed"),
        ),
        vec![vec![Value::BigInt(2)]]
    );
    let after_first = metrics.snapshot();
    assert_eq!(
        after_first.reads - baseline.reads,
        manifest.files.len() as u64
    );
    assert_eq!(
        after_first.block_cache_misses - baseline.block_cache_misses,
        manifest.files.len() as u64
    );
    assert_eq!(after_first.block_cache_hits, baseline.block_cache_hits);

    assert_eq!(
        query_rows(
            execute(
                &engine_b,
                &mut session_b,
                "SELECT id FROM indexed_sst_rows WHERE token = 'keep'",
            )
            .await
            .expect("repeated conservative lookup should succeed"),
        ),
        vec![vec![Value::BigInt(2)]]
    );
    let after_repeat = metrics.snapshot();
    assert_eq!(after_repeat.reads, after_first.reads);
    assert_eq!(
        after_repeat.block_cache_misses,
        after_first.block_cache_misses
    );
    assert_eq!(
        after_repeat.block_cache_hits - after_first.block_cache_hits,
        manifest.files.len() as u64
    );
}

#[tokio::test]
async fn composite_secondary_index_requires_all_equalities_for_sst_pruning() {
    let (_temp_fs, storage_config, _engine_a, database_id, table_id, index_id) =
        setup_large_index_checkpoint_with_definition(
            true,
            "indexed_sst_token_id",
            "token, id",
            false,
        )
        .await;
    let storage_b = build_storage(&storage_config).expect("node B storage should initialize");
    let manifest = read_manifest(&storage_b, database_id).await;
    let summaries = manifest
        .index_summaries
        .iter()
        .filter(|summary| summary.index_id == index_id.to_string())
        .collect::<Vec<_>>();
    let index_files = manifest
        .index_files
        .iter()
        .filter(|file| file.index_id == index_id.to_string())
        .collect::<Vec<_>>();
    assert!(!index_files.is_empty());
    assert!(index_files.iter().all(|file| file.level == 1));
    assert_eq!(summaries.len(), manifest.files.len());
    for summary in summaries {
        assert_eq!(summary.table_id, table_id.to_string());
        assert_eq!(summary.index_id, index_id.to_string());
        assert!(
            manifest
                .files
                .iter()
                .any(|file| file.key == summary.file_key)
        );
    }

    let metrics = storage_b.metrics();
    let engine_b = Engine::recover_at(
        storage_b,
        "node-b",
        BootstrapIdentity::default(),
        Utc::now().timestamp_millis() + LEASE_TTL_MS + CLOCK_SKEW_MS + 1,
    )
    .await
    .expect("fresh node B recovery should succeed");
    let baseline = metrics.snapshot();
    let mut session_b = engine_b
        .open_session(6, "NEWERDB", "test_user")
        .await
        .expect("node B query session should open");
    assert_eq!(
        query_rows(
            execute(
                &engine_b,
                &mut session_b,
                "SELECT id FROM indexed_sst_rows WHERE token = 'keep' AND id = 2",
            )
            .await
            .expect("composite equality lookup should succeed"),
        ),
        vec![vec![Value::BigInt(2)]]
    );
    let after_full_key = metrics.snapshot();
    assert_eq!(
        after_full_key.reads - baseline.reads,
        index_files.len() as u64 + 1
    );
    assert_eq!(
        after_full_key.block_cache_misses - baseline.block_cache_misses,
        1
    );

    assert_eq!(
        query_rows(
            execute(
                &engine_b,
                &mut session_b,
                "SELECT id FROM indexed_sst_rows WHERE token = 'keep'",
            )
            .await
            .expect("composite prefix lookup should succeed"),
        ),
        vec![vec![Value::BigInt(2)]]
    );
    let after_prefix = metrics.snapshot();
    assert_eq!(
        after_prefix.reads - after_full_key.reads,
        manifest.files.len() as u64 - 1
    );
    assert_eq!(
        after_prefix.block_cache_misses - after_full_key.block_cache_misses,
        manifest.files.len() as u64 - 1
    );
}

#[tokio::test]
async fn fresh_recovery_point_update_unique_conflict_loads_all_checkpoint_ssts() {
    let (_temp_fs, storage_config, engine_a, database_id, table_id, _index_id) =
        setup_large_index_checkpoint(true).await;
    let mut session_a = engine_a
        .open_session(7, "NEWERDB", "test_user")
        .await
        .expect("node A unique-index session should open");
    execute(
        &engine_a,
        &mut session_a,
        "CREATE UNIQUE INDEX indexed_sst_unique_token ON indexed_sst_rows (token)",
    )
    .await
    .expect("unique index should be created after checkpoint");

    let storage_b = build_storage(&storage_config).expect("node B storage should initialize");
    let manifest = read_manifest(&storage_b, database_id).await;
    assert!(
        manifest.files.len() >= 4,
        "padding should create one SST per row"
    );
    assert!(
        manifest
            .files
            .iter()
            .all(|file| file.table_id == table_id.to_string())
    );
    let metrics = storage_b.metrics();
    let engine_b = Engine::recover_at(
        storage_b,
        "node-b",
        BootstrapIdentity::default(),
        Utc::now().timestamp_millis() + LEASE_TTL_MS + CLOCK_SKEW_MS + 1,
    )
    .await
    .expect("fresh node B recovery should succeed");
    let baseline = metrics.snapshot();
    let mut session_b = engine_b
        .open_session(8, "NEWERDB", "test_user")
        .await
        .expect("node B unique-index session should open");
    let error = execute(
        &engine_b,
        &mut session_b,
        "UPDATE indexed_sst_rows SET token = 'keep' WHERE id = 1",
    )
    .await
    .expect_err("point UPDATE must reject the duplicate UNIQUE value");
    assert_sqlstate(&error, "23505");

    let after_update = metrics.snapshot();
    assert_eq!(
        after_update.reads - baseline.reads,
        manifest.files.len() as u64,
        "UNIQUE validation must load every checkpoint SST"
    );
    assert_eq!(
        after_update.block_cache_misses - baseline.block_cache_misses,
        manifest.files.len() as u64,
        "UNIQUE validation must decode every checkpoint SST"
    );
    assert_eq!(after_update.block_cache_hits, baseline.block_cache_hits);
}

#[tokio::test]
async fn fresh_recovery_insert_child_loads_lazy_parent_for_foreign_key() {
    let (_temp_fs, storage_config, database_id, parent_id, child_id) =
        setup_lazy_foreign_key_checkpoint(false).await;
    let storage_b = build_storage(&storage_config).expect("node B storage should initialize");
    let manifest = read_manifest(&storage_b, database_id).await;
    let parent_files = manifest
        .files
        .iter()
        .filter(|file| file.table_id == parent_id.to_string())
        .count();
    let child_files = manifest
        .files
        .iter()
        .filter(|file| file.table_id == child_id.to_string())
        .count();
    assert!(
        parent_files >= 4,
        "parent padding should create multiple SSTs"
    );
    assert!(
        child_files <= 1,
        "an empty child table may have at most one zero-row checkpoint marker"
    );

    let metrics = storage_b.metrics();
    let engine_b = Engine::recover_at(
        storage_b,
        "node-b",
        BootstrapIdentity::default(),
        Utc::now().timestamp_millis() + LEASE_TTL_MS + CLOCK_SKEW_MS + 1,
    )
    .await
    .expect("fresh node B recovery should succeed");
    let baseline = metrics.snapshot();
    let mut session_b = engine_b
        .open_session(9, "NEWERDB", "test_user")
        .await
        .expect("node B foreign-key session should open");
    match execute(
        &engine_b,
        &mut session_b,
        "INSERT INTO lazy_fk_children VALUES (1, 2, 'new child')",
    )
    .await
    .expect("child INSERT should find the parent in a lazy SST")
    {
        StatementResult::Command { affected_rows, .. } => assert_eq!(affected_rows, 1),
        StatementResult::Query { .. } => panic!("child INSERT should return a command result"),
        StatementResult::QuerySpilled { .. } => {
            panic!("child INSERT should return a command result, got spilled query")
        }
    }
    let after_insert = metrics.snapshot();
    let expected_reads = (parent_files + child_files) as u64;
    let required_cache_loads = parent_files as u64;
    let cache_hits = after_insert.block_cache_hits - baseline.block_cache_hits;
    let cache_misses = after_insert.block_cache_misses - baseline.block_cache_misses;
    assert!(
        after_insert.reads - baseline.reads >= expected_reads,
        "foreign-key validation must access every candidate SST"
    );
    assert_eq!(
        cache_hits + cache_misses,
        required_cache_loads,
        "foreign-key validation must account for every required cache lookup"
    );
    assert!(
        cache_misses > 0,
        "foreign-key validation must load the required parent SSTs"
    );
}

#[tokio::test]
async fn fresh_recovery_delete_parent_rejects_lazy_child_reference() {
    let (_temp_fs, storage_config, database_id, parent_id, child_id) =
        setup_lazy_foreign_key_checkpoint(true).await;
    let storage_b = build_storage(&storage_config).expect("node B storage should initialize");
    let manifest = read_manifest(&storage_b, database_id).await;
    let parent_files = manifest
        .files
        .iter()
        .filter(|file| file.table_id == parent_id.to_string())
        .count();
    let child_files = manifest
        .files
        .iter()
        .filter(|file| file.table_id == child_id.to_string())
        .count();
    assert!(
        parent_files >= 4,
        "parent padding should create multiple SSTs"
    );
    assert_eq!(child_files, 1);

    let metrics = storage_b.metrics();
    let engine_b = Engine::recover_at(
        storage_b,
        "node-b",
        BootstrapIdentity::default(),
        Utc::now().timestamp_millis() + LEASE_TTL_MS + CLOCK_SKEW_MS + 1,
    )
    .await
    .expect("fresh node B recovery should succeed");
    let baseline = metrics.snapshot();
    let mut session_b = engine_b
        .open_session(10, "NEWERDB", "test_user")
        .await
        .expect("node B foreign-key session should open");
    let error = execute(
        &engine_b,
        &mut session_b,
        "DELETE FROM lazy_fk_parents WHERE id = 2",
    )
    .await
    .expect_err("DELETE must reject the referenced lazy parent row");
    assert_sqlstate(&error, "23503");

    let after_delete = metrics.snapshot();
    let expected_loads = child_files as u64 + 1;
    assert_eq!(after_delete.reads - baseline.reads, expected_loads);
    assert_eq!(
        after_delete.block_cache_misses - baseline.block_cache_misses,
        expected_loads
    );
    assert_eq!(after_delete.block_cache_hits, baseline.block_cache_hits);
}

#[tokio::test]
async fn current_checkpoint_evicts_idle_baseline_and_reloads_from_block_cache() {
    let (_temp_fs, _storage_config, engine, metrics) =
        setup_empty_durable_engine("current-checkpoint-lazy-test").await;
    let mut session = engine
        .open_session(1, "NEWERDB", "test_user")
        .await
        .expect("session should open");
    execute(
        &engine,
        &mut session,
        "CREATE TABLE checkpoint_cache_rows (id BIGINT PRIMARY KEY, note TEXT NOT NULL)",
    )
    .await
    .expect("checkpoint table should be created");
    execute(
        &engine,
        &mut session,
        "INSERT INTO checkpoint_cache_rows VALUES (1, 'checkpoint')",
    )
    .await
    .expect("checkpoint row should be committed");
    engine
        .checkpoint_all()
        .await
        .expect("current node checkpoint should succeed");

    let after_checkpoint = metrics.snapshot();
    let (current_before, max_bytes) = engine.sst_block_cache_usage().await;
    assert_eq!(current_before, 0, "checkpoint publication should stay lazy");
    assert_eq!(max_bytes, 2 * 1024 * 1024 * 1024);

    assert_eq!(
        query_rows(
            execute(
                &engine,
                &mut session,
                "SELECT id, note FROM checkpoint_cache_rows WHERE id = 1",
            )
            .await
            .expect("first post-checkpoint lookup should succeed"),
        ),
        vec![vec![
            Value::BigInt(1),
            Value::String("checkpoint".to_owned()),
        ]]
    );
    let after_first_reload = metrics.snapshot();
    assert_eq!(after_first_reload.reads - after_checkpoint.reads, 1);
    assert_eq!(
        after_first_reload.block_cache_misses - after_checkpoint.block_cache_misses,
        1,
        "the first reload should decode one SST block"
    );
    assert_eq!(
        after_first_reload.block_cache_hits, after_checkpoint.block_cache_hits,
        "the first reload should not report a block-cache hit"
    );
    let (current_after, max_bytes) = engine.sst_block_cache_usage().await;
    assert!(
        current_after > 0,
        "decoded SST payload should occupy the cache"
    );
    assert!(current_after <= max_bytes);
    assert_eq!(max_bytes, 2 * 1024 * 1024 * 1024);

    assert_eq!(
        query_rows(
            execute(
                &engine,
                &mut session,
                "SELECT id, note FROM checkpoint_cache_rows WHERE id = 1",
            )
            .await
            .expect("second post-checkpoint lookup should succeed"),
        ),
        vec![vec![
            Value::BigInt(1),
            Value::String("checkpoint".to_owned()),
        ]]
    );
    let after_second_reload = metrics.snapshot();
    assert_eq!(after_second_reload.reads, after_first_reload.reads);
    assert_eq!(
        after_second_reload.block_cache_misses,
        after_first_reload.block_cache_misses
    );
    assert_eq!(
        after_second_reload.block_cache_hits - after_first_reload.block_cache_hits,
        1,
        "the second reload should use the decoded block cache"
    );
}

#[tokio::test]
async fn post_checkpoint_update_delete_survive_eviction_and_reload() {
    let (_temp_fs, _storage_config, engine, metrics) =
        setup_empty_durable_engine("post-checkpoint-mutation-reload-test").await;
    let mut session = engine
        .open_session(1, "NEWERDB", "test_user")
        .await
        .expect("session should open");
    execute(
        &engine,
        &mut session,
        "CREATE TABLE mutation_reload_rows (id BIGINT PRIMARY KEY, note TEXT NOT NULL)",
    )
    .await
    .expect("mutation table should be created");
    execute(
        &engine,
        &mut session,
        "INSERT INTO mutation_reload_rows VALUES (1, 'before'), (2, 'deleted')",
    )
    .await
    .expect("source rows should be committed");
    engine
        .checkpoint_all()
        .await
        .expect("checkpoint should persist source rows");

    execute(&engine, &mut session, "BEGIN")
        .await
        .expect("update transaction should begin");
    execute(
        &engine,
        &mut session,
        "UPDATE mutation_reload_rows SET note = 'after' WHERE id = 1",
    )
    .await
    .expect("post-checkpoint update should succeed");
    execute(&engine, &mut session, "COMMIT")
        .await
        .expect("update transaction should commit");

    execute(&engine, &mut session, "BEGIN")
        .await
        .expect("delete transaction should begin");
    execute(
        &engine,
        &mut session,
        "DELETE FROM mutation_reload_rows WHERE id = 2",
    )
    .await
    .expect("post-checkpoint delete should succeed");
    execute(&engine, &mut session, "COMMIT")
        .await
        .expect("delete transaction should commit");

    // Releasing an idle transaction drops checkpoint-only versions and clears
    // the lazy file markers before the next read rebuilds the runtime.
    execute(&engine, &mut session, "BEGIN")
        .await
        .expect("eviction transaction should begin");
    execute(&engine, &mut session, "ROLLBACK")
        .await
        .expect("eviction transaction should roll back");

    let before_reload = metrics.snapshot();
    let expected = vec![vec![Value::BigInt(1), Value::String("after".to_owned())]];
    assert_eq!(
        query_rows(
            execute(
                &engine,
                &mut session,
                "SELECT id, note FROM mutation_reload_rows ORDER BY id",
            )
            .await
            .expect("first post-mutation reload should succeed"),
        ),
        expected
    );
    let after_first_reload = metrics.snapshot();
    assert_eq!(after_first_reload.reads, before_reload.reads);
    assert_eq!(
        after_first_reload.block_cache_misses,
        before_reload.block_cache_misses
    );
    assert!(
        after_first_reload.block_cache_hits > before_reload.block_cache_hits,
        "post-mutation reload should hit the decoded checkpoint block"
    );

    assert_eq!(
        query_rows(
            execute(
                &engine,
                &mut session,
                "SELECT id, note FROM mutation_reload_rows ORDER BY id",
            )
            .await
            .expect("second post-mutation reload should succeed"),
        ),
        vec![vec![Value::BigInt(1), Value::String("after".to_owned()),]]
    );
    let after_second_reload = metrics.snapshot();
    assert_eq!(after_second_reload.reads, after_first_reload.reads);
    assert_eq!(
        after_second_reload.block_cache_misses,
        after_first_reload.block_cache_misses
    );
    assert!(after_second_reload.block_cache_hits > after_first_reload.block_cache_hits);
}

#[tokio::test]
#[allow(clippy::too_many_lines)]
async fn snapshot_at_checkpoint_sequence_reloads_evicted_baseline() {
    let (_temp_fs, _storage_config, engine, metrics) =
        setup_empty_durable_engine("active-checkpoint-snapshot-test").await;
    let mut writer = engine
        .open_session(1, "NEWERDB", "test_user")
        .await
        .expect("writer session should open");
    execute(
        &engine,
        &mut writer,
        "CREATE TABLE active_checkpoint_rows (id BIGINT PRIMARY KEY, note TEXT NOT NULL)",
    )
    .await
    .expect("active snapshot table should be created");
    execute(
        &engine,
        &mut writer,
        "INSERT INTO active_checkpoint_rows VALUES (1, 'checkpoint')",
    )
    .await
    .expect("active snapshot source row should be committed");

    let mut snapshot = engine
        .open_session(2, "NEWERDB", "test_user")
        .await
        .expect("snapshot session should open");
    execute(&engine, &mut snapshot, "BEGIN")
        .await
        .expect("snapshot transaction should begin");
    assert_eq!(
        query_rows(
            execute(
                &engine,
                &mut snapshot,
                "SELECT id, note FROM active_checkpoint_rows WHERE id = 1",
            )
            .await
            .expect("snapshot should read the baseline row"),
        ),
        vec![vec![
            Value::BigInt(1),
            Value::String("checkpoint".to_owned()),
        ]]
    );

    engine
        .checkpoint_all()
        .await
        .expect("checkpoint with an active snapshot should succeed");
    let before_active_read = metrics.snapshot();
    assert_eq!(
        query_rows(
            execute(
                &engine,
                &mut snapshot,
                "SELECT id, note FROM active_checkpoint_rows WHERE id = 1",
            )
            .await
            .expect("active snapshot should retain the checkpoint baseline"),
        ),
        vec![vec![
            Value::BigInt(1),
            Value::String("checkpoint".to_owned()),
        ]]
    );
    let after_active_read = metrics.snapshot();
    assert_eq!(after_active_read.reads - before_active_read.reads, 1);
    assert_eq!(
        after_active_read.block_cache_hits,
        before_active_read.block_cache_hits
    );
    assert_eq!(
        after_active_read.block_cache_misses - before_active_read.block_cache_misses,
        1,
        "a snapshot at the checkpoint sequence may reload the durable baseline"
    );

    execute(&engine, &mut snapshot, "ROLLBACK")
        .await
        .expect("snapshot transaction should end");
    let before_reload = metrics.snapshot();
    assert_eq!(
        query_rows(
            execute(
                &engine,
                &mut snapshot,
                "SELECT id, note FROM active_checkpoint_rows WHERE id = 1",
            )
            .await
            .expect("released snapshot should reload the checkpoint row"),
        ),
        vec![vec![
            Value::BigInt(1),
            Value::String("checkpoint".to_owned()),
        ]]
    );
    let after_reload = metrics.snapshot();
    assert_eq!(after_reload.reads, before_reload.reads);
    assert_eq!(
        after_reload.block_cache_misses,
        before_reload.block_cache_misses
    );
    assert_eq!(
        after_reload.block_cache_hits - before_reload.block_cache_hits,
        1,
        "the read after snapshot release should reuse the decoded checkpoint block"
    );
}

#[tokio::test]
async fn older_snapshot_delays_checkpoint_baseline_eviction() {
    let (_temp_fs, _storage_config, engine, metrics) =
        setup_empty_durable_engine("older-checkpoint-snapshot-test").await;
    let mut writer = engine
        .open_session(1, "NEWERDB", "test_user")
        .await
        .expect("writer session should open");
    execute(
        &engine,
        &mut writer,
        "CREATE TABLE older_checkpoint_rows (id BIGINT PRIMARY KEY, note TEXT NOT NULL)",
    )
    .await
    .expect("older snapshot table should be created");
    execute(
        &engine,
        &mut writer,
        "INSERT INTO older_checkpoint_rows VALUES (1, 'before')",
    )
    .await
    .expect("older snapshot source row should be committed");

    let mut snapshot = engine
        .open_session(2, "NEWERDB", "test_user")
        .await
        .expect("snapshot session should open");
    execute(&engine, &mut snapshot, "BEGIN")
        .await
        .expect("snapshot transaction should begin");
    execute(
        &engine,
        &mut writer,
        "UPDATE older_checkpoint_rows SET note = 'after' WHERE id = 1",
    )
    .await
    .expect("newer row version should commit");

    engine
        .checkpoint_all()
        .await
        .expect("checkpoint with an older snapshot should succeed");
    let before_read = metrics.snapshot();
    assert_eq!(
        query_rows(
            execute(
                &engine,
                &mut snapshot,
                "SELECT id, note FROM older_checkpoint_rows WHERE id = 1",
            )
            .await
            .expect("older snapshot should retain its visible row"),
        ),
        vec![vec![Value::BigInt(1), Value::String("before".to_owned())]]
    );
    let after_read = metrics.snapshot();
    assert_eq!(
        after_read.reads, before_read.reads,
        "an older snapshot must keep its pre-checkpoint runtime version"
    );

    execute(&engine, &mut snapshot, "ROLLBACK")
        .await
        .expect("older snapshot should end");
    assert_eq!(
        query_rows(
            execute(
                &engine,
                &mut snapshot,
                "SELECT id, note FROM older_checkpoint_rows WHERE id = 1",
            )
            .await
            .expect("fresh read should see the checkpointed update"),
        ),
        vec![vec![Value::BigInt(1), Value::String("after".to_owned())]]
    );
}

#[tokio::test]
async fn close_session_releases_snapshot_and_reloads_checkpoint_baseline() {
    let (_temp_fs, _storage_config, engine, metrics) =
        setup_empty_durable_engine("close-session-checkpoint-test").await;
    let mut writer = engine
        .open_session(1, "NEWERDB", "test_user")
        .await
        .expect("writer session should open");
    execute(
        &engine,
        &mut writer,
        "CREATE TABLE close_session_rows (id BIGINT PRIMARY KEY, note TEXT NOT NULL)",
    )
    .await
    .expect("close-session table should be created");
    execute(
        &engine,
        &mut writer,
        "INSERT INTO close_session_rows VALUES (1, 'checkpoint')",
    )
    .await
    .expect("close-session source row should be committed");
    engine
        .checkpoint_all()
        .await
        .expect("checkpoint should persist the close-session baseline");

    let mut session = engine
        .open_session(2, "NEWERDB", "test_user")
        .await
        .expect("explicit session should open");
    execute(&engine, &mut session, "BEGIN")
        .await
        .expect("explicit transaction should begin");
    let before_active_load = metrics.snapshot();
    assert_eq!(
        query_rows(
            execute(
                &engine,
                &mut session,
                "SELECT id, note FROM close_session_rows WHERE id = 1",
            )
            .await
            .expect("explicit session should load the checkpoint baseline"),
        ),
        vec![vec![
            Value::BigInt(1),
            Value::String("checkpoint".to_owned()),
        ]]
    );
    let after_active_load = metrics.snapshot();
    assert_eq!(
        after_active_load.reads - before_active_load.reads,
        1,
        "the active session should read the checkpoint block once"
    );
    assert_eq!(
        after_active_load.block_cache_misses - before_active_load.block_cache_misses,
        1,
        "the active session should decode the checkpoint block once"
    );

    engine
        .close_session(session)
        .await
        .expect("closing the explicit session should release its snapshot");

    let mut reloaded_session = engine
        .open_session(3, "NEWERDB", "test_user")
        .await
        .expect("reload session should open");
    let before_reload = metrics.snapshot();
    assert_eq!(
        query_rows(
            execute(
                &engine,
                &mut reloaded_session,
                "SELECT id, note FROM close_session_rows WHERE id = 1",
            )
            .await
            .expect("next lookup should reload the checkpoint baseline"),
        ),
        vec![vec![
            Value::BigInt(1),
            Value::String("checkpoint".to_owned()),
        ]]
    );
    let after_reload = metrics.snapshot();
    assert_eq!(after_reload.reads, before_reload.reads);
    assert_eq!(
        after_reload.block_cache_misses,
        before_reload.block_cache_misses
    );
    assert_eq!(
        after_reload.block_cache_hits - before_reload.block_cache_hits,
        1,
        "closing the session should force the next lookup through the block cache"
    );
}

#[allow(clippy::too_many_lines)]
#[tokio::test]
async fn durable_index_mutations_share_wal_transactions_with_rows() {
    let temp_fs = TempFs::new();
    let storage_config = StorageConfig::fs(temp_fs.path());
    let instance_operator =
        build_operator(&storage_config).expect("filesystem operator should initialize");
    InstanceStore::new(instance_operator)
        .expect("instance store should initialize")
        .init(InstanceDescriptor::new("durable-index-wal-test"))
        .await
        .expect("fresh filesystem should initialize the instance descriptor");

    let engine_a = Engine::recover(
        build_storage(&storage_config).expect("node A storage should initialize"),
        "node-a",
        BootstrapIdentity {
            username: Some("admin".to_owned()),
            password: Some("admin-password".to_owned()),
        },
    )
    .await
    .expect("node A should recover and acquire the lease");
    let mut session_a = engine_a
        .open_session(1, "NEWERDB", "admin")
        .await
        .expect("node A session should open");
    execute(
        &engine_a,
        &mut session_a,
        "CREATE TABLE durable_index_rows (id BIGINT PRIMARY KEY, token TEXT NOT NULL, note TEXT NOT NULL)",
    )
    .await
    .expect("indexed table should succeed");
    execute(
        &engine_a,
        &mut session_a,
        "CREATE INDEX durable_index_token ON durable_index_rows (token)",
    )
    .await
    .expect("secondary index should succeed");

    let catalog = engine_a.catalog_snapshot().await;
    let database = catalog.database("NEWERDB").expect("database should exist");
    let database_id = database.id;
    let table = &database.schemas["PUBLIC"].tables["DURABLE_INDEX_ROWS"];
    let index_id = table
        .indexes
        .get("DURABLE_INDEX_TOKEN")
        .expect("secondary index should be in the catalog")
        .id
        .to_string();

    execute(
        &engine_a,
        &mut session_a,
        "INSERT INTO durable_index_rows VALUES (1, 'one', 'first'), (2, 'two', 'second')",
    )
    .await
    .expect("insert should commit");
    execute(
        &engine_a,
        &mut session_a,
        "UPDATE durable_index_rows SET token = 'one-updated', note = 'updated' WHERE id = 1",
    )
    .await
    .expect("update should commit");
    execute(
        &engine_a,
        &mut session_a,
        "DELETE FROM durable_index_rows WHERE id = 2",
    )
    .await
    .expect("delete should commit");

    let durable_store = DatabaseStore::from_storage(
        build_storage(&storage_config).expect("durable storage should reopen"),
        database_id.to_string(),
    )
    .expect("database store should initialize");
    let head = durable_store
        .head()
        .await
        .expect("database head should be readable");
    let head_pointer = head
        .wal
        .clone()
        .expect("database head should point at the committed WAL");

    let mut pointer = Some(head_pointer.clone());
    let mut reachable_batches = Vec::new();
    while let Some(pointer_value) = pointer {
        let encoded = durable_store
            .storage()
            .operator()
            .read(&pointer_value.key)
            .await
            .expect("head-reachable WAL should be readable")
            .to_vec();
        let batch: WalBatch = decode_object(ObjectKind::WalBatch, &encoded)
            .expect("head-reachable WAL should decode");
        assert_eq!(batch.sequence, pointer_value.sequence);
        assert_eq!(batch.fencing_epoch, pointer_value.fencing_epoch);
        pointer = batch.previous.clone();
        reachable_batches.push(batch);
    }
    reachable_batches.reverse();
    assert_eq!(reachable_batches.len(), 3);
    assert_eq!(reachable_batches.last().unwrap().sequence, head.sequence);

    let recovery = durable_store
        .recover()
        .await
        .expect("database recovery should follow the authoritative WAL chain");
    assert_eq!(recovery.batches, reachable_batches);
    assert_eq!(recovery.transactions.len(), 3);

    let insert = &recovery.transactions[0];
    assert_eq!(insert.row_mutations.len(), 2);
    assert_eq!(insert.index_mutations.len(), 2);
    for (row_mutation, index_mutation) in insert.row_mutations.iter().zip(&insert.index_mutations) {
        let (row_key, row_kind) = match row_mutation {
            RowMutation::Put { key, .. } => (key, "put"),
            RowMutation::Delete { .. } => panic!("insert transaction must contain row puts"),
        };
        match index_mutation {
            IndexMutation::Put {
                index,
                row_key: indexed_row_key,
                ..
            } => {
                assert_eq!(index, &index_id);
                assert_eq!(indexed_row_key, row_key);
            }
            IndexMutation::Delete { .. } => {
                panic!("{row_kind} row must have a matching index put")
            }
        }
    }

    let update = &recovery.transactions[1];
    assert_eq!(update.row_mutations.len(), 1);
    assert_eq!(update.index_mutations.len(), 2);
    let update_row_key = match &update.row_mutations[0] {
        RowMutation::Put { key, .. } => key,
        RowMutation::Delete { .. } => panic!("update transaction must contain a row put"),
    };
    let mut update_index_kinds = Vec::new();
    for index_mutation in &update.index_mutations {
        match index_mutation {
            IndexMutation::Delete { index, row_key, .. } => {
                assert_eq!(index, &index_id);
                assert_eq!(row_key, update_row_key);
                update_index_kinds.push("delete");
            }
            IndexMutation::Put { index, row_key, .. } => {
                assert_eq!(index, &index_id);
                assert_eq!(row_key, update_row_key);
                update_index_kinds.push("put");
            }
        }
    }
    update_index_kinds.sort_unstable();
    assert_eq!(update_index_kinds, ["delete", "put"]);

    let delete = &recovery.transactions[2];
    assert_eq!(delete.row_mutations.len(), 1);
    assert_eq!(delete.index_mutations.len(), 1);
    let delete_row_key = match &delete.row_mutations[0] {
        RowMutation::Delete { key, .. } => key,
        RowMutation::Put { .. } => panic!("delete transaction must contain a row delete"),
    };
    match &delete.index_mutations[0] {
        IndexMutation::Delete { index, row_key, .. } => {
            assert_eq!(index, &index_id);
            assert_eq!(row_key, delete_row_key);
        }
        IndexMutation::Put { .. } => panic!("delete transaction must contain an index delete"),
    }

    let engine_b = Engine::recover_at(
        build_storage(&storage_config).expect("node B storage should initialize"),
        "node-b",
        BootstrapIdentity::default(),
        Utc::now().timestamp_millis() + LEASE_TTL_MS + CLOCK_SKEW_MS + 1,
    )
    .await
    .expect("node B should recover the durable index WAL chain");
    let catalog_b = engine_b.catalog_snapshot().await;
    let recovered_index_id = catalog_b
        .database("NEWERDB")
        .expect("recovered database should exist")
        .schemas["PUBLIC"]
        .tables["DURABLE_INDEX_ROWS"]
        .indexes["DURABLE_INDEX_TOKEN"]
        .id
        .to_string();
    assert_eq!(recovered_index_id, index_id);
    let mut session_b = engine_b
        .open_session(2, "NEWERDB", "admin")
        .await
        .expect("node B session should open");
    assert_eq!(
        query_rows(
            execute(
                &engine_b,
                &mut session_b,
                "SELECT id, token, note FROM durable_index_rows ORDER BY id",
            )
            .await
            .expect("node B should return the final recovered rows"),
        ),
        vec![vec![
            Value::BigInt(1),
            Value::String("one-updated".to_owned()),
            Value::String("updated".to_owned()),
        ]]
    );
}

#[tokio::test]
async fn incremental_checkpoint_retains_l1_and_applies_l0_changes_after_recovery() {
    let (_temp_fs, storage_config, engine_a, database_id, table_id, _index_id) =
        setup_large_index_checkpoint(true).await;
    let storage_a = build_storage(&storage_config).expect("node A storage should reopen");
    let first_manifest = read_manifest(&storage_a, database_id).await;
    let first_l1_keys = first_manifest
        .files
        .iter()
        .filter(|file| file.table_id == table_id.to_string() && file.level == 1)
        .map(|file| file.key.clone())
        .collect::<std::collections::HashSet<_>>();
    assert!(first_l1_keys.len() >= 4);
    assert!(
        first_manifest
            .files
            .iter()
            .all(|file| file.table_id == table_id.to_string() && file.level == 1)
    );

    let mut session_a = engine_a
        .open_session(11, "NEWERDB", "test_user")
        .await
        .expect("incremental checkpoint session should open");
    execute(
        &engine_a,
        &mut session_a,
        "UPDATE indexed_sst_rows SET token = 'moved' WHERE id = 1",
    )
    .await
    .expect("incremental UPDATE should commit");
    execute(
        &engine_a,
        &mut session_a,
        "DELETE FROM indexed_sst_rows WHERE id = 3",
    )
    .await
    .expect("incremental DELETE should commit");
    execute(
        &engine_a,
        &mut session_a,
        "INSERT INTO indexed_sst_rows VALUES (5, 'new', 'new row')",
    )
    .await
    .expect("incremental INSERT should commit");
    engine_a
        .checkpoint_all()
        .await
        .expect("incremental checkpoint should publish L0 changes");

    let storage_b = build_storage(&storage_config).expect("node B storage should initialize");
    let second_manifest = read_manifest(&storage_b, database_id).await;
    assert!(second_manifest.wal_sequence > first_manifest.wal_sequence);
    let second_l1_keys = second_manifest
        .files
        .iter()
        .filter(|file| file.table_id == table_id.to_string() && file.level == 1)
        .map(|file| file.key.clone())
        .collect::<std::collections::HashSet<_>>();
    assert_eq!(second_l1_keys, first_l1_keys);
    let l0_files = second_manifest
        .files
        .iter()
        .filter(|file| file.table_id == table_id.to_string() && file.level == 0)
        .collect::<Vec<_>>();
    assert!(!l0_files.is_empty());
    assert_eq!(
        l0_files.iter().map(|file| file.row_count).sum::<u64>(),
        3,
        "incremental L0 must contain update, delete, and insert entries"
    );

    let engine_b = Engine::recover_at(
        storage_b,
        "node-b",
        BootstrapIdentity::default(),
        Utc::now().timestamp_millis() + LEASE_TTL_MS + CLOCK_SKEW_MS + 1,
    )
    .await
    .expect("fresh recovery should load the L1 plus L0 manifest");
    let mut session_b = engine_b
        .open_session(12, "NEWERDB", "test_user")
        .await
        .expect("fresh recovery session should open");
    assert_eq!(
        query_rows(
            execute(
                &engine_b,
                &mut session_b,
                "SELECT id, token FROM indexed_sst_rows ORDER BY id",
            )
            .await
            .expect("fresh recovery should merge L1 and L0 rows"),
        ),
        vec![
            vec![Value::BigInt(1), Value::String("moved".to_owned())],
            vec![Value::BigInt(2), Value::String("keep".to_owned())],
            vec![Value::BigInt(4), Value::String("filler".to_owned())],
            vec![Value::BigInt(5), Value::String("new".to_owned())],
        ]
    );
}

#[tokio::test]
#[allow(clippy::too_many_lines)]
async fn fresh_recovery_uses_l0_row_bloom_to_prune_an_absent_point_key() {
    let (_temp_fs, storage_config, engine_a, _metrics) =
        setup_empty_durable_engine("l0-row-bloom-recovery-test").await;
    let mut session_a = engine_a
        .open_session(111, "NEWERDB", "test_user")
        .await
        .expect("L0 Bloom session should open");
    execute(
        &engine_a,
        &mut session_a,
        "CREATE TABLE l0_bloom_rows (id BIGINT PRIMARY KEY, note TEXT NOT NULL)",
    )
    .await
    .expect("L0 Bloom table should be created");
    execute(
        &engine_a,
        &mut session_a,
        "INSERT INTO l0_bloom_rows VALUES (1, 'baseline-low'), (100, 'baseline-high')",
    )
    .await
    .expect("baseline rows should commit");
    let catalog = engine_a.catalog_snapshot().await;
    let database_id = catalog
        .database("NEWERDB")
        .expect("database should exist")
        .id;
    let table_id = catalog
        .database("NEWERDB")
        .expect("database should exist")
        .schemas["PUBLIC"]
        .tables["L0_BLOOM_ROWS"]
        .id;
    drop(catalog);
    engine_a
        .checkpoint_all()
        .await
        .expect("baseline checkpoint should succeed");

    execute(
        &engine_a,
        &mut session_a,
        "UPDATE l0_bloom_rows SET note = 'updated-low' WHERE id = 1",
    )
    .await
    .expect("low-key update should commit");
    execute(
        &engine_a,
        &mut session_a,
        "UPDATE l0_bloom_rows SET note = 'updated-high' WHERE id = 100",
    )
    .await
    .expect("high-key update should commit");
    engine_a
        .checkpoint_all()
        .await
        .expect("incremental L0 checkpoint should succeed");

    let storage_b = build_storage(&storage_config).expect("fresh storage should initialize");
    let manifest = read_manifest(&storage_b, database_id).await;
    let l1_files = manifest
        .files
        .iter()
        .filter(|file| file.table_id == table_id.to_string() && file.level == 1)
        .collect::<Vec<_>>();
    let l0_files = manifest
        .files
        .iter()
        .filter(|file| file.table_id == table_id.to_string() && file.level == 0)
        .collect::<Vec<_>>();
    assert_eq!(l1_files.len(), 1, "baseline should have one L1 SST");
    assert_eq!(l0_files.len(), 1, "both updates should share one L0 SST");
    let l0 = l0_files[0];
    assert!(
        l0.min_key.as_ref().is_some_and(|minimum| {
            l0.max_key.as_ref().is_some_and(|maximum| minimum < maximum)
        }),
        "the L0 SST should span the absent point key"
    );
    let absent_key =
        serde_json::to_vec(&vec![Value::BigInt(101)]).expect("absent primary key should encode");
    assert!(
        l0.min_key
            .as_ref()
            .is_some_and(|minimum| absent_key.as_slice() >= minimum.as_slice())
            && l0
                .max_key
                .as_ref()
                .is_some_and(|maximum| absent_key.as_slice() <= maximum.as_slice()),
        "the absent key must fall inside the L0 range so only Bloom can prune it"
    );
    assert!(!l0.bloom_filter.is_empty());
    assert!(l0.bloom_hashes > 0);

    let metrics = storage_b.metrics();
    let engine_b = Engine::recover_at(
        storage_b,
        "node-l0-row-bloom",
        BootstrapIdentity::default(),
        Utc::now().timestamp_millis() + LEASE_TTL_MS + CLOCK_SKEW_MS + 1,
    )
    .await
    .expect("fresh recovery should load the L0 Bloom manifest");
    let baseline = metrics.snapshot();
    let mut session_b = engine_b
        .open_session(112, "NEWERDB", "test_user")
        .await
        .expect("fresh L0 Bloom session should open");

    assert_eq!(
        query_rows(
            execute(
                &engine_b,
                &mut session_b,
                "SELECT id FROM l0_bloom_rows WHERE id = 101",
            )
            .await
            .expect("absent point lookup should succeed"),
        ),
        Vec::<Row>::new()
    );
    let after_absent = metrics.snapshot();
    assert_eq!(
        after_absent.reads - baseline.reads,
        l1_files.len() as u64,
        "the explicit miss should read the range-only L1 SST but skip the L0 SST by Bloom"
    );
    assert_eq!(
        after_absent.block_cache_misses - baseline.block_cache_misses,
        l1_files.len() as u64
    );

    assert_eq!(
        query_rows(
            execute(
                &engine_b,
                &mut session_b,
                "SELECT id, note FROM l0_bloom_rows WHERE id = 100",
            )
            .await
            .expect("L0 point hit should succeed"),
        ),
        vec![vec![
            Value::BigInt(100),
            Value::String("updated-high".to_owned())
        ]]
    );
    let after_hit = metrics.snapshot();
    assert_eq!(
        after_hit.reads - after_absent.reads,
        l0_files.len() as u64,
        "a matching L0 key should read its SST after the Bloom-pruned miss"
    );
    assert_eq!(
        after_hit.block_cache_misses - after_absent.block_cache_misses,
        l0_files.len() as u64
    );
}

#[tokio::test]
async fn fresh_recovery_accepts_v1_manifest_without_row_bloom_fields() {
    let (_temp_fs, storage_config, engine_a, _metrics) =
        setup_empty_durable_engine("legacy-v1-manifest-recovery-test").await;
    let mut session_a = engine_a
        .open_session(113, "NEWERDB", "test_user")
        .await
        .expect("legacy manifest session should open");
    execute(
        &engine_a,
        &mut session_a,
        "CREATE TABLE legacy_manifest_rows (id BIGINT PRIMARY KEY, note TEXT NOT NULL)",
    )
    .await
    .expect("legacy manifest table should be created");
    execute(
        &engine_a,
        &mut session_a,
        "INSERT INTO legacy_manifest_rows VALUES (1, 'legacy-row')",
    )
    .await
    .expect("legacy manifest row should commit");
    let database_id = engine_a
        .catalog_snapshot()
        .await
        .database("NEWERDB")
        .expect("database should exist")
        .id;
    engine_a
        .checkpoint_all()
        .await
        .expect("legacy manifest baseline checkpoint should succeed");
    drop(session_a);
    drop(engine_a);

    let storage_a = build_storage(&storage_config).expect("legacy storage should initialize");
    let legacy_key = rewrite_active_manifest_without_row_bloom(&storage_a, database_id).await;
    let legacy_bytes = storage_a
        .read_object(&legacy_key)
        .await
        .expect("legacy manifest should be readable")
        .data;
    let legacy_envelope = decode_envelope(&legacy_bytes).expect("legacy envelope should decode");
    let legacy_json: serde_json::Value =
        serde_json::from_slice(&legacy_envelope.payload).expect("legacy JSON should decode");
    let first_file = legacy_json["files"][0]
        .as_object()
        .expect("legacy manifest file should be an object");
    assert!(!first_file.contains_key("bloom_filter"));
    assert!(!first_file.contains_key("bloom_hashes"));

    let storage_b = build_storage(&storage_config).expect("fresh legacy storage should open");
    let metrics = storage_b.metrics();
    let engine_b = Engine::recover_at(
        storage_b,
        "node-legacy-v1-manifest",
        BootstrapIdentity::default(),
        Utc::now().timestamp_millis() + LEASE_TTL_MS + CLOCK_SKEW_MS + 1,
    )
    .await
    .expect("fresh recovery should accept a v1 manifest without Bloom fields");
    let baseline = metrics.snapshot();
    let mut session_b = engine_b
        .open_session(114, "NEWERDB", "test_user")
        .await
        .expect("fresh legacy manifest session should open");
    assert_eq!(
        query_rows(
            execute(
                &engine_b,
                &mut session_b,
                "SELECT id, note FROM legacy_manifest_rows WHERE id = 1",
            )
            .await
            .expect("legacy manifest point lookup should succeed"),
        ),
        vec![vec![
            Value::BigInt(1),
            Value::String("legacy-row".to_owned())
        ]]
    );
    let after = metrics.snapshot();
    assert_eq!(after.reads - baseline.reads, 1);
    assert_eq!(after.block_cache_misses - baseline.block_cache_misses, 1);
}

#[tokio::test]
async fn concurrent_cold_point_reads_share_one_sst_object_read() {
    let (_temp_fs, storage_config, _database_id) = setup_large_lazy_checkpoint().await;
    let storage = build_storage(&storage_config).expect("concurrent-read storage should open");
    let metrics = storage.metrics();
    let engine = Engine::recover_at(
        storage,
        "node-concurrent-cold-read",
        BootstrapIdentity::default(),
        Utc::now().timestamp_millis() + LEASE_TTL_MS + CLOCK_SKEW_MS + 1,
    )
    .await
    .expect("fresh recovery should load the concurrent-read table");
    let baseline = metrics.snapshot();
    let mut first_session = engine
        .open_session(115, "NEWERDB", "test_user")
        .await
        .expect("first concurrent session should open");
    let mut second_session = engine
        .open_session(116, "NEWERDB", "test_user")
        .await
        .expect("second concurrent session should open");
    let (first, second) = tokio::join!(
        execute(
            &engine,
            &mut first_session,
            "SELECT id FROM lazy_rows WHERE id = 1",
        ),
        execute(
            &engine,
            &mut second_session,
            "SELECT id FROM lazy_rows WHERE id = 1",
        )
    );
    assert_eq!(
        query_rows(first.expect("first concurrent cold read should succeed")),
        vec![vec![Value::BigInt(1)]]
    );
    assert_eq!(
        query_rows(second.expect("second concurrent cold read should succeed")),
        vec![vec![Value::BigInt(1)]]
    );
    let after = metrics.snapshot();
    assert_eq!(
        after.reads - baseline.reads,
        1,
        "concurrent cold misses for one SST should perform one physical object read"
    );
    assert_eq!(after.block_cache_misses - baseline.block_cache_misses, 1);
    assert_eq!(after.block_cache_hits - baseline.block_cache_hits, 1);
}

#[tokio::test]
#[allow(clippy::too_many_lines)]
async fn incremental_checkpoint_secondary_index_merges_l0_overlays_and_l1_pruning() {
    let (_temp_fs, storage_config, engine_a, database_id, table_id, index_id) =
        setup_large_index_checkpoint(true).await;
    let storage_a = build_storage(&storage_config).expect("node A storage should reopen");
    let first_manifest = read_manifest(&storage_a, database_id).await;
    let first_l1_files = first_manifest
        .files
        .iter()
        .filter(|file| file.table_id == table_id.to_string() && file.level == 1)
        .map(|file| file.key.clone())
        .collect::<std::collections::HashSet<_>>();

    let mut session_a = engine_a
        .open_session(13, "NEWERDB", "test_user")
        .await
        .expect("secondary-index incremental session should open");
    execute(
        &engine_a,
        &mut session_a,
        "UPDATE indexed_sst_rows SET token = 'moved' WHERE id = 1",
    )
    .await
    .expect("indexed incremental UPDATE should commit");
    execute(
        &engine_a,
        &mut session_a,
        "DELETE FROM indexed_sst_rows WHERE id = 3",
    )
    .await
    .expect("indexed incremental DELETE should commit");
    execute(
        &engine_a,
        &mut session_a,
        "INSERT INTO indexed_sst_rows VALUES (5, 'new', 'new row')",
    )
    .await
    .expect("indexed incremental INSERT should commit");
    let wide_index_key_a = format!("za{}", "a".repeat(600_000));
    let wide_index_key_b = format!("zb{}", "b".repeat(600_000));
    execute_with_parameters(
        &engine_a,
        &mut session_a,
        "INSERT INTO indexed_sst_rows VALUES (6, $1, 'wide index key a'), (7, $2, 'wide index key b')",
        &[
            Value::String(wide_index_key_a),
            Value::String(wide_index_key_b),
        ],
    )
    .await
    .expect("wide index keys should create unrelated L0 index blocks");
    engine_a
        .checkpoint_all()
        .await
        .expect("indexed incremental checkpoint should publish L0");

    let storage_b = build_storage(&storage_config).expect("node B storage should initialize");
    let manifest = read_manifest(&storage_b, database_id).await;
    let l0_files = manifest
        .files
        .iter()
        .filter(|file| file.table_id == table_id.to_string() && file.level == 0)
        .collect::<Vec<_>>();
    assert!(!l0_files.is_empty());
    assert_eq!(
        manifest
            .files
            .iter()
            .filter(|file| file.table_id == table_id.to_string() && file.level == 1)
            .map(|file| file.key.clone())
            .collect::<std::collections::HashSet<_>>(),
        first_l1_files
    );
    let summaries = manifest
        .index_summaries
        .iter()
        .filter(|summary| summary.index_id == index_id.to_string())
        .collect::<Vec<_>>();
    assert!(summaries.len() >= first_l1_files.len());
    for summary in summaries {
        assert_eq!(summary.table_id, table_id.to_string());
        assert!(
            manifest
                .files
                .iter()
                .any(|file| file.key == summary.file_key)
        );
    }
    let index_files = manifest
        .index_files
        .iter()
        .filter(|file| file.index_id == index_id.to_string())
        .collect::<Vec<_>>();
    let index_l0_files = index_files
        .iter()
        .filter(|file| file.level == 0)
        .collect::<Vec<_>>();
    assert!(
        index_l0_files.len() >= 3,
        "wide index keys should split the L0 index overlay into multiple blocks"
    );
    assert!(index_files.iter().any(|file| file.level == 1));
    assert_eq!(
        index_l0_files
            .iter()
            .map(|file| file.entry_count)
            .sum::<u64>(),
        6,
        "index L0 must contain the UPDATE delete/put pair, DELETE, and three INSERTs"
    );

    let metrics = storage_b.metrics();
    let engine_b = Engine::recover_at(
        storage_b,
        "node-b",
        BootstrapIdentity::default(),
        Utc::now().timestamp_millis() + LEASE_TTL_MS + CLOCK_SKEW_MS + 1,
    )
    .await
    .expect("fresh recovery should load the indexed L1 plus L0 manifest");
    let baseline = metrics.snapshot();
    let mut session_b = engine_b
        .open_session(14, "NEWERDB", "test_user")
        .await
        .expect("indexed fresh recovery session should open");

    assert_eq!(
        query_rows(
            execute(
                &engine_b,
                &mut session_b,
                "SELECT id FROM indexed_sst_rows WHERE token = 'moved'",
            )
            .await
            .expect("new index value should find the updated row"),
        ),
        vec![vec![Value::BigInt(1)]]
    );
    let after_moved = metrics.snapshot();
    let moved_reads = after_moved.reads - baseline.reads;
    assert_eq!(
        moved_reads, 3,
        "new index value should read only its matching index block, L1 baseline block, and L0 overlay block"
    );
    assert_eq!(
        after_moved.block_cache_misses - baseline.block_cache_misses,
        2,
        "only the matching L1 and L0 row blocks should enter the row-block cache"
    );

    assert!(
        query_rows(
            execute(
                &engine_b,
                &mut session_b,
                "SELECT id FROM indexed_sst_rows WHERE token = 'old'",
            )
            .await
            .expect("old index value lookup should succeed")
        )
        .is_empty(),
        "old index value must not resurrect the updated row"
    );
    let after_old = metrics.snapshot();
    let old_reads = after_old.reads - after_moved.reads;
    assert!(old_reads > 0 && old_reads < manifest.files.len() as u64);

    assert!(
        query_rows(
            execute(
                &engine_b,
                &mut session_b,
                "SELECT id FROM indexed_sst_rows WHERE token = 'delete-me'",
            )
            .await
            .expect("deleted index value lookup should succeed")
        )
        .is_empty(),
        "deleted index value must not resurrect the deleted row"
    );
    assert_eq!(
        query_rows(
            execute(
                &engine_b,
                &mut session_b,
                "SELECT id FROM indexed_sst_rows WHERE token = 'new'",
            )
            .await
            .expect("new inserted index value lookup should succeed"),
        ),
        vec![vec![Value::BigInt(5)]]
    );
}

#[tokio::test]
#[allow(clippy::too_many_lines)]
async fn serializable_snapshot_reads_unloaded_l1_after_incremental_checkpoint() {
    let (_temp_fs, storage_config, database_id) = setup_large_lazy_checkpoint().await;
    let storage_b = build_storage(&storage_config).expect("node B storage should initialize");
    let first_manifest = read_manifest(&storage_b, database_id).await;
    let table_id = first_manifest
        .files
        .first()
        .expect("lazy checkpoint should contain table files")
        .table_id
        .clone();
    let first_l1_files = first_manifest
        .files
        .iter()
        .filter(|file| file.table_id == table_id && file.level == 1)
        .count();
    assert!(first_l1_files >= 4, "baseline should span multiple L1 SSTs");
    assert!(
        first_manifest
            .files
            .iter()
            .all(|file| file.table_id == table_id && file.level == 1)
    );

    let metrics = storage_b.metrics();
    let engine_b = Engine::recover_at(
        storage_b,
        "node-b",
        BootstrapIdentity::default(),
        Utc::now().timestamp_millis() + LEASE_TTL_MS + CLOCK_SKEW_MS + 1,
    )
    .await
    .expect("fresh recovery should load the baseline manifest");
    let baseline = metrics.snapshot();
    let mut snapshot = engine_b
        .open_session(20, "NEWERDB", "test_user")
        .await
        .expect("serializable snapshot session should open");
    execute(
        &engine_b,
        &mut snapshot,
        "BEGIN ISOLATION LEVEL SERIALIZABLE",
    )
    .await
    .expect("serializable snapshot should begin");
    assert_eq!(
        query_rows(
            execute(
                &engine_b,
                &mut snapshot,
                "SELECT id FROM lazy_rows WHERE id = 1",
            )
            .await
            .expect("snapshot should load one baseline SST"),
        ),
        vec![vec![Value::BigInt(1)]]
    );
    let after_snapshot_load = metrics.snapshot();
    assert_eq!(after_snapshot_load.reads - baseline.reads, 1);
    assert_eq!(
        after_snapshot_load.block_cache_misses - baseline.block_cache_misses,
        1
    );

    let mut writer = engine_b
        .open_session(21, "NEWERDB", "test_user")
        .await
        .expect("writer session should open");
    execute(
        &engine_b,
        &mut writer,
        "UPDATE lazy_rows SET note = 'writer-update' WHERE id = 2",
    )
    .await
    .expect("writer should commit an incremental update");
    engine_b
        .checkpoint_all()
        .await
        .expect("incremental checkpoint should preserve the active snapshot");

    let checkpoint_storage =
        build_storage(&storage_config).expect("checkpoint manifest storage should initialize");
    let second_manifest = read_manifest(&checkpoint_storage, database_id).await;
    assert_eq!(
        second_manifest
            .files
            .iter()
            .filter(|file| file.table_id == table_id && file.level == 1)
            .count(),
        first_l1_files
    );
    assert!(
        second_manifest
            .files
            .iter()
            .any(|file| file.table_id == table_id && file.level == 0)
    );

    let before_unloaded_read = metrics.snapshot();
    assert_eq!(
        query_rows(
            execute(
                &engine_b,
                &mut snapshot,
                "SELECT id FROM lazy_rows WHERE id = 4",
            )
            .await
            .expect("old snapshot should load an as-yet-unloaded L1 SST"),
        ),
        vec![vec![Value::BigInt(4)]]
    );
    let after_unloaded_read = metrics.snapshot();
    assert_eq!(
        after_unloaded_read.reads - before_unloaded_read.reads,
        1,
        "the old snapshot should load only the other row's SST"
    );
    assert_eq!(
        after_unloaded_read.block_cache_misses - before_unloaded_read.block_cache_misses,
        1
    );

    execute(&engine_b, &mut snapshot, "ROLLBACK")
        .await
        .expect("serializable snapshot should finish");
}

#[tokio::test]
#[allow(clippy::too_many_lines)]
async fn automatic_l0_compaction_carries_to_l3_and_preserves_tombstones() {
    let (_temp_fs, storage_config, engine_a, database_id, table_id, index_id) =
        setup_large_index_checkpoint(true).await;
    let initial = read_manifest(
        &build_storage(&storage_config).expect("initial storage should reopen"),
        database_id,
    )
    .await;
    let initial_l1 = initial
        .files
        .iter()
        .filter(|file| file.table_id == table_id.to_string() && file.level == 1)
        .map(|file| file.key.clone())
        .collect::<std::collections::HashSet<_>>();
    let initial_index_l1 = initial
        .index_files
        .iter()
        .filter(|file| file.index_id == index_id.to_string() && file.level == 1)
        .map(|file| file.key.clone())
        .collect::<std::collections::HashSet<_>>();

    let mut session_a = engine_a
        .open_session(24, "NEWERDB", "test_user")
        .await
        .expect("automatic L0 compaction session should open");
    for version in 1..=18 {
        engine_a
            .renew_lease()
            .await
            .expect("long-running compaction scenario should renew its lease");
        execute(
            &engine_a,
            &mut session_a,
            &format!("UPDATE indexed_sst_rows SET token = 'version-{version}' WHERE id = 1"),
        )
        .await
        .expect("versioned update should commit");
        engine_a
            .checkpoint_all()
            .await
            .expect("versioned update should checkpoint");
    }

    let compacted_storage =
        build_storage(&storage_config).expect("L0-compacted storage should reopen");
    let compacted = read_manifest(&compacted_storage, database_id).await;
    assert_eq!(
        compacted
            .files
            .iter()
            .filter(|file| file.table_id == table_id.to_string() && file.level == 1)
            .map(|file| file.key.clone())
            .collect::<std::collections::HashSet<_>>(),
        initial_l1,
        "automatic L0 compaction must retain the stable row baseline"
    );
    let l0_files = compacted
        .files
        .iter()
        .filter(|file| file.table_id == table_id.to_string() && file.level == 0)
        .collect::<Vec<_>>();
    assert!(
        l0_files.is_empty(),
        "automatic L0 compaction must clear the trigger batch"
    );
    let l2_files = compacted
        .files
        .iter()
        .filter(|file| file.table_id == table_id.to_string() && file.level == 2)
        .collect::<Vec<_>>();
    assert!(
        l2_files.is_empty(),
        "second automatic L0 compaction must carry and clear the occupied L2 rows"
    );
    let l3_files = compacted
        .files
        .iter()
        .filter(|file| file.table_id == table_id.to_string() && file.level == 3)
        .collect::<Vec<_>>();
    assert!(!l3_files.is_empty());
    assert!(
        compacted
            .files
            .iter()
            .all(|file| file.table_id != table_id.to_string()
                || (file.level == 1 || file.level == 3)),
        "automatic L0 compaction must retain L1 and publish the carried L3 rows"
    );
    assert_eq!(
        compacted
            .index_files
            .iter()
            .filter(|file| file.index_id == index_id.to_string() && file.level == 1)
            .map(|file| file.key.clone())
            .collect::<std::collections::HashSet<_>>(),
        initial_index_l1,
        "automatic L0 compaction must retain the stable index baseline"
    );
    let index_l0_files = compacted
        .index_files
        .iter()
        .filter(|file| file.index_id == index_id.to_string() && file.level == 0)
        .collect::<Vec<_>>();
    assert!(
        index_l0_files.is_empty(),
        "automatic L0 compaction must clear the trigger batch for indexes"
    );
    let index_l2_files = compacted
        .index_files
        .iter()
        .filter(|file| file.index_id == index_id.to_string() && file.level == 2)
        .collect::<Vec<_>>();
    assert!(
        index_l2_files.is_empty(),
        "second automatic L0 compaction must carry and clear the occupied L2 index"
    );
    let index_l3_files = compacted
        .index_files
        .iter()
        .filter(|file| file.index_id == index_id.to_string() && file.level == 3)
        .collect::<Vec<_>>();
    assert!(!index_l3_files.is_empty());
    assert!(
        compacted
            .index_files
            .iter()
            .all(|file| file.index_id != index_id.to_string()
                || (file.level == 1 || file.level == 3)),
        "automatic L0 compaction must retain L1 and publish the carried L3 index"
    );

    let engine_b = Engine::recover_at(
        compacted_storage,
        "node-b",
        BootstrapIdentity::default(),
        Utc::now().timestamp_millis() + LEASE_TTL_MS + CLOCK_SKEW_MS + 1,
    )
    .await
    .expect("fresh node should recover the L1 plus carried L3 state");
    let mut session_b = engine_b
        .open_session(25, "NEWERDB", "test_user")
        .await
        .expect("recovered L0 compaction session should open");
    assert_eq!(
        query_rows(
            execute(
                &engine_b,
                &mut session_b,
                "SELECT id FROM indexed_sst_rows WHERE token = 'version-18'",
            )
            .await
            .expect("latest carried index value should resolve"),
        ),
        vec![vec![Value::BigInt(1)]]
    );
    assert!(
        query_rows(
            execute(
                &engine_b,
                &mut session_b,
                "SELECT id FROM indexed_sst_rows WHERE token = 'version-1'",
            )
            .await
            .expect("stale compacted index value should resolve"),
        )
        .is_empty(),
        "compacted index tombstones must prevent stale values from resurfacing"
    );
}

#[tokio::test]
async fn count_star_uses_persisted_row_count_without_loading_row_ssts() {
    let (_temp_fs, storage_config, engine_a, database_id, table_id, _index_id) =
        setup_large_index_checkpoint(true).await;
    drop(engine_a);

    let storage_b = build_storage(&storage_config).expect("node B storage should initialize");
    let manifest = read_manifest(&storage_b, database_id).await;
    assert_eq!(
        manifest.table_row_counts.get(&table_id.to_string()),
        Some(&4),
        "checkpoint must persist the exact visible row count"
    );
    let metrics_b = storage_b.metrics();
    let engine_b = Engine::recover_at(
        storage_b,
        "node-b",
        BootstrapIdentity::default(),
        Utc::now().timestamp_millis() + LEASE_TTL_MS + CLOCK_SKEW_MS + 1,
    )
    .await
    .expect("node B should recover the row-count manifest");
    let mut session_b = engine_b
        .open_session(26, "NEWERDB", "test_user")
        .await
        .expect("row-count session should open");
    let before_count = metrics_b.snapshot();
    assert_eq!(
        query_rows(
            execute(
                &engine_b,
                &mut session_b,
                "SELECT COUNT(*) FROM indexed_sst_rows"
            )
            .await
            .expect("persisted row count should answer COUNT(*)"),
        ),
        vec![vec![Value::BigInt(4)]]
    );
    let after_count = metrics_b.snapshot();
    assert_eq!(after_count.reads, before_count.reads);
    assert_eq!(
        after_count.block_cache_misses,
        before_count.block_cache_misses
    );

    execute(
        &engine_b,
        &mut session_b,
        "UPDATE indexed_sst_rows SET token = 'updated' WHERE id = 1",
    )
    .await
    .expect("updating an existing row should preserve the row count");
    execute(
        &engine_b,
        &mut session_b,
        "DELETE FROM indexed_sst_rows WHERE id = 3",
    )
    .await
    .expect("deleting an existing row should decrement the row count");
    execute(
        &engine_b,
        &mut session_b,
        "INSERT INTO indexed_sst_rows VALUES (5, 'new', 'new row')",
    )
    .await
    .expect("inserting a new row should increment the row count");
    let before_updated_count = metrics_b.snapshot();
    assert_eq!(
        query_rows(
            execute(
                &engine_b,
                &mut session_b,
                "SELECT COUNT(*) FROM indexed_sst_rows"
            )
            .await
            .expect("runtime row count should include committed mutations"),
        ),
        vec![vec![Value::BigInt(4)]]
    );
    let after_updated_count = metrics_b.snapshot();
    assert_eq!(after_updated_count.reads, before_updated_count.reads);
    engine_b
        .checkpoint_all()
        .await
        .expect("updated row count should checkpoint");
    let updated_manifest = read_manifest(
        &build_storage(&storage_config).expect("updated manifest storage should initialize"),
        database_id,
    )
    .await;
    assert_eq!(
        updated_manifest.table_row_counts.get(&table_id.to_string()),
        Some(&4)
    );
}

#[tokio::test]
#[allow(clippy::too_many_lines)]
async fn compact_all_resets_to_l1_and_recovers_data() {
    let (_temp_fs, storage_config, engine_a, database_id, table_id, _index_id) =
        setup_large_index_checkpoint(true).await;
    let mut session_a = engine_a
        .open_session(22, "NEWERDB", "test_user")
        .await
        .expect("compaction session should open");
    execute(
        &engine_a,
        &mut session_a,
        "UPDATE indexed_sst_rows SET token = 'moved' WHERE id = 1",
    )
    .await
    .expect("compaction update should commit");
    execute(
        &engine_a,
        &mut session_a,
        "DELETE FROM indexed_sst_rows WHERE id = 3",
    )
    .await
    .expect("compaction delete should commit");
    execute(
        &engine_a,
        &mut session_a,
        "INSERT INTO indexed_sst_rows VALUES (5, 'new', 'new row')",
    )
    .await
    .expect("compaction insert should commit");
    engine_a
        .checkpoint_all()
        .await
        .expect("incremental checkpoint should create L0 files");

    let before_compaction_storage =
        build_storage(&storage_config).expect("pre-compaction storage should initialize");
    let before_compaction = read_manifest(&before_compaction_storage, database_id).await;
    assert!(
        before_compaction
            .files
            .iter()
            .any(|file| file.table_id == table_id.to_string() && file.level == 0)
    );

    let assert_compaction_level = |manifest: &newerdb_storage::Manifest| {
        let table_files = manifest
            .files
            .iter()
            .filter(|file| file.table_id == table_id.to_string())
            .collect::<Vec<_>>();
        assert!(!table_files.is_empty());
        assert!(table_files.iter().all(|file| file.level == 1));
        assert!(
            manifest
                .files
                .iter()
                .all(|file| file.table_id != table_id.to_string() || file.level != 0),
            "forced compaction must remove all table L0 files"
        );
        let index_files = manifest
            .index_files
            .iter()
            .filter(|file| file.table_id == table_id.to_string())
            .collect::<Vec<_>>();
        assert!(!index_files.is_empty());
        assert!(index_files.iter().all(|file| file.level == 1));
    };

    let cache_before_compaction = engine_a.sst_block_cache_usage().await;
    engine_a
        .compact_all()
        .await
        .expect("forced compaction should reset every table level to L1");
    assert_eq!(
        engine_a.sst_block_cache_usage().await,
        cache_before_compaction,
        "sequential compaction reads must not evict foreground SST cache entries"
    );
    let mut after_compaction_storage =
        build_storage(&storage_config).expect("post-compaction storage should initialize");
    let mut after_compaction = read_manifest(&after_compaction_storage, database_id).await;
    assert_compaction_level(&after_compaction);

    for _ in 0..3 {
        engine_a
            .compact_all()
            .await
            .expect("repeated forced compaction should keep every table at L1");
        after_compaction_storage =
            build_storage(&storage_config).expect("post-compaction storage should initialize");
        after_compaction = read_manifest(&after_compaction_storage, database_id).await;
        assert_compaction_level(&after_compaction);
    }
    assert_eq!(
        engine_a.sst_block_cache_usage().await,
        cache_before_compaction,
        "repeated compaction must continue bypassing the foreground SST cache"
    );

    let engine_b = Engine::recover_at(
        after_compaction_storage,
        "node-b",
        BootstrapIdentity::default(),
        Utc::now().timestamp_millis() + LEASE_TTL_MS + CLOCK_SKEW_MS + 1,
    )
    .await
    .expect("fresh recovery should load the compacted L1 manifest");
    let mut session_b = engine_b
        .open_session(23, "NEWERDB", "test_user")
        .await
        .expect("post-compaction session should open");
    assert_eq!(
        query_rows(
            execute(
                &engine_b,
                &mut session_b,
                "SELECT id, token FROM indexed_sst_rows ORDER BY id",
            )
            .await
            .expect("fresh recovery should preserve compacted rows"),
        ),
        vec![
            vec![Value::BigInt(1), Value::String("moved".to_owned())],
            vec![Value::BigInt(2), Value::String("keep".to_owned())],
            vec![Value::BigInt(4), Value::String("filler".to_owned())],
            vec![Value::BigInt(5), Value::String("new".to_owned())],
        ]
    );
}

#[tokio::test]
async fn fresh_recovery_primary_key_update_conflict_loads_target_ssts() {
    let (_temp_fs, storage_config, database_id) = setup_large_lazy_checkpoint().await;
    let storage_b = build_storage(&storage_config).expect("node B storage should initialize");
    let manifest = read_manifest(&storage_b, database_id).await;
    let table_id = manifest
        .files
        .first()
        .expect("lazy checkpoint should contain table files")
        .table_id
        .clone();
    let table_files = manifest
        .files
        .iter()
        .filter(|file| file.table_id == table_id)
        .collect::<Vec<_>>();
    assert!(table_files.len() >= 4, "primary-key table should span SSTs");
    assert!(table_files.iter().all(|file| file.level == 1));

    let metrics = storage_b.metrics();
    let engine_b = Engine::recover_at(
        storage_b,
        "node-b",
        BootstrapIdentity::default(),
        Utc::now().timestamp_millis() + LEASE_TTL_MS + CLOCK_SKEW_MS + 1,
    )
    .await
    .expect("fresh recovery should load the primary-key manifest");
    let baseline = metrics.snapshot();
    let mut session_b = engine_b
        .open_session(24, "NEWERDB", "test_user")
        .await
        .expect("primary-key update session should open");
    let error = execute(
        &engine_b,
        &mut session_b,
        "UPDATE lazy_rows SET id = 2 WHERE id = 1",
    )
    .await
    .expect_err("updating into another SST's primary key must fail");
    assert_sqlstate(&error, "23505");

    let after_update = metrics.snapshot();
    assert_eq!(
        after_update.reads - baseline.reads,
        table_files.len() as u64,
        "primary-key validation must load every target table SST"
    );
    assert_eq!(
        after_update.block_cache_misses - baseline.block_cache_misses,
        table_files.len() as u64
    );
    assert_eq!(after_update.block_cache_hits, baseline.block_cache_hits);
}

#[allow(clippy::too_many_lines)]
#[tokio::test]
async fn checkpoint_all_persists_system_catalog_sst_and_replays_catalog_tail_wal() {
    let temp_fs = TempFs::new();
    let storage_config = StorageConfig::fs(temp_fs.path());
    InstanceStore::new(
        build_operator(&storage_config).expect("filesystem operator should initialize"),
    )
    .expect("instance store should initialize")
    .init(InstanceDescriptor::new("system-catalog-checkpoint-test"))
    .await
    .expect("fresh filesystem should initialize the instance descriptor");

    let engine_a = Engine::recover(
        build_storage(&storage_config).expect("node A storage should initialize"),
        "node-a",
        BootstrapIdentity {
            username: Some("admin".to_owned()),
            password: Some("admin-password".to_owned()),
        },
    )
    .await
    .expect("node A should recover the initial catalog");
    let mut admin = engine_a
        .open_session(30, "NEWERDB", "admin")
        .await
        .expect("catalog admin session should open");

    for sql in [
        "CREATE SCHEMA before_schema",
        "CREATE TABLE before_schema.before_table (id BIGINT PRIMARY KEY)",
        "CREATE ROLE before_role",
        "CREATE USER before_user PASSWORD 'before-password'",
        "GRANT CONNECT ON DATABASE NEWERDB TO before_role",
        "GRANT before_role TO before_user",
    ] {
        execute(&engine_a, &mut admin, sql)
            .await
            .unwrap_or_else(|error| panic!("{sql} should commit before checkpoint: {error}"));
    }
    engine_a
        .checkpoint_all()
        .await
        .expect("checkpoint should persist the system catalog SST");

    let storage_after_checkpoint =
        build_storage(&storage_config).expect("checkpoint storage should initialize");
    let (system_head, manifest) = read_system_manifest(&storage_after_checkpoint).await;
    let pointer = system_head
        .manifest
        .as_ref()
        .expect("system head should reference a manifest");
    assert_eq!(pointer.key, system_manifest_key(&manifest.manifest_id));
    assert_eq!(pointer.wal_sequence, manifest.wal_sequence);
    assert_eq!(manifest.database_id, "_system");
    assert_eq!(manifest.wal_sequence, system_head.sequence);
    assert_eq!(manifest.files.len(), 1);
    assert!(manifest.index_summaries.is_empty());
    let catalog_file = &manifest.files[0];
    assert_eq!(catalog_file.key, system_sst_key(&catalog_file.file_id));
    assert_eq!(catalog_file.table_id, "__NEWERDB_CATALOG");
    assert_eq!(catalog_file.level, 1);
    assert_eq!(catalog_file.row_count, 1);
    assert!(catalog_file.min_key.is_none());
    assert!(catalog_file.max_key.is_none());
    let catalog_sst = storage_after_checkpoint
        .read_object(&catalog_file.key)
        .await
        .expect("catalog SST should exist");
    assert_eq!(
        u64::try_from(catalog_sst.data.len()).expect("catalog SST size should fit"),
        catalog_file.size_bytes
    );

    for sql in [
        "CREATE SCHEMA after_schema",
        "CREATE TABLE after_schema.after_table (id BIGINT PRIMARY KEY)",
        "CREATE ROLE after_role",
        "CREATE USER after_user PASSWORD 'after-password'",
        "GRANT CONNECT ON DATABASE NEWERDB TO after_role",
        "GRANT after_role TO after_user",
    ] {
        execute(&engine_a, &mut admin, sql)
            .await
            .unwrap_or_else(|error| panic!("{sql} should commit after checkpoint: {error}"));
    }

    let engine_b = Engine::recover_at(
        build_storage(&storage_config).expect("node B storage should initialize"),
        "node-b",
        BootstrapIdentity::default(),
        Utc::now().timestamp_millis() + LEASE_TTL_MS + CLOCK_SKEW_MS + 1,
    )
    .await
    .expect("fresh recovery should merge the catalog SST and tail WAL");
    let catalog = engine_b.catalog_snapshot().await;
    let database = catalog
        .database("NEWERDB")
        .expect("recovered catalog should contain NEWERDB");
    assert!(
        database
            .schemas
            .get("BEFORE_SCHEMA")
            .is_some_and(|schema| schema.tables.contains_key("BEFORE_TABLE"))
    );
    assert!(
        database
            .schemas
            .get("AFTER_SCHEMA")
            .is_some_and(|schema| schema.tables.contains_key("AFTER_TABLE"))
    );
    let database_key = format!("DATABASE:{}", database.id);
    for role_name in ["BEFORE_ROLE", "AFTER_ROLE"] {
        let role = catalog
            .roles
            .get(role_name)
            .expect("recovered role should exist");
        assert!(role.grants.iter().any(|grant| {
            grant.object == database_key && grant.privilege == Privilege::Connect
        }));
    }
    assert!(
        catalog
            .users
            .get("BEFORE_USER")
            .is_some_and(|user| user.roles.contains("BEFORE_ROLE"))
    );
    assert!(
        catalog
            .users
            .get("AFTER_USER")
            .is_some_and(|user| user.roles.contains("AFTER_ROLE"))
    );
}

#[tokio::test]
async fn fresh_recovery_fails_closed_when_active_system_catalog_sst_is_missing() {
    let temp_fs = TempFs::new();
    let storage_config = StorageConfig::fs(temp_fs.path());
    InstanceStore::new(
        build_operator(&storage_config).expect("filesystem operator should initialize"),
    )
    .expect("instance store should initialize")
    .init(InstanceDescriptor::new("missing-system-catalog-sst-test"))
    .await
    .expect("fresh filesystem should initialize the instance descriptor");

    let engine_a = Engine::recover(
        build_storage(&storage_config).expect("node A storage should initialize"),
        "node-a",
        BootstrapIdentity::default(),
    )
    .await
    .expect("node A should recover the durable catalog");
    engine_a
        .checkpoint_all()
        .await
        .expect("checkpoint should persist the active system catalog SST");

    let storage = build_storage(&storage_config).expect("test storage should initialize");
    let (head_before, manifest) = read_system_manifest(&storage).await;
    let catalog_sst_key = manifest
        .files
        .first()
        .expect("system manifest should reference its catalog SST")
        .key
        .clone();
    storage
        .delete_object(&catalog_sst_key)
        .await
        .expect("test should delete the active catalog SST");

    let error = Engine::recover_at(
        build_storage(&storage_config).expect("node B storage should initialize"),
        "node-b",
        BootstrapIdentity::default(),
        Utc::now().timestamp_millis() + LEASE_TTL_MS + CLOCK_SKEW_MS + 1,
    )
    .await
    .expect_err("fresh recovery must fail closed on a missing system catalog SST");
    assert_sqlstate(&error, "XX001");

    let head_after = SystemStore::from_storage(storage)
        .head()
        .await
        .expect("failed recovery must leave the system head readable");
    assert_eq!(head_after.sequence, head_before.sequence);
    assert_eq!(head_after.manifest, head_before.manifest);
}

#[tokio::test]
async fn system_catalog_sst_is_snapshot_reachable_and_gc_preserves_it() {
    let temp_fs = TempFs::new();
    let storage_config = StorageConfig::fs(temp_fs.path());
    InstanceStore::new(
        build_operator(&storage_config).expect("filesystem operator should initialize"),
    )
    .expect("instance store should initialize")
    .init(InstanceDescriptor::new("system-catalog-snapshot-test"))
    .await
    .expect("fresh filesystem should initialize the instance descriptor");

    let engine_a = Engine::recover(
        build_storage(&storage_config).expect("node A storage should initialize"),
        "node-a",
        BootstrapIdentity::default(),
    )
    .await
    .expect("node A should recover the durable catalog");
    engine_a
        .checkpoint_all()
        .await
        .expect("first checkpoint should persist the system catalog SST");
    let storage = build_storage(&storage_config).expect("snapshot storage should initialize");
    let (_, first_manifest) = read_system_manifest(&storage).await;
    let first_sst_key = first_manifest
        .files
        .first()
        .expect("first system manifest should reference an SST")
        .key
        .clone();
    let snapshot = SnapshotStore::from_storage(storage.clone())
        .create(Some("system-catalog-snapshot"))
        .await
        .expect("snapshot should capture the system catalog graph");
    assert!(
        snapshot
            .objects
            .iter()
            .any(|object| object.key == first_sst_key)
    );
    assert!(
        snapshot
            .objects
            .iter()
            .any(|object| { object.key == system_manifest_key(&first_manifest.manifest_id) })
    );

    let mut admin = engine_a
        .open_session(31, "NEWERDB", "test_user")
        .await
        .expect("post-snapshot catalog session should open");
    execute(&engine_a, &mut admin, "CREATE SCHEMA after_snapshot")
        .await
        .expect("post-snapshot catalog change should commit");
    engine_a
        .checkpoint_all()
        .await
        .expect("second checkpoint should replace the active system manifest");
    let (_, second_manifest) = read_system_manifest(&storage).await;
    let second_sst_key = second_manifest
        .files
        .first()
        .expect("second system manifest should reference an SST")
        .key
        .clone();
    assert_ne!(first_sst_key, second_sst_key);

    let report = GarbageCollector::from_storage(storage.clone())
        .collect(Duration::ZERO)
        .await
        .expect("GC should complete with the snapshot present");
    assert!(
        !report
            .deleted
            .iter()
            .any(|object| object.key == first_sst_key)
    );
    assert!(storage.read_object(&first_sst_key).await.is_ok());
}

#[tokio::test]
async fn fresh_recovery_fails_closed_when_active_physical_index_sst_is_missing_or_corrupt() {
    let (_temp_fs, storage_config, _engine_a, database_id, _table_id, index_id) =
        setup_large_index_checkpoint(true).await;
    let storage = build_storage(&storage_config).expect("index storage should initialize");
    let manifest = read_manifest(&storage, database_id).await;
    let index_file = manifest
        .index_files
        .iter()
        .find(|file| file.index_id == index_id.to_string())
        .expect("checkpoint should reference a physical index SST")
        .clone();
    storage
        .delete_object(&index_file.key)
        .await
        .expect("test should remove the active index SST");
    let missing = Engine::recover_at(
        build_storage(&storage_config).expect("missing-index storage should initialize"),
        "node-missing-index",
        BootstrapIdentity::default(),
        Utc::now().timestamp_millis() + LEASE_TTL_MS + CLOCK_SKEW_MS + 1,
    )
    .await
    .expect_err("fresh recovery must reject a missing active physical index SST");
    assert_sqlstate(&missing, "XX001");

    let (_temp_fs, storage_config, _engine_a, database_id, _table_id, index_id) =
        setup_large_index_checkpoint(true).await;
    let storage = build_storage(&storage_config).expect("corrupt-index storage should initialize");
    let manifest = read_manifest(&storage, database_id).await;
    let index_file = manifest
        .index_files
        .iter()
        .find(|file| file.index_id == index_id.to_string())
        .expect("checkpoint should reference a physical index SST")
        .clone();
    let mut corrupted = storage
        .operator()
        .read(&index_file.key)
        .await
        .expect("index SST should be readable before corruption")
        .to_vec();
    let offset = corrupted.len() / 2;
    corrupted[offset] ^= 0x01;
    storage
        .operator()
        .write(&index_file.key, corrupted)
        .await
        .expect("test should overwrite the index SST with same-sized corrupt bytes");
    let engine = Engine::recover_at(
        build_storage(&storage_config).expect("corrupt-index recovery storage should initialize"),
        "node-corrupt-index",
        BootstrapIdentity::default(),
        Utc::now().timestamp_millis() + LEASE_TTL_MS + CLOCK_SKEW_MS + 1,
    )
    .await
    .expect("metadata-only recovery should defer checksum validation until index use");
    let mut session = engine
        .open_session(90, "NEWERDB", "test_user")
        .await
        .expect("corrupt-index session should open");
    let corrupt_error = execute(
        &engine,
        &mut session,
        "SELECT id FROM indexed_sst_rows WHERE token = 'keep'",
    )
    .await
    .expect_err("corrupt physical index bytes must fail closed before returning rows");
    assert_sqlstate(&corrupt_error, "XX001");
}

#[tokio::test]
#[allow(clippy::too_many_lines)]
async fn fresh_recovery_secondary_index_predicates_drive_update_delete_and_checkpoint() {
    let (_temp_fs, storage_config, _engine_a, database_id, table_id, index_id) =
        setup_large_index_checkpoint(true).await;
    let storage = build_storage(&storage_config).expect("node B storage should initialize");
    let manifest = read_manifest(&storage, database_id).await;
    let row_file_count = manifest
        .files
        .iter()
        .filter(|file| file.table_id == table_id.to_string())
        .count();
    let index_file_count = manifest
        .index_files
        .iter()
        .filter(|file| file.index_id == index_id.to_string())
        .count();
    assert!(row_file_count >= 4);
    assert!(index_file_count > 0);

    let metrics = storage.metrics();
    let engine = Engine::recover_at(
        storage,
        "node-index-dml",
        BootstrapIdentity::default(),
        Utc::now().timestamp_millis() + LEASE_TTL_MS + CLOCK_SKEW_MS + 1,
    )
    .await
    .expect("fresh recovery should load the physical index metadata");
    let baseline = metrics.snapshot();
    let mut session = engine
        .open_session(91, "NEWERDB", "test_user")
        .await
        .expect("indexed DML session should open");
    execute(&engine, &mut session, "BEGIN")
        .await
        .expect("indexed UPDATE transaction should begin");
    assert_eq!(
        query_rows(
            execute(
                &engine,
                &mut session,
                "UPDATE indexed_sst_rows SET token = 'updated' WHERE token = 'keep' RETURNING id",
            )
            .await
            .expect("secondary-index UPDATE should find the row"),
        ),
        vec![vec![Value::BigInt(2)]]
    );
    let after_update = metrics.snapshot();
    let update_reads = after_update.reads - baseline.reads;
    assert!(
        update_reads < row_file_count as u64,
        "indexed UPDATE must not load every row SST (reads={update_reads}, row_files={row_file_count})"
    );
    execute(&engine, &mut session, "COMMIT")
        .await
        .expect("indexed UPDATE should commit");

    execute(&engine, &mut session, "BEGIN")
        .await
        .expect("indexed DELETE transaction should begin");
    assert_eq!(
        query_rows(
            execute(
                &engine,
                &mut session,
                "DELETE FROM indexed_sst_rows WHERE token = 'delete-me' RETURNING id",
            )
            .await
            .expect("secondary-index DELETE should find the row"),
        ),
        vec![vec![Value::BigInt(3)]]
    );
    execute(&engine, &mut session, "COMMIT")
        .await
        .expect("indexed DELETE should commit");
    engine
        .checkpoint_all()
        .await
        .expect("indexed DML should checkpoint row and index L0 changes");

    let checkpoint_storage =
        build_storage(&storage_config).expect("checkpoint storage should initialize");
    let checkpoint_manifest = read_manifest(&checkpoint_storage, database_id).await;
    assert!(
        checkpoint_manifest
            .index_files
            .iter()
            .any(|file| { file.index_id == index_id.to_string() && file.level == 0 })
    );
    let fresh = Engine::recover_at(
        checkpoint_storage,
        "node-index-dml-fresh",
        BootstrapIdentity::default(),
        Utc::now().timestamp_millis() + 2 * LEASE_TTL_MS + 2 * CLOCK_SKEW_MS + 1,
    )
    .await
    .expect("fresh recovery should replay indexed DML checkpoint");
    let mut fresh_session = fresh
        .open_session(92, "NEWERDB", "test_user")
        .await
        .expect("fresh indexed DML session should open");
    assert_eq!(
        query_rows(
            execute(
                &fresh,
                &mut fresh_session,
                "SELECT id FROM indexed_sst_rows WHERE token = 'updated'",
            )
            .await
            .expect("fresh recovery should find the updated index value"),
        ),
        vec![vec![Value::BigInt(2)]]
    );
    assert!(
        query_rows(
            execute(
                &fresh,
                &mut fresh_session,
                "SELECT id FROM indexed_sst_rows WHERE token = 'keep'",
            )
            .await
            .expect("fresh recovery should query the old index value")
        )
        .is_empty()
    );
    assert!(
        query_rows(
            execute(
                &fresh,
                &mut fresh_session,
                "SELECT id FROM indexed_sst_rows WHERE token = 'delete-me'",
            )
            .await
            .expect("fresh recovery should query the deleted index value")
        )
        .is_empty()
    );
}

#[tokio::test]
#[allow(clippy::too_many_lines)]
async fn partial_index_only_indexes_matching_rows_and_is_recoverable() {
    let (_temp_fs, storage_config, engine, _metrics) =
        setup_empty_durable_engine("partial-index-recovery-test").await;
    let mut session = engine
        .open_session(101, "NEWERDB", "test_user")
        .await
        .expect("partial-index session should open");
    execute(
        &engine,
        &mut session,
        "CREATE TABLE partial_index_rows (id BIGINT PRIMARY KEY, token TEXT NOT NULL, active BOOLEAN NOT NULL)",
    )
    .await
    .expect("partial-index table should be created");
    execute(
        &engine,
        &mut session,
        "CREATE INDEX partial_index_token ON partial_index_rows (token) WHERE active = TRUE",
    )
    .await
    .expect("partial index should be created");
    execute(
        &engine,
        &mut session,
        "INSERT INTO partial_index_rows VALUES (1, 'hot', TRUE), (2, 'cold', FALSE), (3, 'warm', TRUE), (4, 'cold', FALSE)",
    )
    .await
    .expect("partial-index seed rows should commit");

    let catalog = engine.catalog_snapshot().await;
    let database = catalog
        .database("NEWERDB")
        .expect("partial-index database should exist");
    let table = &database.schemas["PUBLIC"].tables["PARTIAL_INDEX_ROWS"];
    let index = table
        .indexes
        .get("PARTIAL_INDEX_TOKEN")
        .expect("partial index should be present in the catalog");
    assert_eq!(index.state, IndexState::Ready);
    assert!(index.predicate.is_some());
    let database_id = database.id;
    let table_id = table.id;
    let index_id = index.id.to_string();
    drop(catalog);

    let plan = query_rows(
        execute(
            &engine,
            &mut session,
            "EXPLAIN SELECT id FROM partial_index_rows WHERE token = 'hot' AND active = TRUE",
        )
        .await
        .expect("partial-index EXPLAIN should succeed"),
    );
    let plan = match &plan[0][0] {
        Value::String(plan) => plan,
        other => panic!("EXPLAIN should return text, got {other:?}"),
    };
    assert!(
        plan.contains("SecondaryIndexLookup(table=PARTIAL_INDEX_ROWS, index=PARTIAL_INDEX_TOKEN")
    );

    assert_eq!(
        query_rows(
            execute(
                &engine,
                &mut session,
                "SELECT id FROM partial_index_rows WHERE token = 'hot' AND active = TRUE",
            )
            .await
            .expect("partial-index lookup should succeed"),
        ),
        vec![vec![Value::BigInt(1)]]
    );

    let scan_plan = query_rows(
        execute(
            &engine,
            &mut session,
            "EXPLAIN SELECT id FROM partial_index_rows WHERE token = 'cold'",
        )
        .await
        .expect("partial-index fallback EXPLAIN should succeed"),
    );
    let scan_plan = match &scan_plan[0][0] {
        Value::String(plan) => plan,
        other => panic!("EXPLAIN should return text, got {other:?}"),
    };
    assert!(scan_plan.contains("TableScan(tables=[PARTIAL_INDEX_ROWS:"));
    assert!(!scan_plan.contains("SecondaryIndexLookup("));
    assert_eq!(
        query_rows(
            execute(
                &engine,
                &mut session,
                "SELECT id FROM partial_index_rows WHERE token = 'cold' ORDER BY id",
            )
            .await
            .expect("partial-index fallback scan should succeed"),
        ),
        vec![vec![Value::BigInt(2)], vec![Value::BigInt(4)]]
    );

    engine
        .checkpoint_all()
        .await
        .expect("partial-index checkpoint should succeed");
    let checkpoint_storage =
        build_storage(&storage_config).expect("partial-index checkpoint storage should open");
    let manifest = read_manifest(&checkpoint_storage, database_id).await;
    let index_files = manifest
        .index_files
        .iter()
        .filter(|file| file.table_id == table_id.to_string() && file.index_id == index_id)
        .collect::<Vec<_>>();
    assert!(!index_files.is_empty());
    assert_eq!(
        index_files.iter().map(|file| file.entry_count).sum::<u64>(),
        2,
        "partial physical index must contain only TRUE-predicate rows"
    );

    drop(session);
    drop(engine);
    let fresh_storage =
        build_storage(&storage_config).expect("fresh partial-index storage should open");
    let fresh_metrics = fresh_storage.metrics();
    let fresh = Engine::recover_at(
        fresh_storage,
        "node-partial-index-fresh",
        BootstrapIdentity::default(),
        Utc::now().timestamp_millis() + LEASE_TTL_MS + CLOCK_SKEW_MS + 1,
    )
    .await
    .expect("fresh recovery should load the partial index");
    let mut fresh_session = fresh
        .open_session(102, "NEWERDB", "test_user")
        .await
        .expect("fresh partial-index session should open");
    let fresh_baseline = fresh_metrics.snapshot();
    assert_eq!(
        query_rows(
            execute(
                &fresh,
                &mut fresh_session,
                "SELECT id FROM partial_index_rows WHERE token = 'hot' AND active = TRUE",
            )
            .await
            .expect("fresh partial-index lookup should succeed"),
        ),
        vec![vec![Value::BigInt(1)]]
    );
    let fresh_after_index_lookup = fresh_metrics.snapshot();
    assert!(
        fresh_after_index_lookup.reads - fresh_baseline.reads >= 2,
        "fresh physical partial-index lookup should read the index and matching row SST"
    );
    assert_eq!(
        query_rows(
            execute(
                &fresh,
                &mut fresh_session,
                "SELECT id, token, active FROM partial_index_rows ORDER BY id",
            )
            .await
            .expect("fresh partial-index full read should succeed"),
        ),
        vec![
            vec![
                Value::BigInt(1),
                Value::String("hot".into()),
                Value::Boolean(true)
            ],
            vec![
                Value::BigInt(2),
                Value::String("cold".into()),
                Value::Boolean(false)
            ],
            vec![
                Value::BigInt(3),
                Value::String("warm".into()),
                Value::Boolean(true)
            ],
            vec![
                Value::BigInt(4),
                Value::String("cold".into()),
                Value::Boolean(false)
            ],
        ]
    );
}

#[tokio::test]
#[allow(clippy::too_many_lines)]
async fn unique_partial_and_expression_indexes_enforce_dml_and_recovery() {
    let (_temp_fs, storage_config, engine, _metrics) =
        setup_empty_durable_engine("unique-expression-index-recovery-test").await;
    let mut session = engine
        .open_session(103, "NEWERDB", "test_user")
        .await
        .expect("unique-index session should open");
    execute(
        &engine,
        &mut session,
        "CREATE TABLE unique_partial_rows (id BIGINT PRIMARY KEY, email TEXT NOT NULL, active BOOLEAN NOT NULL)",
    )
    .await
    .expect("partial unique table should be created");
    execute(
        &engine,
        &mut session,
        "CREATE UNIQUE INDEX unique_partial_email ON unique_partial_rows (email) WHERE active = TRUE",
    )
    .await
    .expect("partial unique index should be created");
    execute(
        &engine,
        &mut session,
        "INSERT INTO unique_partial_rows VALUES (1, 'same@example.test', TRUE), (2, 'same@example.test', FALSE)",
    )
    .await
    .expect("duplicate inactive values should be allowed");
    let error = execute(
        &engine,
        &mut session,
        "INSERT INTO unique_partial_rows VALUES (3, 'same@example.test', TRUE)",
    )
    .await
    .expect_err("duplicate active partial-index values must fail");
    assert_sqlstate(&error, "23505");
    let error = execute(
        &engine,
        &mut session,
        "UPDATE unique_partial_rows SET active = TRUE WHERE id = 2",
    )
    .await
    .expect_err("activating a duplicate partial-index value must fail");
    assert_sqlstate(&error, "23505");
    execute(
        &engine,
        &mut session,
        "UPDATE unique_partial_rows SET email = 'other@example.test', active = TRUE WHERE id = 2",
    )
    .await
    .expect("moving the partial-index key should succeed");

    execute(
        &engine,
        &mut session,
        "CREATE TABLE unique_expression_rows (id BIGINT PRIMARY KEY, email TEXT NOT NULL)",
    )
    .await
    .expect("expression unique table should be created");
    execute(
        &engine,
        &mut session,
        "CREATE UNIQUE INDEX unique_lower_email ON unique_expression_rows (LOWER(email))",
    )
    .await
    .expect("expression unique index should be created");
    execute(
        &engine,
        &mut session,
        "INSERT INTO unique_expression_rows VALUES (1, 'Alice'), (2, 'Bob')",
    )
    .await
    .expect("expression-index seed rows should commit");
    let error = execute(
        &engine,
        &mut session,
        "INSERT INTO unique_expression_rows VALUES (3, 'ALICE')",
    )
    .await
    .expect_err("case-folded duplicate expression value must fail");
    assert_sqlstate(&error, "23505");
    let error = execute(
        &engine,
        &mut session,
        "UPDATE unique_expression_rows SET email = 'ALICE' WHERE id = 2",
    )
    .await
    .expect_err("UPDATE into a duplicate expression value must fail");
    assert_sqlstate(&error, "23505");
    execute(
        &engine,
        &mut session,
        "UPDATE unique_expression_rows SET email = 'Carol' WHERE id = 2",
    )
    .await
    .expect("expression-index key update should succeed");
    assert_eq!(
        query_rows(
            execute(
                &engine,
                &mut session,
                "SELECT id FROM unique_expression_rows WHERE LOWER(email) = 'bob'",
            )
            .await
            .expect("old expression key lookup should succeed"),
        ),
        Vec::<Row>::new()
    );
    assert_eq!(
        query_rows(
            execute(
                &engine,
                &mut session,
                "SELECT id FROM unique_expression_rows WHERE LOWER(email) = 'carol'",
            )
            .await
            .expect("new expression key lookup should succeed"),
        ),
        vec![vec![Value::BigInt(2)]]
    );
    engine
        .checkpoint_all()
        .await
        .expect("unique-index checkpoint should succeed");
    drop(session);
    drop(engine);

    let fresh = Engine::recover_at(
        build_storage(&storage_config).expect("fresh unique-index storage should open"),
        "node-unique-index-fresh",
        BootstrapIdentity::default(),
        Utc::now().timestamp_millis() + LEASE_TTL_MS + CLOCK_SKEW_MS + 1,
    )
    .await
    .expect("fresh recovery should load unique indexes");
    let mut fresh_session = fresh
        .open_session(104, "NEWERDB", "test_user")
        .await
        .expect("fresh unique-index session should open");
    let error = execute(
        &fresh,
        &mut fresh_session,
        "UPDATE unique_partial_rows SET email = 'same@example.test' WHERE id = 2",
    )
    .await
    .expect_err("fresh partial unique UPDATE must reject duplicate active value");
    assert_sqlstate(&error, "23505");
    assert_eq!(
        query_rows(
            execute(
                &fresh,
                &mut fresh_session,
                "SELECT id, email, active FROM unique_partial_rows WHERE id = 2",
            )
            .await
            .expect("partial unique row should remain unchanged after rejected UPDATE"),
        ),
        vec![vec![
            Value::BigInt(2),
            Value::String("other@example.test".into()),
            Value::Boolean(true),
        ]]
    );
    let error = execute(
        &fresh,
        &mut fresh_session,
        "UPDATE unique_expression_rows SET email = 'ALICE' WHERE id = 2",
    )
    .await
    .expect_err("fresh expression unique UPDATE must reject duplicate folded value");
    assert_sqlstate(&error, "23505");
    assert_eq!(
        query_rows(
            execute(
                &fresh,
                &mut fresh_session,
                "SELECT id, email FROM unique_expression_rows WHERE id = 2",
            )
            .await
            .expect("expression unique row should remain unchanged after rejected UPDATE"),
        ),
        vec![vec![Value::BigInt(2), Value::String("Carol".into())]]
    );
    assert_eq!(
        query_rows(
            execute(
                &fresh,
                &mut fresh_session,
                "DELETE FROM unique_expression_rows WHERE LOWER(email) = 'carol' RETURNING id",
            )
            .await
            .expect("fresh expression-index DELETE should succeed"),
        ),
        vec![vec![Value::BigInt(2)]]
    );
    assert_eq!(
        query_rows(
            execute(
                &fresh,
                &mut fresh_session,
                "SELECT id, email, active FROM unique_partial_rows ORDER BY id",
            )
            .await
            .expect("fresh partial unique read should succeed"),
        ),
        vec![
            vec![
                Value::BigInt(1),
                Value::String("same@example.test".into()),
                Value::Boolean(true),
            ],
            vec![
                Value::BigInt(2),
                Value::String("other@example.test".into()),
                Value::Boolean(true),
            ],
        ]
    );
    assert_eq!(
        query_rows(
            execute(
                &fresh,
                &mut fresh_session,
                "SELECT id, email FROM unique_expression_rows ORDER BY id",
            )
            .await
            .expect("fresh expression unique read should succeed"),
        ),
        vec![vec![Value::BigInt(1), Value::String("Alice".into())]]
    );
    let error = execute(
        &fresh,
        &mut fresh_session,
        "INSERT INTO unique_partial_rows VALUES (3, 'same@example.test', TRUE)",
    )
    .await
    .expect_err("fresh partial unique index must reject duplicate active value");
    assert_sqlstate(&error, "23505");
    let error = execute(
        &fresh,
        &mut fresh_session,
        "INSERT INTO unique_expression_rows VALUES (3, 'ALICE')",
    )
    .await
    .expect_err("fresh expression unique index must reject case-folded duplicate");
    assert_sqlstate(&error, "23505");
}

#[tokio::test]
#[allow(clippy::too_many_lines)]
async fn serializable_snapshot_ignores_newer_physical_index_tombstones() {
    let (_temp_fs, storage_config, _engine_a, database_id, table_id, index_id) =
        setup_large_index_checkpoint(true).await;
    let storage = build_storage(&storage_config).expect("snapshot storage should initialize");
    let engine = Engine::recover_at(
        storage,
        "node-snapshot-index",
        BootstrapIdentity::default(),
        Utc::now().timestamp_millis() + LEASE_TTL_MS + CLOCK_SKEW_MS + 1,
    )
    .await
    .expect("fresh recovery should initialize the index snapshot test");
    let mut snapshot = engine
        .open_session(93, "NEWERDB", "test_user")
        .await
        .expect("serializable index snapshot session should open");
    execute(&engine, &mut snapshot, "BEGIN ISOLATION LEVEL SERIALIZABLE")
        .await
        .expect("serializable snapshot should begin before the index update");

    let mut writer = engine
        .open_session(94, "NEWERDB", "test_user")
        .await
        .expect("index writer session should open");
    execute(
        &engine,
        &mut writer,
        "UPDATE indexed_sst_rows SET token = 'moved' WHERE id = 1",
    )
    .await
    .expect("writer should update the indexed value");
    engine
        .checkpoint_all()
        .await
        .expect("checkpoint should publish the index tombstone after the snapshot began");
    let checkpoint_storage =
        build_storage(&storage_config).expect("manifest storage should initialize");
    let manifest = read_manifest(&checkpoint_storage, database_id).await;
    assert!(manifest.index_files.iter().any(|file| {
        file.table_id == table_id.to_string()
            && file.index_id == index_id.to_string()
            && file.level == 0
    }));

    assert_eq!(
        query_rows(
            execute(
                &engine,
                &mut snapshot,
                "SELECT id FROM indexed_sst_rows WHERE token = 'old'",
            )
            .await
            .expect("old serializable snapshot should ignore the newer index tombstone"),
        ),
        vec![vec![Value::BigInt(1)]]
    );
    execute(&engine, &mut snapshot, "ROLLBACK")
        .await
        .expect("serializable index snapshot should finish");

    let mut current = engine
        .open_session(95, "NEWERDB", "test_user")
        .await
        .expect("current index session should open");
    assert!(
        query_rows(
            execute(
                &engine,
                &mut current,
                "SELECT id FROM indexed_sst_rows WHERE token = 'old'",
            )
            .await
            .expect("current index lookup should succeed")
        )
        .is_empty()
    );
}

#[allow(clippy::too_many_lines)]
async fn recover_interrupted_index_build(
    fail_sequence_offset: u64,
    node_suffix: &str,
) -> (TempFs, StorageConfig, Uuid, Uuid) {
    let temp_fs = TempFs::new();
    let storage_config = StorageConfig::fs(temp_fs.path());
    InstanceStore::new(
        build_operator(&storage_config).expect("filesystem operator should initialize"),
    )
    .expect("instance store should initialize")
    .init(InstanceDescriptor::new("online-index-recovery-test"))
    .await
    .expect("fresh filesystem should initialize the instance descriptor");
    let injector = FaultInjector::default();
    let storage = build_storage(&storage_config)
        .expect("fault-injected storage should initialize")
        .with_fault_injector(injector.clone());
    let engine = Engine::recover(storage.clone(), "node-a", BootstrapIdentity::default())
        .await
        .expect("node A should recover the online-index test instance");
    let mut session = engine
        .open_session(96, "NEWERDB", "test_user")
        .await
        .expect("online-index setup session should open");
    execute(
        &engine,
        &mut session,
        "CREATE TABLE online_index_rows (id BIGINT PRIMARY KEY, token TEXT NOT NULL)",
    )
    .await
    .expect("online-index table should be created");
    execute(
        &engine,
        &mut session,
        "INSERT INTO online_index_rows VALUES (1, 'one'), (2, 'two')",
    )
    .await
    .expect("online-index seed rows should commit");
    let system_head = SystemStore::from_storage(storage.clone())
        .head()
        .await
        .expect("system head should be readable before interrupted build");
    let epoch = system_head.fencing_epoch;
    let failed_wal = system_wal_key(epoch, system_head.sequence + fail_sequence_offset);
    injector
        .fail_next(FaultOperation::WriteImmutable, Some(failed_wal))
        .await;
    let error = execute(
        &engine,
        &mut session,
        "CREATE INDEX online_index_token ON online_index_rows (token)",
    )
    .await
    .expect_err("fault injection should interrupt the online index build");
    assert_sqlstate(&error, "XX001");
    let catalog = engine.catalog_snapshot().await;
    let database = catalog
        .database("NEWERDB")
        .expect("online-index database should exist");
    let table = &database.schemas["PUBLIC"].tables["ONLINE_INDEX_ROWS"];
    let index = table
        .indexes
        .get("ONLINE_INDEX_TOKEN")
        .expect("interrupted index should remain in the catalog");
    assert_eq!(
        index.state,
        if fail_sequence_offset == 2 {
            IndexState::Building
        } else {
            IndexState::CatchingUp
        }
    );
    let database_id = database.id;
    let table_id = table.id;
    drop(catalog);
    execute(
        &engine,
        &mut session,
        "INSERT INTO online_index_rows VALUES (3, 'three')",
    )
    .await
    .expect("DML during an interrupted build should remain writable");
    drop(engine);
    let recovered = Engine::recover_at(
        build_storage(&storage_config).expect("fresh recovery storage should initialize"),
        node_suffix,
        BootstrapIdentity::default(),
        Utc::now().timestamp_millis() + LEASE_TTL_MS + CLOCK_SKEW_MS + 1,
    )
    .await
    .expect("fresh recovery should resume the interrupted online index build");
    let catalog = recovered.catalog_snapshot().await;
    let index = &catalog
        .database("NEWERDB")
        .expect("recovered database should exist")
        .schemas["PUBLIC"]
        .tables["ONLINE_INDEX_ROWS"]
        .indexes["ONLINE_INDEX_TOKEN"];
    assert_eq!(index.state, IndexState::Ready);
    let mut recovered_session = recovered
        .open_session(97, "NEWERDB", "test_user")
        .await
        .expect("recovered online-index session should open");
    assert_eq!(
        query_rows(
            execute(
                &recovered,
                &mut recovered_session,
                "SELECT id FROM online_index_rows WHERE token = 'three'",
            )
            .await
            .expect("resumed index should include DML committed during the build"),
        ),
        vec![vec![Value::BigInt(3)]]
    );
    (temp_fs, storage_config, database_id, table_id)
}

#[tokio::test]
async fn fresh_recovery_resumes_building_and_catching_up_indexes() {
    let (_building_fs, _building_config, _building_database, _building_table) =
        recover_interrupted_index_build(2, "node-building-recovery").await;
    let (_catching_up_fs, _catching_up_config, _catching_up_database, _catching_up_table) =
        recover_interrupted_index_build(3, "node-catching-up-recovery").await;
}

#[tokio::test]
async fn fresh_recovery_removes_failed_duplicate_unique_index_and_allows_retry() {
    let temp_fs = TempFs::new();
    let storage_config = StorageConfig::fs(temp_fs.path());
    InstanceStore::new(
        build_operator(&storage_config).expect("filesystem operator should initialize"),
    )
    .expect("instance store should initialize")
    .init(InstanceDescriptor::new("online-unique-index-failure-test"))
    .await
    .expect("fresh filesystem should initialize the instance descriptor");
    let engine = Engine::recover(
        build_storage(&storage_config).expect("unique-index storage should initialize"),
        "node-a",
        BootstrapIdentity::default(),
    )
    .await
    .expect("node A should recover the unique-index test instance");
    let mut session = engine
        .open_session(98, "NEWERDB", "test_user")
        .await
        .expect("unique-index session should open");
    execute(
        &engine,
        &mut session,
        "CREATE TABLE online_unique_rows (id BIGINT PRIMARY KEY, token TEXT NOT NULL)",
    )
    .await
    .expect("unique-index table should be created");
    execute(
        &engine,
        &mut session,
        "INSERT INTO online_unique_rows VALUES (1, 'same'), (2, 'same')",
    )
    .await
    .expect("duplicate seed rows should commit before index validation");
    let error = execute(
        &engine,
        &mut session,
        "CREATE UNIQUE INDEX online_unique_token ON online_unique_rows (token)",
    )
    .await
    .expect_err("duplicate existing values must fail unique index validation");
    assert_sqlstate(&error, "23505");
    let catalog = engine.catalog_snapshot().await;
    assert!(
        !catalog
            .database("NEWERDB")
            .expect("database should exist")
            .schemas["PUBLIC"]
            .tables["ONLINE_UNIQUE_ROWS"]
            .indexes
            .contains_key("ONLINE_UNIQUE_TOKEN")
    );
    execute(
        &engine,
        &mut session,
        "DELETE FROM online_unique_rows WHERE id = 2",
    )
    .await
    .expect("duplicate row should be removable after failed index cleanup");
    execute(
        &engine,
        &mut session,
        "CREATE UNIQUE INDEX online_unique_token ON online_unique_rows (token)",
    )
    .await
    .expect("same-name unique index should be retryable after cleanup");
    assert_eq!(
        engine
            .catalog_snapshot()
            .await
            .database("NEWERDB")
            .expect("database should exist")
            .schemas["PUBLIC"]
            .tables["ONLINE_UNIQUE_ROWS"]
            .indexes["ONLINE_UNIQUE_TOKEN"]
            .state,
        IndexState::Ready
    );
}
