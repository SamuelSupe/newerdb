#![allow(clippy::match_same_arms)]

mod auth;
mod catalog;
mod durable;
mod engine;
mod error;
mod expr;
mod mvcc;
mod query;
mod row_store;
mod value;

pub use auth::{hash_password, verify_password};
pub use catalog::{
    Catalog, ColumnDefinition, ColumnStatistics, DatabaseCatalog, ForeignKeyAction,
    ForeignKeyDefinition, Grant, IndexCatalog, IndexState, Privilege, RoleCatalog, SchemaCatalog,
    TableCatalog, TableStatistics, TriggerCatalog, UserCatalog, ViewCatalog,
};
pub use durable::BootstrapIdentity;
pub use engine::{
    CommitMetrics, CommitMetricsSnapshot, Engine, OutputColumn, Session, StatementResult,
};
pub use error::{EngineError, EngineResult};
pub use expr::EvalContext;
pub use mvcc::{
    CommittedWriteSet, DatabaseRuntime, IsolationLevel, Key, Mutation, ReadRange, RowVersion,
    Transaction, TransactionStatus,
};
pub use row_store::SpilledRows;
pub use value::{DataType, Row, Value};
