use std::{sync::Arc, time::Duration};

use newerdb_engine::{
    Catalog, Engine, EngineError, EngineResult, Row, Session, StatementResult, Value,
};
use newerdb_sql::{Statement, parse_one};
use tokio::{sync::Notify, task::JoinHandle, time::timeout};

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

fn query_rows(result: StatementResult) -> Vec<Row> {
    match result {
        StatementResult::Query { rows, .. } => rows,
        StatementResult::Command { tag, .. } => panic!("expected query, got {tag}"),
        StatementResult::QuerySpilled { .. } => {
            panic!("expected materialized query, got spilled query")
        }
    }
}

fn assert_sqlstate(error: &EngineError, expected: &str) {
    assert_eq!(error.sqlstate, expected, "unexpected engine error: {error}");
}

async fn assert_pending<T>(handle: &mut JoinHandle<T>, operation: &str) {
    assert!(
        timeout(Duration::from_millis(100), &mut *handle)
            .await
            .is_err(),
        "{operation} completed while an explicit transaction still held the DDL gate"
    );
}

#[allow(clippy::too_many_lines)]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn destructive_ddl_waits_for_rollback_or_session_drop() {
    let engine = Arc::new(Engine::new(Catalog::default()).expect("engine should initialize"));
    let mut setup = engine
        .open_session(1, "NEWERDB", "test_user")
        .await
        .expect("setup session should open");
    execute(
        &engine,
        &mut setup,
        "CREATE TABLE drop_rollback (id BIGINT PRIMARY KEY)",
    )
    .await
    .expect("drop test table should be created");

    let mut holder = engine
        .open_session(2, "NEWERDB", "test_user")
        .await
        .expect("holding session should open");
    execute(&engine, &mut holder, "BEGIN")
        .await
        .expect("holding transaction should begin");

    let drop_started = Arc::new(Notify::new());
    let drop_engine = engine.clone();
    let drop_signal = drop_started.clone();
    let mut drop_task = tokio::spawn(async move {
        let mut session = drop_engine
            .open_session(3, "NEWERDB", "test_user")
            .await
            .expect("drop session should open");
        drop_signal.notify_one();
        execute(&drop_engine, &mut session, "DROP TABLE drop_rollback").await
    });
    drop_started.notified().await;
    assert_pending(&mut drop_task, "DROP TABLE").await;

    execute(&engine, &mut holder, "ROLLBACK")
        .await
        .expect("rollback should release the DDL gate");
    assert!(
        drop_task.await.expect("drop task should not panic").is_ok(),
        "DROP TABLE should complete after ROLLBACK"
    );

    execute(
        &engine,
        &mut setup,
        "CREATE TABLE drop_session (id BIGINT PRIMARY KEY)",
    )
    .await
    .expect("second drop test table should be created");
    let mut dropped_session = engine
        .open_session(4, "NEWERDB", "test_user")
        .await
        .expect("second holding session should open");
    execute(&engine, &mut dropped_session, "BEGIN")
        .await
        .expect("second holding transaction should begin");

    let drop_started = Arc::new(Notify::new());
    let drop_engine = engine.clone();
    let drop_signal = drop_started.clone();
    let mut drop_task = tokio::spawn(async move {
        let mut session = drop_engine
            .open_session(5, "NEWERDB", "test_user")
            .await
            .expect("second drop session should open");
        drop_signal.notify_one();
        execute(&drop_engine, &mut session, "DROP TABLE drop_session").await
    });
    drop_started.notified().await;
    assert_pending(&mut drop_task, "DROP TABLE after session ownership").await;
    drop(dropped_session);
    assert!(
        drop_task
            .await
            .expect("second drop task should not panic")
            .is_ok(),
        "DROP TABLE should complete after the holding Session is dropped"
    );

    execute(&engine, &mut setup, "CREATE SCHEMA drop_schema_gate")
        .await
        .expect("schema should be created");
    execute(
        &engine,
        &mut setup,
        "CREATE TABLE drop_schema_gate.entries (id BIGINT PRIMARY KEY)",
    )
    .await
    .expect("schema table should be created");
    let mut schema_holder = engine
        .open_session(6, "NEWERDB", "test_user")
        .await
        .expect("schema holding session should open");
    execute(&engine, &mut schema_holder, "BEGIN")
        .await
        .expect("schema holding transaction should begin");
    let drop_started = Arc::new(Notify::new());
    let drop_engine = engine.clone();
    let drop_signal = drop_started.clone();
    let mut drop_schema_task = tokio::spawn(async move {
        let mut session = drop_engine
            .open_session(7, "NEWERDB", "test_user")
            .await
            .expect("schema drop session should open");
        drop_signal.notify_one();
        execute(
            &drop_engine,
            &mut session,
            "DROP SCHEMA drop_schema_gate CASCADE",
        )
        .await
    });
    drop_started.notified().await;
    assert_pending(&mut drop_schema_task, "DROP SCHEMA").await;
    execute(&engine, &mut schema_holder, "ROLLBACK")
        .await
        .expect("schema rollback should release the DDL gate");
    assert!(
        drop_schema_task
            .await
            .expect("schema drop task should not panic")
            .is_ok()
    );
    assert!(
        !engine
            .catalog_snapshot()
            .await
            .database("NEWERDB")
            .expect("default database should exist")
            .schemas
            .contains_key("DROP_SCHEMA_GATE")
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn queued_drop_blocks_new_automatic_insert_and_wins() {
    let engine = Arc::new(Engine::new(Catalog::default()).expect("engine should initialize"));
    let mut setup = engine
        .open_session(10, "NEWERDB", "test_user")
        .await
        .expect("setup session should open");
    execute(
        &engine,
        &mut setup,
        "CREATE TABLE queued_drop (id BIGINT PRIMARY KEY)",
    )
    .await
    .expect("queued drop table should be created");

    let mut holder = engine
        .open_session(11, "NEWERDB", "test_user")
        .await
        .expect("holding session should open");
    execute(&engine, &mut holder, "BEGIN")
        .await
        .expect("holding transaction should begin");

    let drop_started = Arc::new(Notify::new());
    let drop_engine = engine.clone();
    let drop_signal = drop_started.clone();
    let mut drop_task = tokio::spawn(async move {
        let mut session = drop_engine
            .open_session(12, "NEWERDB", "test_user")
            .await
            .expect("drop session should open");
        drop_signal.notify_one();
        execute(&drop_engine, &mut session, "DROP TABLE queued_drop").await
    });
    drop_started.notified().await;
    assert_pending(&mut drop_task, "queued DROP TABLE").await;

    let insert_started = Arc::new(Notify::new());
    let insert_engine = engine.clone();
    let insert_signal = insert_started.clone();
    let mut insert_task = tokio::spawn(async move {
        let mut session = insert_engine
            .open_session(13, "NEWERDB", "test_user")
            .await
            .expect("automatic insert session should open");
        insert_signal.notify_one();
        execute(
            &insert_engine,
            &mut session,
            "INSERT INTO queued_drop VALUES (1)",
        )
        .await
    });
    insert_started.notified().await;
    assert_pending(&mut insert_task, "automatic INSERT behind queued DROP").await;

    execute(&engine, &mut holder, "ROLLBACK")
        .await
        .expect("rollback should release the queued DDL");
    let drop_result = drop_task
        .await
        .expect("drop task should not panic")
        .expect("DROP TABLE should win the queued writer position");
    assert!(matches!(drop_result, StatementResult::Command { .. }));
    let insert_error = insert_task
        .await
        .expect("insert task should not panic")
        .expect_err("automatic INSERT must not cross a queued DROP TABLE");
    assert_sqlstate(&insert_error, "42P01");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn rename_table_waits_for_active_transaction() {
    let engine = Arc::new(Engine::new(Catalog::default()).expect("engine should initialize"));
    let mut setup = engine
        .open_session(20, "NEWERDB", "test_user")
        .await
        .expect("setup session should open");
    execute(
        &engine,
        &mut setup,
        "CREATE TABLE rename_gate (id BIGINT PRIMARY KEY, note TEXT)",
    )
    .await
    .expect("rename table should be created");
    execute(
        &engine,
        &mut setup,
        "INSERT INTO rename_gate VALUES (1, 'kept')",
    )
    .await
    .expect("rename row should be inserted");

    let mut holder = engine
        .open_session(21, "NEWERDB", "test_user")
        .await
        .expect("rename holding session should open");
    execute(&engine, &mut holder, "BEGIN")
        .await
        .expect("rename holding transaction should begin");
    let rename_started = Arc::new(Notify::new());
    let rename_engine = engine.clone();
    let rename_signal = rename_started.clone();
    let mut rename_task = tokio::spawn(async move {
        let mut session = rename_engine
            .open_session(22, "NEWERDB", "test_user")
            .await
            .expect("rename session should open");
        rename_signal.notify_one();
        execute(
            &rename_engine,
            &mut session,
            "ALTER TABLE rename_gate RENAME TO renamed_gate",
        )
        .await
    });
    rename_started.notified().await;
    assert_pending(&mut rename_task, "ALTER TABLE RENAME").await;
    execute(&engine, &mut holder, "ROLLBACK")
        .await
        .expect("rename rollback should release the DDL gate");
    rename_task
        .await
        .expect("rename task should not panic")
        .expect("rename should complete after transaction release");

    assert_eq!(
        query_rows(
            execute(
                &engine,
                &mut setup,
                "SELECT id, note FROM renamed_gate ORDER BY id",
            )
            .await
            .expect("renamed table should retain rows")
        ),
        vec![vec![Value::BigInt(1), Value::String("kept".to_owned())]]
    );
    let error = execute(&engine, &mut setup, "SELECT id FROM rename_gate")
        .await
        .expect_err("old table name should no longer resolve");
    assert_sqlstate(&error, "42P01");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn nullable_add_column_does_not_wait_for_old_transaction() {
    let engine = Arc::new(Engine::new(Catalog::default()).expect("engine should initialize"));
    let mut setup = engine
        .open_session(30, "NEWERDB", "test_user")
        .await
        .expect("setup session should open");
    execute(
        &engine,
        &mut setup,
        "CREATE TABLE add_column_gate (id BIGINT PRIMARY KEY, note TEXT)",
    )
    .await
    .expect("add-column table should be created");
    execute(
        &engine,
        &mut setup,
        "INSERT INTO add_column_gate VALUES (1, 'old')",
    )
    .await
    .expect("add-column row should be inserted");

    let mut old_session = engine
        .open_session(31, "NEWERDB", "test_user")
        .await
        .expect("old session should open");
    execute(&engine, &mut old_session, "BEGIN")
        .await
        .expect("old transaction should begin");
    assert_eq!(
        query_rows(
            execute(&engine, &mut old_session, "SELECT id FROM add_column_gate")
                .await
                .expect("old transaction should read before DDL")
        ),
        vec![vec![Value::BigInt(1)]]
    );

    let alter_started = Arc::new(Notify::new());
    let alter_engine = engine.clone();
    let alter_signal = alter_started.clone();
    let mut alter_task = tokio::spawn(async move {
        let mut session = alter_engine
            .open_session(32, "NEWERDB", "test_user")
            .await
            .expect("ALTER session should open");
        alter_signal.notify_one();
        execute(
            &alter_engine,
            &mut session,
            "ALTER TABLE add_column_gate ADD COLUMN extra TEXT",
        )
        .await
    });
    alter_started.notified().await;
    let alter_result = timeout(Duration::from_secs(2), &mut alter_task)
        .await
        .expect("nullable ADD COLUMN should not wait for old activity")
        .expect("ALTER task should not panic")
        .expect("nullable ADD COLUMN should succeed");
    assert!(matches!(alter_result, StatementResult::Command { .. }));

    assert_eq!(
        query_rows(
            execute(
                &engine,
                &mut old_session,
                "SELECT id FROM add_column_gate ORDER BY id",
            )
            .await
            .expect("old transaction should continue reading the table")
        ),
        vec![vec![Value::BigInt(1)]]
    );
    let mut new_session = engine
        .open_session(33, "NEWERDB", "test_user")
        .await
        .expect("new session should open");
    assert_eq!(
        query_rows(
            execute(
                &engine,
                &mut new_session,
                "SELECT id, note, extra FROM add_column_gate ORDER BY id",
            )
            .await
            .expect("new query should expose the nullable column")
        ),
        vec![vec![
            Value::BigInt(1),
            Value::String("old".to_owned()),
            Value::Null,
        ]]
    );
    execute(&engine, &mut old_session, "ROLLBACK")
        .await
        .expect("old transaction should release its gate");
}
