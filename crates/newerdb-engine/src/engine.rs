use std::{
    collections::{BTreeSet, HashMap, HashSet},
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

use chrono::Utc;
use newerdb_sql::{
    AnalyzeStatement, ColumnConstraint, CreateTable, CreateTrigger, DropTrigger, Expr, ExprKind,
    InsertSource, MergeClause, MergeStatement, QualifiedName, Query, SelectItem, Statement,
    StatementKind, TableConstraint, TransactionIsolation, TriggerEvent, TriggerGranularity,
    TriggerStatement, TriggerTiming,
};
use newerdb_storage::{IndexMutation, Storage, WalTransaction};
use tokio::sync::{Mutex, OwnedRwLockReadGuard, RwLock, mpsc, oneshot};
use uuid::Uuid;

use crate::{
    Catalog, ColumnDefinition, ColumnStatistics, DataType, DatabaseCatalog, DatabaseRuntime,
    EngineError, EngineResult, EvalContext, ForeignKeyAction, ForeignKeyDefinition, IndexCatalog,
    IndexState, IsolationLevel, Key, Mutation, ReadRange, Row, TableCatalog, Transaction,
    TransactionStatus, TriggerCatalog, Value, ViewCatalog,
    durable::{
        BootstrapIdentity, CheckpointIndex, CheckpointLoadGuard, CheckpointTable, DurableState,
        LoadedCheckpointBlock,
    },
    expr::data_type_from_sql,
};

#[derive(Debug, Clone)]
pub struct OutputColumn {
    pub name: String,
    pub data_type: DataType,
    pub nullable: bool,
}

#[derive(Debug)]
pub enum StatementResult {
    Query {
        columns: Vec<OutputColumn>,
        rows: Vec<Row>,
    },
    QuerySpilled {
        columns: Vec<OutputColumn>,
        rows: crate::SpilledRows,
    },
    Command {
        tag: String,
        affected_rows: u64,
    },
}

enum InsertInput<'a> {
    Expressions(Option<&'a [Expr]>),
    Materialized(Row),
}

struct PendingForeignKey {
    name: Option<String>,
    columns: Vec<String>,
    references: QualifiedName,
    referenced_columns: Vec<String>,
}

struct PendingTableDefinition {
    columns: Vec<ColumnDefinition>,
    primary_key: Vec<String>,
    unique_constraints: Vec<Vec<String>>,
    checks: Vec<Expr>,
    foreign_keys: Vec<PendingForeignKey>,
}

#[derive(Default)]
struct TriggerExecution {
    depth: u8,
}

#[derive(Clone, Copy)]
struct TriggerBindings<'a> {
    table: &'a TableCatalog,
    old: Option<&'a Row>,
    new: Option<&'a Row>,
}

#[derive(Clone, Copy)]
enum RowEvent<'a> {
    Insert,
    Update(&'a HashSet<String>),
    Delete,
}

const GROUP_COMMIT_QUEUE_CAPACITY: usize = 1_024;
const GROUP_COMMIT_MAX_TRANSACTIONS: usize = 64;
const GROUP_COMMIT_DELAY: Duration = Duration::from_micros(250);

#[derive(Debug)]
struct CommitRequest {
    transaction: Transaction,
    response: oneshot::Sender<EngineResult<u64>>,
}

#[derive(Debug)]
struct AcceptedCommit {
    transaction: Transaction,
    wal_transaction: WalTransaction,
    response: oneshot::Sender<EngineResult<u64>>,
}

#[derive(Debug)]
enum CommitRequestOutcome {
    Accepted(AcceptedCommit),
    ReadOnly(oneshot::Sender<EngineResult<u64>>),
    Rejected {
        response: oneshot::Sender<EngineResult<u64>>,
        error: EngineError,
    },
}

#[derive(Debug)]
struct CommitWorkerContext {
    database_id: Uuid,
    catalog: Arc<RwLock<Catalog>>,
    runtime: Arc<Mutex<DatabaseRuntime>>,
    durable: Option<Arc<DurableState>>,
    metrics: CommitMetrics,
}

#[derive(Debug, Default)]
struct CommitMetricsInner {
    wal_batches: AtomicU64,
    wal_transactions: AtomicU64,
    grouped_batches: AtomicU64,
    max_transactions_per_batch: AtomicU64,
}

/// Disposable process-local metrics for durable WAL publication batches.
#[derive(Debug, Clone, Default)]
pub struct CommitMetrics {
    inner: Arc<CommitMetricsInner>,
}

/// Snapshot of group-commit counters.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CommitMetricsSnapshot {
    pub wal_batches: u64,
    pub wal_transactions: u64,
    pub grouped_batches: u64,
    pub max_transactions_per_batch: u64,
}

impl CommitMetrics {
    #[must_use]
    pub fn snapshot(&self) -> CommitMetricsSnapshot {
        CommitMetricsSnapshot {
            wal_batches: self.inner.wal_batches.load(Ordering::Relaxed),
            wal_transactions: self.inner.wal_transactions.load(Ordering::Relaxed),
            grouped_batches: self.inner.grouped_batches.load(Ordering::Relaxed),
            max_transactions_per_batch: self
                .inner
                .max_transactions_per_batch
                .load(Ordering::Relaxed),
        }
    }

    fn record_wal_batch(&self, transactions: usize) {
        let transactions = u64::try_from(transactions).unwrap_or(u64::MAX);
        self.inner.wal_batches.fetch_add(1, Ordering::Relaxed);
        self.inner
            .wal_transactions
            .fetch_add(transactions, Ordering::Relaxed);
        if transactions > 1 {
            self.inner.grouped_batches.fetch_add(1, Ordering::Relaxed);
        }
        self.inner
            .max_transactions_per_batch
            .fetch_max(transactions, Ordering::Relaxed);
    }
}

#[derive(Debug)]
pub struct Session {
    pub id: u64,
    pub database_name: String,
    pub database_id: Uuid,
    pub username: String,
    pub transaction: Option<Transaction>,
    pub prepared: HashMap<String, String>,
}

impl Session {
    #[must_use]
    pub fn transaction_status(&self) -> Option<TransactionStatus> {
        self.transaction
            .as_ref()
            .map(|transaction| transaction.status)
    }

    pub fn cancel_statement(&mut self) {
        if let Some(transaction) = &mut self.transaction {
            transaction.mark_failed();
        }
    }
}

#[derive(Debug)]
pub struct Engine {
    catalog: Arc<RwLock<Catalog>>,
    runtimes: RwLock<HashMap<Uuid, Arc<Mutex<DatabaseRuntime>>>>,
    commit_queues: RwLock<HashMap<Uuid, mpsc::Sender<CommitRequest>>>,
    commit_metrics: CommitMetrics,
    durable: Option<Arc<DurableState>>,
    transaction_gate: Arc<RwLock<()>>,
    ddl_lock: Mutex<()>,
    table_load_lock: Mutex<()>,
}

impl Engine {
    pub fn new(mut catalog: Catalog) -> EngineResult<Self> {
        if catalog.databases.is_empty() {
            catalog.create_database("NEWERDB")?;
        }
        let runtimes = catalog
            .databases
            .values()
            .map(|database| {
                (
                    database.id,
                    Arc::new(Mutex::new(DatabaseRuntime::default())),
                )
            })
            .collect();
        Ok(Self {
            catalog: Arc::new(RwLock::new(catalog)),
            runtimes: RwLock::new(runtimes),
            commit_queues: RwLock::new(HashMap::new()),
            commit_metrics: CommitMetrics::default(),
            durable: None,
            transaction_gate: Arc::new(RwLock::new(())),
            ddl_lock: Mutex::new(()),
            table_load_lock: Mutex::new(()),
        })
    }

    pub async fn recover(
        storage: Storage,
        node_id: &str,
        bootstrap: BootstrapIdentity,
    ) -> EngineResult<Self> {
        let recovered = DurableState::recover(storage, node_id, bootstrap).await?;
        let engine = Self {
            catalog: Arc::new(RwLock::new(recovered.catalog)),
            runtimes: RwLock::new(
                recovered
                    .runtimes
                    .into_iter()
                    .map(|(id, runtime)| (id, Arc::new(Mutex::new(runtime))))
                    .collect(),
            ),
            commit_queues: RwLock::new(HashMap::new()),
            commit_metrics: CommitMetrics::default(),
            durable: Some(recovered.state),
            transaction_gate: Arc::new(RwLock::new(())),
            ddl_lock: Mutex::new(()),
            table_load_lock: Mutex::new(()),
        };
        engine.resume_pending_index_builds().await?;
        Ok(engine)
    }

    #[doc(hidden)]
    pub async fn recover_at(
        storage: Storage,
        node_id: &str,
        bootstrap: BootstrapIdentity,
        recovery_time_ms: i64,
    ) -> EngineResult<Self> {
        let recovered =
            DurableState::recover_at(storage, node_id, bootstrap, recovery_time_ms).await?;
        let engine = Self {
            catalog: Arc::new(RwLock::new(recovered.catalog)),
            runtimes: RwLock::new(
                recovered
                    .runtimes
                    .into_iter()
                    .map(|(id, runtime)| (id, Arc::new(Mutex::new(runtime))))
                    .collect(),
            ),
            commit_queues: RwLock::new(HashMap::new()),
            commit_metrics: CommitMetrics::default(),
            durable: Some(recovered.state),
            transaction_gate: Arc::new(RwLock::new(())),
            ddl_lock: Mutex::new(()),
            table_load_lock: Mutex::new(()),
        };
        engine.resume_pending_index_builds().await?;
        Ok(engine)
    }

    pub async fn checkpoint_all(&self) -> EngineResult<()> {
        self.checkpoint_all_inner(false).await
    }

    pub async fn compact_all(&self) -> EngineResult<()> {
        self.checkpoint_all_inner(true).await
    }

    async fn checkpoint_all_inner(&self, force_compaction: bool) -> EngineResult<()> {
        let Some(durable) = &self.durable else {
            return Err(EngineError::new(
                "0A000",
                "in-memory engine cannot create durable checkpoints",
            ));
        };
        let _ddl_guard = self.ddl_lock.lock().await;
        let _transaction_gate = self.transaction_gate.clone().read_owned().await;
        let checkpointed_wal_bytes = durable.wal_tail_bytes();
        let catalog = self.catalog.read().await.clone();
        for database in catalog.databases.values() {
            let checkpoint_load = durable.pin_checkpoint_load(database.id);
            let checkpoint_indexes: Vec<(Uuid, Vec<Uuid>)> = database
                .schemas
                .values()
                .flat_map(|schema| schema.tables.values())
                .map(|table| {
                    (
                        table.id,
                        table
                            .indexes
                            .values()
                            .filter(|index| index.state == IndexState::Ready)
                            .map(|index| index.id)
                            .collect(),
                    )
                })
                .collect();
            let table_ids = checkpoint_indexes
                .iter()
                .map(|(table_id, _)| *table_id)
                .collect::<Vec<_>>();
            let base_sequence = durable.checkpoint_base_sequence(database.id).await?;
            let full_table_ids = if force_compaction {
                table_ids.iter().copied().collect()
            } else {
                durable
                    .checkpoint_full_table_ids(database.id, &checkpoint_indexes)
                    .await
            };
            for table_id in &full_table_ids {
                self.ensure_table_loaded(database.id, *table_id).await?;
            }
            let _table_load_guard = self.table_load_lock.lock().await;
            let runtime = self.runtime(database.id).await?;
            let mut runtime = runtime.lock().await;
            if base_sequence > runtime.committed_sequence {
                return Err(EngineError::new(
                    "XX001",
                    "active manifest is newer than the database runtime",
                ));
            }
            if base_sequence == runtime.committed_sequence && full_table_ids.is_empty() {
                drop(runtime);
                drop(checkpoint_load);
                continue;
            }
            let tables = checkpoint_tables(database, &runtime, base_sequence, &full_table_ids)?;
            durable
                .checkpoint_database(database.id, runtime.committed_sequence, tables)
                .await?;
            drop(checkpoint_load);
            durable
                .evict_checkpoint_rows_if_idle(database.id, &mut runtime)
                .await;
        }
        durable.checkpoint_catalog(&catalog).await?;
        durable.acknowledge_wal_tail_bytes(checkpointed_wal_bytes);
        Ok(())
    }

    #[must_use]
    pub fn wal_tail_bytes(&self) -> u64 {
        self.durable
            .as_ref()
            .map_or(0, |durable| durable.wal_tail_bytes())
    }

    #[doc(hidden)]
    pub async fn sst_block_cache_usage(&self) -> (usize, usize) {
        match &self.durable {
            Some(durable) => durable.block_cache_usage().await,
            None => (0, 0),
        }
    }

    #[must_use]
    pub fn commit_metrics(&self) -> CommitMetrics {
        self.commit_metrics.clone()
    }

    pub async fn renew_lease(&self) -> EngineResult<u64> {
        let durable = self
            .durable
            .as_ref()
            .ok_or_else(|| EngineError::new("0A000", "in-memory engine has no durable lease"))?;
        durable.renew().await
    }

    pub async fn fence(&self) {
        if let Some(durable) = &self.durable {
            durable.fence().await;
        }
    }

    pub async fn fencing_epoch(&self) -> Option<u64> {
        match &self.durable {
            Some(durable) => durable.epoch().await,
            None => None,
        }
    }

    pub async fn authenticate(&self, username: &str, password: &str) -> EngineResult<()> {
        let catalog = self.catalog.read().await;
        let username = username.to_uppercase();
        let user = catalog
            .users
            .get(&username)
            .ok_or_else(|| EngineError::new("28P01", "invalid username or password"))?;
        if user.disabled || !crate::verify_password(&user.password_hash, password)? {
            return Err(EngineError::new("28P01", "invalid username or password"));
        }
        Ok(())
    }

    pub async fn open_session(
        &self,
        id: u64,
        database: &str,
        username: &str,
    ) -> EngineResult<Session> {
        let catalog = self.catalog.read().await;
        let database = catalog.database(database)?;
        if !catalog.users.is_empty() {
            let user = catalog
                .users
                .get(&username.to_uppercase())
                .ok_or_else(|| EngineError::new("28000", "user is not authorized"))?;
            if user.disabled {
                return Err(EngineError::new("28000", "user is disabled"));
            }
            if !is_instance_admin(&catalog, &user.name)
                && !has_privilege(
                    &catalog,
                    &user.name,
                    &format!("DATABASE:{}", database.id),
                    crate::Privilege::Connect,
                )
            {
                return Err(EngineError::new(
                    "42501",
                    "CONNECT privilege is required for this database",
                ));
            }
        }
        Ok(Session {
            id,
            database_name: database.name.clone(),
            database_id: database.id,
            username: username.to_uppercase(),
            transaction: None,
            prepared: HashMap::new(),
        })
    }

    pub async fn close_session(&self, session: Session) -> EngineResult<()> {
        let database_id = session.database_id;
        drop(session);
        self.evict_checkpoint_rows_if_idle(database_id).await
    }

    pub async fn catalog_snapshot(&self) -> Catalog {
        self.catalog.read().await.clone()
    }

    async fn authorize_statement(
        &self,
        session: &Session,
        statement: &Statement,
    ) -> EngineResult<()> {
        check_statement_authorization(&*self.catalog.read().await, session, statement)
    }

    pub async fn execute(
        &self,
        session: &mut Session,
        statement: &Statement,
        parameters: &[Value],
    ) -> EngineResult<StatementResult> {
        if session.transaction_status() == Some(TransactionStatus::Failed)
            && !matches!(statement.kind, StatementKind::Rollback(_))
        {
            return Err(EngineError::new(
                "25P02",
                "current transaction is failed; ROLLBACK is required",
            ));
        }
        if let Err(error) = self.authorize_statement(session, statement).await {
            if let Some(transaction) = &mut session.transaction {
                transaction.mark_failed();
            }
            return Err(error);
        }
        let result = self.execute_inner(session, statement, parameters).await;
        if result.is_err()
            && let Some(transaction) = &mut session.transaction
        {
            transaction.mark_failed();
        }
        result
    }

    pub async fn execute_cancellable(
        &self,
        session: &mut Session,
        statement: &Statement,
        parameters: &[Value],
        cancellation: &AtomicBool,
    ) -> EngineResult<StatementResult> {
        if session.transaction_status() == Some(TransactionStatus::Failed) {
            return Err(EngineError::new(
                "25P02",
                "current transaction is failed; ROLLBACK is required",
            ));
        }
        if let Err(error) = self.authorize_statement(session, statement).await {
            if let Some(transaction) = &mut session.transaction {
                transaction.mark_failed();
            }
            return Err(error);
        }
        let StatementKind::Select(query) = &statement.kind else {
            return self.execute(session, statement, parameters).await;
        };
        let result = self
            .select(session, query, parameters, Some(cancellation))
            .await;
        if result.is_err()
            && let Some(transaction) = &mut session.transaction
        {
            transaction.mark_failed();
        }
        result
    }

    #[allow(clippy::too_many_lines)]
    async fn execute_inner(
        &self,
        session: &mut Session,
        statement: &Statement,
        parameters: &[Value],
    ) -> EngineResult<StatementResult> {
        match &statement.kind {
            StatementKind::Begin(begin) => {
                if session.transaction.is_some() {
                    return Err(EngineError::new("25001", "transaction is already active"));
                }
                let isolation = match begin
                    .isolation
                    .unwrap_or(TransactionIsolation::Serializable)
                {
                    TransactionIsolation::Serializable => IsolationLevel::Serializable,
                    TransactionIsolation::ReadCommitted => IsolationLevel::ReadCommitted,
                    _ => {
                        return Err(EngineError::feature_not_supported(
                            "only SERIALIZABLE and READ COMMITTED are supported",
                        ));
                    }
                };
                let execution_gate = Arc::new(self.transaction_gate.clone().read_owned().await);
                let runtime = self.runtime(session.database_id).await?;
                let runtime = runtime.lock().await;
                session.transaction =
                    Some(runtime.begin(isolation).with_execution_gate(execution_gate));
                Ok(command("BEGIN", 0))
            }
            StatementKind::Commit(commit) => {
                if commit.chain {
                    return Err(EngineError::feature_not_supported("COMMIT AND CHAIN"));
                }
                let transaction = session
                    .transaction
                    .take()
                    .ok_or_else(|| EngineError::new("25P01", "no active transaction"))?;
                self.commit(session.database_id, transaction).await?;
                Ok(command("COMMIT", 0))
            }
            StatementKind::Rollback(rollback) => {
                if rollback.chain {
                    return Err(EngineError::feature_not_supported("ROLLBACK AND CHAIN"));
                }
                if let Some(savepoint) = &rollback.to_savepoint {
                    session
                        .transaction
                        .as_mut()
                        .ok_or_else(|| EngineError::new("25P01", "no active transaction"))?
                        .rollback_to(&savepoint.value)?;
                    Ok(command("ROLLBACK TO", 0))
                } else {
                    let transaction = session
                        .transaction
                        .take()
                        .ok_or_else(|| EngineError::new("25P01", "no active transaction"))?;
                    drop(transaction);
                    self.evict_checkpoint_rows_if_idle(session.database_id)
                        .await?;
                    Ok(command("ROLLBACK", 0))
                }
            }
            StatementKind::Savepoint(savepoint) => {
                session
                    .transaction
                    .as_mut()
                    .ok_or_else(|| EngineError::new("25P01", "no active transaction"))?
                    .savepoint(&savepoint.name.value)?;
                Ok(command("SAVEPOINT", 0))
            }
            StatementKind::Release(release) => {
                session
                    .transaction
                    .as_mut()
                    .ok_or_else(|| EngineError::new("25P01", "no active transaction"))?
                    .release_savepoint(&release.name.value)?;
                Ok(command("RELEASE", 0))
            }
            StatementKind::CreateDatabase(create) => {
                Self::reject_ddl_transaction(session)?;
                let _ddl_guard = self.ddl_lock.lock().await;
                let mut next = self.catalog.read().await.clone();
                if create.if_not_exists && next.database(&create.name.value).is_ok() {
                    return Ok(command("CREATE DATABASE", 0));
                }
                let id = next.create_database(&create.name.value)?;
                if let Some(durable) = &self.durable {
                    durable.prepare_database(id).await?;
                    durable.commit_catalog(&next).await?;
                }
                *self.catalog.write().await = next;
                self.runtimes
                    .write()
                    .await
                    .insert(id, Arc::new(Mutex::new(DatabaseRuntime::default())));
                Ok(command("CREATE DATABASE", 0))
            }
            StatementKind::CreateUser(create) => self.create_user(create).await,
            StatementKind::DropUser(drop) => self.drop_user(session, drop).await,
            StatementKind::CreateRole(create) => self.create_role(create).await,
            StatementKind::DropRole(drop) => self.drop_role(drop).await,
            StatementKind::DropDatabase(drop) => {
                Self::reject_ddl_transaction(session)?;
                self.drop_database(session, drop).await
            }
            StatementKind::CreateSchema(create) => {
                Self::reject_ddl_transaction(session)?;
                let _ddl_guard = self.ddl_lock.lock().await;
                let mut next = self.catalog.read().await.clone();
                let database = next.database_mut(&session.database_name)?;
                if create.if_not_exists && database.schemas.contains_key(&create.name.value) {
                    return Ok(command("CREATE SCHEMA", 0));
                }
                database.create_schema(&create.name.value)?;
                if let Some(durable) = &self.durable {
                    durable.commit_catalog(&next).await?;
                }
                *self.catalog.write().await = next;
                Ok(command("CREATE SCHEMA", 0))
            }
            StatementKind::DropSchema(drop) => {
                Self::reject_ddl_transaction(session)?;
                self.drop_schema(session, drop).await
            }
            StatementKind::CreateTable(create) => {
                Self::reject_ddl_transaction(session)?;
                self.create_table(session, create, parameters).await
            }
            StatementKind::DropTable(drop) => {
                Self::reject_ddl_transaction(session)?;
                self.drop_table(session, drop).await
            }
            StatementKind::AlterTable(alter) => {
                Self::reject_ddl_transaction(session)?;
                self.alter_table(session, alter, parameters).await
            }
            StatementKind::CreateIndex(create) => {
                Self::reject_ddl_transaction(session)?;
                self.create_index(session, create).await
            }
            StatementKind::DropIndex(drop) => {
                Self::reject_ddl_transaction(session)?;
                self.drop_index(session, drop).await
            }
            StatementKind::CreateView(create) => {
                Self::reject_ddl_transaction(session)?;
                self.create_view(session, create).await
            }
            StatementKind::DropView(drop) => {
                Self::reject_ddl_transaction(session)?;
                self.drop_view(session, drop).await
            }
            StatementKind::CreateTrigger(create) => {
                Self::reject_ddl_transaction(session)?;
                self.create_trigger(session, create).await
            }
            StatementKind::DropTrigger(drop) => {
                Self::reject_ddl_transaction(session)?;
                self.drop_trigger(session, drop).await
            }
            StatementKind::Merge(merge) => {
                let execution_gate = self.automatic_transaction_gate(session).await;
                let checkpoint_load = self.pin_checkpoint_load(session.database_id);
                let catalog = self.catalog.read().await.clone();
                let database_name = session.database_name.clone();
                let target = resolve_table(&catalog, &database_name, &merge.target)?;
                let mut table_ids =
                    write_dependency_table_ids(&catalog, &database_name, target.id, true)?;
                table_ids.insert(target.id);
                table_ids.extend(crate::query::table_ref_ids(
                    &catalog,
                    &database_name,
                    &merge.source,
                )?);
                for table_id in table_ids {
                    self.ensure_table_loaded(session.database_id, table_id)
                        .await?;
                }
                self.execute_in_transaction(
                    session,
                    execution_gate,
                    checkpoint_load,
                    |runtime, transaction| {
                        let mut trigger_execution = TriggerExecution::default();
                        merge_rows(
                            &catalog,
                            &database_name,
                            runtime,
                            transaction,
                            merge,
                            parameters,
                            &mut trigger_execution,
                        )
                    },
                )
                .await
            }
            StatementKind::Insert(insert) => {
                let execution_gate = self.automatic_transaction_gate(session).await;
                let checkpoint_load = self.pin_checkpoint_load(session.database_id);
                let catalog = self.catalog.read().await.clone();
                let database_name = session.database_name.clone();
                let target = resolve_table(&catalog, &database_name, &insert.table)?;
                let mut table_ids =
                    write_dependency_table_ids(&catalog, &database_name, target.id, false)?;
                table_ids.insert(target.id);
                if let InsertSource::Query(query) = &insert.source {
                    table_ids.extend(crate::query::table_ids(&catalog, &database_name, query)?);
                }
                for table_id in table_ids {
                    self.ensure_table_loaded(session.database_id, table_id)
                        .await?;
                }
                self.execute_in_transaction(
                    session,
                    execution_gate,
                    checkpoint_load,
                    |runtime, transaction| {
                        let mut trigger_execution = TriggerExecution::default();
                        insert_rows(
                            &catalog,
                            &database_name,
                            runtime,
                            transaction,
                            insert,
                            parameters,
                            None,
                            &mut trigger_execution,
                        )
                    },
                )
                .await
            }
            StatementKind::Select(query) => self.select(session, query, parameters, None).await,
            StatementKind::Update(update) => {
                let execution_gate = self.automatic_transaction_gate(session).await;
                let checkpoint_load = self.pin_checkpoint_load(session.database_id);
                let catalog = self.catalog.read().await.clone();
                let database_name = session.database_name.clone();
                let table = resolve_table(&catalog, &database_name, &update.table)?;
                let qualifier = update
                    .alias
                    .as_ref()
                    .map_or(table.name.as_str(), |alias| alias.value.as_str());
                let mut full_tables =
                    write_dependency_table_ids(&catalog, &database_name, table.id, true)?;
                let updates_primary_key = update.assignments.iter().any(|assignment| {
                    assignment.column.last().is_some_and(|column| {
                        table
                            .primary_key
                            .iter()
                            .any(|key| key.eq_ignore_ascii_case(&column.value))
                    })
                });
                if !table.unique_constraints.is_empty() || updates_primary_key {
                    full_tables.insert(table.id);
                }
                for table_id in &full_tables {
                    self.ensure_table_loaded(session.database_id, *table_id)
                        .await?;
                }
                if !full_tables.contains(&table.id) {
                    let predicate = update.where_clause.as_ref();
                    if let Some(key) = predicate
                        .map(|predicate| {
                            crate::query::primary_key_lookup(
                                table, qualifier, predicate, parameters,
                            )
                        })
                        .transpose()?
                        .flatten()
                    {
                        self.ensure_table_key_loaded(session.database_id, table.id, &key)
                            .await?;
                    } else if let Some((index_id, key)) = predicate
                        .map(|predicate| {
                            crate::query::secondary_index_lookup(
                                table, qualifier, predicate, parameters,
                            )
                        })
                        .transpose()?
                        .flatten()
                    {
                        let read_sequence = self.checkpoint_read_sequence(session).await?;
                        self.ensure_table_index_loaded(
                            session.database_id,
                            table.id,
                            index_id,
                            &key,
                            read_sequence,
                        )
                        .await?;
                    } else {
                        self.ensure_table_loaded(session.database_id, table.id)
                            .await?;
                    }
                }
                self.execute_in_transaction(
                    session,
                    execution_gate,
                    checkpoint_load,
                    |runtime, transaction| {
                        let mut trigger_execution = TriggerExecution::default();
                        update_rows(
                            &catalog,
                            &database_name,
                            runtime,
                            transaction,
                            update,
                            parameters,
                            None,
                            &mut trigger_execution,
                        )
                    },
                )
                .await
            }
            StatementKind::Delete(delete) => {
                let execution_gate = self.automatic_transaction_gate(session).await;
                let checkpoint_load = self.pin_checkpoint_load(session.database_id);
                let catalog = self.catalog.read().await.clone();
                let database_name = session.database_name.clone();
                let table = resolve_table(&catalog, &database_name, &delete.table)?;
                let qualifier = delete
                    .alias
                    .as_ref()
                    .map_or(table.name.as_str(), |alias| alias.value.as_str());
                let full_tables =
                    write_dependency_table_ids(&catalog, &database_name, table.id, true)?;
                for table_id in &full_tables {
                    self.ensure_table_loaded(session.database_id, *table_id)
                        .await?;
                }
                if !full_tables.contains(&table.id) {
                    let predicate = delete.where_clause.as_ref();
                    if let Some(key) = predicate
                        .map(|predicate| {
                            crate::query::primary_key_lookup(
                                table, qualifier, predicate, parameters,
                            )
                        })
                        .transpose()?
                        .flatten()
                    {
                        self.ensure_table_key_loaded(session.database_id, table.id, &key)
                            .await?;
                    } else if let Some((index_id, key)) = predicate
                        .map(|predicate| {
                            crate::query::secondary_index_lookup(
                                table, qualifier, predicate, parameters,
                            )
                        })
                        .transpose()?
                        .flatten()
                    {
                        let read_sequence = self.checkpoint_read_sequence(session).await?;
                        self.ensure_table_index_loaded(
                            session.database_id,
                            table.id,
                            index_id,
                            &key,
                            read_sequence,
                        )
                        .await?;
                    } else {
                        self.ensure_table_loaded(session.database_id, table.id)
                            .await?;
                    }
                }
                self.execute_in_transaction(
                    session,
                    execution_gate,
                    checkpoint_load,
                    |runtime, transaction| {
                        let mut trigger_execution = TriggerExecution::default();
                        delete_rows(
                            &catalog,
                            &database_name,
                            runtime,
                            transaction,
                            delete,
                            parameters,
                            None,
                            &mut trigger_execution,
                        )
                    },
                )
                .await
            }
            StatementKind::Analyze(analyze) => {
                Self::reject_ddl_transaction(session)?;
                self.analyze(session, analyze).await
            }
            StatementKind::Grant(grant) => self.grant_privileges(session, grant).await,
            StatementKind::Revoke(revoke) => self.revoke_privileges(session, revoke).await,
            StatementKind::GrantRole(grant) => self.grant_roles(grant).await,
            StatementKind::RevokeRole(revoke) => self.revoke_roles(revoke).await,
            StatementKind::Explain(explain) => {
                let mut plan = format!("LogicalPlan({:?})", explain.statement.kind);
                if let StatementKind::Select(query) = &explain.statement.kind {
                    let catalog = self.catalog.read().await;
                    plan.push(' ');
                    plan.push_str(&crate::query::explain_query(
                        &catalog,
                        &session.database_name,
                        query,
                        parameters,
                    )?);
                }
                if !explain.analyze {
                    return Ok(explain_result(plan));
                }
                if matches!(explain.statement.kind, StatementKind::Explain(_)) {
                    return Err(EngineError::feature_not_supported("nested EXPLAIN ANALYZE"));
                }
                let started = Instant::now();
                let result =
                    Box::pin(self.execute(session, &explain.statement, parameters)).await?;
                let summary = match result {
                    StatementResult::Query { rows, .. } => format!("rows={}", rows.len()),
                    StatementResult::QuerySpilled { rows, .. } => {
                        format!("rows={}", rows.len())
                    }
                    StatementResult::Command { affected_rows, .. } => {
                        format!("affected_rows={affected_rows}")
                    }
                };
                Ok(explain_result(format!(
                    "{plan} actual {summary} elapsed_us={}",
                    started.elapsed().as_micros()
                )))
            }
        }
    }

    async fn runtime(&self, database_id: Uuid) -> EngineResult<Arc<Mutex<DatabaseRuntime>>> {
        self.runtimes
            .read()
            .await
            .get(&database_id)
            .cloned()
            .ok_or_else(|| EngineError::new("3D000", "database runtime is not available"))
    }

    async fn automatic_transaction_gate(
        &self,
        session: &Session,
    ) -> Option<Arc<OwnedRwLockReadGuard<()>>> {
        if session.transaction.is_some() {
            None
        } else {
            Some(Arc::new(self.transaction_gate.clone().read_owned().await))
        }
    }

    async fn evict_checkpoint_rows_if_idle(&self, database_id: Uuid) -> EngineResult<()> {
        let Some(durable) = &self.durable else {
            return Ok(());
        };
        let runtime = self.runtime(database_id).await?;
        let mut runtime = runtime.lock().await;
        durable
            .evict_checkpoint_rows_if_idle(database_id, &mut runtime)
            .await;
        Ok(())
    }

    fn pin_checkpoint_load(&self, database_id: Uuid) -> Option<CheckpointLoadGuard> {
        self.durable
            .as_ref()
            .map(|durable| durable.pin_checkpoint_load(database_id))
    }

    async fn checkpoint_read_sequence(&self, session: &Session) -> EngineResult<u64> {
        let committed_sequence = self
            .runtime(session.database_id)
            .await?
            .lock()
            .await
            .committed_sequence;
        Ok(session
            .transaction
            .as_ref()
            .map_or(committed_sequence, |transaction| {
                match transaction.isolation {
                    IsolationLevel::Serializable => transaction.read_sequence(),
                    IsolationLevel::ReadCommitted => committed_sequence,
                }
            }))
    }

    async fn ensure_table_loaded(&self, database_id: Uuid, table_id: Uuid) -> EngineResult<()> {
        let Some(durable) = &self.durable else {
            return Ok(());
        };
        let _load_guard = self.table_load_lock.lock().await;
        let Some(blocks) = durable.load_checkpoint_table(database_id, table_id).await? else {
            return Ok(());
        };
        let runtime = self.runtime(database_id).await?;
        let mut runtime = runtime.lock().await;
        restore_checkpoint_blocks(&mut runtime, table_id, blocks)?;
        drop(runtime);
        durable
            .mark_checkpoint_table_loaded(database_id, table_id)
            .await;
        Ok(())
    }

    async fn ensure_table_key_loaded(
        &self,
        database_id: Uuid,
        table_id: Uuid,
        key: &Key,
    ) -> EngineResult<()> {
        let Some(durable) = &self.durable else {
            return Ok(());
        };
        let _load_guard = self.table_load_lock.lock().await;
        let Some((blocks, files)) = durable
            .load_checkpoint_key(database_id, table_id, key)
            .await?
        else {
            return Ok(());
        };
        let runtime = self.runtime(database_id).await?;
        let mut runtime = runtime.lock().await;
        restore_checkpoint_blocks(&mut runtime, table_id, blocks)?;
        drop(runtime);
        durable
            .mark_checkpoint_files_loaded(database_id, table_id, &files)
            .await;
        Ok(())
    }

    async fn ensure_table_index_loaded(
        &self,
        database_id: Uuid,
        table_id: Uuid,
        index_id: Uuid,
        key: &[u8],
        read_sequence: u64,
    ) -> EngineResult<()> {
        let Some(durable) = &self.durable else {
            return Ok(());
        };
        if let Some(row_keys) = durable
            .lookup_checkpoint_index(database_id, table_id, index_id, key, read_sequence)
            .await?
        {
            for row_key in row_keys {
                self.ensure_table_key_loaded(database_id, table_id, &row_key)
                    .await?;
            }
            return Ok(());
        }
        let _load_guard = self.table_load_lock.lock().await;
        let Some((blocks, files)) = durable
            .load_checkpoint_index_summary(database_id, table_id, index_id, key)
            .await?
        else {
            return Ok(());
        };
        let runtime = self.runtime(database_id).await?;
        let mut runtime = runtime.lock().await;
        restore_checkpoint_blocks(&mut runtime, table_id, blocks)?;
        drop(runtime);
        durable
            .mark_checkpoint_files_loaded(database_id, table_id, &files)
            .await;
        Ok(())
    }

    async fn commit(&self, database_id: Uuid, transaction: Transaction) -> EngineResult<u64> {
        let sender = self.commit_sender(database_id).await?;
        let (response, result) = oneshot::channel();
        sender
            .send(CommitRequest {
                transaction,
                response,
            })
            .await
            .map_err(|_| EngineError::new("XX001", "database commit coordinator stopped"))?;
        result
            .await
            .map_err(|_| EngineError::new("XX001", "database commit coordinator dropped reply"))?
    }

    async fn commit_sender(&self, database_id: Uuid) -> EngineResult<mpsc::Sender<CommitRequest>> {
        if let Some(sender) = self.commit_queues.read().await.get(&database_id).cloned() {
            return Ok(sender);
        }
        let runtime = self.runtime(database_id).await?;
        let mut queues = self.commit_queues.write().await;
        if let Some(sender) = queues.get(&database_id).cloned() {
            return Ok(sender);
        }
        let (sender, receiver) = mpsc::channel(GROUP_COMMIT_QUEUE_CAPACITY);
        queues.insert(database_id, sender.clone());
        tokio::spawn(run_commit_worker(
            CommitWorkerContext {
                database_id,
                catalog: self.catalog.clone(),
                runtime,
                durable: self.durable.clone(),
                metrics: self.commit_metrics.clone(),
            },
            receiver,
        ));
        Ok(sender)
    }

    async fn execute_in_transaction<F>(
        &self,
        session: &mut Session,
        execution_gate: Option<Arc<OwnedRwLockReadGuard<()>>>,
        checkpoint_load: Option<CheckpointLoadGuard>,
        operation: F,
    ) -> EngineResult<StatementResult>
    where
        F: FnOnce(&DatabaseRuntime, &mut Transaction) -> EngineResult<StatementResult>,
    {
        let runtime = self.runtime(session.database_id).await?;
        let explicit = session.transaction.is_some();
        let mut transaction = if let Some(transaction) = session.transaction.take() {
            transaction
        } else {
            let runtime_guard = runtime.lock().await;
            runtime_guard
                .begin(IsolationLevel::Serializable)
                .with_execution_gate(
                    execution_gate.expect("automatic transaction acquired an execution gate"),
                )
        };
        drop(checkpoint_load);
        let runtime_guard = runtime.lock().await;
        transaction.begin_statement(runtime_guard.committed_sequence)?;
        match operation(&runtime_guard, &mut transaction) {
            Ok(result) if explicit => {
                session.transaction = Some(transaction);
                Ok(result)
            }
            Ok(result) => {
                drop(runtime_guard);
                self.commit(session.database_id, transaction).await?;
                Ok(result)
            }
            Err(error) if explicit => {
                transaction.mark_failed();
                session.transaction = Some(transaction);
                Err(error)
            }
            Err(error) => {
                drop(runtime_guard);
                drop(transaction);
                self.evict_checkpoint_rows_if_idle(session.database_id)
                    .await?;
                Err(error)
            }
        }
    }

    async fn select(
        &self,
        session: &mut Session,
        query: &Query,
        parameters: &[Value],
        cancellation: Option<&AtomicBool>,
    ) -> EngineResult<StatementResult> {
        let execution_gate = self.automatic_transaction_gate(session).await;
        let checkpoint_load = self.pin_checkpoint_load(session.database_id);
        let catalog = self.catalog.read().await;
        let table_ids = crate::query::table_ids(&catalog, &session.database_name, query)?;
        let access =
            crate::query::query_access_path(&catalog, &session.database_name, query, parameters)?;
        drop(catalog);
        let runtime = self.runtime(session.database_id).await?;
        let index_read_sequence = self.checkpoint_read_sequence(session).await?;
        for table_id in table_ids {
            match &access {
                Some(crate::query::QueryAccessPath::Primary {
                    table_id: access_table,
                    key,
                    ..
                }) if *access_table == table_id => {
                    self.ensure_table_key_loaded(session.database_id, table_id, key)
                        .await?;
                }
                Some(crate::query::QueryAccessPath::Secondary {
                    table_id: access_table,
                    index_id,
                    key,
                    ..
                }) if *access_table == table_id => {
                    self.ensure_table_index_loaded(
                        session.database_id,
                        table_id,
                        *index_id,
                        key,
                        index_read_sequence,
                    )
                    .await?;
                }
                _ => {
                    self.ensure_table_loaded(session.database_id, table_id)
                        .await?;
                }
            }
        }
        let mut owned_transaction = None;
        if session.transaction.is_none() {
            let runtime_guard = runtime.lock().await;
            owned_transaction = Some(
                runtime_guard
                    .begin(IsolationLevel::Serializable)
                    .with_execution_gate(
                        execution_gate.expect("automatic query acquired an execution gate"),
                    ),
            );
        }
        drop(checkpoint_load);
        let transaction = session
            .transaction
            .as_mut()
            .or(owned_transaction.as_mut())
            .expect("transaction was created");
        let runtime_guard = runtime.lock().await;
        transaction.begin_statement(runtime_guard.committed_sequence)?;
        let catalog = self.catalog.read().await;
        let result = crate::query::execute(
            &catalog,
            &session.database_name,
            &runtime_guard,
            transaction,
            query,
            parameters,
            cancellation,
        );
        drop(catalog);
        drop(runtime_guard);
        if owned_transaction.is_some() {
            drop(owned_transaction);
            self.evict_checkpoint_rows_if_idle(session.database_id)
                .await?;
        }
        result
    }

    async fn analyze(
        &self,
        session: &Session,
        analyze: &AnalyzeStatement,
    ) -> EngineResult<StatementResult> {
        let _ddl_guard = self.ddl_lock.lock().await;
        let mut next = self.catalog.read().await.clone();
        let database = next.database(&session.database_name)?;
        let targets = if let Some(name) = &analyze.table {
            let table = resolve_table(&next, &session.database_name, name)?.clone();
            let columns = if analyze.columns.is_empty() {
                table
                    .columns
                    .iter()
                    .map(|column| column.name.clone())
                    .collect()
            } else {
                analyze
                    .columns
                    .iter()
                    .map(|column| {
                        column_index(&table, &column.value)
                            .map(|index| table.columns[index].name.clone())
                    })
                    .collect::<EngineResult<Vec<_>>>()?
            };
            vec![(table, columns)]
        } else {
            if !analyze.columns.is_empty() {
                return Err(EngineError::new(
                    "42601",
                    "ANALYZE column list requires a table",
                ));
            }
            database
                .schemas
                .values()
                .flat_map(|schema| schema.tables.values())
                .cloned()
                .map(|table| {
                    let columns = table
                        .columns
                        .iter()
                        .map(|column| column.name.clone())
                        .collect();
                    (table, columns)
                })
                .collect()
        };
        let checkpoint_load = self.pin_checkpoint_load(session.database_id);
        for (table, _) in &targets {
            self.ensure_table_loaded(session.database_id, table.id)
                .await?;
        }

        let runtime = self.runtime(session.database_id).await?;
        let runtime = runtime.lock().await;
        let analyzed_sequence = runtime.committed_sequence;
        let mut updates = Vec::with_capacity(targets.len());
        for (table, columns) in &targets {
            let rows = runtime
                .scan_latest(table.id, &[])
                .into_iter()
                .map(|(_, row)| normalize_row(table, row))
                .collect::<EngineResult<Vec<_>>>()?;
            let statistics = analyze_table_statistics(table, &rows, columns, analyzed_sequence)?;
            updates.push((table.id, statistics));
        }
        std::mem::drop(runtime);
        drop(checkpoint_load);
        self.evict_checkpoint_rows_if_idle(session.database_id)
            .await?;

        let database = next.database_mut(&session.database_name)?;
        for (table_id, statistics) in updates {
            let table = database
                .schemas
                .values_mut()
                .flat_map(|schema| schema.tables.values_mut())
                .find(|table| table.id == table_id)
                .ok_or_else(|| EngineError::new("XX001", "ANALYZE table disappeared"))?;
            table.statistics = statistics;
        }
        if let Some(durable) = &self.durable {
            durable.commit_catalog(&next).await?;
        }
        *self.catalog.write().await = next;
        Ok(command(
            "ANALYZE",
            u64::try_from(targets.len())
                .map_err(|_| EngineError::new("22003", "table count is out of range"))?,
        ))
    }

    async fn create_user(&self, create: &newerdb_sql::CreateUser) -> EngineResult<StatementResult> {
        if create.password.is_empty() {
            return Err(EngineError::new("22023", "user password cannot be empty"));
        }
        let password_hash = crate::hash_password(&create.password)?;
        let _ddl_guard = self.ddl_lock.lock().await;
        let mut next = self.catalog.read().await.clone();
        let username = create.name.value.to_uppercase();
        if next.users.contains_key(&username) {
            if create.if_not_exists {
                return Ok(command("CREATE USER", 0));
            }
            return Err(EngineError::new("42710", "user already exists"));
        }
        if next.roles.contains_key(&username) {
            return Err(EngineError::new(
                "42710",
                "an authorization identifier already uses this name",
            ));
        }
        next.create_user(&username, password_hash)?;
        self.publish_catalog(next).await?;
        Ok(command("CREATE USER", 0))
    }

    async fn drop_user(
        &self,
        session: &Session,
        drop: &newerdb_sql::DropUser,
    ) -> EngineResult<StatementResult> {
        let username = drop.name.value.to_uppercase();
        if username == session.username {
            return Err(EngineError::new("55006", "cannot drop the current user"));
        }
        let _ddl_guard = self.ddl_lock.lock().await;
        let _transaction_barrier = self.transaction_gate.clone().write_owned().await;
        let mut next = self.catalog.read().await.clone();
        if next.users.remove(&username).is_none() {
            if drop.if_exists {
                return Ok(command("DROP USER", 0));
            }
            return Err(EngineError::new("42704", "user does not exist"));
        }
        self.publish_catalog(next).await?;
        Ok(command("DROP USER", 0))
    }

    async fn create_role(&self, create: &newerdb_sql::CreateRole) -> EngineResult<StatementResult> {
        let role = create.name.value.to_uppercase();
        let _ddl_guard = self.ddl_lock.lock().await;
        let mut next = self.catalog.read().await.clone();
        if next.roles.contains_key(&role) {
            if create.if_not_exists {
                return Ok(command("CREATE ROLE", 0));
            }
            return Err(EngineError::new("42710", "role already exists"));
        }
        if next.users.contains_key(&role) {
            return Err(EngineError::new(
                "42710",
                "an authorization identifier already uses this name",
            ));
        }
        next.create_role(&role)?;
        self.publish_catalog(next).await?;
        Ok(command("CREATE ROLE", 0))
    }

    async fn drop_role(&self, drop: &newerdb_sql::DropRole) -> EngineResult<StatementResult> {
        let role = drop.name.value.to_uppercase();
        let _ddl_guard = self.ddl_lock.lock().await;
        let mut next = self.catalog.read().await.clone();
        if !next.roles.contains_key(&role) {
            if drop.if_exists {
                return Ok(command("DROP ROLE", 0));
            }
            return Err(EngineError::new("42704", "role does not exist"));
        }
        if next.users.values().any(|user| user.roles.contains(&role)) {
            return Err(EngineError::new("2BP01", "role is still granted to a user"));
        }
        next.roles.remove(&role);
        self.publish_catalog(next).await?;
        Ok(command("DROP ROLE", 0))
    }

    async fn publish_catalog(&self, next: Catalog) -> EngineResult<()> {
        if let Some(durable) = &self.durable {
            durable.commit_catalog(&next).await?;
        }
        *self.catalog.write().await = next;
        Ok(())
    }

    async fn grant_privileges(
        &self,
        session: &Session,
        grant: &newerdb_sql::GrantStatement,
    ) -> EngineResult<StatementResult> {
        let _ddl_guard = self.ddl_lock.lock().await;
        let mut next = self.catalog.read().await.clone();
        let object = grant_object_key(&next, &session.database_name, &grant.object)?;
        let privileges = grant_privileges(&grant.privileges, &grant.object)?;
        for grantee in &grant.grantees {
            add_grants(
                &mut next,
                &grantee.value,
                &object,
                &privileges,
                grant.with_grant_option,
            )?;
        }
        self.publish_catalog(next).await?;
        Ok(command("GRANT", 0))
    }

    async fn revoke_privileges(
        &self,
        session: &Session,
        revoke: &newerdb_sql::RevokeStatement,
    ) -> EngineResult<StatementResult> {
        let _ddl_guard = self.ddl_lock.lock().await;
        let mut next = self.catalog.read().await.clone();
        let object = grant_object_key(&next, &session.database_name, &revoke.object)?;
        let privileges = grant_privileges(&revoke.privileges, &revoke.object)?;
        for grantee in &revoke.grantees {
            remove_grants(&mut next, &grantee.value, &object, &privileges)?;
        }
        self.publish_catalog(next).await?;
        Ok(command("REVOKE", 0))
    }

    async fn grant_roles(
        &self,
        grant: &newerdb_sql::GrantRoleStatement,
    ) -> EngineResult<StatementResult> {
        let _ddl_guard = self.ddl_lock.lock().await;
        let mut next = self.catalog.read().await.clone();
        for role in &grant.roles {
            let role = role.value.to_uppercase();
            if !next.roles.contains_key(&role) {
                return Err(EngineError::new(
                    "42704",
                    format!("role {role} does not exist"),
                ));
            }
            for grantee in &grant.grantees {
                next.users
                    .get_mut(&grantee.value.to_uppercase())
                    .ok_or_else(|| EngineError::new("42704", "grantee user does not exist"))?
                    .roles
                    .insert(role.clone());
            }
        }
        self.publish_catalog(next).await?;
        Ok(command("GRANT ROLE", 0))
    }

    async fn revoke_roles(
        &self,
        revoke: &newerdb_sql::RevokeRoleStatement,
    ) -> EngineResult<StatementResult> {
        let _ddl_guard = self.ddl_lock.lock().await;
        let mut next = self.catalog.read().await.clone();
        for role in &revoke.roles {
            let role = role.value.to_uppercase();
            if !next.roles.contains_key(&role) {
                return Err(EngineError::new(
                    "42704",
                    format!("role {role} does not exist"),
                ));
            }
            for grantee in &revoke.grantees {
                next.users
                    .get_mut(&grantee.value.to_uppercase())
                    .ok_or_else(|| EngineError::new("42704", "grantee user does not exist"))?
                    .roles
                    .remove(&role);
            }
        }
        self.publish_catalog(next).await?;
        Ok(command("REVOKE ROLE", 0))
    }

    async fn create_table(
        &self,
        session: &Session,
        create: &CreateTable,
        parameters: &[Value],
    ) -> EngineResult<StatementResult> {
        let (schema_name, table_name) = schema_and_object(&create.name)?;
        let definition = build_table_definition(create, parameters)?;
        let _ddl_guard = self.ddl_lock.lock().await;
        let mut next = self.catalog.read().await.clone();
        if create.if_not_exists
            && next
                .database(&session.database_name)?
                .schemas
                .get(&schema_name)
                .is_some_and(|schema| schema.tables.contains_key(&table_name))
        {
            return Ok(command("CREATE TABLE", 0));
        }
        let foreign_keys = resolve_foreign_keys(
            &next,
            &session.database_name,
            &schema_name,
            &table_name,
            &definition.columns,
            definition.foreign_keys,
        )?;
        let database = next.database_mut(&session.database_name)?;
        let schema = database.schemas.get_mut(&schema_name).ok_or_else(|| {
            EngineError::new("3F000", format!("schema {schema_name} does not exist"))
        })?;
        schema.create_table(
            &table_name,
            definition.columns,
            definition.primary_key,
            definition.unique_constraints,
            definition.checks,
            foreign_keys,
        )?;
        database.schema_version += 1;
        if let Some(durable) = &self.durable {
            durable.commit_catalog(&next).await?;
        }
        *self.catalog.write().await = next;
        Ok(command("CREATE TABLE", 0))
    }

    async fn drop_database(
        &self,
        session: &Session,
        drop: &newerdb_sql::DropDatabase,
    ) -> EngineResult<StatementResult> {
        if session.database_name.eq_ignore_ascii_case(&drop.name.value) {
            return Err(EngineError::new(
                "55006",
                "cannot drop the database used by the current session",
            ));
        }
        let _ddl_guard = self.ddl_lock.lock().await;
        let _transaction_barrier = self.transaction_gate.clone().write_owned().await;
        let mut next = self.catalog.read().await.clone();
        let name = drop.name.value.to_uppercase();
        let Some(database) = next.databases.remove(&name) else {
            if drop.if_exists {
                return Ok(command("DROP DATABASE", 0));
            }
            return Err(EngineError::new(
                "3D000",
                format!("database {name} does not exist"),
            ));
        };
        if let Some(durable) = &self.durable {
            durable.commit_catalog(&next).await?;
        }
        *self.catalog.write().await = next;
        self.runtimes.write().await.remove(&database.id);
        self.commit_queues.write().await.remove(&database.id);
        Ok(command("DROP DATABASE", 0))
    }

    async fn drop_schema(
        &self,
        session: &Session,
        drop: &newerdb_sql::DropSchema,
    ) -> EngineResult<StatementResult> {
        let name = drop.name.value.to_uppercase();
        if name == "PUBLIC" {
            return Err(EngineError::new("2BP01", "PUBLIC schema cannot be dropped"));
        }
        let _ddl_guard = self.ddl_lock.lock().await;
        let _transaction_barrier = self.transaction_gate.clone().write_owned().await;
        let mut next = self.catalog.read().await.clone();
        let database = next.database_mut(&session.database_name)?;
        let Some(schema) = database.schemas.get(&name) else {
            if drop.if_exists {
                return Ok(command("DROP SCHEMA", 0));
            }
            return Err(EngineError::new(
                "3F000",
                format!("schema {name} does not exist"),
            ));
        };
        if !drop.cascade && !schema.tables.is_empty() {
            return Err(EngineError::new(
                "2BP01",
                "schema is not empty; use CASCADE",
            ));
        }
        let table_ids = schema
            .tables
            .values()
            .map(|table| table.id)
            .collect::<Vec<_>>();
        database.schemas.remove(&name);
        database.schema_version += 1;
        if let Some(durable) = &self.durable {
            durable.commit_catalog(&next).await?;
        }
        *self.catalog.write().await = next;
        let runtime = self.runtime(session.database_id).await?;
        let mut runtime = runtime.lock().await;
        for table_id in &table_ids {
            runtime.drop_table_data(*table_id);
        }
        std::mem::drop(runtime);
        if let Some(durable) = &self.durable {
            for table_id in table_ids {
                durable
                    .remove_checkpoint_table(session.database_id, table_id)
                    .await;
            }
        }
        Ok(command("DROP SCHEMA", 0))
    }

    async fn drop_table(
        &self,
        session: &Session,
        drop: &newerdb_sql::DropTable,
    ) -> EngineResult<StatementResult> {
        let (schema_name, table_name) = schema_and_object(&drop.name)?;
        let _ddl_guard = self.ddl_lock.lock().await;
        let _transaction_barrier = self.transaction_gate.clone().write_owned().await;
        let mut next = self.catalog.read().await.clone();
        let database = next.database(&session.database_name)?;
        let Some(target) = database
            .schemas
            .get(&schema_name)
            .and_then(|schema| schema.tables.get(&table_name))
        else {
            if drop.if_exists {
                return Ok(command("DROP TABLE", 0));
            }
            return Err(EngineError::new(
                "42P01",
                format!("table {schema_name}.{table_name} does not exist"),
            ));
        };
        let target_id = target.id;
        let referenced = database
            .schemas
            .values()
            .flat_map(|schema| schema.tables.values())
            .any(|table| {
                table
                    .foreign_keys
                    .iter()
                    .any(|foreign_key| foreign_key.referenced_table == target_id)
            });
        if referenced && !drop.cascade {
            return Err(EngineError::new(
                "2BP01",
                "table is referenced by a foreign key; use CASCADE",
            ));
        }
        let database = next.database_mut(&session.database_name)?;
        if drop.cascade {
            for table in database
                .schemas
                .values_mut()
                .flat_map(|schema| schema.tables.values_mut())
            {
                table
                    .foreign_keys
                    .retain(|foreign_key| foreign_key.referenced_table != target_id);
            }
        }
        database
            .schemas
            .get_mut(&schema_name)
            .expect("schema was resolved")
            .tables
            .remove(&table_name);
        database.schema_version += 1;
        if let Some(durable) = &self.durable {
            durable.commit_catalog(&next).await?;
        }
        *self.catalog.write().await = next;
        self.runtime(session.database_id)
            .await?
            .lock()
            .await
            .drop_table_data(target_id);
        if let Some(durable) = &self.durable {
            durable
                .remove_checkpoint_table(session.database_id, target_id)
                .await;
        }
        Ok(command("DROP TABLE", 0))
    }

    async fn alter_table(
        &self,
        session: &Session,
        alter: &newerdb_sql::AlterTable,
        parameters: &[Value],
    ) -> EngineResult<StatementResult> {
        let (schema_name, table_name) = schema_and_object(&alter.name)?;
        let _ddl_guard = self.ddl_lock.lock().await;
        let _transaction_barrier = if matches!(
            alter.action,
            newerdb_sql::AlterTableAction::RenameTable { .. }
        ) {
            Some(self.transaction_gate.clone().write_owned().await)
        } else {
            None
        };
        let mut next = self.catalog.read().await.clone();
        let database = next.database_mut(&session.database_name)?;
        let schema = database.schemas.get_mut(&schema_name).ok_or_else(|| {
            EngineError::new("3F000", format!("schema {schema_name} does not exist"))
        })?;
        match &alter.action {
            newerdb_sql::AlterTableAction::AddColumn {
                if_not_exists,
                column,
            } => {
                let table = schema.tables.get_mut(&table_name).ok_or_else(|| {
                    EngineError::new(
                        "42P01",
                        format!("table {schema_name}.{table_name} does not exist"),
                    )
                })?;
                if table
                    .columns
                    .iter()
                    .any(|existing| existing.name.eq_ignore_ascii_case(&column.name.value))
                {
                    if *if_not_exists {
                        return Ok(command("ALTER TABLE", 0));
                    }
                    return Err(EngineError::new("42701", "column already exists"));
                }
                let definition = online_column_definition(column, parameters)?;
                table.columns.push(definition);
                table.schema_version += 1;
            }
            newerdb_sql::AlterTableAction::RenameTable { new_name } => {
                let new_name = new_name.value.to_uppercase();
                if schema.tables.contains_key(&new_name) {
                    return Err(EngineError::new(
                        "42P07",
                        "target table name already exists",
                    ));
                }
                let mut table = schema.tables.remove(&table_name).ok_or_else(|| {
                    EngineError::new(
                        "42P01",
                        format!("table {schema_name}.{table_name} does not exist"),
                    )
                })?;
                table.name.clone_from(&new_name);
                table.schema_version += 1;
                schema.tables.insert(new_name, table);
            }
            _ => {
                return Err(EngineError::feature_not_supported(
                    "this ALTER TABLE action is not online-safe in this build",
                ));
            }
        }
        database.schema_version += 1;
        if let Some(durable) = &self.durable {
            durable.commit_catalog(&next).await?;
        }
        *self.catalog.write().await = next;
        Ok(command("ALTER TABLE", 0))
    }

    async fn resume_pending_index_builds(&self) -> EngineResult<()> {
        let builds = self
            .catalog
            .read()
            .await
            .databases
            .values()
            .flat_map(|database| {
                database.schemas.values().flat_map(move |schema| {
                    schema.tables.values().flat_map(move |table| {
                        table
                            .indexes
                            .values()
                            .filter(|index| {
                                matches!(index.state, IndexState::Building | IndexState::CatchingUp)
                            })
                            .map(move |index| (database.id, table.id, index.id))
                    })
                })
            })
            .collect::<Vec<_>>();
        if builds.is_empty() {
            return Ok(());
        }
        let _ddl_guard = self.ddl_lock.lock().await;
        for (database_id, table_id, index_id) in builds {
            if let Err(error) = self
                .finish_index_build(database_id, table_id, index_id)
                .await
            {
                if error.sqlstate == "23505" {
                    self.remove_failed_index(database_id, table_id, index_id)
                        .await?;
                } else {
                    return Err(error);
                }
            }
        }
        Ok(())
    }

    async fn remove_failed_index(
        &self,
        database_id: Uuid,
        table_id: Uuid,
        index_id: Uuid,
    ) -> EngineResult<()> {
        let mut next = self.catalog.read().await.clone();
        let database = database_by_id_mut(&mut next, database_id)?;
        {
            let table = table_by_id_mut(database, table_id)?;
            table
                .indexes
                .retain(|_, index| index.id != index_id || index.state != IndexState::Failed);
            table.schema_version = table
                .schema_version
                .checked_add(1)
                .ok_or_else(|| EngineError::new("XX001", "table schema version overflow"))?;
        }
        database.schema_version = database
            .schema_version
            .checked_add(1)
            .ok_or_else(|| EngineError::new("XX001", "database schema version overflow"))?;
        if let Some(durable) = &self.durable {
            durable.commit_catalog(&next).await?;
        }
        *self.catalog.write().await = next;
        Ok(())
    }

    async fn finish_index_build(
        &self,
        database_id: Uuid,
        table_id: Uuid,
        index_id: Uuid,
    ) -> EngineResult<()> {
        let checkpoint_load = self.pin_checkpoint_load(database_id);
        self.ensure_table_loaded(database_id, table_id).await?;

        let mut catching_up = self.catalog.read().await.clone();
        let database = database_by_id_mut(&mut catching_up, database_id)?;
        let table = table_by_id_mut(database, table_id)?;
        let index = table
            .indexes
            .values_mut()
            .find(|index| index.id == index_id)
            .ok_or_else(|| EngineError::new("42704", "index build does not exist"))?;
        if index.state == IndexState::Building {
            index.state = IndexState::CatchingUp;
            if let Some(durable) = &self.durable {
                durable.commit_catalog(&catching_up).await?;
            }
            *self.catalog.write().await = catching_up;
        } else if index.state != IndexState::CatchingUp {
            return Ok(());
        }

        let _transaction_barrier = self.transaction_gate.clone().write_owned().await;
        let runtime = self.runtime(database_id).await?;
        let runtime = runtime.lock().await;
        let mut completed = self.catalog.read().await.clone();
        let (unique, columns) = {
            let database = completed
                .databases
                .values()
                .find(|database| database.id == database_id)
                .ok_or_else(|| EngineError::new("3D000", "database does not exist"))?;
            let table = table_by_id(database, table_id)?;
            let index = table
                .indexes
                .values()
                .find(|index| index.id == index_id)
                .ok_or_else(|| EngineError::new("42704", "index build does not exist"))?;
            (index.unique, index.columns.clone())
        };
        let validation = unique
            .then(|| {
                let database = completed
                    .databases
                    .values()
                    .find(|database| database.id == database_id)
                    .expect("index database was resolved");
                validate_existing_unique(table_by_id(database, table_id)?, &columns, &runtime)
            })
            .transpose();
        let database = database_by_id_mut(&mut completed, database_id)?;
        {
            let table = table_by_id_mut(database, table_id)?;
            let index = table
                .indexes
                .values_mut()
                .find(|index| index.id == index_id)
                .ok_or_else(|| EngineError::new("42704", "index build does not exist"))?;
            index.state = if validation.is_ok() {
                IndexState::Ready
            } else {
                IndexState::Failed
            };
            if validation.is_ok()
                && index.enforces_unique
                && !table
                    .unique_constraints
                    .iter()
                    .any(|constraint| same_column_list(constraint, &columns))
            {
                table.unique_constraints.push(columns);
            }
            table.schema_version = table
                .schema_version
                .checked_add(1)
                .ok_or_else(|| EngineError::new("XX001", "table schema version overflow"))?;
        }
        database.schema_version = database
            .schema_version
            .checked_add(1)
            .ok_or_else(|| EngineError::new("XX001", "database schema version overflow"))?;
        if let Some(durable) = &self.durable {
            durable.commit_catalog(&completed).await?;
        }
        *self.catalog.write().await = completed;
        drop(runtime);
        drop(checkpoint_load);
        self.evict_checkpoint_rows_if_idle(database_id).await?;
        validation.map(|_| ())
    }

    async fn create_index(
        &self,
        session: &Session,
        create: &newerdb_sql::CreateIndex,
    ) -> EngineResult<StatementResult> {
        if create.predicate.is_some() {
            return Err(EngineError::feature_not_supported("partial indexes"));
        }
        let (table_schema, _) = schema_and_object(&create.table)?;
        let index_name = create
            .name
            .last()
            .ok_or_else(|| EngineError::new("42601", "index name is empty"))?
            .value
            .clone();
        let index_schema = match create.name.parts.as_slice() {
            [_] => table_schema,
            [schema, _] => schema.value.clone(),
            _ => {
                return Err(EngineError::feature_not_supported("three-part index names"));
            }
        };
        let _ddl_guard = self.ddl_lock.lock().await;
        let mut next = self.catalog.read().await.clone();
        let table = resolve_table(&next, &session.database_name, &create.table)?;
        if table.indexes.contains_key(&index_name) {
            if create.if_not_exists {
                return Ok(command("CREATE INDEX", 0));
            }
            return Err(EngineError::new("42P07", "index already exists"));
        }
        let table_id = table.id;
        let columns = create
            .keys
            .iter()
            .map(|key| match &key.expression.kind {
                ExprKind::Identifier(identifier) => Ok(identifier.value.clone()),
                ExprKind::QualifiedName(name) => name
                    .last()
                    .map(|identifier| identifier.value.clone())
                    .ok_or_else(|| EngineError::new("42601", "index key is empty")),
                _ => Err(EngineError::feature_not_supported("expression index keys")),
            })
            .collect::<EngineResult<Vec<_>>>()?;
        if columns.is_empty() {
            return Err(EngineError::new(
                "42601",
                "index must contain at least one key",
            ));
        }
        for column in &columns {
            column_index(table, column)?;
        }
        let enforces_unique = create.unique
            && !table
                .unique_constraints
                .iter()
                .any(|constraint| same_column_list(constraint, &columns))
            && !same_column_list(&table.primary_key, &columns);
        let index_id = Uuid::now_v7();
        let database = next.database_mut(&session.database_name)?;
        let schema = database.schemas.get_mut(&index_schema).ok_or_else(|| {
            EngineError::new("3F000", format!("schema {index_schema} does not exist"))
        })?;
        let table = schema
            .tables
            .values_mut()
            .find(|table| table.id == table_id)
            .ok_or_else(|| EngineError::new("42P01", "indexed table does not exist"))?;
        table.indexes.insert(
            index_name.clone(),
            IndexCatalog {
                id: index_id,
                name: index_name,
                columns,
                unique: create.unique,
                enforces_unique,
                state: IndexState::Building,
            },
        );
        table.schema_version += 1;
        database.schema_version += 1;
        if let Some(durable) = &self.durable {
            durable.commit_catalog(&next).await?;
        }
        *self.catalog.write().await = next;
        if let Err(error) = self
            .finish_index_build(session.database_id, table_id, index_id)
            .await
        {
            if error.sqlstate == "23505" {
                self.remove_failed_index(session.database_id, table_id, index_id)
                    .await?;
            }
            return Err(error);
        }
        Ok(command("CREATE INDEX", 0))
    }

    async fn drop_index(
        &self,
        session: &Session,
        drop: &newerdb_sql::DropIndex,
    ) -> EngineResult<StatementResult> {
        let (schema_name, index_name) = schema_and_object(&drop.name)?;
        let _ddl_guard = self.ddl_lock.lock().await;
        let _transaction_barrier = self.transaction_gate.clone().write_owned().await;
        let mut next = self.catalog.read().await.clone();
        let database = next.database_mut(&session.database_name)?;
        let schema = database.schemas.get_mut(&schema_name).ok_or_else(|| {
            EngineError::new("3F000", format!("schema {schema_name} does not exist"))
        })?;
        let Some(table) = schema
            .tables
            .values_mut()
            .find(|table| table.indexes.contains_key(&index_name))
        else {
            if drop.if_exists {
                return Ok(command("DROP INDEX", 0));
            }
            return Err(EngineError::new("42704", "index does not exist"));
        };
        let index = table
            .indexes
            .remove(&index_name)
            .expect("index was resolved");
        if index.enforces_unique {
            table
                .unique_constraints
                .retain(|constraint| !same_column_list(constraint, &index.columns));
        }
        table.schema_version += 1;
        database.schema_version += 1;
        if let Some(durable) = &self.durable {
            durable.commit_catalog(&next).await?;
        }
        *self.catalog.write().await = next;
        Ok(command("DROP INDEX", 0))
    }

    async fn create_view(
        &self,
        session: &Session,
        create: &newerdb_sql::CreateView,
    ) -> EngineResult<StatementResult> {
        let (schema_name, view_name) = schema_and_object(&create.name)?;
        let mut column_names = HashSet::new();
        for column in &create.columns {
            if !column_names.insert(column.value.to_uppercase()) {
                return Err(EngineError::new("42701", "duplicate view column name"));
            }
        }
        let _ddl_guard = self.ddl_lock.lock().await;
        let mut next = self.catalog.read().await.clone();
        let database = next.database_mut(&session.database_name)?;
        let schema = database.schemas.get_mut(&schema_name).ok_or_else(|| {
            EngineError::new("3F000", format!("schema {schema_name} does not exist"))
        })?;
        if schema.tables.contains_key(&view_name) {
            return Err(EngineError::new(
                "42P07",
                "a table already uses the view name",
            ));
        }
        if schema.views.contains_key(&view_name) && !create.or_replace {
            return Err(EngineError::new("42P07", "view already exists"));
        }
        let id = schema
            .views
            .get(&view_name)
            .map_or_else(Uuid::now_v7, |view| view.id);
        schema.views.insert(
            view_name.clone(),
            ViewCatalog {
                id,
                name: view_name,
                columns: create
                    .columns
                    .iter()
                    .map(|column| column.value.clone())
                    .collect(),
                query: (*create.query).clone(),
            },
        );
        database.schema_version += 1;
        if let Some(durable) = &self.durable {
            durable.commit_catalog(&next).await?;
        }
        *self.catalog.write().await = next;
        Ok(command("CREATE VIEW", 0))
    }

    async fn drop_view(
        &self,
        session: &Session,
        drop: &newerdb_sql::DropView,
    ) -> EngineResult<StatementResult> {
        let (schema_name, view_name) = schema_and_object(&drop.name)?;
        let _ddl_guard = self.ddl_lock.lock().await;
        let mut next = self.catalog.read().await.clone();
        let database = next.database_mut(&session.database_name)?;
        let schema = database.schemas.get_mut(&schema_name).ok_or_else(|| {
            EngineError::new("3F000", format!("schema {schema_name} does not exist"))
        })?;
        if schema.views.remove(&view_name).is_none() {
            if drop.if_exists {
                return Ok(command("DROP VIEW", 0));
            }
            return Err(EngineError::new("42P01", "view does not exist"));
        }
        database.schema_version += 1;
        if let Some(durable) = &self.durable {
            durable.commit_catalog(&next).await?;
        }
        *self.catalog.write().await = next;
        Ok(command("DROP VIEW", 0))
    }

    async fn create_trigger(
        &self,
        session: &Session,
        create: &CreateTrigger,
    ) -> EngineResult<StatementResult> {
        if create.granularity != TriggerGranularity::Row {
            return Err(EngineError::feature_not_supported(
                "only FOR EACH ROW triggers are supported",
            ));
        }
        validate_trigger_definition(create)?;
        let (table_schema, table_name) = schema_and_object(&create.table)?;
        let (trigger_schema, trigger_name) = trigger_schema_and_name(&create.name, &table_schema)?;
        if trigger_schema != table_schema {
            return Err(EngineError::new(
                "3F000",
                "trigger and target table must use the same schema",
            ));
        }
        let _ddl_guard = self.ddl_lock.lock().await;
        let mut next = self.catalog.read().await.clone();
        let database = next.database_mut(&session.database_name)?;
        let creation_sequence = database.schema_version.saturating_add(1);
        let schema = database.schemas.get_mut(&table_schema).ok_or_else(|| {
            EngineError::new("3F000", format!("schema {table_schema} does not exist"))
        })?;
        if schema
            .tables
            .values()
            .any(|table| table.triggers.contains_key(&trigger_name))
        {
            return Err(EngineError::new("42710", "trigger already exists"));
        }
        let table = schema.tables.get_mut(&table_name).ok_or_else(|| {
            EngineError::new(
                "42P01",
                format!("table {table_schema}.{table_name} does not exist"),
            )
        })?;
        for event in &create.events {
            if let TriggerEvent::Update { columns } = event {
                for column in columns {
                    column_index(table, &column.value)?;
                }
            }
        }
        table.triggers.insert(
            trigger_name.clone(),
            TriggerCatalog {
                id: Uuid::now_v7(),
                name: trigger_name,
                creation_sequence,
                definition: create.clone(),
            },
        );
        table.schema_version += 1;
        database.schema_version = creation_sequence;
        if let Some(durable) = &self.durable {
            durable.commit_catalog(&next).await?;
        }
        *self.catalog.write().await = next;
        Ok(command("CREATE TRIGGER", 0))
    }

    async fn drop_trigger(
        &self,
        session: &Session,
        drop: &DropTrigger,
    ) -> EngineResult<StatementResult> {
        let (schema_name, trigger_name) = schema_and_object(&drop.name)?;
        let _ddl_guard = self.ddl_lock.lock().await;
        let mut next = self.catalog.read().await.clone();
        let database = next.database_mut(&session.database_name)?;
        let schema = database.schemas.get_mut(&schema_name).ok_or_else(|| {
            EngineError::new("3F000", format!("schema {schema_name} does not exist"))
        })?;
        let Some(table) = schema
            .tables
            .values_mut()
            .find(|table| table.triggers.contains_key(&trigger_name))
        else {
            if drop.if_exists {
                return Ok(command("DROP TRIGGER", 0));
            }
            return Err(EngineError::new("42704", "trigger does not exist"));
        };
        table.triggers.remove(&trigger_name);
        table.schema_version += 1;
        database.schema_version += 1;
        if let Some(durable) = &self.durable {
            durable.commit_catalog(&next).await?;
        }
        *self.catalog.write().await = next;
        Ok(command("DROP TRIGGER", 0))
    }

    fn reject_ddl_transaction(session: &Session) -> EngineResult<()> {
        if session.transaction.is_some() {
            return Err(EngineError::feature_not_supported(
                "transactional DDL is not implemented yet",
            ));
        }
        Ok(())
    }
}

fn restore_checkpoint_blocks(
    runtime: &mut DatabaseRuntime,
    table_id: Uuid,
    blocks: Vec<LoadedCheckpointBlock>,
) -> EngineResult<()> {
    for block in blocks {
        runtime.restore_checkpoint_entries(
            table_id,
            block.sequence,
            block
                .rows
                .into_iter()
                .map(|(key, row)| (key, Some(row)))
                .chain(block.tombstones.into_iter().map(|key| (key, None))),
        )?;
    }
    Ok(())
}

fn checkpoint_tables(
    database: &DatabaseCatalog,
    runtime: &DatabaseRuntime,
    base_sequence: u64,
    full_table_ids: &HashSet<Uuid>,
) -> EngineResult<Vec<CheckpointTable>> {
    let mut full_rows = runtime.checkpoint_rows();
    let mut changes = runtime.checkpoint_changes_after(base_sequence);
    database
        .schemas
        .values()
        .flat_map(|schema| schema.tables.values())
        .map(|table| {
            let indexes = table
                .indexes
                .values()
                .filter(|index| index.state == IndexState::Ready)
                .map(|index| {
                    Ok(CheckpointIndex {
                        index_id: index.id,
                        column_positions: index
                            .columns
                            .iter()
                            .map(|column| column_index(table, column))
                            .collect::<EngineResult<Vec<_>>>()?,
                    })
                })
                .collect::<EngineResult<Vec<_>>>()?;
            let full_rows = full_table_ids
                .contains(&table.id)
                .then(|| {
                    full_rows
                        .remove(&table.id)
                        .unwrap_or_default()
                        .into_iter()
                        .map(|(key, row)| normalize_row(table, row).map(|row| (key, row)))
                        .collect::<EngineResult<Vec<_>>>()
                })
                .transpose()?;
            let changes = changes
                .remove(&table.id)
                .unwrap_or_default()
                .into_iter()
                .map(|(key, row)| {
                    row.map(|row| normalize_row(table, row))
                        .transpose()
                        .map(|row| (key, row))
                })
                .collect::<EngineResult<Vec<_>>>()?;
            Ok(CheckpointTable {
                table_id: table.id,
                full_rows,
                changes,
                indexes,
            })
        })
        .collect()
}

async fn run_commit_worker(
    context: CommitWorkerContext,
    mut receiver: mpsc::Receiver<CommitRequest>,
) {
    while let Some(first) = receiver.recv().await {
        let mut requests = Vec::with_capacity(GROUP_COMMIT_MAX_TRANSACTIONS);
        requests.push(first);
        tokio::time::sleep(GROUP_COMMIT_DELAY).await;
        while requests.len() < GROUP_COMMIT_MAX_TRANSACTIONS {
            let Ok(request) = receiver.try_recv() else {
                break;
            };
            requests.push(request);
        }
        process_commit_batch(&context, requests).await;
    }
}

async fn process_commit_batch(context: &CommitWorkerContext, requests: Vec<CommitRequest>) {
    let mut runtime = context.runtime.lock().await;
    let catalog = context.catalog.read().await.clone();
    let base_sequence = runtime.committed_sequence;
    let mut staged_mutations = Vec::new();
    let mut accepted = Vec::new();

    for request in requests {
        match prepare_commit_request(
            context.database_id,
            &catalog,
            &runtime,
            &staged_mutations,
            request,
        ) {
            CommitRequestOutcome::Accepted(commit) => {
                staged_mutations.extend(commit.transaction.mutations.iter().cloned());
                accepted.push(commit);
            }
            CommitRequestOutcome::ReadOnly(response) => {
                let _ = response.send(Ok(base_sequence));
            }
            CommitRequestOutcome::Rejected { response, error } => {
                let _ = response.send(Err(error));
            }
        }
    }

    if accepted.is_empty() {
        if let Some(durable) = &context.durable {
            durable
                .evict_checkpoint_rows_if_idle(context.database_id, &mut runtime)
                .await;
        }
        return;
    }
    let transaction_count = accepted.len();
    let sequence = if let Some(durable) = &context.durable {
        durable
            .commit_database_transactions(
                context.database_id,
                accepted
                    .iter()
                    .map(|commit| commit.wal_transaction.clone())
                    .collect(),
            )
            .await
    } else {
        runtime
            .committed_sequence
            .checked_add(1)
            .ok_or_else(|| EngineError::new("XX001", "commit sequence overflow"))
    };
    let result = match sequence {
        Ok(sequence) => {
            if context.durable.is_some() {
                context.metrics.record_wal_batch(transaction_count);
            }
            match runtime.apply(sequence, &staged_mutations) {
                Ok(()) => Ok(sequence),
                Err(error) => {
                    if let Some(durable) = &context.durable {
                        durable.fence().await;
                    }
                    Err(error)
                }
            }
        }
        Err(error) => Err(error),
    };
    for commit in accepted {
        debug_assert!(!commit.transaction.mutations.is_empty());
        let _ = commit.response.send(result.clone());
    }
    if let Some(durable) = &context.durable {
        durable
            .evict_checkpoint_rows_if_idle(context.database_id, &mut runtime)
            .await;
    }
}

fn prepare_commit_request(
    database_id: Uuid,
    catalog: &Catalog,
    runtime: &DatabaseRuntime,
    staged_mutations: &[Mutation],
    request: CommitRequest,
) -> CommitRequestOutcome {
    let CommitRequest {
        transaction,
        response,
    } = request;
    if let Err(error) = runtime.validate(&transaction) {
        return CommitRequestOutcome::Rejected { response, error };
    }
    if transaction_conflicts_with_batch(&transaction, staged_mutations) {
        return CommitRequestOutcome::Rejected {
            response,
            error: EngineError::serialization_failure(
                "transaction conflicts with an earlier transaction in the same commit batch",
            ),
        };
    }
    let mut staged_transaction = transaction.clone();
    staged_transaction.mutations.clear();
    staged_transaction
        .mutations
        .extend_from_slice(staged_mutations);
    staged_transaction
        .mutations
        .extend(transaction.mutations.iter().cloned());
    if let Err(error) =
        validate_commit_constraints(catalog, database_id, runtime, &staged_transaction)
    {
        return CommitRequestOutcome::Rejected { response, error };
    }
    if transaction.mutations.is_empty() {
        return CommitRequestOutcome::ReadOnly(response);
    }
    let index_mutations =
        match build_index_mutations(catalog, database_id, runtime, &transaction.mutations) {
            Ok(mutations) => mutations,
            Err(error) => return CommitRequestOutcome::Rejected { response, error },
        };
    let row_mutations = match transaction
        .mutations
        .iter()
        .map(crate::durable::encode_mutation)
        .collect::<EngineResult<Vec<_>>>()
    {
        Ok(mutations) => mutations,
        Err(error) => return CommitRequestOutcome::Rejected { response, error },
    };
    let transaction_id = transaction.id.to_string();
    CommitRequestOutcome::Accepted(AcceptedCommit {
        wal_transaction: WalTransaction {
            transaction_id,
            row_mutations,
            index_mutations,
            committed_at_ms: Utc::now().timestamp_millis(),
        },
        transaction,
        response,
    })
}

fn transaction_conflicts_with_batch(transaction: &Transaction, staged: &[Mutation]) -> bool {
    staged.iter().any(|mutation| {
        transaction.mutations.iter().any(|candidate| {
            candidate.table_id() == mutation.table_id() && candidate.key() == mutation.key()
        }) || (transaction.isolation == IsolationLevel::Serializable
            && transaction
                .read_ranges
                .iter()
                .any(|range| range.contains(mutation.table_id(), mutation.key())))
    })
}

fn trigger_schema_and_name(
    name: &QualifiedName,
    default_schema: &str,
) -> EngineResult<(String, String)> {
    match name.parts.as_slice() {
        [trigger] => Ok((default_schema.to_owned(), trigger.value.clone())),
        [schema, trigger] => Ok((schema.value.clone(), trigger.value.clone())),
        _ => Err(EngineError::feature_not_supported(
            "three-part trigger names",
        )),
    }
}

fn check_statement_authorization(
    catalog: &Catalog,
    session: &Session,
    statement: &Statement,
) -> EngineResult<()> {
    if catalog.users.is_empty() || is_instance_admin(catalog, &session.username) {
        return Ok(());
    }
    let user = catalog
        .users
        .get(&session.username)
        .ok_or_else(|| EngineError::new("28000", "user is not authorized"))?;
    if user.disabled {
        return Err(EngineError::new("28000", "user is disabled"));
    }
    match &statement.kind {
        StatementKind::Select(query) => {
            require_query_privilege(catalog, session, query, crate::Privilege::Select)
        }
        StatementKind::Insert(insert) => {
            require_named_table_privilege(
                catalog,
                session,
                &insert.table,
                crate::Privilege::Insert,
            )?;
            if let InsertSource::Query(query) = &insert.source {
                require_query_privilege(catalog, session, query, crate::Privilege::Select)?;
            }
            Ok(())
        }
        StatementKind::Update(update) => {
            require_named_table_privilege(catalog, session, &update.table, crate::Privilege::Update)
        }
        StatementKind::Delete(delete) => {
            require_named_table_privilege(catalog, session, &delete.table, crate::Privilege::Delete)
        }
        StatementKind::Merge(merge) => {
            for privilege in [
                crate::Privilege::Insert,
                crate::Privilege::Update,
                crate::Privilege::Delete,
            ] {
                require_named_table_privilege(catalog, session, &merge.target, privilege)?;
            }
            for table_id in
                crate::query::table_ref_ids(catalog, &session.database_name, &merge.source)?
            {
                require_table_privilege(catalog, session, table_id, crate::Privilege::Select)?;
            }
            Ok(())
        }
        StatementKind::Analyze(analyze) => {
            if let Some(table) = &analyze.table {
                require_named_table_privilege(catalog, session, table, crate::Privilege::Select)
            } else {
                for table in catalog
                    .database(&session.database_name)?
                    .schemas
                    .values()
                    .flat_map(|schema| schema.tables.values())
                {
                    require_table_privilege(catalog, session, table.id, crate::Privilege::Select)?;
                }
                Ok(())
            }
        }
        StatementKind::Explain(explain) => {
            check_statement_authorization(catalog, session, &explain.statement)
        }
        StatementKind::Grant(grant) => {
            let object = grant_object_key(catalog, &session.database_name, &grant.object)?;
            let privileges = grant_privileges(&grant.privileges, &grant.object)?;
            if privileges
                .iter()
                .all(|privilege| has_grant_option(catalog, &session.username, &object, *privilege))
            {
                Ok(())
            } else {
                Err(EngineError::new(
                    "42501",
                    "grant option is required for every granted privilege",
                ))
            }
        }
        StatementKind::Begin(_)
        | StatementKind::Commit(_)
        | StatementKind::Rollback(_)
        | StatementKind::Savepoint(_)
        | StatementKind::Release(_) => Ok(()),
        _ => Err(EngineError::new(
            "42501",
            "instance administrator privilege is required",
        )),
    }
}

fn require_query_privilege(
    catalog: &Catalog,
    session: &Session,
    query: &Query,
    privilege: crate::Privilege,
) -> EngineResult<()> {
    for table_id in crate::query::table_ids(catalog, &session.database_name, query)? {
        require_table_privilege(catalog, session, table_id, privilege)?;
    }
    Ok(())
}

fn require_named_table_privilege(
    catalog: &Catalog,
    session: &Session,
    table: &QualifiedName,
    privilege: crate::Privilege,
) -> EngineResult<()> {
    let table_id = resolve_table(catalog, &session.database_name, table)?.id;
    require_table_privilege(catalog, session, table_id, privilege)
}

fn require_table_privilege(
    catalog: &Catalog,
    session: &Session,
    table_id: Uuid,
    privilege: crate::Privilege,
) -> EngineResult<()> {
    let database_id = catalog.database(&session.database_name)?.id;
    let object = format!("TABLE:{database_id}:{table_id}");
    if has_privilege(catalog, &session.username, &object, privilege) {
        return Ok(());
    }
    Err(EngineError::new(
        "42501",
        format!("{privilege:?} privilege is required on table"),
    ))
}

fn is_instance_admin(catalog: &Catalog, username: &str) -> bool {
    has_privilege(
        catalog,
        username,
        "INSTANCE",
        crate::Privilege::InstanceAdmin,
    )
}

fn has_privilege(
    catalog: &Catalog,
    username: &str,
    object: &str,
    privilege: crate::Privilege,
) -> bool {
    let Some(user) = catalog.users.get(&username.to_uppercase()) else {
        return false;
    };
    user.grants
        .iter()
        .chain(
            user.roles
                .iter()
                .filter_map(|role| catalog.roles.get(role))
                .flat_map(|role| role.grants.iter()),
        )
        .any(|grant| grant.object == object && grant.privilege == privilege)
}

fn has_grant_option(
    catalog: &Catalog,
    username: &str,
    object: &str,
    privilege: crate::Privilege,
) -> bool {
    let Some(user) = catalog.users.get(&username.to_uppercase()) else {
        return false;
    };
    user.grants
        .iter()
        .chain(
            user.roles
                .iter()
                .filter_map(|role| catalog.roles.get(role))
                .flat_map(|role| role.grants.iter()),
        )
        .any(|grant| {
            grant.object == object && grant.privilege == privilege && grant.with_grant_option
        })
}

fn grant_object_key(
    catalog: &Catalog,
    database_name: &str,
    object: &newerdb_sql::GrantObject,
) -> EngineResult<String> {
    match object {
        newerdb_sql::GrantObject::Database(name) => {
            let database = catalog.database(&name.value)?;
            Ok(format!("DATABASE:{}", database.id))
        }
        newerdb_sql::GrantObject::Schema(name) => {
            let database = catalog.database(database_name)?;
            let schema = database
                .schemas
                .get(&name.value)
                .ok_or_else(|| EngineError::new("3F000", "schema does not exist"))?;
            Ok(format!("SCHEMA:{}:{}", database.id, schema.id))
        }
        newerdb_sql::GrantObject::Table(name) => {
            let database = catalog.database(database_name)?;
            let table = resolve_table(catalog, database_name, name)?;
            Ok(format!("TABLE:{}:{}", database.id, table.id))
        }
        newerdb_sql::GrantObject::Sequence(_) | newerdb_sql::GrantObject::Function(_) => Err(
            EngineError::feature_not_supported("SEQUENCE and FUNCTION grants"),
        ),
    }
}

fn grant_privileges(
    privileges: &[newerdb_sql::Privilege],
    object: &newerdb_sql::GrantObject,
) -> EngineResult<Vec<crate::Privilege>> {
    let all = match object {
        newerdb_sql::GrantObject::Database(_) => {
            vec![crate::Privilege::Connect, crate::Privilege::Create]
        }
        newerdb_sql::GrantObject::Schema(_) => {
            vec![crate::Privilege::Usage, crate::Privilege::Create]
        }
        newerdb_sql::GrantObject::Table(_) => vec![
            crate::Privilege::Select,
            crate::Privilege::Insert,
            crate::Privilege::Update,
            crate::Privilege::Delete,
            crate::Privilege::References,
        ],
        newerdb_sql::GrantObject::Sequence(_) | newerdb_sql::GrantObject::Function(_) => {
            return Err(EngineError::feature_not_supported(
                "SEQUENCE and FUNCTION grants",
            ));
        }
    };
    let mut mapped = Vec::new();
    for privilege in privileges {
        let values = match privilege {
            newerdb_sql::Privilege::All => all.clone(),
            newerdb_sql::Privilege::Connect => vec![crate::Privilege::Connect],
            newerdb_sql::Privilege::Usage => vec![crate::Privilege::Usage],
            newerdb_sql::Privilege::Create => vec![crate::Privilege::Create],
            newerdb_sql::Privilege::Select => vec![crate::Privilege::Select],
            newerdb_sql::Privilege::Insert => vec![crate::Privilege::Insert],
            newerdb_sql::Privilege::Update => vec![crate::Privilege::Update],
            newerdb_sql::Privilege::Delete => vec![crate::Privilege::Delete],
            newerdb_sql::Privilege::References => vec![crate::Privilege::References],
            newerdb_sql::Privilege::Execute => vec![crate::Privilege::Execute],
        };
        for value in values {
            if !all.contains(&value) {
                return Err(EngineError::new(
                    "0LP01",
                    "privilege is not valid for this object type",
                ));
            }
            if !mapped.contains(&value) {
                mapped.push(value);
            }
        }
    }
    Ok(mapped)
}

fn add_grants(
    catalog: &mut Catalog,
    grantee: &str,
    object: &str,
    privileges: &[crate::Privilege],
    with_grant_option: bool,
) -> EngineResult<()> {
    let name = grantee.to_uppercase();
    let grants = if let Some(user) = catalog.users.get_mut(&name) {
        &mut user.grants
    } else if let Some(role) = catalog.roles.get_mut(&name) {
        &mut role.grants
    } else {
        return Err(EngineError::new("42704", "grantee does not exist"));
    };
    for privilege in privileges {
        if let Some(existing) = grants
            .iter_mut()
            .find(|grant| grant.object == object && grant.privilege == *privilege)
        {
            existing.with_grant_option |= with_grant_option;
        } else {
            grants.push(crate::catalog::Grant {
                object: object.to_owned(),
                privilege: *privilege,
                with_grant_option,
            });
        }
    }
    Ok(())
}

fn remove_grants(
    catalog: &mut Catalog,
    grantee: &str,
    object: &str,
    privileges: &[crate::Privilege],
) -> EngineResult<()> {
    let name = grantee.to_uppercase();
    let grants = if let Some(user) = catalog.users.get_mut(&name) {
        &mut user.grants
    } else if let Some(role) = catalog.roles.get_mut(&name) {
        &mut role.grants
    } else {
        return Err(EngineError::new("42704", "grantee does not exist"));
    };
    grants.retain(|grant| grant.object != object || !privileges.contains(&grant.privilege));
    Ok(())
}

fn validate_trigger_definition(create: &CreateTrigger) -> EngineResult<()> {
    if create.events.is_empty() {
        return Err(EngineError::new(
            "42601",
            "trigger requires at least one event",
        ));
    }
    let has_set_new = create
        .body
        .statements
        .iter()
        .any(|statement| matches!(statement, TriggerStatement::SetNew { .. }));
    if has_set_new
        && (create.timing != TriggerTiming::Before
            || create
                .events
                .iter()
                .any(|event| matches!(event, TriggerEvent::Delete)))
    {
        return Err(EngineError::new(
            "42601",
            "SET NEW is only valid in BEFORE INSERT or UPDATE triggers",
        ));
    }
    for statement in &create.body.statements {
        let has_returning = match statement {
            TriggerStatement::Insert(insert) => !insert.returning.is_empty(),
            TriggerStatement::Update(update) => !update.returning.is_empty(),
            TriggerStatement::Delete(delete) => !delete.returning.is_empty(),
            TriggerStatement::SetNew { .. } => false,
        };
        if has_returning {
            return Err(EngineError::feature_not_supported(
                "RETURNING in a trigger body",
            ));
        }
    }
    Ok(())
}

fn trigger_handles_event(trigger: &TriggerCatalog, event: RowEvent<'_>) -> bool {
    trigger.definition.events.iter().any(|candidate| {
        matches!((candidate, event), (TriggerEvent::Insert, RowEvent::Insert))
            || matches!((candidate, event), (TriggerEvent::Delete, RowEvent::Delete))
            || match (candidate, event) {
                (TriggerEvent::Update { columns }, RowEvent::Update(updated)) => {
                    columns.is_empty()
                        || columns
                            .iter()
                            .any(|column| updated.contains(&column.value.to_uppercase()))
                }
                _ => false,
            }
    })
}

#[allow(clippy::too_many_arguments)]
fn fire_row_triggers(
    catalog: &Catalog,
    database_name: &str,
    runtime: &DatabaseRuntime,
    transaction: &mut Transaction,
    table: &TableCatalog,
    event: RowEvent<'_>,
    timing: TriggerTiming,
    old_row: Option<&Row>,
    new_row: &mut Option<Row>,
    parameters: &[Value],
    execution: &mut TriggerExecution,
) -> EngineResult<()> {
    let mut triggers = table
        .triggers
        .values()
        .filter(|trigger| {
            trigger.definition.timing == timing && trigger_handles_event(trigger, event)
        })
        .collect::<Vec<_>>();
    triggers.sort_by_key(|trigger| (trigger.creation_sequence, trigger.name.as_str()));
    for trigger in triggers {
        let bindings = TriggerBindings {
            table,
            old: old_row,
            new: new_row.as_ref(),
        };
        if let Some(condition) = &trigger.definition.when
            && dml_context(parameters, Some(bindings))
                .evaluate(condition)?
                .as_predicate()?
                != Some(true)
        {
            continue;
        }
        if execution.depth >= 16 {
            return Err(EngineError::new(
                "54001",
                "trigger recursion limit of 16 was exceeded",
            ));
        }
        execution.depth += 1;
        let result = execute_trigger_body(
            catalog,
            database_name,
            runtime,
            transaction,
            table,
            old_row,
            new_row,
            parameters,
            execution,
            &trigger.definition.body.statements,
        );
        execution.depth -= 1;
        result?;
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn execute_trigger_body(
    catalog: &Catalog,
    database_name: &str,
    runtime: &DatabaseRuntime,
    transaction: &mut Transaction,
    transition_table: &TableCatalog,
    old_row: Option<&Row>,
    new_row: &mut Option<Row>,
    parameters: &[Value],
    execution: &mut TriggerExecution,
    statements: &[TriggerStatement],
) -> EngineResult<()> {
    for statement in statements {
        let bindings = TriggerBindings {
            table: transition_table,
            old: old_row,
            new: new_row.as_ref(),
        };
        match statement {
            TriggerStatement::SetNew { column, value, .. } => {
                let index = column_index(transition_table, &column.value)?;
                let value = coerce_value(
                    dml_context(parameters, Some(bindings)).evaluate(value)?,
                    &transition_table.columns[index],
                )?;
                new_row
                    .as_mut()
                    .ok_or_else(|| EngineError::new("55000", "NEW row is not available"))?[index] =
                    value;
            }
            TriggerStatement::Insert(insert) => {
                insert_rows(
                    catalog,
                    database_name,
                    runtime,
                    transaction,
                    insert,
                    parameters,
                    Some(bindings),
                    execution,
                )?;
            }
            TriggerStatement::Update(update) => {
                update_rows(
                    catalog,
                    database_name,
                    runtime,
                    transaction,
                    update,
                    parameters,
                    Some(bindings),
                    execution,
                )?;
            }
            TriggerStatement::Delete(delete) => {
                delete_rows(
                    catalog,
                    database_name,
                    runtime,
                    transaction,
                    delete,
                    parameters,
                    Some(bindings),
                    execution,
                )?;
            }
        }
    }
    Ok(())
}

fn build_table_definition(
    create: &CreateTable,
    parameters: &[Value],
) -> EngineResult<PendingTableDefinition> {
    let mut definition = PendingTableDefinition {
        columns: Vec::with_capacity(create.columns.len()),
        primary_key: Vec::new(),
        unique_constraints: Vec::new(),
        checks: Vec::new(),
        foreign_keys: Vec::new(),
    };
    for column in &create.columns {
        let mut nullable = true;
        for constraint in &column.constraints {
            match constraint {
                ColumnConstraint::NotNull => nullable = false,
                ColumnConstraint::PrimaryKey => {
                    nullable = false;
                    definition.primary_key.push(column.name.value.clone());
                }
                ColumnConstraint::Unique => definition
                    .unique_constraints
                    .push(vec![column.name.value.clone()]),
                ColumnConstraint::Check(expression) => {
                    definition.checks.push(expression.clone());
                }
                ColumnConstraint::References { table, columns } => {
                    definition.foreign_keys.push(PendingForeignKey {
                        name: None,
                        columns: vec![column.name.value.clone()],
                        references: table.clone(),
                        referenced_columns: columns
                            .iter()
                            .map(|column| column.value.clone())
                            .collect(),
                    });
                }
                _ => {}
            }
        }
        let default = column
            .default
            .as_ref()
            .map(|expression| EvalContext::with_parameters(parameters).evaluate(expression))
            .transpose()?;
        definition.columns.push(ColumnDefinition {
            name: column.name.value.clone(),
            data_type: data_type_from_sql(&column.data_type)?,
            nullable,
            default,
        });
    }
    for constraint in &create.constraints {
        collect_table_constraint(
            constraint,
            &mut definition.primary_key,
            &mut definition.unique_constraints,
            &mut definition.checks,
            &mut definition.foreign_keys,
            None,
        );
    }
    Ok(definition)
}

fn online_column_definition(
    column: &newerdb_sql::ColumnDef,
    parameters: &[Value],
) -> EngineResult<ColumnDefinition> {
    let mut nullable = true;
    for constraint in &column.constraints {
        match constraint {
            ColumnConstraint::Null => nullable = true,
            ColumnConstraint::NotNull => nullable = false,
            _ => {
                return Err(EngineError::feature_not_supported(
                    "online ADD COLUMN supports only NULL or NOT NULL",
                ));
            }
        }
    }
    let data_type = data_type_from_sql(&column.data_type)?;
    let mut definition = ColumnDefinition {
        name: column.name.value.clone(),
        data_type,
        nullable,
        default: None,
    };
    if let Some(expression) = &column.default {
        if !is_immutable_constant(expression) {
            return Err(EngineError::feature_not_supported(
                "online ADD COLUMN requires an immutable constant default",
            ));
        }
        definition.default = Some(coerce_value(
            EvalContext::with_parameters(parameters).evaluate(expression)?,
            &definition,
        )?);
    }
    if !definition.nullable && definition.default.as_ref().is_none_or(Value::is_null) {
        return Err(EngineError::new(
            "23502",
            "NOT NULL column requires a non-NULL constant default",
        ));
    }
    Ok(definition)
}

fn is_immutable_constant(expression: &Expr) -> bool {
    match &expression.kind {
        ExprKind::Literal(_) => true,
        ExprKind::Unary { expression, .. } | ExprKind::Cast { expression, .. } => {
            is_immutable_constant(expression)
        }
        ExprKind::Binary { left, right, .. } => {
            is_immutable_constant(left) && is_immutable_constant(right)
        }
        _ => false,
    }
}

fn resolve_foreign_keys(
    catalog: &Catalog,
    database_name: &str,
    schema_name: &str,
    table_name: &str,
    columns: &[ColumnDefinition],
    pending_foreign_keys: Vec<PendingForeignKey>,
) -> EngineResult<Vec<ForeignKeyDefinition>> {
    let mut foreign_keys = Vec::with_capacity(pending_foreign_keys.len());
    for (index, pending) in pending_foreign_keys.into_iter().enumerate() {
        if schema_and_object(&pending.references)?
            == (schema_name.to_owned(), table_name.to_owned())
        {
            return Err(EngineError::feature_not_supported(
                "self-referential foreign keys",
            ));
        }
        let referenced = resolve_table(catalog, database_name, &pending.references)?;
        let referenced_columns = if pending.referenced_columns.is_empty() {
            referenced.primary_key.clone()
        } else {
            pending.referenced_columns
        };
        validate_foreign_key_definition(
            columns,
            &pending.columns,
            referenced,
            &referenced_columns,
        )?;
        foreign_keys.push(ForeignKeyDefinition {
            name: pending
                .name
                .unwrap_or_else(|| format!("FK_{table_name}_{}", index + 1)),
            columns: pending.columns,
            referenced_table: referenced.id,
            referenced_columns,
            on_delete: ForeignKeyAction::Restrict,
            on_update: ForeignKeyAction::Restrict,
        });
    }
    Ok(foreign_keys)
}

fn validate_foreign_key_definition(
    columns: &[ColumnDefinition],
    local_columns: &[String],
    referenced: &TableCatalog,
    referenced_columns: &[String],
) -> EngineResult<()> {
    validate_foreign_key_target(referenced, referenced_columns)?;
    if local_columns.len() != referenced_columns.len() {
        return Err(EngineError::new(
            "42830",
            "foreign-key column count does not match referenced key",
        ));
    }
    for (local_column, referenced_column) in local_columns.iter().zip(referenced_columns) {
        let local = columns
            .iter()
            .find(|column| column.name.eq_ignore_ascii_case(local_column))
            .ok_or_else(|| {
                EngineError::new(
                    "42703",
                    format!("foreign-key column {local_column} does not exist"),
                )
            })?;
        let referenced_column = referenced
            .columns
            .get(column_index(referenced, referenced_column)?)
            .expect("column index was validated");
        if local.data_type != referenced_column.data_type {
            return Err(EngineError::new(
                "42804",
                "foreign-key columns have incompatible types",
            ));
        }
    }
    Ok(())
}

fn command(tag: &str, affected_rows: u64) -> StatementResult {
    StatementResult::Command {
        tag: tag.to_owned(),
        affected_rows,
    }
}

fn explain_result(plan: String) -> StatementResult {
    StatementResult::Query {
        columns: vec![OutputColumn {
            name: "PLAN".to_owned(),
            data_type: DataType::Text,
            nullable: false,
        }],
        rows: vec![vec![Value::String(plan)]],
    }
}

fn analyze_table_statistics(
    table: &TableCatalog,
    rows: &[Row],
    columns: &[String],
    analyzed_sequence: u64,
) -> EngineResult<crate::TableStatistics> {
    let mut statistics = table.statistics.clone();
    statistics.row_count = u64::try_from(rows.len())
        .map_err(|_| EngineError::new("22003", "row count is out of range"))?;
    statistics.analyzed_sequence = analyzed_sequence;
    if columns.len() == table.columns.len() {
        statistics.columns.clear();
    }
    for column_name in columns {
        let index = column_index(table, column_name)?;
        let mut null_count = 0_u64;
        let mut distinct = HashSet::new();
        for row in rows {
            if row[index].is_null() {
                null_count = null_count
                    .checked_add(1)
                    .ok_or_else(|| EngineError::new("22003", "null count overflow"))?;
            } else {
                distinct.insert(serde_json::to_vec(&row[index]).map_err(|error| {
                    EngineError::new("XX001", format!("encode statistic value: {error}"))
                })?);
            }
        }
        statistics.columns.insert(
            column_name.clone(),
            ColumnStatistics {
                null_count,
                distinct_count: u64::try_from(distinct.len())
                    .map_err(|_| EngineError::new("22003", "distinct count is out of range"))?,
            },
        );
    }
    Ok(statistics)
}

fn merge_rows(
    catalog: &Catalog,
    database_name: &str,
    runtime: &DatabaseRuntime,
    transaction: &mut Transaction,
    merge: &MergeStatement,
    parameters: &[Value],
    trigger_execution: &mut TriggerExecution,
) -> EngineResult<StatementResult> {
    let table = resolve_table(catalog, database_name, &merge.target)?.clone();
    let source = crate::query::materialize_source(
        catalog,
        database_name,
        runtime,
        transaction,
        &merge.source,
        parameters,
    )?;
    transaction.record_read(ReadRange::full_table(table.id))?;
    let target_rows = runtime
        .scan(transaction, table.id)
        .into_iter()
        .map(|(key, row)| normalize_row(&table, row).map(|row| (key, row)))
        .collect::<EngineResult<Vec<_>>>()?;
    let target_qualifier = merge
        .target_alias
        .as_ref()
        .map_or(table.name.as_str(), |alias| alias.value.as_str());
    let mut affected_keys = BTreeSet::new();
    let mut affected = 0_u64;
    for source_row in &source.rows {
        let mut matched = false;
        for (key, target_row) in &target_rows {
            let context = merge_context(
                &table,
                target_qualifier,
                Some(target_row),
                &source,
                source_row,
                parameters,
            );
            if context.evaluate(&merge.on)?.as_predicate()? != Some(true) {
                continue;
            }
            matched = true;
            let Some(clause) = first_matching_merge_clause(&merge.clauses, true, &context)? else {
                continue;
            };
            if !affected_keys.insert(key.clone()) {
                return Err(EngineError::new(
                    "21000",
                    "MERGE attempted to modify the same target row more than once",
                ));
            }
            apply_matched_merge(
                catalog,
                database_name,
                runtime,
                transaction,
                &table,
                key,
                target_row,
                clause,
                &context,
                parameters,
                trigger_execution,
            )?;
            affected = checked_affected(affected)?;
        }
        if !matched {
            let context = merge_context(
                &table,
                target_qualifier,
                None,
                &source,
                source_row,
                parameters,
            );
            if let Some(clause) = first_matching_merge_clause(&merge.clauses, false, &context)? {
                apply_not_matched_merge(
                    catalog,
                    database_name,
                    runtime,
                    transaction,
                    &table,
                    clause,
                    &context,
                    parameters,
                    trigger_execution,
                )?;
                affected = checked_affected(affected)?;
            }
        }
    }
    Ok(command("MERGE", affected))
}

fn merge_context<'a>(
    table: &TableCatalog,
    target_qualifier: &str,
    target_row: Option<&'a Row>,
    source: &crate::query::MaterializedSource,
    source_row: &'a Row,
    parameters: &'a [Value],
) -> EvalContext<'a> {
    let mut context = EvalContext::with_parameters(parameters);
    if let Some(target_row) = target_row {
        for (column, value) in table.columns.iter().zip(target_row) {
            context.bind_qualified(target_qualifier, &column.name, value);
        }
    }
    for (column, value) in source.columns.iter().zip(source_row) {
        context.bind(&column.name, value);
        for qualifier in &column.qualifiers {
            context.bind_qualified_only(qualifier, &column.name, value);
        }
    }
    context
}

fn first_matching_merge_clause<'a>(
    clauses: &'a [MergeClause],
    matched: bool,
    context: &EvalContext<'_>,
) -> EngineResult<Option<&'a MergeClause>> {
    for clause in clauses {
        let (is_matched_clause, condition) = match clause {
            MergeClause::MatchedUpdate { condition, .. }
            | MergeClause::MatchedDelete { condition } => (true, condition.as_ref()),
            MergeClause::NotMatchedInsert { condition, .. } => (false, condition.as_ref()),
        };
        if is_matched_clause == matched
            && condition.map_or(Ok(true), |condition| {
                Ok(context.evaluate(condition)?.as_predicate()? == Some(true))
            })?
        {
            return Ok(Some(clause));
        }
    }
    Ok(None)
}

#[allow(clippy::too_many_arguments, clippy::too_many_lines)]
fn apply_matched_merge(
    catalog: &Catalog,
    database_name: &str,
    runtime: &DatabaseRuntime,
    transaction: &mut Transaction,
    table: &TableCatalog,
    old_key: &Key,
    old_row: &Row,
    clause: &MergeClause,
    context: &EvalContext<'_>,
    parameters: &[Value],
    trigger_execution: &mut TriggerExecution,
) -> EngineResult<()> {
    match clause {
        MergeClause::MatchedDelete { .. } => {
            let mut new_row = None;
            fire_row_triggers(
                catalog,
                database_name,
                runtime,
                transaction,
                table,
                RowEvent::Delete,
                TriggerTiming::Before,
                Some(old_row),
                &mut new_row,
                parameters,
                trigger_execution,
            )?;
            validate_referenced_row_change(
                catalog,
                database_name,
                runtime,
                transaction,
                table,
                old_row,
                None,
            )?;
            transaction.delete(table.id, old_key.clone())?;
            fire_row_triggers(
                catalog,
                database_name,
                runtime,
                transaction,
                table,
                RowEvent::Delete,
                TriggerTiming::After,
                Some(old_row),
                &mut new_row,
                parameters,
                trigger_execution,
            )
        }
        MergeClause::MatchedUpdate { assignments, .. } => {
            let mut row = old_row.clone();
            let values = assignments
                .iter()
                .map(|assignment| {
                    let column = assignment
                        .column
                        .last()
                        .ok_or_else(|| EngineError::new("42601", "empty assignment column"))?;
                    let index = column_index(table, &column.value)?;
                    let value =
                        coerce_value(context.evaluate(&assignment.value)?, &table.columns[index])?;
                    Ok((index, value))
                })
                .collect::<EngineResult<Vec<_>>>()?;
            for (index, value) in values {
                row[index] = value;
            }
            let updated_columns = assignments
                .iter()
                .filter_map(|assignment| assignment.column.last())
                .map(|column| column.value.to_uppercase())
                .collect::<HashSet<_>>();
            let mut new_row = Some(row);
            fire_row_triggers(
                catalog,
                database_name,
                runtime,
                transaction,
                table,
                RowEvent::Update(&updated_columns),
                TriggerTiming::Before,
                Some(old_row),
                &mut new_row,
                parameters,
                trigger_execution,
            )?;
            let row = new_row.ok_or_else(|| EngineError::new("XX000", "UPDATE row disappeared"))?;
            let row = validate_merged_row(
                catalog,
                database_name,
                runtime,
                transaction,
                table,
                old_key,
                old_row,
                row,
            )?;
            let mut after_row = Some(row);
            fire_row_triggers(
                catalog,
                database_name,
                runtime,
                transaction,
                table,
                RowEvent::Update(&updated_columns),
                TriggerTiming::After,
                Some(old_row),
                &mut after_row,
                parameters,
                trigger_execution,
            )
        }
        MergeClause::NotMatchedInsert { .. } => {
            Err(EngineError::new("XX000", "invalid matched MERGE clause"))
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn validate_merged_row(
    catalog: &Catalog,
    database_name: &str,
    runtime: &DatabaseRuntime,
    transaction: &mut Transaction,
    table: &TableCatalog,
    old_key: &Key,
    old_row: &Row,
    row: Row,
) -> EngineResult<Row> {
    validate_row(table, &row)?;
    validate_foreign_keys(catalog, database_name, runtime, transaction, table, &row)?;
    validate_referenced_row_change(
        catalog,
        database_name,
        runtime,
        transaction,
        table,
        old_row,
        Some(&row),
    )?;
    let new_key = if table.primary_key.is_empty() {
        old_key.clone()
    } else {
        row_key(table, &row)?
    };
    validate_unique_constraints(runtime, transaction, table, &row, Some(old_key))?;
    if new_key != *old_key {
        if runtime.get(transaction, table.id, &new_key).is_some() {
            return Err(EngineError::new("23505", "duplicate primary key"));
        }
        transaction.delete(table.id, old_key.clone())?;
    }
    transaction.put(table.id, new_key, row.clone())?;
    Ok(row)
}

#[allow(clippy::too_many_arguments)]
fn apply_not_matched_merge(
    catalog: &Catalog,
    database_name: &str,
    runtime: &DatabaseRuntime,
    transaction: &mut Transaction,
    table: &TableCatalog,
    clause: &MergeClause,
    context: &EvalContext<'_>,
    parameters: &[Value],
    trigger_execution: &mut TriggerExecution,
) -> EngineResult<()> {
    let MergeClause::NotMatchedInsert {
        columns, values, ..
    } = clause
    else {
        return Err(EngineError::new(
            "XX000",
            "invalid not-matched MERGE clause",
        ));
    };
    let target_columns = if columns.is_empty() {
        (0..table.columns.len()).collect::<Vec<_>>()
    } else {
        columns
            .iter()
            .map(|column| column_index(table, &column.value))
            .collect::<EngineResult<Vec<_>>>()?
    };
    if target_columns.len() != values.len() {
        return Err(EngineError::new(
            "42601",
            "MERGE INSERT column count does not match value count",
        ));
    }
    let mut row = table
        .columns
        .iter()
        .map(|column| column.default.clone().unwrap_or(Value::Null))
        .collect::<Row>();
    for (expression, index) in values.iter().zip(target_columns) {
        if !matches!(expression.kind, ExprKind::Default) {
            row[index] = coerce_value(context.evaluate(expression)?, &table.columns[index])?;
        }
    }
    let mut new_row = Some(row);
    fire_row_triggers(
        catalog,
        database_name,
        runtime,
        transaction,
        table,
        RowEvent::Insert,
        TriggerTiming::Before,
        None,
        &mut new_row,
        parameters,
        trigger_execution,
    )?;
    let row = new_row.ok_or_else(|| EngineError::new("XX000", "INSERT row disappeared"))?;
    validate_row(table, &row)?;
    validate_foreign_keys(catalog, database_name, runtime, transaction, table, &row)?;
    let key = row_key(table, &row)?;
    if runtime.get(transaction, table.id, &key).is_some() {
        return Err(EngineError::new("23505", "duplicate primary key"));
    }
    validate_unique_constraints(runtime, transaction, table, &row, None)?;
    transaction.put(table.id, key, row.clone())?;
    let mut after_row = Some(row);
    fire_row_triggers(
        catalog,
        database_name,
        runtime,
        transaction,
        table,
        RowEvent::Insert,
        TriggerTiming::After,
        None,
        &mut after_row,
        parameters,
        trigger_execution,
    )
}

fn checked_affected(affected: u64) -> EngineResult<u64> {
    affected
        .checked_add(1)
        .ok_or_else(|| EngineError::new("22003", "affected row count overflow"))
}

#[allow(clippy::too_many_arguments, clippy::too_many_lines)]
fn insert_rows(
    catalog: &Catalog,
    database_name: &str,
    runtime: &DatabaseRuntime,
    transaction: &mut Transaction,
    insert: &newerdb_sql::InsertStatement,
    parameters: &[Value],
    bindings: Option<TriggerBindings<'_>>,
    trigger_execution: &mut TriggerExecution,
) -> EngineResult<StatementResult> {
    let table = resolve_table(catalog, database_name, &insert.table)?.clone();
    let source_rows = match &insert.source {
        InsertSource::Values(rows) => rows
            .iter()
            .map(|row| InsertInput::Expressions(Some(row)))
            .collect(),
        InsertSource::DefaultValues => vec![InsertInput::Expressions(None)],
        InsertSource::Query(query) => crate::query::execute_rows(
            catalog,
            database_name,
            runtime,
            transaction,
            query,
            parameters,
        )?
        .into_iter()
        .map(InsertInput::Materialized)
        .collect(),
    };
    let target_columns: Vec<usize> = if matches!(insert.source, InsertSource::DefaultValues) {
        Vec::new()
    } else if insert.columns.is_empty() {
        (0..table.columns.len()).collect()
    } else {
        insert
            .columns
            .iter()
            .map(|name| column_index(&table, &name.value))
            .collect::<EngineResult<_>>()?
    };
    let mut affected = 0_u64;
    let mut returned_rows = Vec::new();
    if !table.unique_constraints.is_empty() {
        transaction.record_read(ReadRange::full_table(table.id))?;
    }
    for input in source_rows {
        let supplied_len = match &input {
            InsertInput::Expressions(expressions) => expressions.map_or(0, <[Expr]>::len),
            InsertInput::Materialized(row) => row.len(),
        };
        if supplied_len != target_columns.len() {
            return Err(EngineError::new(
                "42601",
                "INSERT column count does not match value count",
            ));
        }
        let mut row: Row = table
            .columns
            .iter()
            .map(|column| column.default.clone().unwrap_or(Value::Null))
            .collect();
        match input {
            InsertInput::Expressions(expressions) => {
                let context = dml_context(parameters, bindings);
                for (expression, index) in expressions.into_iter().flatten().zip(&target_columns) {
                    if matches!(expression.kind, ExprKind::Default) {
                        row[*index] = table.columns[*index].default.clone().unwrap_or(Value::Null);
                    } else {
                        row[*index] =
                            coerce_value(context.evaluate(expression)?, &table.columns[*index])?;
                    }
                }
            }
            InsertInput::Materialized(values) => {
                for (value, index) in values.into_iter().zip(&target_columns) {
                    row[*index] = coerce_value(value, &table.columns[*index])?;
                }
            }
        }
        let mut new_row = Some(row);
        fire_row_triggers(
            catalog,
            database_name,
            runtime,
            transaction,
            &table,
            RowEvent::Insert,
            TriggerTiming::Before,
            None,
            &mut new_row,
            parameters,
            trigger_execution,
        )?;
        let row = new_row.ok_or_else(|| EngineError::new("XX000", "INSERT row disappeared"))?;
        validate_row(&table, &row)?;
        validate_foreign_keys(catalog, database_name, runtime, transaction, &table, &row)?;
        let key = row_key(&table, &row)?;
        if runtime.get(transaction, table.id, &key).is_some() {
            return Err(EngineError::new("23505", "duplicate primary key"));
        }
        validate_unique_constraints(runtime, transaction, &table, &row, None)?;
        transaction.put(table.id, key, row.clone())?;
        let mut after_row = Some(row.clone());
        fire_row_triggers(
            catalog,
            database_name,
            runtime,
            transaction,
            &table,
            RowEvent::Insert,
            TriggerTiming::After,
            None,
            &mut after_row,
            parameters,
            trigger_execution,
        )?;
        returned_rows.push(row);
        affected += 1;
    }
    returning_result(
        "INSERT",
        affected,
        &table,
        &insert.returning,
        returned_rows,
        parameters,
    )
}

#[allow(clippy::too_many_arguments, clippy::too_many_lines)]
fn update_rows(
    catalog: &Catalog,
    database_name: &str,
    runtime: &DatabaseRuntime,
    transaction: &mut Transaction,
    update: &newerdb_sql::UpdateStatement,
    parameters: &[Value],
    bindings: Option<TriggerBindings<'_>>,
    trigger_execution: &mut TriggerExecution,
) -> EngineResult<StatementResult> {
    if !update.from.is_empty() {
        return Err(EngineError::feature_not_supported("UPDATE FROM execution"));
    }
    let table = resolve_table(catalog, database_name, &update.table)?.clone();
    let qualifier = update
        .alias
        .as_ref()
        .map_or(table.name.as_str(), |alias| alias.value.as_str());
    let rows = dml_candidate_rows(
        runtime,
        transaction,
        &table,
        qualifier,
        update.where_clause.as_ref(),
        parameters,
    )?;
    let mut affected = 0_u64;
    let mut returned_rows = Vec::new();
    let updated_columns = update
        .assignments
        .iter()
        .filter_map(|assignment| assignment.column.last())
        .map(|column| column.value.to_uppercase())
        .collect::<HashSet<_>>();
    for (old_key, mut row) in rows {
        let old_row = row.clone();
        let context = row_context_with_bindings(&table, &row, parameters, bindings);
        if !matches_predicate(update.where_clause.as_ref(), &context)? {
            continue;
        }
        let assignments = update
            .assignments
            .iter()
            .map(|assignment| {
                let name = assignment
                    .column
                    .last()
                    .ok_or_else(|| EngineError::new("42601", "empty assignment column"))?;
                let index = column_index(&table, &name.value)?;
                let value =
                    coerce_value(context.evaluate(&assignment.value)?, &table.columns[index])?;
                Ok((index, value))
            })
            .collect::<EngineResult<Vec<_>>>()?;
        for (index, value) in assignments {
            row[index] = value;
        }
        let mut new_row = Some(row);
        fire_row_triggers(
            catalog,
            database_name,
            runtime,
            transaction,
            &table,
            RowEvent::Update(&updated_columns),
            TriggerTiming::Before,
            Some(&old_row),
            &mut new_row,
            parameters,
            trigger_execution,
        )?;
        let row = new_row.ok_or_else(|| EngineError::new("XX000", "UPDATE row disappeared"))?;
        validate_row(&table, &row)?;
        validate_foreign_keys(catalog, database_name, runtime, transaction, &table, &row)?;
        validate_referenced_row_change(
            catalog,
            database_name,
            runtime,
            transaction,
            &table,
            &old_row,
            Some(&row),
        )?;
        let new_key = if table.primary_key.is_empty() {
            old_key.clone()
        } else {
            row_key(&table, &row)?
        };
        validate_unique_constraints(runtime, transaction, &table, &row, Some(&old_key))?;
        if new_key != old_key {
            if runtime.get(transaction, table.id, &new_key).is_some() {
                return Err(EngineError::new("23505", "duplicate primary key"));
            }
            transaction.delete(table.id, old_key)?;
        }
        transaction.put(table.id, new_key, row.clone())?;
        let mut after_row = Some(row.clone());
        fire_row_triggers(
            catalog,
            database_name,
            runtime,
            transaction,
            &table,
            RowEvent::Update(&updated_columns),
            TriggerTiming::After,
            Some(&old_row),
            &mut after_row,
            parameters,
            trigger_execution,
        )?;
        returned_rows.push(row);
        affected += 1;
    }
    returning_result(
        "UPDATE",
        affected,
        &table,
        &update.returning,
        returned_rows,
        parameters,
    )
}

#[allow(clippy::too_many_arguments)]
fn delete_rows(
    catalog: &Catalog,
    database_name: &str,
    runtime: &DatabaseRuntime,
    transaction: &mut Transaction,
    delete: &newerdb_sql::DeleteStatement,
    parameters: &[Value],
    bindings: Option<TriggerBindings<'_>>,
    trigger_execution: &mut TriggerExecution,
) -> EngineResult<StatementResult> {
    if !delete.using.is_empty() {
        return Err(EngineError::feature_not_supported("DELETE USING execution"));
    }
    let table = resolve_table(catalog, database_name, &delete.table)?.clone();
    let qualifier = delete
        .alias
        .as_ref()
        .map_or(table.name.as_str(), |alias| alias.value.as_str());
    let rows = dml_candidate_rows(
        runtime,
        transaction,
        &table,
        qualifier,
        delete.where_clause.as_ref(),
        parameters,
    )?;
    let mut affected = 0_u64;
    let mut returned_rows = Vec::new();
    for (key, row) in rows {
        let context = row_context_with_bindings(&table, &row, parameters, bindings);
        if matches_predicate(delete.where_clause.as_ref(), &context)? {
            let mut new_row = None;
            fire_row_triggers(
                catalog,
                database_name,
                runtime,
                transaction,
                &table,
                RowEvent::Delete,
                TriggerTiming::Before,
                Some(&row),
                &mut new_row,
                parameters,
                trigger_execution,
            )?;
            validate_referenced_row_change(
                catalog,
                database_name,
                runtime,
                transaction,
                &table,
                &row,
                None,
            )?;
            transaction.delete(table.id, key)?;
            fire_row_triggers(
                catalog,
                database_name,
                runtime,
                transaction,
                &table,
                RowEvent::Delete,
                TriggerTiming::After,
                Some(&row),
                &mut new_row,
                parameters,
                trigger_execution,
            )?;
            returned_rows.push(row);
            affected += 1;
        }
    }
    returning_result(
        "DELETE",
        affected,
        &table,
        &delete.returning,
        returned_rows,
        parameters,
    )
}

fn dml_candidate_rows(
    runtime: &DatabaseRuntime,
    transaction: &mut Transaction,
    table: &TableCatalog,
    qualifier: &str,
    predicate: Option<&Expr>,
    parameters: &[Value],
) -> EngineResult<Vec<(Key, Row)>> {
    if let Some(predicate) = predicate
        && let Some(key) =
            crate::query::primary_key_lookup(table, qualifier, predicate, parameters)?
    {
        transaction.record_read(ReadRange::point(table.id, key.clone()))?;
        return runtime
            .get(transaction, table.id, &key)
            .map(|row| normalize_row(table, row).map(|row| (key, row)))
            .transpose()
            .map(Option::into_iter)
            .map(Iterator::collect);
    }
    transaction.record_read(ReadRange::full_table(table.id))?;
    runtime
        .scan(transaction, table.id)
        .into_iter()
        .map(|(key, row)| normalize_row(table, row).map(|row| (key, row)))
        .collect()
}

fn returning_result(
    tag: &str,
    affected: u64,
    table: &TableCatalog,
    projection: &[SelectItem],
    source_rows: Vec<Row>,
    parameters: &[Value],
) -> EngineResult<StatementResult> {
    if projection.is_empty() {
        return Ok(command(tag, affected));
    }
    let columns = projection_columns(projection, Some(table))?;
    let rows = source_rows
        .into_iter()
        .map(|source_row| {
            let context = row_context(table, &source_row, parameters);
            project_row(projection, Some(table), &source_row, &context)
        })
        .collect::<EngineResult<Vec<_>>>()?;
    Ok(StatementResult::Query { columns, rows })
}

fn projection_columns(
    projection: &[SelectItem],
    table: Option<&TableCatalog>,
) -> EngineResult<Vec<OutputColumn>> {
    let mut columns = Vec::new();
    for item in projection {
        match item {
            SelectItem::Wildcard { .. } => {
                let table =
                    table.ok_or_else(|| EngineError::new("42601", "wildcard needs a table"))?;
                columns.extend(table.columns.iter().map(|column| OutputColumn {
                    name: column.name.clone(),
                    data_type: column.data_type.clone(),
                    nullable: column.nullable,
                }));
            }
            SelectItem::Expr { expression, alias } => columns.push(OutputColumn {
                name: alias
                    .as_ref()
                    .map_or_else(|| expression_name(expression), |alias| alias.value.clone()),
                data_type: infer_expression_type(expression, table),
                nullable: true,
            }),
        }
    }
    Ok(columns)
}

fn project_row(
    projection: &[SelectItem],
    table: Option<&TableCatalog>,
    source_row: &Row,
    context: &EvalContext<'_>,
) -> EngineResult<Row> {
    let mut row = Vec::new();
    for item in projection {
        match item {
            SelectItem::Wildcard { .. } => {
                if table.is_none() {
                    return Err(EngineError::new("42601", "wildcard needs a table"));
                }
                row.extend(source_row.iter().cloned());
            }
            SelectItem::Expr { expression, .. } => row.push(context.evaluate(expression)?),
        }
    }
    Ok(row)
}

fn row_context<'a>(table: &TableCatalog, row: &'a Row, parameters: &'a [Value]) -> EvalContext<'a> {
    row_context_with_bindings(table, row, parameters, None)
}

fn row_context_with_bindings<'a>(
    table: &TableCatalog,
    row: &'a Row,
    parameters: &'a [Value],
    bindings: Option<TriggerBindings<'a>>,
) -> EvalContext<'a> {
    let mut context = EvalContext::with_parameters(parameters);
    for (column, value) in table.columns.iter().zip(row) {
        context.bind_qualified(&table.name, &column.name, value);
    }
    bind_trigger_rows(&mut context, bindings);
    context
}

fn dml_context<'a>(
    parameters: &'a [Value],
    bindings: Option<TriggerBindings<'a>>,
) -> EvalContext<'a> {
    let mut context = EvalContext::with_parameters(parameters);
    bind_trigger_rows(&mut context, bindings);
    context
}

fn bind_trigger_rows<'a>(context: &mut EvalContext<'a>, bindings: Option<TriggerBindings<'a>>) {
    let Some(bindings) = bindings else {
        return;
    };
    if let Some(old) = bindings.old {
        for (column, value) in bindings.table.columns.iter().zip(old) {
            context.bind_qualified_only("OLD", &column.name, value);
        }
    }
    if let Some(new) = bindings.new {
        for (column, value) in bindings.table.columns.iter().zip(new) {
            context.bind_qualified_only("NEW", &column.name, value);
        }
    }
}

fn matches_predicate(predicate: Option<&Expr>, context: &EvalContext<'_>) -> EngineResult<bool> {
    predicate.map_or(Ok(true), |predicate| {
        Ok(context.evaluate(predicate)?.as_predicate()? == Some(true))
    })
}

fn resolve_table<'a>(
    catalog: &'a Catalog,
    database_name: &str,
    name: &QualifiedName,
) -> EngineResult<&'a TableCatalog> {
    let (schema, table) = schema_and_object(name)?;
    catalog
        .database(database_name)?
        .schemas
        .get(&schema)
        .ok_or_else(|| EngineError::new("3F000", format!("schema {schema} does not exist")))?
        .tables
        .get(&table)
        .ok_or_else(|| EngineError::new("42P01", format!("table {schema}.{table} does not exist")))
}

fn schema_and_object(name: &QualifiedName) -> EngineResult<(String, String)> {
    match name.parts.as_slice() {
        [object] => Ok(("PUBLIC".to_owned(), object.value.clone())),
        [schema, object] => Ok((schema.value.clone(), object.value.clone())),
        _ => Err(EngineError::feature_not_supported(
            "three-part and cross-database names",
        )),
    }
}

pub(crate) fn column_index(table: &TableCatalog, name: &str) -> EngineResult<usize> {
    table
        .columns
        .iter()
        .position(|column| column.name.eq_ignore_ascii_case(name))
        .ok_or_else(|| EngineError::new("42703", format!("column {name} does not exist")))
}

fn validate_foreign_key_target(
    table: &TableCatalog,
    referenced_columns: &[String],
) -> EngineResult<()> {
    if referenced_columns.is_empty() {
        return Err(EngineError::new(
            "42830",
            "referenced table has no primary key",
        ));
    }
    for column in referenced_columns {
        column_index(table, column)?;
    }
    let is_primary_key = same_column_list(&table.primary_key, referenced_columns);
    let is_unique = table
        .unique_constraints
        .iter()
        .any(|constraint| same_column_list(constraint, referenced_columns));
    if !is_primary_key && !is_unique {
        return Err(EngineError::new(
            "42830",
            "referenced columns are not a primary or unique key",
        ));
    }
    Ok(())
}

fn same_column_list(left: &[String], right: &[String]) -> bool {
    left.len() == right.len()
        && left
            .iter()
            .zip(right)
            .all(|(left, right)| left.eq_ignore_ascii_case(right))
}

fn collect_table_constraint(
    constraint: &TableConstraint,
    primary_key: &mut Vec<String>,
    unique_constraints: &mut Vec<Vec<String>>,
    checks: &mut Vec<Expr>,
    foreign_keys: &mut Vec<PendingForeignKey>,
    name: Option<&str>,
) {
    match constraint {
        TableConstraint::Named {
            name, constraint, ..
        } => {
            collect_table_constraint(
                constraint,
                primary_key,
                unique_constraints,
                checks,
                foreign_keys,
                Some(&name.value),
            );
        }
        TableConstraint::PrimaryKey { columns } => {
            *primary_key = columns.iter().map(|column| column.value.clone()).collect();
        }
        TableConstraint::Unique { columns } => {
            unique_constraints.push(columns.iter().map(|column| column.value.clone()).collect());
        }
        TableConstraint::Check(expression) => checks.push(expression.clone()),
        TableConstraint::ForeignKey {
            columns,
            references,
            referenced_columns,
        } => foreign_keys.push(PendingForeignKey {
            name: name.map(str::to_owned),
            columns: columns.iter().map(|column| column.value.clone()).collect(),
            references: references.clone(),
            referenced_columns: referenced_columns
                .iter()
                .map(|column| column.value.clone())
                .collect(),
        }),
    }
}

fn validate_row(table: &TableCatalog, row: &Row) -> EngineResult<()> {
    if row.len() != table.columns.len() {
        return Err(EngineError::new("XX001", "row column count is invalid"));
    }
    for (column, value) in table.columns.iter().zip(row) {
        if !column.nullable && value.is_null() {
            return Err(EngineError::new(
                "23502",
                format!("column {} cannot be NULL", column.name),
            ));
        }
    }
    for key_column in &table.primary_key {
        let index = column_index(table, key_column)?;
        if row[index].is_null() {
            return Err(EngineError::new(
                "23502",
                "primary-key column cannot be NULL",
            ));
        }
    }
    let context = row_context(table, row, &[]);
    for check in &table.checks {
        if context.evaluate(check)?.as_predicate()? == Some(false) {
            return Err(EngineError::new("23514", "CHECK constraint is violated"));
        }
    }
    Ok(())
}

pub(crate) fn normalize_row(table: &TableCatalog, mut row: Row) -> EngineResult<Row> {
    if row.len() > table.columns.len() {
        return Err(EngineError::new(
            "XX001",
            "stored row has more columns than its table catalog",
        ));
    }
    let existing_columns = row.len();
    row.extend(
        table
            .columns
            .iter()
            .skip(existing_columns)
            .map(|column| column.default.clone().unwrap_or(Value::Null)),
    );
    Ok(row)
}

fn validate_unique_constraints(
    runtime: &DatabaseRuntime,
    transaction: &Transaction,
    table: &TableCatalog,
    row: &Row,
    excluded_key: Option<&Key>,
) -> EngineResult<()> {
    for constraint in &table.unique_constraints {
        let indexes = constraint
            .iter()
            .map(|column| column_index(table, column))
            .collect::<EngineResult<Vec<_>>>()?;
        if indexes.iter().any(|index| row[*index].is_null()) {
            continue;
        }
        for (key, candidate) in runtime.scan(transaction, table.id) {
            if excluded_key == Some(&key) {
                continue;
            }
            if indexes
                .iter()
                .all(|index| row[*index].sql_eq(&candidate[*index]) == Some(true))
            {
                return Err(EngineError::new("23505", "UNIQUE constraint is violated"));
            }
        }
    }
    Ok(())
}

fn validate_existing_unique(
    table: &TableCatalog,
    columns: &[String],
    runtime: &DatabaseRuntime,
) -> EngineResult<()> {
    let indexes = columns
        .iter()
        .map(|column| column_index(table, column))
        .collect::<EngineResult<Vec<_>>>()?;
    let transaction = runtime.begin(IsolationLevel::Serializable);
    let rows = runtime
        .scan(&transaction, table.id)
        .into_iter()
        .map(|(_, row)| normalize_row(table, row))
        .collect::<EngineResult<Vec<_>>>()?;
    for (left_index, left) in rows.iter().enumerate() {
        if indexes.iter().any(|index| left[*index].is_null()) {
            continue;
        }
        for right in rows.iter().skip(left_index + 1) {
            if indexes
                .iter()
                .all(|index| left[*index].sql_eq(&right[*index]) == Some(true))
            {
                return Err(EngineError::new(
                    "23505",
                    "cannot create unique index because duplicate values exist",
                ));
            }
        }
    }
    Ok(())
}

fn validate_foreign_keys(
    catalog: &Catalog,
    database_name: &str,
    runtime: &DatabaseRuntime,
    transaction: &mut Transaction,
    table: &TableCatalog,
    row: &Row,
) -> EngineResult<()> {
    let database = catalog.database(database_name)?;
    for foreign_key in &table.foreign_keys {
        let local_indexes = foreign_key
            .columns
            .iter()
            .map(|column| column_index(table, column))
            .collect::<EngineResult<Vec<_>>>()?;
        if local_indexes.iter().any(|index| row[*index].is_null()) {
            continue;
        }
        let referenced = table_by_id(database, foreign_key.referenced_table)?;
        let referenced_indexes = foreign_key
            .referenced_columns
            .iter()
            .map(|column| column_index(referenced, column))
            .collect::<EngineResult<Vec<_>>>()?;
        transaction.record_read(ReadRange::full_table(referenced.id))?;
        let exists = runtime
            .scan(transaction, referenced.id)
            .into_iter()
            .any(|(_, candidate)| {
                local_indexes.iter().zip(&referenced_indexes).all(
                    |(local_index, referenced_index)| {
                        row[*local_index].sql_eq(&candidate[*referenced_index]) == Some(true)
                    },
                )
            });
        if !exists {
            return Err(EngineError::new(
                "23503",
                format!("foreign key {} is violated", foreign_key.name),
            ));
        }
    }
    Ok(())
}

fn validate_referenced_row_change(
    catalog: &Catalog,
    database_name: &str,
    runtime: &DatabaseRuntime,
    transaction: &mut Transaction,
    referenced_table: &TableCatalog,
    old_row: &Row,
    new_row: Option<&Row>,
) -> EngineResult<()> {
    let database = catalog.database(database_name)?;
    for child in database
        .schemas
        .values()
        .flat_map(|schema| schema.tables.values())
    {
        for foreign_key in child
            .foreign_keys
            .iter()
            .filter(|foreign_key| foreign_key.referenced_table == referenced_table.id)
        {
            let referenced_indexes = foreign_key
                .referenced_columns
                .iter()
                .map(|column| column_index(referenced_table, column))
                .collect::<EngineResult<Vec<_>>>()?;
            if new_row.is_some_and(|new_row| {
                referenced_indexes.iter().all(|index| {
                    old_row[*index].sql_eq(&new_row[*index]) == Some(true)
                        || (old_row[*index].is_null() && new_row[*index].is_null())
                })
            }) {
                continue;
            }
            let child_indexes = foreign_key
                .columns
                .iter()
                .map(|column| column_index(child, column))
                .collect::<EngineResult<Vec<_>>>()?;
            transaction.record_read(ReadRange::full_table(child.id))?;
            let referenced =
                runtime
                    .scan(transaction, child.id)
                    .into_iter()
                    .any(|(_, child_row)| {
                        child_indexes.iter().zip(&referenced_indexes).all(
                            |(child_index, referenced_index)| {
                                child_row[*child_index].sql_eq(&old_row[*referenced_index])
                                    == Some(true)
                            },
                        )
                    });
            if referenced {
                return Err(EngineError::new(
                    "23503",
                    format!("row is referenced by foreign key {}", foreign_key.name),
                ));
            }
        }
    }
    Ok(())
}

fn table_by_id(database: &crate::DatabaseCatalog, table_id: Uuid) -> EngineResult<&TableCatalog> {
    database
        .schemas
        .values()
        .flat_map(|schema| schema.tables.values())
        .find(|table| table.id == table_id)
        .ok_or_else(|| EngineError::new("42P01", "referenced table does not exist"))
}

fn database_by_id_mut(
    catalog: &mut Catalog,
    database_id: Uuid,
) -> EngineResult<&mut DatabaseCatalog> {
    catalog
        .databases
        .values_mut()
        .find(|database| database.id == database_id)
        .ok_or_else(|| EngineError::new("3D000", "database does not exist"))
}

fn table_by_id_mut(
    database: &mut DatabaseCatalog,
    table_id: Uuid,
) -> EngineResult<&mut TableCatalog> {
    database
        .schemas
        .values_mut()
        .flat_map(|schema| schema.tables.values_mut())
        .find(|table| table.id == table_id)
        .ok_or_else(|| EngineError::new("42P01", "referenced table does not exist"))
}

fn write_dependency_table_ids(
    catalog: &Catalog,
    database_name: &str,
    target_id: Uuid,
    include_inbound: bool,
) -> EngineResult<BTreeSet<Uuid>> {
    let database = catalog.database(database_name)?;
    let target = table_by_id(database, target_id)?;
    let tables = database
        .schemas
        .values()
        .flat_map(|schema| schema.tables.values())
        .collect::<Vec<_>>();
    let mut dependencies = target
        .foreign_keys
        .iter()
        .map(|foreign_key| foreign_key.referenced_table)
        .collect::<BTreeSet<_>>();
    if include_inbound {
        dependencies.extend(tables.iter().filter_map(|table| {
            table
                .foreign_keys
                .iter()
                .any(|foreign_key| foreign_key.referenced_table == target_id)
                .then_some(table.id)
        }));
    }
    if !target.triggers.is_empty() {
        dependencies.extend(tables.iter().map(|table| table.id));
    }
    Ok(dependencies)
}

fn build_index_mutations(
    catalog: &Catalog,
    database_id: Uuid,
    runtime: &DatabaseRuntime,
    mutations: &[Mutation],
) -> EngineResult<Vec<IndexMutation>> {
    let database = catalog
        .databases
        .values()
        .find(|database| database.id == database_id)
        .ok_or_else(|| EngineError::new("3D000", "database does not exist"))?;
    let mut result = Vec::new();
    for mutation in mutations {
        let table = table_by_id(database, mutation.table_id())?;
        if table.indexes.is_empty() {
            continue;
        }
        let row_key = mutation.key().0.clone();
        if let Some(old_row) = runtime.get_latest(table.id, mutation.key()) {
            for index in table
                .indexes
                .values()
                .filter(|index| index.state != IndexState::Failed)
            {
                result.push(IndexMutation::Delete {
                    index: index.id.to_string(),
                    key: encode_index_key(table, index, &old_row)?,
                    row_key: row_key.clone(),
                });
            }
        }
        if let Mutation::Put { row, .. } = mutation {
            for index in table
                .indexes
                .values()
                .filter(|index| index.state != IndexState::Failed)
            {
                result.push(IndexMutation::Put {
                    index: index.id.to_string(),
                    key: encode_index_key(table, index, row)?,
                    row_key: row_key.clone(),
                });
            }
        }
    }
    Ok(result)
}

fn encode_index_key(
    table: &TableCatalog,
    index: &IndexCatalog,
    row: &Row,
) -> EngineResult<Vec<u8>> {
    let values = index
        .columns
        .iter()
        .map(|column| column_index(table, column).map(|position| &row[position]))
        .collect::<EngineResult<Vec<_>>>()?;
    serde_json::to_vec(&values)
        .map_err(|error| EngineError::new("XX001", format!("encode index key: {error}")))
}

fn validate_commit_constraints(
    catalog: &Catalog,
    database_id: Uuid,
    runtime: &DatabaseRuntime,
    transaction: &Transaction,
) -> EngineResult<()> {
    let database = catalog
        .databases
        .values()
        .find(|database| database.id == database_id)
        .ok_or_else(|| EngineError::new("3D000", "database catalog is not available"))?;
    let written_tables: HashSet<Uuid> = transaction
        .mutations
        .iter()
        .map(Mutation::table_id)
        .collect();
    for table in database
        .schemas
        .values()
        .flat_map(|schema| schema.tables.values())
        .filter(|table| written_tables.contains(&table.id))
    {
        let rows = runtime.scan_latest(table.id, &transaction.mutations);
        for constraint in &table.unique_constraints {
            let indexes = constraint
                .iter()
                .map(|column| column_index(table, column))
                .collect::<EngineResult<Vec<_>>>()?;
            for (left_index, (_, left)) in rows.iter().enumerate() {
                if indexes.iter().any(|index| left[*index].is_null()) {
                    continue;
                }
                for (_, right) in rows.iter().skip(left_index + 1) {
                    if indexes
                        .iter()
                        .all(|index| left[*index].sql_eq(&right[*index]) == Some(true))
                    {
                        return Err(EngineError::new("23505", "UNIQUE constraint is violated"));
                    }
                }
            }
        }
    }
    for table in database
        .schemas
        .values()
        .flat_map(|schema| schema.tables.values())
    {
        for foreign_key in &table.foreign_keys {
            if !written_tables.contains(&table.id)
                && !written_tables.contains(&foreign_key.referenced_table)
            {
                continue;
            }
            let referenced = table_by_id(database, foreign_key.referenced_table)?;
            let local_indexes = foreign_key
                .columns
                .iter()
                .map(|column| column_index(table, column))
                .collect::<EngineResult<Vec<_>>>()?;
            let referenced_indexes = foreign_key
                .referenced_columns
                .iter()
                .map(|column| column_index(referenced, column))
                .collect::<EngineResult<Vec<_>>>()?;
            let referenced_rows = runtime.scan_latest(referenced.id, &transaction.mutations);
            for (_, row) in runtime.scan_latest(table.id, &transaction.mutations) {
                if local_indexes.iter().any(|index| row[*index].is_null()) {
                    continue;
                }
                let exists = referenced_rows.iter().any(|(_, candidate)| {
                    local_indexes.iter().zip(&referenced_indexes).all(
                        |(local_index, referenced_index)| {
                            row[*local_index].sql_eq(&candidate[*referenced_index]) == Some(true)
                        },
                    )
                });
                if !exists {
                    return Err(EngineError::new(
                        "23503",
                        format!("foreign key {} is violated", foreign_key.name),
                    ));
                }
            }
        }
    }
    Ok(())
}

pub(crate) fn row_key(table: &TableCatalog, row: &Row) -> EngineResult<Key> {
    if table.primary_key.is_empty() {
        return Ok(Key(Uuid::now_v7().as_bytes().to_vec()));
    }
    let values: Vec<&Value> = table
        .primary_key
        .iter()
        .map(|column| column_index(table, column).map(|index| &row[index]))
        .collect::<EngineResult<_>>()?;
    serde_json::to_vec(&values)
        .map(Key)
        .map_err(|error| EngineError::new("XX000", format!("encode row key: {error}")))
}

pub(crate) fn coerce_value(value: Value, column: &ColumnDefinition) -> EngineResult<Value> {
    if value.is_null() {
        return Ok(value);
    }
    match (&column.data_type, value) {
        (DataType::Char { length }, Value::String(value)) => {
            crate::expr::fit_character(value, *length, true).map(Value::String)
        }
        (DataType::Varchar { length }, Value::String(value)) => {
            crate::expr::fit_character(value, *length, false).map(Value::String)
        }
        (
            DataType::Binary {
                length: Some(length),
            },
            Value::Binary(value),
        ) => {
            if value.len()
                > usize::try_from(*length)
                    .map_err(|_| EngineError::new("22001", "binary length is out of range"))?
            {
                return Err(EngineError::new("22001", "binary value is too long"));
            }
            Ok(Value::Binary(value))
        }
        (_, value) => coerce_non_sized_value(value, column),
    }
}

fn coerce_non_sized_value(value: Value, column: &ColumnDefinition) -> EngineResult<Value> {
    let compatible = matches!(
        (&value, &column.data_type),
        (Value::Boolean(_), DataType::Boolean)
            | (Value::SmallInt(_), DataType::SmallInt)
            | (Value::Integer(_), DataType::Integer)
            | (Value::BigInt(_), DataType::BigInt)
            | (Value::Real(_), DataType::Real)
            | (Value::Double(_), DataType::Double)
            | (
                Value::String(_),
                DataType::Char { .. } | DataType::Varchar { .. } | DataType::Text
            )
            | (Value::Binary(_), DataType::Binary { .. })
            | (Value::Date(_), DataType::Date)
            | (Value::Time(_), DataType::Time)
            | (Value::Timestamp(_), DataType::Timestamp)
            | (Value::IntervalMicros(_), DataType::Interval)
            | (Value::Uuid(_), DataType::Uuid)
            | (Value::Json(_), DataType::Json)
    );
    if compatible {
        return Ok(value);
    }
    match (&column.data_type, value) {
        (DataType::Decimal { precision, scale }, Value::Decimal(value)) => {
            crate::value::fit_decimal(value, *precision, *scale).map(Value::Decimal)
        }
        (DataType::SmallInt, Value::BigInt(value)) => i16::try_from(value)
            .map(Value::SmallInt)
            .map_err(|_| EngineError::new("22003", "SMALLINT value out of range")),
        (DataType::Integer, Value::BigInt(value)) => i32::try_from(value)
            .map(Value::Integer)
            .map_err(|_| EngineError::new("22003", "INTEGER value out of range")),
        (DataType::Decimal { precision, scale }, Value::BigInt(value)) => {
            crate::value::fit_decimal(rust_decimal::Decimal::from(value), *precision, *scale)
                .map(Value::Decimal)
        }
        (DataType::Decimal { precision, scale }, Value::Integer(value)) => {
            crate::value::fit_decimal(rust_decimal::Decimal::from(value), *precision, *scale)
                .map(Value::Decimal)
        }
        (DataType::Decimal { precision, scale }, Value::SmallInt(value)) => {
            crate::value::fit_decimal(rust_decimal::Decimal::from(value), *precision, *scale)
                .map(Value::Decimal)
        }
        (DataType::Json, Value::String(value)) => serde_json::from_str(&value)
            .map(Value::Json)
            .map_err(|_| EngineError::new("22P02", "invalid JSON")),
        (DataType::Uuid, Value::String(value)) => value
            .parse()
            .map(Value::Uuid)
            .map_err(|_| EngineError::new("22P02", "invalid UUID")),
        _ => Err(EngineError::new(
            "42804",
            format!("value is incompatible with column {}", column.name),
        )),
    }
}

fn expression_name(expression: &Expr) -> String {
    match &expression.kind {
        ExprKind::Identifier(identifier) => identifier.value.clone(),
        ExprKind::QualifiedName(name) => name
            .last()
            .map_or_else(|| "EXPR".to_owned(), |identifier| identifier.value.clone()),
        ExprKind::FunctionCall(function) => function
            .name
            .last()
            .map_or_else(|| "EXPR".to_owned(), |identifier| identifier.value.clone()),
        _ => "EXPR".to_owned(),
    }
}

fn infer_expression_type(expression: &Expr, table: Option<&TableCatalog>) -> DataType {
    match &expression.kind {
        ExprKind::Literal(newerdb_sql::Literal::Boolean(_)) => DataType::Boolean,
        ExprKind::Literal(newerdb_sql::Literal::Number(value)) if value.contains('.') => {
            DataType::Decimal {
                precision: 28,
                scale: 9,
            }
        }
        ExprKind::Literal(newerdb_sql::Literal::Number(_)) => DataType::BigInt,
        ExprKind::Identifier(identifier) => table
            .and_then(|table| {
                table
                    .columns
                    .iter()
                    .find(|column| column.name.eq_ignore_ascii_case(&identifier.value))
            })
            .map_or(DataType::Text, |column| column.data_type.clone()),
        _ => DataType::Text,
    }
}
