use std::{
    collections::BTreeSet,
    fs,
    path::{Path, PathBuf},
    sync::Arc,
};

use chrono::Utc;
use newerdb_engine::{
    BootstrapIdentity, Engine, EngineError, EngineResult, Row, Session, StatementResult, Value,
};
use newerdb_sql::{Statement, parse_one};
use newerdb_storage::{
    CLOCK_SKEW_MS, DatabaseStore, InstanceDescriptor, InstanceStore, LEASE_TTL_MS, StorageConfig,
    build_operator, build_storage,
};
use tokio::sync::Barrier;
use uuid::Uuid;

const WORKERS: usize = 4;
const COMMITS_PER_WORKER: usize = 6;
const READERS: usize = 2;
const READS_PER_READER: usize = 12;
const RENEWS: usize = 24;

struct TempFs {
    root: PathBuf,
}

impl TempFs {
    fn new() -> Self {
        let root = std::env::temp_dir().join(format!("newerdb-engine-lease-{}", Uuid::now_v7()));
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
    engine.execute(session, &parse(sql), &[]).await
}

async fn execute_with_parameters(
    engine: &Engine,
    session: &mut Session,
    sql: &str,
    parameters: &[Value],
) -> EngineResult<StatementResult> {
    engine.execute(session, &parse(sql), parameters).await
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

async fn new_engine(storage_config: &StorageConfig, node_id: &str) -> Arc<Engine> {
    Arc::new(
        Engine::recover(
            build_storage(storage_config).expect("durable storage should initialize"),
            node_id,
            BootstrapIdentity::default(),
        )
        .await
        .expect("durable engine should recover"),
    )
}

#[allow(clippy::too_many_lines)]
#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn renew_serializes_with_concurrent_commits_and_queries() {
    let temp_fs = TempFs::new();
    let storage_config = StorageConfig::fs(temp_fs.path());
    InstanceStore::new(
        build_operator(&storage_config).expect("filesystem operator should initialize"),
    )
    .expect("instance store should initialize")
    .init(InstanceDescriptor::new("lease-operation-concurrency"))
    .await
    .expect("instance descriptor should initialize");

    let engine = new_engine(&storage_config, "node-a").await;
    let mut setup_session = engine
        .open_session(1, "NEWERDB", "test_user")
        .await
        .expect("setup session should open");
    execute(
        &engine,
        &mut setup_session,
        "CREATE TABLE concurrent_rows (id BIGINT PRIMARY KEY, note TEXT NOT NULL)",
    )
    .await
    .expect("concurrency table should be created");

    let task_count = WORKERS + READERS + 1;
    let gate = Arc::new(Barrier::new(task_count));
    let mut tasks = Vec::with_capacity(task_count);

    for worker in 0..WORKERS {
        let engine = Arc::clone(&engine);
        let gate = Arc::clone(&gate);
        tasks.push(tokio::spawn(async move {
            let mut session = engine
                .open_session(100 + worker as u64, "NEWERDB", "test_user")
                .await?;
            gate.wait().await;
            for round in 0..COMMITS_PER_WORKER {
                tokio::task::yield_now().await;
                execute(&engine, &mut session, "BEGIN").await?;
                tokio::task::yield_now().await;
                let id = worker * COMMITS_PER_WORKER + round;
                execute(
                    &engine,
                    &mut session,
                    &format!(
                        "INSERT INTO concurrent_rows VALUES ({id}, 'worker-{worker}-{round}')"
                    ),
                )
                .await?;
                tokio::task::yield_now().await;
                execute(&engine, &mut session, "COMMIT").await?;
            }
            Ok::<(), EngineError>(())
        }));
    }

    for reader in 0..READERS {
        let engine = Arc::clone(&engine);
        let gate = Arc::clone(&gate);
        tasks.push(tokio::spawn(async move {
            let mut session = engine
                .open_session(200 + reader as u64, "NEWERDB", "test_user")
                .await?;
            gate.wait().await;
            for _ in 0..READS_PER_READER {
                tokio::task::yield_now().await;
                let _rows = query_rows(
                    execute(
                        &engine,
                        &mut session,
                        "SELECT id FROM concurrent_rows ORDER BY id",
                    )
                    .await?,
                );
            }
            Ok::<(), EngineError>(())
        }));
    }

    let renew_engine = Arc::clone(&engine);
    let renew_gate = Arc::clone(&gate);
    tasks.push(tokio::spawn(async move {
        renew_gate.wait().await;
        for _ in 0..RENEWS {
            tokio::task::yield_now().await;
            renew_engine.renew_lease().await?;
        }
        Ok::<(), EngineError>(())
    }));

    for task in tasks {
        task.await
            .expect("concurrent operation task should not panic")
            .expect("renew, commit, and query should not self-fence");
    }
    assert_eq!(engine.fencing_epoch().await, Some(1));

    let takeover_at = Utc::now().timestamp_millis() + LEASE_TTL_MS + CLOCK_SKEW_MS + 1;
    let fresh = Engine::recover_at(
        build_storage(&storage_config).expect("fresh storage should initialize"),
        "node-b",
        BootstrapIdentity::default(),
        takeover_at,
    )
    .await
    .expect("fresh node should recover after concurrent commits");
    let mut fresh_session = fresh
        .open_session(300, "NEWERDB", "test_user")
        .await
        .expect("fresh session should open");
    let rows = query_rows(
        execute(
            &fresh,
            &mut fresh_session,
            "SELECT id FROM concurrent_rows ORDER BY id",
        )
        .await
        .expect("fresh node should read every committed row"),
    );
    assert_eq!(rows.len(), WORKERS * COMMITS_PER_WORKER);
    let ids: BTreeSet<i64> = rows
        .iter()
        .map(|row| match row.first() {
            Some(Value::BigInt(id)) => *id,
            other => panic!("expected BIGINT id, got {other:?}"),
        })
        .collect();
    assert_eq!(ids.len(), WORKERS * COMMITS_PER_WORKER);
    assert_eq!(ids.first(), Some(&0));
    assert_eq!(
        ids.last(),
        Some(&i64::try_from(WORKERS * COMMITS_PER_WORKER - 1).expect("test id fits in i64"))
    );
}

#[allow(clippy::too_many_lines)]
#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn checkpoint_activation_preserves_concurrent_wal_tail_and_latest_lease() {
    let temp_fs = TempFs::new();
    let storage_config = StorageConfig::fs(temp_fs.path());
    InstanceStore::new(
        build_operator(&storage_config).expect("filesystem operator should initialize"),
    )
    .expect("instance store should initialize")
    .init(InstanceDescriptor::new("checkpoint-lease-concurrency"))
    .await
    .expect("instance descriptor should initialize");

    let engine = new_engine(&storage_config, "node-a").await;
    let mut setup_session = engine
        .open_session(1, "NEWERDB", "test_user")
        .await
        .expect("setup session should open");
    execute(
        &engine,
        &mut setup_session,
        "CREATE TABLE checkpoint_rows (id BIGINT PRIMARY KEY, note TEXT NOT NULL)",
    )
    .await
    .expect("checkpoint table should be created");

    let mut parameters = Vec::with_capacity(16);
    for id in 0_i64..8 {
        parameters.push(Value::BigInt(id));
        parameters.push(Value::String(
            "checkpoint-payload-".to_owned() + &"x".repeat(700_000),
        ));
    }
    execute_with_parameters(
        &engine,
        &mut setup_session,
        "INSERT INTO checkpoint_rows VALUES ($1, $2), ($3, $4), ($5, $6), ($7, $8), ($9, $10), ($11, $12), ($13, $14), ($15, $16)",
        &parameters,
    )
    .await
    .expect("checkpoint rows should commit");

    let gate = Arc::new(Barrier::new(3));
    let checkpoint_engine = Arc::clone(&engine);
    let checkpoint_gate = Arc::clone(&gate);
    let checkpoint = tokio::spawn(async move {
        checkpoint_gate.wait().await;
        for _ in 0..4 {
            checkpoint_engine.checkpoint_all().await?;
            tokio::task::yield_now().await;
        }
        Ok::<(), EngineError>(())
    });
    let renew_engine = Arc::clone(&engine);
    let renew_gate = Arc::clone(&gate);
    let renew = tokio::spawn(async move {
        renew_gate.wait().await;
        for _ in 0..32 {
            tokio::task::yield_now().await;
            renew_engine.renew_lease().await?;
        }
        Ok::<(), EngineError>(())
    });
    let writer_engine = Arc::clone(&engine);
    let writer_gate = Arc::clone(&gate);
    let writer = tokio::spawn(async move {
        let mut session = writer_engine
            .open_session(3, "NEWERDB", "test_user")
            .await?;
        writer_gate.wait().await;
        for id in 100_i64..124 {
            tokio::task::yield_now().await;
            execute(
                &writer_engine,
                &mut session,
                &format!("INSERT INTO checkpoint_rows VALUES ({id}, 'wal-tail-{id}')"),
            )
            .await?;
        }
        Ok::<(), EngineError>(())
    });
    checkpoint
        .await
        .expect("checkpoint task should not panic")
        .expect("checkpoint should not self-fence during renewal");
    renew
        .await
        .expect("renewal task should not panic")
        .expect("renewal should succeed while checkpoint publishes");
    writer
        .await
        .expect("concurrent writer task should not panic")
        .expect("commits should continue while checkpoint SSTs are prepared");
    assert_eq!(engine.fencing_epoch().await, Some(1));

    let takeover_at = Utc::now().timestamp_millis() + LEASE_TTL_MS + CLOCK_SKEW_MS + 1;
    let fresh_storage = build_storage(&storage_config).expect("fresh storage should initialize");
    let fresh = Engine::recover_at(
        fresh_storage.clone(),
        "node-b",
        BootstrapIdentity::default(),
        takeover_at,
    )
    .await
    .expect("fresh node should recover the activated checkpoint");
    let database_id = fresh
        .catalog_snapshot()
        .await
        .database("NEWERDB")
        .expect("NEWERDB should be present")
        .id;
    let head = DatabaseStore::from_storage(fresh_storage, database_id.to_string())
        .expect("fresh database store should initialize")
        .head()
        .await
        .expect("fresh database head should be readable");
    assert!(
        head.manifest.is_some(),
        "checkpoint activation should persist"
    );

    let mut fresh_session = fresh
        .open_session(2, "NEWERDB", "test_user")
        .await
        .expect("fresh session should open");
    let rows = query_rows(
        execute(
            &fresh,
            &mut fresh_session,
            "SELECT id, note FROM checkpoint_rows ORDER BY id",
        )
        .await
        .expect("fresh node should restore checkpoint rows"),
    );
    assert_eq!(rows.len(), 32);
    let ids = rows
        .iter()
        .map(|row| match row.first() {
            Some(Value::BigInt(id)) => *id,
            other => panic!("expected BIGINT id, got {other:?}"),
        })
        .collect::<BTreeSet<_>>();
    assert!((0_i64..8).all(|id| ids.contains(&id)));
    assert!((100_i64..124).all(|id| ids.contains(&id)));
}
