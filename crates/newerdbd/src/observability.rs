use std::{
    fmt::Write as _,
    sync::{
        Arc, RwLock,
        atomic::{AtomicU8, AtomicU64, Ordering},
    },
};

use anyhow::{Context, Result};
use newerdb_engine::CommitMetrics;
use newerdb_storage::StorageMetrics;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
};
use tracing::warn;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum HealthState {
    Alive = 0,
    Recovering = 1,
    LeaseHolder = 2,
    Ready = 3,
    Fenced = 4,
}

#[derive(Debug)]
pub struct Observability {
    health: AtomicU8,
    pub connections_total: AtomicU64,
    pub active_connections: AtomicU64,
    pub queries_total: AtomicU64,
    pub query_errors_total: AtomicU64,
    pub commits_total: AtomicU64,
    pub fenced_total: AtomicU64,
    checkpoint_in_progress: AtomicU8,
    checkpoint_success_total: AtomicU64,
    checkpoint_failure_total: AtomicU64,
    checkpoint_duration_us_total: AtomicU64,
    checkpoint_last_duration_us: AtomicU64,
    query_duration_buckets: [AtomicU64; 8],
    query_duration_us_total: AtomicU64,
    storage_metrics: RwLock<Option<StorageMetrics>>,
    commit_metrics: RwLock<Option<CommitMetrics>>,
}

impl Observability {
    #[must_use]
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            health: AtomicU8::new(HealthState::Alive as u8),
            connections_total: AtomicU64::new(0),
            active_connections: AtomicU64::new(0),
            queries_total: AtomicU64::new(0),
            query_errors_total: AtomicU64::new(0),
            commits_total: AtomicU64::new(0),
            fenced_total: AtomicU64::new(0),
            checkpoint_in_progress: AtomicU8::new(0),
            checkpoint_success_total: AtomicU64::new(0),
            checkpoint_failure_total: AtomicU64::new(0),
            checkpoint_duration_us_total: AtomicU64::new(0),
            checkpoint_last_duration_us: AtomicU64::new(0),
            query_duration_buckets: std::array::from_fn(|_| AtomicU64::new(0)),
            query_duration_us_total: AtomicU64::new(0),
            storage_metrics: RwLock::new(None),
            commit_metrics: RwLock::new(None),
        })
    }

    pub fn attach_storage_metrics(&self, metrics: StorageMetrics) {
        *self
            .storage_metrics
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(metrics);
    }

    pub fn attach_commit_metrics(&self, metrics: CommitMetrics) {
        *self
            .commit_metrics
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(metrics);
    }

    pub fn set_health(&self, state: HealthState) {
        if state == HealthState::Fenced {
            self.fenced_total.fetch_add(1, Ordering::Relaxed);
        }
        self.health.store(state as u8, Ordering::Release);
    }

    #[must_use]
    pub fn health(&self) -> HealthState {
        match self.health.load(Ordering::Acquire) {
            0 => HealthState::Alive,
            1 => HealthState::Recovering,
            2 => HealthState::LeaseHolder,
            3 => HealthState::Ready,
            _ => HealthState::Fenced,
        }
    }

    pub fn record_query_duration(&self, duration: std::time::Duration) {
        let micros = u64::try_from(duration.as_micros()).unwrap_or(u64::MAX);
        self.query_duration_us_total
            .fetch_add(micros, Ordering::Relaxed);
        let limits = [
            1_000_u64, 5_000, 10_000, 50_000, 100_000, 500_000, 1_000_000,
        ];
        for (index, limit) in limits.into_iter().enumerate() {
            if micros <= limit {
                self.query_duration_buckets[index].fetch_add(1, Ordering::Relaxed);
            }
        }
        self.query_duration_buckets[7].fetch_add(1, Ordering::Relaxed);
    }

    pub fn start_checkpoint(&self) {
        self.checkpoint_in_progress.store(1, Ordering::Release);
    }

    pub fn finish_checkpoint(&self, duration: std::time::Duration, success: bool) {
        let micros = u64::try_from(duration.as_micros()).unwrap_or(u64::MAX);
        self.checkpoint_last_duration_us
            .store(micros, Ordering::Relaxed);
        self.checkpoint_duration_us_total
            .fetch_add(micros, Ordering::Relaxed);
        if success {
            self.checkpoint_success_total
                .fetch_add(1, Ordering::Relaxed);
        } else {
            self.checkpoint_failure_total
                .fetch_add(1, Ordering::Relaxed);
        }
        self.checkpoint_in_progress.store(0, Ordering::Release);
    }

    fn metrics(&self) -> String {
        let ready = u8::from(self.health() == HealthState::Ready);
        let mut metrics = format!(
            concat!(
                "# TYPE newerdb_ready gauge\n",
                "newerdb_ready {ready}\n",
                "# TYPE newerdb_connections_total counter\n",
                "newerdb_connections_total {connections}\n",
                "# TYPE newerdb_active_connections gauge\n",
                "newerdb_active_connections {active_connections}\n",
                "# TYPE newerdb_queries_total counter\n",
                "newerdb_queries_total {queries}\n",
                "# TYPE newerdb_query_errors_total counter\n",
                "newerdb_query_errors_total {query_errors}\n",
                "# TYPE newerdb_commits_total counter\n",
                "newerdb_commits_total {commits}\n",
                "# TYPE newerdb_fenced_total counter\n",
                "newerdb_fenced_total {fenced}\n",
                "# TYPE newerdb_checkpoint_in_progress gauge\n",
                "newerdb_checkpoint_in_progress {checkpoint_in_progress}\n",
                "# TYPE newerdb_checkpoints_total counter\n",
                "newerdb_checkpoints_total{{result=\"success\"}} {checkpoint_success}\n",
                "newerdb_checkpoints_total{{result=\"failure\"}} {checkpoint_failure}\n"
            ),
            ready = ready,
            connections = self.connections_total.load(Ordering::Relaxed),
            active_connections = self.active_connections.load(Ordering::Relaxed),
            queries = self.queries_total.load(Ordering::Relaxed),
            query_errors = self.query_errors_total.load(Ordering::Relaxed),
            commits = self.commits_total.load(Ordering::Relaxed),
            fenced = self.fenced_total.load(Ordering::Relaxed),
            checkpoint_in_progress = self.checkpoint_in_progress.load(Ordering::Acquire),
            checkpoint_success = self.checkpoint_success_total.load(Ordering::Relaxed),
            checkpoint_failure = self.checkpoint_failure_total.load(Ordering::Relaxed),
        );
        metrics.push_str("# TYPE newerdb_health_state gauge\n");
        for state in [
            HealthState::Alive,
            HealthState::Recovering,
            HealthState::LeaseHolder,
            HealthState::Ready,
            HealthState::Fenced,
        ] {
            writeln!(
                metrics,
                "newerdb_health_state{{state=\"{}\"}} {}",
                format!("{state:?}").to_lowercase(),
                u8::from(self.health() == state)
            )
            .expect("writing metrics to a String cannot fail");
        }
        metrics.push_str("# TYPE newerdb_query_duration_seconds histogram\n");
        for (index, label) in ["0.001", "0.005", "0.01", "0.05", "0.1", "0.5", "1"]
            .into_iter()
            .enumerate()
        {
            writeln!(
                metrics,
                "newerdb_query_duration_seconds_bucket{{le=\"{label}\"}} {}",
                self.query_duration_buckets[index].load(Ordering::Relaxed)
            )
            .expect("writing metrics to a String cannot fail");
        }
        let duration_us = self.query_duration_us_total.load(Ordering::Relaxed);
        write!(
            metrics,
            "newerdb_query_duration_seconds_bucket{{le=\"+Inf\"}} {}\nnewerdb_query_duration_seconds_sum {}\nnewerdb_query_duration_seconds_count {}\n",
            self.query_duration_buckets[7].load(Ordering::Relaxed),
            format_args!("{}.{:06}", duration_us / 1_000_000, duration_us % 1_000_000),
            self.query_duration_buckets[7].load(Ordering::Relaxed)
        )
        .expect("writing metrics to a String cannot fail");
        let checkpoint_duration_us = self.checkpoint_duration_us_total.load(Ordering::Relaxed);
        let checkpoint_count = self
            .checkpoint_success_total
            .load(Ordering::Relaxed)
            .saturating_add(self.checkpoint_failure_total.load(Ordering::Relaxed));
        let checkpoint_last_duration_us = self.checkpoint_last_duration_us.load(Ordering::Relaxed);
        write!(
            metrics,
            concat!(
                "# TYPE newerdb_checkpoint_duration_seconds summary\n",
                "newerdb_checkpoint_duration_seconds_sum {}.{:06}\n",
                "newerdb_checkpoint_duration_seconds_count {}\n",
                "# TYPE newerdb_checkpoint_last_duration_seconds gauge\n",
                "newerdb_checkpoint_last_duration_seconds {}.{:06}\n"
            ),
            checkpoint_duration_us / 1_000_000,
            checkpoint_duration_us % 1_000_000,
            checkpoint_count,
            checkpoint_last_duration_us / 1_000_000,
            checkpoint_last_duration_us % 1_000_000,
        )
        .expect("writing metrics to a String cannot fail");
        self.append_storage_metrics(&mut metrics);
        self.append_commit_metrics(&mut metrics);
        metrics
    }

    fn append_storage_metrics(&self, metrics: &mut String) {
        if let Some(storage) = self
            .storage_metrics
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .as_ref()
            .map(StorageMetrics::snapshot)
        {
            write!(
                metrics,
                concat!(
                    "# TYPE newerdb_object_operations_total counter\n",
                    "newerdb_object_operations_total{{operation=\"read\"}} {}\n",
                    "newerdb_object_operations_total{{operation=\"write\"}} {}\n",
                    "newerdb_object_operations_total{{operation=\"delete\"}} {}\n",
                    "# TYPE newerdb_object_bytes_total counter\n",
                    "newerdb_object_bytes_total{{direction=\"read\"}} {}\n",
                    "newerdb_object_bytes_total{{direction=\"write\"}} {}\n",
                    "# TYPE newerdb_block_cache_access_total counter\n",
                    "newerdb_block_cache_access_total{{result=\"hit\"}} {}\n",
                    "newerdb_block_cache_access_total{{result=\"miss\"}} {}\n",
                    "# TYPE newerdb_storage_requests_total counter\n",
                    "newerdb_storage_requests_total{{operation=\"stat\"}} {}\n",
                    "newerdb_storage_requests_total{{operation=\"get\"}} {}\n",
                    "newerdb_storage_requests_total{{operation=\"put_immutable\"}} {}\n",
                    "newerdb_storage_requests_total{{operation=\"head_cas\"}} {}\n",
                    "# TYPE newerdb_storage_request_duration_seconds_total counter\n",
                    "newerdb_storage_request_duration_seconds_total{{operation=\"stat\"}} {}.{:06}\n",
                    "newerdb_storage_request_duration_seconds_total{{operation=\"get\"}} {}.{:06}\n",
                    "newerdb_storage_request_duration_seconds_total{{operation=\"put_immutable\"}} {}.{:06}\n",
                    "newerdb_storage_request_duration_seconds_total{{operation=\"head_cas\"}} {}.{:06}\n"
                ),
                storage.reads,
                storage.writes,
                storage.deletes,
                storage.bytes_read,
                storage.bytes_written,
                storage.block_cache_hits,
                storage.block_cache_misses,
                storage.stat_total,
                storage.get_total,
                storage.immutable_put_total,
                storage.head_cas_total,
                storage.stat_duration_us_total / 1_000_000,
                storage.stat_duration_us_total % 1_000_000,
                storage.get_duration_us_total / 1_000_000,
                storage.get_duration_us_total % 1_000_000,
                storage.immutable_put_duration_us_total / 1_000_000,
                storage.immutable_put_duration_us_total % 1_000_000,
                storage.head_cas_duration_us_total / 1_000_000,
                storage.head_cas_duration_us_total % 1_000_000,
            )
            .expect("writing metrics to a String cannot fail");
        }
    }

    fn append_commit_metrics(&self, metrics: &mut String) {
        if let Some(commit) = self
            .commit_metrics
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .as_ref()
            .map(CommitMetrics::snapshot)
        {
            write!(
                metrics,
                concat!(
                    "# TYPE newerdb_wal_batches_total counter\n",
                    "newerdb_wal_batches_total {}\n",
                    "# TYPE newerdb_wal_transactions_total counter\n",
                    "newerdb_wal_transactions_total {}\n",
                    "# TYPE newerdb_group_commit_batches_total counter\n",
                    "newerdb_group_commit_batches_total {}\n",
                    "# TYPE newerdb_group_commit_max_transactions gauge\n",
                    "newerdb_group_commit_max_transactions {}\n",
                    "# TYPE newerdb_durable_publish_total counter\n",
                    "newerdb_durable_publish_total {}\n",
                    "# TYPE newerdb_durable_publish_duration_seconds_total counter\n",
                    "newerdb_durable_publish_duration_seconds_total {}.{:06}\n"
                ),
                commit.wal_batches,
                commit.wal_transactions,
                commit.grouped_batches,
                commit.max_transactions_per_batch,
                commit.durable_publish_total,
                commit.durable_publish_duration_us_total / 1_000_000,
                commit.durable_publish_duration_us_total % 1_000_000,
            )
            .expect("writing metrics to a String cannot fail");
        }
    }
}

pub async fn serve(address: &str, state: Arc<Observability>) -> Result<()> {
    let listener = TcpListener::bind(address)
        .await
        .with_context(|| format!("bind metrics endpoint {address}"))?;
    loop {
        let (mut stream, peer) = listener.accept().await.context("accept health request")?;
        let state = state.clone();
        tokio::spawn(async move {
            if let Err(error) = serve_one(&mut stream, &state).await {
                warn!(%peer, %error, "health request failed");
            }
        });
    }
}

async fn serve_one(stream: &mut tokio::net::TcpStream, state: &Observability) -> Result<()> {
    let mut request = [0_u8; 4096];
    let count = stream.read(&mut request).await?;
    let first_line = std::str::from_utf8(&request[..count])
        .unwrap_or_default()
        .lines()
        .next()
        .unwrap_or_default();
    let path = first_line.split_whitespace().nth(1).unwrap_or("/");
    let (status, content_type, body) = match path {
        "/livez" => ("200 OK", "text/plain", "alive\n".to_owned()),
        "/readyz" if state.health() == HealthState::Ready => {
            ("200 OK", "text/plain", "ready\n".to_owned())
        }
        "/readyz" => (
            "503 Service Unavailable",
            "text/plain",
            format!("{:?}\n", state.health()).to_lowercase(),
        ),
        "/metrics" => ("200 OK", "text/plain; version=0.0.4", state.metrics()),
        _ => ("404 Not Found", "text/plain", "not found\n".to_owned()),
    };
    let response = format!(
        "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    stream.write_all(response.as_bytes()).await?;
    stream.shutdown().await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::{sync::atomic::Ordering, time::Duration};

    use newerdb_storage::{ObjectKind, Operator, Storage, services};

    use super::*;

    #[test]
    fn metrics_keep_health_state_one_hot_and_expose_active_connections() {
        let state = Observability::new();
        state.active_connections.store(3, Ordering::Relaxed);
        state.set_health(HealthState::Ready);

        let metrics = state.metrics();
        assert!(metrics.contains("newerdb_ready 1\n"));
        assert!(metrics.contains("newerdb_active_connections 3\n"));
        for (name, value) in [
            ("alive", 0),
            ("recovering", 0),
            ("leaseholder", 0),
            ("ready", 1),
            ("fenced", 0),
        ] {
            assert!(
                metrics.contains(&format!(
                    "newerdb_health_state{{state=\"{name}\"}} {value}\n"
                )),
                "health state {name} should be {value}"
            );
        }
    }

    #[test]
    fn metrics_report_query_duration_histogram_count_and_sum() {
        let state = Observability::new();
        state.record_query_duration(Duration::from_micros(2_500));
        state.record_query_duration(Duration::from_millis(12));

        let metrics = state.metrics();
        assert!(metrics.contains("newerdb_query_duration_seconds_bucket{le=\"0.001\"} 0\n"));
        assert!(metrics.contains("newerdb_query_duration_seconds_bucket{le=\"0.005\"} 1\n"));
        assert!(metrics.contains("newerdb_query_duration_seconds_bucket{le=\"0.01\"} 1\n"));
        assert!(metrics.contains("newerdb_query_duration_seconds_bucket{le=\"0.05\"} 2\n"));
        assert!(metrics.contains("newerdb_query_duration_seconds_bucket{le=\"+Inf\"} 2\n"));
        assert!(metrics.contains("newerdb_query_duration_seconds_sum 0.014500\n"));
        assert!(metrics.contains("newerdb_query_duration_seconds_count 2\n"));
    }

    #[test]
    fn metrics_report_checkpoint_state_outcomes_and_duration() {
        let state = Observability::new();
        state.start_checkpoint();
        assert!(
            state
                .metrics()
                .contains("newerdb_checkpoint_in_progress 1\n")
        );

        state.finish_checkpoint(Duration::from_millis(1_250), true);
        state.start_checkpoint();
        state.finish_checkpoint(Duration::from_millis(250), false);

        let metrics = state.metrics();
        assert!(metrics.contains("newerdb_checkpoint_in_progress 0\n"));
        assert!(metrics.contains("newerdb_checkpoints_total{result=\"success\"} 1\n"));
        assert!(metrics.contains("newerdb_checkpoints_total{result=\"failure\"} 1\n"));
        assert!(metrics.contains("newerdb_checkpoint_duration_seconds_sum 1.500000\n"));
        assert!(metrics.contains("newerdb_checkpoint_duration_seconds_count 2\n"));
        assert!(metrics.contains("newerdb_checkpoint_last_duration_seconds 0.250000\n"));
    }

    #[tokio::test]
    async fn metrics_expose_attached_storage_operations_and_bytes() {
        let operator = Operator::new(services::Memory::default()).expect("memory operator");
        let storage = Storage::new(operator).expect("memory storage");
        let object = storage
            .put_immutable("observability/metrics-object", ObjectKind::Sst, b"payload")
            .await
            .expect("immutable write");
        storage
            .get_enveloped("observability/metrics-object", ObjectKind::Sst)
            .await
            .expect("object read");
        storage
            .delete_object("observability/metrics-object")
            .await
            .expect("object delete");
        storage.metrics().record_block_cache_access(false);
        storage.metrics().record_block_cache_access(true);

        let expected_bytes =
            u64::try_from(object.data.len()).expect("encoded object length fits in u64");
        let snapshot = storage.metrics().snapshot();
        assert_eq!(snapshot.reads, 1);
        assert_eq!(snapshot.writes, 1);
        assert_eq!(snapshot.deletes, 1);
        assert_eq!(snapshot.bytes_read, expected_bytes);
        assert_eq!(snapshot.bytes_written, expected_bytes);
        assert_eq!(snapshot.block_cache_hits, 1);
        assert_eq!(snapshot.block_cache_misses, 1);

        let state = Observability::new();
        state.attach_storage_metrics(storage.metrics());
        let metrics = state.metrics();
        for expected in [
            "newerdb_object_operations_total{operation=\"read\"} 1\n",
            "newerdb_object_operations_total{operation=\"write\"} 1\n",
            "newerdb_object_operations_total{operation=\"delete\"} 1\n",
            "newerdb_storage_requests_total{operation=\"stat\"} 1\n",
            "newerdb_storage_requests_total{operation=\"get\"} 1\n",
            "newerdb_storage_requests_total{operation=\"put_immutable\"} 1\n",
            "newerdb_storage_requests_total{operation=\"head_cas\"} 0\n",
        ] {
            assert!(
                metrics.contains(expected),
                "missing metric line: {expected}"
            );
        }
        assert!(metrics.contains(&format!(
            "newerdb_object_bytes_total{{direction=\"read\"}} {expected_bytes}\n"
        )));
        assert!(metrics.contains(&format!(
            "newerdb_object_bytes_total{{direction=\"write\"}} {expected_bytes}\n"
        )));
        assert!(metrics.contains("newerdb_block_cache_access_total{result=\"hit\"} 1\n"));
        assert!(metrics.contains("newerdb_block_cache_access_total{result=\"miss\"} 1\n"));
    }

    #[test]
    fn metrics_expose_attached_commit_counters() {
        let state = Observability::new();
        state.attach_commit_metrics(CommitMetrics::default());

        let metrics = state.metrics();
        let expected = [
            "newerdb_wal_batches_total 0",
            "newerdb_wal_transactions_total 0",
            "newerdb_group_commit_batches_total 0",
            "newerdb_group_commit_max_transactions 0",
            "newerdb_durable_publish_total 0",
            "newerdb_durable_publish_duration_seconds_total 0.000000",
        ];
        for line in expected {
            assert_eq!(
                metrics.lines().filter(|actual| *actual == line).count(),
                1,
                "missing or duplicate commit metric line: {line}"
            );
        }
    }
}
