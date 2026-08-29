mod observability;

use std::{
    collections::HashMap,
    env,
    fs::File,
    io::BufReader,
    net::IpAddr,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex as StdMutex, RwLock, RwLockReadGuard, RwLockWriteGuard,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use anyhow::{Context, Result, bail};
use clap::Parser;
use newerdb_engine::{
    BootstrapIdentity, DataType as EngineDataType, Engine, OutputColumn, Session, StatementResult,
    TransactionStatus, Value as EngineValue,
};
use newerdb_protocol::{
    Column, DataType, ErrorResponse, Frame, Message, TransactionState, Value, read_frame,
    write_frame as protocol_write_frame,
};
use newerdb_sql::StatementKind;
use newerdb_storage::{
    FsStorageConfig, LEASE_RENEW, S3StorageConfig, StorageConfig as KernelStorageConfig,
    build_storage,
};
use serde::Deserialize;
use tokio::{
    io::{AsyncRead, AsyncWrite},
    net::TcpListener,
    sync::Notify,
    sync::Semaphore,
    task::JoinSet,
};
use tokio_rustls::TlsAcceptor;
use tracing::{info, warn};
use tracing_subscriber::EnvFilter;

use crate::observability::{HealthState, Observability};

const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);
const WRITE_TIMEOUT: Duration = Duration::from_secs(30);
const MAX_CLIENT_READ_TIMEOUT_SECONDS: u64 = 24 * 60 * 60;
const AUTH_FAILURE_WINDOW: Duration = Duration::from_mins(1);
const AUTH_BLOCK_DURATION: Duration = Duration::from_mins(1);
const AUTH_MAX_FAILURES: u8 = 5;
const AUTH_MAX_TRACKED_IDENTITIES: usize = 4096;
const MAX_PREPARED_STATEMENTS: usize = 256;
const MAX_PREPARED_STATEMENT_BYTES: usize = 8 * 1024 * 1024;
const CHECKPOINT_WAL_BYTES: u64 = 256 * 1024 * 1024;
const FULL_COMPACTION_INTERVAL: Duration = Duration::from_hours(6);
const RECOVERY_LEASE_WAIT_TIMEOUT: Duration = Duration::from_mins(1);
const RECOVERY_LEASE_RETRY_DELAY: Duration = Duration::from_secs(1);

#[derive(Clone)]
struct Cancellation {
    token: [u8; 16],
    cancelled: Arc<AtomicBool>,
    notify: Arc<Notify>,
}

type CancellationRegistry = Arc<RwLock<HashMap<u64, Cancellation>>>;

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct AuthIdentity {
    address: IpAddr,
    username: String,
}

#[derive(Debug, Clone)]
struct AuthFailures {
    window_started: Instant,
    failures: u8,
    blocked_until: Option<Instant>,
}

#[derive(Debug, Default)]
struct AuthLimiter {
    failures: StdMutex<HashMap<AuthIdentity, AuthFailures>>,
}

impl AuthLimiter {
    fn is_allowed(&self, address: IpAddr, username: &str, now: Instant) -> bool {
        let identity = auth_identity(address, username);
        let mut failures = self
            .failures
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        retain_current_auth_failures(&mut failures, now);
        if failures.len() >= AUTH_MAX_TRACKED_IDENTITIES && !failures.contains_key(&identity) {
            return false;
        }
        failures.get(&identity).is_none_or(|record| {
            record
                .blocked_until
                .is_none_or(|blocked_until| now >= blocked_until)
        })
    }

    fn record_failure(&self, address: IpAddr, username: &str, now: Instant) {
        let identity = auth_identity(address, username);
        let mut failures = self
            .failures
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        retain_current_auth_failures(&mut failures, now);
        if failures.len() >= AUTH_MAX_TRACKED_IDENTITIES && !failures.contains_key(&identity) {
            return;
        }
        let record = failures.entry(identity).or_insert(AuthFailures {
            window_started: now,
            failures: 0,
            blocked_until: None,
        });
        if now.duration_since(record.window_started) >= AUTH_FAILURE_WINDOW {
            record.window_started = now;
            record.failures = 0;
            record.blocked_until = None;
        }
        record.failures = record.failures.saturating_add(1);
        if record.failures >= AUTH_MAX_FAILURES {
            record.blocked_until = now.checked_add(AUTH_BLOCK_DURATION);
        }
    }

    fn record_success(&self, address: IpAddr, username: &str) {
        self.failures
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(&auth_identity(address, username));
    }
}

fn auth_identity(address: IpAddr, username: &str) -> AuthIdentity {
    AuthIdentity {
        address,
        username: username.to_uppercase(),
    }
}

fn retain_current_auth_failures(failures: &mut HashMap<AuthIdentity, AuthFailures>, now: Instant) {
    failures.retain(|_, record| {
        record
            .blocked_until
            .is_some_and(|blocked_until| now < blocked_until)
            || now.duration_since(record.window_started) < AUTH_FAILURE_WINDOW
    });
}

struct CancellationRegistration {
    registry: CancellationRegistry,
    session_id: u64,
}

struct ActiveConnection {
    observability: Arc<Observability>,
}

impl Drop for ActiveConnection {
    fn drop(&mut self) {
        self.observability
            .active_connections
            .fetch_sub(1, Ordering::Relaxed);
    }
}

struct QueryTimer<'a> {
    observability: &'a Observability,
    started: Instant,
}

impl Drop for QueryTimer<'_> {
    fn drop(&mut self) {
        self.observability
            .record_query_duration(self.started.elapsed());
    }
}

impl Drop for CancellationRegistration {
    fn drop(&mut self) {
        write_registry(&self.registry).remove(&self.session_id);
    }
}

fn read_registry(
    registry: &CancellationRegistry,
) -> RwLockReadGuard<'_, HashMap<u64, Cancellation>> {
    registry
        .read()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn write_registry(
    registry: &CancellationRegistry,
) -> RwLockWriteGuard<'_, HashMap<u64, Cancellation>> {
    registry
        .write()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn cancellation_token_matches(left: &[u8; 16], right: &[u8; 16]) -> bool {
    left.iter()
        .zip(right)
        .fold(0_u8, |difference, (left, right)| {
            difference | (left ^ right)
        })
        == 0
}

#[derive(Debug, Parser)]
#[command(version, about = "NewerDB stateless OLTP server")]
struct Args {
    #[arg(long)]
    config: PathBuf,
}

#[derive(Debug, Clone, Deserialize)]
struct Config {
    server: ServerConfig,
    storage: StorageConfig,
    #[serde(default)]
    security: SecurityConfig,
}

#[derive(Debug, Clone, Deserialize)]
struct ServerConfig {
    #[serde(default = "default_listen")]
    listen: String,
    #[serde(default)]
    allow_insecure_remote: bool,
    #[serde(default = "default_metrics_listen")]
    metrics_listen: String,
    #[serde(default = "default_max_connections")]
    max_connections: usize,
    #[serde(default = "default_client_read_timeout_seconds")]
    client_read_timeout_seconds: u64,
}

#[derive(Debug, Clone, Deserialize)]
struct StorageConfig {
    backend: String,
    #[serde(default)]
    root: String,
    bucket: Option<String>,
    #[serde(default = "default_region")]
    region: String,
    endpoint: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[allow(clippy::struct_field_names)]
struct SecurityConfig {
    tls_cert: Option<PathBuf>,
    tls_key: Option<PathBuf>,
    tls_client_ca: Option<PathBuf>,
    #[serde(default)]
    tls_min_version: TlsMinimumVersion,
}

#[derive(Debug, Clone, Copy, Default, Deserialize)]
enum TlsMinimumVersion {
    #[serde(rename = "1.2")]
    Tls12,
    #[default]
    #[serde(rename = "1.3")]
    Tls13,
}

fn default_listen() -> String {
    "127.0.0.1:7432".to_owned()
}

fn default_metrics_listen() -> String {
    "127.0.0.1:7433".to_owned()
}

fn default_region() -> String {
    "us-east-1".to_owned()
}

const fn default_max_connections() -> usize {
    256
}

const fn default_client_read_timeout_seconds() -> u64 {
    300
}

#[tokio::main]
#[allow(clippy::too_many_lines)]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(EnvFilter::from_default_env())
        .with_target(false)
        .init();
    let args = Args::parse();
    let config_text = tokio::fs::read_to_string(&args.config)
        .await
        .with_context(|| format!("read config {}", args.config.display()))?;
    let config: Config = toml::from_str(&config_text).context("parse server config")?;
    validate_config(&config)?;
    let tls_acceptor = load_tls_acceptor(&config.security)?;

    let observability = Observability::new();
    observability.set_health(HealthState::Recovering);
    let metrics_address = config.server.metrics_listen.clone();
    let metrics_state = observability.clone();
    tokio::spawn(async move {
        if let Err(error) = observability::serve(&metrics_address, metrics_state).await {
            warn!(%error, "metrics endpoint stopped");
        }
    });

    let storage =
        build_storage(&config.storage.kernel_config()?).context("initialize object storage")?;
    observability.attach_storage_metrics(storage.metrics());
    let node_id = env::var("NEWERDB_NODE_ID")
        .unwrap_or_else(|_| format!("node-{:016x}", rand::random::<u64>()));
    let bootstrap_user = env::var("NEWERDB_BOOTSTRAP_USER").unwrap_or_else(|_| "ADMIN".to_owned());
    let bootstrap_password = env::var("NEWERDB_BOOTSTRAP_PASSWORD")
        .context("NEWERDB_BOOTSTRAP_PASSWORD must be injected through the environment")?;
    let bootstrap = BootstrapIdentity {
        username: Some(bootstrap_user),
        password: Some(bootstrap_password),
    };
    let recovery_started = Instant::now();
    let engine = Arc::new(loop {
        match Engine::recover(storage.clone(), &node_id, bootstrap.clone()).await {
            Ok(engine) => break engine,
            Err(error)
                if error.sqlstate == "57P03"
                    && error.retryable
                    && recovery_started.elapsed() < RECOVERY_LEASE_WAIT_TIMEOUT =>
            {
                warn!(%error, "writer lease is still active; retrying recovery");
                tokio::time::sleep(RECOVERY_LEASE_RETRY_DELAY).await;
            }
            Err(error) => return Err(error).context("recover durable engine"),
        }
    });
    observability.attach_commit_metrics(engine.commit_metrics());
    let epoch = engine
        .fencing_epoch()
        .await
        .context("recovery completed without a fencing lease")?;
    observability.set_health(HealthState::LeaseHolder);
    info!(%node_id, fencing_epoch = epoch, "object-store recovery completed");

    let renew_engine = engine.clone();
    let renew_health = observability.clone();
    tokio::spawn(async move {
        let mut interval = tokio::time::interval(LEASE_RENEW);
        interval.tick().await;
        loop {
            interval.tick().await;
            if let Err(error) = renew_engine.renew_lease().await {
                renew_engine.fence().await;
                renew_health.set_health(HealthState::Fenced);
                warn!(%error, "lease renewal failed; node fenced itself");
                break;
            }
        }
    });

    let checkpoint_engine = engine.clone();
    let checkpoint_health = observability.clone();
    tokio::spawn(async move {
        let mut interval = tokio::time::interval(Duration::from_secs(1));
        let mut last_checkpoint = Instant::now();
        let mut last_compaction = Instant::now();
        interval.tick().await;
        loop {
            interval.tick().await;
            match checkpoint_health.health() {
                HealthState::Fenced => break,
                HealthState::Ready => {}
                HealthState::Alive | HealthState::Recovering | HealthState::LeaseHolder => continue,
            }
            if let Err(error) = checkpoint_engine.maintain_pending_indexes().await {
                if error.sqlstate == "57P03" {
                    checkpoint_engine.fence().await;
                    checkpoint_health.set_health(HealthState::Fenced);
                    warn!(%error, "index maintenance lost the writer lease; node fenced itself");
                    break;
                }
                warn!(%error, "background index maintenance failed");
            }
            if last_compaction.elapsed() >= FULL_COMPACTION_INTERVAL {
                if let Err(error) = checkpoint_engine.compact_all().await {
                    if error.sqlstate == "57P03" {
                        checkpoint_engine.fence().await;
                        checkpoint_health.set_health(HealthState::Fenced);
                        warn!(%error, "compaction lost the writer lease; node fenced itself");
                        break;
                    }
                    warn!(%error, "scheduled compaction failed");
                } else {
                    last_compaction = Instant::now();
                    last_checkpoint = Instant::now();
                }
                continue;
            }
            if last_checkpoint.elapsed() < Duration::from_mins(1)
                && checkpoint_engine.wal_tail_bytes() < CHECKPOINT_WAL_BYTES
            {
                continue;
            }
            checkpoint_health.start_checkpoint();
            let checkpoint_started = Instant::now();
            let checkpoint_result = checkpoint_engine.checkpoint_all().await;
            checkpoint_health
                .finish_checkpoint(checkpoint_started.elapsed(), checkpoint_result.is_ok());
            if let Err(error) = checkpoint_result {
                if error.sqlstate == "57P03" {
                    checkpoint_engine.fence().await;
                    checkpoint_health.set_health(HealthState::Fenced);
                    warn!(%error, "checkpoint lost the writer lease; node fenced itself");
                    break;
                }
                warn!(%error, "checkpoint failed");
            } else {
                last_checkpoint = Instant::now();
            }
        }
    });

    let listener = TcpListener::bind(&config.server.listen)
        .await
        .with_context(|| format!("bind {}", config.server.listen))?;
    observability.set_health(HealthState::Ready);
    info!(listen = %config.server.listen, "newerdb server ready");

    let mut connections = JoinSet::new();
    let connection_limit = Arc::new(Semaphore::new(config.server.max_connections));
    let client_read_timeout = Duration::from_secs(config.server.client_read_timeout_seconds);
    let cancellations: CancellationRegistry = Arc::new(RwLock::new(HashMap::new()));
    let auth_limiter = Arc::new(AuthLimiter::default());
    loop {
        tokio::select! {
            result = listener.accept() => {
                let (stream, peer) = result.context("accept client")?;
                let tls_acceptor = tls_acceptor.clone();
                let observability = observability.clone();
                let engine = engine.clone();
                let cancellations = cancellations.clone();
                let auth_limiter = auth_limiter.clone();
                let Ok(connection_permit) = connection_limit.clone().try_acquire_owned() else {
                    warn!(%peer, "connection limit reached");
                    continue;
                };
                observability.connections_total.fetch_add(1, Ordering::Relaxed);
                observability.active_connections.fetch_add(1, Ordering::Relaxed);
                connections.spawn(async move {
                    let _connection_permit = connection_permit;
                    let _active_connection = ActiveConnection {
                        observability: observability.clone(),
                    };
                    let result = if let Some(acceptor) = tls_acceptor {
                        match tokio::time::timeout(HANDSHAKE_TIMEOUT, acceptor.accept(stream)).await {
                            Ok(Ok(stream)) => {
                                serve_connection(
                                    stream,
                                    peer.ip(),
                                    engine,
                                    observability,
                                    cancellations,
                                    auth_limiter,
                                    client_read_timeout,
                                ).await
                            }
                            Ok(Err(error)) => Err(anyhow::Error::new(error).context("TLS handshake")),
                            Err(_) => Err(anyhow::anyhow!("TLS handshake timed out")),
                        }
                    } else {
                        serve_connection(
                            stream,
                            peer.ip(),
                            engine,
                            observability,
                            cancellations,
                            auth_limiter,
                            client_read_timeout,
                        ).await
                    };
                    if let Err(error) = result {
                        warn!(%peer, %error, "connection closed with error");
                    }
                });
            }
            Some(result) = connections.join_next(), if !connections.is_empty() => {
                if let Err(error) = result {
                    warn!(%error, "connection task failed");
                }
            }
            _ = tokio::signal::ctrl_c() => {
                info!("shutdown requested");
                break;
            }
        }
    }
    engine.fence().await;
    connections.shutdown().await;
    Ok(())
}

impl StorageConfig {
    fn kernel_config(&self) -> Result<KernelStorageConfig> {
        match self.backend.as_str() {
            "s3" => {
                let bucket = self
                    .bucket
                    .clone()
                    .context("storage.bucket is required for the s3 backend")?;
                let mut s3 = S3StorageConfig::new(bucket)
                    .with_root(&self.root)
                    .with_region(&self.region);
                s3.endpoint.clone_from(&self.endpoint);
                s3.access_key_id = env::var("AWS_ACCESS_KEY_ID").ok();
                s3.secret_access_key = env::var("AWS_SECRET_ACCESS_KEY").ok();
                Ok(KernelStorageConfig::S3(s3))
            }
            "fs" => Ok(KernelStorageConfig::Fs(FsStorageConfig::new(&self.root))),
            _ => bail!("storage.backend must be s3 or fs"),
        }
    }
}

fn validate_config(config: &Config) -> Result<()> {
    let address = config
        .server
        .listen
        .parse::<std::net::SocketAddr>()
        .context("server.listen must be a socket address")?;
    let tls_configured = config.security.tls_cert.is_some() && config.security.tls_key.is_some();
    if !is_loopback(address.ip()) && !tls_configured && !config.server.allow_insecure_remote {
        bail!("remote plaintext listener is disabled; configure TLS before binding non-loopback");
    }
    if config.storage.root.trim().is_empty() {
        bail!("storage.root must not be empty");
    }
    if config.server.max_connections == 0 || config.server.max_connections > 256 {
        bail!("server.max_connections must be between 1 and 256");
    }
    if config.server.client_read_timeout_seconds == 0
        || config.server.client_read_timeout_seconds > MAX_CLIENT_READ_TIMEOUT_SECONDS
    {
        bail!("server.client_read_timeout_seconds must be between 1 and 86400");
    }
    if config.security.tls_client_ca.is_some() && !tls_configured {
        bail!("security.tls_client_ca requires security.tls_cert and security.tls_key");
    }
    config.storage.kernel_config()?;
    Ok(())
}

fn load_tls_acceptor(config: &SecurityConfig) -> Result<Option<TlsAcceptor>> {
    let (Some(cert_path), Some(key_path)) = (&config.tls_cert, &config.tls_key) else {
        if config.tls_cert.is_some() || config.tls_key.is_some() {
            bail!("security.tls_cert and security.tls_key must be configured together");
        }
        return Ok(None);
    };
    let certificates = load_certificates(cert_path)?;
    let private_key = rustls_pemfile::private_key(&mut BufReader::new(
        File::open(key_path).with_context(|| format!("open {}", key_path.display()))?,
    ))
    .context("parse TLS private key")?
    .ok_or_else(|| anyhow::anyhow!("TLS private key file contains no supported key"))?;
    let builder = match config.tls_min_version {
        TlsMinimumVersion::Tls12 => rustls::ServerConfig::builder_with_protocol_versions(&[
            &rustls::version::TLS13,
            &rustls::version::TLS12,
        ]),
        TlsMinimumVersion::Tls13 => {
            rustls::ServerConfig::builder_with_protocol_versions(&[&rustls::version::TLS13])
        }
    };
    let server_config = if let Some(client_ca_path) = &config.tls_client_ca {
        let mut roots = rustls::RootCertStore::empty();
        for certificate in load_certificates(client_ca_path)? {
            roots
                .add(certificate)
                .context("add mTLS client trust anchor")?;
        }
        let verifier = rustls::server::WebPkiClientVerifier::builder(Arc::new(roots))
            .build()
            .context("build mTLS client certificate verifier")?;
        builder.with_client_cert_verifier(verifier)
    } else {
        builder.with_no_client_auth()
    }
    .with_single_cert(certificates, private_key)
    .context("build TLS server configuration")?;
    Ok(Some(TlsAcceptor::from(Arc::new(server_config))))
}

fn load_certificates(path: &Path) -> Result<Vec<rustls::pki_types::CertificateDer<'static>>> {
    let mut reader =
        BufReader::new(File::open(path).with_context(|| format!("open {}", path.display()))?);
    let certificates = rustls_pemfile::certs(&mut reader)
        .collect::<std::result::Result<Vec<_>, _>>()
        .context("parse TLS certificate chain")?;
    if certificates.is_empty() {
        bail!("TLS certificate file contains no certificates");
    }
    Ok(certificates)
}

const fn is_loopback(address: IpAddr) -> bool {
    address.is_loopback()
}

async fn read_handshake_frame(stream: &mut (impl AsyncRead + Unpin)) -> Result<Frame> {
    tokio::time::timeout(HANDSHAKE_TIMEOUT, read_frame(stream))
        .await
        .context("protocol handshake timed out")?
        .map_err(Into::into)
}

async fn read_client_frame(
    stream: &mut (impl AsyncRead + Unpin),
    timeout: Duration,
) -> std::result::Result<Frame, newerdb_protocol::ProtocolError> {
    tokio::time::timeout(timeout, read_frame(stream))
        .await
        .map_err(|_| {
            newerdb_protocol::ProtocolError::Io(std::io::Error::new(
                std::io::ErrorKind::TimedOut,
                "protocol read timed out",
            ))
        })?
}

async fn write_frame(
    stream: &mut (impl AsyncWrite + Unpin),
    frame: &Frame,
) -> std::result::Result<(), newerdb_protocol::ProtocolError> {
    tokio::time::timeout(WRITE_TIMEOUT, protocol_write_frame(stream, frame))
        .await
        .map_err(|_| {
            newerdb_protocol::ProtocolError::Io(std::io::Error::new(
                std::io::ErrorKind::TimedOut,
                "protocol write timed out",
            ))
        })?
}

#[allow(clippy::too_many_lines)]
async fn serve_connection<S>(
    mut stream: S,
    peer_address: IpAddr,
    engine: Arc<Engine>,
    observability: Arc<Observability>,
    cancellations: CancellationRegistry,
    auth_limiter: Arc<AuthLimiter>,
    client_read_timeout: Duration,
) -> Result<()>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let hello = read_handshake_frame(&mut stream).await?;
    let (database, username) = match hello.message {
        Message::ClientHello {
            database, username, ..
        } => (database, username),
        Message::Cancel {
            session_id,
            cancel_token,
        } => {
            let cancellation = read_registry(&cancellations).get(&session_id).cloned();
            if let Some(cancellation) = cancellation
                && cancellation_token_matches(&cancellation.token, &cancel_token)
            {
                cancellation.cancelled.store(true, Ordering::Release);
                cancellation.notify.notify_waiters();
            }
            return Ok(());
        }
        _ => bail!("first message must be ClientHello or Cancel"),
    };
    let session_id = rand::random();
    let cancel_token = rand::random();
    write_frame(
        &mut stream,
        &Frame::new(
            hello.request_id,
            Message::ServerHello {
                session_id,
                cancel_token,
                authentication_required: true,
            },
        ),
    )
    .await?;
    let authentication = read_handshake_frame(&mut stream).await?;
    if authentication.request_id != hello.request_id {
        bail!("authentication request id does not match ClientHello");
    }
    let Message::Authenticate { password } = authentication.message else {
        bail!("expected Authenticate after ServerHello");
    };
    if !auth_limiter.is_allowed(peer_address, &username, Instant::now()) {
        tokio::time::sleep(Duration::from_millis(250)).await;
        write_protocol_error(
            &mut stream,
            hello.request_id,
            "28P01",
            "authentication temporarily limited",
        )
        .await?;
        return Ok(());
    }
    if let Err(error) = engine.authenticate(&username, &password).await {
        auth_limiter.record_failure(peer_address, &username, Instant::now());
        tokio::time::sleep(Duration::from_millis(250)).await;
        write_engine_error(&mut stream, hello.request_id, error).await?;
        return Ok(());
    }
    auth_limiter.record_success(peer_address, &username);
    let mut session = match engine.open_session(session_id, &database, &username).await {
        Ok(session) => session,
        Err(error) => {
            write_engine_error(&mut stream, hello.request_id, error).await?;
            return Ok(());
        }
    };
    let cancellation = Cancellation {
        token: cancel_token,
        cancelled: Arc::new(AtomicBool::new(false)),
        notify: Arc::new(Notify::new()),
    };
    write_registry(&cancellations).insert(session_id, cancellation.clone());
    let _cancellation_registration = CancellationRegistration {
        registry: cancellations,
        session_id,
    };
    let connection_result: Result<()> = async {
        write_frame(
            &mut stream,
            &Frame::new(hello.request_id, Message::AuthenticationOk),
        )
        .await?;
        write_ready(&mut stream, hello.request_id, &session).await?;

        loop {
            let frame = match read_client_frame(&mut stream, client_read_timeout).await {
                Ok(frame) => frame,
                Err(newerdb_protocol::ProtocolError::Io(error))
                    if matches!(
                        error.kind(),
                        std::io::ErrorKind::UnexpectedEof
                            | std::io::ErrorKind::ConnectionReset
                            | std::io::ErrorKind::BrokenPipe
                    ) =>
                {
                    return Ok(());
                }
                Err(error) => return Err(error.into()),
            };
            match frame.message {
                Message::Ping => {
                    write_frame(&mut stream, &Frame::new(frame.request_id, Message::Pong)).await?;
                }
                Message::Query { sql } => {
                    cancellation.cancelled.store(false, Ordering::Release);
                    execute_sql(
                        &mut stream,
                        frame.request_id,
                        &engine,
                        &mut session,
                        &observability,
                        &sql,
                        &[],
                        &cancellation,
                    )
                    .await?;
                }
                Message::Prepare { name, sql } => {
                    let existing_bytes = session
                        .prepared
                        .get(&name)
                        .map_or(0, |existing| name.len().saturating_add(existing.len()));
                    let prepared_bytes = session
                        .prepared
                        .iter()
                        .map(|(name, sql)| name.len().saturating_add(sql.len()))
                        .sum::<usize>()
                        .saturating_sub(existing_bytes)
                        .saturating_add(name.len())
                        .saturating_add(sql.len());
                    if (!session.prepared.contains_key(&name)
                        && session.prepared.len() >= MAX_PREPARED_STATEMENTS)
                        || prepared_bytes > MAX_PREPARED_STATEMENT_BYTES
                    {
                        write_protocol_error(
                            &mut stream,
                            frame.request_id,
                            "54000",
                            "prepared statement capacity exceeded",
                        )
                        .await?;
                        write_ready(&mut stream, frame.request_id, &session).await?;
                        continue;
                    }
                    match newerdb_sql::parse(&sql) {
                        Ok(_) => {
                            session.prepared.insert(name, sql);
                            write_frame(
                                &mut stream,
                                &Frame::new(
                                    frame.request_id,
                                    Message::CommandComplete {
                                        tag: "PREPARE".to_owned(),
                                        affected_rows: 0,
                                    },
                                ),
                            )
                            .await?;
                        }
                        Err(error) => {
                            write_parse_error(&mut stream, frame.request_id, &error).await?;
                        }
                    }
                    write_ready(&mut stream, frame.request_id, &session).await?;
                }
                Message::Execute { name, parameters } => {
                    let Some(sql) = session.prepared.get(&name).cloned() else {
                        write_protocol_error(
                            &mut stream,
                            frame.request_id,
                            "26000",
                            "prepared statement does not exist",
                        )
                        .await?;
                        write_ready(&mut stream, frame.request_id, &session).await?;
                        continue;
                    };
                    let parameters = parameters
                        .into_iter()
                        .map(protocol_to_engine_value)
                        .collect::<Result<Vec<_>>>()?;
                    cancellation.cancelled.store(false, Ordering::Release);
                    execute_sql(
                        &mut stream,
                        frame.request_id,
                        &engine,
                        &mut session,
                        &observability,
                        &sql,
                        &parameters,
                        &cancellation,
                    )
                    .await?;
                }
                Message::CloseStatement { name } => {
                    session.prepared.remove(&name);
                    write_frame(
                        &mut stream,
                        &Frame::new(
                            frame.request_id,
                            Message::CommandComplete {
                                tag: "CLOSE".to_owned(),
                                affected_rows: 0,
                            },
                        ),
                    )
                    .await?;
                    write_ready(&mut stream, frame.request_id, &session).await?;
                }
                _ => {
                    write_protocol_error(
                        &mut stream,
                        frame.request_id,
                        "08P01",
                        "message is not valid in the ready state",
                    )
                    .await?;
                    write_ready(&mut stream, frame.request_id, &session).await?;
                }
            }
        }
    }
    .await;
    if let Err(error) = engine.close_session(session).await {
        warn!(%error, %session_id, "session cleanup failed");
    }
    connection_result
}

#[allow(clippy::too_many_arguments)]
async fn execute_sql(
    stream: &mut (impl AsyncWrite + Unpin),
    request_id: u64,
    engine: &Engine,
    session: &mut Session,
    observability: &Observability,
    sql: &str,
    parameters: &[EngineValue],
    cancellation: &Cancellation,
) -> Result<()> {
    let _query_timer = QueryTimer {
        observability,
        started: Instant::now(),
    };
    observability.queries_total.fetch_add(1, Ordering::Relaxed);
    if observability.health() != HealthState::Ready {
        observability
            .query_errors_total
            .fetch_add(1, Ordering::Relaxed);
        write_protocol_error(
            stream,
            request_id,
            "57P03",
            "node is not ready or has been fenced",
        )
        .await?;
        write_ready(stream, request_id, session).await?;
        return Ok(());
    }
    let statements = match newerdb_sql::parse(sql) {
        Ok(statements) => statements,
        Err(error) => {
            observability
                .query_errors_total
                .fetch_add(1, Ordering::Relaxed);
            write_parse_error(stream, request_id, &error).await?;
            write_ready(stream, request_id, session).await?;
            return Ok(());
        }
    };
    for statement in statements {
        if cancellation.cancelled.load(Ordering::Acquire) {
            session.cancel_statement();
            observability
                .query_errors_total
                .fetch_add(1, Ordering::Relaxed);
            write_protocol_error(stream, request_id, "57014", "query canceled").await?;
            break;
        }
        let result = if matches!(statement.kind, StatementKind::Select(_)) {
            engine
                .execute_cancellable(session, &statement, parameters, &cancellation.cancelled)
                .await
        } else {
            engine.execute(session, &statement, parameters).await
        };
        match result {
            Ok(result) => {
                if matches!(result, StatementResult::Command { ref tag, .. } if tag == "COMMIT") {
                    observability.commits_total.fetch_add(1, Ordering::Relaxed);
                }
                if write_result(stream, request_id, result, cancellation).await? {
                    session.cancel_statement();
                    observability
                        .query_errors_total
                        .fetch_add(1, Ordering::Relaxed);
                    write_protocol_error(stream, request_id, "57014", "query canceled").await?;
                    break;
                }
            }
            Err(error) => {
                observability
                    .query_errors_total
                    .fetch_add(1, Ordering::Relaxed);
                write_engine_error(stream, request_id, error).await?;
                break;
            }
        }
    }
    write_ready(stream, request_id, session).await?;
    Ok(())
}

async fn write_result(
    stream: &mut (impl AsyncWrite + Unpin),
    request_id: u64,
    result: StatementResult,
    cancellation: &Cancellation,
) -> Result<bool> {
    match result {
        StatementResult::Query { columns, rows } => {
            write_frame(
                stream,
                &Frame::new(
                    request_id,
                    Message::RowDescription {
                        columns: columns.into_iter().map(protocol_column).collect(),
                    },
                ),
            )
            .await?;
            for rows in rows.chunks(128) {
                if cancellation.cancelled.load(Ordering::Acquire) {
                    return Ok(true);
                }
                write_frame(
                    stream,
                    &Frame::new(
                        request_id,
                        Message::DataBatch {
                            rows: rows
                                .iter()
                                .cloned()
                                .map(|row| row.into_iter().map(engine_to_protocol_value).collect())
                                .collect(),
                        },
                    ),
                )
                .await?;
            }
        }
        StatementResult::QuerySpilled { columns, mut rows } => {
            write_frame(
                stream,
                &Frame::new(
                    request_id,
                    Message::RowDescription {
                        columns: columns.into_iter().map(protocol_column).collect(),
                    },
                ),
            )
            .await?;
            while let Some(batch) = rows
                .next_batch(128)
                .await
                .map_err(|error| anyhow::anyhow!("stream spilled query result: {error}"))?
            {
                if cancellation.cancelled.load(Ordering::Acquire) {
                    return Ok(true);
                }
                write_frame(
                    stream,
                    &Frame::new(
                        request_id,
                        Message::DataBatch {
                            rows: batch
                                .into_iter()
                                .map(|row| row.into_iter().map(engine_to_protocol_value).collect())
                                .collect(),
                        },
                    ),
                )
                .await?;
            }
        }
        StatementResult::Command { tag, affected_rows } => {
            write_frame(
                stream,
                &Frame::new(request_id, Message::CommandComplete { tag, affected_rows }),
            )
            .await?;
        }
    }
    Ok(false)
}

fn protocol_column(column: OutputColumn) -> Column {
    Column {
        name: column.name,
        data_type: protocol_data_type(&column.data_type),
        nullable: column.nullable,
    }
}

fn protocol_data_type(data_type: &EngineDataType) -> DataType {
    match data_type {
        EngineDataType::Boolean => DataType::Boolean,
        EngineDataType::SmallInt => DataType::SmallInt,
        EngineDataType::Integer => DataType::Integer,
        EngineDataType::BigInt => DataType::BigInt,
        EngineDataType::Decimal { .. } => DataType::Decimal,
        EngineDataType::Real => DataType::Real,
        EngineDataType::Double => DataType::Double,
        EngineDataType::Char { .. } | EngineDataType::Varchar { .. } | EngineDataType::Text => {
            DataType::Text
        }
        EngineDataType::Binary { .. } => DataType::Binary,
        EngineDataType::Date => DataType::Date,
        EngineDataType::Time => DataType::Time,
        EngineDataType::Timestamp => DataType::Timestamp,
        EngineDataType::Interval => DataType::Interval,
        EngineDataType::Uuid => DataType::Uuid,
        EngineDataType::Json => DataType::Json,
    }
}

fn engine_to_protocol_value(value: EngineValue) -> Value {
    match value {
        EngineValue::Null => Value::Null,
        EngineValue::Boolean(value) => Value::Boolean(value),
        EngineValue::SmallInt(value) => Value::SmallInt(value),
        EngineValue::Integer(value) => Value::Integer(value),
        EngineValue::BigInt(value) => Value::BigInt(value),
        EngineValue::Decimal(value) => Value::Decimal(value.to_string()),
        EngineValue::Real(value) => Value::Real(value),
        EngineValue::Double(value) => Value::Double(value),
        EngineValue::String(value) => Value::Text(value),
        EngineValue::Binary(value) => Value::Binary(value),
        EngineValue::Date(value) => Value::Date(value.to_string()),
        EngineValue::Time(value) => Value::Time(value.to_string()),
        EngineValue::Timestamp(value) => Value::Timestamp(value.to_string()),
        EngineValue::IntervalMicros(value) => Value::Interval(value.to_string()),
        EngineValue::Uuid(value) => Value::Uuid(value),
        EngineValue::Json(value) => Value::Json(value.to_string()),
    }
}

fn protocol_to_engine_value(value: Value) -> Result<EngineValue> {
    Ok(match value {
        Value::Null => EngineValue::Null,
        Value::Boolean(value) => EngineValue::Boolean(value),
        Value::SmallInt(value) => EngineValue::SmallInt(value),
        Value::Integer(value) => EngineValue::Integer(value),
        Value::BigInt(value) => EngineValue::BigInt(value),
        Value::Decimal(value) => EngineValue::Decimal(value.parse().context("invalid DECIMAL")?),
        Value::Real(value) => EngineValue::Real(value),
        Value::Double(value) => EngineValue::Double(value),
        Value::Text(value) => EngineValue::String(value),
        Value::Binary(value) => EngineValue::Binary(value),
        Value::Date(value) => EngineValue::Date(value.parse().context("invalid DATE")?),
        Value::Time(value) => EngineValue::Time(value.parse().context("invalid TIME")?),
        Value::Timestamp(value) => {
            EngineValue::Timestamp(value.parse().context("invalid TIMESTAMP")?)
        }
        Value::Interval(value) => {
            EngineValue::IntervalMicros(value.parse().context("invalid INTERVAL")?)
        }
        Value::Uuid(value) => EngineValue::Uuid(value),
        Value::Json(value) => {
            EngineValue::Json(serde_json::from_str(&value).context("invalid JSON")?)
        }
    })
}

async fn write_engine_error(
    stream: &mut (impl AsyncWrite + Unpin),
    request_id: u64,
    error: newerdb_engine::EngineError,
) -> Result<()> {
    write_frame(
        stream,
        &Frame::new(request_id, Message::Error(ErrorResponse::from(error))),
    )
    .await?;
    Ok(())
}

async fn write_parse_error(
    stream: &mut (impl AsyncWrite + Unpin),
    request_id: u64,
    error: &newerdb_sql::ParseError,
) -> Result<()> {
    write_frame(
        stream,
        &Frame::new(
            request_id,
            Message::Error(ErrorResponse {
                sqlstate: error.state().code().to_owned(),
                severity: "ERROR".to_owned(),
                message: error.message().to_owned(),
                position: u32::try_from(error.span().start + 1).ok(),
                retryable: false,
            }),
        ),
    )
    .await?;
    Ok(())
}

async fn write_protocol_error(
    stream: &mut (impl AsyncWrite + Unpin),
    request_id: u64,
    sqlstate: &str,
    message: &str,
) -> Result<()> {
    write_frame(
        stream,
        &Frame::new(
            request_id,
            Message::Error(ErrorResponse {
                sqlstate: sqlstate.to_owned(),
                severity: "ERROR".to_owned(),
                message: message.to_owned(),
                position: None,
                retryable: sqlstate == "57P03",
            }),
        ),
    )
    .await?;
    Ok(())
}

async fn write_ready(
    stream: &mut (impl AsyncWrite + Unpin),
    request_id: u64,
    session: &Session,
) -> Result<(), newerdb_protocol::ProtocolError> {
    let transaction_state = match session.transaction_status() {
        None => TransactionState::Idle,
        Some(TransactionStatus::Active) => TransactionState::InTransaction,
        Some(TransactionStatus::Failed) => TransactionState::Failed,
    };
    write_frame(
        stream,
        &Frame::new(request_id, Message::Ready { transaction_state }),
    )
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_config(
        listen: &str,
        allow_insecure_remote: bool,
        max_connections: usize,
        tls_cert: Option<&str>,
        tls_key: Option<&str>,
    ) -> Config {
        Config {
            server: ServerConfig {
                listen: listen.to_owned(),
                allow_insecure_remote,
                metrics_listen: "127.0.0.1:7433".to_owned(),
                max_connections,
                client_read_timeout_seconds: default_client_read_timeout_seconds(),
            },
            storage: StorageConfig {
                backend: "fs".to_owned(),
                root: "/tmp/newerdbd-test-storage".to_owned(),
                bucket: None,
                region: "us-east-1".to_owned(),
                endpoint: None,
            },
            security: SecurityConfig {
                tls_cert: tls_cert.map(PathBuf::from),
                tls_key: tls_key.map(PathBuf::from),
                tls_client_ca: None,
                tls_min_version: TlsMinimumVersion::default(),
            },
        }
    }

    #[test]
    fn cancellation_registry_requires_an_exact_token_match() {
        let registry: CancellationRegistry = Arc::new(RwLock::new(HashMap::new()));
        let cancellation = Cancellation {
            token: [0x11; 16],
            cancelled: Arc::new(AtomicBool::new(false)),
            notify: Arc::new(Notify::new()),
        };
        write_registry(&registry).insert(42, cancellation.clone());

        let wrong_token = [0x12; 16];
        let found = read_registry(&registry).get(&42).cloned();
        assert!(found.is_some());
        if let Some(found) = found
            && cancellation_token_matches(&found.token, &wrong_token)
        {
            found.cancelled.store(true, Ordering::Release);
        }
        assert!(!cancellation.cancelled.load(Ordering::Acquire));

        let found = read_registry(&registry).get(&42).cloned();
        assert!(found.is_some());
        if let Some(found) = found
            && cancellation_token_matches(&found.token, &cancellation.token)
        {
            found.cancelled.store(true, Ordering::Release);
        }
        assert!(cancellation.cancelled.load(Ordering::Acquire));
    }

    #[test]
    fn config_rejects_remote_plaintext_unless_explicitly_allowed() {
        let config = test_config("0.0.0.0:7432", false, 1, None, None);
        assert!(validate_config(&config).is_err());

        let config = test_config("0.0.0.0:7432", true, 1, None, None);
        assert!(validate_config(&config).is_ok());

        let config = test_config(
            "0.0.0.0:7432",
            false,
            1,
            Some("server.crt"),
            Some("server.key"),
        );
        assert!(validate_config(&config).is_ok());
    }

    #[test]
    fn config_validates_connection_bounds_and_tls_pairing() {
        for max_connections in [0, 257] {
            let config = test_config("127.0.0.1:7432", false, max_connections, None, None);
            assert!(validate_config(&config).is_err());
        }
        for max_connections in [1, 256] {
            let config = test_config("127.0.0.1:7432", false, max_connections, None, None);
            assert!(validate_config(&config).is_ok());
        }

        let config = SecurityConfig {
            tls_cert: Some(PathBuf::from("server.crt")),
            tls_key: None,
            tls_client_ca: None,
            tls_min_version: TlsMinimumVersion::default(),
        };
        assert!(load_tls_acceptor(&config).is_err());
    }

    #[test]
    fn active_connection_raii_decrements_active_gauge() {
        let observability = Observability::new();
        observability.active_connections.store(1, Ordering::Relaxed);
        {
            let _connection = ActiveConnection {
                observability: observability.clone(),
            };
        }
        assert_eq!(observability.active_connections.load(Ordering::Relaxed), 0);
    }

    fn record_failures(limiter: &AuthLimiter, address: IpAddr, username: &str, now: Instant) {
        for _ in 0..AUTH_MAX_FAILURES {
            assert!(limiter.is_allowed(address, username, now));
            limiter.record_failure(address, username, now);
        }
    }

    #[test]
    fn auth_limiter_blocks_on_fifth_failure_and_isolates_identity() {
        let limiter = AuthLimiter::default();
        let now = Instant::now();
        let address = "192.0.2.10".parse().expect("test address");

        for _ in 0..4 {
            assert!(limiter.is_allowed(address, "Admin", now));
            limiter.record_failure(address, "Admin", now);
        }
        assert!(limiter.is_allowed(address, "admin", now));
        limiter.record_failure(address, "admin", now);
        assert!(!limiter.is_allowed(address, "ADMIN", now));
        assert!(limiter.is_allowed("192.0.2.11".parse().unwrap(), "admin", now));
        assert!(limiter.is_allowed(address, "other-user", now));
    }

    #[test]
    fn auth_limiter_success_clears_failures_and_window_reopens_identity() {
        let limiter = AuthLimiter::default();
        let now = Instant::now();
        let address = "192.0.2.20".parse().expect("test address");

        for _ in 0..4 {
            limiter.record_failure(address, "admin", now);
        }
        limiter.record_success(address, "ADMIN");
        record_failures(&limiter, address, "admin", now);
        assert!(!limiter.is_allowed(address, "admin", now));
        let after_window = now
            .checked_add(AUTH_FAILURE_WINDOW)
            .expect("test instant should have room for one window");
        assert!(limiter.is_allowed(address, "admin", after_window));
    }

    #[test]
    fn auth_limiter_capacity_is_fail_closed_and_bounded() {
        let limiter = AuthLimiter::default();
        let now = Instant::now();
        let address = "192.0.2.30".parse().expect("test address");

        for index in 0..AUTH_MAX_TRACKED_IDENTITIES {
            limiter.record_failure(address, &format!("user-{index}"), now);
        }
        assert_eq!(
            limiter
                .failures
                .lock()
                .expect("limiter mutex should not be poisoned")
                .len(),
            AUTH_MAX_TRACKED_IDENTITIES
        );
        let overflow_user = "new-user";
        assert!(!limiter.is_allowed(address, overflow_user, now));
        limiter.record_failure(address, overflow_user, now);
        assert_eq!(
            limiter
                .failures
                .lock()
                .expect("limiter mutex should not be poisoned")
                .len(),
            AUTH_MAX_TRACKED_IDENTITIES
        );
    }
}
