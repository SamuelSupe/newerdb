use std::{
    fs,
    path::{Path, PathBuf},
    sync::Arc,
};

use chrono::Utc;
use newerdb_engine::{BootstrapIdentity, Engine, EngineResult, Row, Session, StatementResult};
use newerdb_sql::{Statement, parse_one};
use newerdb_storage::{
    CLOCK_SKEW_MS, DatabaseStore, InstanceDescriptor, InstanceStore, LEASE_TTL_MS, StorageConfig,
    WalBatch, build_operator, build_storage,
};
use tokio::sync::Barrier;
use uuid::Uuid;

struct TempFs {
    root: PathBuf,
}

impl TempFs {
    fn new() -> Self {
        let root = std::env::temp_dir().join(format!("newerdb-engine-group-{}", Uuid::new_v4()));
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

async fn execute(
    engine: &Engine,
    session: &mut Session,
    sql: &str,
) -> EngineResult<StatementResult> {
    let statement = parse(sql);
    engine.execute(session, &statement, &[]).await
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

async fn new_durable_engine(temp_fs: &TempFs, node_id: &str) -> Engine {
    let config = StorageConfig::fs(temp_fs.path());
    if node_id == "node-a" {
        InstanceStore::new(build_operator(&config).expect("filesystem operator should initialize"))
            .expect("instance store should initialize")
            .init(InstanceDescriptor::new("group-commit-test"))
            .await
            .expect("fresh filesystem should initialize the instance descriptor");
    }
    Engine::recover(
        build_storage(&config).expect("durable storage should initialize"),
        node_id,
        BootstrapIdentity::default(),
    )
    .await
    .expect("durable engine should recover")
}

async fn database_recovery(temp_fs: &TempFs, database_id: Uuid) -> newerdb_storage::Recovery {
    let config = StorageConfig::fs(temp_fs.path());
    let storage = build_storage(&config).expect("durable storage should initialize");
    DatabaseStore::from_storage(storage, database_id.to_string())
        .expect("database store should initialize")
        .recover()
        .await
        .expect("database WAL should recover")
}

async fn database_id(engine: &Engine) -> Uuid {
    engine
        .catalog_snapshot()
        .await
        .database("NEWERDB")
        .expect("default database should exist")
        .id
}

async fn commit_insert_wave(
    engine: Arc<Engine>,
    table: &'static str,
    ids: Vec<i64>,
    session_base: u64,
) -> Vec<EngineResult<()>> {
    let barrier = Arc::new(Barrier::new(ids.len()));
    let mut tasks = Vec::with_capacity(ids.len());
    for (offset, id) in ids.into_iter().enumerate() {
        let engine = engine.clone();
        let barrier = barrier.clone();
        tasks.push(tokio::spawn(async move {
            let mut session = engine
                .open_session(session_base + offset as u64, "NEWERDB", "test_user")
                .await
                .expect("test session should open");
            let mut setup_error = execute(&engine, &mut session, "BEGIN").await.err();
            if setup_error.is_none() {
                setup_error = execute(
                    &engine,
                    &mut session,
                    &format!("INSERT INTO {table} VALUES ({id}, 'value-{id}')"),
                )
                .await
                .err();
            }
            barrier.wait().await;
            if let Some(error) = setup_error {
                return Err(error);
            }
            execute(&engine, &mut session, "COMMIT").await.map(|_| ())
        }));
    }
    let mut results = Vec::with_capacity(tasks.len());
    for task in tasks {
        results.push(task.await.expect("commit task should not panic"));
    }
    results
}

async fn commit_wave_with_sql(
    engine: Arc<Engine>,
    sql_by_task: Vec<String>,
    session_base: u64,
) -> Vec<EngineResult<()>> {
    let barrier = Arc::new(Barrier::new(sql_by_task.len()));
    let mut tasks = Vec::with_capacity(sql_by_task.len());
    for (offset, dml) in sql_by_task.into_iter().enumerate() {
        let engine = engine.clone();
        let barrier = barrier.clone();
        tasks.push(tokio::spawn(async move {
            let mut session = engine
                .open_session(session_base + offset as u64, "NEWERDB", "test_user")
                .await
                .expect("test session should open");
            let mut setup_error =
                execute(&engine, &mut session, "BEGIN ISOLATION LEVEL SERIALIZABLE")
                    .await
                    .err();
            if setup_error.is_none() {
                setup_error = execute(&engine, &mut session, &dml).await.err();
            }
            barrier.wait().await;
            if let Some(error) = setup_error {
                return Err(error);
            }
            execute(&engine, &mut session, "COMMIT").await.map(|_| ())
        }));
    }
    let mut results = Vec::with_capacity(tasks.len());
    for task in tasks {
        results.push(task.await.expect("commit task should not panic"));
    }
    results
}

#[allow(clippy::too_many_lines)]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn group_commit_publishes_multi_transaction_wal_and_recovers() {
    let temp_fs = TempFs::new();
    let engine = Arc::new(new_durable_engine(&temp_fs, "node-a").await);
    let mut setup = engine
        .open_session(1, "NEWERDB", "test_user")
        .await
        .expect("setup session should open");
    execute(
        &engine,
        &mut setup,
        "CREATE TABLE group_rows (id BIGINT PRIMARY KEY, value TEXT NOT NULL)",
    )
    .await
    .expect("group commit table should be created");

    let before = engine.commit_metrics().snapshot();
    let committed = commit_insert_wave(engine.clone(), "group_rows", (1..=32).collect(), 100).await;
    let successes = committed.iter().filter(|result| result.is_ok()).count();
    assert_eq!(successes, 32, "every independent transaction should commit");
    let after = engine.commit_metrics().snapshot();
    assert_eq!(after.wal_transactions - before.wal_transactions, 32);
    assert!(after.wal_batches - before.wal_batches < 32);
    assert!(after.grouped_batches > before.grouped_batches);
    assert!(after.max_transactions_per_batch > 1);

    let database_id = database_id(&engine).await;
    let recovery = database_recovery(&temp_fs, database_id).await;
    assert_eq!(
        recovery
            .transactions
            .iter()
            .map(|transaction| transaction.row_mutations.len())
            .sum::<usize>(),
        32
    );
    assert!(
        recovery
            .batches
            .iter()
            .any(|batch| batch.transactions.len() > 1),
        "the authoritative WAL chain should contain a true multi-transaction batch"
    );
    assert!(recovery.batches.iter().all(|batch| {
        batch
            .transactions
            .iter()
            .all(|transaction| !transaction.row_mutations.is_empty())
    }));

    let fresh = Engine::recover_at(
        build_storage(&StorageConfig::fs(temp_fs.path())).expect("fresh storage should initialize"),
        "node-b",
        BootstrapIdentity::default(),
        Utc::now().timestamp_millis() + LEASE_TTL_MS + CLOCK_SKEW_MS + 1,
    )
    .await
    .expect("fresh node should recover the grouped WAL");
    let mut session = fresh
        .open_session(2, "NEWERDB", "test_user")
        .await
        .expect("fresh session should open");
    let rows = query_rows(
        execute(
            &fresh,
            &mut session,
            "SELECT id FROM group_rows ORDER BY id",
        )
        .await
        .expect("fresh node should query all grouped rows"),
    );
    assert_eq!(rows.len(), 32);
    assert_eq!(
        rows.first().expect("first row should exist")[0],
        newerdb_engine::Value::BigInt(1)
    );
    assert_eq!(
        rows.last().expect("last row should exist")[0],
        newerdb_engine::Value::BigInt(32)
    );
}

#[allow(clippy::too_many_lines)]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn group_commit_rejects_same_key_write_skew_and_phantom_conflicts() {
    let temp_fs = TempFs::new();
    let engine = Arc::new(new_durable_engine(&temp_fs, "node-a").await);
    let mut setup = engine
        .open_session(1, "NEWERDB", "test_user")
        .await
        .expect("setup session should open");
    execute(
        &engine,
        &mut setup,
        "CREATE TABLE same_key (id BIGINT PRIMARY KEY, value TEXT)",
    )
    .await
    .expect("same-key table should be created");
    execute(
        &engine,
        &mut setup,
        "CREATE TABLE skew_rows (id BIGINT PRIMARY KEY, enabled BOOLEAN NOT NULL)",
    )
    .await
    .expect("write-skew table should be created");
    execute(
        &engine,
        &mut setup,
        "INSERT INTO skew_rows VALUES (1, TRUE), (2, TRUE)",
    )
    .await
    .expect("write-skew seed rows should be inserted");
    execute(
        &engine,
        &mut setup,
        "CREATE TABLE phantom_rows (id BIGINT PRIMARY KEY, value TEXT)",
    )
    .await
    .expect("phantom table should be created");

    let same_key_results = commit_wave_with_sql(
        engine.clone(),
        vec![
            "INSERT INTO same_key VALUES (1, 'first')".to_owned(),
            "INSERT INTO same_key VALUES (1, 'second')".to_owned(),
        ],
        100,
    )
    .await;
    assert_eq!(
        same_key_results
            .iter()
            .filter(|result| result.is_ok())
            .count(),
        1
    );
    for result in same_key_results
        .iter()
        .filter_map(|result| result.as_ref().err())
    {
        assert!(matches!(result.sqlstate, "40001" | "23505"));
    }

    let skew_barrier = Arc::new(Barrier::new(2));
    let mut skew_tasks = Vec::new();
    for (session_id, id) in [(200_u64, 1_i64), (201, 2)] {
        let engine = engine.clone();
        let barrier = skew_barrier.clone();
        skew_tasks.push(tokio::spawn(async move {
            let mut session = engine
                .open_session(session_id, "NEWERDB", "test_user")
                .await
                .expect("write-skew session should open");
            execute(&engine, &mut session, "BEGIN ISOLATION LEVEL SERIALIZABLE")
                .await
                .expect("write-skew transaction should begin");
            execute(
                &engine,
                &mut session,
                "SELECT id FROM skew_rows WHERE enabled = TRUE",
            )
            .await
            .expect("write-skew read should succeed");
            execute(
                &engine,
                &mut session,
                &format!("UPDATE skew_rows SET enabled = FALSE WHERE id = {id}"),
            )
            .await
            .expect("write-skew mutation should stage");
            barrier.wait().await;
            execute(&engine, &mut session, "COMMIT").await
        }));
    }
    let mut skew_results = Vec::new();
    for task in skew_tasks {
        skew_results.push(task.await.expect("write-skew task should not panic"));
    }
    assert_eq!(
        skew_results.iter().filter(|result| result.is_ok()).count(),
        1
    );
    assert_eq!(
        skew_results
            .iter()
            .filter_map(|result| result.as_ref().err())
            .filter(|error| error.sqlstate == "40001")
            .count(),
        1,
        "same-batch serializable write skew must reject one transaction"
    );

    let phantom_barrier = Arc::new(Barrier::new(2));
    let mut phantom_tasks = Vec::new();
    for (session_id, id) in [(300_u64, 10_i64), (301, 11)] {
        let engine = engine.clone();
        let barrier = phantom_barrier.clone();
        phantom_tasks.push(tokio::spawn(async move {
            let mut session = engine
                .open_session(session_id, "NEWERDB", "test_user")
                .await
                .expect("phantom session should open");
            execute(&engine, &mut session, "BEGIN ISOLATION LEVEL SERIALIZABLE")
                .await
                .expect("phantom transaction should begin");
            execute(
                &engine,
                &mut session,
                "SELECT id FROM phantom_rows WHERE id >= 10",
            )
            .await
            .expect("phantom read should succeed");
            execute(
                &engine,
                &mut session,
                &format!("INSERT INTO phantom_rows VALUES ({id}, 'phantom-{id}')"),
            )
            .await
            .expect("phantom mutation should stage");
            barrier.wait().await;
            execute(&engine, &mut session, "COMMIT").await
        }));
    }
    let mut phantom_results = Vec::new();
    for task in phantom_tasks {
        phantom_results.push(task.await.expect("phantom task should not panic"));
    }
    assert_eq!(
        phantom_results
            .iter()
            .filter(|result| result.is_ok())
            .count(),
        1
    );
    assert_eq!(
        phantom_results
            .iter()
            .filter_map(|result| result.as_ref().err())
            .filter(|error| error.sqlstate == "40001")
            .count(),
        1,
        "same-batch serializable phantom write must reject one transaction"
    );
}

#[allow(clippy::too_many_lines)]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn group_commit_enforces_unique_and_foreign_key_constraints_across_transactions() {
    let temp_fs = TempFs::new();
    let engine = Arc::new(new_durable_engine(&temp_fs, "node-a").await);
    let mut setup = engine
        .open_session(1, "NEWERDB", "test_user")
        .await
        .expect("setup session should open");
    execute(
        &engine,
        &mut setup,
        "CREATE TABLE unique_rows (id BIGINT PRIMARY KEY, token TEXT UNIQUE)",
    )
    .await
    .expect("unique table should be created");
    let unique_results = commit_wave_with_sql(
        engine.clone(),
        vec![
            "INSERT INTO unique_rows VALUES (1, 'same')".to_owned(),
            "INSERT INTO unique_rows VALUES (2, 'same')".to_owned(),
        ],
        400,
    )
    .await;
    assert_eq!(
        unique_results
            .iter()
            .filter(|result| result.is_ok())
            .count(),
        1
    );
    assert!(
        unique_results
            .iter()
            .filter_map(|result| result.as_ref().err())
            .all(|error| matches!(error.sqlstate, "40001" | "23505"))
    );

    execute(
        &engine,
        &mut setup,
        "CREATE TABLE fk_parents_group (id BIGINT PRIMARY KEY, label TEXT)",
    )
    .await
    .expect("parent table should be created");
    execute(
        &engine,
        &mut setup,
        "CREATE TABLE fk_children_group (id BIGINT PRIMARY KEY, parent_id BIGINT REFERENCES fk_parents_group(id))",
    )
    .await
    .expect("child table should be created");

    let catalog = engine.catalog_snapshot().await;
    let database = catalog
        .database("NEWERDB")
        .expect("default database should exist");
    let parent_table_id = database.schemas["PUBLIC"].tables["FK_PARENTS_GROUP"]
        .id
        .to_string();
    let child_table_id = database.schemas["PUBLIC"].tables["FK_CHILDREN_GROUP"]
        .id
        .to_string();

    // FK checks are immediate. An uncommitted parent transaction must not make
    // a child INSERT valid merely because both transactions might be queued
    // for the same group commit.
    let barrier = Arc::new(Barrier::new(2));
    let parent_engine = engine.clone();
    let parent_barrier = barrier.clone();
    let parent = tokio::spawn(async move {
        let mut session = parent_engine
            .open_session(500, "NEWERDB", "test_user")
            .await
            .expect("parent session should open");
        execute(
            &parent_engine,
            &mut session,
            "BEGIN ISOLATION LEVEL SERIALIZABLE",
        )
        .await
        .expect("parent transaction should begin");
        execute(
            &parent_engine,
            &mut session,
            "INSERT INTO fk_parents_group VALUES (1, 'parent')",
        )
        .await
        .expect("parent mutation should stage");
        parent_barrier.wait().await;
        execute(&parent_engine, &mut session, "COMMIT").await
    });
    let child_engine = engine.clone();
    let child_barrier = barrier.clone();
    let child = tokio::spawn(async move {
        let mut session = child_engine
            .open_session(501, "NEWERDB", "test_user")
            .await
            .expect("child session should open");
        execute(
            &child_engine,
            &mut session,
            "BEGIN ISOLATION LEVEL SERIALIZABLE",
        )
        .await
        .expect("child transaction should begin");
        let insert = execute(
            &child_engine,
            &mut session,
            "INSERT INTO fk_children_group VALUES (1, 1)",
        )
        .await;
        child_barrier.wait().await;
        insert
    });
    let parent_result = parent.await.expect("parent task should not panic");
    let child_insert_result = child.await.expect("child task should not panic");
    assert!(parent_result.is_ok(), "parent transaction should commit");
    let child_error = child_insert_result
        .as_ref()
        .expect_err("child INSERT must fail before either transaction commits");
    assert_eq!(child_error.sqlstate, "23503");

    // With the parent committed, independent child transactions can all be
    // checked immediately and grouped into one or more WAL batches.
    let before_children = engine.commit_metrics().snapshot();
    let child_results = commit_wave_with_sql(
        engine.clone(),
        (10..=17)
            .map(|id| format!("INSERT INTO fk_children_group VALUES ({id}, 1)"))
            .collect(),
        600,
    )
    .await;
    assert!(child_results.iter().all(Result::is_ok));
    let after_children = engine.commit_metrics().snapshot();
    assert_eq!(
        after_children.wal_transactions - before_children.wal_transactions,
        8
    );
    assert!(after_children.grouped_batches > before_children.grouped_batches);
    assert!(after_children.wal_batches - before_children.wal_batches < 8);

    let mut verify = engine
        .open_session(502, "NEWERDB", "test_user")
        .await
        .expect("verification session should open");
    assert_eq!(
        query_rows(
            execute(
                &engine,
                &mut verify,
                "SELECT id, parent_id FROM fk_children_group ORDER BY id",
            )
            .await
            .expect("committed child rows should be queryable")
        )
        .len(),
        8
    );

    // A parent delete racing with a child insert for the same parent must
    // serialize, leaving no reachable child row whose parent was deleted.
    execute(
        &engine,
        &mut setup,
        "INSERT INTO fk_parents_group VALUES (2, 'race-parent')",
    )
    .await
    .expect("race parent should commit before the race starts");
    let race_barrier = Arc::new(Barrier::new(2));
    let delete_engine = engine.clone();
    let delete_barrier = race_barrier.clone();
    let delete_task = tokio::spawn(async move {
        let mut session = delete_engine
            .open_session(700, "NEWERDB", "test_user")
            .await
            .expect("delete session should open");
        execute(
            &delete_engine,
            &mut session,
            "BEGIN ISOLATION LEVEL SERIALIZABLE",
        )
        .await
        .expect("delete transaction should begin");
        execute(
            &delete_engine,
            &mut session,
            "DELETE FROM fk_parents_group WHERE id = 2",
        )
        .await
        .expect("parent delete should stage while no child references it");
        delete_barrier.wait().await;
        execute(&delete_engine, &mut session, "COMMIT").await
    });
    let insert_engine = engine.clone();
    let insert_barrier = race_barrier.clone();
    let insert_task = tokio::spawn(async move {
        let mut session = insert_engine
            .open_session(701, "NEWERDB", "test_user")
            .await
            .expect("race child session should open");
        execute(
            &insert_engine,
            &mut session,
            "BEGIN ISOLATION LEVEL SERIALIZABLE",
        )
        .await
        .expect("race child transaction should begin");
        execute(
            &insert_engine,
            &mut session,
            "INSERT INTO fk_children_group VALUES (99, 2)",
        )
        .await
        .expect("race child INSERT should see the committed parent");
        insert_barrier.wait().await;
        execute(&insert_engine, &mut session, "COMMIT").await
    });
    let delete_result = delete_task.await.expect("delete task should not panic");
    let insert_result = insert_task.await.expect("insert task should not panic");
    assert_eq!(
        [delete_result.is_ok(), insert_result.is_ok()]
            .into_iter()
            .filter(|committed| *committed)
            .count(),
        1,
        "parent delete and child insert must not both commit"
    );
    for error in [&delete_result, &insert_result]
        .into_iter()
        .filter_map(|result| result.as_ref().err())
    {
        assert_eq!(error.sqlstate, "40001");
        assert!(error.retryable);
    }

    let database_id = database_id(&engine).await;
    let recovery = database_recovery(&temp_fs, database_id).await;
    assert!(
        recovery.batches.iter().any(|batch| {
            batch
                .transactions
                .iter()
                .filter(|transaction| {
                    transaction
                        .row_mutations
                        .iter()
                        .any(|mutation| match mutation {
                            newerdb_storage::RowMutation::Put { table, .. }
                            | newerdb_storage::RowMutation::Delete { table, .. } => {
                                table == &child_table_id
                            }
                        })
                })
                .count()
                > 1
        }),
        "independent valid child transactions should share a grouped WAL batch"
    );
    let fk_transaction_count = recovery
        .transactions
        .iter()
        .filter(|transaction| {
            transaction
                .row_mutations
                .iter()
                .any(|mutation| match mutation {
                    newerdb_storage::RowMutation::Put { table, .. }
                    | newerdb_storage::RowMutation::Delete { table, .. } => {
                        table == &parent_table_id || table == &child_table_id
                    }
                })
        })
        .count();
    // The reachable WAL always contains the initial parent, eight valid
    // children, the committed race parent, and exactly one race winner.
    assert_eq!(
        fk_transaction_count, 11,
        "all committed parent/child transactions should be reachable in the WAL"
    );

    let fresh = Engine::recover_at(
        build_storage(&StorageConfig::fs(temp_fs.path())).expect("fresh storage should initialize"),
        "node-b",
        BootstrapIdentity::default(),
        Utc::now().timestamp_millis() + LEASE_TTL_MS + CLOCK_SKEW_MS + 1,
    )
    .await
    .expect("fresh node should recover parent and child transactions");
    let mut fresh_session = fresh
        .open_session(503, "NEWERDB", "test_user")
        .await
        .expect("fresh verification session should open");
    let fresh_parent = query_rows(
        execute(
            &fresh,
            &mut fresh_session,
            "SELECT id FROM fk_parents_group WHERE id = 2",
        )
        .await
        .expect("fresh node should query the race parent"),
    );
    let fresh_child = query_rows(
        execute(
            &fresh,
            &mut fresh_session,
            "SELECT id FROM fk_children_group WHERE id = 99",
        )
        .await
        .expect("fresh node should query the race child"),
    );
    assert!(
        !fresh_parent.is_empty() || fresh_child.is_empty(),
        "recovery must not expose a child row without its parent"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn read_only_commit_does_not_publish_wal() {
    let temp_fs = TempFs::new();
    let engine = Arc::new(new_durable_engine(&temp_fs, "node-a").await);
    let mut setup = engine
        .open_session(1, "NEWERDB", "test_user")
        .await
        .expect("setup session should open");
    execute(
        &engine,
        &mut setup,
        "CREATE TABLE read_only_rows (id BIGINT PRIMARY KEY, value TEXT)",
    )
    .await
    .expect("read-only table should be created");
    let before = engine.commit_metrics().snapshot();
    let mut session = engine
        .open_session(2, "NEWERDB", "test_user")
        .await
        .expect("read-only session should open");
    execute(&engine, &mut session, "BEGIN ISOLATION LEVEL SERIALIZABLE")
        .await
        .expect("read-only transaction should begin");
    assert!(
        query_rows(
            execute(&engine, &mut session, "SELECT * FROM read_only_rows")
                .await
                .expect("read-only query should succeed")
        )
        .is_empty()
    );
    execute(&engine, &mut session, "COMMIT")
        .await
        .expect("read-only transaction should commit");
    let after = engine.commit_metrics().snapshot();
    assert_eq!(
        after, before,
        "read-only commit must not publish a WAL batch"
    );
    assert_eq!(engine.wal_tail_bytes(), 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn group_commit_over_64_transactions_preserves_all_sequences() {
    let temp_fs = TempFs::new();
    let engine = Arc::new(new_durable_engine(&temp_fs, "node-a").await);
    let mut setup = engine
        .open_session(1, "NEWERDB", "test_user")
        .await
        .expect("setup session should open");
    execute(
        &engine,
        &mut setup,
        "CREATE TABLE over_64_rows (id BIGINT PRIMARY KEY, value TEXT NOT NULL)",
    )
    .await
    .expect("over-64 table should be created");
    let before = engine.commit_metrics().snapshot();
    let committed =
        commit_insert_wave(engine.clone(), "over_64_rows", (1..=130).collect(), 1_000).await;
    assert!(committed.iter().all(Result::is_ok));
    let after = engine.commit_metrics().snapshot();
    assert_eq!(after.wal_transactions - before.wal_transactions, 130);
    assert!(after.wal_batches - before.wal_batches >= 2);

    let database_id = database_id(&engine).await;
    let recovery = database_recovery(&temp_fs, database_id).await;
    assert_eq!(recovery.transactions.len(), 130);
    assert!(recovery.batches.len() >= 2);
    for (expected, batch) in recovery.batches.iter().enumerate() {
        assert_eq!(batch.sequence, expected as u64 + 1);
        assert!(!batch.transactions.is_empty());
        assert!(batch.transactions.len() <= 64);
    }
    assert_eq!(
        recovery
            .batches
            .iter()
            .map(|batch: &WalBatch| batch.transactions.len())
            .sum::<usize>(),
        130
    );
}
