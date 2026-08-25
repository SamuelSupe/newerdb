use std::sync::atomic::{AtomicBool, Ordering};

use newerdb_engine::{
    Catalog, Engine, EngineError, EngineResult, IndexState, Privilege, Row, Session,
    StatementResult, TransactionStatus, Value, hash_password,
};
use newerdb_sql::{Statement, parse_one};
use rust_decimal::Decimal;

fn new_engine() -> Engine {
    Engine::new(Catalog::default()).expect("default catalog should initialize")
}

fn admin_engine() -> Engine {
    let mut catalog = Catalog::default();
    catalog
        .create_user(
            "admin",
            hash_password("admin-password-123").expect("admin password should hash"),
        )
        .expect("admin user should initialize");
    catalog
        .grant_instance_admin("admin")
        .expect("admin role should initialize");
    Engine::new(catalog).expect("admin catalog should initialize")
}

async fn open_session(engine: &Engine, id: u64, database: &str) -> Session {
    open_named_session(engine, id, database, "test_user").await
}

async fn open_named_session(engine: &Engine, id: u64, database: &str, username: &str) -> Session {
    engine
        .open_session(id, database, username)
        .await
        .expect("test session should open")
}

fn parse(sql: &str) -> Statement {
    parse_one(sql).unwrap_or_else(|error| panic!("{sql} should parse: {error}"))
}

async fn execute(
    engine: &Engine,
    session: &mut Session,
    sql: &str,
) -> EngineResult<StatementResult> {
    execute_with_parameters(engine, session, sql, &[]).await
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

fn assert_command(result: StatementResult, tag: &str, affected_rows: u64) {
    match result {
        StatementResult::Command {
            tag: actual_tag,
            affected_rows: actual_rows,
        } => {
            assert_eq!(actual_tag, tag);
            assert_eq!(actual_rows, affected_rows);
        }
        StatementResult::Query { .. } => panic!("expected {tag} command"),
        StatementResult::QuerySpilled { .. } => panic!("expected {tag} command, got spilled query"),
    }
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

fn extract_plan_text(result: StatementResult) -> String {
    let rows = query_rows(result);
    match rows.as_slice() {
        [row] => match row.as_slice() {
            [Value::String(plan)] => plan.clone(),
            other => panic!("expected one textual plan row, got {other:?}"),
        },
        other => panic!("expected one textual plan row, got {other:?}"),
    }
}

fn assert_sqlstate(error: &EngineError, sqlstate: &str) {
    assert_eq!(error.sqlstate, sqlstate, "unexpected engine error: {error}");
}

fn assert_transaction_read_range(session: &Session, table_id: uuid::Uuid, point_read: bool) {
    let transaction = session
        .transaction
        .as_ref()
        .expect("explicit transaction should remain active");
    assert_eq!(transaction.read_ranges.len(), 1);
    let range = &transaction.read_ranges[0];
    assert_eq!(range.table_id, table_id);
    if point_read {
        assert!(range.start.is_some());
        assert_eq!(range.start, range.end);
    } else {
        assert!(range.start.is_none());
        assert!(range.end.is_none());
    }
}

async fn assert_serializable_read_range(
    engine: &Engine,
    session_id: u64,
    table_id: uuid::Uuid,
    sql: &str,
    parameters: &[Value],
    expected_rows: Vec<Row>,
    point_read: bool,
) {
    let mut session = open_session(engine, session_id, "NEWERDB").await;
    execute(engine, &mut session, "BEGIN ISOLATION LEVEL SERIALIZABLE")
        .await
        .expect("serializable point-read transaction should begin");
    assert_eq!(
        query_rows(
            execute_with_parameters(engine, &mut session, sql, parameters)
                .await
                .expect("point-read query should succeed"),
        ),
        expected_rows
    );
    assert_transaction_read_range(&session, table_id, point_read);
    execute(engine, &mut session, "ROLLBACK")
        .await
        .expect("range assertion transaction should roll back");
}

async fn setup_point_read_tables() -> (Engine, uuid::Uuid, uuid::Uuid) {
    let engine = new_engine();
    let mut setup = open_session(&engine, 1, "NEWERDB").await;
    execute(
        &engine,
        &mut setup,
        "CREATE TABLE point_reads (id BIGINT PRIMARY KEY, marker BOOLEAN, note TEXT)",
    )
    .await
    .expect("point-read table should be created");
    execute(
        &engine,
        &mut setup,
        "INSERT INTO point_reads VALUES (1, TRUE, 'one'), (2, FALSE, 'two')",
    )
    .await
    .expect("point-read rows should be inserted");
    execute(
        &engine,
        &mut setup,
        "CREATE TABLE composite_reads (a BIGINT, b BIGINT, note TEXT, PRIMARY KEY (a, b))",
    )
    .await
    .expect("composite point-read table should be created");
    execute(
        &engine,
        &mut setup,
        "INSERT INTO composite_reads VALUES (1, 1, 'one'), (1, 2, 'two'), (2, 1, 'three')",
    )
    .await
    .expect("composite point-read rows should be inserted");

    let catalog = engine.catalog_snapshot().await;
    let database = catalog
        .database("NEWERDB")
        .expect("default database should be in catalog");
    let schema = database
        .schemas
        .get("PUBLIC")
        .expect("PUBLIC schema should be in catalog");
    let point_reads_id = schema
        .tables
        .get("POINT_READS")
        .expect("point-read table should be in catalog")
        .id;
    let composite_reads_id = schema
        .tables
        .get("COMPOSITE_READS")
        .expect("composite table should be in catalog")
        .id;
    (engine, point_reads_id, composite_reads_id)
}

#[tokio::test]
async fn creates_database_schema_and_table_through_sql() {
    let engine = new_engine();
    let mut admin = open_session(&engine, 1, "NEWERDB").await;

    assert_command(
        execute(&engine, &mut admin, "CREATE DATABASE app")
            .await
            .expect("database creation should succeed"),
        "CREATE DATABASE",
        0,
    );

    let mut app = open_session(&engine, 2, "APP").await;
    assert_command(
        execute(&engine, &mut app, "CREATE SCHEMA analytics")
            .await
            .expect("schema creation should succeed"),
        "CREATE SCHEMA",
        0,
    );
    assert_command(
        execute(
            &engine,
            &mut app,
            "CREATE TABLE analytics.events (id BIGINT PRIMARY KEY, payload TEXT NOT NULL, enabled BOOLEAN)",
        )
        .await
        .expect("table creation should succeed"),
        "CREATE TABLE",
        0,
    );

    let catalog = engine.catalog_snapshot().await;
    let database = catalog.database("APP").expect("APP should be in catalog");
    let schema = database
        .schemas
        .get("ANALYTICS")
        .expect("ANALYTICS should be in catalog");
    let table = schema
        .tables
        .get("EVENTS")
        .expect("EVENTS should be in catalog");
    assert_eq!(table.primary_key, vec!["ID"]);
    assert_eq!(table.columns.len(), 3);
    assert_eq!(table.columns[0].name, "ID");
    assert_eq!(table.columns[1].name, "PAYLOAD");
    assert!(!table.columns[1].nullable);
    assert_eq!(table.columns[2].name, "ENABLED");
    assert!(table.columns[2].nullable);
}

#[tokio::test]
async fn drop_table_and_schema_dependencies_obey_cascade() {
    let engine = new_engine();
    let mut session = open_session(&engine, 1, "NEWERDB").await;

    execute(
        &engine,
        &mut session,
        "CREATE TABLE ddl_parents (id BIGINT PRIMARY KEY)",
    )
    .await
    .expect("parent table should succeed");
    execute(
        &engine,
        &mut session,
        "CREATE TABLE ddl_children (id BIGINT PRIMARY KEY, parent_id BIGINT REFERENCES ddl_parents(id))",
    )
    .await
    .expect("child table should succeed");
    let error = execute(&engine, &mut session, "DROP TABLE ddl_parents")
        .await
        .expect_err("referenced table should require CASCADE");
    assert_sqlstate(&error, "2BP01");
    assert_command(
        execute(&engine, &mut session, "DROP TABLE ddl_parents CASCADE")
            .await
            .expect("CASCADE should drop the referenced table"),
        "DROP TABLE",
        0,
    );
    let catalog = engine.catalog_snapshot().await;
    let public = &catalog
        .database("NEWERDB")
        .expect("NEWERDB should exist")
        .schemas["PUBLIC"];
    assert!(!public.tables.contains_key("DDL_PARENTS"));
    assert!(public.tables.contains_key("DDL_CHILDREN"));

    execute(&engine, &mut session, "CREATE SCHEMA ddl_schema")
        .await
        .expect("schema should succeed");
    execute(
        &engine,
        &mut session,
        "CREATE TABLE ddl_schema.contents (id BIGINT PRIMARY KEY)",
    )
    .await
    .expect("schema table should succeed");
    let error = execute(&engine, &mut session, "DROP SCHEMA ddl_schema")
        .await
        .expect_err("non-empty schema should require CASCADE");
    assert_sqlstate(&error, "2BP01");
    execute(&engine, &mut session, "DROP SCHEMA ddl_schema CASCADE")
        .await
        .expect("CASCADE should drop the non-empty schema");
    let catalog = engine.catalog_snapshot().await;
    assert!(
        !catalog
            .database("NEWERDB")
            .expect("NEWERDB should exist")
            .schemas
            .contains_key("DDL_SCHEMA")
    );

    let error = execute(&engine, &mut session, "DROP SCHEMA PUBLIC")
        .await
        .expect_err("PUBLIC schema should be protected");
    assert_sqlstate(&error, "2BP01");
}

#[tokio::test]
async fn cannot_drop_the_database_used_by_current_session() {
    let engine = new_engine();
    let mut session = open_session(&engine, 1, "NEWERDB").await;

    let error = execute(&engine, &mut session, "DROP DATABASE NEWERDB")
        .await
        .expect_err("current database should not be droppable");
    assert_sqlstate(&error, "55006");
}

#[tokio::test]
async fn alter_table_add_column_uses_nullable_and_constant_defaults() {
    let engine = new_engine();
    let mut session = open_session(&engine, 1, "NEWERDB").await;

    execute(
        &engine,
        &mut session,
        "CREATE TABLE alter_rows (id BIGINT PRIMARY KEY, note TEXT)",
    )
    .await
    .expect("alter table should succeed");
    execute(
        &engine,
        &mut session,
        "INSERT INTO alter_rows VALUES (1, 'old')",
    )
    .await
    .expect("initial row should insert");
    execute(
        &engine,
        &mut session,
        "ALTER TABLE alter_rows ADD COLUMN optional TEXT",
    )
    .await
    .expect("nullable column should be added");
    execute(
        &engine,
        &mut session,
        "ALTER TABLE alter_rows ADD COLUMN version BIGINT NOT NULL DEFAULT 7",
    )
    .await
    .expect("constant default column should be added");

    assert_eq!(
        query_rows(
            execute(
                &engine,
                &mut session,
                "SELECT id, note, optional, version FROM alter_rows ORDER BY id",
            )
            .await
            .expect("existing rows should read online defaults"),
        ),
        vec![vec![
            Value::BigInt(1),
            Value::String("old".into()),
            Value::Null,
            Value::BigInt(7),
        ]]
    );
    execute(
        &engine,
        &mut session,
        "INSERT INTO alter_rows (id, note) VALUES (2, 'new')",
    )
    .await
    .expect("new rows should use added-column defaults");
    assert_eq!(
        query_rows(
            execute(
                &engine,
                &mut session,
                "SELECT id, optional, version FROM alter_rows ORDER BY id",
            )
            .await
            .expect("new rows should expose added columns"),
        ),
        vec![
            vec![Value::BigInt(1), Value::Null, Value::BigInt(7)],
            vec![Value::BigInt(2), Value::Null, Value::BigInt(7)],
        ]
    );

    let error = execute(
        &engine,
        &mut session,
        "ALTER TABLE alter_rows ADD COLUMN required TEXT NOT NULL",
    )
    .await
    .expect_err("NOT NULL without a constant default should fail");
    assert_sqlstate(&error, "23502");
    let error = execute(
        &engine,
        &mut session,
        "ALTER TABLE alter_rows ADD COLUMN observed TIMESTAMP DEFAULT CURRENT_TIMESTAMP",
    )
    .await
    .expect_err("non-constant default should fail for online ADD COLUMN");
    assert_sqlstate(&error, "0A000");
}

#[tokio::test]
async fn rename_table_preserves_rows() {
    let engine = new_engine();
    let mut session = open_session(&engine, 1, "NEWERDB").await;

    execute(
        &engine,
        &mut session,
        "CREATE TABLE rename_before (id BIGINT PRIMARY KEY, note TEXT)",
    )
    .await
    .expect("table should succeed");
    execute(
        &engine,
        &mut session,
        "INSERT INTO rename_before VALUES (1, 'kept')",
    )
    .await
    .expect("row should insert");
    execute(
        &engine,
        &mut session,
        "ALTER TABLE rename_before RENAME TO rename_after",
    )
    .await
    .expect("table rename should succeed");
    assert_eq!(
        query_rows(
            execute(
                &engine,
                &mut session,
                "SELECT id, note FROM rename_after ORDER BY id",
            )
            .await
            .expect("renamed table should retain rows"),
        ),
        vec![vec![Value::BigInt(1), Value::String("kept".into())]]
    );
}

#[tokio::test]
async fn non_unique_index_lifecycle_is_visible_in_catalog() {
    let engine = new_engine();
    let mut session = open_session(&engine, 1, "NEWERDB").await;

    execute(
        &engine,
        &mut session,
        "CREATE TABLE index_rows (id BIGINT PRIMARY KEY, token TEXT)",
    )
    .await
    .expect("indexed table should succeed");
    execute(
        &engine,
        &mut session,
        "INSERT INTO index_rows VALUES (1, 'same'), (2, 'same')",
    )
    .await
    .expect("duplicate values should be valid before a unique index");
    assert_command(
        execute(
            &engine,
            &mut session,
            "CREATE INDEX index_rows_token ON index_rows (token)",
        )
        .await
        .expect("non-unique index should succeed"),
        "CREATE INDEX",
        0,
    );
    let catalog = engine.catalog_snapshot().await;
    let table = &catalog
        .database("NEWERDB")
        .expect("NEWERDB should exist")
        .schemas["PUBLIC"]
        .tables["INDEX_ROWS"];
    assert_eq!(table.indexes["INDEX_ROWS_TOKEN"].state, IndexState::Ready);
    assert_command(
        execute(
            &engine,
            &mut session,
            "CREATE INDEX IF NOT EXISTS index_rows_token ON index_rows (token)",
        )
        .await
        .expect("IF NOT EXISTS should be idempotent"),
        "CREATE INDEX",
        0,
    );
    execute(&engine, &mut session, "DROP INDEX index_rows_token")
        .await
        .expect("index should be droppable");
    let catalog = engine.catalog_snapshot().await;
    assert!(
        !catalog
            .database("NEWERDB")
            .expect("NEWERDB should exist")
            .schemas["PUBLIC"]
            .tables["INDEX_ROWS"]
            .indexes
            .contains_key("INDEX_ROWS_TOKEN")
    );
}

#[tokio::test]
async fn unique_index_validates_existing_rows_and_new_duplicates() {
    let engine = new_engine();
    let mut session = open_session(&engine, 1, "NEWERDB").await;

    execute(
        &engine,
        &mut session,
        "CREATE TABLE unique_index_rows (id BIGINT PRIMARY KEY, token TEXT)",
    )
    .await
    .expect("unique-index table should succeed");
    execute(
        &engine,
        &mut session,
        "INSERT INTO unique_index_rows VALUES (1, 'duplicate'), (2, 'duplicate')",
    )
    .await
    .expect("duplicate seed rows should insert");
    let error = execute(
        &engine,
        &mut session,
        "CREATE UNIQUE INDEX unique_index_token ON unique_index_rows (token)",
    )
    .await
    .expect_err("unique index should reject existing duplicates");
    assert_sqlstate(&error, "23505");
    execute(
        &engine,
        &mut session,
        "DELETE FROM unique_index_rows WHERE id = 2",
    )
    .await
    .expect("duplicate seed row should be removable");
    execute(
        &engine,
        &mut session,
        "CREATE UNIQUE INDEX unique_index_token ON unique_index_rows (token)",
    )
    .await
    .expect("unique index should succeed after cleanup");
    let error = execute(
        &engine,
        &mut session,
        "INSERT INTO unique_index_rows VALUES (2, 'duplicate')",
    )
    .await
    .expect_err("unique index should reject new duplicates");
    assert_sqlstate(&error, "23505");
    execute(&engine, &mut session, "DROP INDEX unique_index_token")
        .await
        .expect("unique index should be droppable");
    execute(
        &engine,
        &mut session,
        "INSERT INTO unique_index_rows VALUES (2, 'duplicate')",
    )
    .await
    .expect("dropping the index should remove its uniqueness");
}

#[tokio::test]
async fn dropping_unique_index_preserves_table_unique_constraint() {
    let engine = new_engine();
    let mut session = open_session(&engine, 1, "NEWERDB").await;

    execute(
        &engine,
        &mut session,
        "CREATE TABLE table_unique_rows (id BIGINT PRIMARY KEY, token TEXT UNIQUE)",
    )
    .await
    .expect("table-unique table should succeed");
    execute(
        &engine,
        &mut session,
        "CREATE UNIQUE INDEX table_unique_token ON table_unique_rows (token)",
    )
    .await
    .expect("covering unique index should succeed");
    execute(&engine, &mut session, "DROP INDEX table_unique_token")
        .await
        .expect("covering index should be droppable");
    let error = execute(
        &engine,
        &mut session,
        "INSERT INTO table_unique_rows VALUES (1, 'still-unique'), (2, 'still-unique')",
    )
    .await
    .expect_err("table UNIQUE should survive index removal");
    assert_sqlstate(&error, "23505");
}

#[tokio::test]
async fn concurrent_unique_index_writes_allow_one_commit() {
    let engine = new_engine();
    let mut setup = open_session(&engine, 1, "NEWERDB").await;
    let mut first = open_session(&engine, 2, "NEWERDB").await;
    let mut second = open_session(&engine, 3, "NEWERDB").await;

    execute(
        &engine,
        &mut setup,
        "CREATE TABLE unique_index_race (id BIGINT PRIMARY KEY, token TEXT)",
    )
    .await
    .expect("race table should succeed");
    execute(
        &engine,
        &mut setup,
        "CREATE UNIQUE INDEX unique_index_race_token ON unique_index_race (token)",
    )
    .await
    .expect("race unique index should succeed");
    execute(&engine, &mut first, "BEGIN ISOLATION LEVEL READ COMMITTED")
        .await
        .expect("first transaction should begin");
    execute(&engine, &mut second, "BEGIN ISOLATION LEVEL READ COMMITTED")
        .await
        .expect("second transaction should begin");
    execute(
        &engine,
        &mut first,
        "INSERT INTO unique_index_race VALUES (1, 'same-token')",
    )
    .await
    .expect("first unique-index write should stage");
    execute(
        &engine,
        &mut second,
        "INSERT INTO unique_index_race VALUES (2, 'same-token')",
    )
    .await
    .expect("second unique-index write should stage");
    execute(&engine, &mut first, "COMMIT")
        .await
        .expect("first commit should win");
    let error = execute(&engine, &mut second, "COMMIT")
        .await
        .expect_err("second commit must reject duplicate unique-index value");
    assert_sqlstate(&error, "23505");
}

#[tokio::test]
async fn views_query_base_tables_with_explicit_columns_and_aggregates() {
    let engine = new_engine();
    let mut session = open_session(&engine, 1, "NEWERDB").await;

    execute(
        &engine,
        &mut session,
        "CREATE TABLE view_customers (id BIGINT PRIMARY KEY, name TEXT)",
    )
    .await
    .expect("customer table should succeed");
    execute(
        &engine,
        &mut session,
        "CREATE TABLE view_orders (id BIGINT PRIMARY KEY, customer_id BIGINT, amount BIGINT)",
    )
    .await
    .expect("order table should succeed");
    execute(
        &engine,
        &mut session,
        "INSERT INTO view_customers VALUES (1, 'Ada'), (2, 'Lin')",
    )
    .await
    .expect("customers should insert");
    execute(
        &engine,
        &mut session,
        "INSERT INTO view_orders VALUES (10, 1, 5), (11, 1, 7), (12, 2, 3)",
    )
    .await
    .expect("orders should insert");
    execute(
        &engine,
        &mut session,
        "CREATE VIEW customer_totals (customer_name, total_amount) AS SELECT c.name, SUM(o.amount) FROM view_customers AS c INNER JOIN view_orders AS o ON c.id = o.customer_id GROUP BY c.name",
    )
    .await
    .expect("aggregate join view should succeed");

    assert_eq!(
        query_rows(
            execute(
                &engine,
                &mut session,
                "SELECT customer_name, total_amount FROM customer_totals ORDER BY customer_name",
            )
            .await
            .expect("view should query its base tables"),
        ),
        vec![
            vec![Value::String("Ada".into()), Value::BigInt(12)],
            vec![Value::String("Lin".into()), Value::BigInt(3)],
        ]
    );
}

#[tokio::test]
async fn views_support_or_replace_drop_and_name_conflicts() {
    let engine = new_engine();
    let mut session = open_session(&engine, 1, "NEWERDB").await;

    execute(
        &engine,
        &mut session,
        "CREATE TABLE view_source (id BIGINT PRIMARY KEY, note TEXT)",
    )
    .await
    .expect("view source should succeed");
    execute(
        &engine,
        &mut session,
        "INSERT INTO view_source VALUES (1, 'before')",
    )
    .await
    .expect("view source row should insert");
    let error = execute(
        &engine,
        &mut session,
        "CREATE VIEW view_source AS SELECT id FROM view_source",
    )
    .await
    .expect_err("table and view names should conflict");
    assert_sqlstate(&error, "42P07");

    execute(
        &engine,
        &mut session,
        "CREATE VIEW replaceable_view AS SELECT id FROM view_source",
    )
    .await
    .expect("view should succeed");
    execute(
        &engine,
        &mut session,
        "CREATE OR REPLACE VIEW replaceable_view AS SELECT note FROM view_source",
    )
    .await
    .expect("OR REPLACE should update the view definition");
    assert_eq!(
        query_rows(
            execute(&engine, &mut session, "SELECT note FROM replaceable_view",)
                .await
                .expect("replaced view should expose its new definition"),
        ),
        vec![vec![Value::String("before".into())]]
    );
    execute(&engine, &mut session, "DROP VIEW replaceable_view")
        .await
        .expect("view should be droppable");
    assert_command(
        execute(
            &engine,
            &mut session,
            "DROP VIEW IF EXISTS replaceable_view",
        )
        .await
        .expect("DROP VIEW IF EXISTS should be idempotent"),
        "DROP VIEW",
        0,
    );
    execute(
        &engine,
        &mut session,
        "CREATE TABLE replaceable_view (id BIGINT PRIMARY KEY)",
    )
    .await
    .expect("dropped view name should be available to a table");
    let error = execute(
        &engine,
        &mut session,
        "CREATE VIEW replaceable_view AS SELECT id FROM view_source",
    )
    .await
    .expect_err("table and view names should conflict in either direction");
    assert_sqlstate(&error, "42P07");
}

#[tokio::test]
async fn self_referencing_view_fails_closed_with_recursive_view_error() {
    let engine = new_engine();
    let mut session = open_session(&engine, 1, "NEWERDB").await;

    execute(
        &engine,
        &mut session,
        "CREATE VIEW recursive_view AS SELECT id FROM recursive_view",
    )
    .await
    .expect("self-referencing definition should be catalogued");
    let error = execute(&engine, &mut session, "SELECT id FROM recursive_view")
        .await
        .expect_err("recursive view query should fail closed");
    assert_sqlstate(&error, "42P17");
}

#[tokio::test]
async fn insert_select_update_and_delete_rows() {
    let engine = new_engine();
    let mut session = open_session(&engine, 1, "NEWERDB").await;

    execute(
        &engine,
        &mut session,
        "CREATE TABLE items (id BIGINT PRIMARY KEY, quantity BIGINT NOT NULL, label TEXT)",
    )
    .await
    .expect("table creation should succeed");
    assert_command(
        execute(
            &engine,
            &mut session,
            "INSERT INTO items VALUES (1, 2, 'alpha'), (2, 4, 'beta'), (3, 8, 'gamma')",
        )
        .await
        .expect("insert should succeed"),
        "INSERT",
        3,
    );

    assert_eq!(
        query_rows(
            execute(
                &engine,
                &mut session,
                "SELECT id, quantity, label FROM items ORDER BY id"
            )
            .await
            .expect("select should succeed"),
        ),
        vec![
            vec![
                Value::BigInt(1),
                Value::BigInt(2),
                Value::String("alpha".into())
            ],
            vec![
                Value::BigInt(2),
                Value::BigInt(4),
                Value::String("beta".into())
            ],
            vec![
                Value::BigInt(3),
                Value::BigInt(8),
                Value::String("gamma".into())
            ],
        ]
    );

    assert_command(
        execute(
            &engine,
            &mut session,
            "UPDATE items SET quantity = quantity + 10 WHERE id = 2",
        )
        .await
        .expect("update should succeed"),
        "UPDATE",
        1,
    );
    assert_command(
        execute(&engine, &mut session, "DELETE FROM items WHERE id = 1")
            .await
            .expect("delete should succeed"),
        "DELETE",
        1,
    );
    assert_eq!(
        query_rows(
            execute(
                &engine,
                &mut session,
                "SELECT id, quantity FROM items ORDER BY id"
            )
            .await
            .expect("select after DML should succeed"),
        ),
        vec![
            vec![Value::BigInt(2), Value::BigInt(14)],
            vec![Value::BigInt(3), Value::BigInt(8)],
        ]
    );
}

#[tokio::test]
async fn default_values_and_dml_returning_return_rows() {
    let engine = new_engine();
    let mut session = open_session(&engine, 1, "NEWERDB").await;

    execute(
        &engine,
        &mut session,
        "CREATE TABLE returning_items (id BIGINT PRIMARY KEY DEFAULT 1, label TEXT DEFAULT 'created', quantity BIGINT DEFAULT 5)",
    )
    .await
    .expect("table creation should succeed");

    assert_eq!(
        query_rows(
            execute(
                &engine,
                &mut session,
                "INSERT INTO returning_items DEFAULT VALUES RETURNING id, label, quantity",
            )
            .await
            .expect("INSERT DEFAULT VALUES RETURNING should succeed"),
        ),
        vec![vec![
            Value::BigInt(1),
            Value::String("created".into()),
            Value::BigInt(5),
        ]]
    );
    assert_eq!(
        query_rows(
            execute(
                &engine,
                &mut session,
                "UPDATE returning_items SET quantity = quantity + 1 WHERE id = 1 RETURNING id, quantity",
            )
            .await
            .expect("UPDATE RETURNING should succeed"),
        ),
        vec![vec![Value::BigInt(1), Value::BigInt(6)]]
    );
    assert_eq!(
        query_rows(
            execute(
                &engine,
                &mut session,
                "DELETE FROM returning_items WHERE id = 1 RETURNING id, label, quantity",
            )
            .await
            .expect("DELETE RETURNING should succeed"),
        ),
        vec![vec![
            Value::BigInt(1),
            Value::String("created".into()),
            Value::BigInt(6),
        ]]
    );
}

#[tokio::test]
async fn cancellable_select_fails_transaction_until_rollback() {
    let engine = new_engine();
    let mut session = open_session(&engine, 1, "NEWERDB").await;
    let statement = parse("SELECT 1");
    let cancellation = AtomicBool::new(true);

    let error = engine
        .execute_cancellable(&mut session, &statement, &[], &cancellation)
        .await
        .expect_err("pre-cancelled SELECT should return query canceled");
    assert_sqlstate(&error, "57014");
    assert_eq!(session.transaction_status(), None);

    execute(&engine, &mut session, "BEGIN")
        .await
        .expect("transaction should begin");
    let error = engine
        .execute_cancellable(&mut session, &statement, &[], &cancellation)
        .await
        .expect_err("cancelled SELECT should fail the explicit transaction");
    assert_sqlstate(&error, "57014");
    assert_eq!(
        session.transaction_status(),
        Some(TransactionStatus::Failed)
    );
    let error = execute(&engine, &mut session, "SELECT 1")
        .await
        .expect_err("failed transaction should reject later work");
    assert_sqlstate(&error, "25P02");

    execute(&engine, &mut session, "ROLLBACK")
        .await
        .expect("ROLLBACK should clear cancellation failure");
    assert_eq!(session.transaction_status(), None);
    cancellation.store(false, Ordering::Release);
    assert_eq!(
        query_rows(
            engine
                .execute_cancellable(&mut session, &statement, &[], &cancellation)
                .await
                .expect("uncancelled SELECT should succeed"),
        ),
        vec![vec![Value::BigInt(1)]]
    );
}

#[tokio::test]
async fn cancellable_hash_join_returns_query_canceled() {
    let engine = new_engine();
    let mut session = open_session(&engine, 1, "NEWERDB").await;
    for statement in [
        "CREATE TABLE cancellable_join_left (key_value BIGINT)",
        "CREATE TABLE cancellable_join_right (key_value BIGINT)",
        "INSERT INTO cancellable_join_left VALUES (1), (2)",
        "INSERT INTO cancellable_join_right VALUES (1), (2)",
    ] {
        execute(&engine, &mut session, statement)
            .await
            .expect("cancellable hash-join setup should succeed");
    }

    let statement = parse(
        "SELECT l.key_value FROM cancellable_join_left AS l INNER JOIN cancellable_join_right AS r USING (key_value)",
    );
    let cancellation = AtomicBool::new(true);
    let error = engine
        .execute_cancellable(&mut session, &statement, &[], &cancellation)
        .await
        .expect_err("cancelled hash join should return query canceled");
    assert_sqlstate(&error, "57014");
}

#[tokio::test]
async fn merge_using_values_updates_inserts_defaults_in_explicit_transaction() {
    let engine = new_engine();
    let mut session = open_session(&engine, 1, "NEWERDB").await;

    execute(
        &engine,
        &mut session,
        "CREATE TABLE merge_items (id BIGINT PRIMARY KEY, note TEXT DEFAULT 'default', quantity BIGINT DEFAULT 7)",
    )
    .await
    .expect("MERGE target should succeed");
    execute(
        &engine,
        &mut session,
        "INSERT INTO merge_items (id, note) VALUES (1, 'before')",
    )
    .await
    .expect("MERGE seed row should insert");
    execute(&engine, &mut session, "BEGIN")
        .await
        .expect("explicit MERGE transaction should begin");
    assert_command(
        execute(
            &engine,
            &mut session,
            "MERGE INTO merge_items AS t USING VALUES (1, 'updated'), (2, 'ignored') AS s ON t.id = s.COLUMN1 WHEN MATCHED THEN UPDATE SET note = s.COLUMN2 WHEN NOT MATCHED THEN INSERT (id, note, quantity) VALUES (s.COLUMN1, DEFAULT, DEFAULT)",
        )
        .await
        .expect("MERGE should update and insert rows"),
        "MERGE",
        2,
    );
    execute(&engine, &mut session, "COMMIT")
        .await
        .expect("explicit MERGE transaction should commit");
    assert_eq!(
        query_rows(
            execute(
                &engine,
                &mut session,
                "SELECT id, note, quantity FROM merge_items ORDER BY id",
            )
            .await
            .expect("MERGE result should be queryable"),
        ),
        vec![
            vec![
                Value::BigInt(1),
                Value::String("updated".into()),
                Value::BigInt(7)
            ],
            vec![
                Value::BigInt(2),
                Value::String("default".into()),
                Value::BigInt(7)
            ],
        ]
    );
}

#[tokio::test]
async fn merge_matched_clauses_use_first_condition_and_delete() {
    let engine = new_engine();
    let mut session = open_session(&engine, 1, "NEWERDB").await;

    execute(
        &engine,
        &mut session,
        "CREATE TABLE merge_actions (id BIGINT PRIMARY KEY, status TEXT)",
    )
    .await
    .expect("MERGE action target should succeed");
    execute(
        &engine,
        &mut session,
        "INSERT INTO merge_actions VALUES (1, 'keep'), (2, 'old'), (3, 'old')",
    )
    .await
    .expect("MERGE action seed rows should insert");
    execute(
        &engine,
        &mut session,
        "MERGE INTO merge_actions AS t USING VALUES (1, 'delete'), (2, 'special'), (3, 'other'), (4, 'insert') AS s ON t.id = s.COLUMN1 WHEN MATCHED AND s.COLUMN2 = 'delete' THEN DELETE WHEN MATCHED AND s.COLUMN2 = 'special' THEN UPDATE SET status = 'priority' WHEN MATCHED THEN UPDATE SET status = s.COLUMN2 WHEN NOT MATCHED THEN INSERT (id, status) VALUES (s.COLUMN1, s.COLUMN2)",
    )
    .await
    .expect("MERGE clauses should apply in order");
    assert_eq!(
        query_rows(
            execute(
                &engine,
                &mut session,
                "SELECT id, status FROM merge_actions ORDER BY id",
            )
            .await
            .expect("MERGE action result should be queryable"),
        ),
        vec![
            vec![Value::BigInt(2), Value::String("priority".into())],
            vec![Value::BigInt(3), Value::String("other".into())],
            vec![Value::BigInt(4), Value::String("insert".into())],
        ]
    );
}

#[tokio::test]
async fn merge_preserves_unique_and_foreign_key_constraints() {
    let engine = new_engine();
    let mut session = open_session(&engine, 1, "NEWERDB").await;

    execute(
        &engine,
        &mut session,
        "CREATE TABLE merge_parents (id BIGINT PRIMARY KEY)",
    )
    .await
    .expect("MERGE parent table should succeed");
    execute(
        &engine,
        &mut session,
        "CREATE TABLE merge_constraints (id BIGINT PRIMARY KEY, parent_id BIGINT REFERENCES merge_parents(id), code TEXT UNIQUE)",
    )
    .await
    .expect("MERGE constraint target should succeed");
    execute(
        &engine,
        &mut session,
        "INSERT INTO merge_parents VALUES (1)",
    )
    .await
    .expect("MERGE parent should insert");
    execute(
        &engine,
        &mut session,
        "INSERT INTO merge_constraints VALUES (1, 1, 'one')",
    )
    .await
    .expect("MERGE constraint seed row should insert");

    let error = execute(
        &engine,
        &mut session,
        "MERGE INTO merge_constraints AS t USING VALUES (2, 1, 'one') AS s ON t.id = s.COLUMN1 WHEN NOT MATCHED THEN INSERT (id, parent_id, code) VALUES (s.COLUMN1, s.COLUMN2, s.COLUMN3)",
    )
    .await
    .expect_err("MERGE insert should enforce UNIQUE");
    assert_sqlstate(&error, "23505");
    let error = execute(
        &engine,
        &mut session,
        "MERGE INTO merge_constraints AS t USING VALUES (3, 99, 'three') AS s ON t.id = s.COLUMN1 WHEN NOT MATCHED THEN INSERT (id, parent_id, code) VALUES (s.COLUMN1, s.COLUMN2, s.COLUMN3)",
    )
    .await
    .expect_err("MERGE insert should enforce FOREIGN KEY");
    assert_sqlstate(&error, "23503");
    assert_eq!(
        query_rows(
            execute(
                &engine,
                &mut session,
                "SELECT id, parent_id, code FROM merge_constraints ORDER BY id",
            )
            .await
            .expect("failed MERGE writes should leave the target unchanged"),
        ),
        vec![vec![
            Value::BigInt(1),
            Value::BigInt(1),
            Value::String("one".into()),
        ]]
    );
}

#[tokio::test]
async fn merge_duplicate_source_matches_fail_atomically() {
    let engine = new_engine();
    let mut session = open_session(&engine, 1, "NEWERDB").await;

    execute(
        &engine,
        &mut session,
        "CREATE TABLE merge_atomic (id BIGINT PRIMARY KEY, note TEXT)",
    )
    .await
    .expect("atomic MERGE target should succeed");
    execute(
        &engine,
        &mut session,
        "INSERT INTO merge_atomic VALUES (1, 'before')",
    )
    .await
    .expect("atomic MERGE seed row should insert");
    let error = execute(
        &engine,
        &mut session,
        "MERGE INTO merge_atomic AS t USING VALUES (1, 'first'), (1, 'second') AS s ON t.id = s.COLUMN1 WHEN MATCHED THEN UPDATE SET note = s.COLUMN2",
    )
    .await
    .expect_err("duplicate source matches should fail");
    assert_sqlstate(&error, "21000");
    assert_eq!(
        query_rows(
            execute(
                &engine,
                &mut session,
                "SELECT id, note FROM merge_atomic ORDER BY id",
            )
            .await
            .expect("failed MERGE should roll back all target changes"),
        ),
        vec![vec![Value::BigInt(1), Value::String("before".into())]]
    );
}

#[tokio::test]
async fn triggers_have_catalog_lifecycle_and_set_new_before_insert() {
    let engine = new_engine();
    let mut session = open_session(&engine, 1, "NEWERDB").await;

    execute(
        &engine,
        &mut session,
        "CREATE TABLE trigger_rows (id BIGINT PRIMARY KEY, note TEXT)",
    )
    .await
    .expect("trigger target should succeed");
    execute(
        &engine,
        &mut session,
        "CREATE TRIGGER stamp_trigger BEFORE INSERT ON trigger_rows FOR EACH ROW BEGIN ATOMIC SET NEW.note = 'stamped'; END",
    )
    .await
    .expect("BEFORE INSERT trigger should succeed");
    let catalog = engine.catalog_snapshot().await;
    assert!(
        catalog
            .database("NEWERDB")
            .expect("NEWERDB should exist")
            .schemas["PUBLIC"]
            .tables["TRIGGER_ROWS"]
            .triggers
            .contains_key("STAMP_TRIGGER")
    );
    execute(
        &engine,
        &mut session,
        "INSERT INTO trigger_rows VALUES (1, 'original')",
    )
    .await
    .expect("BEFORE INSERT should be able to rewrite NEW");
    assert_eq!(
        query_rows(
            execute(&engine, &mut session, "SELECT id, note FROM trigger_rows")
                .await
                .expect("trigger row should be queryable"),
        ),
        vec![vec![Value::BigInt(1), Value::String("stamped".into())]]
    );
    execute(&engine, &mut session, "DROP TRIGGER stamp_trigger")
        .await
        .expect("trigger should be droppable");
    assert_command(
        execute(
            &engine,
            &mut session,
            "DROP TRIGGER IF EXISTS stamp_trigger",
        )
        .await
        .expect("DROP TRIGGER IF EXISTS should be idempotent"),
        "DROP TRIGGER",
        0,
    );
    let catalog = engine.catalog_snapshot().await;
    assert!(
        !catalog
            .database("NEWERDB")
            .expect("NEWERDB should exist")
            .schemas["PUBLIC"]
            .tables["TRIGGER_ROWS"]
            .triggers
            .contains_key("STAMP_TRIGGER")
    );
}

#[tokio::test]
async fn before_update_triggers_bind_old_new_when_and_update_of() {
    let engine = new_engine();
    let mut session = open_session(&engine, 1, "NEWERDB").await;

    execute(
        &engine,
        &mut session,
        "CREATE TABLE before_update_rows (id BIGINT PRIMARY KEY, amount BIGINT, note TEXT)",
    )
    .await
    .expect("update trigger target should succeed");
    execute(
        &engine,
        &mut session,
        "CREATE TABLE before_update_audit (id BIGINT, amount BIGINT)",
    )
    .await
    .expect("update audit table should succeed");
    execute(
        &engine,
        &mut session,
        "CREATE TRIGGER before_amount BEFORE UPDATE OF amount ON before_update_rows FOR EACH ROW WHEN (OLD.amount < NEW.amount) BEGIN ATOMIC SET NEW.amount = NEW.amount + 1; INSERT INTO before_update_audit VALUES (OLD.id, NEW.amount); END",
    )
    .await
    .expect("BEFORE UPDATE trigger should succeed");
    execute(
        &engine,
        &mut session,
        "INSERT INTO before_update_rows VALUES (1, 10, 'before')",
    )
    .await
    .expect("update trigger seed row should insert");
    execute(
        &engine,
        &mut session,
        "UPDATE before_update_rows SET amount = 15 WHERE id = 1",
    )
    .await
    .expect("BEFORE UPDATE should rewrite NEW and audit OLD/NEW");
    execute(
        &engine,
        &mut session,
        "UPDATE before_update_rows SET note = 'changed' WHERE id = 1",
    )
    .await
    .expect("UPDATE OF amount should ignore note-only updates");
    assert_eq!(
        query_rows(
            execute(
                &engine,
                &mut session,
                "SELECT id, amount, note FROM before_update_rows",
            )
            .await
            .expect("updated row should be queryable"),
        ),
        vec![vec![
            Value::BigInt(1),
            Value::BigInt(16),
            Value::String("changed".into()),
        ]]
    );
    assert_eq!(
        query_rows(
            execute(
                &engine,
                &mut session,
                "SELECT id, amount FROM before_update_audit",
            )
            .await
            .expect("BEFORE UPDATE audit should be queryable"),
        ),
        vec![vec![Value::BigInt(1), Value::BigInt(16)]]
    );
}

#[tokio::test]
async fn after_dml_triggers_run_atomic_audit_statements() {
    let engine = new_engine();
    let mut session = open_session(&engine, 1, "NEWERDB").await;

    execute(
        &engine,
        &mut session,
        "CREATE TABLE after_event_rows (id BIGINT PRIMARY KEY, note TEXT)",
    )
    .await
    .expect("AFTER trigger target should succeed");
    execute(
        &engine,
        &mut session,
        "CREATE TABLE after_event_audit (event TEXT, id BIGINT)",
    )
    .await
    .expect("AFTER audit table should succeed");
    execute(
        &engine,
        &mut session,
        "CREATE TRIGGER after_insert_audit AFTER INSERT ON after_event_rows FOR EACH ROW BEGIN ATOMIC INSERT INTO after_event_audit VALUES ('insert', NEW.id); END",
    )
    .await
    .expect("AFTER INSERT trigger should succeed");
    execute(
        &engine,
        &mut session,
        "CREATE TRIGGER after_update_audit AFTER UPDATE ON after_event_rows FOR EACH ROW BEGIN ATOMIC INSERT INTO after_event_audit VALUES ('update', NEW.id); END",
    )
    .await
    .expect("AFTER UPDATE trigger should succeed");
    execute(
        &engine,
        &mut session,
        "CREATE TRIGGER after_delete_audit AFTER DELETE ON after_event_rows FOR EACH ROW BEGIN ATOMIC INSERT INTO after_event_audit VALUES ('delete', OLD.id); END",
    )
    .await
    .expect("AFTER DELETE trigger should succeed");

    execute(
        &engine,
        &mut session,
        "INSERT INTO after_event_rows VALUES (1, 'before')",
    )
    .await
    .expect("AFTER INSERT should audit");
    execute(
        &engine,
        &mut session,
        "UPDATE after_event_rows SET note = 'after' WHERE id = 1",
    )
    .await
    .expect("AFTER UPDATE should audit");
    execute(
        &engine,
        &mut session,
        "DELETE FROM after_event_rows WHERE id = 1",
    )
    .await
    .expect("AFTER DELETE should audit");
    assert_eq!(
        query_rows(
            execute(
                &engine,
                &mut session,
                "SELECT event, id FROM after_event_audit",
            )
            .await
            .expect("audit rows should be queryable"),
        ),
        vec![
            vec![Value::String("insert".into()), Value::BigInt(1)],
            vec![Value::String("update".into()), Value::BigInt(1)],
            vec![Value::String("delete".into()), Value::BigInt(1)],
        ]
    );
}

#[tokio::test]
async fn trigger_dml_failure_rolls_back_the_base_write() {
    let engine = new_engine();
    let mut session = open_session(&engine, 1, "NEWERDB").await;

    execute(
        &engine,
        &mut session,
        "CREATE TABLE trigger_atomic_rows (id BIGINT PRIMARY KEY)",
    )
    .await
    .expect("atomic trigger target should succeed");
    execute(
        &engine,
        &mut session,
        "CREATE TABLE trigger_atomic_audit (id BIGINT PRIMARY KEY)",
    )
    .await
    .expect("atomic trigger audit should succeed");
    execute(
        &engine,
        &mut session,
        "INSERT INTO trigger_atomic_audit VALUES (1)",
    )
    .await
    .expect("duplicate audit seed should insert");
    execute(
        &engine,
        &mut session,
        "CREATE TRIGGER trigger_atomic AFTER INSERT ON trigger_atomic_rows FOR EACH ROW BEGIN ATOMIC INSERT INTO trigger_atomic_audit VALUES (NEW.id); END",
    )
    .await
    .expect("failing DML trigger should be creatable");
    let error = execute(
        &engine,
        &mut session,
        "INSERT INTO trigger_atomic_rows VALUES (1)",
    )
    .await
    .expect_err("duplicate trigger DML should fail the statement");
    assert_sqlstate(&error, "23505");
    assert_eq!(
        query_rows(
            execute(&engine, &mut session, "SELECT id FROM trigger_atomic_rows")
                .await
                .expect("failed trigger write should roll back the base row"),
        ),
        Vec::<Row>::new()
    );
    assert_eq!(
        query_rows(
            execute(&engine, &mut session, "SELECT id FROM trigger_atomic_audit")
                .await
                .expect("failed trigger write should preserve the seed audit row"),
        ),
        vec![vec![Value::BigInt(1)]]
    );
}

#[tokio::test]
async fn merge_actions_fire_insert_update_and_delete_triggers() {
    let engine = new_engine();
    let mut session = open_session(&engine, 1, "NEWERDB").await;

    execute(
        &engine,
        &mut session,
        "CREATE TABLE merge_trigger_rows (id BIGINT PRIMARY KEY, note TEXT)",
    )
    .await
    .expect("MERGE trigger target should succeed");
    execute(
        &engine,
        &mut session,
        "CREATE TABLE merge_trigger_audit (event TEXT, id BIGINT)",
    )
    .await
    .expect("MERGE trigger audit should succeed");
    execute(
        &engine,
        &mut session,
        "INSERT INTO merge_trigger_rows VALUES (1, 'old'), (2, 'old')",
    )
    .await
    .expect("MERGE trigger seed rows should insert");
    execute(
        &engine,
        &mut session,
        "CREATE TRIGGER merge_insert_audit AFTER INSERT ON merge_trigger_rows FOR EACH ROW BEGIN ATOMIC INSERT INTO merge_trigger_audit VALUES ('insert', NEW.id); END",
    )
    .await
    .expect("MERGE INSERT trigger should succeed");
    execute(
        &engine,
        &mut session,
        "CREATE TRIGGER merge_update_audit AFTER UPDATE ON merge_trigger_rows FOR EACH ROW BEGIN ATOMIC INSERT INTO merge_trigger_audit VALUES ('update', NEW.id); END",
    )
    .await
    .expect("MERGE UPDATE trigger should succeed");
    execute(
        &engine,
        &mut session,
        "CREATE TRIGGER merge_delete_audit AFTER DELETE ON merge_trigger_rows FOR EACH ROW BEGIN ATOMIC INSERT INTO merge_trigger_audit VALUES ('delete', OLD.id); END",
    )
    .await
    .expect("MERGE DELETE trigger should succeed");
    execute(
        &engine,
        &mut session,
        "MERGE INTO merge_trigger_rows AS t USING VALUES (1, 'delete'), (2, 'updated'), (3, 'inserted') AS s ON t.id = s.COLUMN1 WHEN MATCHED AND s.COLUMN2 = 'delete' THEN DELETE WHEN MATCHED THEN UPDATE SET note = s.COLUMN2 WHEN NOT MATCHED THEN INSERT (id, note) VALUES (s.COLUMN1, s.COLUMN2)",
    )
    .await
    .expect("MERGE actions should fire their triggers");
    assert_eq!(
        query_rows(
            execute(
                &engine,
                &mut session,
                "SELECT event, id FROM merge_trigger_audit ORDER BY id, event",
            )
            .await
            .expect("MERGE audit rows should be queryable"),
        ),
        vec![
            vec![Value::String("delete".into()), Value::BigInt(1)],
            vec![Value::String("update".into()), Value::BigInt(2)],
            vec![Value::String("insert".into()), Value::BigInt(3)],
        ]
    );
}

#[tokio::test]
async fn unsupported_trigger_forms_are_rejected() {
    let engine = new_engine();
    let mut session = open_session(&engine, 1, "NEWERDB").await;

    execute(
        &engine,
        &mut session,
        "CREATE TABLE trigger_rejections (id BIGINT PRIMARY KEY, note TEXT)",
    )
    .await
    .expect("trigger rejection target should succeed");
    let error = execute(
        &engine,
        &mut session,
        "CREATE TRIGGER after_set_new AFTER INSERT ON trigger_rejections FOR EACH ROW BEGIN ATOMIC SET NEW.note = 'not allowed'; END",
    )
    .await
    .expect_err("AFTER SET NEW should be rejected");
    assert_sqlstate(&error, "42601");
}

#[tokio::test]
async fn recursive_triggers_fail_at_depth_limit_without_partial_commit() {
    let engine = new_engine();
    let mut session = open_session(&engine, 1, "NEWERDB").await;

    execute(
        &engine,
        &mut session,
        "CREATE TABLE recursive_trigger_rows (id BIGINT PRIMARY KEY)",
    )
    .await
    .expect("recursive trigger target should succeed");
    execute(
        &engine,
        &mut session,
        "CREATE TRIGGER recursive_trigger AFTER INSERT ON recursive_trigger_rows FOR EACH ROW BEGIN ATOMIC INSERT INTO recursive_trigger_rows VALUES (NEW.id + 1); END",
    )
    .await
    .expect("recursive trigger should be creatable");
    let error = execute(
        &engine,
        &mut session,
        "INSERT INTO recursive_trigger_rows VALUES (1)",
    )
    .await
    .expect_err("recursive trigger should hit its depth limit");
    assert_sqlstate(&error, "54001");
    assert_eq!(
        query_rows(
            execute(
                &engine,
                &mut session,
                "SELECT id FROM recursive_trigger_rows",
            )
            .await
            .expect("recursive failure should roll back all rows"),
        ),
        Vec::<Row>::new()
    );
}

#[allow(clippy::too_many_lines)]
#[tokio::test]
async fn explicit_commit_rollback_and_savepoint_control_visibility() {
    let engine = new_engine();
    let mut writer = open_session(&engine, 1, "NEWERDB").await;
    let mut observer = open_session(&engine, 2, "NEWERDB").await;

    execute(
        &engine,
        &mut writer,
        "CREATE TABLE ledger (id BIGINT PRIMARY KEY, note TEXT)",
    )
    .await
    .expect("table creation should succeed");

    execute(&engine, &mut writer, "BEGIN")
        .await
        .expect("BEGIN should succeed");
    assert_command(
        execute(
            &engine,
            &mut writer,
            "INSERT INTO ledger VALUES (1, 'committed')",
        )
        .await
        .expect("insert should succeed"),
        "INSERT",
        1,
    );
    assert_eq!(
        query_rows(
            execute(&engine, &mut observer, "SELECT id FROM ledger")
                .await
                .expect("observer select should succeed"),
        ),
        Vec::<Row>::new()
    );
    execute(&engine, &mut writer, "COMMIT")
        .await
        .expect("COMMIT should succeed");
    assert_eq!(
        query_rows(
            execute(
                &engine,
                &mut observer,
                "SELECT id, note FROM ledger ORDER BY id"
            )
            .await
            .expect("observer should see committed row"),
        ),
        vec![vec![Value::BigInt(1), Value::String("committed".into())]]
    );

    execute(&engine, &mut writer, "BEGIN")
        .await
        .expect("second BEGIN should succeed");
    execute(
        &engine,
        &mut writer,
        "INSERT INTO ledger VALUES (2, 'rolled back')",
    )
    .await
    .expect("second insert should succeed");
    execute(&engine, &mut writer, "ROLLBACK")
        .await
        .expect("ROLLBACK should succeed");
    assert_eq!(
        query_rows(
            execute(&engine, &mut observer, "SELECT id FROM ledger ORDER BY id")
                .await
                .expect("observer select should succeed"),
        ),
        vec![vec![Value::BigInt(1)]]
    );

    execute(&engine, &mut writer, "BEGIN")
        .await
        .expect("third BEGIN should succeed");
    execute(
        &engine,
        &mut writer,
        "INSERT INTO ledger VALUES (3, 'before savepoint')",
    )
    .await
    .expect("savepoint setup insert should succeed");
    execute(&engine, &mut writer, "SAVEPOINT before_second")
        .await
        .expect("SAVEPOINT should succeed");
    execute(
        &engine,
        &mut writer,
        "INSERT INTO ledger VALUES (4, 'after savepoint')",
    )
    .await
    .expect("savepoint insert should succeed");
    assert_command(
        execute(&engine, &mut writer, "ROLLBACK TO SAVEPOINT before_second")
            .await
            .expect("ROLLBACK TO SAVEPOINT should succeed"),
        "ROLLBACK TO",
        0,
    );
    execute(&engine, &mut writer, "COMMIT")
        .await
        .expect("savepoint transaction should commit");
    assert_eq!(
        query_rows(
            execute(&engine, &mut observer, "SELECT id FROM ledger ORDER BY id")
                .await
                .expect("observer select should succeed"),
        ),
        vec![vec![Value::BigInt(1)], vec![Value::BigInt(3)]]
    );
}

#[tokio::test]
async fn read_committed_refreshes_snapshot_for_each_statement() {
    let engine = new_engine();
    let mut setup = open_session(&engine, 1, "NEWERDB").await;
    let mut reader = open_session(&engine, 2, "NEWERDB").await;
    let mut writer = open_session(&engine, 3, "NEWERDB").await;

    execute(
        &engine,
        &mut setup,
        "CREATE TABLE readings (id BIGINT PRIMARY KEY, value BIGINT)",
    )
    .await
    .expect("table creation should succeed");
    execute(&engine, &mut setup, "INSERT INTO readings VALUES (1, 10)")
        .await
        .expect("initial insert should succeed");

    execute(&engine, &mut reader, "BEGIN ISOLATION LEVEL READ COMMITTED")
        .await
        .expect("READ COMMITTED transaction should begin");
    assert_eq!(
        query_rows(
            execute(
                &engine,
                &mut reader,
                "SELECT id, value FROM readings ORDER BY id"
            )
            .await
            .expect("initial reader select should succeed"),
        ),
        vec![vec![Value::BigInt(1), Value::BigInt(10)]]
    );

    execute(&engine, &mut writer, "INSERT INTO readings VALUES (2, 20)")
        .await
        .expect("concurrent insert should succeed");
    assert_eq!(
        query_rows(
            execute(
                &engine,
                &mut reader,
                "SELECT id, value FROM readings ORDER BY id"
            )
            .await
            .expect("reader should refresh after insert"),
        ),
        vec![
            vec![Value::BigInt(1), Value::BigInt(10)],
            vec![Value::BigInt(2), Value::BigInt(20)],
        ]
    );

    execute(
        &engine,
        &mut writer,
        "UPDATE readings SET value = value + 5 WHERE id = 1",
    )
    .await
    .expect("concurrent update should succeed");
    assert_eq!(
        query_rows(
            execute(
                &engine,
                &mut reader,
                "SELECT id, value FROM readings ORDER BY id"
            )
            .await
            .expect("reader should refresh after update"),
        ),
        vec![
            vec![Value::BigInt(1), Value::BigInt(15)],
            vec![Value::BigInt(2), Value::BigInt(20)],
        ]
    );
    execute(&engine, &mut reader, "COMMIT")
        .await
        .expect("reader transaction should commit");
}

#[tokio::test]
async fn serializable_rejects_lost_update() {
    let engine = new_engine();
    let mut setup = open_session(&engine, 1, "NEWERDB").await;
    let mut first = open_session(&engine, 2, "NEWERDB").await;
    let mut second = open_session(&engine, 3, "NEWERDB").await;

    execute(
        &engine,
        &mut setup,
        "CREATE TABLE counters (id BIGINT PRIMARY KEY, value BIGINT NOT NULL)",
    )
    .await
    .expect("table creation should succeed");
    execute(&engine, &mut setup, "INSERT INTO counters VALUES (1, 0)")
        .await
        .expect("initial insert should succeed");
    execute(&engine, &mut first, "BEGIN ISOLATION LEVEL SERIALIZABLE")
        .await
        .expect("first transaction should begin");
    execute(&engine, &mut second, "BEGIN ISOLATION LEVEL SERIALIZABLE")
        .await
        .expect("second transaction should begin");
    execute(&engine, &mut first, "SELECT id, value FROM counters")
        .await
        .expect("first read should succeed");
    execute(&engine, &mut second, "SELECT id, value FROM counters")
        .await
        .expect("second read should succeed");
    execute(
        &engine,
        &mut first,
        "UPDATE counters SET value = value + 1 WHERE id = 1",
    )
    .await
    .expect("first update should succeed");
    execute(
        &engine,
        &mut second,
        "UPDATE counters SET value = value + 1 WHERE id = 1",
    )
    .await
    .expect("second update should succeed before validation");
    execute(&engine, &mut first, "COMMIT")
        .await
        .expect("first commit should succeed");
    let error = execute(&engine, &mut second, "COMMIT")
        .await
        .expect_err("second commit must reject a lost update");
    assert_sqlstate(&error, "40001");
    assert!(error.retryable);
}

#[tokio::test]
async fn serializable_rejects_write_skew() {
    let engine = new_engine();
    let mut setup = open_session(&engine, 1, "NEWERDB").await;
    let mut first = open_session(&engine, 2, "NEWERDB").await;
    let mut second = open_session(&engine, 3, "NEWERDB").await;

    execute(
        &engine,
        &mut setup,
        "CREATE TABLE doctors (id BIGINT PRIMARY KEY, on_call BOOLEAN NOT NULL)",
    )
    .await
    .expect("table creation should succeed");
    execute(
        &engine,
        &mut setup,
        "INSERT INTO doctors VALUES (1, TRUE), (2, TRUE)",
    )
    .await
    .expect("initial rows should insert");
    execute(&engine, &mut first, "BEGIN ISOLATION LEVEL SERIALIZABLE")
        .await
        .expect("first transaction should begin");
    execute(&engine, &mut second, "BEGIN ISOLATION LEVEL SERIALIZABLE")
        .await
        .expect("second transaction should begin");
    execute(
        &engine,
        &mut first,
        "SELECT id FROM doctors WHERE on_call = TRUE ORDER BY id",
    )
    .await
    .expect("first predicate read should succeed");
    execute(
        &engine,
        &mut second,
        "SELECT id FROM doctors WHERE on_call = TRUE ORDER BY id",
    )
    .await
    .expect("second predicate read should succeed");
    execute(
        &engine,
        &mut first,
        "UPDATE doctors SET on_call = FALSE WHERE id = 1",
    )
    .await
    .expect("first doctor update should succeed");
    execute(
        &engine,
        &mut second,
        "UPDATE doctors SET on_call = FALSE WHERE id = 2",
    )
    .await
    .expect("second doctor update should succeed before validation");
    execute(&engine, &mut first, "COMMIT")
        .await
        .expect("first commit should succeed");
    let error = execute(&engine, &mut second, "COMMIT")
        .await
        .expect_err("second commit must reject write skew");
    assert_sqlstate(&error, "40001");
    assert!(error.retryable);
}

#[tokio::test]
async fn serializable_rejects_phantom_write() {
    let engine = new_engine();
    let mut setup = open_session(&engine, 1, "NEWERDB").await;
    let mut reader = open_session(&engine, 2, "NEWERDB").await;
    let mut writer = open_session(&engine, 3, "NEWERDB").await;

    execute(
        &engine,
        &mut setup,
        "CREATE TABLE slots (id BIGINT PRIMARY KEY, label TEXT)",
    )
    .await
    .expect("table creation should succeed");
    execute(&engine, &mut reader, "BEGIN ISOLATION LEVEL SERIALIZABLE")
        .await
        .expect("reader transaction should begin");
    execute(&engine, &mut reader, "SELECT id FROM slots WHERE id >= 10")
        .await
        .expect("empty predicate read should succeed");
    execute(&engine, &mut writer, "INSERT INTO slots VALUES (10, 'new')")
        .await
        .expect("concurrent insert should succeed");
    execute(
        &engine,
        &mut reader,
        "INSERT INTO slots VALUES (11, 'reader')",
    )
    .await
    .expect("reader write should succeed before validation");
    let error = execute(&engine, &mut reader, "COMMIT")
        .await
        .expect_err("reader commit must reject a phantom write");
    assert_sqlstate(&error, "40001");
    assert!(error.retryable);
}

#[tokio::test]
async fn serializable_pk_reads_record_point_or_full_ranges() {
    let (engine, point_reads_id, composite_reads_id) = setup_point_read_tables().await;

    assert_serializable_read_range(
        &engine,
        11,
        point_reads_id,
        "SELECT id, marker, note FROM point_reads WHERE id = 1",
        &[],
        vec![vec![
            Value::BigInt(1),
            Value::Boolean(true),
            Value::String("one".into()),
        ]],
        true,
    )
    .await;
    assert_serializable_read_range(
        &engine,
        12,
        point_reads_id,
        "SELECT p.id, p.note FROM point_reads AS p WHERE p.id = $1 AND p.marker = TRUE",
        &[Value::BigInt(1)],
        vec![vec![Value::BigInt(1), Value::String("one".into())]],
        true,
    )
    .await;
    assert_serializable_read_range(
        &engine,
        13,
        point_reads_id,
        "SELECT id, note FROM point_reads WHERE id = 99",
        &[],
        Vec::new(),
        true,
    )
    .await;
    assert_serializable_read_range(
        &engine,
        14,
        composite_reads_id,
        "SELECT a, b, note FROM composite_reads WHERE a = 1 AND b = 2",
        &[],
        vec![vec![
            Value::BigInt(1),
            Value::BigInt(2),
            Value::String("two".into()),
        ]],
        true,
    )
    .await;
    assert_serializable_read_range(
        &engine,
        15,
        point_reads_id,
        "SELECT id, note FROM point_reads WHERE id = 1 OR id = 2 ORDER BY id",
        &[],
        vec![
            vec![Value::BigInt(1), Value::String("one".into())],
            vec![Value::BigInt(2), Value::String("two".into())],
        ],
        false,
    )
    .await;
    assert_serializable_read_range(
        &engine,
        16,
        composite_reads_id,
        "SELECT a, b, note FROM composite_reads WHERE a = 1 ORDER BY b",
        &[],
        vec![
            vec![
                Value::BigInt(1),
                Value::BigInt(1),
                Value::String("one".into()),
            ],
            vec![
                Value::BigInt(1),
                Value::BigInt(2),
                Value::String("two".into()),
            ],
        ],
        false,
    )
    .await;
}

#[tokio::test]
async fn serializable_point_reads_conflict_only_on_same_pk() {
    let (engine, _, _) = setup_point_read_tables().await;
    let mut reader = open_session(&engine, 20, "NEWERDB").await;
    let mut writer = open_session(&engine, 21, "NEWERDB").await;

    execute(&engine, &mut reader, "BEGIN ISOLATION LEVEL SERIALIZABLE")
        .await
        .expect("reader transaction should begin");
    execute(
        &engine,
        &mut reader,
        "SELECT id FROM point_reads WHERE id = 1",
    )
    .await
    .expect("point read should succeed");
    execute(
        &engine,
        &mut writer,
        "INSERT INTO point_reads VALUES (3, TRUE, 'three')",
    )
    .await
    .expect("different primary key write should succeed");
    execute(&engine, &mut reader, "COMMIT")
        .await
        .expect("different primary key write should not conflict");

    execute(&engine, &mut reader, "BEGIN ISOLATION LEVEL SERIALIZABLE")
        .await
        .expect("second reader transaction should begin");
    execute(
        &engine,
        &mut reader,
        "SELECT id FROM point_reads WHERE id = 1",
    )
    .await
    .expect("second point read should succeed");
    execute(
        &engine,
        &mut writer,
        "UPDATE point_reads SET note = 'changed' WHERE id = 1",
    )
    .await
    .expect("same primary key write should succeed before validation");
    let error = execute(&engine, &mut reader, "COMMIT")
        .await
        .expect_err("same primary key write must conflict");
    assert_sqlstate(&error, "40001");
    assert!(error.retryable);
}

#[tokio::test]
async fn serializable_pk_update_delete_record_point_ranges_and_return_rows() {
    let (engine, point_reads_id, _) = setup_point_read_tables().await;
    let mut updater = open_session(&engine, 30, "NEWERDB").await;
    execute(&engine, &mut updater, "BEGIN ISOLATION LEVEL SERIALIZABLE")
        .await
        .expect("update transaction should begin");
    assert_eq!(
        query_rows(
            execute(
                &engine,
                &mut updater,
                "UPDATE point_reads SET note = 'updated' WHERE id = 1 RETURNING id, note",
            )
            .await
            .expect("point update should succeed"),
        ),
        vec![vec![Value::BigInt(1), Value::String("updated".into())]]
    );
    assert_transaction_read_range(&updater, point_reads_id, true);
    execute(&engine, &mut updater, "ROLLBACK")
        .await
        .expect("point update transaction should roll back");

    let mut deleter = open_session(&engine, 31, "NEWERDB").await;
    execute(&engine, &mut deleter, "BEGIN ISOLATION LEVEL SERIALIZABLE")
        .await
        .expect("delete transaction should begin");
    assert_eq!(
        query_rows(
            execute(
                &engine,
                &mut deleter,
                "DELETE FROM point_reads WHERE id = 2 RETURNING id, note",
            )
            .await
            .expect("point delete should succeed"),
        ),
        vec![vec![Value::BigInt(2), Value::String("two".into())]]
    );
    assert_transaction_read_range(&deleter, point_reads_id, true);
    execute(&engine, &mut deleter, "ROLLBACK")
        .await
        .expect("point delete transaction should roll back");
}

#[tokio::test]
async fn serializable_pk_update_delete_fallback_ranges_preserve_results() {
    let (engine, point_reads_id, composite_reads_id) = setup_point_read_tables().await;
    let mut updater = open_session(&engine, 32, "NEWERDB").await;
    execute(&engine, &mut updater, "BEGIN ISOLATION LEVEL SERIALIZABLE")
        .await
        .expect("OR update transaction should begin");
    assert_eq!(
        query_rows(
            execute(
                &engine,
                &mut updater,
                "UPDATE point_reads SET marker = FALSE WHERE id = 1 OR id = 2 RETURNING id",
            )
            .await
            .expect("OR update should succeed"),
        ),
        vec![vec![Value::BigInt(1)], vec![Value::BigInt(2)]]
    );
    assert_transaction_read_range(&updater, point_reads_id, false);
    execute(&engine, &mut updater, "ROLLBACK")
        .await
        .expect("OR update transaction should roll back");

    let mut deleter = open_session(&engine, 33, "NEWERDB").await;
    execute(&engine, &mut deleter, "BEGIN ISOLATION LEVEL SERIALIZABLE")
        .await
        .expect("incomplete composite delete transaction should begin");
    assert_eq!(
        query_rows(
            execute(
                &engine,
                &mut deleter,
                "DELETE FROM composite_reads WHERE a = 1 RETURNING a, b",
            )
            .await
            .expect("incomplete composite delete should succeed"),
        ),
        vec![
            vec![Value::BigInt(1), Value::BigInt(1)],
            vec![Value::BigInt(1), Value::BigInt(2)]
        ]
    );
    assert_transaction_read_range(&deleter, composite_reads_id, false);
    execute(&engine, &mut deleter, "ROLLBACK")
        .await
        .expect("incomplete composite delete transaction should roll back");
}

#[tokio::test]
async fn null_expressions_follow_three_valued_logic() {
    let engine = new_engine();
    let mut session = open_session(&engine, 1, "NEWERDB").await;

    assert_eq!(
        query_rows(
            execute(
                &engine,
                &mut session,
                "SELECT NULL = 1 AS equals_one, NULL AND TRUE AS null_and_true, NULL OR TRUE AS null_or_true, NULL IS NULL AS is_null, NULL IS NOT NULL AS is_not_null",
            )
            .await
            .expect("NULL expression query should succeed"),
        ),
        vec![vec![
            Value::Null,
            Value::Null,
            Value::Boolean(true),
            Value::Boolean(true),
            Value::Boolean(false),
        ]]
    );

    execute(
        &engine,
        &mut session,
        "CREATE TABLE nullable_rows (id BIGINT PRIMARY KEY, marker BOOLEAN)",
    )
    .await
    .expect("table creation should succeed");
    execute(
        &engine,
        &mut session,
        "INSERT INTO nullable_rows VALUES (1, TRUE), (2, NULL), (3, FALSE)",
    )
    .await
    .expect("nullable rows should insert");
    assert_eq!(
        query_rows(
            execute(
                &engine,
                &mut session,
                "SELECT id FROM nullable_rows WHERE marker = TRUE ORDER BY id",
            )
            .await
            .expect("NULL predicate query should succeed"),
        ),
        vec![vec![Value::BigInt(1)]]
    );
}

#[tokio::test]
async fn type_and_range_failures_report_sqlstates() {
    let engine = new_engine();
    let mut session = open_session(&engine, 1, "NEWERDB").await;

    execute(
        &engine,
        &mut session,
        "CREATE TABLE typed_values (id BIGINT PRIMARY KEY, small SMALLINT, payload BIGINT)",
    )
    .await
    .expect("table creation should succeed");

    let error = execute(
        &engine,
        &mut session,
        "INSERT INTO typed_values VALUES (1, 40000, 1)",
    )
    .await
    .expect_err("SMALLINT overflow should fail");
    assert_sqlstate(&error, "22003");

    let error = execute(
        &engine,
        &mut session,
        "INSERT INTO typed_values VALUES ('not-an-id', 1, 1)",
    )
    .await
    .expect_err("incompatible text value should fail");
    assert_sqlstate(&error, "42804");

    let error = execute(
        &engine,
        &mut session,
        "SELECT CAST('not-a-number' AS BIGINT)",
    )
    .await
    .expect_err("invalid numeric cast should fail");
    assert_sqlstate(&error, "22P02");

    let error = execute(&engine, &mut session, "SELECT 9223372036854775808")
        .await
        .expect_err("out-of-range integer literal should fail");
    assert_sqlstate(&error, "22003");
}

#[tokio::test]
async fn decimal_columns_round_values_and_coerce_parameters() {
    let engine = new_engine();
    let mut session = open_session(&engine, 1, "NEWERDB").await;
    execute(
        &engine,
        &mut session,
        "CREATE TABLE decimal_values (id BIGINT PRIMARY KEY, amount DECIMAL(6, 2), converted DECIMAL(6, 2), nullable DECIMAL(6, 2))",
    )
    .await
    .expect("decimal table should be created");
    execute(
        &engine,
        &mut session,
        "INSERT INTO decimal_values VALUES (1, 12.346, 42, NULL)",
    )
    .await
    .expect("decimal literal and integer values should insert");
    execute_with_parameters(
        &engine,
        &mut session,
        "INSERT INTO decimal_values VALUES ($1, $2, $3, $4)",
        &[
            Value::BigInt(2),
            Value::BigInt(7),
            Value::Integer(-3),
            Value::Null,
        ],
    )
    .await
    .expect("BIGINT and INTEGER parameters should coerce to DECIMAL");
    assert_eq!(
        query_rows(
            execute(
                &engine,
                &mut session,
                "SELECT id, amount, converted, nullable FROM decimal_values ORDER BY id",
            )
            .await
            .expect("decimal rows should be readable"),
        ),
        vec![
            vec![
                Value::BigInt(1),
                Value::Decimal(Decimal::new(1235, 2)),
                Value::Decimal(Decimal::new(42, 0)),
                Value::Null,
            ],
            vec![
                Value::BigInt(2),
                Value::Decimal(Decimal::new(7, 0)),
                Value::Decimal(Decimal::new(-3, 0)),
                Value::Null,
            ],
        ]
    );
    assert_eq!(
        query_rows(
            execute(
                &engine,
                &mut session,
                "UPDATE decimal_values SET amount = -1.236 WHERE id = 1 RETURNING amount",
            )
            .await
            .expect("decimal UPDATE should round and return the value"),
        ),
        vec![vec![Value::Decimal(Decimal::new(-124, 2))]]
    );
    assert_eq!(
        query_rows(
            execute(
                &engine,
                &mut session,
                "SELECT CAST(12.346 AS DECIMAL(6, 2)), CAST(-1.236 AS DECIMAL(6, 2)), CAST(7 AS DECIMAL(6, 2)), CAST(NULL AS DECIMAL(6, 2))",
            )
            .await
            .expect("DECIMAL CAST should round and preserve NULL"),
        ),
        vec![vec![
            Value::Decimal(Decimal::new(1235, 2)),
            Value::Decimal(Decimal::new(-124, 2)),
            Value::Decimal(Decimal::new(7, 0)),
            Value::Null,
        ]]
    );
}

#[tokio::test]
async fn decimal_precision_boundaries_report_range_errors() {
    let engine = new_engine();
    let mut session = open_session(&engine, 1, "NEWERDB").await;
    execute(
        &engine,
        &mut session,
        "CREATE TABLE decimal_bounds (id BIGINT PRIMARY KEY, amount DECIMAL(5, 2))",
    )
    .await
    .expect("bounded decimal table should be created");
    execute(
        &engine,
        &mut session,
        "INSERT INTO decimal_bounds VALUES (1, 999.99), (2, -999.99)",
    )
    .await
    .expect("positive and negative DECIMAL boundaries should fit");
    let error = execute(
        &engine,
        &mut session,
        "INSERT INTO decimal_bounds VALUES (3, 1000.00)",
    )
    .await
    .expect_err("value beyond DECIMAL precision should fail");
    assert_sqlstate(&error, "22003");
    let error = execute(
        &engine,
        &mut session,
        "INSERT INTO decimal_bounds VALUES (4, -1000.00)",
    )
    .await
    .expect_err("negative value beyond DECIMAL precision should fail");
    assert_sqlstate(&error, "22003");
    let error = execute(
        &engine,
        &mut session,
        "SELECT CAST(1000.00 AS DECIMAL(5, 2))",
    )
    .await
    .expect_err("out-of-range DECIMAL CAST should fail");
    assert_sqlstate(&error, "22003");
    let error = execute(
        &engine,
        &mut session,
        "SELECT CAST(-1000.00 AS DECIMAL(5, 2))",
    )
    .await
    .expect_err("negative out-of-range DECIMAL CAST should fail");
    assert_sqlstate(&error, "22003");
}

#[tokio::test]
async fn decimal_invalid_precision_scale_is_rejected_for_ddl_and_cast() {
    let engine = new_engine();
    let mut session = open_session(&engine, 1, "NEWERDB").await;
    for (sql, description) in [
        (
            "CREATE TABLE invalid_decimal_scale (value DECIMAL(2, 3))",
            "scale greater than precision",
        ),
        (
            "CREATE TABLE invalid_decimal_zero (value DECIMAL(0, 0))",
            "zero precision",
        ),
        (
            "CREATE TABLE invalid_decimal_large (value DECIMAL(29, 2))",
            "precision greater than 28",
        ),
    ] {
        let error = execute(&engine, &mut session, sql)
            .await
            .expect_err(description);
        assert_sqlstate(&error, "22023");
    }
    for (sql, description) in [
        ("SELECT CAST(1 AS DECIMAL(2, 3))", "invalid CAST scale"),
        ("SELECT CAST(1 AS DECIMAL(0, 0))", "zero precision CAST"),
        ("SELECT CAST(1 AS DECIMAL(29, 2))", "large precision CAST"),
    ] {
        let error = execute(&engine, &mut session, sql)
            .await
            .expect_err(description);
        assert_sqlstate(&error, "22023");
    }
    assert_eq!(
        query_rows(
            execute(&engine, &mut session, "SELECT CAST(NULL AS DECIMAL(5, 2))")
                .await
                .expect("NULL DECIMAL CAST should succeed"),
        ),
        vec![vec![Value::Null]]
    );
}

#[tokio::test]
async fn text_casts_to_temporal_types_and_reject_invalid_values() {
    let engine = new_engine();
    let mut session = open_session(&engine, 1, "NEWERDB").await;
    assert_eq!(
        query_rows(
            execute(
                &engine,
                &mut session,
                "SELECT CAST(CAST('2024-01-02' AS DATE) AS TEXT), CAST(CAST('03:04:05' AS TIME) AS TEXT), CAST(CAST('2024-01-02T03:04:05' AS TIMESTAMP) AS TEXT), CAST(CAST('1234567' AS INTERVAL) AS TEXT)",
            )
            .await
            .expect("valid TEXT to temporal casts should succeed"),
        ),
        vec![vec![
            Value::String("2024-01-02".into()),
            Value::String("03:04:05".into()),
            Value::String("2024-01-02 03:04:05".into()),
            Value::String("1234567".into()),
        ]]
    );
    for (sql, sqlstate, description) in [
        (
            "SELECT CAST('not-a-date' AS DATE)",
            "22007",
            "invalid DATE should fail",
        ),
        (
            "SELECT CAST('not-a-time' AS TIME)",
            "22007",
            "invalid TIME should fail",
        ),
        (
            "SELECT CAST('not-a-timestamp' AS TIMESTAMP)",
            "22007",
            "invalid TIMESTAMP should fail",
        ),
        (
            "SELECT CAST('not-an-interval' AS INTERVAL)",
            "22015",
            "invalid INTERVAL should fail",
        ),
    ] {
        let error = execute(&engine, &mut session, sql)
            .await
            .expect_err(description);
        assert_sqlstate(&error, sqlstate);
    }
}

#[tokio::test]
async fn character_and_binary_lengths_enforce_padding_and_boundaries() {
    let engine = new_engine();
    let mut session = open_session(&engine, 1, "NEWERDB").await;
    execute(
        &engine,
        &mut session,
        "CREATE TABLE sized_values (id BIGINT PRIMARY KEY, fixed CHAR(4), varying VARCHAR(4), payload BINARY(2))",
    )
    .await
    .expect("sized character and binary table should be created");
    execute_with_parameters(
        &engine,
        &mut session,
        "INSERT INTO sized_values VALUES (1, 'ab', 'ab', $1)",
        &[Value::Binary(vec![1, 2])],
    )
    .await
    .expect("in-range character and binary values should insert");
    assert_eq!(
        query_rows(
            execute(
                &engine,
                &mut session,
                "SELECT fixed, varying, payload FROM sized_values",
            )
            .await
            .expect("sized values should be readable"),
        ),
        vec![vec![
            Value::String("ab  ".into()),
            Value::String("ab".into()),
            Value::Binary(vec![1, 2]),
        ]]
    );
    for (sql, parameters, description) in [
        (
            "INSERT INTO sized_values VALUES (2, 'abcde', 'ok', $1)",
            vec![Value::Binary(vec![1])],
            "overlong CHAR should fail",
        ),
        (
            "INSERT INTO sized_values VALUES (3, 'ok', 'abcde', $1)",
            vec![Value::Binary(vec![1])],
            "overlong VARCHAR should fail",
        ),
        (
            "INSERT INTO sized_values VALUES (4, 'ok', 'ok', $1)",
            vec![Value::Binary(vec![1, 2, 3])],
            "overlong BINARY should fail",
        ),
    ] {
        let error = execute_with_parameters(&engine, &mut session, sql, &parameters)
            .await
            .expect_err(description);
        assert_sqlstate(&error, "22001");
    }
    for (sql, description) in [
        (
            "CREATE TABLE invalid_char_length (value CHAR(0))",
            "zero CHAR length should fail",
        ),
        (
            "CREATE TABLE invalid_varchar_length (value VARCHAR(0))",
            "zero VARCHAR length should fail",
        ),
        (
            "CREATE TABLE invalid_binary_length (value BINARY(0))",
            "zero BINARY length should fail",
        ),
        (
            "SELECT CAST('x' AS CHAR(0))",
            "zero CHAR CAST length should fail",
        ),
        (
            "SELECT CAST('x' AS VARCHAR(0))",
            "zero VARCHAR CAST length should fail",
        ),
        (
            "SELECT CAST('x' AS BINARY(0))",
            "zero BINARY CAST length should fail",
        ),
    ] {
        let error = execute(&engine, &mut session, sql)
            .await
            .expect_err(description);
        assert_sqlstate(&error, "22023");
    }
}

#[tokio::test]
async fn check_constraints_reject_false_and_allow_unknown() {
    let engine = new_engine();
    let mut session = open_session(&engine, 1, "NEWERDB").await;

    execute(
        &engine,
        &mut session,
        "CREATE TABLE checked_values (id BIGINT PRIMARY KEY, amount BIGINT CHECK (amount > 0), lower_bound BIGINT, upper_bound BIGINT, CHECK (lower_bound <= upper_bound))",
    )
    .await
    .expect("table with column and table checks should succeed");

    execute(
        &engine,
        &mut session,
        "INSERT INTO checked_values VALUES (1, NULL, NULL, 5)",
    )
    .await
    .expect("NULL CHECK results should pass");

    let error = execute(
        &engine,
        &mut session,
        "INSERT INTO checked_values VALUES (2, -1, 1, 2)",
    )
    .await
    .expect_err("false column CHECK should fail");
    assert_sqlstate(&error, "23514");

    let error = execute(
        &engine,
        &mut session,
        "INSERT INTO checked_values VALUES (3, 1, 10, 5)",
    )
    .await
    .expect_err("false table CHECK should fail");
    assert_sqlstate(&error, "23514");

    assert_eq!(
        query_rows(
            execute(
                &engine,
                &mut session,
                "SELECT id, amount, lower_bound, upper_bound FROM checked_values ORDER BY id",
            )
            .await
            .expect("valid CHECK row should remain visible"),
        ),
        vec![vec![
            Value::BigInt(1),
            Value::Null,
            Value::Null,
            Value::BigInt(5),
        ]]
    );
}

#[tokio::test]
async fn unique_constraints_reject_duplicates_and_allow_multiple_nulls() {
    let engine = new_engine();
    let mut session = open_session(&engine, 1, "NEWERDB").await;

    execute(
        &engine,
        &mut session,
        "CREATE TABLE unique_values (id BIGINT PRIMARY KEY, email TEXT UNIQUE, first_name TEXT, last_name TEXT, UNIQUE (first_name, last_name))",
    )
    .await
    .expect("table with column and composite unique constraints should succeed");
    execute(
        &engine,
        &mut session,
        "INSERT INTO unique_values VALUES (1, 'one@example.test', 'Ada', 'Lovelace'), (2, NULL, NULL, 'X'), (3, NULL, NULL, 'X')",
    )
    .await
    .expect("multiple NULL unique values should pass");

    let error = execute(
        &engine,
        &mut session,
        "INSERT INTO unique_values VALUES (4, 'one@example.test', 'Grace', 'Hopper')",
    )
    .await
    .expect_err("duplicate column UNIQUE value should fail");
    assert_sqlstate(&error, "23505");

    let error = execute(
        &engine,
        &mut session,
        "INSERT INTO unique_values VALUES (5, 'five@example.test', 'Ada', 'Lovelace')",
    )
    .await
    .expect_err("duplicate composite UNIQUE value should fail");
    assert_sqlstate(&error, "23505");

    assert_eq!(
        query_rows(
            execute(
                &engine,
                &mut session,
                "SELECT id FROM unique_values ORDER BY id"
            )
            .await
            .expect("valid unique rows should remain visible"),
        ),
        vec![
            vec![Value::BigInt(1)],
            vec![Value::BigInt(2)],
            vec![Value::BigInt(3)],
        ]
    );
}

#[tokio::test]
async fn concurrent_unique_writes_allow_at_most_one_commit() {
    let engine = new_engine();
    let mut setup = open_session(&engine, 1, "NEWERDB").await;
    let mut first = open_session(&engine, 2, "NEWERDB").await;
    let mut second = open_session(&engine, 3, "NEWERDB").await;

    execute(
        &engine,
        &mut setup,
        "CREATE TABLE unique_race (id BIGINT PRIMARY KEY, token TEXT UNIQUE)",
    )
    .await
    .expect("unique race table should succeed");
    execute(&engine, &mut first, "BEGIN ISOLATION LEVEL READ COMMITTED")
        .await
        .expect("first transaction should begin");
    execute(&engine, &mut second, "BEGIN ISOLATION LEVEL READ COMMITTED")
        .await
        .expect("second transaction should begin");
    execute(
        &engine,
        &mut first,
        "INSERT INTO unique_race VALUES (1, 'same-token')",
    )
    .await
    .expect("first unique write should be staged");
    execute(
        &engine,
        &mut second,
        "INSERT INTO unique_race VALUES (2, 'same-token')",
    )
    .await
    .expect("second unique write should be staged");

    execute(&engine, &mut first, "COMMIT")
        .await
        .expect("first commit should win the unique race");
    let error = execute(&engine, &mut second, "COMMIT")
        .await
        .expect_err("second commit must not publish a duplicate UNIQUE value");
    assert_sqlstate(&error, "23505");

    assert_eq!(
        query_rows(
            execute(
                &engine,
                &mut first,
                "SELECT id, token FROM unique_race ORDER BY id"
            )
            .await
            .expect("winner row should be queryable"),
        ),
        vec![vec![Value::BigInt(1), Value::String("same-token".into())]]
    );
}

#[tokio::test]
async fn joins_support_on_and_using_with_outer_rows() {
    let engine = new_engine();
    let mut session = open_session(&engine, 1, "NEWERDB").await;

    execute(
        &engine,
        &mut session,
        "CREATE TABLE join_users (id BIGINT PRIMARY KEY, name TEXT)",
    )
    .await
    .expect("users table should succeed");
    execute(
        &engine,
        &mut session,
        "CREATE TABLE join_orders (id BIGINT PRIMARY KEY, user_id BIGINT, amount BIGINT)",
    )
    .await
    .expect("orders table should succeed");
    execute(
        &engine,
        &mut session,
        "CREATE TABLE join_profiles (id BIGINT PRIMARY KEY, note TEXT)",
    )
    .await
    .expect("profiles table should succeed");
    execute(
        &engine,
        &mut session,
        "INSERT INTO join_users VALUES (1, 'Ada'), (2, 'Grace')",
    )
    .await
    .expect("users should insert");
    execute(
        &engine,
        &mut session,
        "INSERT INTO join_orders VALUES (10, 1, 25), (11, 1, 5)",
    )
    .await
    .expect("orders should insert");
    execute(
        &engine,
        &mut session,
        "INSERT INTO join_profiles VALUES (1, 'profiled')",
    )
    .await
    .expect("profiles should insert");

    assert_eq!(
        query_rows(
            execute(
                &engine,
                &mut session,
                "SELECT u.id, o.amount FROM join_users AS u INNER JOIN join_orders AS o ON u.id = o.user_id ORDER BY id, amount",
            )
            .await
            .expect("INNER JOIN ON should succeed"),
        ),
        vec![
            vec![Value::BigInt(1), Value::BigInt(5)],
            vec![Value::BigInt(1), Value::BigInt(25)],
        ]
    );
    assert_eq!(
        query_rows(
            execute(
                &engine,
                &mut session,
                "SELECT id, note FROM join_users LEFT JOIN join_profiles USING (id) ORDER BY id",
            )
            .await
            .expect("LEFT JOIN USING should preserve unmatched users"),
        ),
        vec![
            vec![Value::BigInt(1), Value::String("profiled".into())],
            vec![Value::BigInt(2), Value::Null],
        ]
    );
}

#[tokio::test]
async fn using_and_natural_joins_match_nested_semantics_for_both_build_sides() {
    let engine = new_engine();
    let mut session = open_session(&engine, 1, "NEWERDB").await;
    execute(
        &engine,
        &mut session,
        "CREATE TABLE hash_join_left (a BIGINT, b TEXT, left_value TEXT)",
    )
    .await
    .expect("hash join left table should be created");
    execute(
        &engine,
        &mut session,
        "CREATE TABLE hash_join_right (a BIGINT, b TEXT, right_value TEXT)",
    )
    .await
    .expect("hash join right table should be created");
    execute(
        &engine,
        &mut session,
        "INSERT INTO hash_join_left VALUES (1, 'x', 'left-1'), (1, 'x', 'left-2'), (2, 'y', 'left-3'), (NULL, 'n', 'left-null')",
    )
    .await
    .expect("hash join left rows should be inserted");
    execute(
        &engine,
        &mut session,
        "INSERT INTO hash_join_right VALUES (1, 'x', 'right-1'), (1, 'x', 'right-2'), (2, 'z', 'right-3'), (NULL, 'n', 'right-null'), (3, 'q', 'right-4')",
    )
    .await
    .expect("hash join right rows should be inserted");

    let using_result = execute(
        &engine,
        &mut session,
        "SELECT a, b, l.left_value, r.right_value FROM hash_join_left AS l INNER JOIN hash_join_right AS r USING (a, b) ORDER BY a, b, l.left_value, r.right_value",
    )
    .await
    .expect("USING hash join should succeed");
    let (using_columns, using_rows) = match using_result {
        StatementResult::Query { columns, rows } => (
            columns
                .into_iter()
                .map(|column| column.name)
                .collect::<Vec<_>>(),
            rows,
        ),
        StatementResult::Command { tag, .. } => panic!("expected query, got {tag}"),
        StatementResult::QuerySpilled { .. } => {
            panic!("expected materialized query, got spilled query")
        }
    };
    assert_eq!(using_columns, vec!["A", "B", "LEFT_VALUE", "RIGHT_VALUE"]);

    let nested_rows = query_rows(
        execute(
            &engine,
            &mut session,
            "SELECT l.a, l.b, l.left_value, r.right_value FROM hash_join_left AS l INNER JOIN hash_join_right AS r ON l.a = r.a AND l.b = r.b ORDER BY l.a, l.b, l.left_value, r.right_value",
        )
        .await
        .expect("nested-loop equivalent should succeed"),
    );
    assert_eq!(using_rows, nested_rows);
    assert_eq!(using_rows.len(), 4);

    let natural_rows = query_rows(
        execute(
            &engine,
            &mut session,
            "SELECT l.a, l.b, l.left_value, r.right_value FROM hash_join_right AS r NATURAL JOIN hash_join_left AS l ORDER BY l.a, l.b, l.left_value, r.right_value",
        )
        .await
        .expect("NATURAL hash join with the other build side should succeed"),
    );
    assert_eq!(natural_rows, nested_rows);
}

fn outer_join_row(key: Value, left: Value, right: Value) -> Row {
    vec![key, left, right]
}

async fn setup_hash_outer_tables(engine: &Engine, session: &mut Session) {
    for statement in [
        "CREATE TABLE hash_outer_left (key_value BIGINT, left_value TEXT)",
        "CREATE TABLE hash_outer_right (key_value BIGINT, right_value TEXT)",
        "INSERT INTO hash_outer_left VALUES (1, 'left-one'), (1, 'left-one-duplicate'), (NULL, 'left-null'), (2, 'left-two')",
        "INSERT INTO hash_outer_right VALUES (1, 'right-one'), (1, 'right-one-duplicate'), (NULL, 'right-null'), (3, 'right-three')",
    ] {
        execute(engine, session, statement)
            .await
            .expect("hash outer setup should succeed");
    }
}

async fn assert_hash_outer_join(
    engine: &Engine,
    session: &mut Session,
    sql: &str,
    expected: Vec<Row>,
    description: &str,
) {
    assert_eq!(
        query_rows(execute(engine, session, sql).await.expect(description),),
        expected
    );
}

#[tokio::test]
async fn left_hash_join_preserves_duplicates_and_unmatched_rows() {
    let engine = new_engine();
    let mut session = open_session(&engine, 1, "NEWERDB").await;
    setup_hash_outer_tables(&engine, &mut session).await;
    assert_hash_outer_join(
        &engine,
        &mut session,
        "SELECT key_value, l.left_value, r.right_value FROM hash_outer_left AS l LEFT JOIN hash_outer_right AS r USING (key_value) ORDER BY key_value, l.left_value, r.right_value",
        vec![
            outer_join_row(Value::BigInt(1), Value::String("left-one".into()), Value::String("right-one".into())),
            outer_join_row(Value::BigInt(1), Value::String("left-one".into()), Value::String("right-one-duplicate".into())),
            outer_join_row(Value::BigInt(1), Value::String("left-one-duplicate".into()), Value::String("right-one".into())),
            outer_join_row(Value::BigInt(1), Value::String("left-one-duplicate".into()), Value::String("right-one-duplicate".into())),
            outer_join_row(Value::BigInt(2), Value::String("left-two".into()), Value::Null),
            outer_join_row(Value::Null, Value::String("left-null".into()), Value::Null),
        ],
        "LEFT hash join should preserve unmatched rows",
    )
    .await;
}

#[tokio::test]
async fn right_hash_join_preserves_duplicates_and_unmatched_rows() {
    let engine = new_engine();
    let mut session = open_session(&engine, 1, "NEWERDB").await;
    setup_hash_outer_tables(&engine, &mut session).await;
    assert_hash_outer_join(
        &engine,
        &mut session,
        "SELECT key_value, l.left_value, r.right_value FROM hash_outer_left AS l RIGHT JOIN hash_outer_right AS r USING (key_value) ORDER BY key_value, l.left_value, r.right_value",
        vec![
            outer_join_row(Value::BigInt(1), Value::String("left-one".into()), Value::String("right-one".into())),
            outer_join_row(Value::BigInt(1), Value::String("left-one".into()), Value::String("right-one-duplicate".into())),
            outer_join_row(Value::BigInt(1), Value::String("left-one-duplicate".into()), Value::String("right-one".into())),
            outer_join_row(Value::BigInt(1), Value::String("left-one-duplicate".into()), Value::String("right-one-duplicate".into())),
            outer_join_row(Value::BigInt(3), Value::Null, Value::String("right-three".into())),
            outer_join_row(Value::Null, Value::Null, Value::String("right-null".into())),
        ],
        "RIGHT hash join should preserve unmatched rows",
    )
    .await;
}

#[tokio::test]
async fn full_hash_join_preserves_both_unmatched_rows() {
    let engine = new_engine();
    let mut session = open_session(&engine, 1, "NEWERDB").await;
    setup_hash_outer_tables(&engine, &mut session).await;
    assert_hash_outer_join(
        &engine,
        &mut session,
        "SELECT key_value, l.left_value, r.right_value FROM hash_outer_left AS l FULL JOIN hash_outer_right AS r USING (key_value) ORDER BY key_value, l.left_value, r.right_value",
        vec![
            outer_join_row(Value::BigInt(1), Value::String("left-one".into()), Value::String("right-one".into())),
            outer_join_row(Value::BigInt(1), Value::String("left-one".into()), Value::String("right-one-duplicate".into())),
            outer_join_row(Value::BigInt(1), Value::String("left-one-duplicate".into()), Value::String("right-one".into())),
            outer_join_row(Value::BigInt(1), Value::String("left-one-duplicate".into()), Value::String("right-one-duplicate".into())),
            outer_join_row(Value::BigInt(2), Value::String("left-two".into()), Value::Null),
            outer_join_row(Value::BigInt(3), Value::Null, Value::String("right-three".into())),
            outer_join_row(Value::Null, Value::String("left-null".into()), Value::Null),
            outer_join_row(Value::Null, Value::Null, Value::String("right-null".into())),
        ],
        "FULL hash join should preserve both unmatched sides",
    )
    .await;
}

async fn setup_non_hash_join_tables(engine: &Engine, session: &mut Session) {
    for statement in [
        "CREATE TABLE fallback_decimal_left (key_value DECIMAL(8, 2), payload TEXT)",
        "CREATE TABLE fallback_decimal_right (key_value DECIMAL(8, 3), payload TEXT)",
        "INSERT INTO fallback_decimal_left VALUES (1.00, 'decimal-left')",
        "INSERT INTO fallback_decimal_right VALUES (1.000, 'decimal-right')",
        "CREATE TABLE fallback_real_left (key_value REAL, payload TEXT)",
        "CREATE TABLE fallback_real_right (key_value REAL, payload TEXT)",
        "INSERT INTO fallback_real_left VALUES (CAST('-0.0' AS REAL), 'real-left')",
        "INSERT INTO fallback_real_right VALUES (CAST('0.0' AS REAL), 'real-right')",
        "CREATE TABLE fallback_double_left (key_value DOUBLE PRECISION, payload TEXT)",
        "CREATE TABLE fallback_double_right (key_value DOUBLE PRECISION, payload TEXT)",
        "INSERT INTO fallback_double_left VALUES (CAST('-0.0' AS DOUBLE PRECISION), 'double-left')",
        "INSERT INTO fallback_double_right VALUES (CAST('0.0' AS DOUBLE PRECISION), 'double-right')",
        "CREATE TABLE fallback_json_left (key_value JSON, payload TEXT)",
        "CREATE TABLE fallback_json_right (key_value JSON, payload TEXT)",
        r#"INSERT INTO fallback_json_left VALUES (CAST('{"a": 1, "b": [2, 3]}' AS JSON), 'json-left')"#,
        r#"INSERT INTO fallback_json_right VALUES (CAST('{"b": [2, 3], "a": 1}' AS JSON), 'json-right')"#,
    ] {
        execute(engine, session, statement)
            .await
            .unwrap_or_else(|error| panic!("{statement} failed: {error}"));
    }
}

async fn assert_non_hash_join_semantics(engine: &Engine, session: &mut Session) {
    for (using_sql, on_sql, description) in [
        (
            "SELECT l.payload, r.payload FROM fallback_decimal_left AS l INNER JOIN fallback_decimal_right AS r USING (key_value)",
            "SELECT l.payload, r.payload FROM fallback_decimal_left AS l INNER JOIN fallback_decimal_right AS r ON l.key_value = r.key_value",
            "DECIMAL",
        ),
        (
            "SELECT l.payload, r.payload FROM fallback_real_left AS l INNER JOIN fallback_real_right AS r USING (key_value)",
            "SELECT l.payload, r.payload FROM fallback_real_left AS l INNER JOIN fallback_real_right AS r ON l.key_value = r.key_value",
            "REAL",
        ),
        (
            "SELECT l.payload, r.payload FROM fallback_double_left AS l INNER JOIN fallback_double_right AS r USING (key_value)",
            "SELECT l.payload, r.payload FROM fallback_double_left AS l INNER JOIN fallback_double_right AS r ON l.key_value = r.key_value",
            "DOUBLE",
        ),
        (
            "SELECT l.payload, r.payload FROM fallback_json_left AS l INNER JOIN fallback_json_right AS r USING (key_value)",
            "SELECT l.payload, r.payload FROM fallback_json_left AS l INNER JOIN fallback_json_right AS r ON l.key_value = r.key_value",
            "JSON",
        ),
    ] {
        let using_rows = query_rows(
            execute(engine, session, using_sql)
                .await
                .unwrap_or_else(|error| panic!("{description} USING join should succeed: {error}")),
        );
        let nested_rows = query_rows(
            execute(engine, session, on_sql)
                .await
                .unwrap_or_else(|error| panic!("{description} ON join should succeed: {error}")),
        );
        assert_eq!(
            using_rows, nested_rows,
            "{description} join semantics differ"
        );
        assert_eq!(using_rows.len(), 1, "{description} key should match");
    }
}

#[tokio::test]
async fn non_hash_join_key_types_preserve_nested_join_value_semantics() {
    let engine = new_engine();
    let mut session = open_session(&engine, 1, "NEWERDB").await;
    setup_non_hash_join_tables(&engine, &mut session).await;
    assert_non_hash_join_semantics(&engine, &mut session).await;
}

#[tokio::test]
async fn grouped_aggregates_and_having_filter_groups() {
    let engine = new_engine();
    let mut session = open_session(&engine, 1, "NEWERDB").await;

    execute(
        &engine,
        &mut session,
        "CREATE TABLE grouped_sales (id BIGINT PRIMARY KEY, category TEXT, amount BIGINT)",
    )
    .await
    .expect("sales table should succeed");
    execute(
        &engine,
        &mut session,
        "INSERT INTO grouped_sales VALUES (1, 'A', 10), (2, 'A', 20), (3, 'B', 5)",
    )
    .await
    .expect("sales should insert");

    let rows = query_rows(
        execute(
            &engine,
            &mut session,
            "SELECT category, COUNT(*) AS cnt, SUM(amount) AS total, AVG(amount) AS mean FROM grouped_sales GROUP BY category HAVING SUM(amount) >= 20 ORDER BY category",
        )
        .await
        .expect("GROUP BY aggregates and HAVING should succeed"),
    );
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0][0], Value::String("A".into()));
    assert_eq!(rows[0][1], Value::BigInt(2));
    assert_eq!(rows[0][2], Value::BigInt(30));
    assert!(matches!(&rows[0][3], Value::Decimal(value) if value.to_string() == "15"));
}

#[tokio::test]
#[allow(clippy::too_many_lines)]
async fn grouped_windows_use_group_aggregates_and_hidden_group_keys() {
    let engine = new_engine();
    let mut session = open_session(&engine, 1, "NEWERDB").await;

    execute(
        &engine,
        &mut session,
        "CREATE TABLE grouped_window_sales (id BIGINT PRIMARY KEY, region TEXT, segment BIGINT, category TEXT, amount BIGINT)",
    )
    .await
    .expect("grouped window table should succeed");
    execute(
        &engine,
        &mut session,
        "INSERT INTO grouped_window_sales VALUES (1, 'EAST', 2, 'A', 10), (2, 'EAST', 2, 'A', 20), (3, 'EAST', 1, 'B', 5), (4, 'WEST', 3, 'C', 8), (5, 'WEST', 1, 'D', 5), (6, 'WEST', 3, 'C', 2)",
    )
    .await
    .expect("grouped window rows should insert");

    assert_eq!(
        query_rows(
            execute(
                &engine,
                &mut session,
                "SELECT category, SUM(amount) AS total, ROW_NUMBER() OVER (ORDER BY SUM(amount) DESC, category) AS rn, RANK() OVER (ORDER BY SUM(amount) DESC) AS rnk FROM grouped_window_sales GROUP BY category ORDER BY category",
            )
            .await
            .expect("grouped ranking windows should order by aggregate values"),
        ),
        vec![
            vec![
                Value::String("A".into()),
                Value::BigInt(30),
                Value::BigInt(1),
                Value::BigInt(1),
            ],
            vec![
                Value::String("B".into()),
                Value::BigInt(5),
                Value::BigInt(3),
                Value::BigInt(3),
            ],
            vec![
                Value::String("C".into()),
                Value::BigInt(10),
                Value::BigInt(2),
                Value::BigInt(2),
            ],
            vec![
                Value::String("D".into()),
                Value::BigInt(5),
                Value::BigInt(4),
                Value::BigInt(3),
            ],
        ]
    );

    assert_eq!(
        query_rows(
            execute(
                &engine,
                &mut session,
                "SELECT category, COUNT(*) AS group_count, ROW_NUMBER() OVER (PARTITION BY region ORDER BY segment) AS rn, RANK() OVER (PARTITION BY region ORDER BY segment) AS rnk FROM grouped_window_sales GROUP BY region, segment, category ORDER BY category",
            )
            .await
            .expect("grouped windows should use group keys hidden from projection"),
        ),
        vec![
            vec![
                Value::String("A".into()),
                Value::BigInt(2),
                Value::BigInt(2),
                Value::BigInt(2),
            ],
            vec![
                Value::String("B".into()),
                Value::BigInt(1),
                Value::BigInt(1),
                Value::BigInt(1),
            ],
            vec![
                Value::String("C".into()),
                Value::BigInt(2),
                Value::BigInt(2),
                Value::BigInt(2),
            ],
            vec![
                Value::String("D".into()),
                Value::BigInt(1),
                Value::BigInt(1),
                Value::BigInt(1),
            ],
        ]
    );

    assert_eq!(
        query_rows(
            execute(
                &engine,
                &mut session,
                "SELECT category, COUNT(*) AS group_count, SUM(COUNT(*)) OVER () AS total_count FROM grouped_window_sales GROUP BY category ORDER BY category",
            )
            .await
            .expect("window aggregate should consume the grouped COUNT"),
        ),
        vec![
            vec![Value::String("A".into()), Value::BigInt(2), Value::BigInt(6)],
            vec![Value::String("B".into()), Value::BigInt(1), Value::BigInt(6)],
            vec![Value::String("C".into()), Value::BigInt(2), Value::BigInt(6)],
            vec![Value::String("D".into()), Value::BigInt(1), Value::BigInt(6)],
        ]
    );

    assert_eq!(
        query_rows(
            execute(
                &engine,
                &mut session,
                "SELECT id, ROW_NUMBER() OVER (PARTITION BY region ORDER BY amount DESC, id) AS rn FROM grouped_window_sales ORDER BY id",
            )
            .await
            .expect("non-grouped windows should remain available"),
        ),
        vec![
            vec![Value::BigInt(1), Value::BigInt(2)],
            vec![Value::BigInt(2), Value::BigInt(1)],
            vec![Value::BigInt(3), Value::BigInt(3)],
            vec![Value::BigInt(4), Value::BigInt(1)],
            vec![Value::BigInt(5), Value::BigInt(2)],
            vec![Value::BigInt(6), Value::BigInt(3)],
        ]
    );
}

#[tokio::test]
async fn set_operations_preserve_distinct_and_all_semantics() {
    let engine = new_engine();
    let mut session = open_session(&engine, 1, "NEWERDB").await;

    execute(&engine, &mut session, "CREATE TABLE set_left (id BIGINT)")
        .await
        .expect("left set table should succeed");
    execute(&engine, &mut session, "CREATE TABLE set_right (id BIGINT)")
        .await
        .expect("right set table should succeed");
    execute(
        &engine,
        &mut session,
        "INSERT INTO set_left VALUES (1), (1), (2)",
    )
    .await
    .expect("left set rows should insert");
    execute(
        &engine,
        &mut session,
        "INSERT INTO set_right VALUES (1), (3)",
    )
    .await
    .expect("right set rows should insert");

    assert_eq!(
        query_rows(
            execute(
                &engine,
                &mut session,
                "SELECT id FROM set_left UNION SELECT id FROM set_right ORDER BY id",
            )
            .await
            .expect("UNION should succeed"),
        ),
        vec![
            vec![Value::BigInt(1)],
            vec![Value::BigInt(2)],
            vec![Value::BigInt(3)],
        ]
    );
    assert_eq!(
        query_rows(
            execute(
                &engine,
                &mut session,
                "SELECT id FROM set_left UNION ALL SELECT id FROM set_right ORDER BY id",
            )
            .await
            .expect("UNION ALL should preserve duplicates"),
        ),
        vec![
            vec![Value::BigInt(1)],
            vec![Value::BigInt(1)],
            vec![Value::BigInt(1)],
            vec![Value::BigInt(2)],
            vec![Value::BigInt(3)],
        ]
    );
    assert_eq!(
        query_rows(
            execute(
                &engine,
                &mut session,
                "SELECT id FROM set_left INTERSECT SELECT id FROM set_right ORDER BY id",
            )
            .await
            .expect("INTERSECT should succeed"),
        ),
        vec![vec![Value::BigInt(1)]]
    );
    assert_eq!(
        query_rows(
            execute(
                &engine,
                &mut session,
                "SELECT id FROM set_left EXCEPT ALL SELECT id FROM set_right ORDER BY id",
            )
            .await
            .expect("EXCEPT ALL should subtract matching multiplicity"),
        ),
        vec![vec![Value::BigInt(1)], vec![Value::BigInt(2)]]
    );
}

#[tokio::test]
async fn non_correlated_subqueries_support_in_exists_and_scalar_values() {
    let engine = new_engine();
    let mut session = open_session(&engine, 1, "NEWERDB").await;

    execute(
        &engine,
        &mut session,
        "CREATE TABLE sub_customers (id BIGINT PRIMARY KEY)",
    )
    .await
    .expect("customers table should succeed");
    execute(
        &engine,
        &mut session,
        "CREATE TABLE sub_orders (id BIGINT PRIMARY KEY, customer_id BIGINT, amount BIGINT)",
    )
    .await
    .expect("orders table should succeed");
    execute(
        &engine,
        &mut session,
        "INSERT INTO sub_customers VALUES (1), (2), (3)",
    )
    .await
    .expect("customers should insert");
    execute(
        &engine,
        &mut session,
        "INSERT INTO sub_orders VALUES (10, 1, 25), (11, 2, 5)",
    )
    .await
    .expect("orders should insert");

    assert_eq!(
        query_rows(
            execute(
                &engine,
                &mut session,
                "SELECT id FROM sub_customers WHERE id IN (SELECT customer_id FROM sub_orders WHERE amount >= 10) ORDER BY id",
            )
            .await
            .expect("IN subquery should succeed"),
        ),
        vec![vec![Value::BigInt(1)]]
    );
    assert_eq!(
        query_rows(
            execute(
                &engine,
                &mut session,
                "SELECT id FROM sub_customers WHERE EXISTS (SELECT id FROM sub_orders WHERE amount >= 10) ORDER BY id",
            )
            .await
            .expect("EXISTS subquery should succeed"),
        ),
        vec![
            vec![Value::BigInt(1)],
            vec![Value::BigInt(2)],
            vec![Value::BigInt(3)],
        ]
    );
    assert_eq!(
        query_rows(
            execute(
                &engine,
                &mut session,
                "SELECT id, (SELECT MAX(amount) FROM sub_orders) AS max_amount FROM sub_customers ORDER BY id",
            )
            .await
            .expect("scalar subquery should succeed"),
        ),
        vec![
            vec![Value::BigInt(1), Value::BigInt(25)],
            vec![Value::BigInt(2), Value::BigInt(25)],
            vec![Value::BigInt(3), Value::BigInt(25)],
        ]
    );
}

#[tokio::test]
async fn update_from_uses_source_aliases_and_rejects_multiple_matches_atomically() {
    let engine = new_engine();
    let mut session = open_session(&engine, 1, "NEWERDB").await;

    for statement in [
        "CREATE TABLE update_from_target (id BIGINT PRIMARY KEY, note TEXT)",
        "CREATE TABLE update_from_source (target_id BIGINT, note TEXT)",
        "INSERT INTO update_from_target VALUES (1, 'old-one'), (2, 'old-two')",
        "INSERT INTO update_from_source VALUES (1, 'new-one'), (2, 'new-two-a'), (2, 'new-two-b')",
    ] {
        execute(&engine, &mut session, statement)
            .await
            .unwrap_or_else(|error| panic!("{statement} should succeed: {error}"));
    }

    assert_command(
        execute(
            &engine,
            &mut session,
            "UPDATE update_from_target AS t SET note = s.note FROM update_from_source AS s WHERE t.id = 1 AND t.id = s.target_id",
        )
        .await
        .expect("single-match UPDATE FROM should succeed"),
        "UPDATE",
        1,
    );
    assert_eq!(
        query_rows(
            execute(
                &engine,
                &mut session,
                "SELECT id, note FROM update_from_target ORDER BY id",
            )
            .await
            .expect("single-match UPDATE FROM result should be queryable"),
        ),
        vec![
            vec![Value::BigInt(1), Value::String("new-one".into())],
            vec![Value::BigInt(2), Value::String("old-two".into())],
        ]
    );

    let error = execute(
        &engine,
        &mut session,
        "UPDATE update_from_target AS t SET note = s.note FROM update_from_source AS s WHERE t.id = s.target_id",
    )
    .await
    .expect_err("multiple source rows for one target should fail");
    assert_sqlstate(&error, "21000");
    assert_eq!(
        query_rows(
            execute(
                &engine,
                &mut session,
                "SELECT id, note FROM update_from_target ORDER BY id",
            )
            .await
            .expect("failed UPDATE FROM should not leave partial changes"),
        ),
        vec![
            vec![Value::BigInt(1), Value::String("new-one".into())],
            vec![Value::BigInt(2), Value::String("old-two".into())],
        ]
    );
}

#[tokio::test]
async fn delete_using_deletes_each_target_once_for_duplicate_source_matches() {
    let engine = new_engine();
    let mut session = open_session(&engine, 1, "NEWERDB").await;

    for statement in [
        "CREATE TABLE delete_using_target (id BIGINT PRIMARY KEY, note TEXT)",
        "CREATE TABLE delete_using_source (target_id BIGINT, marker TEXT)",
        "INSERT INTO delete_using_target VALUES (1, 'one'), (2, 'two'), (3, 'three')",
        "INSERT INTO delete_using_source VALUES (1, 'first'), (1, 'duplicate'), (3, 'third')",
    ] {
        execute(&engine, &mut session, statement)
            .await
            .unwrap_or_else(|error| panic!("{statement} should succeed: {error}"));
    }

    assert_command(
        execute(
            &engine,
            &mut session,
            "DELETE FROM delete_using_target AS t USING delete_using_source AS s WHERE t.id = s.target_id",
        )
        .await
        .expect("DELETE USING should succeed for arbitrary source matches"),
        "DELETE",
        2,
    );
    assert_eq!(
        query_rows(
            execute(
                &engine,
                &mut session,
                "SELECT id, note FROM delete_using_target ORDER BY id",
            )
            .await
            .expect("DELETE USING result should be queryable"),
        ),
        vec![vec![Value::BigInt(2), Value::String("two".into())]]
    );
}

#[tokio::test]
async fn correlated_subqueries_reference_the_current_outer_row() {
    let engine = new_engine();
    let mut session = open_session(&engine, 1, "NEWERDB").await;

    for statement in [
        "CREATE TABLE correlated_customers (id BIGINT PRIMARY KEY)",
        "CREATE TABLE correlated_orders (id BIGINT PRIMARY KEY, customer_id BIGINT, amount BIGINT)",
        "INSERT INTO correlated_customers VALUES (1), (2), (3)",
        "INSERT INTO correlated_orders VALUES (10, 1, 25), (11, 1, 5), (12, 2, 8)",
    ] {
        execute(&engine, &mut session, statement)
            .await
            .unwrap_or_else(|error| panic!("{statement} should succeed: {error}"));
    }

    assert_eq!(
        query_rows(
            execute(
                &engine,
                &mut session,
                "SELECT c.id FROM correlated_customers AS c WHERE EXISTS (SELECT 1 FROM correlated_orders AS o WHERE o.customer_id = c.id AND o.amount >= 10) ORDER BY c.id",
            )
            .await
            .expect("correlated EXISTS should succeed"),
        ),
        vec![vec![Value::BigInt(1)]]
    );
    assert_eq!(
        query_rows(
            execute(
                &engine,
                &mut session,
                "SELECT c.id FROM correlated_customers AS c WHERE c.id IN (SELECT o.customer_id FROM correlated_orders AS o WHERE o.customer_id = c.id AND o.amount >= 8) ORDER BY c.id",
            )
            .await
            .expect("correlated IN should succeed"),
        ),
        vec![vec![Value::BigInt(1)], vec![Value::BigInt(2)]]
    );
    assert_eq!(
        query_rows(
            execute(
                &engine,
                &mut session,
                "SELECT c.id, (SELECT MAX(o.amount) FROM correlated_orders AS o WHERE o.customer_id = c.id) AS max_amount FROM correlated_customers AS c ORDER BY c.id",
            )
            .await
            .expect("correlated scalar subquery should succeed"),
        ),
        vec![
            vec![Value::BigInt(1), Value::BigInt(25)],
            vec![Value::BigInt(2), Value::BigInt(8)],
            vec![Value::BigInt(3), Value::Null],
        ]
    );
    assert_eq!(
        query_rows(
            execute(
                &engine,
                &mut session,
                "SELECT c.id, (SELECT id FROM correlated_orders WHERE customer_id = c.id ORDER BY id LIMIT 1) AS inner_id, (SELECT c.id FROM correlated_orders WHERE customer_id = c.id ORDER BY id LIMIT 1) AS outer_id FROM correlated_customers AS c ORDER BY c.id",
            )
            .await
            .expect("correlated subqueries should let inner unqualified columns shadow outer ones"),
        ),
        vec![
            vec![Value::BigInt(1), Value::BigInt(10), Value::BigInt(1)],
            vec![Value::BigInt(2), Value::BigInt(12), Value::BigInt(2)],
            vec![Value::BigInt(3), Value::Null, Value::Null],
        ]
    );
}

#[tokio::test]
async fn lateral_joins_evaluate_per_left_row_and_reject_right_and_full() {
    let engine = new_engine();
    let mut session = open_session(&engine, 1, "NEWERDB").await;

    for statement in [
        "CREATE TABLE lateral_left_rows (id BIGINT PRIMARY KEY, base BIGINT)",
        "CREATE TABLE lateral_right_rows (id BIGINT, delta BIGINT)",
        "INSERT INTO lateral_left_rows VALUES (1, 10), (2, 20)",
        "INSERT INTO lateral_right_rows VALUES (1, 3), (1, 4), (2, 5)",
    ] {
        execute(&engine, &mut session, statement)
            .await
            .unwrap_or_else(|error| panic!("{statement} should succeed: {error}"));
    }

    let expected_cross = vec![
        vec![Value::BigInt(1), Value::BigInt(13)],
        vec![Value::BigInt(1), Value::BigInt(14)],
        vec![Value::BigInt(2), Value::BigInt(25)],
    ];
    for (join, description) in [
        ("CROSS JOIN", "CROSS LATERAL"),
        ("INNER JOIN", "INNER LATERAL"),
    ] {
        let constraint = if join == "CROSS JOIN" { "" } else { " ON TRUE" };
        assert_eq!(
            query_rows(
                execute(
                    &engine,
                    &mut session,
                    &format!(
                        "SELECT l.id, x.value FROM lateral_left_rows AS l {join} LATERAL (SELECT r.delta + l.base AS value FROM lateral_right_rows AS r WHERE r.id = l.id ORDER BY r.delta) x{constraint} ORDER BY l.id, x.value"
                    ),
                )
                .await
                .unwrap_or_else(|error| panic!("{description} should succeed: {error}")),
            ),
            expected_cross,
            "{description} should evaluate the subquery for each left row",
        );
    }

    assert_eq!(
        query_rows(
            execute(
                &engine,
                &mut session,
                "SELECT l.id, x.value FROM lateral_left_rows AS l LEFT JOIN LATERAL (SELECT r.delta + l.base AS value FROM lateral_right_rows AS r WHERE r.id = l.id AND r.delta = 5) x ON TRUE ORDER BY l.id",
            )
            .await
            .expect("LEFT LATERAL should preserve an unmatched left row"),
        ),
        vec![
            vec![Value::BigInt(1), Value::Null],
            vec![Value::BigInt(2), Value::BigInt(25)],
        ]
    );

    for join in ["RIGHT JOIN", "FULL JOIN"] {
        let error = execute(
            &engine,
            &mut session,
            &format!(
                "SELECT l.id, x.value FROM lateral_left_rows AS l {join} LATERAL (SELECT r.delta AS value FROM lateral_right_rows AS r WHERE r.id = l.id) x ON TRUE"
            ),
        )
        .await
        .expect_err("RIGHT/FULL JOIN LATERAL should be unsupported");
        assert_sqlstate(&error, "0A000");
    }
}

#[tokio::test]
async fn insert_select_copies_rows_and_returns_them() {
    let engine = new_engine();
    let mut session = open_session(&engine, 1, "NEWERDB").await;

    execute(
        &engine,
        &mut session,
        "CREATE TABLE select_source (id BIGINT PRIMARY KEY, label TEXT)",
    )
    .await
    .expect("source table should succeed");
    execute(
        &engine,
        &mut session,
        "CREATE TABLE select_target (id BIGINT PRIMARY KEY, label TEXT)",
    )
    .await
    .expect("target table should succeed");
    execute(
        &engine,
        &mut session,
        "INSERT INTO select_source VALUES (1, 'skip'), (2, 'copy'), (3, 'copy-too')",
    )
    .await
    .expect("source rows should insert");

    assert_eq!(
        query_rows(
            execute(
                &engine,
                &mut session,
                "INSERT INTO select_target (id, label) SELECT id, label FROM select_source WHERE id >= 2 ORDER BY id RETURNING id, label",
            )
            .await
            .expect("INSERT SELECT RETURNING should succeed"),
        ),
        vec![
            vec![Value::BigInt(2), Value::String("copy".into())],
            vec![Value::BigInt(3), Value::String("copy-too".into())],
        ]
    );
}

#[tokio::test]
async fn multi_column_order_by_honors_explicit_nulls_order() {
    let engine = new_engine();
    let mut session = open_session(&engine, 1, "NEWERDB").await;

    execute(
        &engine,
        &mut session,
        "CREATE TABLE sort_values (id BIGINT PRIMARY KEY, group_id BIGINT, label TEXT)",
    )
    .await
    .expect("sort table should succeed");
    execute(
        &engine,
        &mut session,
        "INSERT INTO sort_values VALUES (1, 1, NULL), (2, 1, 'z'), (3, 1, 'a'), (4, NULL, 'm'), (5, 2, NULL)",
    )
    .await
    .expect("sort rows should insert");

    assert_eq!(
        query_rows(
            execute(
                &engine,
                &mut session,
                "SELECT id, group_id, label FROM sort_values ORDER BY group_id ASC NULLS LAST, label ASC NULLS FIRST",
            )
            .await
            .expect("multi-column ORDER BY should honor NULLS clauses"),
        ),
        vec![
            vec![Value::BigInt(1), Value::BigInt(1), Value::Null],
            vec![Value::BigInt(3), Value::BigInt(1), Value::String("a".into())],
            vec![Value::BigInt(2), Value::BigInt(1), Value::String("z".into())],
            vec![Value::BigInt(5), Value::BigInt(2), Value::Null],
            vec![Value::BigInt(4), Value::Null, Value::String("m".into())],
        ]
    );
}

#[tokio::test]
async fn foreign_keys_reject_invalid_referenced_rows() {
    let engine = new_engine();
    let mut setup = open_session(&engine, 1, "NEWERDB").await;

    execute(
        &engine,
        &mut setup,
        "CREATE TABLE fk_parents (id BIGINT PRIMARY KEY, code TEXT UNIQUE)",
    )
    .await
    .expect("parent table should succeed");
    execute(
        &engine,
        &mut setup,
        "CREATE TABLE fk_children (id BIGINT PRIMARY KEY, parent_id BIGINT REFERENCES fk_parents(id))",
    )
    .await
    .expect("child table should succeed");
    execute(
        &engine,
        &mut setup,
        "INSERT INTO fk_parents VALUES (1, 'one')",
    )
    .await
    .expect("initial parent should insert");

    let error = execute(
        &engine,
        &mut setup,
        "INSERT INTO fk_children VALUES (10, 999)",
    )
    .await
    .expect_err("missing parent should fail immediately");
    assert_sqlstate(&error, "23503");
    execute(
        &engine,
        &mut setup,
        "INSERT INTO fk_children VALUES (11, 1)",
    )
    .await
    .expect("existing parent should allow child insert");

    let error = execute(&engine, &mut setup, "DELETE FROM fk_parents WHERE id = 1")
        .await
        .expect_err("referenced parent delete should fail");
    assert_sqlstate(&error, "23503");
    let error = execute(
        &engine,
        &mut setup,
        "UPDATE fk_parents SET id = 2 WHERE id = 1",
    )
    .await
    .expect_err("referenced parent key update should fail");
    assert_sqlstate(&error, "23503");
}

#[tokio::test]
#[allow(clippy::too_many_lines)]
async fn foreign_key_referential_actions_cover_cascade_set_null_update_and_restrict() {
    let engine = new_engine();
    let mut session = open_session(&engine, 1, "NEWERDB").await;

    for statement in [
        "CREATE TABLE fk_action_delete_parents (id BIGINT PRIMARY KEY)",
        "CREATE TABLE fk_action_delete_children (id BIGINT PRIMARY KEY, parent_id BIGINT, FOREIGN KEY (parent_id) REFERENCES fk_action_delete_parents(id) ON DELETE CASCADE)",
        "INSERT INTO fk_action_delete_parents VALUES (1), (2)",
        "INSERT INTO fk_action_delete_children VALUES (10, 1), (11, 1), (12, 2)",
        "CREATE TABLE fk_action_null_parents (id BIGINT PRIMARY KEY)",
        "CREATE TABLE fk_action_null_children (id BIGINT PRIMARY KEY, parent_id BIGINT, FOREIGN KEY (parent_id) REFERENCES fk_action_null_parents(id) ON DELETE SET NULL)",
        "INSERT INTO fk_action_null_parents VALUES (1), (2)",
        "INSERT INTO fk_action_null_children VALUES (20, 1), (21, 2)",
        "CREATE TABLE fk_action_update_parents (id BIGINT PRIMARY KEY)",
        "CREATE TABLE fk_action_update_children (id BIGINT PRIMARY KEY, parent_id BIGINT, FOREIGN KEY (parent_id) REFERENCES fk_action_update_parents(id) ON UPDATE CASCADE)",
        "INSERT INTO fk_action_update_parents VALUES (1)",
        "INSERT INTO fk_action_update_children VALUES (30, 1)",
        "CREATE TABLE fk_action_restrict_parents (id BIGINT PRIMARY KEY)",
        "CREATE TABLE fk_action_restrict_children (id BIGINT PRIMARY KEY, parent_id BIGINT, FOREIGN KEY (parent_id) REFERENCES fk_action_restrict_parents(id) ON DELETE RESTRICT ON UPDATE RESTRICT)",
        "INSERT INTO fk_action_restrict_parents VALUES (1)",
        "INSERT INTO fk_action_restrict_children VALUES (40, 1)",
    ] {
        execute(&engine, &mut session, statement)
            .await
            .unwrap_or_else(|error| panic!("{statement} should succeed: {error}"));
    }

    assert_command(
        execute(
            &engine,
            &mut session,
            "DELETE FROM fk_action_delete_parents WHERE id = 1",
        )
        .await
        .expect("ON DELETE CASCADE should remove matching children"),
        "DELETE",
        1,
    );
    assert_eq!(
        query_rows(
            execute(
                &engine,
                &mut session,
                "SELECT id, parent_id FROM fk_action_delete_children ORDER BY id",
            )
            .await
            .expect("cascade child rows should be queryable"),
        ),
        vec![vec![Value::BigInt(12), Value::BigInt(2)]]
    );

    execute(
        &engine,
        &mut session,
        "DELETE FROM fk_action_null_parents WHERE id = 1",
    )
    .await
    .expect("ON DELETE SET NULL should preserve matching children");
    assert_eq!(
        query_rows(
            execute(
                &engine,
                &mut session,
                "SELECT id, parent_id FROM fk_action_null_children ORDER BY id",
            )
            .await
            .expect("SET NULL child rows should be queryable"),
        ),
        vec![
            vec![Value::BigInt(20), Value::Null],
            vec![Value::BigInt(21), Value::BigInt(2)],
        ]
    );

    execute(
        &engine,
        &mut session,
        "UPDATE fk_action_update_parents SET id = 2 WHERE id = 1",
    )
    .await
    .expect("ON UPDATE CASCADE should rewrite matching children");
    assert_eq!(
        query_rows(
            execute(
                &engine,
                &mut session,
                "SELECT id, parent_id FROM fk_action_update_children",
            )
            .await
            .expect("updated child row should be queryable"),
        ),
        vec![vec![Value::BigInt(30), Value::BigInt(2)]]
    );

    for statement in [
        "DELETE FROM fk_action_restrict_parents WHERE id = 1",
        "UPDATE fk_action_restrict_parents SET id = 2 WHERE id = 1",
    ] {
        let error = execute(&engine, &mut session, statement)
            .await
            .expect_err("RESTRICT should reject a referenced parent change");
        assert_sqlstate(&error, "23503");
    }
    assert_eq!(
        query_rows(
            execute(
                &engine,
                &mut session,
                "SELECT id, parent_id FROM fk_action_restrict_children",
            )
            .await
            .expect("RESTRICT child row should remain intact"),
        ),
        vec![vec![Value::BigInt(40), Value::BigInt(1)]]
    );
}

#[tokio::test]
async fn self_referential_delete_cascade_removes_the_entire_hierarchy() {
    let engine = new_engine();
    let mut session = open_session(&engine, 1, "NEWERDB").await;

    execute(
        &engine,
        &mut session,
        "CREATE TABLE fk_self_nodes (id BIGINT PRIMARY KEY, parent_id BIGINT, label TEXT, FOREIGN KEY (parent_id) REFERENCES fk_self_nodes(id) ON DELETE CASCADE)",
    )
    .await
    .expect("self-referential cascade table should succeed");
    execute(
        &engine,
        &mut session,
        "INSERT INTO fk_self_nodes VALUES (1, NULL, 'root'), (2, 1, 'child'), (3, 2, 'grandchild'), (4, 1, 'sibling')",
    )
    .await
    .expect("self-referential hierarchy should insert");

    assert_command(
        execute(
            &engine,
            &mut session,
            "DELETE FROM fk_self_nodes WHERE id = 1",
        )
        .await
        .expect("self-referential ON DELETE CASCADE should recurse"),
        "DELETE",
        1,
    );
    assert_eq!(
        query_rows(
            execute(&engine, &mut session, "SELECT id FROM fk_self_nodes")
                .await
                .expect("self-referential cascade result should be queryable"),
        ),
        Vec::<Row>::new()
    );

    for statement in [
        "CREATE TABLE fk_self_same_cascade (id BIGINT PRIMARY KEY, parent_id BIGINT, FOREIGN KEY (parent_id) REFERENCES fk_self_same_cascade(id) ON DELETE CASCADE)",
        "INSERT INTO fk_self_same_cascade VALUES (1, 1)",
        "CREATE TABLE fk_self_same_restrict (id BIGINT PRIMARY KEY, parent_id BIGINT, FOREIGN KEY (parent_id) REFERENCES fk_self_same_restrict(id) ON DELETE RESTRICT)",
        "INSERT INTO fk_self_same_restrict VALUES (1, 1)",
    ] {
        execute(&engine, &mut session, statement)
            .await
            .unwrap_or_else(|error| panic!("{statement} should succeed: {error}"));
    }
    assert_command(
        execute(
            &engine,
            &mut session,
            "DELETE FROM fk_self_same_cascade WHERE id = 1",
        )
        .await
        .expect("self-referential CASCADE should delete a same-row reference"),
        "DELETE",
        1,
    );
    assert_eq!(
        query_rows(
            execute(&engine, &mut session, "SELECT id FROM fk_self_same_cascade")
                .await
                .expect("same-row CASCADE result should be queryable"),
        ),
        Vec::<Row>::new()
    );
    let error = execute(
        &engine,
        &mut session,
        "DELETE FROM fk_self_same_restrict WHERE id = 1",
    )
    .await
    .expect_err("self-referential RESTRICT should reject a same-row reference");
    assert_sqlstate(&error, "23503");
    assert_eq!(
        query_rows(
            execute(
                &engine,
                &mut session,
                "SELECT id, parent_id FROM fk_self_same_restrict"
            )
            .await
            .expect("same-row RESTRICT result should be queryable"),
        ),
        vec![vec![Value::BigInt(1), Value::BigInt(1)]]
    );
}

#[tokio::test]
async fn set_null_on_not_null_foreign_key_fails_without_partial_delete() {
    let engine = new_engine();
    let mut session = open_session(&engine, 1, "NEWERDB").await;

    for statement in [
        "CREATE TABLE fk_set_null_required_parents (id BIGINT PRIMARY KEY)",
        "CREATE TABLE fk_set_null_required_children (id BIGINT PRIMARY KEY, parent_id BIGINT NOT NULL, FOREIGN KEY (parent_id) REFERENCES fk_set_null_required_parents(id) ON DELETE SET NULL)",
        "INSERT INTO fk_set_null_required_parents VALUES (1)",
        "INSERT INTO fk_set_null_required_children VALUES (50, 1)",
    ] {
        execute(&engine, &mut session, statement)
            .await
            .unwrap_or_else(|error| panic!("{statement} should succeed: {error}"));
    }

    let error = execute(
        &engine,
        &mut session,
        "DELETE FROM fk_set_null_required_parents WHERE id = 1",
    )
    .await
    .expect_err("SET NULL must reject a NOT NULL child column");
    assert_sqlstate(&error, "23502");
    assert_eq!(
        query_rows(
            execute(
                &engine,
                &mut session,
                "SELECT id FROM fk_set_null_required_parents",
            )
            .await
            .expect("failed SET NULL delete should preserve the parent"),
        ),
        vec![vec![Value::BigInt(1)]]
    );
    assert_eq!(
        query_rows(
            execute(
                &engine,
                &mut session,
                "SELECT id, parent_id FROM fk_set_null_required_children",
            )
            .await
            .expect("failed SET NULL delete should preserve the child"),
        ),
        vec![vec![Value::BigInt(50), Value::BigInt(1)]]
    );
}

#[tokio::test]
async fn foreign_keys_allow_parent_child_ordering_within_transaction() {
    let engine = new_engine();
    let mut session = open_session(&engine, 1, "NEWERDB").await;

    execute(
        &engine,
        &mut session,
        "CREATE TABLE fk_order_parents (id BIGINT PRIMARY KEY)",
    )
    .await
    .expect("parent table should succeed");
    execute(
        &engine,
        &mut session,
        "CREATE TABLE fk_order_children (id BIGINT PRIMARY KEY, parent_id BIGINT REFERENCES fk_order_parents(id))",
    )
    .await
    .expect("child table should succeed");

    execute(&engine, &mut session, "BEGIN")
        .await
        .expect("insert transaction should begin");
    execute(
        &engine,
        &mut session,
        "INSERT INTO fk_order_parents VALUES (1)",
    )
    .await
    .expect("parent should be visible to its transaction");
    execute(
        &engine,
        &mut session,
        "INSERT INTO fk_order_children VALUES (10, 1)",
    )
    .await
    .expect("child should see parent inserted in the same transaction");
    execute(&engine, &mut session, "COMMIT")
        .await
        .expect("parent then child should commit together");

    execute(&engine, &mut session, "BEGIN")
        .await
        .expect("delete transaction should begin");
    execute(
        &engine,
        &mut session,
        "DELETE FROM fk_order_children WHERE id = 10",
    )
    .await
    .expect("child should be removable first");
    execute(
        &engine,
        &mut session,
        "DELETE FROM fk_order_parents WHERE id = 1",
    )
    .await
    .expect("parent should be removable after its child");
    execute(&engine, &mut session, "COMMIT")
        .await
        .expect("child then parent should commit together");
}

#[tokio::test]
async fn foreign_keys_recheck_references_at_concurrent_parent_commit() {
    let engine = new_engine();
    let mut setup = open_session(&engine, 1, "NEWERDB").await;
    let mut parent_writer = open_session(&engine, 2, "NEWERDB").await;
    let mut child_writer = open_session(&engine, 3, "NEWERDB").await;

    execute(
        &engine,
        &mut setup,
        "CREATE TABLE fk_race_parents (id BIGINT PRIMARY KEY)",
    )
    .await
    .expect("parent table should succeed");
    execute(
        &engine,
        &mut setup,
        "CREATE TABLE fk_race_children (id BIGINT PRIMARY KEY, parent_id BIGINT REFERENCES fk_race_parents(id))",
    )
    .await
    .expect("child table should succeed");
    execute(
        &engine,
        &mut setup,
        "INSERT INTO fk_race_parents VALUES (3)",
    )
    .await
    .expect("concurrent parent should insert");

    execute(
        &engine,
        &mut parent_writer,
        "BEGIN ISOLATION LEVEL READ COMMITTED",
    )
    .await
    .expect("parent transaction should begin");
    execute(
        &engine,
        &mut child_writer,
        "BEGIN ISOLATION LEVEL READ COMMITTED",
    )
    .await
    .expect("child transaction should begin");
    execute(
        &engine,
        &mut parent_writer,
        "DELETE FROM fk_race_parents WHERE id = 3",
    )
    .await
    .expect("parent delete should pass before concurrent child commit");
    execute(
        &engine,
        &mut child_writer,
        "INSERT INTO fk_race_children VALUES (13, 3)",
    )
    .await
    .expect("child should see the parent until its delete commits");
    execute(&engine, &mut child_writer, "COMMIT")
        .await
        .expect("child should commit before parent revalidation");
    let error = execute(&engine, &mut parent_writer, "COMMIT")
        .await
        .expect_err("parent commit must revalidate the committed child reference");
    assert_sqlstate(&error, "23503");
}

#[tokio::test]
async fn ranking_offset_and_value_windows_follow_partitions() {
    let engine = new_engine();
    let mut session = open_session(&engine, 1, "NEWERDB").await;

    execute(
        &engine,
        &mut session,
        "CREATE TABLE window_events (id BIGINT PRIMARY KEY, grp TEXT, score BIGINT, label TEXT)",
    )
    .await
    .expect("window table should succeed");
    execute(
        &engine,
        &mut session,
        "INSERT INTO window_events VALUES (1, 'A', 10, 'a'), (2, 'A', 10, 'b'), (3, 'A', 20, 'c'), (4, 'B', 5, 'd'), (5, 'B', 15, 'e')",
    )
    .await
    .expect("window rows should insert");

    assert_eq!(
        query_rows(
            execute(
                &engine,
                &mut session,
                "SELECT id, ROW_NUMBER() OVER (PARTITION BY grp ORDER BY score) AS rn, RANK() OVER (PARTITION BY grp ORDER BY score) AS rnk, DENSE_RANK() OVER (PARTITION BY grp ORDER BY score) AS drnk, LAG(score, 1, 0) OVER (PARTITION BY grp ORDER BY id) AS previous_score, LEAD(score, 1, 0) OVER (PARTITION BY grp ORDER BY id) AS next_score, FIRST_VALUE(label) OVER (PARTITION BY grp ORDER BY id ROWS BETWEEN UNBOUNDED PRECEDING AND UNBOUNDED FOLLOWING) AS first_label, LAST_VALUE(label) OVER (PARTITION BY grp ORDER BY id ROWS BETWEEN UNBOUNDED PRECEDING AND UNBOUNDED FOLLOWING) AS last_label FROM window_events ORDER BY id",
            )
            .await
            .expect("ranking, offset, and value windows should succeed"),
        ),
        vec![
            vec![
                Value::BigInt(1),
                Value::BigInt(1),
                Value::BigInt(1),
                Value::BigInt(1),
                Value::BigInt(0),
                Value::BigInt(10),
                Value::String("a".into()),
                Value::String("c".into()),
            ],
            vec![
                Value::BigInt(2),
                Value::BigInt(2),
                Value::BigInt(1),
                Value::BigInt(1),
                Value::BigInt(10),
                Value::BigInt(20),
                Value::String("a".into()),
                Value::String("c".into()),
            ],
            vec![
                Value::BigInt(3),
                Value::BigInt(3),
                Value::BigInt(3),
                Value::BigInt(2),
                Value::BigInt(10),
                Value::BigInt(0),
                Value::String("a".into()),
                Value::String("c".into()),
            ],
            vec![
                Value::BigInt(4),
                Value::BigInt(1),
                Value::BigInt(1),
                Value::BigInt(1),
                Value::BigInt(0),
                Value::BigInt(15),
                Value::String("d".into()),
                Value::String("e".into()),
            ],
            vec![
                Value::BigInt(5),
                Value::BigInt(2),
                Value::BigInt(2),
                Value::BigInt(2),
                Value::BigInt(5),
                Value::BigInt(0),
                Value::String("d".into()),
                Value::String("e".into()),
            ],
        ]
    );
}

#[tokio::test]
async fn ordered_window_aggregates_honor_rows_frames() {
    let engine = new_engine();
    let mut session = open_session(&engine, 1, "NEWERDB").await;

    execute(
        &engine,
        &mut session,
        "CREATE TABLE window_totals (id BIGINT PRIMARY KEY, grp TEXT, score BIGINT)",
    )
    .await
    .expect("window aggregate table should succeed");
    execute(
        &engine,
        &mut session,
        "INSERT INTO window_totals VALUES (1, 'A', 10), (2, 'A', 10), (3, 'A', 20), (4, 'B', 5), (5, 'B', 15)",
    )
    .await
    .expect("window aggregate rows should insert");

    assert_eq!(
        query_rows(
            execute(
                &engine,
                &mut session,
                "SELECT id, SUM(score) OVER (PARTITION BY grp ORDER BY id ROWS BETWEEN UNBOUNDED PRECEDING AND CURRENT ROW) AS running_total, COUNT(*) OVER (PARTITION BY grp ORDER BY id ROWS BETWEEN UNBOUNDED PRECEDING AND CURRENT ROW) AS running_count FROM window_totals ORDER BY id",
            )
            .await
            .expect("ordered window aggregates should succeed"),
        ),
        vec![
            vec![Value::BigInt(1), Value::BigInt(10), Value::BigInt(1)],
            vec![Value::BigInt(2), Value::BigInt(20), Value::BigInt(2)],
            vec![Value::BigInt(3), Value::BigInt(40), Value::BigInt(3)],
            vec![Value::BigInt(4), Value::BigInt(5), Value::BigInt(1)],
            vec![Value::BigInt(5), Value::BigInt(20), Value::BigInt(2)],
        ]
    );
}

#[tokio::test]
async fn failed_transaction_blocks_work_until_rollback() {
    let engine = new_engine();
    let mut session = open_session(&engine, 1, "NEWERDB").await;

    execute(
        &engine,
        &mut session,
        "CREATE TABLE failed_tx (id BIGINT PRIMARY KEY, note TEXT NOT NULL)",
    )
    .await
    .expect("table creation should succeed");
    execute(&engine, &mut session, "BEGIN")
        .await
        .expect("BEGIN should succeed");
    execute(
        &engine,
        &mut session,
        "INSERT INTO failed_tx VALUES (1, 'pending')",
    )
    .await
    .expect("first insert should succeed");

    let error = execute(
        &engine,
        &mut session,
        "INSERT INTO failed_tx VALUES (1, 'duplicate')",
    )
    .await
    .expect_err("duplicate key should fail the transaction");
    assert_sqlstate(&error, "23505");
    assert_eq!(
        session.transaction_status(),
        Some(TransactionStatus::Failed)
    );

    let error = execute(&engine, &mut session, "SELECT id FROM failed_tx")
        .await
        .expect_err("failed transaction should reject subsequent work");
    assert_sqlstate(&error, "25P02");
    assert_eq!(
        session.transaction_status(),
        Some(TransactionStatus::Failed)
    );

    execute(&engine, &mut session, "ROLLBACK")
        .await
        .expect("ROLLBACK should clear failed transaction");
    assert_eq!(session.transaction_status(), None);
    assert_eq!(
        query_rows(
            execute(&engine, &mut session, "SELECT id FROM failed_tx")
                .await
                .expect("query after rollback should succeed"),
        ),
        Vec::<Row>::new()
    );
}

#[tokio::test]
async fn analyze_records_full_and_selected_column_statistics() {
    let engine = new_engine();
    let mut session = open_session(&engine, 1, "NEWERDB").await;

    execute(
        &engine,
        &mut session,
        "CREATE TABLE analyze_rows (id BIGINT PRIMARY KEY, category TEXT, marker BOOLEAN)",
    )
    .await
    .expect("ANALYZE table should succeed");
    execute(
        &engine,
        &mut session,
        "INSERT INTO analyze_rows VALUES (1, 'a', TRUE), (2, 'a', NULL), (3, NULL, FALSE)",
    )
    .await
    .expect("ANALYZE rows should insert");

    let before = engine
        .catalog_snapshot()
        .await
        .database("NEWERDB")
        .expect("database should exist")
        .schemas["PUBLIC"]
        .tables["ANALYZE_ROWS"]
        .statistics
        .clone();
    assert_eq!(before.row_count, 0);
    assert_eq!(before.analyzed_sequence, 0);

    assert_command(
        execute(&engine, &mut session, "ANALYZE TABLE analyze_rows")
            .await
            .expect("full-table ANALYZE should succeed"),
        "ANALYZE",
        1,
    );
    let analyzed = engine
        .catalog_snapshot()
        .await
        .database("NEWERDB")
        .expect("database should exist")
        .schemas["PUBLIC"]
        .tables["ANALYZE_ROWS"]
        .statistics
        .clone();
    assert_eq!(analyzed.row_count, 3);
    assert!(analyzed.analyzed_sequence > before.analyzed_sequence);
    assert_eq!(analyzed.columns["ID"].null_count, 0);
    assert_eq!(analyzed.columns["ID"].distinct_count, 3);
    assert_eq!(analyzed.columns["CATEGORY"].null_count, 1);
    assert_eq!(analyzed.columns["CATEGORY"].distinct_count, 1);
    assert_eq!(analyzed.columns["MARKER"].null_count, 1);
    assert_eq!(analyzed.columns["MARKER"].distinct_count, 2);

    execute(
        &engine,
        &mut session,
        "INSERT INTO analyze_rows VALUES (4, 'b', TRUE)",
    )
    .await
    .expect("second ANALYZE row should insert");
    assert_command(
        execute(
            &engine,
            &mut session,
            "ANALYZE TABLE analyze_rows (category)",
        )
        .await
        .expect("column ANALYZE should succeed"),
        "ANALYZE",
        1,
    );
    let selected = engine
        .catalog_snapshot()
        .await
        .database("NEWERDB")
        .expect("database should exist")
        .schemas["PUBLIC"]
        .tables["ANALYZE_ROWS"]
        .statistics
        .clone();
    assert_eq!(selected.row_count, 4);
    assert!(selected.analyzed_sequence > analyzed.analyzed_sequence);
    assert_eq!(selected.columns["CATEGORY"].null_count, 1);
    assert_eq!(selected.columns["CATEGORY"].distinct_count, 2);
    assert_eq!(selected.columns["ID"], analyzed.columns["ID"]);
    assert_eq!(selected.columns["MARKER"], analyzed.columns["MARKER"]);

    let error = execute(
        &engine,
        &mut session,
        "ANALYZE TABLE analyze_rows (missing_column)",
    )
    .await
    .expect_err("ANALYZE should reject an unknown column");
    assert_sqlstate(&error, "42703");
}

#[tokio::test]
async fn analyze_without_table_updates_every_table_in_the_database() {
    let engine = new_engine();
    let mut session = open_session(&engine, 1, "NEWERDB").await;

    execute(
        &engine,
        &mut session,
        "CREATE TABLE analyze_first (id BIGINT PRIMARY KEY, note TEXT)",
    )
    .await
    .expect("first table should succeed");
    execute(
        &engine,
        &mut session,
        "CREATE TABLE analyze_second (id BIGINT PRIMARY KEY, enabled BOOLEAN)",
    )
    .await
    .expect("second table should succeed");
    execute(
        &engine,
        &mut session,
        "INSERT INTO analyze_first VALUES (1, 'one'), (2, 'two')",
    )
    .await
    .expect("first table rows should insert");
    execute(
        &engine,
        &mut session,
        "INSERT INTO analyze_second VALUES (1, TRUE)",
    )
    .await
    .expect("second table rows should insert");

    assert_command(
        execute(&engine, &mut session, "ANALYZE")
            .await
            .expect("database-wide ANALYZE should succeed"),
        "ANALYZE",
        2,
    );
    let catalog = engine.catalog_snapshot().await;
    let public = &catalog
        .database("NEWERDB")
        .expect("database should exist")
        .schemas["PUBLIC"];
    assert_eq!(public.tables["ANALYZE_FIRST"].statistics.row_count, 2);
    assert_eq!(public.tables["ANALYZE_SECOND"].statistics.row_count, 1);
    assert!(public.tables["ANALYZE_FIRST"].statistics.analyzed_sequence > 0);
    assert_eq!(
        public.tables["ANALYZE_FIRST"].statistics.analyzed_sequence,
        public.tables["ANALYZE_SECOND"].statistics.analyzed_sequence
    );
}

#[tokio::test]
async fn explain_modes_control_execution_and_reject_nested_analyze() {
    let engine = new_engine();
    let mut session = open_session(&engine, 1, "NEWERDB").await;

    execute(
        &engine,
        &mut session,
        "CREATE TABLE explain_rows (id BIGINT PRIMARY KEY, note TEXT)",
    )
    .await
    .expect("EXPLAIN table should succeed");

    let plan = query_rows(
        execute(
            &engine,
            &mut session,
            "EXPLAIN INSERT INTO explain_rows VALUES (1, 'not-executed')",
        )
        .await
        .expect("plain EXPLAIN should succeed"),
    );
    let plan_text = match &plan[0][0] {
        Value::String(value) => value,
        other => panic!("EXPLAIN should return text, got {other:?}"),
    };
    assert!(plan_text.starts_with("LogicalPlan("));
    assert_eq!(
        query_rows(
            execute(&engine, &mut session, "SELECT id, note FROM explain_rows")
                .await
                .expect("plain EXPLAIN should not execute its INSERT"),
        ),
        Vec::<Row>::new()
    );

    let analyzed = query_rows(
        execute(
            &engine,
            &mut session,
            "EXPLAIN ANALYZE INSERT INTO explain_rows VALUES (1, 'executed')",
        )
        .await
        .expect("EXPLAIN ANALYZE should execute its INSERT"),
    );
    let analyzed_text = match &analyzed[0][0] {
        Value::String(value) => value,
        other => panic!("EXPLAIN ANALYZE should return text, got {other:?}"),
    };
    assert!(analyzed_text.contains("actual affected_rows=1"));
    assert!(analyzed_text.contains("elapsed_us="));
    assert_eq!(
        query_rows(
            execute(&engine, &mut session, "SELECT id, note FROM explain_rows")
                .await
                .expect("EXPLAIN ANALYZE INSERT should persist its row"),
        ),
        vec![vec![Value::BigInt(1), Value::String("executed".into())]]
    );

    let error = execute(&engine, &mut session, "EXPLAIN ANALYZE EXPLAIN SELECT 1")
        .await
        .expect_err("nested EXPLAIN ANALYZE should fail closed");
    assert_sqlstate(&error, "0A000");
}

#[tokio::test]
#[allow(clippy::too_many_lines)]
async fn explain_select_reports_access_path_and_external_sort_boundaries() {
    let engine = new_engine();
    let mut session = open_session(&engine, 1, "NEWERDB").await;
    execute(
        &engine,
        &mut session,
        "CREATE TABLE explain_paths (id BIGINT PRIMARY KEY, note TEXT)",
    )
    .await
    .expect("EXPLAIN path table should succeed");
    execute(
        &engine,
        &mut session,
        "CREATE INDEX explain_paths_note_idx ON explain_paths (note)",
    )
    .await
    .expect("EXPLAIN path index should succeed");

    let point_plan = extract_plan_text(
        execute(
            &engine,
            &mut session,
            "EXPLAIN SELECT id, note FROM explain_paths WHERE id = 1 ORDER BY note",
        )
        .await
        .expect("primary-key EXPLAIN should succeed"),
    );
    assert!(point_plan.starts_with("LogicalPlan("));
    assert!(point_plan.contains("PhysicalPlan(PointLookup(table=EXPLAIN_PATHS"));
    assert!(point_plan.contains("ExternalMergeSort(memory_bytes=67108864)"));

    let distinct_plan = extract_plan_text(
        execute(
            &engine,
            &mut session,
            "EXPLAIN SELECT DISTINCT note FROM explain_paths",
        )
        .await
        .expect("DISTINCT EXPLAIN should succeed"),
    );
    assert!(distinct_plan.contains("ExternalDistinct(memory_bytes=67108864)"));

    let union_all_plan = extract_plan_text(
        execute(
            &engine,
            &mut session,
            "EXPLAIN SELECT id FROM explain_paths UNION ALL SELECT id FROM explain_paths",
        )
        .await
        .expect("UNION ALL EXPLAIN should succeed"),
    );
    assert!(union_all_plan.contains("StreamingUnionAll"));

    let set_operation_plan = extract_plan_text(
        execute(
            &engine,
            &mut session,
            "EXPLAIN SELECT id FROM explain_paths UNION SELECT id FROM explain_paths",
        )
        .await
        .expect("set-operation EXPLAIN should succeed"),
    );
    assert!(set_operation_plan.contains("ExternalSetOperation(memory_bytes=67108864)"));

    let secondary_plan = extract_plan_text(
        execute(
            &engine,
            &mut session,
            "EXPLAIN SELECT id FROM explain_paths WHERE note = 'ready'",
        )
        .await
        .expect("secondary-index EXPLAIN should succeed"),
    );
    assert!(secondary_plan.contains(
        "PhysicalPlan(SecondaryIndexLookup(table=EXPLAIN_PATHS, index=EXPLAIN_PATHS_NOTE_IDX"
    ));
    assert!(secondary_plan.contains("estimated_rows=1"));
    assert!(secondary_plan.contains("estimated_cost=6"));
    assert!(secondary_plan.contains("BatchPipeline("));

    execute(
        &engine,
        &mut session,
        "INSERT INTO explain_paths VALUES (1, 'ready'), (2, 'ready'), (3, 'ready'), (4, 'ready'), (5, 'ready'), (6, 'ready'), (7, 'ready'), (8, 'ready')",
    )
    .await
    .expect("low-selectivity rows should insert");
    assert_command(
        execute(&engine, &mut session, "ANALYZE TABLE explain_paths")
            .await
            .expect("EXPLAIN path table should analyze"),
        "ANALYZE",
        1,
    );

    let analyzed_secondary_plan = extract_plan_text(
        execute(
            &engine,
            &mut session,
            "EXPLAIN SELECT id FROM explain_paths WHERE note = 'ready'",
        )
        .await
        .expect("analyzed secondary EXPLAIN should succeed"),
    );
    assert!(analyzed_secondary_plan.contains("PhysicalPlan(TableScan(tables=[EXPLAIN_PATHS:"));
    assert!(analyzed_secondary_plan.contains("estimated_rows=8"));
    assert!(analyzed_secondary_plan.contains("estimated_cost=8"));
    assert!(analyzed_secondary_plan.contains("BatchPipeline("));
    assert!(!analyzed_secondary_plan.contains("SecondaryIndexLookup("));

    let scan_plan = extract_plan_text(
        execute(
            &engine,
            &mut session,
            "EXPLAIN SELECT id FROM explain_paths",
        )
        .await
        .expect("table-scan EXPLAIN should succeed"),
    );
    assert!(scan_plan.contains("PhysicalPlan(TableScan(tables=[EXPLAIN_PATHS:"));

    for statement in [
        "CREATE TABLE explain_join_large (key_value BIGINT, large_payload TEXT)",
        "CREATE TABLE explain_join_small (key_value BIGINT, small_payload TEXT)",
        "INSERT INTO explain_join_large VALUES (1, 'large-1'), (2, 'large-2'), (3, 'large-3'), (4, 'large-4')",
        "INSERT INTO explain_join_small VALUES (1, 'small-1')",
        "ANALYZE TABLE explain_join_large",
        "ANALYZE TABLE explain_join_small",
    ] {
        execute(&engine, &mut session, statement)
            .await
            .unwrap_or_else(|error| panic!("{statement} should succeed: {error}"));
    }

    let using_join_plan = extract_plan_text(
        execute(
            &engine,
            &mut session,
            "EXPLAIN SELECT l.key_value FROM explain_join_large AS l INNER JOIN explain_join_small AS s USING (key_value)",
        )
        .await
        .expect("USING join EXPLAIN should succeed"),
    );
    assert!(using_join_plan.contains(
        "StreamingHashJoin(build=S, estimated_build_rows=1, build_memory_bytes=67108864)"
    ));
    assert!(using_join_plan.contains("BatchPipeline("));

    let natural_join_plan = extract_plan_text(
        execute(
            &engine,
            &mut session,
            "EXPLAIN SELECT l.key_value FROM explain_join_large AS l NATURAL JOIN explain_join_small AS s",
        )
        .await
        .expect("NATURAL join EXPLAIN should succeed"),
    );
    assert!(natural_join_plan.contains(
        "StreamingHashJoin(build=S, estimated_build_rows=1, build_memory_bytes=67108864)"
    ));
}

async fn setup_rbac() -> (Engine, Session) {
    let engine = admin_engine();
    let mut admin = open_named_session(&engine, 1, "NEWERDB", "admin").await;

    execute(
        &engine,
        &mut admin,
        "CREATE TABLE rbac_rows (id BIGINT PRIMARY KEY, note TEXT)",
    )
    .await
    .expect("admin should create the RBAC table");
    execute(&engine, &mut admin, "CREATE ROLE app_role")
        .await
        .expect("admin should create a role");
    execute(
        &engine,
        &mut admin,
        "CREATE USER app_user PASSWORD 'app-password-123'",
    )
    .await
    .expect("admin should create a user");
    execute(
        &engine,
        &mut admin,
        "GRANT CONNECT ON DATABASE NEWERDB TO app_role",
    )
    .await
    .expect("admin should grant CONNECT to the role");
    execute(
        &engine,
        &mut admin,
        "GRANT SELECT, INSERT, UPDATE, DELETE, REFERENCES ON TABLE rbac_rows TO app_role",
    )
    .await
    .expect("admin should grant explicit table privileges to the role");
    execute(
        &engine,
        &mut admin,
        "GRANT ALL PRIVILEGES ON TABLE rbac_rows TO app_role",
    )
    .await
    .expect("admin should grant ALL table privileges to the role");
    execute(
        &engine,
        &mut admin,
        "GRANT REFERENCES ON TABLE rbac_rows TO app_user",
    )
    .await
    .expect("admin should grant REFERENCES directly to the user");
    execute(&engine, &mut admin, "GRANT app_role TO app_user")
        .await
        .expect("admin should grant the role to the user");
    (engine, admin)
}

#[tokio::test]
async fn rbac_admin_lifecycle_hashes_passwords_and_honors_if_exists() {
    let engine = admin_engine();
    let mut admin = open_named_session(&engine, 1, "NEWERDB", "admin").await;

    assert_command(
        execute(&engine, &mut admin, "CREATE ROLE app_role")
            .await
            .expect("admin should create a role"),
        "CREATE ROLE",
        0,
    );
    assert_command(
        execute(&engine, &mut admin, "CREATE ROLE IF NOT EXISTS app_role")
            .await
            .expect("CREATE ROLE IF NOT EXISTS should be idempotent"),
        "CREATE ROLE",
        0,
    );
    execute(
        &engine,
        &mut admin,
        "CREATE USER app_user PASSWORD 'app-password-123'",
    )
    .await
    .expect("admin should create a user");
    assert_command(
        execute(
            &engine,
            &mut admin,
            "CREATE USER IF NOT EXISTS app_user PASSWORD 'ignored-password-123'",
        )
        .await
        .expect("CREATE USER IF NOT EXISTS should be idempotent"),
        "CREATE USER",
        0,
    );

    let catalog = engine.catalog_snapshot().await;
    let app_user = catalog.users.get("APP_USER").expect("user should exist");
    assert!(app_user.password_hash.starts_with("$argon2id$"));
    assert!(!app_user.password_hash.contains("app-password-123"));
    engine
        .authenticate("app_user", "app-password-123")
        .await
        .expect("stored Argon2id hash should authenticate");

    execute(&engine, &mut admin, "DROP ROLE IF EXISTS missing_role")
        .await
        .expect("DROP ROLE IF EXISTS should be idempotent");
    execute(&engine, &mut admin, "DROP USER IF EXISTS missing_user")
        .await
        .expect("DROP USER IF EXISTS should be idempotent");
    execute(&engine, &mut admin, "DROP USER app_user")
        .await
        .expect("admin should drop the user");
    execute(&engine, &mut admin, "DROP USER IF EXISTS app_user")
        .await
        .expect("dropping an absent user with IF EXISTS should succeed");
    execute(&engine, &mut admin, "DROP ROLE app_role")
        .await
        .expect("admin should drop the role");
}

#[tokio::test]
async fn rbac_table_privileges_apply_and_revoke_immediately() {
    let (engine, mut admin) = setup_rbac().await;
    let catalog = engine.catalog_snapshot().await;
    let role = catalog.roles.get("APP_ROLE").expect("role should exist");
    for privilege in [
        Privilege::Select,
        Privilege::Insert,
        Privilege::Update,
        Privilege::Delete,
        Privilege::References,
    ] {
        assert!(
            role.grants.iter().any(|grant| grant.privilege == privilege),
            "role should contain {privilege:?}"
        );
    }
    assert!(catalog.users["APP_USER"].roles.contains("APP_ROLE"));
    assert!(
        catalog.users["APP_USER"]
            .grants
            .iter()
            .any(|grant| grant.privilege == Privilege::References)
    );

    let mut app = open_named_session(&engine, 2, "NEWERDB", "app_user").await;
    assert_eq!(
        query_rows(
            execute(&engine, &mut app, "SELECT id, note FROM rbac_rows")
                .await
                .expect("role SELECT should be effective immediately")
        ),
        Vec::<Row>::new()
    );
    execute(
        &engine,
        &mut app,
        "INSERT INTO rbac_rows VALUES (1, 'before')",
    )
    .await
    .expect("role INSERT should be effective");
    execute(
        &engine,
        &mut app,
        "UPDATE rbac_rows SET note = 'after' WHERE id = 1",
    )
    .await
    .expect("role UPDATE should be effective");
    execute(&engine, &mut app, "DELETE FROM rbac_rows WHERE id = 1")
        .await
        .expect("role DELETE should be effective");

    let error = execute(
        &engine,
        &mut app,
        "CREATE TABLE app_denied (id BIGINT PRIMARY KEY)",
    )
    .await
    .expect_err("non-admin DDL should be rejected");
    assert_sqlstate(&error, "42501");
    let error = execute(
        &engine,
        &mut app,
        "GRANT SELECT ON TABLE rbac_rows TO app_user",
    )
    .await
    .expect_err("non-admin GRANT should be rejected");
    assert_sqlstate(&error, "42501");

    execute(
        &engine,
        &mut admin,
        "REVOKE SELECT ON TABLE rbac_rows FROM app_role",
    )
    .await
    .expect("admin should revoke role SELECT");
    let error = execute(&engine, &mut app, "SELECT id FROM rbac_rows")
        .await
        .expect_err("role SELECT revoke should affect an existing session");
    assert_sqlstate(&error, "42501");
    execute(
        &engine,
        &mut admin,
        "GRANT SELECT ON TABLE rbac_rows TO app_user",
    )
    .await
    .expect("admin should grant direct user SELECT");
    execute(&engine, &mut app, "SELECT id FROM rbac_rows")
        .await
        .expect("direct user SELECT should take effect immediately");
}

#[tokio::test]
async fn rbac_connect_and_drop_dependencies_are_enforced() {
    let (engine, mut admin) = setup_rbac().await;
    let _app = open_named_session(&engine, 2, "NEWERDB", "app_user").await;

    let error = execute(&engine, &mut admin, "DROP ROLE app_role")
        .await
        .expect_err("a role held by a user should not be droppable");
    assert_sqlstate(&error, "2BP01");
    execute(&engine, &mut admin, "REVOKE app_role FROM app_user")
        .await
        .expect("admin should revoke the role from the user");
    let error = engine
        .open_session(3, "NEWERDB", "app_user")
        .await
        .expect_err("CONNECT inherited from a revoked role should disappear");
    assert_sqlstate(&error, "42501");
    execute(&engine, &mut admin, "DROP ROLE app_role")
        .await
        .expect("role should be droppable after revocation");

    execute(
        &engine,
        &mut admin,
        "CREATE USER no_connect PASSWORD 'no-connect-password-123'",
    )
    .await
    .expect("admin should create an unconnected user");
    let error = engine
        .open_session(4, "NEWERDB", "no_connect")
        .await
        .expect_err("CONNECT must be explicitly authorized");
    assert_sqlstate(&error, "42501");
    execute(&engine, &mut admin, "DROP USER app_user")
        .await
        .expect("admin should drop the user");
    execute(&engine, &mut admin, "DROP USER no_connect")
        .await
        .expect("admin should drop the unconnected user");
}

#[tokio::test]
async fn information_schema_exposes_schemata_tables_and_columns() {
    let engine = new_engine();
    let mut session = open_session(&engine, 1, "NEWERDB").await;

    execute(
        &engine,
        &mut session,
        "CREATE TABLE info_table (id BIGINT NOT NULL, label TEXT, ready BOOLEAN)",
    )
    .await
    .expect("information schema table should succeed");
    execute(
        &engine,
        &mut session,
        "CREATE VIEW info_view AS SELECT id, label FROM info_table",
    )
    .await
    .expect("information schema view should succeed");

    assert_eq!(
        query_rows(
            execute(
                &engine,
                &mut session,
                "SELECT SCHEMA_NAME FROM INFORMATION_SCHEMA.SCHEMATA WHERE SCHEMA_NAME = 'PUBLIC' ORDER BY SCHEMA_NAME",
            )
            .await
                .expect("SCHEMATA should support filters and ordering"),
        ),
        vec![vec![Value::String("PUBLIC".into())]]
    );
    assert_eq!(
        query_rows(
            execute(
                &engine,
                &mut session,
                "SELECT TABLE_NAME, TABLE_TYPE FROM INFORMATION_SCHEMA.TABLES WHERE TABLE_SCHEMA = 'PUBLIC' AND TABLE_NAME IN ('INFO_TABLE', 'INFO_VIEW') ORDER BY TABLE_NAME",
            )
            .await
            .expect("TABLES should include base tables and views"),
        ),
        vec![
            vec![Value::String("INFO_TABLE".into()), Value::String("BASE TABLE".into())],
            vec![Value::String("INFO_VIEW".into()), Value::String("VIEW".into())],
        ]
    );
    assert_eq!(
        query_rows(
            execute(
                &engine,
                &mut session,
                "SELECT TABLE_NAME, COLUMN_NAME, ORDINAL_POSITION, DATA_TYPE, IS_NULLABLE FROM INFORMATION_SCHEMA.COLUMNS WHERE TABLE_SCHEMA = 'PUBLIC' AND TABLE_NAME = 'INFO_TABLE' ORDER BY ORDINAL_POSITION",
            )
            .await
            .expect("COLUMNS should expose ordinal, type, and nullability"),
        ),
        vec![
            vec![
                Value::String("INFO_TABLE".into()),
                Value::String("ID".into()),
                Value::BigInt(1),
                Value::String("BIGINT".into()),
                Value::String("NO".into()),
            ],
            vec![
                Value::String("INFO_TABLE".into()),
                Value::String("LABEL".into()),
                Value::BigInt(2),
                Value::String("TEXT".into()),
                Value::String("YES".into()),
            ],
            vec![
                Value::String("INFO_TABLE".into()),
                Value::String("READY".into()),
                Value::BigInt(3),
                Value::String("BOOLEAN".into()),
                Value::String("YES".into()),
            ],
        ]
    );

    let error = execute(
        &engine,
        &mut session,
        "SELECT * FROM INFORMATION_SCHEMA.MISSING_VIEW",
    )
    .await
    .expect_err("missing information schema view should fail");
    assert_sqlstate(&error, "42P01");
}

async fn assert_null_json_queries(engine: &Engine, session: &mut Session) {
    assert_eq!(
        query_rows(
            execute(
                engine,
                session,
                r"SELECT JSON_EXISTS(document, '$'), JSON_VALUE(document, '$'), JSON_QUERY(document, '$')
                   FROM json_documents WHERE id = 2",
            )
            .await
            .expect("NULL JSON document should produce SQL NULL"),
        ),
        vec![vec![Value::Null, Value::Null, Value::Null]]
    );
    assert_eq!(
        query_rows(
            execute(
                engine,
                session,
                "SELECT JSON_EXISTS(NULL, '$'), JSON_VALUE(NULL, '$'), JSON_QUERY(NULL, '$')",
            )
            .await
            .expect("NULL SQL/JSON arguments should produce SQL NULL"),
        ),
        vec![vec![Value::Null, Value::Null, Value::Null]]
    );
}

#[tokio::test]
async fn sql_json_functions_follow_path_and_container_semantics() {
    let engine = new_engine();
    let mut session = open_session(&engine, 1, "NEWERDB").await;

    execute(
        &engine,
        &mut session,
        "CREATE TABLE json_documents (id BIGINT PRIMARY KEY, document JSON)",
    )
    .await
    .expect("JSON table should succeed");
    execute(
        &engine,
        &mut session,
        r#"INSERT INTO json_documents VALUES (1, CAST('{"profile":{"name":"Ada"},"items":[{"price":42},{"price":7}],"a.b":{"value":"dot"},"scalar":"hello","flag":true}' AS JSON))"#,
    )
    .await
    .expect("JSON document should insert");
    execute(
        &engine,
        &mut session,
        "INSERT INTO json_documents VALUES (2, NULL)",
    )
    .await
    .expect("NULL JSON document should insert");

    let rows = query_rows(
        execute(
            &engine,
            &mut session,
            r#"SELECT
                JSON_EXISTS(document, '$'),
                JSON_VALUE(document, '$'),
                JSON_QUERY(document, '$'),
                JSON_EXISTS(document, '$.profile.name'),
                JSON_VALUE(document, '$.profile.name'),
                JSON_VALUE(document, '$.items[1].price'),
                JSON_QUERY(document, '$.items'),
                JSON_VALUE(document, '$["a.b"].value'),
                JSON_VALUE(document, '$.flag'),
                JSON_EXISTS(document, '$.missing'),
                JSON_VALUE(document, '$.missing'),
                JSON_QUERY(document, '$.scalar')
            FROM json_documents WHERE id = 1"#,
        )
        .await
        .expect("SQL/JSON paths should evaluate"),
    );
    assert_eq!(
        rows,
        vec![vec![
            Value::Boolean(true),
            Value::Null,
            Value::Json(serde_json::json!({
                "profile": { "name": "Ada" },
                "items": [{ "price": 42 }, { "price": 7 }],
                "a.b": { "value": "dot" },
                "scalar": "hello",
                "flag": true,
            })),
            Value::Boolean(true),
            Value::String("Ada".into()),
            Value::BigInt(7),
            Value::Json(serde_json::json!([{ "price": 42 }, { "price": 7 }])),
            Value::String("dot".into()),
            Value::Boolean(true),
            Value::Boolean(false),
            Value::Null,
            Value::Null,
        ]]
    );

    assert_null_json_queries(&engine, &mut session).await;

    let error = execute(
        &engine,
        &mut session,
        "SELECT JSON_EXISTS(document, 'profile.name') FROM json_documents WHERE id = 1",
    )
    .await
    .expect_err("SQL/JSON paths must start at the document root");
    assert_sqlstate(&error, "22032");
}

#[tokio::test]
async fn information_schema_builtin_views_support_table_aliases() {
    let engine = new_engine();
    let mut session = open_session(&engine, 1, "NEWERDB").await;

    execute(
        &engine,
        &mut session,
        "SELECT s.SCHEMA_NAME FROM INFORMATION_SCHEMA.SCHEMATA AS s WHERE s.SCHEMA_NAME = 'PUBLIC' ORDER BY s.SCHEMA_NAME",
    )
    .await
    .expect("qualified columns from an information schema alias should resolve");
}

#[allow(clippy::too_many_lines)]
#[tokio::test]
async fn transactional_ddl_rollback_commit_and_catalog_conflicts_are_isolated() {
    let engine = new_engine();
    let mut setup = open_session(&engine, 1, "NEWERDB").await;
    let mut writer = open_session(&engine, 2, "NEWERDB").await;
    let mut observer = open_session(&engine, 3, "NEWERDB").await;

    execute(&engine, &mut setup, "CREATE TABLE tx_ddl_audit (id BIGINT)")
        .await
        .expect("trigger audit table should succeed");

    execute(&engine, &mut writer, "BEGIN")
        .await
        .expect("transactional DDL transaction should begin");
    for statement in [
        "CREATE TABLE tx_rollback_rows (id BIGINT PRIMARY KEY, note TEXT)",
        "ALTER TABLE tx_rollback_rows ADD COLUMN extra TEXT",
        "CREATE VIEW tx_rollback_view AS SELECT id, extra FROM tx_rollback_rows",
        "CREATE TRIGGER tx_rollback_trigger AFTER INSERT ON tx_rollback_rows FOR EACH ROW BEGIN ATOMIC INSERT INTO tx_ddl_audit VALUES (NEW.id); END",
    ] {
        execute(&engine, &mut writer, statement)
            .await
            .unwrap_or_else(|error| panic!("{statement} should stage: {error}"));
    }
    let error = execute(
        &engine,
        &mut observer,
        "SELECT id, extra FROM tx_rollback_rows",
    )
    .await
    .expect_err("staged table must stay invisible to another session");
    assert_sqlstate(&error, "42P01");
    let error = execute(&engine, &mut observer, "SELECT id FROM tx_rollback_view")
        .await
        .expect_err("staged view must stay invisible to another session");
    assert_sqlstate(&error, "42P01");

    execute(&engine, &mut writer, "ROLLBACK")
        .await
        .expect("transactional DDL rollback should succeed");
    let catalog = engine.catalog_snapshot().await;
    let public = &catalog
        .database("NEWERDB")
        .expect("default database should exist")
        .schemas["PUBLIC"];
    assert!(!public.tables.contains_key("TX_ROLLBACK_ROWS"));
    assert!(!public.views.contains_key("TX_ROLLBACK_VIEW"));

    execute(&engine, &mut writer, "BEGIN")
        .await
        .expect("commit transaction should begin");
    for statement in [
        "CREATE TABLE tx_commit_rows (id BIGINT PRIMARY KEY, note TEXT)",
        "ALTER TABLE tx_commit_rows ADD COLUMN extra TEXT",
        "CREATE VIEW tx_commit_view AS SELECT id, extra FROM tx_commit_rows",
        "CREATE TRIGGER tx_commit_trigger AFTER INSERT ON tx_commit_rows FOR EACH ROW BEGIN ATOMIC INSERT INTO tx_ddl_audit VALUES (NEW.id); END",
    ] {
        execute(&engine, &mut writer, statement)
            .await
            .unwrap_or_else(|error| panic!("{statement} should stage: {error}"));
    }
    let error = execute(
        &engine,
        &mut observer,
        "SELECT id, extra FROM tx_commit_rows",
    )
    .await
    .expect_err("uncommitted table must stay invisible");
    assert_sqlstate(&error, "42P01");
    execute(&engine, &mut writer, "COMMIT")
        .await
        .expect("transactional DDL commit should succeed");
    assert_eq!(
        query_rows(
            execute(
                &engine,
                &mut observer,
                "SELECT id, extra FROM tx_commit_rows",
            )
            .await
            .expect("committed table should become visible"),
        ),
        Vec::<Row>::new()
    );
    assert_eq!(
        query_rows(
            execute(
                &engine,
                &mut observer,
                "SELECT id, extra FROM tx_commit_view"
            )
            .await
            .expect("committed view should become visible"),
        ),
        Vec::<Row>::new()
    );
    execute(
        &engine,
        &mut observer,
        "INSERT INTO tx_commit_rows (id, note) VALUES (7, 'committed')",
    )
    .await
    .expect("committed trigger target should accept a row");
    assert_eq!(
        query_rows(
            execute(&engine, &mut observer, "SELECT id FROM tx_ddl_audit")
                .await
                .expect("committed trigger should fire"),
        ),
        vec![vec![Value::BigInt(7)]]
    );

    let mut first = open_session(&engine, 4, "NEWERDB").await;
    let mut second = open_session(&engine, 5, "NEWERDB").await;
    execute(&engine, &mut first, "BEGIN")
        .await
        .expect("first catalog transaction should begin");
    execute(&engine, &mut second, "BEGIN")
        .await
        .expect("second catalog transaction should begin");
    execute(
        &engine,
        &mut first,
        "CREATE TABLE tx_catalog_first (id BIGINT PRIMARY KEY)",
    )
    .await
    .expect("first DDL should stage");
    execute(
        &engine,
        &mut second,
        "CREATE TABLE tx_catalog_second (id BIGINT PRIMARY KEY)",
    )
    .await
    .expect("second DDL should stage");
    execute(&engine, &mut first, "COMMIT")
        .await
        .expect("first catalog commit should succeed");
    let error = execute(&engine, &mut second, "COMMIT")
        .await
        .expect_err("stale catalog commit must fail with serialization failure");
    assert_sqlstate(&error, "40001");
    let catalog = engine.catalog_snapshot().await;
    let public = &catalog
        .database("NEWERDB")
        .expect("default database should exist")
        .schemas["PUBLIC"];
    assert!(public.tables.contains_key("TX_CATALOG_FIRST"));
    assert!(!public.tables.contains_key("TX_CATALOG_SECOND"));
}

#[tokio::test]
async fn transactional_ddl_and_dml_mixing_reports_active_transaction_error() {
    let engine = new_engine();
    let mut setup = open_session(&engine, 1, "NEWERDB").await;
    let mut session = open_session(&engine, 2, "NEWERDB").await;

    execute(
        &engine,
        &mut setup,
        "CREATE TABLE tx_mix_base (id BIGINT PRIMARY KEY, note TEXT)",
    )
    .await
    .expect("base table should succeed");

    execute(&engine, &mut session, "BEGIN")
        .await
        .expect("DDL-first transaction should begin");
    execute(
        &engine,
        &mut session,
        "CREATE TABLE tx_mix_ddl_first (id BIGINT PRIMARY KEY)",
    )
    .await
    .expect("DDL should stage before DML");
    let error = execute(
        &engine,
        &mut session,
        "INSERT INTO tx_mix_ddl_first VALUES (1)",
    )
    .await
    .expect_err("DML after transactional DDL must be rejected");
    assert_sqlstate(&error, "25001");
    execute(&engine, &mut session, "ROLLBACK")
        .await
        .expect("rollback should clear the failed DDL-first transaction");

    execute(&engine, &mut session, "BEGIN")
        .await
        .expect("DML-first transaction should begin");
    execute(
        &engine,
        &mut session,
        "INSERT INTO tx_mix_base VALUES (1, 'staged')",
    )
    .await
    .expect("DML should stage before DDL");
    let error = execute(
        &engine,
        &mut session,
        "CREATE TABLE tx_mix_ddl_second (id BIGINT PRIMARY KEY)",
    )
    .await
    .expect_err("DDL after data mutation must be rejected");
    assert_sqlstate(&error, "25001");
    execute(&engine, &mut session, "ROLLBACK")
        .await
        .expect("rollback should clear the failed DML-first transaction");
    assert_eq!(
        query_rows(
            execute(&engine, &mut setup, "SELECT id, note FROM tx_mix_base")
                .await
                .expect("rolled-back DML should not remain"),
        ),
        Vec::<Row>::new()
    );
}

#[allow(clippy::too_many_lines)]
#[tokio::test]
async fn rename_column_updates_constraints_indexes_and_rejects_dependencies() {
    let engine = new_engine();
    let mut session = open_session(&engine, 1, "NEWERDB").await;

    for statement in [
        "CREATE TABLE rename_sync_parent (id BIGINT PRIMARY KEY)",
        "CREATE TABLE rename_sync_child (id BIGINT PRIMARY KEY, code TEXT UNIQUE, parent_id BIGINT, state TEXT CHECK (state <> 'bad'), CONSTRAINT rename_sync_fk FOREIGN KEY (parent_id) REFERENCES rename_sync_parent(id))",
        "CREATE INDEX rename_sync_code_idx ON rename_sync_child (code)",
        "CREATE TABLE rename_sync_audit (id BIGINT)",
        "CREATE VIEW rename_sync_view AS SELECT code FROM rename_sync_child",
        "CREATE TRIGGER rename_sync_trigger AFTER INSERT ON rename_sync_child FOR EACH ROW BEGIN ATOMIC INSERT INTO rename_sync_audit VALUES (NEW.id); END",
        "INSERT INTO rename_sync_parent VALUES (1)",
    ] {
        execute(&engine, &mut session, statement)
            .await
            .unwrap_or_else(|error| panic!("{statement} should succeed: {error}"));
    }

    let error = execute(
        &engine,
        &mut session,
        "ALTER TABLE rename_sync_child RENAME COLUMN code TO display_code",
    )
    .await
    .expect_err("a dependent view or trigger must block column rename");
    assert_sqlstate(&error, "2BP01");
    execute(&engine, &mut session, "DROP TRIGGER rename_sync_trigger")
        .await
        .expect("dependent trigger should be droppable");
    let error = execute(
        &engine,
        &mut session,
        "ALTER TABLE rename_sync_child RENAME COLUMN code TO display_code",
    )
    .await
    .expect_err("a dependent view must still block column rename");
    assert_sqlstate(&error, "2BP01");
    execute(&engine, &mut session, "DROP VIEW rename_sync_view")
        .await
        .expect("dependent view should be droppable");

    for statement in [
        "ALTER TABLE rename_sync_child RENAME COLUMN id TO child_id",
        "ALTER TABLE rename_sync_child RENAME COLUMN code TO display_code",
        "ALTER TABLE rename_sync_child RENAME COLUMN parent_id TO parent_ref",
        "ALTER TABLE rename_sync_child RENAME COLUMN state TO status",
        "ALTER TABLE rename_sync_parent RENAME COLUMN id TO parent_id",
    ] {
        execute(&engine, &mut session, statement)
            .await
            .unwrap_or_else(|error| panic!("{statement} should succeed: {error}"));
    }

    let catalog = engine.catalog_snapshot().await;
    let public = &catalog
        .database("NEWERDB")
        .expect("default database should exist")
        .schemas["PUBLIC"];
    let child = &public.tables["RENAME_SYNC_CHILD"];
    assert_eq!(child.primary_key, vec!["CHILD_ID"]);
    assert!(
        child
            .unique_constraints
            .iter()
            .any(|columns| columns == &["DISPLAY_CODE"])
    );
    assert_eq!(
        child.indexes["RENAME_SYNC_CODE_IDX"].columns,
        vec!["DISPLAY_CODE"]
    );
    assert_eq!(child.foreign_keys[0].columns, vec!["PARENT_REF"]);
    assert_eq!(child.foreign_keys[0].referenced_columns, vec!["PARENT_ID"]);

    let error = execute(
        &engine,
        &mut session,
        "INSERT INTO rename_sync_child (child_id, display_code, parent_ref, status) VALUES (1, 'first', 1, 'bad')",
    )
    .await
    .expect_err("renamed CHECK expression must still reject invalid values");
    assert_sqlstate(&error, "23514");
    execute(
        &engine,
        &mut session,
        "INSERT INTO rename_sync_child (child_id, display_code, parent_ref, status) VALUES (1, 'first', 1, 'good')",
    )
    .await
    .expect("valid renamed row should insert");
    let error = execute(
        &engine,
        &mut session,
        "INSERT INTO rename_sync_child (child_id, display_code, parent_ref, status) VALUES (2, 'first', 1, 'good')",
    )
    .await
    .expect_err("renamed UNIQUE constraint must still reject duplicates");
    assert_sqlstate(&error, "23505");
    let error = execute(
        &engine,
        &mut session,
        "INSERT INTO rename_sync_child (child_id, display_code, parent_ref, status) VALUES (3, 'third', 999, 'good')",
    )
    .await
    .expect_err("renamed FK must still reject missing parents");
    assert_sqlstate(&error, "23503");
}

#[tokio::test]
async fn alter_table_adds_and_drops_named_constraints() {
    let engine = new_engine();
    let mut session = open_session(&engine, 1, "NEWERDB").await;

    for statement in [
        "CREATE TABLE alter_constraint_parent (id BIGINT PRIMARY KEY)",
        "INSERT INTO alter_constraint_parent VALUES (1)",
        "CREATE TABLE alter_constraint_child (id BIGINT PRIMARY KEY, code TEXT, parent_id BIGINT, marker BIGINT)",
        "INSERT INTO alter_constraint_child VALUES (1, 'seed', 1, 1)",
        "ALTER TABLE alter_constraint_child ADD CONSTRAINT alter_child_code_unique UNIQUE (code)",
        "ALTER TABLE alter_constraint_child ADD CONSTRAINT alter_child_marker_check CHECK (marker > 0)",
        "ALTER TABLE alter_constraint_child ADD CONSTRAINT alter_child_parent_fk FOREIGN KEY (parent_id) REFERENCES alter_constraint_parent(id)",
    ] {
        execute(&engine, &mut session, statement)
            .await
            .unwrap_or_else(|error| panic!("{statement} should succeed: {error}"));
    }

    let error = execute(
        &engine,
        &mut session,
        "INSERT INTO alter_constraint_child VALUES (2, 'seed', 1, 1)",
    )
    .await
    .expect_err("ALTER ADD UNIQUE must reject duplicates");
    assert_sqlstate(&error, "23505");
    let error = execute(
        &engine,
        &mut session,
        "INSERT INTO alter_constraint_child VALUES (2, 'second', 1, -1)",
    )
    .await
    .expect_err("ALTER ADD CHECK must reject false values");
    assert_sqlstate(&error, "23514");
    let error = execute(
        &engine,
        &mut session,
        "INSERT INTO alter_constraint_child VALUES (2, 'second', 999, 1)",
    )
    .await
    .expect_err("ALTER ADD FOREIGN KEY must reject missing parents");
    assert_sqlstate(&error, "23503");

    execute(
        &engine,
        &mut session,
        "ALTER TABLE alter_constraint_child DROP CONSTRAINT alter_child_parent_fk",
    )
    .await
    .expect("named foreign key should be droppable");
    execute(
        &engine,
        &mut session,
        "INSERT INTO alter_constraint_child VALUES (2, 'second', 999, 1)",
    )
    .await
    .expect("dropping the named foreign key should remove its enforcement");
    let catalog = engine.catalog_snapshot().await;
    assert!(
        catalog
            .database("NEWERDB")
            .expect("default database should exist")
            .schemas["PUBLIC"]
            .tables["ALTER_CONSTRAINT_CHILD"]
            .foreign_keys
            .is_empty()
    );
}

#[tokio::test]
async fn statement_triggers_run_once_per_statement_and_discard_body_returning() {
    let engine = new_engine();
    let mut session = open_session(&engine, 1, "NEWERDB").await;

    for statement in [
        "CREATE TABLE statement_trigger_rows (id BIGINT PRIMARY KEY, note TEXT)",
        "CREATE TABLE statement_trigger_audit (event TEXT)",
        "CREATE TABLE statement_returning_audit (id BIGINT)",
        "CREATE TRIGGER statement_audit AFTER INSERT OR UPDATE OR DELETE ON statement_trigger_rows FOR EACH STATEMENT BEGIN ATOMIC INSERT INTO statement_trigger_audit VALUES ('statement'); END",
        "CREATE TRIGGER row_returning AFTER INSERT ON statement_trigger_rows FOR EACH ROW BEGIN ATOMIC INSERT INTO statement_returning_audit VALUES (NEW.id) RETURNING id; END",
    ] {
        execute(&engine, &mut session, statement)
            .await
            .unwrap_or_else(|error| panic!("{statement} should succeed: {error}"));
    }

    assert_command(
        execute(
            &engine,
            &mut session,
            "INSERT INTO statement_trigger_rows VALUES (1, 'one'), (2, 'two')",
        )
        .await
        .expect("multi-row INSERT should succeed"),
        "INSERT",
        2,
    );
    assert_command(
        execute(
            &engine,
            &mut session,
            "UPDATE statement_trigger_rows SET note = 'updated' WHERE id >= 1",
        )
        .await
        .expect("multi-row UPDATE should succeed"),
        "UPDATE",
        2,
    );
    assert_command(
        execute(
            &engine,
            &mut session,
            "DELETE FROM statement_trigger_rows WHERE id >= 1",
        )
        .await
        .expect("multi-row DELETE should succeed"),
        "DELETE",
        2,
    );
    assert_eq!(
        query_rows(
            execute(
                &engine,
                &mut session,
                "SELECT event FROM statement_trigger_audit",
            )
            .await
            .expect("statement trigger audit should be queryable"),
        ),
        vec![
            vec![Value::String("statement".into())],
            vec![Value::String("statement".into())],
            vec![Value::String("statement".into())],
        ]
    );

    let returned = execute(
        &engine,
        &mut session,
        "INSERT INTO statement_trigger_rows VALUES (3, 'returned') RETURNING id",
    )
    .await
    .expect("outer RETURNING should remain query-shaped");
    assert_eq!(query_rows(returned), vec![vec![Value::BigInt(3)]]);
    assert_eq!(
        query_rows(
            execute(
                &engine,
                &mut session,
                "SELECT id FROM statement_returning_audit",
            )
            .await
            .expect("trigger body RETURNING result should be discarded"),
        ),
        vec![
            vec![Value::BigInt(1)],
            vec![Value::BigInt(2)],
            vec![Value::BigInt(3)],
        ]
    );
}

#[tokio::test]
async fn concurrently_created_index_is_building_until_maintenance_and_queries_correctly() {
    let engine = new_engine();
    let mut session = open_session(&engine, 1, "NEWERDB").await;

    execute(
        &engine,
        &mut session,
        "CREATE TABLE concurrent_index_rows (id BIGINT PRIMARY KEY, token TEXT)",
    )
    .await
    .expect("concurrent-index table should succeed");
    execute(
        &engine,
        &mut session,
        "INSERT INTO concurrent_index_rows VALUES (1, 'same'), (2, 'other'), (3, 'same')",
    )
    .await
    .expect("concurrent-index rows should insert");
    execute(
        &engine,
        &mut session,
        "CREATE INDEX CONCURRENTLY concurrent_index_token ON concurrent_index_rows (token)",
    )
    .await
    .expect("CREATE INDEX CONCURRENTLY should return before finalization");
    let catalog = engine.catalog_snapshot().await;
    assert_eq!(
        catalog
            .database("NEWERDB")
            .expect("default database should exist")
            .schemas["PUBLIC"]
            .tables["CONCURRENT_INDEX_ROWS"]
            .indexes["CONCURRENT_INDEX_TOKEN"]
            .state,
        IndexState::Building
    );

    engine
        .maintain_pending_indexes()
        .await
        .expect("pending index maintenance should finish the build");
    let catalog = engine.catalog_snapshot().await;
    assert_eq!(
        catalog
            .database("NEWERDB")
            .expect("default database should exist")
            .schemas["PUBLIC"]
            .tables["CONCURRENT_INDEX_ROWS"]
            .indexes["CONCURRENT_INDEX_TOKEN"]
            .state,
        IndexState::Ready
    );
    assert_eq!(
        query_rows(
            execute(
                &engine,
                &mut session,
                "SELECT id FROM concurrent_index_rows WHERE token = 'same' ORDER BY id",
            )
            .await
            .expect("query after index maintenance should succeed"),
        ),
        vec![vec![Value::BigInt(1)], vec![Value::BigInt(3)]]
    );
}
