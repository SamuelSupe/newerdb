use std::{
    collections::BTreeMap,
    env,
    fmt::Write as _,
    path::PathBuf,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use anyhow::{Context, Result, bail};
use newerdb_protocol::{ClientConnection, Message, Value};
use serde::Serialize;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
    task::JoinSet,
    time::{Instant, timeout},
};

type Connection = ClientConnection<TcpStream>;

const DEFAULT_ROWS: usize = 10_000_000;
const DEFAULT_CONNECTIONS: usize = 256;
const DEFAULT_ACTIVE_CONNECTIONS: usize = 64;
const DEFAULT_ROUNDS: usize = 3;
const DEFAULT_DURATION_SECS: u64 = 600;
const DEFAULT_BATCH_ROWS: usize = 1_000;
const DEFAULT_MAX_LATENCY_SAMPLES: usize = 100_000;
const DEFAULT_QUERY_TIMEOUT_SECS: u64 = 30;
const MAX_CONFLICT_RETRIES: u64 = 3;
const PRELOAD_PROGRESS_ROWS: usize = 100_000;

#[derive(Debug, Clone)]
struct BaselineConfig {
    rows: usize,
    connections: usize,
    active_connections: usize,
    rounds: usize,
    duration: Duration,
    batch_rows: usize,
    max_latency_samples: usize,
    query_timeout: Duration,
    address: String,
    metrics_address: String,
    database: String,
    username: String,
    password: String,
    table: String,
    seed: u64,
    result_dir: PathBuf,
}

impl BaselineConfig {
    fn from_env() -> Result<Self> {
        let rows = env_usize("NEWERDB_OLTP_ROWS", DEFAULT_ROWS)?;
        let connections = env_usize("NEWERDB_OLTP_CONNECTIONS", DEFAULT_CONNECTIONS)?;
        let active_connections = env_usize(
            "NEWERDB_OLTP_ACTIVE_CONNECTIONS",
            DEFAULT_ACTIVE_CONNECTIONS,
        )?;
        let rounds = env_usize("NEWERDB_OLTP_ROUNDS", DEFAULT_ROUNDS)?;
        let duration_secs = env_u64("NEWERDB_OLTP_DURATION_SECS", DEFAULT_DURATION_SECS)?;
        let batch_rows = env_usize("NEWERDB_OLTP_BATCH_ROWS", DEFAULT_BATCH_ROWS)?;
        let max_latency_samples = env_usize(
            "NEWERDB_OLTP_MAX_LATENCY_SAMPLES",
            DEFAULT_MAX_LATENCY_SAMPLES,
        )?;
        let query_timeout_secs = env_u64(
            "NEWERDB_OLTP_QUERY_TIMEOUT_SECS",
            DEFAULT_QUERY_TIMEOUT_SECS,
        )?;
        let address = env_string("NEWERDB_OLTP_ADDR", "127.0.0.1:7432");
        let metrics_address = env_string("NEWERDB_OLTP_METRICS_ADDR", "127.0.0.1:7433");
        let database = env_string("NEWERDB_OLTP_DATABASE", "NEWERDB");
        let username = env_string("NEWERDB_OLTP_USER", "admin");
        let password = env::var("NEWERDB_OLTP_PASSWORD")
            .context("NEWERDB_OLTP_PASSWORD must be injected for the baseline")?;
        let table = env_string("NEWERDB_OLTP_TABLE", "__NEWERDB_OLTP_BASELINE");
        let seed = env_u64("NEWERDB_OLTP_SEED", 1)?;
        let result_dir = PathBuf::from(env_string(
            "NEWERDB_OLTP_RESULT_DIR",
            "target/oltp-baseline",
        ));

        if rows == 0 {
            bail!("NEWERDB_OLTP_ROWS must be greater than zero");
        }
        if connections == 0 || connections > DEFAULT_CONNECTIONS {
            bail!("NEWERDB_OLTP_CONNECTIONS must be between 1 and {DEFAULT_CONNECTIONS}");
        }
        if active_connections == 0 || active_connections > connections {
            bail!("NEWERDB_OLTP_ACTIVE_CONNECTIONS must be between 1 and NEWERDB_OLTP_CONNECTIONS");
        }
        if rounds == 0 || duration_secs == 0 || batch_rows == 0 || max_latency_samples == 0 {
            bail!("rounds, duration, batch rows, and latency samples must be greater than zero");
        }
        if query_timeout_secs == 0 {
            bail!("NEWERDB_OLTP_QUERY_TIMEOUT_SECS must be greater than zero");
        }
        validate_identifier(&table)?;

        Ok(Self {
            rows,
            connections,
            active_connections,
            rounds,
            duration: Duration::from_secs(duration_secs),
            batch_rows,
            max_latency_samples,
            query_timeout: Duration::from_secs(query_timeout_secs),
            address,
            metrics_address,
            database,
            username,
            password,
            table,
            seed,
            result_dir,
        })
    }

    fn report(&self) -> ConfigReport {
        ConfigReport {
            rows: self.rows,
            connections: self.connections,
            active_connections: self.active_connections,
            rounds: self.rounds,
            duration_secs: self.duration.as_secs(),
            batch_rows: self.batch_rows,
            max_latency_samples: self.max_latency_samples,
            query_timeout_secs: self.query_timeout.as_secs(),
            address: self.address.clone(),
            metrics_address: self.metrics_address.clone(),
            database: self.database.clone(),
            username: self.username.clone(),
            table: self.table.clone(),
            seed: self.seed,
            result_dir: self.result_dir.display().to_string(),
            password_injected: !self.password.is_empty(),
        }
    }
}

#[derive(Debug, Serialize)]
struct ConfigReport {
    rows: usize,
    connections: usize,
    active_connections: usize,
    rounds: usize,
    duration_secs: u64,
    batch_rows: usize,
    max_latency_samples: usize,
    query_timeout_secs: u64,
    address: String,
    metrics_address: String,
    database: String,
    username: String,
    table: String,
    seed: u64,
    result_dir: String,
    password_injected: bool,
}

#[derive(Debug, Clone, Default)]
struct MetricsSnapshot {
    raw: String,
    values: BTreeMap<String, f64>,
}

impl MetricsSnapshot {
    fn value(&self, name: &str) -> f64 {
        self.values.get(name).copied().unwrap_or(0.0)
    }

    fn delta(&self, before: &Self, name: &str) -> f64 {
        self.value(name) - before.value(name)
    }
}

#[derive(Debug, Serialize)]
struct MetricsDelta {
    queries_total: f64,
    query_errors_total: f64,
    commits_total: f64,
    query_duration_count: f64,
    query_duration_sum_seconds: f64,
    wal_batches_total: f64,
    wal_transactions_total: f64,
    group_commit_batches_total: f64,
    group_commit_max_transactions: f64,
    transactions_per_wal_batch: Option<f64>,
    object_operations_read_total: f64,
    object_operations_write_total: f64,
    object_operations_delete_total: f64,
    object_bytes_read_total: f64,
    object_bytes_write_total: f64,
    object_operations_per_commit: Option<f64>,
}

impl MetricsDelta {
    fn between(before: &MetricsSnapshot, after: &MetricsSnapshot) -> Self {
        let commits_total = after.delta(before, "newerdb_commits_total");
        let wal_batches_total = after.delta(before, "newerdb_wal_batches_total");
        let wal_transactions_total = after.delta(before, "newerdb_wal_transactions_total");
        let group_commit_batches_total = after.delta(before, "newerdb_group_commit_batches_total");
        let group_commit_max_transactions = after.value("newerdb_group_commit_max_transactions");
        let object_operations_read_total = after.delta(
            before,
            "newerdb_object_operations_total{operation=\"read\"}",
        );
        let object_operations_write_total = after.delta(
            before,
            "newerdb_object_operations_total{operation=\"write\"}",
        );
        let object_operations_delete_total = after.delta(
            before,
            "newerdb_object_operations_total{operation=\"delete\"}",
        );
        let object_operations_total = object_operations_read_total
            + object_operations_write_total
            + object_operations_delete_total;
        Self {
            queries_total: after.delta(before, "newerdb_queries_total"),
            query_errors_total: after.delta(before, "newerdb_query_errors_total"),
            commits_total,
            query_duration_count: after.delta(before, "newerdb_query_duration_seconds_count"),
            query_duration_sum_seconds: after.delta(before, "newerdb_query_duration_seconds_sum"),
            wal_batches_total,
            wal_transactions_total,
            group_commit_batches_total,
            group_commit_max_transactions,
            transactions_per_wal_batch: if wal_batches_total > 0.0 {
                Some(wal_transactions_total / wal_batches_total)
            } else {
                None
            },
            object_operations_read_total,
            object_operations_write_total,
            object_operations_delete_total,
            object_bytes_read_total: after
                .delta(before, "newerdb_object_bytes_total{direction=\"read\"}"),
            object_bytes_write_total: after
                .delta(before, "newerdb_object_bytes_total{direction=\"write\"}"),
            object_operations_per_commit: if commits_total > 0.0 {
                Some(object_operations_total / commits_total)
            } else {
                None
            },
        }
    }
}

#[derive(Debug, Serialize)]
struct RoundReport {
    round: usize,
    elapsed_ms: u128,
    operations: u64,
    read_operations: u64,
    update_operations: u64,
    errors: u64,
    unrecovered_errors: u64,
    conflict_retries: u64,
    protocol_errors: u64,
    sqlstate_errors: BTreeMap<String, u64>,
    rollback_sqlstate_errors: BTreeMap<String, u64>,
    tps: f64,
    latency_samples: usize,
    p50_us: u64,
    p95_us: u64,
    p99_us: u64,
    read_latency_samples: usize,
    read_p50_us: u64,
    read_p95_us: u64,
    read_p99_us: u64,
    update_latency_samples: usize,
    update_p50_us: u64,
    update_p95_us: u64,
    update_p99_us: u64,
    metrics: MetricsDelta,
    metrics_before_file: String,
    metrics_after_file: String,
}

#[derive(Debug, Serialize)]
struct BaselineReport {
    started_at_ms: u128,
    finished_at_ms: u128,
    preload_ms: u128,
    config: ConfigReport,
    rounds: Vec<RoundReport>,
}

#[derive(Debug, Default)]
struct WorkerStats {
    operations: u64,
    read_operations: u64,
    update_operations: u64,
    unrecovered_errors: u64,
    conflict_retries: u64,
    protocol_errors: u64,
    sqlstate_errors: BTreeMap<String, u64>,
    rollback_sqlstate_errors: BTreeMap<String, u64>,
    latencies_us: Vec<u64>,
    read_latencies_us: Vec<u64>,
    update_latencies_us: Vec<u64>,
    fatal_error: Option<String>,
}

#[derive(Debug)]
struct DeterministicRng(u64);

impl DeterministicRng {
    const fn new(seed: u64) -> Self {
        Self(seed)
    }

    fn next(&mut self) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        self.0
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
#[ignore = "requires a running newerdbd; invoke scripts/acceptance/oltp-baseline.sh --no-run"]
async fn oltp_baseline() -> Result<()> {
    let config = BaselineConfig::from_env()?;
    run_baseline(&config).await
}

async fn run_baseline(config: &BaselineConfig) -> Result<()> {
    tokio::fs::create_dir_all(&config.result_dir)
        .await
        .with_context(|| format!("create result directory {}", config.result_dir.display()))?;
    let started_at_ms = unix_time_ms();
    let mut connections = connect_connections(config).await?;
    let preload_started = Instant::now();
    prepare_dataset(
        connections[0]
            .as_mut()
            .context("first authenticated connection is missing")?,
        config,
    )
    .await?;
    let preload_ms = preload_started.elapsed().as_millis();

    let mut rounds = Vec::with_capacity(config.rounds);
    for round in 1..=config.rounds {
        let before = scrape_metrics(&config.metrics_address, config.query_timeout).await?;
        let execution = run_round(&mut connections, config, round, &before).await?;
        rounds.push(execution);
    }

    ping_connections(&mut connections, config.query_timeout).await?;
    let report = BaselineReport {
        started_at_ms,
        finished_at_ms: unix_time_ms(),
        preload_ms,
        config: config.report(),
        rounds,
    };
    write_report(config, &report).await?;
    println!(
        "OLTP baseline complete: JSON={} TSV={}",
        config.result_dir.join("oltp-baseline.json").display(),
        config.result_dir.join("oltp-baseline.tsv").display()
    );
    Ok(())
}

async fn connect_connections(config: &BaselineConfig) -> Result<Vec<Option<Connection>>> {
    let mut tasks = JoinSet::new();
    for slot in 0..config.connections {
        let address = config.address.clone();
        let database = config.database.clone();
        let username = config.username.clone();
        let password = config.password.clone();
        let query_timeout = config.query_timeout;
        tasks.spawn(async move {
            let stream = timeout(query_timeout, TcpStream::connect(&address))
                .await
                .context("connect timeout")?
                .with_context(|| format!("connect to {address}"))?;
            let mut connection = ClientConnection::new(stream);
            timeout(
                query_timeout,
                connection.handshake("newerdb-oltp-baseline", database, username, Some(&password)),
            )
            .await
            .context("handshake timeout")?
            .context("authenticated handshake failed")?;
            Ok::<_, anyhow::Error>((slot, connection))
        });
    }

    let mut connections = Vec::with_capacity(config.connections);
    while let Some(result) = tasks.join_next().await {
        let (slot, connection) = result.context("connection task panicked")??;
        connections.push((slot, connection));
    }
    connections.sort_by_key(|(slot, _)| *slot);
    if connections.len() != config.connections {
        bail!(
            "authenticated {} connections, expected {}",
            connections.len(),
            config.connections
        );
    }
    Ok(connections
        .into_iter()
        .map(|(_, connection)| Some(connection))
        .collect())
}

async fn prepare_dataset(connection: &mut Connection, config: &BaselineConfig) -> Result<()> {
    query_ok(
        connection,
        format!(
            "CREATE TABLE IF NOT EXISTS {} (id BIGINT PRIMARY KEY, account_id BIGINT NOT NULL, balance BIGINT NOT NULL, note TEXT NOT NULL)",
            config.table
        ),
        config.query_timeout,
        "create benchmark table",
    )
    .await?;
    query_ok(
        connection,
        format!("DELETE FROM {}", config.table),
        config.query_timeout,
        "clear benchmark table",
    )
    .await?;

    let mut start = 0_usize;
    while start < config.rows {
        let count = (config.rows - start).min(config.batch_rows);
        let end = start + count;
        let sql = insert_batch_sql(&config.table, start, count)?;
        query_ok(
            connection,
            sql,
            config.query_timeout,
            "preload benchmark rows",
        )
        .await
        .with_context(|| format!("preload benchmark rows [{start},{end})"))?;
        start = end;
        if start.is_multiple_of(PRELOAD_PROGRESS_ROWS) {
            println!("preload progress rows={start}/{}", config.rows);
        }
    }

    let messages = query_messages(
        connection,
        format!("SELECT COUNT(*) FROM {}", config.table),
        config.query_timeout,
        "verify benchmark row count",
    )
    .await?;
    if let Some(error) = error_message(&messages) {
        bail!("verify benchmark row count returned {error}");
    }
    let actual = first_bigint(&messages).context("COUNT(*) returned no BIGINT")?;
    if actual != u64::try_from(config.rows).context("row count does not fit in u64")? {
        bail!("preload inserted {actual} rows, expected {}", config.rows);
    }
    Ok(())
}

fn insert_batch_sql(table: &str, start: usize, count: usize) -> Result<String> {
    let mut sql = format!("INSERT INTO {table} (id, account_id, balance, note) VALUES ");
    for offset in 0..count {
        if offset > 0 {
            sql.push_str(", ");
        }
        let id = u64::try_from(start + offset)
            .context("benchmark row id does not fit in u64")?
            .saturating_add(1);
        write!(
            sql,
            "({}, {}, {}, 'note-{}')",
            id,
            id % 1_000,
            1_000 + id % 100,
            id
        )
        .expect("writing an in-memory SQL string cannot fail");
    }
    Ok(sql)
}

#[allow(clippy::too_many_lines)]
async fn run_round(
    connections: &mut [Option<Connection>],
    config: &BaselineConfig,
    round: usize,
    before: &MetricsSnapshot,
) -> Result<RoundReport> {
    let started = Instant::now();
    let deadline = started + config.duration;
    let mut tasks = JoinSet::new();
    for (slot, connection_slot) in connections
        .iter_mut()
        .enumerate()
        .take(config.active_connections)
    {
        let connection = connection_slot
            .take()
            .with_context(|| format!("active connection slot {slot} is missing"))?;
        let worker_config = config.clone();
        tasks.spawn(async move {
            let (connection, stats) =
                run_worker(connection, slot, round, deadline, &worker_config).await;
            (slot, connection, stats)
        });
    }

    let mut combined = WorkerStats::default();
    while let Some(result) = tasks.join_next().await {
        let (slot, connection, stats) = result.context("OLTP worker task panicked")?;
        connections[slot] = Some(connection);
        combined.operations += stats.operations;
        combined.read_operations += stats.read_operations;
        combined.update_operations += stats.update_operations;
        combined.unrecovered_errors += stats.unrecovered_errors;
        combined.conflict_retries += stats.conflict_retries;
        combined.protocol_errors += stats.protocol_errors;
        merge_sqlstate_counts(&mut combined.sqlstate_errors, &stats.sqlstate_errors);
        merge_sqlstate_counts(
            &mut combined.rollback_sqlstate_errors,
            &stats.rollback_sqlstate_errors,
        );
        combined.latencies_us.extend(stats.latencies_us);
        combined.read_latencies_us.extend(stats.read_latencies_us);
        combined
            .update_latencies_us
            .extend(stats.update_latencies_us);
        if let Some(error) = stats.fatal_error {
            combined.fatal_error = Some(error);
        }
    }
    if let Some(error) = combined.fatal_error {
        bail!(
            "OLTP worker lost a protocol connection after {} protocol errors: {error}",
            combined.protocol_errors
        );
    }

    let elapsed = started.elapsed();
    let operations_f64 = combined
        .operations
        .to_string()
        .parse::<f64>()
        .unwrap_or(f64::MAX);
    let after = scrape_metrics(&config.metrics_address, config.query_timeout).await?;
    let metrics_before_file = config
        .result_dir
        .join(format!("metrics-round-{round}-before.prom"));
    let metrics_after_file = config
        .result_dir
        .join(format!("metrics-round-{round}-after.prom"));
    tokio::fs::write(&metrics_before_file, &before.raw)
        .await
        .with_context(|| format!("write {}", metrics_before_file.display()))?;
    tokio::fs::write(&metrics_after_file, &after.raw)
        .await
        .with_context(|| format!("write {}", metrics_after_file.display()))?;

    combined.latencies_us.sort_unstable();
    combined.read_latencies_us.sort_unstable();
    combined.update_latencies_us.sort_unstable();
    let elapsed_secs = elapsed.as_secs_f64();
    Ok(RoundReport {
        round,
        elapsed_ms: elapsed.as_millis(),
        operations: combined.operations,
        read_operations: combined.read_operations,
        update_operations: combined.update_operations,
        errors: combined.unrecovered_errors,
        unrecovered_errors: combined.unrecovered_errors,
        conflict_retries: combined.conflict_retries,
        protocol_errors: combined.protocol_errors,
        sqlstate_errors: combined.sqlstate_errors,
        rollback_sqlstate_errors: combined.rollback_sqlstate_errors,
        tps: operations_f64 / elapsed_secs.max(f64::EPSILON),
        latency_samples: combined.latencies_us.len(),
        p50_us: percentile(&combined.latencies_us, 1, 2),
        p95_us: percentile(&combined.latencies_us, 95, 100),
        p99_us: percentile(&combined.latencies_us, 99, 100),
        read_latency_samples: combined.read_latencies_us.len(),
        read_p50_us: percentile(&combined.read_latencies_us, 1, 2),
        read_p95_us: percentile(&combined.read_latencies_us, 95, 100),
        read_p99_us: percentile(&combined.read_latencies_us, 99, 100),
        update_latency_samples: combined.update_latencies_us.len(),
        update_p50_us: percentile(&combined.update_latencies_us, 1, 2),
        update_p95_us: percentile(&combined.update_latencies_us, 95, 100),
        update_p99_us: percentile(&combined.update_latencies_us, 99, 100),
        metrics: MetricsDelta::between(before, &after),
        metrics_before_file: metrics_before_file.display().to_string(),
        metrics_after_file: metrics_after_file.display().to_string(),
    })
}

#[allow(clippy::too_many_lines)]
async fn run_worker(
    mut connection: Connection,
    slot: usize,
    round: usize,
    deadline: Instant,
    config: &BaselineConfig,
) -> (Connection, WorkerStats) {
    let mut stats = WorkerStats::default();
    let seed = config
        .seed
        .wrapping_add((round as u64) << 32)
        .wrapping_add(slot as u64);
    let mut rng = DeterministicRng::new(seed);
    let rows = u64::try_from(config.rows).unwrap_or(u64::MAX);
    let worker_sample_limit = config
        .max_latency_samples
        .div_ceil(config.active_connections);

    while Instant::now() < deadline {
        let draw = rng.next();
        let id = draw % rows + 1;
        let is_update = draw & 1 == 1;
        let sql = if is_update {
            stats.update_operations += 1;
            format!(
                "BEGIN; UPDATE {} SET balance = balance + 1 WHERE id = {}; COMMIT",
                config.table, id
            )
        } else {
            stats.read_operations += 1;
            format!(
                "SELECT id, account_id, balance FROM {} WHERE id = {}",
                config.table, id
            )
        };

        let operation_started = Instant::now();
        let mut conflict_retries = 0_u64;
        loop {
            match query_messages(
                &mut connection,
                sql.clone(),
                config.query_timeout,
                "run OLTP operation",
            )
            .await
            {
                Ok(messages) => {
                    let error_counts = sqlstate_counts(&messages);
                    if error_counts.is_empty() {
                        break;
                    }
                    merge_sqlstate_counts(&mut stats.sqlstate_errors, &error_counts);

                    let can_retry =
                        is_retryable_conflict(&error_counts, is_update, conflict_retries);
                    if is_update {
                        match query_messages(
                            &mut connection,
                            "ROLLBACK".to_owned(),
                            config.query_timeout,
                            "rollback after OLTP update error",
                        )
                        .await
                        {
                            Ok(rollback_messages) => {
                                let rollback_errors = sqlstate_counts(&rollback_messages);
                                merge_sqlstate_counts(
                                    &mut stats.rollback_sqlstate_errors,
                                    &rollback_errors,
                                );
                                if !rollback_errors.is_empty()
                                    && !is_expected_conflict_rollback(&rollback_errors, can_retry)
                                {
                                    stats.unrecovered_errors += 1;
                                    break;
                                }
                            }
                            Err(error) => {
                                stats.unrecovered_errors += 1;
                                stats.protocol_errors += 1;
                                stats.fatal_error = Some(error.to_string());
                                break;
                            }
                        }
                    }

                    if can_retry {
                        conflict_retries += 1;
                        stats.conflict_retries += 1;
                        continue;
                    }
                    stats.unrecovered_errors += 1;
                    break;
                }
                Err(error) => {
                    stats.unrecovered_errors += 1;
                    stats.protocol_errors += 1;
                    stats.fatal_error = Some(error.to_string());
                    break;
                }
            }
        }
        stats.operations += 1;
        if stats.latencies_us.len() < worker_sample_limit {
            let latency =
                u64::try_from(operation_started.elapsed().as_micros()).unwrap_or(u64::MAX);
            stats.latencies_us.push(latency);
            if is_update {
                stats.update_latencies_us.push(latency);
            } else {
                stats.read_latencies_us.push(latency);
            }
        }
        if stats.fatal_error.is_some() {
            break;
        }
    }
    (connection, stats)
}

async fn ping_connections(
    connections: &mut [Option<Connection>],
    query_timeout: Duration,
) -> Result<()> {
    for (slot, connection) in connections.iter_mut().enumerate() {
        timeout(
            query_timeout,
            connection
                .as_mut()
                .with_context(|| format!("connection slot {slot} is missing"))?
                .ping(),
        )
        .await
        .with_context(|| format!("ping connection slot {slot} timed out"))?
        .with_context(|| format!("ping connection slot {slot} failed"))?;
    }
    Ok(())
}

async fn query_ok(
    connection: &mut Connection,
    sql: String,
    query_timeout: Duration,
    operation: &str,
) -> Result<()> {
    let messages = query_messages(connection, sql, query_timeout, operation).await?;
    if let Some(error) = error_message(&messages) {
        bail!("{operation} returned {error}");
    }
    Ok(())
}

async fn query_messages(
    connection: &mut Connection,
    sql: String,
    query_timeout: Duration,
    operation: &str,
) -> Result<Vec<Message>> {
    timeout(query_timeout, connection.query(sql))
        .await
        .with_context(|| format!("{operation} timed out"))?
        .with_context(|| format!("{operation} protocol request failed"))
}

fn sqlstate_counts(messages: &[Message]) -> BTreeMap<String, u64> {
    let mut counts = BTreeMap::new();
    for message in messages {
        if let Message::Error(error) = message {
            *counts.entry(error.sqlstate.clone()).or_insert(0) += 1;
        }
    }
    counts
}

fn merge_sqlstate_counts(target: &mut BTreeMap<String, u64>, source: &BTreeMap<String, u64>) {
    for (sqlstate, count) in source {
        *target.entry(sqlstate.clone()).or_insert(0) += count;
    }
}

fn is_retryable_conflict(
    error_counts: &BTreeMap<String, u64>,
    is_update: bool,
    conflict_retries: u64,
) -> bool {
    is_update
        && conflict_retries < MAX_CONFLICT_RETRIES
        && error_counts.len() == 1
        && error_counts.contains_key("40001")
}

fn is_expected_conflict_rollback(error_counts: &BTreeMap<String, u64>, can_retry: bool) -> bool {
    // A failed COMMIT consumes the session transaction; ROLLBACK then reports
    // no active transaction even though it has completed the required cleanup.
    can_retry && error_counts.len() == 1 && error_counts.contains_key("25P01")
}

fn error_message(messages: &[Message]) -> Option<String> {
    messages.iter().find_map(|message| {
        let Message::Error(error) = message else {
            return None;
        };
        Some(format!("SQLSTATE {}: {}", error.sqlstate, error.message))
    })
}

fn first_bigint(messages: &[Message]) -> Option<u64> {
    messages.iter().find_map(|message| {
        let Message::DataBatch { rows } = message else {
            return None;
        };
        rows.iter().find_map(|row| match row.first() {
            Some(Value::BigInt(value)) => u64::try_from(*value).ok(),
            _ => None,
        })
    })
}

#[cfg(test)]
mod unit_tests {
    use super::*;
    use newerdb_protocol::ErrorResponse;

    fn error(sqlstate: &str) -> Message {
        Message::Error(ErrorResponse {
            sqlstate: sqlstate.to_owned(),
            severity: "ERROR".to_owned(),
            message: "test error".to_owned(),
            position: None,
            retryable: false,
        })
    }

    #[test]
    fn sqlstate_errors_are_counted_and_conflict_retry_is_bounded() {
        let messages = vec![error("40001"), error("40001"), error("23505")];
        let counts = sqlstate_counts(&messages);

        assert_eq!(counts.get("40001"), Some(&2));
        assert_eq!(counts.get("23505"), Some(&1));
        assert!(!is_retryable_conflict(&counts, true, 0));

        let conflict = sqlstate_counts(&[error("40001")]);
        assert!(is_retryable_conflict(&conflict, true, 0));
        assert!(is_retryable_conflict(
            &conflict,
            true,
            MAX_CONFLICT_RETRIES - 1
        ));
        assert!(!is_retryable_conflict(
            &conflict,
            true,
            MAX_CONFLICT_RETRIES
        ));
        assert!(!is_retryable_conflict(&conflict, false, 0));

        let rollback_no_transaction = sqlstate_counts(&[error("25P01")]);
        assert!(is_expected_conflict_rollback(
            &rollback_no_transaction,
            true
        ));
        assert!(!is_expected_conflict_rollback(
            &rollback_no_transaction,
            false
        ));
    }
}

async fn scrape_metrics(address: &str, query_timeout: Duration) -> Result<MetricsSnapshot> {
    let mut stream = timeout(query_timeout, TcpStream::connect(address))
        .await
        .context("metrics connection timed out")?
        .with_context(|| format!("connect to metrics endpoint {address}"))?;
    stream
        .write_all(b"GET /metrics HTTP/1.1\r\nHost: newerdb\r\nConnection: close\r\n\r\n")
        .await
        .context("write metrics request")?;
    stream.shutdown().await.context("close metrics request")?;
    let mut response = Vec::new();
    timeout(query_timeout, stream.read_to_end(&mut response))
        .await
        .context("read metrics response timed out")?
        .context("read metrics response")?;
    let response = String::from_utf8(response).context("metrics response was not UTF-8")?;
    if !response.starts_with("HTTP/1.1 200") {
        bail!("metrics endpoint returned an unexpected status");
    }
    let body = response
        .split_once("\r\n\r\n")
        .map_or(response.as_str(), |(_, body)| body);
    let mut values = BTreeMap::new();
    for line in body.lines() {
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let mut fields = line.split_whitespace();
        let Some(metric) = fields.next() else {
            continue;
        };
        let Some(value) = fields.next() else {
            continue;
        };
        if let Ok(value) = value.parse::<f64>() {
            values.insert(metric.to_owned(), value);
        }
    }
    Ok(MetricsSnapshot {
        raw: body.to_owned(),
        values,
    })
}

async fn write_report(config: &BaselineConfig, report: &BaselineReport) -> Result<()> {
    let json = serde_json::to_vec_pretty(report).context("serialize OLTP JSON report")?;
    tokio::fs::write(config.result_dir.join("oltp-baseline.json"), json)
        .await
        .context("write OLTP JSON report")?;

    let mut tsv = String::from(
        "round\telapsed_ms\toperations\tread_operations\tupdate_operations\terrors\ttps\tlatency_samples\tp50_us\tp95_us\tp99_us\tread_latency_samples\tread_p50_us\tread_p95_us\tread_p99_us\tupdate_latency_samples\tupdate_p50_us\tupdate_p95_us\tupdate_p99_us\tqueries_total_delta\tquery_errors_total_delta\tcommits_total_delta\tquery_duration_count_delta\tquery_duration_sum_seconds_delta\twal_batches_delta\twal_transactions_delta\tgroup_commit_batches_delta\tgroup_commit_max_transactions\ttransactions_per_wal_batch\tobject_operations_read_delta\tobject_operations_write_delta\tobject_operations_delete_delta\tobject_bytes_read_delta\tobject_bytes_write_delta\tobject_operations_per_commit\tconflict_retries\tunrecovered_errors\tprotocol_errors\tsqlstate_errors\trollback_sqlstate_errors\n",
    );
    for round in &report.rounds {
        let object_operations_per_commit = round
            .metrics
            .object_operations_per_commit
            .map_or_else(|| "null".to_owned(), |value| format!("{value:.6}"));
        let transactions_per_wal_batch = round
            .metrics
            .transactions_per_wal_batch
            .map_or_else(|| "null".to_owned(), |value| format!("{value:.6}"));
        let fields = vec![
            round.round.to_string(),
            round.elapsed_ms.to_string(),
            round.operations.to_string(),
            round.read_operations.to_string(),
            round.update_operations.to_string(),
            round.errors.to_string(),
            format!("{:.3}", round.tps),
            round.latency_samples.to_string(),
            round.p50_us.to_string(),
            round.p95_us.to_string(),
            round.p99_us.to_string(),
            round.read_latency_samples.to_string(),
            round.read_p50_us.to_string(),
            round.read_p95_us.to_string(),
            round.read_p99_us.to_string(),
            round.update_latency_samples.to_string(),
            round.update_p50_us.to_string(),
            round.update_p95_us.to_string(),
            round.update_p99_us.to_string(),
            format!("{:.0}", round.metrics.queries_total),
            format!("{:.0}", round.metrics.query_errors_total),
            format!("{:.0}", round.metrics.commits_total),
            format!("{:.0}", round.metrics.query_duration_count),
            format!("{:.6}", round.metrics.query_duration_sum_seconds),
            format!("{:.0}", round.metrics.wal_batches_total),
            format!("{:.0}", round.metrics.wal_transactions_total),
            format!("{:.0}", round.metrics.group_commit_batches_total),
            format!("{:.0}", round.metrics.group_commit_max_transactions),
            transactions_per_wal_batch,
            format!("{:.0}", round.metrics.object_operations_read_total),
            format!("{:.0}", round.metrics.object_operations_write_total),
            format!("{:.0}", round.metrics.object_operations_delete_total),
            format!("{:.0}", round.metrics.object_bytes_read_total),
            format!("{:.0}", round.metrics.object_bytes_write_total),
            object_operations_per_commit,
            round.conflict_retries.to_string(),
            round.unrecovered_errors.to_string(),
            round.protocol_errors.to_string(),
            serde_json::to_string(&round.sqlstate_errors)
                .expect("serializing SQLSTATE counts cannot fail"),
            serde_json::to_string(&round.rollback_sqlstate_errors)
                .expect("serializing rollback SQLSTATE counts cannot fail"),
        ];
        writeln!(tsv, "{}", fields.join("\t"))
            .expect("writing an in-memory TSV report cannot fail");
    }
    tokio::fs::write(config.result_dir.join("oltp-baseline.tsv"), tsv)
        .await
        .context("write OLTP TSV report")?;
    Ok(())
}

fn percentile(sorted_samples: &[u64], numerator: usize, denominator: usize) -> u64 {
    if sorted_samples.is_empty() {
        return 0;
    }
    let last = sorted_samples.len() - 1;
    let index = last
        .saturating_mul(numerator)
        .saturating_add(denominator / 2)
        / denominator;
    sorted_samples[index]
}

fn env_string(name: &str, default: &str) -> String {
    env::var(name).unwrap_or_else(|_| default.to_owned())
}

fn env_usize(name: &str, default: usize) -> Result<usize> {
    env_string(name, &default.to_string())
        .parse()
        .with_context(|| format!("{name} must be a positive integer"))
}

fn env_u64(name: &str, default: u64) -> Result<u64> {
    env_string(name, &default.to_string())
        .parse()
        .with_context(|| format!("{name} must be a positive integer"))
}

fn validate_identifier(identifier: &str) -> Result<()> {
    let mut bytes = identifier.bytes();
    let Some(first) = bytes.next() else {
        bail!("NEWERDB_OLTP_TABLE must be an unquoted SQL identifier");
    };
    if !(first.is_ascii_alphabetic() || first == b'_')
        || !bytes.all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
    {
        bail!("NEWERDB_OLTP_TABLE must be an unquoted SQL identifier");
    }
    Ok(())
}

fn unix_time_ms() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
}

#[test]
fn metrics_delta_preserves_labeled_object_counters() {
    let before = MetricsSnapshot {
        values: BTreeMap::from([
            ("newerdb_commits_total".to_owned(), 4.0),
            ("newerdb_wal_batches_total".to_owned(), 10.0),
            ("newerdb_wal_transactions_total".to_owned(), 20.0),
            ("newerdb_group_commit_batches_total".to_owned(), 3.0),
            ("newerdb_group_commit_max_transactions".to_owned(), 4.0),
            (
                "newerdb_object_operations_total{operation=\"read\"}".to_owned(),
                10.0,
            ),
            (
                "newerdb_object_operations_total{operation=\"write\"}".to_owned(),
                20.0,
            ),
            (
                "newerdb_object_operations_total{operation=\"delete\"}".to_owned(),
                30.0,
            ),
            (
                "newerdb_object_bytes_total{direction=\"read\"}".to_owned(),
                100.0,
            ),
            (
                "newerdb_object_bytes_total{direction=\"write\"}".to_owned(),
                200.0,
            ),
        ]),
        ..MetricsSnapshot::default()
    };
    let after = MetricsSnapshot {
        values: BTreeMap::from([
            ("newerdb_commits_total".to_owned(), 6.0),
            ("newerdb_wal_batches_total".to_owned(), 12.0),
            ("newerdb_wal_transactions_total".to_owned(), 26.0),
            ("newerdb_group_commit_batches_total".to_owned(), 4.0),
            ("newerdb_group_commit_max_transactions".to_owned(), 8.0),
            (
                "newerdb_object_operations_total{operation=\"read\"}".to_owned(),
                13.0,
            ),
            (
                "newerdb_object_operations_total{operation=\"write\"}".to_owned(),
                25.0,
            ),
            (
                "newerdb_object_operations_total{operation=\"delete\"}".to_owned(),
                32.0,
            ),
            (
                "newerdb_object_bytes_total{direction=\"read\"}".to_owned(),
                140.0,
            ),
            (
                "newerdb_object_bytes_total{direction=\"write\"}".to_owned(),
                240.0,
            ),
        ]),
        ..MetricsSnapshot::default()
    };

    let delta = MetricsDelta::between(&before, &after);
    let assert_float_eq = |actual: f64, expected: f64| {
        assert!((actual - expected).abs() < f64::EPSILON);
    };
    assert_float_eq(delta.object_operations_read_total, 3.0);
    assert_float_eq(delta.object_operations_write_total, 5.0);
    assert_float_eq(delta.object_operations_delete_total, 2.0);
    assert_float_eq(delta.object_bytes_read_total, 40.0);
    assert_float_eq(delta.object_bytes_write_total, 40.0);
    assert_float_eq(delta.commits_total, 2.0);
    assert_float_eq(delta.wal_batches_total, 2.0);
    assert_float_eq(delta.wal_transactions_total, 6.0);
    assert_float_eq(delta.group_commit_batches_total, 1.0);
    assert_float_eq(delta.group_commit_max_transactions, 8.0);
    assert_float_eq(
        delta
            .transactions_per_wal_batch
            .expect("positive WAL batch delta yields a ratio"),
        3.0,
    );
    assert_float_eq(
        delta
            .object_operations_per_commit
            .expect("positive commit delta yields a ratio"),
        5.0,
    );

    let missing = MetricsDelta::between(&MetricsSnapshot::default(), &MetricsSnapshot::default());
    assert_float_eq(missing.object_operations_read_total, 0.0);
    assert_float_eq(missing.object_bytes_write_total, 0.0);
    assert_float_eq(missing.wal_batches_total, 0.0);
    assert_float_eq(missing.wal_transactions_total, 0.0);
    assert_float_eq(missing.group_commit_batches_total, 0.0);
    assert_float_eq(missing.group_commit_max_transactions, 0.0);
    assert!(missing.transactions_per_wal_batch.is_none());
    assert!(missing.object_operations_per_commit.is_none());
}

#[test]
fn metrics_delta_reports_null_wal_ratio_when_batch_delta_is_zero() {
    let before = MetricsSnapshot {
        values: BTreeMap::from([
            ("newerdb_wal_batches_total".to_owned(), 4.0),
            ("newerdb_wal_transactions_total".to_owned(), 8.0),
        ]),
        ..MetricsSnapshot::default()
    };
    let after = MetricsSnapshot {
        values: BTreeMap::from([
            ("newerdb_wal_batches_total".to_owned(), 4.0),
            ("newerdb_wal_transactions_total".to_owned(), 10.0),
        ]),
        ..MetricsSnapshot::default()
    };

    let delta = MetricsDelta::between(&before, &after);
    let assert_float_eq = |actual: f64, expected: f64| {
        assert!((actual - expected).abs() < f64::EPSILON);
    };
    assert_float_eq(delta.wal_batches_total, 0.0);
    assert_float_eq(delta.wal_transactions_total, 2.0);
    assert!(delta.transactions_per_wal_batch.is_none());
}

#[allow(clippy::too_many_lines)]
#[tokio::test]
async fn metrics_delta_is_written_to_json_and_tsv() -> Result<()> {
    let result_dir = env::temp_dir().join(format!(
        "newerdb-oltp-report-{}-{}",
        std::process::id(),
        unix_time_ms()
    ));
    tokio::fs::create_dir_all(&result_dir)
        .await
        .context("create temporary OLTP report directory")?;

    let config = BaselineConfig {
        rows: 1,
        connections: 1,
        active_connections: 1,
        rounds: 1,
        duration: Duration::from_secs(1),
        batch_rows: 1,
        max_latency_samples: 1,
        query_timeout: Duration::from_secs(1),
        address: "127.0.0.1:7432".to_owned(),
        metrics_address: "127.0.0.1:7433".to_owned(),
        database: "NEWERDB".to_owned(),
        username: "admin".to_owned(),
        password: "not persisted".to_owned(),
        table: "__TEST".to_owned(),
        seed: 1,
        result_dir: result_dir.clone(),
    };
    let report = BaselineReport {
        started_at_ms: 1,
        finished_at_ms: 2,
        preload_ms: 3,
        config: config.report(),
        rounds: vec![RoundReport {
            round: 1,
            elapsed_ms: 4,
            operations: 5,
            read_operations: 3,
            update_operations: 2,
            errors: 0,
            unrecovered_errors: 0,
            conflict_retries: 2,
            protocol_errors: 0,
            sqlstate_errors: BTreeMap::from([("40001".to_owned(), 2)]),
            rollback_sqlstate_errors: BTreeMap::from([("25P01".to_owned(), 2)]),
            tps: 1.25,
            latency_samples: 5,
            p50_us: 10,
            p95_us: 20,
            p99_us: 30,
            read_latency_samples: 3,
            read_p50_us: 8,
            read_p95_us: 12,
            read_p99_us: 12,
            update_latency_samples: 2,
            update_p50_us: 20,
            update_p95_us: 30,
            update_p99_us: 30,
            metrics: MetricsDelta {
                queries_total: 5.0,
                query_errors_total: 0.0,
                commits_total: 2.0,
                query_duration_count: 5.0,
                query_duration_sum_seconds: 0.125,
                wal_batches_total: 2.0,
                wal_transactions_total: 6.0,
                group_commit_batches_total: 1.0,
                group_commit_max_transactions: 4.0,
                transactions_per_wal_batch: Some(3.0),
                object_operations_read_total: 3.0,
                object_operations_write_total: 2.0,
                object_operations_delete_total: 0.0,
                object_bytes_read_total: 30.0,
                object_bytes_write_total: 20.0,
                object_operations_per_commit: Some(2.5),
            },
            metrics_before_file: "before.prom".to_owned(),
            metrics_after_file: "after.prom".to_owned(),
        }],
    };

    write_report(&config, &report).await?;

    let json: serde_json::Value =
        serde_json::from_slice(&tokio::fs::read(result_dir.join("oltp-baseline.json")).await?)
            .context("parse generated OLTP JSON report")?;
    let metrics = &json["rounds"][0]["metrics"];
    assert_eq!(metrics["wal_batches_total"].as_f64(), Some(2.0));
    assert_eq!(metrics["wal_transactions_total"].as_f64(), Some(6.0));
    assert_eq!(metrics["group_commit_batches_total"].as_f64(), Some(1.0));
    assert_eq!(metrics["group_commit_max_transactions"].as_f64(), Some(4.0));
    assert_eq!(metrics["transactions_per_wal_batch"].as_f64(), Some(3.0));
    assert_eq!(json["rounds"][0]["conflict_retries"].as_u64(), Some(2));
    assert_eq!(json["rounds"][0]["unrecovered_errors"].as_u64(), Some(0));
    assert_eq!(json["rounds"][0]["protocol_errors"].as_u64(), Some(0));
    assert_eq!(json["rounds"][0]["read_p95_us"].as_u64(), Some(12));
    assert_eq!(json["rounds"][0]["update_p95_us"].as_u64(), Some(30));
    assert_eq!(
        json["rounds"][0]["sqlstate_errors"]["40001"].as_u64(),
        Some(2)
    );
    assert_eq!(
        json["rounds"][0]["rollback_sqlstate_errors"]["25P01"].as_u64(),
        Some(2)
    );

    let tsv = tokio::fs::read_to_string(result_dir.join("oltp-baseline.tsv")).await?;
    let mut lines = tsv.lines();
    let header = lines.next().context("TSV header is missing")?;
    let row = lines.next().context("TSV data row is missing")?;
    let header = header.split('\t').collect::<Vec<_>>();
    let row = row.split('\t').collect::<Vec<_>>();
    for (column, expected) in [
        ("wal_batches_delta", "2"),
        ("wal_transactions_delta", "6"),
        ("group_commit_batches_delta", "1"),
        ("group_commit_max_transactions", "4"),
        ("transactions_per_wal_batch", "3.000000"),
        ("conflict_retries", "2"),
        ("unrecovered_errors", "0"),
        ("protocol_errors", "0"),
        ("sqlstate_errors", "{\"40001\":2}"),
        ("rollback_sqlstate_errors", "{\"25P01\":2}"),
    ] {
        let index = header
            .iter()
            .position(|candidate| *candidate == column)
            .with_context(|| format!("TSV column {column} is missing"))?;
        assert_eq!(row.get(index).copied(), Some(expected), "TSV {column}");
    }

    tokio::fs::remove_dir_all(&result_dir)
        .await
        .context("remove temporary OLTP report directory")?;
    Ok(())
}
