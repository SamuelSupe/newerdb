use std::{
    cmp::Ordering,
    collections::{HashMap, HashSet, hash_map::DefaultHasher},
    fs::{File, OpenOptions},
    hash::{Hash, Hasher},
    io::{BufRead, BufReader, BufWriter, Write},
    path::PathBuf,
    sync::atomic::{AtomicBool, Ordering as AtomicOrdering},
};

use newerdb_sql::{
    BinaryOperator, Expr, ExprKind, FrameBound, FrameUnit, FunctionCall, JoinConstraint, JoinKind,
    Literal, NullsOrder, OrderDirection, QualifiedName, Query, QueryBody, SelectCore, SelectItem,
    SetOperator, TableRef, WindowSpec,
};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

use crate::{
    Catalog, DataType, DatabaseRuntime, EngineError, EngineResult, EvalContext, IndexState,
    OutputColumn, ReadRange, Row, StatementResult, TableCatalog, Transaction, Value,
    row_store::{DEFAULT_QUERY_BATCH_ROWS, DEFAULT_QUERY_MEMORY_BYTES, RowStore, RowStoreBuilder},
};

#[derive(Debug, Clone)]
struct RelationColumn {
    output: OutputColumn,
    qualifiers: Vec<String>,
}

#[derive(Debug)]
struct Relation {
    columns: Vec<RelationColumn>,
    rows: RowStore,
    estimated_rows: u64,
    hidden_columns: usize,
}

const ORDER_BY_MEMORY_BYTES: usize = DEFAULT_QUERY_MEMORY_BYTES;
const HASH_JOIN_PARTITIONS: usize = 64;

#[derive(Debug, Serialize, Deserialize)]
struct SortRecord {
    row: Row,
    keys: Vec<Value>,
}

#[derive(Debug, Serialize, Deserialize)]
struct DistinctRecord {
    row: Row,
    key: Vec<u8>,
}

#[derive(Debug, Serialize, Deserialize)]
struct SetRecord {
    row: Row,
    key: Vec<u8>,
    left: bool,
}

#[derive(Debug)]
struct SetGroup {
    key: Vec<u8>,
    left_row: Option<Row>,
    right_row: Option<Row>,
    left_count: usize,
    right_count: usize,
}

#[derive(Debug)]
struct WindowInputRecord {
    row_index: usize,
    partition_key: Vec<u8>,
    order_values: Vec<Value>,
    row: Row,
}

#[derive(Debug, Serialize, Deserialize)]
struct WindowResultRecord {
    row_index: usize,
    value: Value,
}

struct WindowValueStore {
    _files: SpillFiles,
    readers: Vec<BufReader<File>>,
    heads: Vec<Option<WindowResultRecord>>,
}

#[derive(Debug, Default)]
struct SpillFiles(Vec<PathBuf>);

impl Drop for SpillFiles {
    fn drop(&mut self) {
        for path in &self.0 {
            let _ = std::fs::remove_file(path);
        }
    }
}

impl WindowValueStore {
    fn new(files: SpillFiles) -> EngineResult<Self> {
        let mut readers = files
            .0
            .iter()
            .map(|path| {
                File::open(path).map(BufReader::new).map_err(|error| {
                    EngineError::new("58030", format!("open window result spill file: {error}"))
                })
            })
            .collect::<EngineResult<Vec<_>>>()?;
        let heads = readers
            .iter_mut()
            .map(read_window_result_record)
            .collect::<EngineResult<Vec<_>>>()?;
        Ok(Self {
            _files: files,
            readers,
            heads,
        })
    }

    fn next(
        &mut self,
        cancellation: Option<&AtomicBool>,
    ) -> EngineResult<Option<WindowResultRecord>> {
        check_query_cancellation(cancellation)?;
        let Some(next) = self
            .heads
            .iter()
            .enumerate()
            .filter_map(|(index, record)| record.as_ref().map(|record| (index, record.row_index)))
            .min_by_key(|(_, row_index)| *row_index)
            .map(|(index, _)| index)
        else {
            return Ok(None);
        };
        let record = self.heads[next]
            .take()
            .expect("selected window spill run has a head record");
        self.heads[next] = read_window_result_record(&mut self.readers[next])?;
        Ok(Some(record))
    }
}

pub(crate) struct MaterializedSourceColumn {
    pub name: String,
    pub qualifiers: Vec<String>,
}

pub(crate) struct MaterializedSource {
    pub columns: Vec<MaterializedSourceColumn>,
    pub rows: Vec<Row>,
}

struct QueryEnvironment<'a> {
    catalog: &'a Catalog,
    database_name: &'a str,
    runtime: &'a DatabaseRuntime,
    transaction: &'a mut Transaction,
    parameters: &'a [Value],
    cancellation: Option<&'a AtomicBool>,
    view_stack: Vec<uuid::Uuid>,
    outer_context: Option<EvalContext<'a>>,
    row_computed_bindings: Vec<(Expr, usize)>,
}

impl QueryEnvironment<'_> {
    fn check_cancelled(&self) -> EngineResult<()> {
        check_query_cancellation(self.cancellation)
    }
}

pub(crate) fn table_ids(
    catalog: &Catalog,
    database_name: &str,
    query: &Query,
) -> EngineResult<Vec<uuid::Uuid>> {
    let mut ids = Vec::new();
    let mut view_stack = HashSet::new();
    collect_query_table_ids(catalog, database_name, query, &mut ids, &mut view_stack)?;
    ids.sort_unstable();
    ids.dedup();
    Ok(ids)
}

pub(crate) fn count_star_table_id(
    catalog: &Catalog,
    database_name: &str,
    query: &Query,
) -> Option<uuid::Uuid> {
    let QueryBody::Select(select) = &query.body else {
        return None;
    };
    let name = count_star_table_name(select)?;
    resolve_table(catalog, database_name, name)
        .ok()
        .map(|table| table.id)
}

pub(crate) enum QueryAccessPath {
    Primary {
        table_id: uuid::Uuid,
        key: crate::Key,
        estimated_rows: u64,
        estimated_cost: u64,
    },
    Secondary {
        table_id: uuid::Uuid,
        index_id: uuid::Uuid,
        key: Vec<u8>,
        estimated_rows: u64,
        estimated_cost: u64,
    },
}

pub(crate) fn query_access_path(
    catalog: &Catalog,
    database_name: &str,
    query: &Query,
    parameters: &[Value],
) -> EngineResult<Option<QueryAccessPath>> {
    let QueryBody::Select(select) = &query.body else {
        return Ok(None);
    };
    let ([TableRef::Table { name, alias, .. }], Some(predicate)) =
        (select.from.as_slice(), select.where_clause.as_ref())
    else {
        return Ok(None);
    };
    let Ok(table) = resolve_table(catalog, database_name, name) else {
        return Ok(None);
    };
    let qualifier = alias
        .as_ref()
        .map_or(table.name.as_str(), |alias| alias.value.as_str());
    if let Some(key) = primary_key_lookup(table, qualifier, predicate, parameters)? {
        return Ok(Some(QueryAccessPath::Primary {
            table_id: table.id,
            key,
            estimated_rows: 1,
            estimated_cost: 1,
        }));
    }
    let Some(candidate) = secondary_index_candidate(table, qualifier, predicate, parameters)?
    else {
        return Ok(None);
    };
    let scan_cost = table.statistics.row_count.max(1);
    if table.statistics.analyzed_sequence > 0 && candidate.estimated_cost >= scan_cost {
        return Ok(None);
    }
    Ok(Some(QueryAccessPath::Secondary {
        table_id: table.id,
        index_id: candidate.index_id,
        key: candidate.key,
        estimated_rows: candidate.estimated_rows,
        estimated_cost: candidate.estimated_cost,
    }))
}

pub(crate) fn explain_query(
    catalog: &Catalog,
    database_name: &str,
    query: &Query,
    parameters: &[Value],
) -> EngineResult<String> {
    let access = query_access_path(catalog, database_name, query, parameters)?;
    let access = match access {
        Some(QueryAccessPath::Primary {
            table_id,
            estimated_rows,
            estimated_cost,
            ..
        }) => {
            let table = explain_table(catalog, database_name, table_id)?;
            format!(
                "PointLookup(table={}, estimated_rows={estimated_rows}, estimated_cost={estimated_cost})",
                table.name
            )
        }
        Some(QueryAccessPath::Secondary {
            table_id,
            index_id,
            estimated_rows,
            estimated_cost,
            ..
        }) => {
            let table = explain_table(catalog, database_name, table_id)?;
            let index = table
                .indexes
                .values()
                .find(|index| index.id == index_id)
                .ok_or_else(|| EngineError::new("XX001", "planned index is absent from catalog"))?;
            format!(
                "SecondaryIndexLookup(table={}, index={}, estimated_rows={estimated_rows}, estimated_cost={estimated_cost})",
                table.name, index.name
            )
        }
        None => {
            let tables = table_ids(catalog, database_name, query)?
                .into_iter()
                .map(|table_id| {
                    let table = explain_table(catalog, database_name, table_id)?;
                    let estimated_rows = table.statistics.row_count.max(1);
                    Ok(format!(
                        "{}:estimated_rows={estimated_rows}:estimated_cost={estimated_rows}",
                        table.name
                    ))
                })
                .collect::<EngineResult<Vec<_>>>()?;
            format!("TableScan(tables=[{}])", tables.join(","))
        }
    };
    let mut operators = vec![format!(
        "BatchPipeline(batch_rows={DEFAULT_QUERY_BATCH_ROWS}, memory_bytes={DEFAULT_QUERY_MEMORY_BYTES}, spill=true)"
    )];
    if let QueryBody::Select(select) = &query.body {
        if select.projection.iter().any(select_item_has_aggregate)
            || select.having.as_ref().is_some_and(expression_has_aggregate)
            || !select.group_by.is_empty()
        {
            operators.push(format!(
                "StreamingHashAggregate(state_memory_bytes={DEFAULT_QUERY_MEMORY_BYTES})"
            ));
        }
        if !window_expressions(select).is_empty() {
            operators.push(format!(
                "PartitionedWindow(partitions={HASH_JOIN_PARTITIONS}, state_memory_bytes={DEFAULT_QUERY_MEMORY_BYTES}, spill=true)"
            ));
        }
        if select.distinct {
            operators.push(format!(
                "ExternalDistinct(memory_bytes={DEFAULT_QUERY_MEMORY_BYTES})"
            ));
        }
        for reference in &select.from {
            collect_explain_join_choices(catalog, database_name, reference, &mut operators)?;
        }
    }
    if let QueryBody::SetOperation { op, all, .. } = &query.body {
        if *op == SetOperator::Union && *all {
            operators.push("StreamingUnionAll".to_string());
        } else {
            operators.push(format!(
                "ExternalSetOperation(memory_bytes={DEFAULT_QUERY_MEMORY_BYTES})"
            ));
        }
    }
    if !query.order_by.is_empty() {
        operators.push(format!(
            "ExternalMergeSort(memory_bytes={ORDER_BY_MEMORY_BYTES})"
        ));
    }
    Ok(format!("PhysicalPlan({access}, {})", operators.join(", ")))
}

fn collect_explain_join_choices(
    catalog: &Catalog,
    database_name: &str,
    reference: &TableRef,
    output: &mut Vec<String>,
) -> EngineResult<()> {
    let TableRef::Join {
        left,
        kind,
        right,
        constraint,
        ..
    } = reference
    else {
        return Ok(());
    };
    collect_explain_join_choices(catalog, database_name, left, output)?;
    collect_explain_join_choices(catalog, database_name, right, output)?;
    if join_reference_uses_hash(catalog, database_name, left, *kind, right, constraint)? {
        let (left_name, left_rows) = estimate_table_ref(catalog, database_name, left)?;
        let (right_name, right_rows) = estimate_table_ref(catalog, database_name, right)?;
        let (build, build_rows) = if left_rows <= right_rows {
            (left_name, left_rows)
        } else {
            (right_name, right_rows)
        };
        output.push(format!(
            "StreamingHashJoin(build={build}, estimated_build_rows={build_rows}, build_memory_bytes={DEFAULT_QUERY_MEMORY_BYTES})"
        ));
        output.push(format!(
            "GraceHashPartitioning(partitions={HASH_JOIN_PARTITIONS}, spill=true)"
        ));
    }
    Ok(())
}

fn join_reference_uses_hash(
    catalog: &Catalog,
    database_name: &str,
    left: &TableRef,
    kind: JoinKind,
    right: &TableRef,
    constraint: &JoinConstraint,
) -> EngineResult<bool> {
    let (TableRef::Table { name: left, .. }, TableRef::Table { name: right, .. }) = (left, right)
    else {
        return Ok(false);
    };
    let left = resolve_table(catalog, database_name, left)?;
    let right = resolve_table(catalog, database_name, right)?;
    let columns = match constraint {
        JoinConstraint::Using(columns) => columns
            .iter()
            .map(|column| column.value.clone())
            .collect::<Vec<_>>(),
        JoinConstraint::None if kind == JoinKind::Natural => left
            .columns
            .iter()
            .filter(|left| {
                right
                    .columns
                    .iter()
                    .any(|right| right.name.eq_ignore_ascii_case(&left.name))
            })
            .map(|column| column.name.clone())
            .collect(),
        _ => return Ok(false),
    };
    Ok(!columns.is_empty()
        && columns.iter().all(|column| {
            let left = left
                .columns
                .iter()
                .find(|candidate| candidate.name.eq_ignore_ascii_case(column));
            let right = right
                .columns
                .iter()
                .find(|candidate| candidate.name.eq_ignore_ascii_case(column));
            left.zip(right).is_some_and(|(left, right)| {
                let family = hash_join_type_family(&left.data_type);
                family.is_some() && family == hash_join_type_family(&right.data_type)
            })
        }))
}

fn estimate_table_ref(
    catalog: &Catalog,
    database_name: &str,
    reference: &TableRef,
) -> EngineResult<(String, u64)> {
    match reference {
        TableRef::Table { name, alias, .. } => {
            let table = resolve_table(catalog, database_name, name)?;
            Ok((
                alias
                    .as_ref()
                    .map_or_else(|| table.name.clone(), |alias| alias.value.clone()),
                table.statistics.row_count.max(1),
            ))
        }
        TableRef::Values { rows, .. } => Ok((
            "VALUES".to_owned(),
            u64::try_from(rows.len()).unwrap_or(u64::MAX).max(1),
        )),
        TableRef::Subquery { .. } => Ok(("SUBQUERY".to_owned(), 1)),
        TableRef::Join { left, right, .. } => {
            let (_, left_rows) = estimate_table_ref(catalog, database_name, left)?;
            let (_, right_rows) = estimate_table_ref(catalog, database_name, right)?;
            Ok(("JOIN".to_owned(), left_rows.saturating_mul(right_rows)))
        }
    }
}

fn explain_table<'a>(
    catalog: &'a Catalog,
    database_name: &str,
    table_id: uuid::Uuid,
) -> EngineResult<&'a TableCatalog> {
    catalog
        .database(database_name)?
        .schemas
        .values()
        .flat_map(|schema| schema.tables.values())
        .find(|table| table.id == table_id)
        .ok_or_else(|| EngineError::new("42P01", "planned table does not exist"))
}

pub(crate) fn table_ref_ids(
    catalog: &Catalog,
    database_name: &str,
    reference: &TableRef,
) -> EngineResult<Vec<uuid::Uuid>> {
    let mut ids = Vec::new();
    collect_table_ref_ids(
        catalog,
        database_name,
        reference,
        &mut ids,
        &mut HashSet::new(),
    )?;
    ids.sort_unstable();
    ids.dedup();
    Ok(ids)
}

pub(crate) fn materialize_source(
    catalog: &Catalog,
    database_name: &str,
    runtime: &DatabaseRuntime,
    transaction: &mut Transaction,
    reference: &TableRef,
    parameters: &[Value],
) -> EngineResult<MaterializedSource> {
    let mut environment = QueryEnvironment {
        catalog,
        database_name,
        runtime,
        transaction,
        parameters,
        cancellation: None,
        view_stack: Vec::new(),
        outer_context: None,
        row_computed_bindings: Vec::new(),
    };
    let relation = execute_table_ref(&mut environment, reference)?;
    Ok(MaterializedSource {
        columns: relation
            .columns
            .into_iter()
            .map(|column| MaterializedSourceColumn {
                name: column.output.name,
                qualifiers: column.qualifiers,
            })
            .collect(),
        rows: relation.rows.into_vec_bounded("DML source")?,
    })
}

pub(crate) fn materialize_sources(
    catalog: &Catalog,
    database_name: &str,
    runtime: &DatabaseRuntime,
    transaction: &mut Transaction,
    references: &[TableRef],
    parameters: &[Value],
) -> EngineResult<MaterializedSource> {
    let mut environment = QueryEnvironment {
        catalog,
        database_name,
        runtime,
        transaction,
        parameters,
        cancellation: None,
        view_stack: Vec::new(),
        outer_context: None,
        row_computed_bindings: Vec::new(),
    };
    let relation = execute_from(&mut environment, references)?;
    Ok(MaterializedSource {
        columns: relation
            .columns
            .into_iter()
            .map(|column| MaterializedSourceColumn {
                name: column.output.name,
                qualifiers: column.qualifiers,
            })
            .collect(),
        rows: relation.rows.into_vec_bounded("DML sources")?,
    })
}

pub(crate) fn execute(
    catalog: &Catalog,
    database_name: &str,
    runtime: &DatabaseRuntime,
    transaction: &mut Transaction,
    query: &Query,
    parameters: &[Value],
    cancellation: Option<&AtomicBool>,
) -> EngineResult<StatementResult> {
    let mut environment = QueryEnvironment {
        catalog,
        database_name,
        runtime,
        transaction,
        parameters,
        cancellation,
        view_stack: Vec::new(),
        outer_context: None,
        row_computed_bindings: Vec::new(),
    };
    let relation = execute_query(&mut environment, query)?;
    let columns = relation
        .columns
        .into_iter()
        .map(|column| column.output)
        .collect();
    match relation.rows {
        RowStore::Memory(rows) => Ok(StatementResult::Query { columns, rows }),
        RowStore::Spilled(rows) => Ok(StatementResult::QuerySpilled { columns, rows }),
    }
}

pub(crate) fn execute_rows(
    catalog: &Catalog,
    database_name: &str,
    runtime: &DatabaseRuntime,
    transaction: &mut Transaction,
    query: &Query,
    parameters: &[Value],
) -> EngineResult<Vec<Row>> {
    let mut environment = QueryEnvironment {
        catalog,
        database_name,
        runtime,
        transaction,
        parameters,
        cancellation: None,
        view_stack: Vec::new(),
        outer_context: None,
        row_computed_bindings: Vec::new(),
    };
    execute_query(&mut environment, query)?
        .rows
        .into_vec_bounded("materialized query")
}

fn execute_query(environment: &mut QueryEnvironment<'_>, query: &Query) -> EngineResult<Relation> {
    environment.check_cancelled()?;
    let relation = match &query.body {
        QueryBody::Select(select) => execute_select(environment, select, &query.order_by)?,
        QueryBody::SetOperation {
            left,
            op,
            all,
            right,
        } => {
            let left = execute_query(environment, left)?;
            let right = execute_query(environment, right)?;
            execute_set_operation(left, *op, *all, &right, environment.cancellation)?
        }
    };
    apply_order_limit(environment, relation, query)
}

#[allow(clippy::too_many_lines)]
fn execute_select(
    environment: &mut QueryEnvironment<'_>,
    select: &SelectCore,
    order_by: &[newerdb_sql::OrderByExpr],
) -> EngineResult<Relation> {
    if let Some(relation) = execute_count_star(environment, select)? {
        return Ok(relation);
    }
    let source = execute_select_source(environment, &select.from, select.where_clause.as_ref())?;
    let source_columns = source.columns;
    let filtered = if let Some(predicate) = &select.where_clause {
        let mut filtered = RowStoreBuilder::default();
        source
            .rows
            .for_each_batch(DEFAULT_QUERY_BATCH_ROWS, |batch| {
                for row in batch {
                    environment.check_cancelled()?;
                    let mut context = relation_context(
                        &source_columns,
                        &row,
                        environment.parameters,
                        environment.outer_context.as_ref(),
                    );
                    prepare_subqueries(environment, &mut context, predicate)?;
                    if context.evaluate(predicate)?.as_predicate()? != Some(true) {
                        continue;
                    }
                    filtered.push(row)?;
                }
                Ok(())
            })?;
        filtered.finish()?
    } else {
        source.rows
    };

    let has_aggregate = select.projection.iter().any(select_item_has_aggregate)
        || select.having.as_ref().is_some_and(expression_has_aggregate);
    let windows = window_expressions(select);
    let mut columns = projection_columns(&select.projection, &source_columns)?;
    let hidden_order_columns =
        if !has_aggregate && select.group_by.is_empty() && windows.is_empty() && !select.distinct {
            hidden_order_columns(order_by, &columns, &source_columns)
        } else {
            Vec::new()
        };
    columns.extend(
        hidden_order_columns
            .iter()
            .map(|(_, column)| column.clone()),
    );
    let mut rows = if has_aggregate || !select.group_by.is_empty() {
        if !windows.is_empty()
            && select
                .projection
                .iter()
                .any(|item| matches!(item, SelectItem::Wildcard { .. }))
        {
            return Err(EngineError::feature_not_supported(
                "grouped window projections with wildcard columns",
            ));
        }
        let grouped = execute_grouped(
            environment,
            select,
            &source_columns,
            &filtered,
            !windows.is_empty(),
        )?;
        if windows.is_empty() {
            grouped
        } else {
            let hidden_expressions = grouped_window_input_expressions(select);
            let mut grouped_columns = columns.clone();
            grouped_columns.extend(hidden_expressions.iter().enumerate().map(|(index, _)| {
                RelationColumn {
                    output: OutputColumn {
                        name: format!("__GROUPED_WINDOW_INPUT_{index}"),
                        data_type: DataType::Text,
                        nullable: true,
                    },
                    qualifiers: Vec::new(),
                }
            }));
            apply_grouped_windows(
                environment,
                &grouped_columns,
                &grouped,
                &select.projection,
                &hidden_expressions,
                columns.len(),
            )?
        }
    } else {
        let mut projected = RowStoreBuilder::default();
        if windows.is_empty() {
            filtered.for_each_batch(DEFAULT_QUERY_BATCH_ROWS, |batch| {
                for row in batch {
                    environment.check_cancelled()?;
                    let mut context = relation_context(
                        &source_columns,
                        &row,
                        environment.parameters,
                        environment.outer_context.as_ref(),
                    );
                    prepare_projection_subqueries(environment, &mut context, &select.projection)?;
                    let mut projected_row =
                        project_row(&select.projection, &source_columns, &row, &context)?;
                    append_hidden_order_values(
                        environment,
                        &mut context,
                        &hidden_order_columns,
                        &mut projected_row,
                    )?;
                    projected.push(projected_row)?;
                }
                Ok(())
            })?;
        } else if matches!(&filtered, RowStore::Memory(_)) {
            let filtered = filtered.into_vec_bounded("window")?;
            let window_values = windows
                .iter()
                .map(|expression| {
                    evaluate_window_values(environment, &source_columns, &filtered, expression)
                })
                .collect::<EngineResult<Vec<_>>>();
            match window_values {
                Ok(window_values) => {
                    for (row_index, row) in filtered.iter().enumerate() {
                        environment.check_cancelled()?;
                        let mut context = relation_context(
                            &source_columns,
                            row,
                            environment.parameters,
                            environment.outer_context.as_ref(),
                        );
                        for (expression, values) in windows.iter().zip(&window_values) {
                            context.bind_computed(expression, values[row_index].clone());
                        }
                        prepare_projection_subqueries(
                            environment,
                            &mut context,
                            &select.projection,
                        )?;
                        projected.push(project_row(
                            &select.projection,
                            &source_columns,
                            row,
                            &context,
                        )?)?;
                    }
                }
                Err(error) if error.sqlstate == "54000" => project_partitioned_windows(
                    environment,
                    select,
                    &source_columns,
                    &RowStore::memory(filtered),
                    &windows,
                    &mut projected,
                )?,
                Err(error) => return Err(error),
            }
        } else {
            project_partitioned_windows(
                environment,
                select,
                &source_columns,
                &filtered,
                &windows,
                &mut projected,
            )?;
        }
        projected.finish()?
    };
    if select.distinct {
        rows = deduplicate_store(&rows, environment.cancellation)?;
    }
    let estimated_rows = u64::try_from(rows.len()).unwrap_or(u64::MAX);
    Ok(Relation {
        columns,
        rows,
        estimated_rows,
        hidden_columns: hidden_order_columns.len(),
    })
}

fn execute_count_star(
    environment: &mut QueryEnvironment<'_>,
    select: &SelectCore,
) -> EngineResult<Option<Relation>> {
    let Some(name) = count_star_table_name(select) else {
        return Ok(None);
    };
    let [SelectItem::Expr { expression, alias }] = select.projection.as_slice() else {
        unreachable!("COUNT(*) shape was already validated");
    };
    let Ok(table) = resolve_table(environment.catalog, environment.database_name, name) else {
        return Ok(None);
    };
    environment
        .transaction
        .record_read(ReadRange::full_table(table.id))?;
    let count = if let Some(count) = environment
        .runtime
        .visible_row_count(environment.transaction, table.id)
    {
        count
    } else {
        let mut count = 0_u64;
        let cancellation = environment.cancellation;
        environment.runtime.scan_batches(
            environment.transaction,
            table.id,
            DEFAULT_QUERY_BATCH_ROWS,
            |batch| {
                check_query_cancellation(cancellation)?;
                count =
                    count
                        .checked_add(u64::try_from(batch.len()).map_err(|_| {
                            EngineError::new("22003", "COUNT result is out of range")
                        })?)
                        .ok_or_else(|| EngineError::new("22003", "COUNT result is out of range"))?;
                Ok(())
            },
        )?;
        count
    };
    let count = i64::try_from(count)
        .map_err(|_| EngineError::new("22003", "COUNT result is out of range"))?;
    Ok(Some(Relation {
        columns: vec![RelationColumn {
            output: OutputColumn {
                name: alias
                    .as_ref()
                    .map_or_else(|| expression_name(expression), |alias| alias.value.clone()),
                data_type: DataType::BigInt,
                nullable: false,
            },
            qualifiers: Vec::new(),
        }],
        rows: RowStore::memory(vec![vec![Value::BigInt(count)]]),
        estimated_rows: 1,
        hidden_columns: 0,
    }))
}

fn count_star_table_name(select: &SelectCore) -> Option<&QualifiedName> {
    let ([SelectItem::Expr { expression, .. }], [TableRef::Table { name, .. }]) =
        (select.projection.as_slice(), select.from.as_slice())
    else {
        return None;
    };
    let ExprKind::FunctionCall(function) = &expression.kind else {
        return None;
    };
    (!select.distinct
        && select.where_clause.is_none()
        && select.group_by.is_empty()
        && select.having.is_none()
        && function_name(function) == "COUNT"
        && !function.distinct
        && function.filter.is_none()
        && function.over.is_none()
        && matches!(
            function.args.as_slice(),
            [Expr {
                kind: ExprKind::Star,
                ..
            }]
        ))
    .then_some(name)
}

fn execute_select_source(
    environment: &mut QueryEnvironment<'_>,
    references: &[TableRef],
    predicate: Option<&Expr>,
) -> EngineResult<Relation> {
    let ([TableRef::Table { name, alias, .. }], Some(predicate)) = (references, predicate) else {
        return execute_from(environment, references);
    };
    let Ok(table) = resolve_table(environment.catalog, environment.database_name, name) else {
        return execute_from(environment, references);
    };
    let qualifier = alias
        .as_ref()
        .map_or(table.name.as_str(), |alias| alias.value.as_str());
    let Some(key) = primary_key_lookup(table, qualifier, predicate, environment.parameters)? else {
        return execute_from(environment, references);
    };
    environment
        .transaction
        .record_read(ReadRange::point(table.id, key.clone()))?;
    let rows = environment
        .runtime
        .get(environment.transaction, table.id, &key)
        .map(|row| crate::engine::normalize_row(table, row))
        .transpose()?
        .into_iter()
        .collect();
    Ok(table_relation(table, qualifier, rows))
}

pub(crate) fn primary_key_lookup(
    table: &TableCatalog,
    qualifier: &str,
    predicate: &Expr,
    parameters: &[Value],
) -> EngineResult<Option<crate::Key>> {
    if table.primary_key.is_empty() {
        return Ok(None);
    }
    let mut values = HashMap::new();
    collect_column_equalities(
        &table.primary_key,
        qualifier,
        predicate,
        parameters,
        &mut values,
    )?;
    if !table
        .primary_key
        .iter()
        .all(|column| values.contains_key(&column.to_uppercase()))
    {
        return Ok(None);
    }
    let mut row = vec![Value::Null; table.columns.len()];
    for column in &table.primary_key {
        let position = crate::engine::column_index(table, column)?;
        let value = values
            .remove(&column.to_uppercase())
            .expect("complete primary key was checked");
        row[position] = crate::engine::coerce_value(value, &table.columns[position])?;
    }
    crate::engine::row_key(table, &row).map(Some)
}

fn collect_column_equalities(
    columns: &[String],
    qualifier: &str,
    expression: &Expr,
    parameters: &[Value],
    values: &mut HashMap<String, Value>,
) -> EngineResult<()> {
    let ExprKind::Binary { left, op, right } = &expression.kind else {
        return Ok(());
    };
    if *op == BinaryOperator::And {
        collect_column_equalities(columns, qualifier, left, parameters, values)?;
        collect_column_equalities(columns, qualifier, right, parameters, values)?;
        return Ok(());
    }
    if *op != BinaryOperator::Equal {
        return Ok(());
    }
    let (column, value) = if let Some(column) = indexed_column_reference(columns, qualifier, left) {
        (column, right)
    } else if let Some(column) = indexed_column_reference(columns, qualifier, right) {
        (column, left)
    } else {
        return Ok(());
    };
    let context = EvalContext::with_parameters(parameters);
    match context.evaluate(value) {
        Ok(value) => {
            values.insert(column.to_uppercase(), value);
            Ok(())
        }
        Err(error) if matches!(error.sqlstate, "42702" | "42703") => Ok(()),
        Err(error) => Err(error),
    }
}

fn indexed_column_reference<'a>(
    columns: &'a [String],
    qualifier: &str,
    expression: &Expr,
) -> Option<&'a str> {
    let (column, expression_qualifier) = match &expression.kind {
        ExprKind::Identifier(column) => (column.value.as_str(), None),
        ExprKind::QualifiedName(name) => {
            let column = name.parts.last()?.value.as_str();
            let qualifier = name
                .parts
                .len()
                .checked_sub(2)
                .and_then(|index| name.parts.get(index))?
                .value
                .as_str();
            (column, Some(qualifier))
        }
        _ => return None,
    };
    if expression_qualifier.is_some_and(|candidate| !candidate.eq_ignore_ascii_case(qualifier)) {
        return None;
    }
    columns
        .iter()
        .find(|candidate| candidate.eq_ignore_ascii_case(column))
        .map(String::as_str)
}

pub(crate) fn secondary_index_lookup(
    table: &TableCatalog,
    qualifier: &str,
    predicate: &Expr,
    parameters: &[Value],
) -> EngineResult<Option<(uuid::Uuid, Vec<u8>)>> {
    Ok(
        secondary_index_candidate(table, qualifier, predicate, parameters)?
            .map(|candidate| (candidate.index_id, candidate.key)),
    )
}

struct SecondaryIndexCandidate {
    index_id: uuid::Uuid,
    key: Vec<u8>,
    estimated_rows: u64,
    estimated_cost: u64,
    column_count: usize,
    unique: bool,
}

fn secondary_index_candidate(
    table: &TableCatalog,
    qualifier: &str,
    predicate: &Expr,
    parameters: &[Value],
) -> EngineResult<Option<SecondaryIndexCandidate>> {
    let mut candidates = Vec::new();
    for index in table
        .indexes
        .values()
        .filter(|index| index.state == IndexState::Ready)
    {
        if index
            .predicate
            .as_ref()
            .is_some_and(|required| !predicate_contains(predicate, required))
        {
            continue;
        }
        let simple_columns = !index.columns.is_empty()
            && (index.key_expressions.is_empty()
                || index.columns.len() == index.key_expressions.len());
        let key_values = if simple_columns {
            let mut values = HashMap::new();
            collect_column_equalities(
                &index.columns,
                qualifier,
                predicate,
                parameters,
                &mut values,
            )?;
            if !index
                .columns
                .iter()
                .all(|column| values.contains_key(&column.to_uppercase()))
            {
                continue;
            }
            index
                .columns
                .iter()
                .map(|column| {
                    let position = crate::engine::column_index(table, column)?;
                    let value = values
                        .remove(&column.to_uppercase())
                        .expect("complete secondary index key was checked");
                    crate::engine::coerce_value(value, &table.columns[position])
                })
                .collect::<EngineResult<Vec<_>>>()?
        } else {
            let Some(values) = expression_index_values(index, predicate, parameters)? else {
                continue;
            };
            values
        };
        if key_values.iter().any(Value::is_null) {
            continue;
        }
        let key = serde_json::to_vec(&key_values)
            .map_err(|error| EngineError::new("XX001", format!("encode index lookup: {error}")))?;
        let estimated_rows = estimated_index_rows(table, index);
        let estimated_cost = estimated_rows.saturating_mul(2).saturating_add(4);
        candidates.push(SecondaryIndexCandidate {
            index_id: index.id,
            key,
            estimated_rows,
            estimated_cost,
            column_count: if index.key_expressions.is_empty() {
                index.columns.len()
            } else {
                index.key_expressions.len()
            },
            unique: index.unique,
        });
    }
    Ok(candidates.into_iter().min_by_key(|candidate| {
        (
            candidate.estimated_cost,
            std::cmp::Reverse(candidate.column_count),
            std::cmp::Reverse(candidate.unique),
        )
    }))
}

fn predicate_contains(predicate: &Expr, required: &Expr) -> bool {
    if expression_signature(predicate) == expression_signature(required) {
        return true;
    }
    matches!(
        &predicate.kind,
        ExprKind::Binary {
            left,
            op: BinaryOperator::And,
            right,
        } if predicate_contains(left, required) || predicate_contains(right, required)
    )
}

fn expression_index_values(
    index: &crate::IndexCatalog,
    predicate: &Expr,
    parameters: &[Value],
) -> EngineResult<Option<Vec<Value>>> {
    let mut values = HashMap::<String, Value>::new();
    collect_expression_equalities(predicate, parameters, &mut values)?;
    let mut key = Vec::with_capacity(index.key_expressions.len());
    for expression in &index.key_expressions {
        let Some(value) = values.get(&expression_signature(expression)).cloned() else {
            return Ok(None);
        };
        key.push(value);
    }
    Ok(Some(key))
}

fn collect_expression_equalities(
    predicate: &Expr,
    parameters: &[Value],
    values: &mut HashMap<String, Value>,
) -> EngineResult<()> {
    let ExprKind::Binary { left, op, right } = &predicate.kind else {
        return Ok(());
    };
    if *op == BinaryOperator::And {
        collect_expression_equalities(left, parameters, values)?;
        collect_expression_equalities(right, parameters, values)?;
        return Ok(());
    }
    if *op != BinaryOperator::Equal {
        return Ok(());
    }
    let context = EvalContext::with_parameters(parameters);
    if let Ok(value) = context.evaluate(right) {
        values.insert(expression_signature(left), value);
    }
    if let Ok(value) = context.evaluate(left) {
        values.insert(expression_signature(right), value);
    }
    Ok(())
}

fn expression_signature(expression: &Expr) -> String {
    fn remove_spans(value: &mut serde_json::Value) {
        match value {
            serde_json::Value::Object(object) => {
                object.remove("span");
                for value in object.values_mut() {
                    remove_spans(value);
                }
            }
            serde_json::Value::Array(values) => {
                for value in values {
                    remove_spans(value);
                }
            }
            _ => {}
        }
    }
    let mut value = serde_json::to_value(expression).expect("SQL expressions are serializable");
    remove_spans(&mut value);
    serde_json::to_string(&value).expect("normalized SQL expression is serializable")
}

fn estimated_index_rows(table: &TableCatalog, index: &crate::IndexCatalog) -> u64 {
    if index.unique {
        return 1;
    }
    let row_count = table.statistics.row_count.max(1);
    if table.statistics.analyzed_sequence == 0 {
        return 1;
    }
    if index.columns.is_empty() {
        return row_count.div_ceil(10).max(1);
    }
    let distinct = index
        .columns
        .iter()
        .filter_map(|column| table.statistics.columns.get(column))
        .map(|statistics| statistics.distinct_count.max(1))
        .fold(1_u64, |combined, distinct| {
            combined.saturating_mul(distinct).min(row_count)
        });
    row_count.div_ceil(distinct.max(1))
}

#[allow(clippy::too_many_lines)]
fn execute_grouped(
    environment: &mut QueryEnvironment<'_>,
    select: &SelectCore,
    source_columns: &[RelationColumn],
    filtered: &RowStore,
    include_window_inputs: bool,
) -> EngineResult<RowStore> {
    let aggregate_expressions = aggregate_expressions(select);
    let mut groups = Vec::<StreamingGroup>::new();
    let mut state_bytes = 0_usize;
    if select.group_by.is_empty() {
        groups.push(StreamingGroup::new(
            vec![Value::Null; source_columns.len()],
            aggregate_expressions.len(),
        ));
    } else {
        groups.reserve(filtered.len().min(DEFAULT_QUERY_BATCH_ROWS));
    }
    let mut group_indexes = HashMap::<Vec<u8>, usize>::new();
    filtered.for_each_batch(DEFAULT_QUERY_BATCH_ROWS, |batch| {
        for row in batch {
            environment.check_cancelled()?;
            let mut context = relation_context(
                source_columns,
                &row,
                environment.parameters,
                environment.outer_context.as_ref(),
            );
            let mut key = Vec::with_capacity(select.group_by.len());
            for expression in &select.group_by {
                prepare_subqueries(environment, &mut context, expression)?;
                key.push(context.evaluate(expression)?);
            }
            let encoded = row_key(&key)?;
            let index = if select.group_by.is_empty() {
                0
            } else if let Some(index) = group_indexes.get(&encoded) {
                *index
            } else {
                state_bytes = state_bytes
                    .saturating_add(encoded.len())
                    .saturating_add(serialized_row_bytes(&row)?)
                    .saturating_add(128);
                ensure_query_state_budget(state_bytes, "aggregate")?;
                let index = groups.len();
                groups.push(StreamingGroup::new(
                    row.clone(),
                    aggregate_expressions.len(),
                ));
                group_indexes.insert(encoded, index);
                index
            };
            if select.group_by.is_empty() && groups[index].row_count == 0 {
                groups[index].representative.clone_from(&row);
                state_bytes = state_bytes.saturating_add(serialized_row_bytes(&row)?);
                ensure_query_state_budget(state_bytes, "aggregate")?;
            }
            groups[index].row_count = groups[index].row_count.saturating_add(1);
            for (state, expression) in groups[index]
                .aggregates
                .iter_mut()
                .zip(&aggregate_expressions)
            {
                state_bytes = state_bytes.saturating_add(state.update(
                    environment,
                    source_columns,
                    &row,
                    expression,
                )?);
                ensure_query_state_budget(state_bytes, "aggregate")?;
            }
        }
        Ok(())
    })?;

    let mut result = RowStoreBuilder::default();
    for group in groups {
        environment.check_cancelled()?;
        let mut context = relation_context(
            source_columns,
            &group.representative,
            environment.parameters,
            environment.outer_context.as_ref(),
        );
        for (state, expression) in group.aggregates.into_iter().zip(&aggregate_expressions) {
            let value = state.finish(expression)?;
            context.bind_computed(expression, value);
        }
        if let Some(having) = &select.having {
            prepare_subqueries(environment, &mut context, having)?;
            if context.evaluate(having)?.as_predicate()? != Some(true) {
                continue;
            }
        }
        prepare_projection_subqueries(environment, &mut context, &select.projection)?;
        let mut row = project_grouped_row(
            &select.projection,
            source_columns,
            &group.representative,
            &context,
        )?;
        if include_window_inputs {
            for expression in grouped_window_input_expressions(select) {
                prepare_subqueries(environment, &mut context, &expression)?;
                row.push(context.evaluate(&expression)?);
            }
        }
        result.push(row)?;
    }
    result.finish()
}

fn project_grouped_row(
    projection: &[SelectItem],
    source: &[RelationColumn],
    source_row: &Row,
    context: &EvalContext<'_>,
) -> EngineResult<Row> {
    let mut row = Vec::new();
    for item in projection {
        match item {
            SelectItem::Wildcard { qualifier, .. } => {
                for (index, _) in wildcard_columns(source, qualifier.as_ref()) {
                    row.push(source_row[index].clone());
                }
            }
            SelectItem::Expr { expression, .. } if is_top_level_window(expression) => {
                row.push(Value::Null);
            }
            SelectItem::Expr { expression, .. } if expression_has_window(expression) => {
                return Err(EngineError::feature_not_supported(
                    "grouped window expressions must be top-level projection items",
                ));
            }
            SelectItem::Expr { expression, .. } => row.push(context.evaluate(expression)?),
        }
    }
    Ok(row)
}

fn apply_grouped_windows(
    environment: &mut QueryEnvironment<'_>,
    columns: &[RelationColumn],
    rows: &RowStore,
    projection: &[SelectItem],
    hidden_expressions: &[Expr],
    public_column_count: usize,
) -> EngineResult<RowStore> {
    let windows = projection
        .iter()
        .enumerate()
        .filter_map(|(index, item)| match item {
            SelectItem::Expr { expression, .. } if is_top_level_window(expression) => {
                Some((index, expression))
            }
            _ => None,
        })
        .collect::<Vec<_>>();
    let mut bindings = projection
        .iter()
        .enumerate()
        .filter_map(|(index, item)| match item {
            SelectItem::Expr { expression, .. } if !expression_has_window(expression) => {
                Some((expression.clone(), index))
            }
            _ => None,
        })
        .collect::<Vec<_>>();
    bindings.extend(
        hidden_expressions
            .iter()
            .cloned()
            .enumerate()
            .map(|(index, expression)| (expression, public_column_count + index)),
    );
    let previous_bindings = std::mem::replace(&mut environment.row_computed_bindings, bindings);
    let result = (|| {
        let mut values = windows
            .iter()
            .map(|(_, expression)| {
                evaluate_partitioned_window_values(environment, columns, rows, expression)
            })
            .collect::<EngineResult<Vec<_>>>()?;
        let mut output = RowStoreBuilder::default();
        let mut row_index = 0_usize;
        rows.for_each_batch(DEFAULT_QUERY_BATCH_ROWS, |batch| {
            for mut row in batch {
                environment.check_cancelled()?;
                for ((column_index, _), values) in windows.iter().zip(&mut values) {
                    let value = values
                        .next(environment.cancellation)?
                        .ok_or_else(|| EngineError::new("XX001", "window result is incomplete"))?;
                    if value.row_index != row_index {
                        return Err(EngineError::new(
                            "XX001",
                            "window result order does not match its grouped row",
                        ));
                    }
                    row[*column_index] = value.value;
                }
                row.truncate(public_column_count);
                output.push(row)?;
                row_index = row_index.saturating_add(1);
            }
            Ok(())
        })?;
        for values in &mut values {
            if values.next(environment.cancellation)?.is_some() {
                return Err(EngineError::new(
                    "XX001",
                    "window result contains more rows than its grouped source",
                ));
            }
        }
        output.finish()
    })();
    environment.row_computed_bindings = previous_bindings;
    result
}

fn grouped_window_input_expressions(select: &SelectCore) -> Vec<Expr> {
    let mut expressions = select.group_by.clone();
    expressions.extend(aggregate_expressions(select));
    let group_signatures = select
        .group_by
        .iter()
        .map(expression_signature)
        .collect::<HashSet<_>>();
    for window in window_expressions(select) {
        collect_grouped_window_references(&window, &group_signatures, &mut expressions);
    }
    expressions.dedup();
    expressions
}

fn collect_grouped_window_references(
    expression: &Expr,
    group_signatures: &HashSet<String>,
    output: &mut Vec<Expr>,
) {
    walk_child_expressions(expression, |child| {
        if group_signatures.contains(&expression_signature(child)) {
            output.push(child.clone());
        }
        collect_grouped_window_references(child, group_signatures, output);
    });
}

fn is_top_level_window(expression: &Expr) -> bool {
    matches!(
        &expression.kind,
        ExprKind::FunctionCall(function) if function.over.is_some()
    )
}

struct StreamingGroup {
    representative: Row,
    row_count: u64,
    aggregates: Vec<StreamingAggregate>,
}

impl StreamingGroup {
    fn new(representative: Row, aggregate_count: usize) -> Self {
        Self {
            representative,
            row_count: 0,
            aggregates: (0..aggregate_count)
                .map(|_| StreamingAggregate::default())
                .collect(),
        }
    }
}

#[derive(Default)]
struct StreamingAggregate {
    count: u64,
    sum: Option<Value>,
    extreme: Option<Value>,
    seen: Option<HashSet<Vec<u8>>>,
}

impl StreamingAggregate {
    fn update(
        &mut self,
        environment: &mut QueryEnvironment<'_>,
        source: &[RelationColumn],
        row: &Row,
        expression: &Expr,
    ) -> EngineResult<usize> {
        let ExprKind::FunctionCall(function) = &expression.kind else {
            return Err(EngineError::new("XX000", "aggregate expression is invalid"));
        };
        let name = function_name(function);
        let mut context = relation_context(
            source,
            row,
            environment.parameters,
            environment.outer_context.as_ref(),
        );
        if let Some(filter) = &function.filter {
            prepare_subqueries(environment, &mut context, filter)?;
            if context.evaluate(filter)?.as_predicate()? != Some(true) {
                return Ok(0);
            }
        }
        let count_star = name == "COUNT"
            && function.args.len() == 1
            && matches!(function.args[0].kind, ExprKind::Star);
        let value = if count_star {
            Value::BigInt(1)
        } else {
            let argument = function
                .args
                .first()
                .ok_or_else(|| EngineError::new("42601", format!("{name} requires an argument")))?;
            prepare_subqueries(environment, &mut context, argument)?;
            context.evaluate(argument)?
        };
        if value.is_null() {
            return Ok(0);
        }
        let mut added_bytes = 0;
        if function.distinct {
            let encoded = serde_json::to_vec(&value).map_err(|error| {
                EngineError::new("XX001", format!("encode aggregate value: {error}"))
            })?;
            let seen = self.seen.get_or_insert_with(HashSet::new);
            if !seen.insert(encoded.clone()) {
                return Ok(0);
            }
            added_bytes = encoded.len().saturating_add(32);
        }
        self.count = self.count.saturating_add(1);
        match name.as_str() {
            "COUNT" => {}
            "SUM" | "AVG" => {
                self.sum = Some(match self.sum.take() {
                    Some(sum) => sum_values(&[sum, value])?,
                    None => sum_values(&[value])?,
                });
            }
            "MIN" | "MAX" => {
                let replace = if let Some(extreme) = &self.extreme {
                    let ordering = value.partial_sql_cmp(extreme)?.ok_or_else(|| {
                        EngineError::new("42804", "aggregate values are not comparable")
                    })?;
                    (name == "MAX" && ordering == Ordering::Greater)
                        || (name == "MIN" && ordering == Ordering::Less)
                } else {
                    true
                };
                if replace {
                    self.extreme = Some(value);
                }
            }
            _ => return Err(EngineError::new("XX000", "unknown aggregate function")),
        }
        Ok(added_bytes)
    }

    fn finish(self, expression: &Expr) -> EngineResult<Value> {
        let ExprKind::FunctionCall(function) = &expression.kind else {
            return Err(EngineError::new("XX000", "aggregate expression is invalid"));
        };
        match function_name(function).as_str() {
            "COUNT" => i64::try_from(self.count)
                .map(Value::BigInt)
                .map_err(|_| EngineError::new("22003", "COUNT result is out of range")),
            "SUM" => Ok(self.sum.unwrap_or(Value::Null)),
            "AVG" => average_sum(self.sum, self.count),
            "MIN" | "MAX" => Ok(self.extreme.unwrap_or(Value::Null)),
            _ => Err(EngineError::new("XX000", "unknown aggregate function")),
        }
    }
}

fn average_sum(sum: Option<Value>, count: u64) -> EngineResult<Value> {
    let Some(sum) = sum else {
        return Ok(Value::Null);
    };
    let count =
        u32::try_from(count).map_err(|_| EngineError::new("22003", "AVG count is out of range"))?;
    match sum {
        Value::BigInt(sum) => Decimal::from(sum)
            .checked_div(Decimal::from(count))
            .map(Value::Decimal)
            .ok_or_else(|| EngineError::new("22012", "AVG division failed")),
        Value::Decimal(sum) => sum
            .checked_div(Decimal::from(count))
            .map(Value::Decimal)
            .ok_or_else(|| EngineError::new("22012", "AVG division failed")),
        Value::Double(sum) => Ok(Value::Double(sum / f64::from(count))),
        _ => incompatible_aggregate(),
    }
}

fn serialized_row_bytes(row: &Row) -> EngineResult<usize> {
    serde_json::to_vec(row)
        .map(|encoded| encoded.len())
        .map_err(|error| EngineError::new("XX001", format!("size query row: {error}")))
}

fn ensure_query_state_budget(bytes: usize, operator: &str) -> EngineResult<()> {
    if bytes <= DEFAULT_QUERY_MEMORY_BYTES {
        return Ok(());
    }
    Err(EngineError::new(
        "54000",
        format!(
            "{operator} state exceeds the {DEFAULT_QUERY_MEMORY_BYTES} byte query memory budget"
        ),
    ))
}

fn ensure_materialized_rows_budget(operator: &str, row_sets: &[&[Row]]) -> EngineResult<()> {
    let mut bytes = 0_usize;
    for rows in row_sets {
        for row in *rows {
            bytes = bytes.saturating_add(serialized_row_bytes(row)?);
            ensure_query_state_budget(bytes, operator)?;
        }
    }
    Ok(())
}

fn execute_from(
    environment: &mut QueryEnvironment<'_>,
    references: &[TableRef],
) -> EngineResult<Relation> {
    let empty = || Relation {
        columns: Vec::new(),
        rows: RowStore::memory(vec![Vec::new()]),
        estimated_rows: 1,
        hidden_columns: 0,
    };
    let mut references = references.iter();
    let Some(first) = references.next() else {
        return Ok(empty());
    };
    environment.check_cancelled()?;
    let mut relation = execute_table_ref(environment, first)?;
    for reference in references {
        environment.check_cancelled()?;
        relation = if is_lateral_ref(reference) {
            execute_lateral_join(
                environment,
                relation,
                JoinKind::Cross,
                reference,
                &JoinConstraint::None,
            )?
        } else {
            let right = execute_table_ref(environment, reference)?;
            execute_join(
                environment,
                &relation,
                JoinKind::Cross,
                &right,
                &JoinConstraint::None,
            )?
        };
    }
    Ok(relation)
}

fn execute_table_ref(
    environment: &mut QueryEnvironment<'_>,
    reference: &TableRef,
) -> EngineResult<Relation> {
    match reference {
        TableRef::Table { name, alias, .. } => {
            execute_named_source(environment, name, alias.as_ref())
        }
        TableRef::Subquery {
            query,
            alias,
            lateral,
            ..
        } => {
            if *lateral && environment.outer_context.is_none() {
                return Err(EngineError::feature_not_supported(
                    "LATERAL subquery without a left-hand source",
                ));
            }
            let mut relation = execute_query(environment, query)?;
            for column in &mut relation.columns {
                column.qualifiers = vec![alias.value.clone()];
            }
            Ok(relation)
        }
        TableRef::Values { rows, alias, .. } => {
            let width = rows.first().map_or(0, Vec::len);
            let qualifier = alias.as_ref().map(|alias| alias.value.clone());
            let mut values = Vec::with_capacity(rows.len());
            for expressions in rows {
                environment.check_cancelled()?;
                if expressions.len() != width {
                    return Err(EngineError::new(
                        "42601",
                        "VALUES rows must have the same column count",
                    ));
                }
                let mut context = EvalContext::with_parameters(environment.parameters);
                if let Some(outer) = &environment.outer_context {
                    context.inherit_bindings(outer);
                }
                let mut row = Vec::with_capacity(width);
                for expression in expressions {
                    prepare_subqueries(environment, &mut context, expression)?;
                    row.push(context.evaluate(expression)?);
                }
                values.push(row);
            }
            let estimated_rows = u64::try_from(values.len()).unwrap_or(u64::MAX);
            Ok(Relation {
                columns: (0..width)
                    .map(|index| RelationColumn {
                        output: OutputColumn {
                            name: format!("COLUMN{}", index + 1),
                            data_type: DataType::Text,
                            nullable: true,
                        },
                        qualifiers: qualifier.clone().into_iter().collect(),
                    })
                    .collect(),
                rows: RowStore::memory(values),
                estimated_rows,
                hidden_columns: 0,
            })
        }
        TableRef::Join {
            left,
            kind,
            right,
            constraint,
            ..
        } => {
            let left = execute_table_ref(environment, left)?;
            if is_lateral_ref(right) {
                execute_lateral_join(environment, left, *kind, right, constraint)
            } else {
                let right = execute_table_ref(environment, right)?;
                execute_join(environment, &left, *kind, &right, constraint)
            }
        }
    }
}

fn is_lateral_ref(reference: &TableRef) -> bool {
    matches!(reference, TableRef::Subquery { lateral: true, .. })
}

fn execute_lateral_join(
    environment: &mut QueryEnvironment<'_>,
    left: Relation,
    kind: JoinKind,
    right_reference: &TableRef,
    constraint: &JoinConstraint,
) -> EngineResult<Relation> {
    if matches!(kind, JoinKind::Right | JoinKind::Full) {
        return Err(EngineError::feature_not_supported(
            "RIGHT/FULL JOIN LATERAL",
        ));
    }
    let left_columns = left.columns;
    let left_estimated_rows = left.estimated_rows;
    let mut columns = None;
    let mut rows = RowStoreBuilder::default();
    let mut saw_left = false;
    left.rows
        .for_each_batch(DEFAULT_QUERY_BATCH_ROWS, |batch| {
            for left_row in batch {
                environment.check_cancelled()?;
                saw_left = true;
                let outer = relation_context(
                    &left_columns,
                    &left_row,
                    environment.parameters,
                    environment.outer_context.as_ref(),
                );
                let previous = environment.outer_context.replace(outer.outer_scope());
                let right = execute_table_ref(environment, right_reference);
                environment.outer_context = previous;
                let right = right?;
                let one_left = Relation {
                    columns: left_columns.clone(),
                    rows: RowStore::memory(vec![left_row]),
                    estimated_rows: 1,
                    hidden_columns: 0,
                };
                let joined = execute_join(environment, &one_left, kind, &right, constraint)?;
                if columns.is_none() {
                    columns = Some(joined.columns.clone());
                }
                joined
                    .rows
                    .for_each_batch(DEFAULT_QUERY_BATCH_ROWS, |batch| {
                        for row in batch {
                            rows.push(row)?;
                        }
                        Ok(())
                    })?;
            }
            Ok(())
        })?;
    if !saw_left {
        let null_row = vec![Value::Null; left_columns.len()];
        let outer = relation_context(
            &left_columns,
            &null_row,
            environment.parameters,
            environment.outer_context.as_ref(),
        );
        let previous = environment.outer_context.replace(outer.outer_scope());
        let right = execute_table_ref(environment, right_reference);
        environment.outer_context = previous;
        let right = right?;
        let using = join_columns(&left_columns, &right.columns, kind, constraint)?;
        columns = Some(joined_columns(&left_columns, &right.columns, kind, &using));
    }
    Ok(Relation {
        columns: columns.unwrap_or(left_columns),
        rows: rows.finish()?,
        estimated_rows: left_estimated_rows,
        hidden_columns: 0,
    })
}

fn execute_named_source(
    environment: &mut QueryEnvironment<'_>,
    name: &QualifiedName,
    alias: Option<&newerdb_sql::Ident>,
) -> EngineResult<Relation> {
    if let Some(mut relation) = information_schema_relation(environment, name)? {
        let qualifier = alias.map_or_else(
            || {
                name.last()
                    .map_or_else(String::new, |name| name.value.clone())
            },
            |alias| alias.value.clone(),
        );
        for column in &mut relation.columns {
            column.qualifiers = vec![qualifier.clone()];
        }
        return Ok(relation);
    }
    if let Ok(table) = resolve_table(environment.catalog, environment.database_name, name) {
        environment
            .transaction
            .record_read(ReadRange::full_table(table.id))?;
        let qualifier = alias.map_or_else(|| table.name.clone(), |alias| alias.value.clone());
        let mut rows = RowStoreBuilder::default();
        environment.runtime.scan_batches(
            environment.transaction,
            table.id,
            DEFAULT_QUERY_BATCH_ROWS,
            |batch| {
                for (_, row) in batch {
                    rows.push(crate::engine::normalize_row(table, row)?)?;
                }
                Ok(())
            },
        )?;
        return Ok(table_relation_store(table, &qualifier, rows.finish()?));
    }
    let view = resolve_view(environment.catalog, environment.database_name, name)?.clone();
    if environment.view_stack.contains(&view.id) {
        return Err(EngineError::new("42P17", "recursive view reference"));
    }
    environment.view_stack.push(view.id);
    let relation = execute_query(environment, &view.query);
    environment.view_stack.pop();
    let mut relation = relation?;
    if !view.columns.is_empty() {
        if view.columns.len() != relation.columns.len() {
            return Err(EngineError::new(
                "42P16",
                "view column list does not match query output",
            ));
        }
        for (column, name) in relation.columns.iter_mut().zip(&view.columns) {
            column.output.name.clone_from(name);
        }
    }
    let qualifier = alias.map_or_else(|| view.name.clone(), |alias| alias.value.clone());
    for column in &mut relation.columns {
        column.qualifiers = vec![qualifier.clone()];
    }
    Ok(relation)
}

fn table_relation(table: &TableCatalog, qualifier: &str, rows: Vec<Row>) -> Relation {
    table_relation_store(table, qualifier, RowStore::memory(rows))
}

fn table_relation_store(table: &TableCatalog, qualifier: &str, rows: RowStore) -> Relation {
    let estimated_rows = if table.statistics.analyzed_sequence == 0 {
        u64::try_from(rows.len()).unwrap_or(u64::MAX)
    } else {
        table.statistics.row_count.max(1)
    };
    Relation {
        columns: table
            .columns
            .iter()
            .map(|column| RelationColumn {
                output: OutputColumn {
                    name: column.name.clone(),
                    data_type: column.data_type.clone(),
                    nullable: column.nullable,
                },
                qualifiers: vec![qualifier.to_owned()],
            })
            .collect(),
        rows,
        estimated_rows,
        hidden_columns: 0,
    }
}

fn information_schema_relation(
    environment: &QueryEnvironment<'_>,
    name: &QualifiedName,
) -> EngineResult<Option<Relation>> {
    let [schema, object] = name.parts.as_slice() else {
        return Ok(None);
    };
    if !schema.value.eq_ignore_ascii_case("INFORMATION_SCHEMA") {
        return Ok(None);
    }
    let database = environment.catalog.database(environment.database_name)?;
    let relation = match object.value.as_str() {
        "SCHEMATA" => Relation {
            columns: information_columns(&[("SCHEMA_NAME", DataType::Text)]),
            rows: RowStore::memory(
                database
                    .schemas
                    .values()
                    .map(|schema| vec![Value::String(schema.name.clone())])
                    .collect(),
            ),
            estimated_rows: u64::try_from(database.schemas.len()).unwrap_or(u64::MAX),
            hidden_columns: 0,
        },
        "TABLES" => {
            let mut rows = Vec::new();
            for schema in database.schemas.values() {
                rows.extend(schema.tables.values().map(|table| {
                    vec![
                        Value::String(schema.name.clone()),
                        Value::String(table.name.clone()),
                        Value::String("BASE TABLE".to_owned()),
                    ]
                }));
                rows.extend(schema.views.values().map(|view| {
                    vec![
                        Value::String(schema.name.clone()),
                        Value::String(view.name.clone()),
                        Value::String("VIEW".to_owned()),
                    ]
                }));
            }
            let estimated_rows = u64::try_from(rows.len()).unwrap_or(u64::MAX);
            Relation {
                columns: information_columns(&[
                    ("TABLE_SCHEMA", DataType::Text),
                    ("TABLE_NAME", DataType::Text),
                    ("TABLE_TYPE", DataType::Text),
                ]),
                rows: RowStore::memory(rows),
                estimated_rows,
                hidden_columns: 0,
            }
        }
        "COLUMNS" => {
            let mut rows = Vec::new();
            for schema in database.schemas.values() {
                for table in schema.tables.values() {
                    for (position, column) in table.columns.iter().enumerate() {
                        rows.push(vec![
                            Value::String(schema.name.clone()),
                            Value::String(table.name.clone()),
                            Value::String(column.name.clone()),
                            Value::BigInt(i64::try_from(position + 1).map_err(|_| {
                                EngineError::new("22003", "column ordinal is out of range")
                            })?),
                            Value::String(data_type_name(&column.data_type)),
                            Value::String(if column.nullable { "YES" } else { "NO" }.to_owned()),
                        ]);
                    }
                }
            }
            let estimated_rows = u64::try_from(rows.len()).unwrap_or(u64::MAX);
            Relation {
                columns: information_columns(&[
                    ("TABLE_SCHEMA", DataType::Text),
                    ("TABLE_NAME", DataType::Text),
                    ("COLUMN_NAME", DataType::Text),
                    ("ORDINAL_POSITION", DataType::BigInt),
                    ("DATA_TYPE", DataType::Text),
                    ("IS_NULLABLE", DataType::Text),
                ]),
                rows: RowStore::memory(rows),
                estimated_rows,
                hidden_columns: 0,
            }
        }
        _ => {
            return Err(EngineError::new(
                "42P01",
                format!("information schema view {} does not exist", object.value),
            ));
        }
    };
    Ok(Some(relation))
}

fn information_columns(columns: &[(&str, DataType)]) -> Vec<RelationColumn> {
    columns
        .iter()
        .map(|(name, data_type)| RelationColumn {
            output: OutputColumn {
                name: (*name).to_owned(),
                data_type: data_type.clone(),
                nullable: false,
            },
            qualifiers: Vec::new(),
        })
        .collect()
}

fn data_type_name(data_type: &DataType) -> String {
    match data_type {
        DataType::Boolean => "BOOLEAN".to_owned(),
        DataType::SmallInt => "SMALLINT".to_owned(),
        DataType::Integer => "INTEGER".to_owned(),
        DataType::BigInt => "BIGINT".to_owned(),
        DataType::Decimal { precision, scale } => format!("DECIMAL({precision},{scale})"),
        DataType::Real => "REAL".to_owned(),
        DataType::Double => "DOUBLE PRECISION".to_owned(),
        DataType::Char { length } => format!("CHAR({length})"),
        DataType::Varchar { length } => format!("VARCHAR({length})"),
        DataType::Text => "TEXT".to_owned(),
        DataType::Binary { length } => length.map_or_else(
            || "VARBINARY".to_owned(),
            |length| format!("VARBINARY({length})"),
        ),
        DataType::Date => "DATE".to_owned(),
        DataType::Time => "TIME".to_owned(),
        DataType::Timestamp => "TIMESTAMP".to_owned(),
        DataType::Interval => "INTERVAL".to_owned(),
        DataType::Uuid => "UUID".to_owned(),
        DataType::Json => "JSON".to_owned(),
    }
}

fn execute_join(
    environment: &mut QueryEnvironment<'_>,
    left: &Relation,
    kind: JoinKind,
    right: &Relation,
    constraint: &JoinConstraint,
) -> EngineResult<Relation> {
    let using = join_columns(&left.columns, &right.columns, kind, constraint)?;
    let columns = joined_columns(&left.columns, &right.columns, kind, &using);
    if !using.is_empty()
        && (matches!(constraint, JoinConstraint::Using(_)) || kind == JoinKind::Natural)
        && hash_join_supported(&left.columns, &right.columns, &using)
    {
        return execute_hash_join(environment.cancellation, left, kind, right, &using, columns);
    }
    let left_rows = left.rows.read_all_bounded("nested-loop join")?;
    let right_rows = right.rows.read_all_bounded("nested-loop join")?;
    ensure_materialized_rows_budget("nested-loop join", &[&left_rows, &right_rows])?;
    let mut rows = RowStoreBuilder::default();
    let mut matched_right = vec![false; right_rows.len()];
    for left_row in &left_rows {
        environment.check_cancelled()?;
        let mut matched = false;
        for (right_index, right_row) in right_rows.iter().enumerate() {
            environment.check_cancelled()?;
            let combined = raw_join_row(left_row, right_row);
            let raw_columns = raw_join_columns(&left.columns, &right.columns);
            let condition_matches = match constraint {
                JoinConstraint::On(expression) => {
                    let mut context = relation_context(
                        &raw_columns,
                        &combined,
                        environment.parameters,
                        environment.outer_context.as_ref(),
                    );
                    prepare_subqueries(environment, &mut context, expression)?;
                    context.evaluate(expression)?.as_predicate()? == Some(true)
                }
                JoinConstraint::Using(_) => using.iter().all(|(left_index, right_index)| {
                    left_row[*left_index].sql_eq(&right_row[*right_index]) == Some(true)
                }),
                JoinConstraint::None if kind == JoinKind::Natural => {
                    using.iter().all(|(left_index, right_index)| {
                        left_row[*left_index].sql_eq(&right_row[*right_index]) == Some(true)
                    })
                }
                JoinConstraint::None => true,
            };
            if condition_matches {
                matched = true;
                matched_right[right_index] = true;
                rows.push(project_join_row(
                    Some(left_row),
                    Some(right_row),
                    left.columns.len(),
                    right.columns.len(),
                    &using,
                ))?;
            }
        }
        if !matched && matches!(kind, JoinKind::Left | JoinKind::Full) {
            rows.push(project_join_row(
                Some(left_row),
                None,
                left.columns.len(),
                right.columns.len(),
                &using,
            ))?;
        }
    }
    if matches!(kind, JoinKind::Right | JoinKind::Full) {
        for (right_index, right_row) in right_rows.iter().enumerate() {
            environment.check_cancelled()?;
            if !matched_right[right_index] {
                rows.push(project_join_row(
                    None,
                    Some(right_row),
                    left.columns.len(),
                    right.columns.len(),
                    &using,
                ))?;
            }
        }
    }
    Ok(Relation {
        columns,
        rows: rows.finish()?,
        estimated_rows: estimate_join_rows(left, right, &using),
        hidden_columns: 0,
    })
}

fn hash_join_supported(
    left: &[RelationColumn],
    right: &[RelationColumn],
    using: &[(usize, usize)],
) -> bool {
    using.iter().all(|(left_index, right_index)| {
        let left = hash_join_type_family(&left[*left_index].output.data_type);
        left.is_some() && left == hash_join_type_family(&right[*right_index].output.data_type)
    })
}

fn hash_join_type_family(data_type: &DataType) -> Option<u8> {
    match data_type {
        DataType::Boolean => Some(1),
        DataType::SmallInt => Some(2),
        DataType::Integer => Some(3),
        DataType::BigInt => Some(4),
        DataType::Char { .. } | DataType::Varchar { .. } | DataType::Text => Some(5),
        DataType::Binary { .. } => Some(6),
        DataType::Date => Some(7),
        DataType::Time => Some(8),
        DataType::Timestamp => Some(9),
        DataType::Interval => Some(10),
        DataType::Uuid => Some(11),
        DataType::Decimal { .. } | DataType::Real | DataType::Double | DataType::Json => None,
    }
}

fn execute_hash_join(
    cancellation: Option<&AtomicBool>,
    left: &Relation,
    kind: JoinKind,
    right: &Relation,
    using: &[(usize, usize)],
    columns: Vec<RelationColumn>,
) -> EngineResult<Relation> {
    let widths = (left.columns.len(), right.columns.len());
    let rows = if left.estimated_rows <= right.estimated_rows {
        match left.rows.read_all_bounded("hash join build") {
            Ok(left_rows) => {
                ensure_materialized_rows_budget("hash join build", &[&left_rows])?;
                match hash_join_with_left_build(
                    cancellation,
                    &left_rows,
                    &right.rows,
                    kind,
                    using,
                    widths,
                ) {
                    Ok(rows) => rows,
                    Err(error) if error.sqlstate == "54000" => partitioned_hash_join(
                        cancellation,
                        &left.rows,
                        &right.rows,
                        kind,
                        using,
                        widths,
                        true,
                    )?,
                    Err(error) => return Err(error),
                }
            }
            Err(error) if error.sqlstate == "54000" => partitioned_hash_join(
                cancellation,
                &left.rows,
                &right.rows,
                kind,
                using,
                widths,
                true,
            )?,
            Err(error) => return Err(error),
        }
    } else {
        match right.rows.read_all_bounded("hash join build") {
            Ok(right_rows) => {
                ensure_materialized_rows_budget("hash join build", &[&right_rows])?;
                match hash_join_with_right_build(
                    cancellation,
                    &left.rows,
                    &right_rows,
                    kind,
                    using,
                    widths,
                ) {
                    Ok(rows) => rows,
                    Err(error) if error.sqlstate == "54000" => partitioned_hash_join(
                        cancellation,
                        &left.rows,
                        &right.rows,
                        kind,
                        using,
                        widths,
                        false,
                    )?,
                    Err(error) => return Err(error),
                }
            }
            Err(error) if error.sqlstate == "54000" => partitioned_hash_join(
                cancellation,
                &left.rows,
                &right.rows,
                kind,
                using,
                widths,
                false,
            )?,
            Err(error) => return Err(error),
        }
    };
    Ok(Relation {
        columns,
        rows,
        estimated_rows: estimate_join_rows(left, right, using),
        hidden_columns: 0,
    })
}

#[allow(clippy::too_many_arguments)]
fn partitioned_hash_join(
    cancellation: Option<&AtomicBool>,
    left_rows: &RowStore,
    right_rows: &RowStore,
    kind: JoinKind,
    using: &[(usize, usize)],
    widths: (usize, usize),
    build_left: bool,
) -> EngineResult<RowStore> {
    let left_indexes = using.iter().map(|(left, _)| *left).collect::<Vec<_>>();
    let right_indexes = using.iter().map(|(_, right)| *right).collect::<Vec<_>>();
    let left_partitions = partition_join_rows(left_rows, &left_indexes, cancellation)?;
    let right_partitions = partition_join_rows(right_rows, &right_indexes, cancellation)?;
    let mut output = RowStoreBuilder::default();

    for (left_partition, right_partition) in left_partitions.into_iter().zip(right_partitions) {
        check_query_cancellation(cancellation)?;
        let partition_output = if build_left {
            let build_rows = left_partition
                .read_all_with_memory_limit(
                    "disk-partitioned hash join build",
                    DEFAULT_QUERY_MEMORY_BYTES,
                )
                .map_err(hash_join_partition_error)?;
            hash_join_with_left_build(
                cancellation,
                &build_rows,
                &right_partition,
                kind,
                using,
                widths,
            )
            .map_err(hash_join_partition_error)?
        } else {
            let build_rows = right_partition
                .read_all_with_memory_limit(
                    "disk-partitioned hash join build",
                    DEFAULT_QUERY_MEMORY_BYTES,
                )
                .map_err(hash_join_partition_error)?;
            hash_join_with_right_build(
                cancellation,
                &left_partition,
                &build_rows,
                kind,
                using,
                widths,
            )
            .map_err(hash_join_partition_error)?
        };
        partition_output.for_each_batch(DEFAULT_QUERY_BATCH_ROWS, |batch| {
            for row in batch {
                output.push(row)?;
            }
            Ok(())
        })?;
    }
    output.finish()
}

fn partition_join_rows(
    rows: &RowStore,
    key_indexes: &[usize],
    cancellation: Option<&AtomicBool>,
) -> EngineResult<Vec<RowStore>> {
    let partition_memory = (DEFAULT_QUERY_MEMORY_BYTES / HASH_JOIN_PARTITIONS).max(1);
    let mut partitions = (0..HASH_JOIN_PARTITIONS)
        .map(|_| RowStoreBuilder::with_memory_limit(partition_memory))
        .collect::<Vec<_>>();
    rows.for_each_batch(DEFAULT_QUERY_BATCH_ROWS, |batch| {
        for row in batch {
            check_query_cancellation(cancellation)?;
            let partition = join_hash_key(&row, key_indexes.iter().copied())?
                .map_or(0, |key| hash_join_partition(&key));
            partitions[partition].push(row)?;
        }
        Ok(())
    })?;
    partitions
        .into_iter()
        .map(RowStoreBuilder::finish)
        .collect()
}

fn hash_join_partition(key: &[u8]) -> usize {
    let mut hasher = DefaultHasher::new();
    key.hash(&mut hasher);
    let partitions = u64::try_from(HASH_JOIN_PARTITIONS).expect("partition count fits in u64");
    usize::try_from(hasher.finish() % partitions).expect("hash partition index fits in usize")
}

fn hash_join_partition_error(error: EngineError) -> EngineError {
    if error.sqlstate == "54000" {
        EngineError::new(
            "54000",
            format!(
                "disk-partitioned hash join has a skewed build partition exceeding the {DEFAULT_QUERY_MEMORY_BYTES} byte query memory budget"
            ),
        )
    } else {
        error
    }
}

fn hash_join_with_left_build(
    cancellation: Option<&AtomicBool>,
    left_rows: &[Row],
    right_rows: &RowStore,
    kind: JoinKind,
    using: &[(usize, usize)],
    widths: (usize, usize),
) -> EngineResult<RowStore> {
    let mut rows = RowStoreBuilder::default();
    let mut build = HashMap::<Vec<u8>, Vec<usize>>::new();
    let mut state_bytes = 0_usize;
    for (index, row) in left_rows.iter().enumerate() {
        check_query_cancellation(cancellation)?;
        if let Some(key) = join_hash_key(row, using.iter().map(|(left, _)| *left))? {
            state_bytes = state_bytes
                .saturating_add(key.len())
                .saturating_add(std::mem::size_of::<usize>());
            ensure_query_state_budget(state_bytes, "hash join")?;
            build.entry(key).or_default().push(index);
        }
    }
    let mut matched_left = vec![false; left_rows.len()];
    right_rows.for_each_batch(DEFAULT_QUERY_BATCH_ROWS, |batch| {
        for row in batch {
            check_query_cancellation(cancellation)?;
            let Some(key) = join_hash_key(&row, using.iter().map(|(_, right)| *right))? else {
                if matches!(kind, JoinKind::Right | JoinKind::Full) {
                    rows.push(project_join_row(
                        None,
                        Some(&row),
                        widths.0,
                        widths.1,
                        using,
                    ))?;
                }
                continue;
            };
            let mut matched = false;
            if let Some(left_indexes) = build.get(&key) {
                for left_index in left_indexes {
                    matched = true;
                    matched_left[*left_index] = true;
                    rows.push(project_join_row(
                        Some(&left_rows[*left_index]),
                        Some(&row),
                        widths.0,
                        widths.1,
                        using,
                    ))?;
                }
            }
            if !matched && matches!(kind, JoinKind::Right | JoinKind::Full) {
                rows.push(project_join_row(
                    None,
                    Some(&row),
                    widths.0,
                    widths.1,
                    using,
                ))?;
            }
        }
        Ok(())
    })?;
    if matches!(kind, JoinKind::Left | JoinKind::Full) {
        for (left_index, row) in left_rows.iter().enumerate() {
            check_query_cancellation(cancellation)?;
            if !matched_left[left_index] {
                rows.push(project_join_row(Some(row), None, widths.0, widths.1, using))?;
            }
        }
    }
    rows.finish()
}

fn hash_join_with_right_build(
    cancellation: Option<&AtomicBool>,
    left_rows: &RowStore,
    right_rows: &[Row],
    kind: JoinKind,
    using: &[(usize, usize)],
    widths: (usize, usize),
) -> EngineResult<RowStore> {
    let mut rows = RowStoreBuilder::default();
    let mut build = HashMap::<Vec<u8>, Vec<usize>>::new();
    let mut state_bytes = 0_usize;
    for (index, row) in right_rows.iter().enumerate() {
        check_query_cancellation(cancellation)?;
        if let Some(key) = join_hash_key(row, using.iter().map(|(_, right)| *right))? {
            state_bytes = state_bytes
                .saturating_add(key.len())
                .saturating_add(std::mem::size_of::<usize>());
            ensure_query_state_budget(state_bytes, "hash join")?;
            build.entry(key).or_default().push(index);
        }
    }
    let mut matched_right = vec![false; right_rows.len()];
    left_rows.for_each_batch(DEFAULT_QUERY_BATCH_ROWS, |batch| {
        for row in batch {
            check_query_cancellation(cancellation)?;
            let Some(key) = join_hash_key(&row, using.iter().map(|(left, _)| *left))? else {
                if matches!(kind, JoinKind::Left | JoinKind::Full) {
                    rows.push(project_join_row(
                        Some(&row),
                        None,
                        widths.0,
                        widths.1,
                        using,
                    ))?;
                }
                continue;
            };
            let mut matched = false;
            if let Some(right_indexes) = build.get(&key) {
                for right_index in right_indexes {
                    matched = true;
                    matched_right[*right_index] = true;
                    rows.push(project_join_row(
                        Some(&row),
                        Some(&right_rows[*right_index]),
                        widths.0,
                        widths.1,
                        using,
                    ))?;
                }
            }
            if !matched && matches!(kind, JoinKind::Left | JoinKind::Full) {
                rows.push(project_join_row(
                    Some(&row),
                    None,
                    widths.0,
                    widths.1,
                    using,
                ))?;
            }
        }
        Ok(())
    })?;
    if matches!(kind, JoinKind::Right | JoinKind::Full) {
        for (right_index, row) in right_rows.iter().enumerate() {
            check_query_cancellation(cancellation)?;
            if !matched_right[right_index] {
                rows.push(project_join_row(None, Some(row), widths.0, widths.1, using))?;
            }
        }
    }
    rows.finish()
}

fn join_hash_key(row: &Row, indexes: impl Iterator<Item = usize>) -> EngineResult<Option<Vec<u8>>> {
    let values = indexes
        .map(|index| {
            row.get(index)
                .ok_or_else(|| EngineError::new("XX001", "join row is narrower than its plan"))
        })
        .collect::<EngineResult<Vec<_>>>()?;
    if values.iter().any(|value| value.is_null()) {
        return Ok(None);
    }
    serde_json::to_vec(&values)
        .map(Some)
        .map_err(|error| EngineError::new("XX001", format!("encode hash join key: {error}")))
}

fn join_columns(
    left: &[RelationColumn],
    right: &[RelationColumn],
    kind: JoinKind,
    constraint: &JoinConstraint,
) -> EngineResult<Vec<(usize, usize)>> {
    let names: Vec<String> = match constraint {
        JoinConstraint::Using(columns) => {
            columns.iter().map(|column| column.value.clone()).collect()
        }
        JoinConstraint::None if kind == JoinKind::Natural => left
            .iter()
            .filter(|left_column| {
                right.iter().any(|right_column| {
                    right_column
                        .output
                        .name
                        .eq_ignore_ascii_case(&left_column.output.name)
                })
            })
            .map(|column| column.output.name.clone())
            .collect(),
        _ => Vec::new(),
    };
    names
        .into_iter()
        .map(|name| {
            let left_index = unique_column_index(left, &name)?;
            let right_index = unique_column_index(right, &name)?;
            Ok((left_index, right_index))
        })
        .collect()
}

fn joined_columns(
    left: &[RelationColumn],
    right: &[RelationColumn],
    kind: JoinKind,
    using: &[(usize, usize)],
) -> Vec<RelationColumn> {
    let mut columns = left.to_vec();
    if matches!(kind, JoinKind::Right | JoinKind::Full) {
        for column in &mut columns {
            column.output.nullable = true;
        }
    }
    for (left_index, right_index) in using {
        columns[*left_index]
            .qualifiers
            .extend(right[*right_index].qualifiers.iter().cloned());
        columns[*left_index].output.nullable |= right[*right_index].output.nullable;
    }
    let hidden: HashSet<usize> = using.iter().map(|(_, right)| *right).collect();
    columns.extend(right.iter().enumerate().filter_map(|(index, column)| {
        if hidden.contains(&index) {
            return None;
        }
        let mut column = column.clone();
        if matches!(kind, JoinKind::Left | JoinKind::Full) {
            column.output.nullable = true;
        }
        Some(column)
    }));
    columns
}

fn raw_join_columns(left: &[RelationColumn], right: &[RelationColumn]) -> Vec<RelationColumn> {
    left.iter().chain(right).cloned().collect()
}

fn raw_join_row(left: &Row, right: &Row) -> Row {
    left.iter().chain(right).cloned().collect()
}

fn project_join_row(
    left: Option<&Row>,
    right: Option<&Row>,
    left_width: usize,
    right_width: usize,
    using: &[(usize, usize)],
) -> Row {
    let hidden: HashSet<usize> = using.iter().map(|(_, right)| *right).collect();
    let mut row = (0..left_width)
        .map(|index| left.map_or(Value::Null, |row| row[index].clone()))
        .collect::<Row>();
    for (left_index, right_index) in using {
        if row[*left_index].is_null()
            && let Some(right) = right
        {
            row[*left_index] = right[*right_index].clone();
        }
    }
    row.extend(
        (0..right_width)
            .filter(|index| !hidden.contains(index))
            .map(|index| right.map_or(Value::Null, |row| row[index].clone())),
    );
    row
}

fn execute_set_operation(
    left: Relation,
    operator: SetOperator,
    all: bool,
    right: &Relation,
    cancellation: Option<&AtomicBool>,
) -> EngineResult<Relation> {
    if left.columns.len() != right.columns.len() {
        return Err(EngineError::new(
            "42601",
            "set-operation inputs have different column counts",
        ));
    }
    let rows = if operator == SetOperator::Union && all {
        stream_union_all(&left.rows, &right.rows, cancellation)?
    } else {
        external_set_operation(&left.rows, operator, all, &right.rows, cancellation)?
    };
    Ok(Relation {
        columns: left.columns,
        rows,
        estimated_rows: left.estimated_rows.saturating_add(right.estimated_rows),
        hidden_columns: 0,
    })
}

fn estimate_join_rows(left: &Relation, right: &Relation, using: &[(usize, usize)]) -> u64 {
    if using.is_empty() {
        left.estimated_rows.saturating_mul(right.estimated_rows)
    } else {
        left.estimated_rows.max(right.estimated_rows)
    }
}

fn stream_union_all(
    left: &RowStore,
    right: &RowStore,
    cancellation: Option<&AtomicBool>,
) -> EngineResult<RowStore> {
    let mut output = RowStoreBuilder::default();
    for rows in [left, right] {
        rows.for_each_batch(DEFAULT_QUERY_BATCH_ROWS, |batch| {
            for row in batch {
                check_query_cancellation(cancellation)?;
                output.push(row)?;
            }
            Ok(())
        })?;
    }
    output.finish()
}

fn external_set_operation(
    left: &RowStore,
    operator: SetOperator,
    all: bool,
    right: &RowStore,
    cancellation: Option<&AtomicBool>,
) -> EngineResult<RowStore> {
    external_set_operation_with_limit(
        left,
        operator,
        all,
        right,
        cancellation,
        DEFAULT_QUERY_MEMORY_BYTES,
    )
}

fn external_set_operation_with_limit(
    left: &RowStore,
    operator: SetOperator,
    all: bool,
    right: &RowStore,
    cancellation: Option<&AtomicBool>,
    memory_limit: usize,
) -> EngineResult<RowStore> {
    let mut records = Vec::new();
    let mut record_bytes = 0_usize;
    let mut spill_files = SpillFiles::default();
    let memory_limit = memory_limit.max(1);
    collect_set_records(
        left,
        true,
        &mut records,
        &mut record_bytes,
        &mut spill_files,
        cancellation,
        memory_limit,
    )?;
    collect_set_records(
        right,
        false,
        &mut records,
        &mut record_bytes,
        &mut spill_files,
        cancellation,
        memory_limit,
    )?;
    let mut output = RowStoreBuilder::default();
    if spill_files.0.is_empty() {
        records.sort_by(|left, right| left.key.cmp(&right.key));
        emit_set_records(records, operator, all, cancellation, &mut output)?;
    } else {
        if !records.is_empty() {
            spill_files.0.push(spill_set_run(&mut records)?);
        }
        merge_set_runs(&spill_files.0, operator, all, cancellation, &mut output)?;
    }
    output.finish()
}

fn collect_set_records(
    rows: &RowStore,
    left: bool,
    records: &mut Vec<SetRecord>,
    record_bytes: &mut usize,
    spill_files: &mut SpillFiles,
    cancellation: Option<&AtomicBool>,
    memory_limit: usize,
) -> EngineResult<()> {
    rows.for_each_batch(DEFAULT_QUERY_BATCH_ROWS, |batch| {
        for row in batch {
            check_query_cancellation(cancellation)?;
            let key = row_key(&row)?;
            *record_bytes = (*record_bytes)
                .saturating_add(key.len())
                .saturating_add(serialized_row_bytes(&row)?)
                .saturating_add(1);
            records.push(SetRecord { row, key, left });
            if *record_bytes >= memory_limit {
                spill_files.0.push(spill_set_run(records)?);
                *record_bytes = 0;
            }
        }
        Ok(())
    })
}

fn emit_set_records(
    records: impl IntoIterator<Item = SetRecord>,
    operator: SetOperator,
    all: bool,
    cancellation: Option<&AtomicBool>,
    output: &mut RowStoreBuilder,
) -> EngineResult<()> {
    let mut group = None;
    for record in records {
        check_query_cancellation(cancellation)?;
        if group
            .as_ref()
            .is_some_and(|group: &SetGroup| group.key != record.key)
        {
            emit_set_group(
                group.take().expect("set group exists"),
                operator,
                all,
                cancellation,
                output,
            )?;
        }
        match &mut group {
            Some(group) => group.push(record),
            None => group = Some(SetGroup::new(record)),
        }
    }
    if let Some(group) = group {
        emit_set_group(group, operator, all, cancellation, output)?;
    }
    Ok(())
}

impl SetGroup {
    fn new(record: SetRecord) -> Self {
        let mut group = Self {
            key: record.key.clone(),
            left_row: None,
            right_row: None,
            left_count: 0,
            right_count: 0,
        };
        group.push(record);
        group
    }

    fn push(&mut self, record: SetRecord) {
        debug_assert_eq!(self.key, record.key);
        if record.left {
            self.left_count += 1;
            self.left_row.get_or_insert(record.row);
        } else {
            self.right_count += 1;
            self.right_row.get_or_insert(record.row);
        }
    }
}

fn emit_set_group(
    group: SetGroup,
    operator: SetOperator,
    all: bool,
    cancellation: Option<&AtomicBool>,
    output: &mut RowStoreBuilder,
) -> EngineResult<()> {
    let count = match (operator, all) {
        (SetOperator::Union, false) => 1,
        (SetOperator::Intersect, false) => {
            usize::from(group.left_count > 0 && group.right_count > 0)
        }
        (SetOperator::Except, false) => usize::from(group.left_count > 0 && group.right_count == 0),
        (SetOperator::Intersect, true) => group.left_count.min(group.right_count),
        (SetOperator::Except, true) => group.left_count.saturating_sub(group.right_count),
        (SetOperator::Union, true) => unreachable!("UNION ALL streams without grouping"),
    };
    let row = group.left_row.or(group.right_row);
    for _ in 0..count {
        check_query_cancellation(cancellation)?;
        output.push(row.as_ref().expect("non-empty set group").clone())?;
    }
    Ok(())
}

fn check_query_cancellation(cancellation: Option<&AtomicBool>) -> EngineResult<()> {
    if cancellation.is_some_and(|flag| flag.load(AtomicOrdering::Acquire)) {
        Err(EngineError::new("57014", "query canceled"))
    } else {
        Ok(())
    }
}

fn apply_order_limit(
    environment: &mut QueryEnvironment<'_>,
    mut relation: Relation,
    query: &Query,
) -> EngineResult<Relation> {
    if !query.order_by.is_empty() {
        let mut records = Vec::new();
        let mut record_bytes = 0_usize;
        let mut spill_files = SpillFiles::default();
        relation
            .rows
            .for_each_batch(DEFAULT_QUERY_BATCH_ROWS, |batch| {
                for row in batch {
                    environment.check_cancelled()?;
                    let mut context = relation_context(
                        &relation.columns,
                        &row,
                        environment.parameters,
                        environment.outer_context.as_ref(),
                    );
                    let mut values = Vec::with_capacity(query.order_by.len());
                    for order in &query.order_by {
                        prepare_subqueries(environment, &mut context, &order.expression)?;
                        values.push(context.evaluate(&order.expression)?);
                    }
                    let record = SortRecord { row, keys: values };
                    record_bytes = record_bytes.saturating_add(
                        serde_json::to_vec(&record)
                            .map_err(|error| {
                                EngineError::new("XX001", format!("size ORDER BY row: {error}"))
                            })?
                            .len(),
                    );
                    records.push(record);
                    if record_bytes >= ORDER_BY_MEMORY_BYTES {
                        spill_files
                            .0
                            .push(spill_sort_run(&mut records, &query.order_by)?);
                        record_bytes = 0;
                    }
                }
                Ok(())
            })?;
        if spill_files.0.is_empty() {
            sort_records(&mut records, &query.order_by);
            relation.rows =
                RowStore::memory(records.into_iter().map(|record| record.row).collect());
        } else {
            if !records.is_empty() {
                spill_files
                    .0
                    .push(spill_sort_run(&mut records, &query.order_by)?);
            }
            let mut rows = RowStoreBuilder::default();
            merge_spill_runs_with(
                &spill_files.0,
                &query.order_by,
                environment.cancellation,
                |row| rows.push(row),
            )?;
            relation.rows = rows.finish()?;
        }
    }
    let mut context = EvalContext::with_parameters(environment.parameters);
    let offset = query
        .offset
        .as_ref()
        .map(|expression| {
            prepare_subqueries(environment, &mut context, expression)?;
            limit_value(&context.evaluate(expression)?)
        })
        .transpose()?
        .unwrap_or(0);
    let limit = query
        .limit
        .as_ref()
        .map(|expression| {
            prepare_subqueries(environment, &mut context, expression)?;
            limit_value(&context.evaluate(expression)?)
        })
        .transpose()?
        .unwrap_or(usize::MAX);
    relation.rows = relation.rows.slice(offset, limit)?;
    if relation.hidden_columns > 0 {
        let public_width = relation
            .columns
            .len()
            .checked_sub(relation.hidden_columns)
            .ok_or_else(|| EngineError::new("XX001", "hidden query column count is invalid"))?;
        let mut public_rows = RowStoreBuilder::default();
        relation
            .rows
            .for_each_batch(DEFAULT_QUERY_BATCH_ROWS, |batch| {
                for mut row in batch {
                    row.truncate(public_width);
                    public_rows.push(row)?;
                }
                Ok(())
            })?;
        relation.rows = public_rows.finish()?;
        relation.columns.truncate(public_width);
        relation.hidden_columns = 0;
    }
    Ok(relation)
}

fn deduplicate_store(rows: &RowStore, cancellation: Option<&AtomicBool>) -> EngineResult<RowStore> {
    deduplicate_store_with_limit(rows, cancellation, DEFAULT_QUERY_MEMORY_BYTES)
}

fn deduplicate_store_with_limit(
    rows: &RowStore,
    cancellation: Option<&AtomicBool>,
    memory_limit: usize,
) -> EngineResult<RowStore> {
    let mut records = Vec::new();
    let mut record_bytes = 0_usize;
    let mut spill_files = SpillFiles::default();
    let memory_limit = memory_limit.max(1);
    rows.for_each_batch(DEFAULT_QUERY_BATCH_ROWS, |batch| {
        for row in batch {
            if cancellation.is_some_and(|flag| flag.load(AtomicOrdering::Acquire)) {
                return Err(EngineError::new("57014", "query canceled"));
            }
            let key = row_key(&row)?;
            record_bytes = record_bytes
                .saturating_add(key.len())
                .saturating_add(serialized_row_bytes(&row)?);
            records.push(DistinctRecord { row, key });
            if record_bytes >= memory_limit {
                spill_files.0.push(spill_distinct_run(&mut records)?);
                record_bytes = 0;
            }
        }
        Ok(())
    })?;
    if spill_files.0.is_empty() {
        let mut rows = records
            .into_iter()
            .map(|record| record.row)
            .collect::<Vec<_>>();
        deduplicate(&mut rows);
        return Ok(RowStore::memory(rows));
    }
    if !records.is_empty() {
        spill_files.0.push(spill_distinct_run(&mut records)?);
    }
    let mut output = RowStoreBuilder::default();
    merge_distinct_runs(&spill_files.0, cancellation, |row| output.push(row))?;
    output.finish()
}

fn sort_records(records: &mut [SortRecord], orders: &[newerdb_sql::OrderByExpr]) {
    records.sort_by(|left, right| {
        compare_order_keys(&left.keys, &right.keys, orders).unwrap_or(Ordering::Equal)
    });
}

fn spill_window_result_run(records: &mut Vec<WindowResultRecord>) -> EngineResult<PathBuf> {
    records.sort_by_key(|record| record.row_index);
    let path = std::env::temp_dir().join(format!(
        "newerdb-window-result-{}-{}.jsonl",
        std::process::id(),
        uuid::Uuid::now_v7()
    ));
    let result = (|| -> EngineResult<()> {
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let file = options.open(&path).map_err(|error| {
            EngineError::new("58030", format!("create window result spill file: {error}"))
        })?;
        let mut writer = BufWriter::new(file);
        for record in records.drain(..) {
            serde_json::to_writer(&mut writer, &record).map_err(|error| {
                EngineError::new("58030", format!("write window result spill row: {error}"))
            })?;
            writer.write_all(b"\n").map_err(|error| {
                EngineError::new(
                    "58030",
                    format!("write window result spill delimiter: {error}"),
                )
            })?;
        }
        writer.flush().map_err(|error| {
            EngineError::new("58030", format!("flush window result spill file: {error}"))
        })
    })();
    if let Err(error) = result {
        let _ = std::fs::remove_file(&path);
        return Err(error);
    }
    Ok(path)
}

fn spill_sort_run(
    records: &mut Vec<SortRecord>,
    orders: &[newerdb_sql::OrderByExpr],
) -> EngineResult<PathBuf> {
    sort_records(records, orders);
    let path = std::env::temp_dir().join(format!(
        "newerdb-spill-{}-{}.jsonl",
        std::process::id(),
        uuid::Uuid::now_v7()
    ));
    let result = (|| -> EngineResult<()> {
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let file = options.open(&path).map_err(|error| {
            EngineError::new("58030", format!("create ORDER BY spill file: {error}"))
        })?;
        let mut writer = BufWriter::new(file);
        for record in records.drain(..) {
            serde_json::to_writer(&mut writer, &record).map_err(|error| {
                EngineError::new("58030", format!("write ORDER BY spill row: {error}"))
            })?;
            writer.write_all(b"\n").map_err(|error| {
                EngineError::new("58030", format!("write ORDER BY spill delimiter: {error}"))
            })?;
        }
        writer.flush().map_err(|error| {
            EngineError::new("58030", format!("flush ORDER BY spill file: {error}"))
        })
    })();
    if let Err(error) = result {
        let _ = std::fs::remove_file(&path);
        return Err(error);
    }
    Ok(path)
}

fn spill_distinct_run(records: &mut Vec<DistinctRecord>) -> EngineResult<PathBuf> {
    records.sort_by(|left, right| left.key.cmp(&right.key));
    records.dedup_by(|left, right| left.key == right.key);
    let path = std::env::temp_dir().join(format!(
        "newerdb-distinct-spill-{}-{}.jsonl",
        std::process::id(),
        uuid::Uuid::now_v7()
    ));
    let result = (|| -> EngineResult<()> {
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let file = options.open(&path).map_err(|error| {
            EngineError::new("58030", format!("create DISTINCT spill file: {error}"))
        })?;
        let mut writer = BufWriter::new(file);
        for record in records.drain(..) {
            serde_json::to_writer(&mut writer, &record).map_err(|error| {
                EngineError::new("58030", format!("write DISTINCT spill row: {error}"))
            })?;
            writer.write_all(b"\n").map_err(|error| {
                EngineError::new("58030", format!("write DISTINCT spill delimiter: {error}"))
            })?;
        }
        writer.flush().map_err(|error| {
            EngineError::new("58030", format!("flush DISTINCT spill file: {error}"))
        })
    })();
    if let Err(error) = result {
        let _ = std::fs::remove_file(&path);
        return Err(error);
    }
    Ok(path)
}

fn spill_set_run(records: &mut Vec<SetRecord>) -> EngineResult<PathBuf> {
    records.sort_by(|left, right| left.key.cmp(&right.key));
    let path = std::env::temp_dir().join(format!(
        "newerdb-set-spill-{}-{}.jsonl",
        std::process::id(),
        uuid::Uuid::now_v7()
    ));
    let result = (|| -> EngineResult<()> {
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let file = options.open(&path).map_err(|error| {
            EngineError::new("58030", format!("create set spill file: {error}"))
        })?;
        let mut writer = BufWriter::new(file);
        for record in records.drain(..) {
            serde_json::to_writer(&mut writer, &record).map_err(|error| {
                EngineError::new("58030", format!("write set spill row: {error}"))
            })?;
            writer.write_all(b"\n").map_err(|error| {
                EngineError::new("58030", format!("write set spill delimiter: {error}"))
            })?;
        }
        writer
            .flush()
            .map_err(|error| EngineError::new("58030", format!("flush set spill file: {error}")))
    })();
    if let Err(error) = result {
        let _ = std::fs::remove_file(&path);
        return Err(error);
    }
    Ok(path)
}

#[cfg(test)]
fn merge_spill_runs(
    paths: &[PathBuf],
    orders: &[newerdb_sql::OrderByExpr],
    cancellation: Option<&AtomicBool>,
) -> EngineResult<Vec<Row>> {
    let mut rows = Vec::new();
    merge_spill_runs_with(paths, orders, cancellation, |row| {
        rows.push(row);
        Ok(())
    })?;
    Ok(rows)
}

fn merge_spill_runs_with(
    paths: &[PathBuf],
    orders: &[newerdb_sql::OrderByExpr],
    cancellation: Option<&AtomicBool>,
    mut consume: impl FnMut(Row) -> EngineResult<()>,
) -> EngineResult<()> {
    let mut readers = paths
        .iter()
        .map(|path| {
            File::open(path).map(BufReader::new).map_err(|error| {
                EngineError::new("58030", format!("open ORDER BY spill file: {error}"))
            })
        })
        .collect::<EngineResult<Vec<_>>>()?;
    let mut heads = readers
        .iter_mut()
        .map(read_spill_record)
        .collect::<EngineResult<Vec<_>>>()?;
    loop {
        if cancellation.is_some_and(|flag| flag.load(AtomicOrdering::Acquire)) {
            return Err(EngineError::new("57014", "query canceled"));
        }
        let Some(next) = heads
            .iter()
            .enumerate()
            .filter_map(|(index, record)| record.as_ref().map(|record| (index, record)))
            .min_by(|(_, left), (_, right)| {
                compare_order_keys(&left.keys, &right.keys, orders).unwrap_or(Ordering::Equal)
            })
            .map(|(index, _)| index)
        else {
            break;
        };
        let record = heads[next]
            .take()
            .expect("selected spill run has a head record");
        consume(record.row)?;
        heads[next] = read_spill_record(&mut readers[next])?;
    }
    Ok(())
}

fn merge_distinct_runs(
    paths: &[PathBuf],
    cancellation: Option<&AtomicBool>,
    mut consume: impl FnMut(Row) -> EngineResult<()>,
) -> EngineResult<()> {
    let mut readers = paths
        .iter()
        .map(|path| {
            File::open(path).map(BufReader::new).map_err(|error| {
                EngineError::new("58030", format!("open DISTINCT spill file: {error}"))
            })
        })
        .collect::<EngineResult<Vec<_>>>()?;
    let mut heads = readers
        .iter_mut()
        .map(read_distinct_record)
        .collect::<EngineResult<Vec<_>>>()?;
    let mut previous_key = None;
    loop {
        if cancellation.is_some_and(|flag| flag.load(AtomicOrdering::Acquire)) {
            return Err(EngineError::new("57014", "query canceled"));
        }
        let Some(next) = heads
            .iter()
            .enumerate()
            .filter_map(|(index, record)| record.as_ref().map(|record| (index, record)))
            .min_by(|(_, left), (_, right)| left.key.cmp(&right.key))
            .map(|(index, _)| index)
        else {
            break;
        };
        let record = heads[next]
            .take()
            .expect("selected DISTINCT spill run has a head record");
        if previous_key.as_ref() != Some(&record.key) {
            previous_key = Some(record.key);
            consume(record.row)?;
        }
        heads[next] = read_distinct_record(&mut readers[next])?;
    }
    Ok(())
}

fn merge_set_runs(
    paths: &[PathBuf],
    operator: SetOperator,
    all: bool,
    cancellation: Option<&AtomicBool>,
    output: &mut RowStoreBuilder,
) -> EngineResult<()> {
    let mut readers = paths
        .iter()
        .map(|path| {
            File::open(path)
                .map(BufReader::new)
                .map_err(|error| EngineError::new("58030", format!("open set spill file: {error}")))
        })
        .collect::<EngineResult<Vec<_>>>()?;
    let mut heads = readers
        .iter_mut()
        .map(read_set_record)
        .collect::<EngineResult<Vec<_>>>()?;
    let mut group = None;
    loop {
        check_query_cancellation(cancellation)?;
        let Some(next) = heads
            .iter()
            .enumerate()
            .filter_map(|(index, record)| record.as_ref().map(|record| (index, record)))
            .min_by(|(_, left), (_, right)| left.key.cmp(&right.key))
            .map(|(index, _)| index)
        else {
            break;
        };
        let record = heads[next]
            .take()
            .expect("selected set spill run has a head record");
        if group
            .as_ref()
            .is_some_and(|group: &SetGroup| group.key != record.key)
        {
            emit_set_group(
                group.take().expect("set group exists"),
                operator,
                all,
                cancellation,
                output,
            )?;
        }
        match &mut group {
            Some(group) => group.push(record),
            None => group = Some(SetGroup::new(record)),
        }
        heads[next] = read_set_record(&mut readers[next])?;
    }
    if let Some(group) = group {
        emit_set_group(group, operator, all, cancellation, output)?;
    }
    Ok(())
}

fn read_spill_record(reader: &mut BufReader<File>) -> EngineResult<Option<SortRecord>> {
    let mut line = String::new();
    if reader
        .read_line(&mut line)
        .map_err(|error| EngineError::new("58030", format!("read ORDER BY spill file: {error}")))?
        == 0
    {
        return Ok(None);
    }
    serde_json::from_str(&line)
        .map(Some)
        .map_err(|error| EngineError::new("58030", format!("decode ORDER BY spill row: {error}")))
}

fn read_window_result_record(
    reader: &mut BufReader<File>,
) -> EngineResult<Option<WindowResultRecord>> {
    let mut line = String::new();
    if reader.read_line(&mut line).map_err(|error| {
        EngineError::new("58030", format!("read window result spill file: {error}"))
    })? == 0
    {
        return Ok(None);
    }
    serde_json::from_str(&line).map(Some).map_err(|error| {
        EngineError::new("58030", format!("decode window result spill row: {error}"))
    })
}

fn read_distinct_record(reader: &mut BufReader<File>) -> EngineResult<Option<DistinctRecord>> {
    let mut line = String::new();
    if reader
        .read_line(&mut line)
        .map_err(|error| EngineError::new("58030", format!("read DISTINCT spill file: {error}")))?
        == 0
    {
        return Ok(None);
    }
    serde_json::from_str(&line)
        .map(Some)
        .map_err(|error| EngineError::new("58030", format!("decode DISTINCT spill row: {error}")))
}

fn read_set_record(reader: &mut BufReader<File>) -> EngineResult<Option<SetRecord>> {
    let mut line = String::new();
    if reader
        .read_line(&mut line)
        .map_err(|error| EngineError::new("58030", format!("read set spill file: {error}")))?
        == 0
    {
        return Ok(None);
    }
    serde_json::from_str(&line)
        .map(Some)
        .map_err(|error| EngineError::new("58030", format!("decode set spill row: {error}")))
}

fn compare_order_keys(
    left: &[Value],
    right: &[Value],
    orders: &[newerdb_sql::OrderByExpr],
) -> EngineResult<Ordering> {
    for ((left, right), order) in left.iter().zip(right).zip(orders) {
        let ordering = match (left, right) {
            (Value::Null, Value::Null) => Ordering::Equal,
            (Value::Null, _) => {
                let nulls_first = order
                    .nulls
                    .map_or(order.direction == Some(OrderDirection::Desc), |nulls| {
                        nulls == NullsOrder::First
                    });
                if nulls_first {
                    Ordering::Less
                } else {
                    Ordering::Greater
                }
            }
            (_, Value::Null) => {
                let nulls_first = order
                    .nulls
                    .map_or(order.direction == Some(OrderDirection::Desc), |nulls| {
                        nulls == NullsOrder::First
                    });
                if nulls_first {
                    Ordering::Greater
                } else {
                    Ordering::Less
                }
            }
            _ => {
                let ordering = left.partial_sql_cmp(right)?.unwrap_or(Ordering::Equal);
                if order.direction == Some(OrderDirection::Desc) {
                    ordering.reverse()
                } else {
                    ordering
                }
            }
        };
        if ordering != Ordering::Equal {
            return Ok(ordering);
        }
    }
    Ok(Ordering::Equal)
}

fn projection_columns(
    projection: &[SelectItem],
    source: &[RelationColumn],
) -> EngineResult<Vec<RelationColumn>> {
    let mut columns = Vec::new();
    for item in projection {
        match item {
            SelectItem::Wildcard { qualifier, .. } => {
                let selected = wildcard_columns(source, qualifier.as_ref()).collect::<Vec<_>>();
                if selected.is_empty() && qualifier.is_some() {
                    return Err(EngineError::new(
                        "42P01",
                        "wildcard qualifier does not name a query source",
                    ));
                }
                columns.extend(selected.into_iter().map(|(_, column)| column.clone()));
            }
            SelectItem::Expr { expression, alias } => columns.push(RelationColumn {
                output: OutputColumn {
                    name: alias
                        .as_ref()
                        .map_or_else(|| expression_name(expression), |alias| alias.value.clone()),
                    data_type: infer_expression_type(expression, source),
                    nullable: true,
                },
                qualifiers: projected_expression_qualifiers(expression, source),
            }),
        }
    }
    Ok(columns)
}

fn hidden_order_columns(
    order_by: &[newerdb_sql::OrderByExpr],
    projected: &[RelationColumn],
    source: &[RelationColumn],
) -> Vec<(Expr, RelationColumn)> {
    let mut seen = HashSet::new();
    order_by
        .iter()
        .filter_map(|order| {
            let ExprKind::QualifiedName(name) = &order.expression.kind else {
                return None;
            };
            let [qualifier, column] = name.parts.as_slice() else {
                return None;
            };
            let source_column = source
                .iter()
                .filter(|candidate| {
                    candidate.output.name.eq_ignore_ascii_case(&column.value)
                        && candidate.qualifiers.iter().any(|candidate_qualifier| {
                            candidate_qualifier.eq_ignore_ascii_case(&qualifier.value)
                        })
                })
                .collect::<Vec<_>>();
            if source_column.len() != 1
                || projected.iter().any(|candidate| {
                    candidate.output.name.eq_ignore_ascii_case(&column.value)
                        && candidate.qualifiers.iter().any(|candidate_qualifier| {
                            candidate_qualifier.eq_ignore_ascii_case(&qualifier.value)
                        })
                })
                || !seen.insert(expression_signature(&order.expression))
            {
                return None;
            }
            Some((order.expression.clone(), source_column[0].clone()))
        })
        .collect()
}

fn append_hidden_order_values<'a>(
    environment: &mut QueryEnvironment<'a>,
    context: &mut EvalContext<'a>,
    hidden: &[(Expr, RelationColumn)],
    row: &mut Row,
) -> EngineResult<()> {
    for (expression, _) in hidden {
        prepare_subqueries(environment, context, expression)?;
        row.push(context.evaluate(expression)?);
    }
    Ok(())
}

fn projected_expression_qualifiers(expression: &Expr, source: &[RelationColumn]) -> Vec<String> {
    let (name, qualifier) = match &expression.kind {
        ExprKind::Identifier(name) => (name.value.as_str(), None),
        ExprKind::QualifiedName(name) => {
            let Some(column) = name.parts.last() else {
                return Vec::new();
            };
            let qualifier = name
                .parts
                .len()
                .checked_sub(2)
                .and_then(|index| name.parts.get(index))
                .map(|part| part.value.as_str());
            (column.value.as_str(), qualifier)
        }
        _ => return Vec::new(),
    };
    let matches = source
        .iter()
        .filter(|column| {
            column.output.name.eq_ignore_ascii_case(name)
                && qualifier.is_none_or(|qualifier| {
                    column
                        .qualifiers
                        .iter()
                        .any(|candidate| candidate.eq_ignore_ascii_case(qualifier))
                })
        })
        .collect::<Vec<_>>();
    if matches.len() == 1 {
        matches[0].qualifiers.clone()
    } else {
        Vec::new()
    }
}

fn project_row(
    projection: &[SelectItem],
    source: &[RelationColumn],
    source_row: &Row,
    context: &EvalContext<'_>,
) -> EngineResult<Row> {
    let mut row = Vec::new();
    for item in projection {
        match item {
            SelectItem::Wildcard { qualifier, .. } => {
                for (index, _) in wildcard_columns(source, qualifier.as_ref()) {
                    row.push(source_row[index].clone());
                }
            }
            SelectItem::Expr { expression, .. } => row.push(context.evaluate(expression)?),
        }
    }
    Ok(row)
}

fn wildcard_columns<'a>(
    source: &'a [RelationColumn],
    qualifier: Option<&QualifiedName>,
) -> impl Iterator<Item = (usize, &'a RelationColumn)> + 'a {
    let qualifier = qualifier
        .and_then(QualifiedName::last)
        .map(|identifier| identifier.value.to_uppercase());
    source.iter().enumerate().filter(move |(_, column)| {
        qualifier.as_ref().is_none_or(|qualifier| {
            column
                .qualifiers
                .iter()
                .any(|candidate| candidate.eq_ignore_ascii_case(qualifier))
        })
    })
}

fn relation_context<'a>(
    columns: &[RelationColumn],
    row: &Row,
    parameters: &'a [Value],
    outer: Option<&EvalContext<'a>>,
) -> EvalContext<'a> {
    let mut context = EvalContext::with_parameters(parameters);
    for (column, value) in columns.iter().zip(row) {
        context.bind(&column.output.name, value);
        for qualifier in &column.qualifiers {
            context.bind_qualified_only(qualifier, &column.output.name, value);
        }
    }
    if let Some(outer) = outer {
        context.inherit_bindings(outer);
    }
    context
}

fn window_expressions(select: &SelectCore) -> Vec<Expr> {
    let mut expressions = Vec::new();
    for item in &select.projection {
        if let SelectItem::Expr { expression, .. } = item {
            collect_window_expressions(expression, &mut expressions);
        }
    }
    expressions.dedup();
    expressions
}

fn collect_window_expressions(expression: &Expr, output: &mut Vec<Expr>) {
    if matches!(
        &expression.kind,
        ExprKind::FunctionCall(function) if function.over.is_some()
    ) {
        output.push(expression.clone());
        return;
    }
    walk_child_expressions(expression, |child| {
        collect_window_expressions(child, output);
    });
}

fn expression_has_window(expression: &Expr) -> bool {
    if is_top_level_window(expression) {
        return true;
    }
    let mut found = false;
    walk_child_expressions(expression, |child| found |= expression_has_window(child));
    found
}

fn project_partitioned_windows(
    environment: &mut QueryEnvironment<'_>,
    select: &SelectCore,
    source: &[RelationColumn],
    rows: &RowStore,
    windows: &[Expr],
    output: &mut RowStoreBuilder,
) -> EngineResult<()> {
    let mut values = windows
        .iter()
        .map(|expression| evaluate_partitioned_window_values(environment, source, rows, expression))
        .collect::<EngineResult<Vec<_>>>()?;
    let mut row_index = 0_usize;
    rows.for_each_batch(DEFAULT_QUERY_BATCH_ROWS, |batch| {
        for row in batch {
            environment.check_cancelled()?;
            let mut context = relation_context(
                source,
                &row,
                environment.parameters,
                environment.outer_context.as_ref(),
            );
            for (expression, values) in windows.iter().zip(&mut values) {
                let value = values
                    .next(environment.cancellation)?
                    .ok_or_else(|| EngineError::new("XX001", "window result is incomplete"))?;
                if value.row_index != row_index {
                    return Err(EngineError::new(
                        "XX001",
                        "window result order does not match its source row",
                    ));
                }
                context.bind_computed(expression, value.value);
            }
            prepare_projection_subqueries(environment, &mut context, &select.projection)?;
            output.push(project_row(&select.projection, source, &row, &context)?)?;
            row_index = row_index.saturating_add(1);
        }
        Ok(())
    })?;
    for values in &mut values {
        if values.next(environment.cancellation)?.is_some() {
            return Err(EngineError::new(
                "XX001",
                "window result contains more rows than its source",
            ));
        }
    }
    Ok(())
}

fn evaluate_partitioned_window_values(
    environment: &mut QueryEnvironment<'_>,
    source: &[RelationColumn],
    rows: &RowStore,
    expression: &Expr,
) -> EngineResult<WindowValueStore> {
    let (function, window) = window_definition(expression)?;
    let partitions = partition_window_rows(environment, source, rows, window)?;
    let mut records = Vec::new();
    let mut record_bytes = 0_usize;
    let mut files = SpillFiles::default();

    for partition in partitions {
        environment.check_cancelled()?;
        let encoded_rows = partition
            .read_all_with_memory_limit("disk-partitioned window state", DEFAULT_QUERY_MEMORY_BYTES)
            .map_err(window_partition_error)?;
        let mut input = encoded_rows
            .into_iter()
            .map(decode_window_input)
            .collect::<EngineResult<Vec<_>>>()?;
        input.sort_by(|left, right| {
            left.partition_key
                .cmp(&right.partition_key)
                .then_with(|| {
                    compare_order_keys(&left.order_values, &right.order_values, &window.order_by)
                        .unwrap_or(Ordering::Equal)
                })
                .then_with(|| left.row_index.cmp(&right.row_index))
        });
        let source_rows = input
            .iter()
            .map(|record| record.row.clone())
            .collect::<Vec<_>>();
        let mut start = 0_usize;
        while start < input.len() {
            let mut end = start + 1;
            while end < input.len() && input[end].partition_key == input[start].partition_key {
                end += 1;
            }
            let window_partition = (start..end)
                .map(|index| (index, input[index].order_values.clone()))
                .collect::<Vec<_>>();
            for position in 0..window_partition.len() {
                environment.check_cancelled()?;
                let source_index = window_partition[position].0;
                let result = WindowResultRecord {
                    row_index: input[source_index].row_index,
                    value: evaluate_window_partition(
                        environment,
                        source,
                        &source_rows,
                        &window_partition,
                        position,
                        expression,
                        function,
                    )?,
                };
                record_bytes = record_bytes.saturating_add(
                    serde_json::to_vec(&result)
                        .map_err(|error| {
                            EngineError::new("XX001", format!("size window result row: {error}"))
                        })?
                        .len(),
                );
                records.push(result);
                if record_bytes >= DEFAULT_QUERY_MEMORY_BYTES {
                    files.0.push(spill_window_result_run(&mut records)?);
                    record_bytes = 0;
                }
            }
            start = end;
        }
    }
    if !records.is_empty() {
        files.0.push(spill_window_result_run(&mut records)?);
    }
    WindowValueStore::new(files)
}

fn partition_window_rows(
    environment: &mut QueryEnvironment<'_>,
    source: &[RelationColumn],
    rows: &RowStore,
    window: &WindowSpec,
) -> EngineResult<Vec<RowStore>> {
    let partition_memory = (DEFAULT_QUERY_MEMORY_BYTES / HASH_JOIN_PARTITIONS).max(1);
    let mut partitions = (0..HASH_JOIN_PARTITIONS)
        .map(|_| RowStoreBuilder::with_memory_limit(partition_memory))
        .collect::<Vec<_>>();
    let mut row_index = 0_usize;
    rows.for_each_batch(DEFAULT_QUERY_BATCH_ROWS, |batch| {
        for row in batch {
            environment.check_cancelled()?;
            let partition_key = row_key(&evaluate_expressions(
                environment,
                source,
                &row,
                &window.partition_by,
            )?)?;
            let order_values = window
                .order_by
                .iter()
                .map(|order| evaluate_expression(environment, source, &row, &order.expression))
                .collect::<EngineResult<Vec<_>>>()?;
            let encoded_row_index = i64::try_from(row_index)
                .map_err(|_| EngineError::new("54000", "window row index is out of range"))?;
            let mut encoded = vec![
                Value::BigInt(encoded_row_index),
                Value::Binary(partition_key.clone()),
                Value::Binary(serde_json::to_vec(&order_values).map_err(|error| {
                    EngineError::new("XX001", format!("encode window order keys: {error}"))
                })?),
            ];
            encoded.extend(row);
            partitions[hash_join_partition(&partition_key)].push(encoded)?;
            row_index = row_index.saturating_add(1);
        }
        Ok(())
    })?;
    partitions
        .into_iter()
        .map(RowStoreBuilder::finish)
        .collect()
}

fn decode_window_input(mut encoded: Row) -> EngineResult<WindowInputRecord> {
    if encoded.len() < 3 {
        return Err(EngineError::new("XX001", "window spill row is malformed"));
    }
    let row = encoded.split_off(3);
    let order_values = match encoded.pop() {
        Some(Value::Binary(values)) => serde_json::from_slice(&values).map_err(|error| {
            EngineError::new("XX001", format!("decode window order keys: {error}"))
        })?,
        _ => {
            return Err(EngineError::new(
                "XX001",
                "window spill order key is malformed",
            ));
        }
    };
    let Some(Value::Binary(partition_key)) = encoded.pop() else {
        return Err(EngineError::new(
            "XX001",
            "window spill partition key is malformed",
        ));
    };
    let row_index = match encoded.pop() {
        Some(Value::BigInt(index)) => usize::try_from(index)
            .map_err(|_| EngineError::new("XX001", "window spill row index is invalid"))?,
        _ => {
            return Err(EngineError::new(
                "XX001",
                "window spill row index is malformed",
            ));
        }
    };
    Ok(WindowInputRecord {
        row_index,
        partition_key,
        order_values,
        row,
    })
}

fn window_partition_error(error: EngineError) -> EngineError {
    if error.sqlstate == "54000" {
        EngineError::new(
            "54000",
            format!(
                "disk-partitioned window has a skewed partition exceeding the {DEFAULT_QUERY_MEMORY_BYTES} byte query memory budget"
            ),
        )
    } else {
        error
    }
}

fn window_definition(expression: &Expr) -> EngineResult<(&FunctionCall, &WindowSpec)> {
    let ExprKind::FunctionCall(function) = &expression.kind else {
        return Err(EngineError::new("XX000", "window expression is invalid"));
    };
    let window = function
        .over
        .as_ref()
        .ok_or_else(|| EngineError::new("XX000", "window specification is missing"))?;
    if window.name.is_some() {
        return Err(EngineError::feature_not_supported("named windows"));
    }
    if window
        .frame
        .as_ref()
        .is_some_and(|frame| frame.unit != FrameUnit::Rows)
    {
        return Err(EngineError::feature_not_supported(
            "only ROWS window frames are supported",
        ));
    }
    Ok((function, window))
}

fn evaluate_window_values(
    environment: &mut QueryEnvironment<'_>,
    source: &[RelationColumn],
    rows: &[Row],
    expression: &Expr,
) -> EngineResult<Vec<Value>> {
    let (function, window) = window_definition(expression)?;

    let mut partitions = HashMap::<Vec<u8>, Vec<(usize, Vec<Value>)>>::new();
    let mut state_bytes = 0_usize;
    for (row_index, row) in rows.iter().enumerate() {
        environment.check_cancelled()?;
        let partition_key = row_key(&evaluate_expressions(
            environment,
            source,
            row,
            &window.partition_by,
        )?)?;
        let order_values = window
            .order_by
            .iter()
            .map(|order| evaluate_expression(environment, source, row, &order.expression))
            .collect::<EngineResult<Vec<_>>>()?;
        state_bytes = state_bytes
            .saturating_add(partition_key.len())
            .saturating_add(
                serde_json::to_vec(&order_values)
                    .map_err(|error| {
                        EngineError::new("XX001", format!("size window keys: {error}"))
                    })?
                    .len(),
            )
            .saturating_add(std::mem::size_of::<usize>());
        ensure_query_state_budget(state_bytes, "window")?;
        partitions
            .entry(partition_key)
            .or_default()
            .push((row_index, order_values));
    }
    let mut output = vec![Value::Null; rows.len()];
    for partition in partitions.values_mut() {
        partition.sort_by(|(_, left), (_, right)| {
            compare_order_keys(left, right, &window.order_by).unwrap_or(Ordering::Equal)
        });
        for position in 0..partition.len() {
            let row_index = partition[position].0;
            output[row_index] = evaluate_window_partition(
                environment,
                source,
                rows,
                partition,
                position,
                expression,
                function,
            )?;
        }
    }
    Ok(output)
}

fn evaluate_window_partition(
    environment: &mut QueryEnvironment<'_>,
    source: &[RelationColumn],
    rows: &[Row],
    partition: &[(usize, Vec<Value>)],
    position: usize,
    expression: &Expr,
    function: &FunctionCall,
) -> EngineResult<Value> {
    let name = function_name(function);
    match name.as_str() {
        "ROW_NUMBER" => ordinal_value(position + 1),
        "RANK" => {
            let key = &partition[position].1;
            let first_peer = partition
                .iter()
                .position(|(_, candidate)| sql_row_equal(candidate, key))
                .unwrap_or(position);
            ordinal_value(first_peer + 1)
        }
        "DENSE_RANK" => {
            let mut distinct = Vec::<Vec<Value>>::new();
            for (_, key) in partition.iter().take(position + 1) {
                if distinct
                    .last()
                    .is_none_or(|previous| !sql_row_equal(previous, key))
                {
                    distinct.push(key.clone());
                }
            }
            ordinal_value(distinct.len())
        }
        "LAG" | "LEAD" => evaluate_offset_window(
            environment,
            source,
            rows,
            partition,
            position,
            function,
            name == "LEAD",
        ),
        "FIRST_VALUE" | "LAST_VALUE" => {
            let (start, end) =
                window_frame(environment, source, rows, partition, position, function)?;
            let target = if name == "FIRST_VALUE" { start } else { end };
            target.map_or(Ok(Value::Null), |target| {
                evaluate_window_argument(environment, source, &rows[partition[target].0], function)
            })
        }
        "COUNT" | "SUM" | "AVG" | "MIN" | "MAX" => {
            let (start, end) =
                window_frame(environment, source, rows, partition, position, function)?;
            let frame_rows = match (start, end) {
                (Some(start), Some(end)) => partition[start..=end]
                    .iter()
                    .map(|(index, _)| rows[*index].clone())
                    .collect(),
                _ => Vec::new(),
            };
            evaluate_aggregate(environment, source, &frame_rows, expression)
        }
        _ => Err(EngineError::new(
            "42883",
            format!("window function {name} is not supported"),
        )),
    }
}

fn evaluate_offset_window(
    environment: &mut QueryEnvironment<'_>,
    source: &[RelationColumn],
    rows: &[Row],
    partition: &[(usize, Vec<Value>)],
    position: usize,
    function: &FunctionCall,
    lead: bool,
) -> EngineResult<Value> {
    if function.args.is_empty() || function.args.len() > 3 {
        return Err(EngineError::new(
            "42601",
            "LAG/LEAD requires one to three arguments",
        ));
    }
    let current = &rows[partition[position].0];
    let offset = if let Some(expression) = function.args.get(1) {
        limit_value(&evaluate_expression(
            environment,
            source,
            current,
            expression,
        )?)?
    } else {
        1
    };
    let target = if lead {
        position
            .checked_add(offset)
            .filter(|index| *index < partition.len())
    } else {
        position.checked_sub(offset)
    };
    if let Some(target) = target {
        return evaluate_window_argument(environment, source, &rows[partition[target].0], function);
    }
    function.args.get(2).map_or(Ok(Value::Null), |default| {
        evaluate_expression(environment, source, current, default)
    })
}

fn evaluate_window_argument(
    environment: &mut QueryEnvironment<'_>,
    source: &[RelationColumn],
    row: &Row,
    function: &FunctionCall,
) -> EngineResult<Value> {
    let argument = function
        .args
        .first()
        .ok_or_else(|| EngineError::new("42601", "window function requires an argument"))?;
    evaluate_expression(environment, source, row, argument)
}

fn window_frame(
    environment: &mut QueryEnvironment<'_>,
    source: &[RelationColumn],
    rows: &[Row],
    partition: &[(usize, Vec<Value>)],
    position: usize,
    function: &FunctionCall,
) -> EngineResult<(Option<usize>, Option<usize>)> {
    if partition.is_empty() {
        return Ok((None, None));
    }
    let window = function.over.as_ref().expect("window was validated");
    let Some(frame) = &window.frame else {
        return if window.order_by.is_empty() {
            Ok((Some(0), Some(partition.len() - 1)))
        } else {
            Ok((Some(0), Some(position)))
        };
    };
    let current = &rows[partition[position].0];
    let start = frame_bound_position(
        environment,
        source,
        current,
        &frame.start,
        position,
        partition.len(),
        true,
    )?;
    let end = frame.end.as_ref().map_or(Ok(position), |bound| {
        frame_bound_position(
            environment,
            source,
            current,
            bound,
            position,
            partition.len(),
            false,
        )
    })?;
    if start >= partition.len() || end >= partition.len() || start > end {
        Ok((None, None))
    } else {
        Ok((Some(start), Some(end)))
    }
}

fn frame_bound_position(
    environment: &mut QueryEnvironment<'_>,
    source: &[RelationColumn],
    row: &Row,
    bound: &FrameBound,
    position: usize,
    partition_len: usize,
    start: bool,
) -> EngineResult<usize> {
    match bound {
        FrameBound::CurrentRow => Ok(position),
        FrameBound::Preceding(None) => Ok(0),
        FrameBound::Following(None) => Ok(if start {
            partition_len
        } else {
            partition_len - 1
        }),
        FrameBound::Preceding(Some(expression)) => {
            let offset = limit_value(&evaluate_expression(environment, source, row, expression)?)?;
            Ok(position.saturating_sub(offset))
        }
        FrameBound::Following(Some(expression)) => {
            let offset = limit_value(&evaluate_expression(environment, source, row, expression)?)?;
            let target = position.saturating_add(offset);
            Ok(if start {
                target
            } else {
                target.min(partition_len - 1)
            })
        }
    }
}

fn evaluate_expressions(
    environment: &mut QueryEnvironment<'_>,
    source: &[RelationColumn],
    row: &Row,
    expressions: &[Expr],
) -> EngineResult<Vec<Value>> {
    expressions
        .iter()
        .map(|expression| evaluate_expression(environment, source, row, expression))
        .collect()
}

fn evaluate_expression(
    environment: &mut QueryEnvironment<'_>,
    source: &[RelationColumn],
    row: &Row,
    expression: &Expr,
) -> EngineResult<Value> {
    let mut context = evaluation_context(environment, source, row);
    prepare_subqueries(environment, &mut context, expression)?;
    context.evaluate(expression)
}

fn evaluation_context<'a>(
    environment: &QueryEnvironment<'a>,
    source: &[RelationColumn],
    row: &Row,
) -> EvalContext<'a> {
    let mut context = relation_context(
        source,
        row,
        environment.parameters,
        environment.outer_context.as_ref(),
    );
    for (expression, index) in &environment.row_computed_bindings {
        if let Some(value) = row.get(*index) {
            context.bind_computed(expression, value.clone());
        }
    }
    context
}

fn sql_row_equal(left: &[Value], right: &[Value]) -> bool {
    left == right
}

fn ordinal_value(value: usize) -> EngineResult<Value> {
    i64::try_from(value)
        .map(Value::BigInt)
        .map_err(|_| EngineError::new("22003", "window ordinal is out of range"))
}

fn evaluate_aggregate(
    environment: &mut QueryEnvironment<'_>,
    source: &[RelationColumn],
    rows: &[Row],
    expression: &Expr,
) -> EngineResult<Value> {
    let ExprKind::FunctionCall(function) = &expression.kind else {
        return Err(EngineError::new("XX000", "aggregate expression is invalid"));
    };
    let name = function_name(function);
    let mut values = Vec::new();
    let count_star = name == "COUNT"
        && function.args.len() == 1
        && matches!(function.args[0].kind, ExprKind::Star);
    for row in rows {
        environment.check_cancelled()?;
        let mut context = evaluation_context(environment, source, row);
        if let Some(filter) = &function.filter {
            prepare_subqueries(environment, &mut context, filter)?;
            if context.evaluate(filter)?.as_predicate()? != Some(true) {
                continue;
            }
        }
        if count_star {
            values.push(Value::BigInt(1));
        } else {
            let argument = function
                .args
                .first()
                .ok_or_else(|| EngineError::new("42601", format!("{name} requires an argument")))?;
            prepare_subqueries(environment, &mut context, argument)?;
            let value = context.evaluate(argument)?;
            if !value.is_null() {
                values.push(value);
            }
        }
    }
    if function.distinct {
        let mut seen = HashSet::new();
        values.retain(|value| seen.insert(serde_json::to_vec(value).unwrap_or_default()));
    }
    match name.as_str() {
        "COUNT" => i64::try_from(values.len())
            .map(Value::BigInt)
            .map_err(|_| EngineError::new("22003", "COUNT result is out of range")),
        "SUM" => sum_values(&values),
        "AVG" => average_values(&values),
        "MIN" => extreme_value(&values, false),
        "MAX" => extreme_value(&values, true),
        _ => Err(EngineError::new("XX000", "unknown aggregate function")),
    }
}

fn sum_values(values: &[Value]) -> EngineResult<Value> {
    let Some(first) = values.first() else {
        return Ok(Value::Null);
    };
    match first {
        Value::SmallInt(_) | Value::Integer(_) | Value::BigInt(_) => {
            let mut sum = 0_i64;
            for value in values {
                let value = match value {
                    Value::SmallInt(value) => i64::from(*value),
                    Value::Integer(value) => i64::from(*value),
                    Value::BigInt(value) => *value,
                    _ => return incompatible_aggregate(),
                };
                sum = sum
                    .checked_add(value)
                    .ok_or_else(|| EngineError::new("22003", "SUM result is out of range"))?;
            }
            Ok(Value::BigInt(sum))
        }
        Value::Decimal(_) => {
            let mut sum = Decimal::ZERO;
            for value in values {
                let Value::Decimal(value) = value else {
                    return incompatible_aggregate();
                };
                sum = sum
                    .checked_add(*value)
                    .ok_or_else(|| EngineError::new("22003", "SUM result is out of range"))?;
            }
            Ok(Value::Decimal(sum))
        }
        Value::Real(_) | Value::Double(_) => {
            let mut sum = 0.0_f64;
            for value in values {
                sum += match value {
                    Value::Real(value) => f64::from(*value),
                    Value::Double(value) => *value,
                    _ => return incompatible_aggregate(),
                };
            }
            Ok(Value::Double(sum))
        }
        _ => incompatible_aggregate(),
    }
}

fn average_values(values: &[Value]) -> EngineResult<Value> {
    if values.is_empty() {
        return Ok(Value::Null);
    }
    let count = u32::try_from(values.len())
        .map_err(|_| EngineError::new("22003", "AVG count is out of range"))?;
    match sum_values(values)? {
        Value::BigInt(sum) => Decimal::from(sum)
            .checked_div(Decimal::from(count))
            .map(Value::Decimal)
            .ok_or_else(|| EngineError::new("22012", "AVG division failed")),
        Value::Decimal(sum) => sum
            .checked_div(Decimal::from(count))
            .map(Value::Decimal)
            .ok_or_else(|| EngineError::new("22012", "AVG division failed")),
        Value::Double(sum) => Ok(Value::Double(sum / f64::from(count))),
        _ => incompatible_aggregate(),
    }
}

fn extreme_value(values: &[Value], maximum: bool) -> EngineResult<Value> {
    let Some(mut extreme) = values.first().cloned() else {
        return Ok(Value::Null);
    };
    for value in values.iter().skip(1) {
        let ordering = value
            .partial_sql_cmp(&extreme)?
            .ok_or_else(|| EngineError::new("42804", "aggregate values are not comparable"))?;
        if (maximum && ordering == Ordering::Greater) || (!maximum && ordering == Ordering::Less) {
            extreme = value.clone();
        }
    }
    Ok(extreme)
}

fn incompatible_aggregate<T>() -> EngineResult<T> {
    Err(EngineError::new(
        "42804",
        "aggregate arguments have incompatible types",
    ))
}

fn prepare_projection_subqueries<'a>(
    environment: &mut QueryEnvironment<'a>,
    context: &mut EvalContext<'a>,
    projection: &[SelectItem],
) -> EngineResult<()> {
    for item in projection {
        if let SelectItem::Expr { expression, .. } = item {
            prepare_subqueries(environment, context, expression)?;
        }
    }
    Ok(())
}

#[allow(clippy::too_many_lines)]
fn prepare_subqueries<'a>(
    environment: &mut QueryEnvironment<'a>,
    context: &mut EvalContext<'a>,
    expression: &Expr,
) -> EngineResult<()> {
    match &expression.kind {
        ExprKind::InSubquery {
            expression: candidate,
            negated,
            query,
        } => {
            prepare_subqueries(environment, context, candidate)?;
            let candidate = context.evaluate(candidate)?;
            let relation = execute_query_with_outer(environment, query, context)?;
            if relation.columns.len() != 1 {
                return Err(EngineError::new(
                    "21000",
                    "IN subquery must return exactly one column",
                ));
            }
            let mut saw_null = false;
            let mut matched = false;
            for row in relation.rows.into_vec_bounded("IN subquery")? {
                environment.check_cancelled()?;
                match candidate.sql_eq(&row[0]) {
                    Some(true) => {
                        matched = true;
                        break;
                    }
                    Some(false) => {}
                    None => saw_null = true,
                }
            }
            let value = if matched {
                Value::Boolean(!*negated)
            } else if saw_null {
                Value::Null
            } else {
                Value::Boolean(*negated)
            };
            context.bind_computed(expression, value);
        }
        ExprKind::Exists(query) => {
            let exists = !execute_query_with_outer(environment, query, context)?
                .rows
                .is_empty();
            context.bind_computed(expression, Value::Boolean(exists));
        }
        ExprKind::Subquery(query) => {
            let relation = execute_query_with_outer(environment, query, context)?;
            let rows = relation.rows.into_vec_bounded("scalar subquery")?;
            if relation.columns.len() != 1 || rows.len() > 1 {
                return Err(EngineError::new(
                    "21000",
                    "scalar subquery must return at most one row and one column",
                ));
            }
            let value = rows.first().map_or(Value::Null, |row| row[0].clone());
            context.bind_computed(expression, value);
        }
        ExprKind::Unary { expression, .. }
        | ExprKind::IsNull { expression, .. }
        | ExprKind::IsTrue { expression, .. }
        | ExprKind::Cast { expression, .. } => {
            prepare_subqueries(environment, context, expression)?;
        }
        ExprKind::Binary { left, right, .. } => {
            prepare_subqueries(environment, context, left)?;
            prepare_subqueries(environment, context, right)?;
        }
        ExprKind::Between {
            expression,
            low,
            high,
            ..
        } => {
            prepare_subqueries(environment, context, expression)?;
            prepare_subqueries(environment, context, low)?;
            prepare_subqueries(environment, context, high)?;
        }
        ExprKind::InList {
            expression, list, ..
        } => {
            prepare_subqueries(environment, context, expression)?;
            for item in list {
                prepare_subqueries(environment, context, item)?;
            }
        }
        ExprKind::Case {
            operand,
            arms,
            else_result,
        } => {
            if let Some(operand) = operand {
                prepare_subqueries(environment, context, operand)?;
            }
            for arm in arms {
                prepare_subqueries(environment, context, &arm.when)?;
                prepare_subqueries(environment, context, &arm.then)?;
            }
            if let Some(else_result) = else_result {
                prepare_subqueries(environment, context, else_result)?;
            }
        }
        ExprKind::FunctionCall(function) => {
            for argument in &function.args {
                prepare_subqueries(environment, context, argument)?;
            }
            if let Some(filter) = &function.filter {
                prepare_subqueries(environment, context, filter)?;
            }
            if let Some(window) = &function.over {
                for expression in &window.partition_by {
                    prepare_subqueries(environment, context, expression)?;
                }
                for order in &window.order_by {
                    prepare_subqueries(environment, context, &order.expression)?;
                }
                if let Some(frame) = &window.frame {
                    prepare_frame_bound(environment, context, &frame.start)?;
                    if let Some(end) = &frame.end {
                        prepare_frame_bound(environment, context, end)?;
                    }
                }
            }
        }
        ExprKind::Literal(_)
        | ExprKind::Identifier(_)
        | ExprKind::QualifiedName(_)
        | ExprKind::Parameter(_)
        | ExprKind::Default
        | ExprKind::CurrentDate
        | ExprKind::CurrentTime
        | ExprKind::CurrentTimestamp
        | ExprKind::Star => {}
    }
    Ok(())
}

fn execute_query_with_outer<'a>(
    environment: &mut QueryEnvironment<'a>,
    query: &Query,
    context: &EvalContext<'a>,
) -> EngineResult<Relation> {
    let previous = environment.outer_context.replace(context.outer_scope());
    let result = execute_query(environment, query);
    environment.outer_context = previous;
    result
}

fn prepare_frame_bound<'a>(
    environment: &mut QueryEnvironment<'a>,
    context: &mut EvalContext<'a>,
    bound: &FrameBound,
) -> EngineResult<()> {
    match bound {
        FrameBound::Preceding(Some(expression)) | FrameBound::Following(Some(expression)) => {
            prepare_subqueries(environment, context, expression)
        }
        _ => Ok(()),
    }
}

fn aggregate_expressions(select: &SelectCore) -> Vec<Expr> {
    let mut expressions = Vec::new();
    for item in &select.projection {
        if let SelectItem::Expr { expression, .. } = item {
            collect_aggregate_expressions(expression, &mut expressions);
        }
    }
    if let Some(having) = &select.having {
        collect_aggregate_expressions(having, &mut expressions);
    }
    expressions.dedup();
    expressions
}

fn collect_aggregate_expressions(expression: &Expr, output: &mut Vec<Expr>) {
    if is_aggregate(expression) {
        output.push(expression.clone());
        return;
    }
    walk_child_expressions(expression, |child| {
        collect_aggregate_expressions(child, output);
    });
}

fn select_item_has_aggregate(item: &SelectItem) -> bool {
    match item {
        SelectItem::Expr { expression, .. } => expression_has_aggregate(expression),
        SelectItem::Wildcard { .. } => false,
    }
}

fn expression_has_aggregate(expression: &Expr) -> bool {
    if is_aggregate(expression) {
        return true;
    }
    let mut found = false;
    walk_child_expressions(expression, |child| found |= expression_has_aggregate(child));
    found
}

fn is_aggregate(expression: &Expr) -> bool {
    matches!(
        &expression.kind,
        ExprKind::FunctionCall(function)
            if function.over.is_none()
                && matches!(function_name(function).as_str(), "COUNT" | "SUM" | "AVG" | "MIN" | "MAX")
    )
}

fn walk_child_expressions<'a>(expression: &'a Expr, mut visit: impl FnMut(&'a Expr)) {
    match &expression.kind {
        ExprKind::Unary { expression, .. }
        | ExprKind::IsNull { expression, .. }
        | ExprKind::IsTrue { expression, .. }
        | ExprKind::Cast { expression, .. } => visit(expression),
        ExprKind::Binary { left, right, .. } => {
            visit(left);
            visit(right);
        }
        ExprKind::Between {
            expression,
            low,
            high,
            ..
        } => {
            visit(expression);
            visit(low);
            visit(high);
        }
        ExprKind::InList {
            expression, list, ..
        } => {
            visit(expression);
            for item in list {
                visit(item);
            }
        }
        ExprKind::InSubquery { expression, .. } => visit(expression),
        ExprKind::Case {
            operand,
            arms,
            else_result,
        } => {
            if let Some(operand) = operand {
                visit(operand);
            }
            for arm in arms {
                visit(&arm.when);
                visit(&arm.then);
            }
            if let Some(else_result) = else_result {
                visit(else_result);
            }
        }
        ExprKind::FunctionCall(function) => {
            for argument in &function.args {
                visit(argument);
            }
            if let Some(filter) = &function.filter {
                visit(filter);
            }
            if let Some(window) = &function.over {
                for expression in &window.partition_by {
                    visit(expression);
                }
                for order in &window.order_by {
                    visit(&order.expression);
                }
                if let Some(frame) = &window.frame {
                    if let FrameBound::Preceding(Some(expression))
                    | FrameBound::Following(Some(expression)) = &frame.start
                    {
                        visit(expression);
                    }
                    if let Some(
                        FrameBound::Preceding(Some(expression))
                        | FrameBound::Following(Some(expression)),
                    ) = &frame.end
                    {
                        visit(expression);
                    }
                }
            }
        }
        ExprKind::Literal(_)
        | ExprKind::Identifier(_)
        | ExprKind::QualifiedName(_)
        | ExprKind::Parameter(_)
        | ExprKind::Exists(_)
        | ExprKind::Subquery(_)
        | ExprKind::Default
        | ExprKind::CurrentDate
        | ExprKind::CurrentTime
        | ExprKind::CurrentTimestamp
        | ExprKind::Star => {}
    }
}

fn function_name(function: &FunctionCall) -> String {
    function
        .name
        .last()
        .map_or_else(String::new, |name| name.value.to_uppercase())
}

fn collect_query_table_ids(
    catalog: &Catalog,
    database_name: &str,
    query: &Query,
    output: &mut Vec<uuid::Uuid>,
    view_stack: &mut HashSet<uuid::Uuid>,
) -> EngineResult<()> {
    match &query.body {
        QueryBody::Select(select) => {
            for reference in &select.from {
                collect_table_ref_ids(catalog, database_name, reference, output, view_stack)?;
            }
            for item in &select.projection {
                if let SelectItem::Expr { expression, .. } = item {
                    collect_expression_query_ids(
                        catalog,
                        database_name,
                        expression,
                        output,
                        view_stack,
                    )?;
                }
            }
            if let Some(expression) = &select.where_clause {
                collect_expression_query_ids(
                    catalog,
                    database_name,
                    expression,
                    output,
                    view_stack,
                )?;
            }
            if let Some(expression) = &select.having {
                collect_expression_query_ids(
                    catalog,
                    database_name,
                    expression,
                    output,
                    view_stack,
                )?;
            }
        }
        QueryBody::SetOperation { left, right, .. } => {
            collect_query_table_ids(catalog, database_name, left, output, view_stack)?;
            collect_query_table_ids(catalog, database_name, right, output, view_stack)?;
        }
    }
    Ok(())
}

fn collect_table_ref_ids(
    catalog: &Catalog,
    database_name: &str,
    reference: &TableRef,
    output: &mut Vec<uuid::Uuid>,
    view_stack: &mut HashSet<uuid::Uuid>,
) -> EngineResult<()> {
    match reference {
        TableRef::Table { name, .. } => {
            if is_information_schema_name(name) {
                return Ok(());
            }
            if let Ok(table) = resolve_table(catalog, database_name, name) {
                output.push(table.id);
            } else {
                let view = resolve_view(catalog, database_name, name)?;
                if !view_stack.insert(view.id) {
                    return Err(EngineError::new("42P17", "recursive view reference"));
                }
                collect_query_table_ids(catalog, database_name, &view.query, output, view_stack)?;
                view_stack.remove(&view.id);
            }
        }
        TableRef::Subquery { query, .. } => {
            collect_query_table_ids(catalog, database_name, query, output, view_stack)?;
        }
        TableRef::Values { rows, .. } => {
            for row in rows {
                for expression in row {
                    collect_expression_query_ids(
                        catalog,
                        database_name,
                        expression,
                        output,
                        view_stack,
                    )?;
                }
            }
        }
        TableRef::Join {
            left,
            right,
            constraint,
            ..
        } => {
            collect_table_ref_ids(catalog, database_name, left, output, view_stack)?;
            collect_table_ref_ids(catalog, database_name, right, output, view_stack)?;
            if let JoinConstraint::On(expression) = constraint {
                collect_expression_query_ids(
                    catalog,
                    database_name,
                    expression,
                    output,
                    view_stack,
                )?;
            }
        }
    }
    Ok(())
}

fn is_information_schema_name(name: &QualifiedName) -> bool {
    matches!(
        name.parts.as_slice(),
        [schema, _] if schema.value.eq_ignore_ascii_case("INFORMATION_SCHEMA")
    )
}

fn collect_expression_query_ids(
    catalog: &Catalog,
    database_name: &str,
    expression: &Expr,
    output: &mut Vec<uuid::Uuid>,
    view_stack: &mut HashSet<uuid::Uuid>,
) -> EngineResult<()> {
    match &expression.kind {
        ExprKind::InSubquery { query, .. }
        | ExprKind::Exists(query)
        | ExprKind::Subquery(query) => {
            collect_query_table_ids(catalog, database_name, query, output, view_stack)?;
        }
        _ => {
            let mut children = Vec::new();
            walk_child_expressions(expression, |child| children.push(child));
            for child in children {
                collect_expression_query_ids(catalog, database_name, child, output, view_stack)?;
            }
        }
    }
    Ok(())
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

fn resolve_view<'a>(
    catalog: &'a Catalog,
    database_name: &str,
    name: &QualifiedName,
) -> EngineResult<&'a crate::ViewCatalog> {
    let (schema, view) = schema_and_object(name)?;
    catalog
        .database(database_name)?
        .schemas
        .get(&schema)
        .ok_or_else(|| EngineError::new("3F000", format!("schema {schema} does not exist")))?
        .views
        .get(&view)
        .ok_or_else(|| EngineError::new("42P01", format!("view {schema}.{view} does not exist")))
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

fn unique_column_index(columns: &[RelationColumn], name: &str) -> EngineResult<usize> {
    let matches = columns
        .iter()
        .enumerate()
        .filter(|(_, column)| column.output.name.eq_ignore_ascii_case(name))
        .map(|(index, _)| index)
        .collect::<Vec<_>>();
    match matches.as_slice() {
        [index] => Ok(*index),
        [] => Err(EngineError::new(
            "42703",
            format!("column {name} does not exist"),
        )),
        _ => Err(EngineError::new(
            "42702",
            format!("column reference {name} is ambiguous"),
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

fn infer_expression_type(expression: &Expr, source: &[RelationColumn]) -> DataType {
    match &expression.kind {
        ExprKind::Literal(Literal::Boolean(_)) => DataType::Boolean,
        ExprKind::Literal(Literal::Number(value)) if value.contains(['.', 'e', 'E']) => {
            DataType::Decimal {
                precision: 28,
                scale: 9,
            }
        }
        ExprKind::Literal(Literal::Number(_)) => DataType::BigInt,
        ExprKind::Identifier(identifier) => source
            .iter()
            .find(|column| column.output.name.eq_ignore_ascii_case(&identifier.value))
            .map_or(DataType::Text, |column| column.output.data_type.clone()),
        ExprKind::FunctionCall(function) if function_name(function) == "COUNT" => DataType::BigInt,
        ExprKind::FunctionCall(function) if function_name(function) == "AVG" => DataType::Decimal {
            precision: 28,
            scale: 9,
        },
        _ => DataType::Text,
    }
}

fn deduplicate(rows: &mut Vec<Row>) {
    let mut seen = HashSet::new();
    rows.retain(|row| seen.insert(serde_json::to_vec(row).unwrap_or_default()));
}

fn row_key(row: &Row) -> EngineResult<Vec<u8>> {
    serde_json::to_vec(row)
        .map_err(|error| EngineError::new("XX000", format!("encode query row: {error}")))
}

fn limit_value(value: &Value) -> EngineResult<usize> {
    let value = match value {
        Value::BigInt(value) => *value,
        Value::Integer(value) => i64::from(*value),
        _ => {
            return Err(EngineError::new(
                "42804",
                "LIMIT/OFFSET requires an integer",
            ));
        }
    };
    usize::try_from(value).map_err(|_| EngineError::new("2201X", "LIMIT/OFFSET cannot be negative"))
}

#[cfg(test)]
mod tests {
    use std::{
        fs::{self, OpenOptions},
        io::ErrorKind,
        sync::atomic::AtomicBool,
    };

    use rust_decimal::Decimal;
    use serde_json::json;
    use uuid::Uuid;

    use super::*;

    fn orders(sql: &str) -> Vec<newerdb_sql::OrderByExpr> {
        match newerdb_sql::parse_one(sql)
            .expect("ORDER BY fixture should parse")
            .kind
        {
            newerdb_sql::StatementKind::Select(query) => query.order_by,
            _ => panic!("fixture must be a SELECT"),
        }
    }

    fn sortable_records() -> Vec<SortRecord> {
        vec![
            SortRecord {
                row: vec![Value::BigInt(10)],
                keys: vec![Value::Null, Value::String("z".to_owned()), Value::BigInt(3)],
            },
            SortRecord {
                row: vec![Value::BigInt(20)],
                keys: vec![Value::BigInt(1), Value::Null, Value::BigInt(2)],
            },
            SortRecord {
                row: vec![Value::BigInt(30)],
                keys: vec![
                    Value::BigInt(1),
                    Value::String("a".to_owned()),
                    Value::BigInt(1),
                ],
            },
            SortRecord {
                row: vec![Value::BigInt(40)],
                keys: vec![Value::Null, Value::Null, Value::BigInt(4)],
            },
            SortRecord {
                row: vec![Value::BigInt(50)],
                keys: vec![
                    Value::BigInt(2),
                    Value::String("m".to_owned()),
                    Value::BigInt(5),
                ],
            },
            SortRecord {
                row: vec![Value::BigInt(60), Value::String("tie-breaker".to_owned())],
                keys: vec![
                    Value::BigInt(1),
                    Value::String("a".to_owned()),
                    Value::BigInt(0),
                ],
            },
        ]
    }

    #[test]
    fn merge_spill_runs_matches_memory_sort_for_directions_and_nulls() -> EngineResult<()> {
        let ordering =
            orders("SELECT x FROM t ORDER BY x ASC NULLS LAST, y DESC NULLS FIRST, z ASC");
        let mut expected = sortable_records();
        sort_records(&mut expected, &ordering);
        let expected_rows = expected
            .into_iter()
            .map(|record| record.row)
            .collect::<Vec<_>>();

        let mut input = sortable_records();
        let mut spill_files = SpillFiles::default();
        let mut first = input.drain(..2).collect::<Vec<_>>();
        let mut second = input.drain(..2).collect::<Vec<_>>();
        let mut third = input;
        spill_files.0.push(spill_sort_run(&mut first, &ordering)?);
        spill_files.0.push(spill_sort_run(&mut second, &ordering)?);
        spill_files.0.push(spill_sort_run(&mut third, &ordering)?);
        let paths = spill_files.0.clone();

        let merged = merge_spill_runs(&spill_files.0, &ordering, None)?;
        assert_eq!(merged, expected_rows);
        drop(spill_files);
        assert!(paths.iter().all(|path| !path.exists()));
        Ok(())
    }

    #[test]
    fn spill_run_round_trips_rich_row_values() -> EngineResult<()> {
        let ordering = orders("SELECT x FROM t ORDER BY x");
        let row = vec![
            Value::Decimal(Decimal::new(123_456_789, 4)),
            Value::Uuid(Uuid::parse_str("00112233-4455-6677-8899-aabbccddeeff").unwrap()),
            Value::Json(json!({"nested": [true, null, "value"]})),
            Value::Binary(vec![0, 1, 2, 255]),
        ];
        let mut records = vec![SortRecord {
            row: row.clone(),
            keys: vec![Value::BigInt(1)],
        }];
        let path = spill_sort_run(&mut records, &ordering)?;
        let spill_files = SpillFiles(vec![path]);
        let merged = merge_spill_runs(&spill_files.0, &ordering, None)?;
        assert_eq!(merged, vec![row]);
        let paths = spill_files.0.clone();
        drop(spill_files);
        assert!(paths.iter().all(|path| !path.exists()));
        Ok(())
    }

    #[test]
    fn failed_spill_merge_is_cleaned_up_by_spill_files() -> EngineResult<()> {
        let ordering = orders("SELECT x FROM t ORDER BY x");
        let mut first = vec![SortRecord {
            row: vec![Value::BigInt(1)],
            keys: vec![Value::BigInt(1)],
        }];
        let mut second = vec![SortRecord {
            row: vec![Value::BigInt(2)],
            keys: vec![Value::BigInt(2)],
        }];
        let first_path = spill_sort_run(&mut first, &ordering)?;
        let second_path = spill_sort_run(&mut second, &ordering)?;
        let spill_files = SpillFiles(vec![first_path, second_path]);
        fs::write(&spill_files.0[0], b"not-json\n").expect("corrupt spill fixture");
        let paths = spill_files.0.clone();

        let error = merge_spill_runs(&spill_files.0, &ordering, None).unwrap_err();
        assert_eq!(error.sqlstate, "58030");
        drop(spill_files);
        assert!(paths.iter().all(|path| !path.exists()));
        Ok(())
    }

    #[test]
    fn distinct_spills_multiple_runs_and_merges_rich_rows() -> EngineResult<()> {
        let row_a = vec![
            Value::Decimal(Decimal::new(123_456_789, 4)),
            Value::Uuid(Uuid::parse_str("00112233-4455-6677-8899-aabbccddeeff").unwrap()),
            Value::Json(json!({"nested": [true, null, "value"]})),
            Value::Binary(vec![0, 1, 2, 255]),
        ];
        let row_b = vec![
            Value::Null,
            Value::Boolean(false),
            Value::String("second-row".to_owned()),
        ];
        let rows = RowStore::memory(vec![
            row_a.clone(),
            row_b.clone(),
            row_a.clone(),
            row_b.clone(),
            row_a.clone(),
        ]);

        let result = deduplicate_store_with_limit(&rows, None, 1)?;
        let RowStore::Memory(mut actual) = result else {
            panic!("small DISTINCT output should fit in memory");
        };
        let mut expected = vec![row_a, row_b];
        actual.sort_by_key(|row| row_key(row).expect("fixture row should encode"));
        expected.sort_by_key(|row| row_key(row).expect("fixture row should encode"));
        assert_eq!(actual, expected);
        Ok(())
    }

    #[test]
    fn set_operations_spill_multiple_runs_and_preserve_duplicate_counts() -> EngineResult<()> {
        let left = RowStore::memory(vec![
            vec![Value::BigInt(1)],
            vec![Value::BigInt(1)],
            vec![Value::BigInt(1)],
            vec![Value::BigInt(2)],
            vec![Value::BigInt(3)],
        ]);
        let right = RowStore::memory(vec![
            vec![Value::BigInt(1)],
            vec![Value::BigInt(1)],
            vec![Value::BigInt(2)],
            vec![Value::BigInt(4)],
        ]);
        let cases = [
            (SetOperator::Union, false, vec![1, 2, 3, 4]),
            (SetOperator::Intersect, false, vec![1, 2]),
            (SetOperator::Intersect, true, vec![1, 1, 2]),
            (SetOperator::Except, false, vec![3]),
            (SetOperator::Except, true, vec![1, 3]),
        ];

        for (operator, all, expected_values) in cases {
            let result = external_set_operation_with_limit(&left, operator, all, &right, None, 1)?;
            let mut actual = result.into_vec_bounded("set-operation test")?;
            actual.sort_by_key(|row| row_key(row).expect("fixture row should encode"));
            let expected = expected_values
                .into_iter()
                .map(|value| vec![Value::BigInt(value)])
                .collect::<Vec<_>>();
            assert_eq!(
                actual, expected,
                "unexpected result for {operator:?} ALL={all}"
            );
        }
        Ok(())
    }

    #[test]
    fn union_all_streams_spilled_inputs_left_then_right() -> EngineResult<()> {
        let mut left_builder = RowStoreBuilder::with_memory_limit(1);
        left_builder.push(vec![Value::BigInt(1)])?;
        left_builder.push(vec![Value::BigInt(2)])?;
        let left = left_builder.finish()?;

        let mut right_builder = RowStoreBuilder::with_memory_limit(1);
        right_builder.push(vec![Value::BigInt(2)])?;
        right_builder.push(vec![Value::BigInt(3)])?;
        let right = right_builder.finish()?;

        let output = stream_union_all(&left, &right, None)?.into_vec_bounded("UNION ALL test")?;
        assert_eq!(
            output,
            vec![
                vec![Value::BigInt(1)],
                vec![Value::BigInt(2)],
                vec![Value::BigInt(2)],
                vec![Value::BigInt(3)],
            ]
        );
        Ok(())
    }

    fn spilled_rows(rows: Vec<Row>) -> EngineResult<RowStore> {
        let mut builder = RowStoreBuilder::with_memory_limit(1);
        for row in rows {
            builder.push(row)?;
        }
        builder.finish()
    }

    fn sorted_rows(mut rows: Vec<Row>) -> Vec<Row> {
        rows.sort_by_key(|row| serde_json::to_string(row).expect("fixture row should encode"));
        rows
    }

    fn spilled_join_fixture() -> EngineResult<(RowStore, RowStore)> {
        let left = spilled_rows(vec![
            vec![Value::BigInt(1), Value::String("left-a".to_owned())],
            vec![Value::BigInt(1), Value::String("left-b".to_owned())],
            vec![Value::Null, Value::String("left-null".to_owned())],
            vec![Value::BigInt(2), Value::String("left-only".to_owned())],
        ])?;
        let right = spilled_rows(vec![
            vec![Value::BigInt(1), Value::String("right-a".to_owned())],
            vec![Value::BigInt(1), Value::String("right-b".to_owned())],
            vec![Value::Null, Value::String("right-null".to_owned())],
            vec![Value::BigInt(3), Value::String("right-only".to_owned())],
        ])?;
        Ok((left, right))
    }

    fn expected_full_partitioned_join_rows() -> Vec<Row> {
        vec![
            vec![
                Value::BigInt(1),
                Value::String("left-a".to_owned()),
                Value::String("right-a".to_owned()),
            ],
            vec![
                Value::BigInt(1),
                Value::String("left-a".to_owned()),
                Value::String("right-b".to_owned()),
            ],
            vec![
                Value::BigInt(1),
                Value::String("left-b".to_owned()),
                Value::String("right-a".to_owned()),
            ],
            vec![
                Value::BigInt(1),
                Value::String("left-b".to_owned()),
                Value::String("right-b".to_owned()),
            ],
            vec![
                Value::BigInt(2),
                Value::String("left-only".to_owned()),
                Value::Null,
            ],
            vec![
                Value::Null,
                Value::String("left-null".to_owned()),
                Value::Null,
            ],
            vec![
                Value::BigInt(3),
                Value::Null,
                Value::String("right-only".to_owned()),
            ],
            vec![
                Value::Null,
                Value::Null,
                Value::String("right-null".to_owned()),
            ],
        ]
    }

    fn expected_left_partitioned_join_rows() -> Vec<Row> {
        vec![
            vec![
                Value::BigInt(1),
                Value::String("left-a".to_owned()),
                Value::String("right-a".to_owned()),
            ],
            vec![
                Value::BigInt(1),
                Value::String("left-a".to_owned()),
                Value::String("right-b".to_owned()),
            ],
            vec![
                Value::BigInt(1),
                Value::String("left-b".to_owned()),
                Value::String("right-a".to_owned()),
            ],
            vec![
                Value::BigInt(1),
                Value::String("left-b".to_owned()),
                Value::String("right-b".to_owned()),
            ],
            vec![
                Value::BigInt(2),
                Value::String("left-only".to_owned()),
                Value::Null,
            ],
            vec![
                Value::Null,
                Value::String("left-null".to_owned()),
                Value::Null,
            ],
        ]
    }

    fn window_test_source_columns() -> Vec<RelationColumn> {
        ["grp", "score", "label"]
            .into_iter()
            .map(|name| RelationColumn {
                output: OutputColumn {
                    name: name.to_owned(),
                    data_type: DataType::BigInt,
                    nullable: false,
                },
                qualifiers: Vec::new(),
            })
            .collect()
    }

    #[test]
    fn hash_join_streams_spilled_probe_with_left_build() -> EngineResult<()> {
        let left_build = vec![
            vec![Value::BigInt(1), Value::String("left-a".to_owned())],
            vec![Value::BigInt(1), Value::String("left-b".to_owned())],
            vec![Value::Null, Value::String("left-null".to_owned())],
            vec![Value::BigInt(2), Value::String("left-only".to_owned())],
        ];
        let right_probe = spilled_rows(vec![
            vec![Value::BigInt(1), Value::String("right-a".to_owned())],
            vec![Value::BigInt(1), Value::String("right-b".to_owned())],
            vec![Value::Null, Value::String("right-null".to_owned())],
            vec![Value::BigInt(3), Value::String("right-only".to_owned())],
        ])?;
        assert!(matches!(right_probe, RowStore::Spilled(_)));
        let using = [(0, 0)];
        let left_build_result = hash_join_with_left_build(
            None,
            &left_build,
            &right_probe,
            JoinKind::Full,
            &using,
            (2, 2),
        )?
        .into_vec_bounded("left-build hash join test")?;
        assert_eq!(
            sorted_rows(left_build_result),
            sorted_rows(vec![
                vec![
                    Value::BigInt(1),
                    Value::String("left-a".to_owned()),
                    Value::String("right-a".to_owned()),
                ],
                vec![
                    Value::BigInt(1),
                    Value::String("left-a".to_owned()),
                    Value::String("right-b".to_owned()),
                ],
                vec![
                    Value::BigInt(1),
                    Value::String("left-b".to_owned()),
                    Value::String("right-a".to_owned()),
                ],
                vec![
                    Value::BigInt(1),
                    Value::String("left-b".to_owned()),
                    Value::String("right-b".to_owned()),
                ],
                vec![
                    Value::BigInt(2),
                    Value::String("left-only".to_owned()),
                    Value::Null,
                ],
                vec![
                    Value::Null,
                    Value::String("left-null".to_owned()),
                    Value::Null,
                ],
                vec![
                    Value::BigInt(3),
                    Value::Null,
                    Value::String("right-only".to_owned()),
                ],
                vec![
                    Value::Null,
                    Value::Null,
                    Value::String("right-null".to_owned()),
                ],
            ])
        );
        Ok(())
    }

    #[test]
    fn hash_join_streams_spilled_probe_with_right_build() -> EngineResult<()> {
        let left_probe = spilled_rows(vec![
            vec![Value::BigInt(1), Value::String("left-a".to_owned())],
            vec![Value::BigInt(1), Value::String("left-b".to_owned())],
            vec![Value::Null, Value::String("left-null".to_owned())],
            vec![Value::BigInt(2), Value::String("left-only".to_owned())],
        ])?;
        assert!(matches!(left_probe, RowStore::Spilled(_)));
        let using = [(0, 0)];
        let right_build = vec![
            vec![Value::BigInt(1), Value::String("right-a".to_owned())],
            vec![Value::BigInt(1), Value::String("right-b".to_owned())],
            vec![Value::Null, Value::String("right-null".to_owned())],
            vec![Value::BigInt(3), Value::String("right-only".to_owned())],
        ];
        let right_build_result = hash_join_with_right_build(
            None,
            &left_probe,
            &right_build,
            JoinKind::Right,
            &using,
            (2, 2),
        )?
        .into_vec_bounded("right-build hash join test")?;
        assert_eq!(
            sorted_rows(right_build_result),
            sorted_rows(vec![
                vec![
                    Value::BigInt(1),
                    Value::String("left-a".to_owned()),
                    Value::String("right-a".to_owned()),
                ],
                vec![
                    Value::BigInt(1),
                    Value::String("left-a".to_owned()),
                    Value::String("right-b".to_owned()),
                ],
                vec![
                    Value::BigInt(1),
                    Value::String("left-b".to_owned()),
                    Value::String("right-a".to_owned()),
                ],
                vec![
                    Value::BigInt(1),
                    Value::String("left-b".to_owned()),
                    Value::String("right-b".to_owned()),
                ],
                vec![
                    Value::BigInt(3),
                    Value::Null,
                    Value::String("right-only".to_owned()),
                ],
                vec![
                    Value::Null,
                    Value::Null,
                    Value::String("right-null".to_owned()),
                ],
            ])
        );
        Ok(())
    }

    #[test]
    fn partitioned_window_preserves_row_order_across_spilled_partitions() -> EngineResult<()> {
        let statement = newerdb_sql::parse_one(
            "SELECT ROW_NUMBER() OVER (PARTITION BY grp ORDER BY score) AS rn FROM t",
        )
        .expect("window fixture should parse");
        let newerdb_sql::StatementKind::Select(query) = statement.kind else {
            panic!("window fixture should be a SELECT");
        };
        let select = match query.body {
            QueryBody::Select(select) => select,
            QueryBody::SetOperation { .. } => panic!("window fixture should be a simple SELECT"),
        };
        let window = match select.projection.as_slice() {
            [SelectItem::Expr { expression, .. }] => expression.clone(),
            _ => panic!("window fixture should have one expression"),
        };
        let source = window_test_source_columns();
        let input = vec![
            vec![Value::BigInt(1), Value::BigInt(30), Value::BigInt(301)],
            vec![Value::BigInt(2), Value::BigInt(10), Value::BigInt(210)],
            vec![Value::BigInt(1), Value::BigInt(10), Value::BigInt(101)],
            vec![Value::BigInt(2), Value::BigInt(20), Value::BigInt(220)],
        ];
        let partition_a = hash_join_partition(
            &join_hash_key(&input[0], std::iter::once(0))?.expect("partition key should encode"),
        );
        let partition_b = hash_join_partition(
            &join_hash_key(&input[1], std::iter::once(0))?.expect("partition key should encode"),
        );
        assert_ne!(
            partition_a, partition_b,
            "fixture must exercise two partitions"
        );
        let rows = spilled_rows(input)?;
        assert!(matches!(&rows, RowStore::Spilled(_)));
        let owned_spill_paths = rows.owned_spill_paths();
        assert!(!owned_spill_paths.is_empty());
        let catalog = Catalog::default();
        let runtime = DatabaseRuntime::default();
        let mut transaction = runtime.begin(crate::IsolationLevel::ReadCommitted);
        let mut environment = QueryEnvironment {
            catalog: &catalog,
            database_name: "NEWERDB",
            runtime: &runtime,
            transaction: &mut transaction,
            parameters: &[],
            cancellation: None,
            view_stack: Vec::new(),
            outer_context: None,
            row_computed_bindings: Vec::new(),
        };
        let mut output = RowStoreBuilder::default();
        project_partitioned_windows(
            &mut environment,
            &select,
            &source,
            &rows,
            std::slice::from_ref(&window),
            &mut output,
        )?;
        let actual = output
            .finish()?
            .into_vec_bounded("partitioned window test")?;
        assert_eq!(
            actual,
            vec![
                vec![Value::BigInt(2)],
                vec![Value::BigInt(1)],
                vec![Value::BigInt(1)],
                vec![Value::BigInt(2)],
            ]
        );
        drop(rows);
        assert!(owned_spill_paths.iter().all(|path| !path.exists()));
        Ok(())
    }

    #[test]
    fn partitioned_hash_join_spills_both_inputs_and_preserves_outer_join_semantics()
    -> EngineResult<()> {
        let (left, right) = spilled_join_fixture()?;
        assert!(matches!(&left, RowStore::Spilled(_)));
        assert!(matches!(&right, RowStore::Spilled(_)));
        let using = [(0, 0)];

        let full =
            partitioned_hash_join(None, &left, &right, JoinKind::Full, &using, (2, 2), true)?
                .into_vec_bounded("partitioned full hash join test")?;
        assert_eq!(
            sorted_rows(full),
            sorted_rows(expected_full_partitioned_join_rows())
        );

        let left_join =
            partitioned_hash_join(None, &left, &right, JoinKind::Left, &using, (2, 2), false)?
                .into_vec_bounded("partitioned left hash join test")?;
        assert_eq!(
            sorted_rows(left_join),
            sorted_rows(expected_left_partitioned_join_rows())
        );
        Ok(())
    }

    #[test]
    fn partitioned_hash_join_reports_single_key_skew_as_54000() -> EngineResult<()> {
        let payload = "x".repeat(1_400);
        let mut builder = RowStoreBuilder::default();
        for _ in 0..54_000 {
            builder.push(vec![Value::BigInt(1), Value::String(payload.clone())])?;
        }
        let left = builder.finish()?;
        assert!(matches!(&left, RowStore::Spilled(_)));
        let right = RowStore::memory(vec![vec![
            Value::BigInt(1),
            Value::String("right".to_owned()),
        ]]);

        let error = partitioned_hash_join(
            None,
            &left,
            &right,
            JoinKind::Inner,
            &[(0, 0)],
            (2, 2),
            true,
        )
        .expect_err("a 54,000-row single-key partition should exceed the build budget");
        assert_eq!(error.sqlstate, "54000");
        assert!(error.message.contains("skewed build partition"));
        Ok(())
    }

    #[test]
    fn canceled_spilled_hash_join_probe_returns_query_canceled() -> EngineResult<()> {
        let probe = spilled_rows(vec![vec![Value::BigInt(1)]])?;
        let canceled = AtomicBool::new(true);
        let error = hash_join_with_left_build(
            Some(&canceled),
            &[],
            &probe,
            JoinKind::Inner,
            &[(0, 0)],
            (1, 1),
        )
        .unwrap_err();
        assert_eq!(error.sqlstate, "57014");
        Ok(())
    }

    #[test]
    fn canceled_partitioned_hash_join_returns_query_canceled_and_cleans_inputs() -> EngineResult<()>
    {
        let left = spilled_rows(vec![vec![Value::BigInt(1)]])?;
        let right = spilled_rows(vec![vec![Value::BigInt(1)]])?;
        assert!(matches!(&left, RowStore::Spilled(_)));
        assert!(matches!(&right, RowStore::Spilled(_)));
        let canceled = AtomicBool::new(true);
        let error = partitioned_hash_join(
            Some(&canceled),
            &left,
            &right,
            JoinKind::Inner,
            &[(0, 0)],
            (1, 1),
            true,
        )
        .expect_err("canceled partitioning should stop before reading rows");
        assert_eq!(error.sqlstate, "57014");
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn distinct_spill_run_is_private_and_uses_create_new_semantics() -> EngineResult<()> {
        use std::os::unix::fs::PermissionsExt;

        let row = vec![Value::String("distinct".to_owned())];
        let mut records = vec![DistinctRecord {
            key: row_key(&row)?,
            row,
        }];
        let path = spill_distinct_run(&mut records)?;
        let spill_files = SpillFiles(vec![path]);
        let metadata = fs::metadata(&spill_files.0[0]).expect("spill file should exist");
        assert_eq!(metadata.permissions().mode() & 0o777, 0o600);

        let collision = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&spill_files.0[0])
            .expect_err("an existing spill path must reject create_new");
        assert_eq!(collision.kind(), ErrorKind::AlreadyExists);
        let paths = spill_files.0.clone();
        drop(spill_files);
        assert!(paths.iter().all(|path| !path.exists()));
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn canceled_set_spill_merge_is_private_and_cleans_up() -> EngineResult<()> {
        use std::os::unix::fs::PermissionsExt;

        let row = vec![Value::BigInt(1)];
        let mut records = vec![SetRecord {
            key: row_key(&row)?,
            row,
            left: true,
        }];
        let path = spill_set_run(&mut records)?;
        let spill_files = SpillFiles(vec![path]);
        let metadata = fs::metadata(&spill_files.0[0]).expect("spill file should exist");
        assert_eq!(metadata.permissions().mode() & 0o777, 0o600);

        let collision = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&spill_files.0[0])
            .expect_err("an existing spill path must reject create_new");
        assert_eq!(collision.kind(), ErrorKind::AlreadyExists);

        let paths = spill_files.0.clone();
        let canceled = AtomicBool::new(true);
        let mut output = RowStoreBuilder::default();
        let error = merge_set_runs(
            &spill_files.0,
            SetOperator::Union,
            false,
            Some(&canceled),
            &mut output,
        )
        .unwrap_err();
        assert_eq!(error.sqlstate, "57014");
        drop(spill_files);
        assert!(paths.iter().all(|path| !path.exists()));
        Ok(())
    }

    #[test]
    fn canceled_spill_merge_returns_query_canceled_and_cleans_up() -> EngineResult<()> {
        let ordering = orders("SELECT x FROM t ORDER BY x");
        let mut records = vec![SortRecord {
            row: vec![Value::BigInt(1)],
            keys: vec![Value::BigInt(1)],
        }];
        let path = spill_sort_run(&mut records, &ordering)?;
        let spill_files = SpillFiles(vec![path]);
        let paths = spill_files.0.clone();
        let canceled = AtomicBool::new(true);

        let error = merge_spill_runs(&spill_files.0, &ordering, Some(&canceled)).unwrap_err();
        assert_eq!(error.sqlstate, "57014");
        drop(spill_files);
        assert!(paths.iter().all(|path| !path.exists()));
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn spill_run_is_private_and_uses_create_new_semantics() -> EngineResult<()> {
        use std::os::unix::fs::PermissionsExt;

        let ordering = orders("SELECT x FROM t ORDER BY x");
        let mut records = vec![SortRecord {
            row: vec![Value::BigInt(1)],
            keys: vec![Value::BigInt(1)],
        }];
        let path = spill_sort_run(&mut records, &ordering)?;
        let spill_files = SpillFiles(vec![path]);
        let metadata = fs::metadata(&spill_files.0[0]).expect("spill file should exist");
        assert_eq!(metadata.permissions().mode() & 0o777, 0o600);

        let collision = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&spill_files.0[0])
            .expect_err("an existing spill path must reject create_new");
        assert_eq!(collision.kind(), ErrorKind::AlreadyExists);
        let paths = spill_files.0.clone();
        drop(spill_files);
        assert!(paths.iter().all(|path| !path.exists()));
        Ok(())
    }
}
