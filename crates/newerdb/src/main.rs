use std::{
    collections::BTreeSet,
    env,
    fs::File,
    io::{BufReader, Write},
    path::PathBuf,
    sync::Arc,
};

use anyhow::{Context, Result, bail};
use clap::{Parser, Subcommand};
use newerdb_engine::{BootstrapIdentity, Engine};
use newerdb_protocol::{ClientConnection, Message, Value};
use newerdb_storage::{
    DatabaseStore, FsStorageConfig, GarbageCollector, InstanceDescriptor, InstanceStore, Manifest,
    S3StorageConfig, SnapshotRetentionPolicy, SnapshotStore, Storage,
    StorageConfig as KernelStorageConfig, SystemStore, build_storage,
};
use tokio::{
    io::{AsyncBufReadExt, AsyncRead, AsyncWrite},
    net::TcpStream,
};
use tokio_rustls::TlsConnector;

#[derive(Debug, Parser)]
#[command(version, about = "NewerDB SQL and administration client")]
struct Args {
    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Subcommand)]
enum Command {
    Sql(SqlArgs),
    Admin(AdminArgs),
}

#[derive(Debug, clap::Args)]
struct AdminArgs {
    #[command(subcommand)]
    command: AdminCommand,
}

#[derive(Debug, Subcommand)]
enum AdminCommand {
    Init(InitArgs),
    Check(StorageArgs),
    Compact(CompactArgs),
    Snapshot(SnapshotArgs),
    Restore(RestoreArgs),
}

#[derive(Debug, clap::Args)]
struct InitArgs {
    #[command(flatten)]
    storage: StorageArgs,
    #[arg(long)]
    instance_id: Option<String>,
}

#[derive(Debug, clap::Args)]
struct CompactArgs {
    #[command(flatten)]
    storage: StorageArgs,
    #[arg(long, default_value_t = 86_400)]
    gc_grace_seconds: u64,
}

#[derive(Debug, clap::Args)]
struct SnapshotArgs {
    #[command(subcommand)]
    command: SnapshotCommand,
}

#[derive(Debug, Subcommand)]
enum SnapshotCommand {
    Create(StorageArgs),
    List(StorageArgs),
    Prune(SnapshotPruneArgs),
}

#[derive(Debug, clap::Args)]
struct SnapshotPruneArgs {
    #[command(flatten)]
    storage: StorageArgs,
    #[arg(long, default_value_t = 7)]
    keep_last: usize,
    #[arg(long, default_value_t = 30 * 24 * 60 * 60)]
    max_age_seconds: u64,
}

#[derive(Debug, clap::Args)]
struct RestoreArgs {
    #[command(flatten)]
    storage: StorageArgs,
    #[arg(long)]
    snapshot: String,
    #[arg(long)]
    target_prefix: String,
}

#[derive(Debug, Clone, clap::Args)]
struct StorageArgs {
    #[arg(long, env = "NEWERDB_STORAGE_BACKEND", default_value = "s3")]
    backend: String,
    #[arg(long, env = "NEWERDB_STORAGE_ROOT")]
    root: PathBuf,
    #[arg(long, env = "NEWERDB_S3_BUCKET")]
    bucket: Option<String>,
    #[arg(long, env = "NEWERDB_S3_ENDPOINT")]
    endpoint: Option<String>,
    #[arg(long, env = "AWS_REGION", default_value = "us-east-1")]
    region: String,
}

#[derive(Debug, clap::Args)]
struct SqlArgs {
    #[arg(long)]
    url: Option<String>,
    #[arg(long, default_value = "127.0.0.1")]
    host: String,
    #[arg(long, default_value_t = 7432)]
    port: u16,
    #[arg(long, default_value = "NEWERDB")]
    database: String,
    #[arg(long, env = "NEWERDB_USER", default_value = "ADMIN")]
    username: String,
    #[arg(long)]
    tls: bool,
    #[arg(long, env = "NEWERDB_TLS_CA")]
    tls_ca: Option<PathBuf>,
    #[arg(long, env = "NEWERDB_TLS_SERVER_NAME")]
    tls_server_name: Option<String>,
    #[arg(long, env = "NEWERDB_TLS_CERT")]
    tls_cert: Option<PathBuf>,
    #[arg(long, env = "NEWERDB_TLS_KEY")]
    tls_key: Option<PathBuf>,
    #[arg(short = 'c', long)]
    command: Option<String>,
}

#[tokio::main]
async fn main() -> Result<()> {
    match Args::parse().command {
        Command::Sql(args) => run_sql(args).await,
        Command::Admin(args) => run_admin(args).await,
    }
}

#[allow(clippy::too_many_lines)]
async fn run_admin(args: AdminArgs) -> Result<()> {
    match args.command {
        AdminCommand::Init(args) => {
            let storage = build_storage(&args.storage.kernel_config()?)?;
            storage.verify_runtime_semantics().await?;
            let instance_id = args
                .instance_id
                .unwrap_or_else(|| format!("newerdb-{:016x}", rand::random::<u64>()));
            let descriptor = InstanceDescriptor::new(instance_id);
            InstanceStore::from_storage(storage)
                .init(descriptor.clone())
                .await?;
            println!(
                "initialized {} format-v{}",
                descriptor.instance_id, descriptor.format_version
            );
            Ok(())
        }
        AdminCommand::Check(storage) => {
            let storage = build_storage(&storage.kernel_config()?)?;
            storage.verify_runtime_semantics().await?;
            let instance = InstanceStore::from_storage(storage.clone()).load().await?;
            let recovery = SystemStore::from_storage(storage.clone()).recover().await?;
            if let Some(manifest) = &recovery.manifest {
                check_manifest_files(&storage, manifest).await?;
            }
            let databases = check_databases(&storage).await?;
            println!(
                "ok instance={} format-v{} system-sequence={} fencing-epoch={} databases={databases}",
                instance.instance_id,
                instance.format_version,
                recovery.head.sequence,
                recovery.head.fencing_epoch
            );
            Ok(())
        }
        AdminCommand::Compact(args) => {
            let storage = build_storage(&args.storage.kernel_config()?)?;
            let garbage_storage = storage.clone();
            let node_id = format!("admin-compact-{:016x}", rand::random::<u64>());
            let engine =
                Arc::new(Engine::recover(storage, &node_id, BootstrapIdentity::default()).await?);
            run_compaction(engine).await?;
            let garbage = GarbageCollector::from_storage(garbage_storage)
                .collect(std::time::Duration::from_secs(args.gc_grace_seconds))
                .await?;
            let deleted_bytes = garbage
                .deleted
                .iter()
                .map(|object| object.size_bytes)
                .sum::<u64>();
            println!(
                "compaction checkpoint completed; gc-candidates={} gc-deleted={} gc-bytes={deleted_bytes}",
                garbage.candidates.len(),
                garbage.deleted.len()
            );
            Ok(())
        }
        AdminCommand::Snapshot(SnapshotArgs { command }) => match command {
            SnapshotCommand::Create(args) => {
                let storage = build_storage(&args.kernel_config()?)?;
                storage.verify_runtime_semantics().await?;
                let snapshot = SnapshotStore::from_storage(storage).create(None).await?;
                println!(
                    "created snapshot={} instance={} databases={} objects={}",
                    snapshot.snapshot_id,
                    snapshot.instance_id,
                    snapshot.database_heads.len(),
                    snapshot.objects.len()
                );
                Ok(())
            }
            SnapshotCommand::List(args) => {
                let storage = build_storage(&args.kernel_config()?)?;
                storage.verify_runtime_semantics().await?;
                for snapshot in SnapshotStore::from_storage(storage).list().await? {
                    println!(
                        "{}\t{}\t{}\t{}\t{}",
                        snapshot.snapshot_id,
                        snapshot.instance_id,
                        snapshot.created_at_ms,
                        snapshot.database_heads.len(),
                        snapshot.objects.len()
                    );
                }
                Ok(())
            }
            SnapshotCommand::Prune(args) => {
                let storage = build_storage(&args.storage.kernel_config()?)?;
                storage.verify_runtime_semantics().await?;
                let policy = SnapshotRetentionPolicy::new(
                    args.keep_last,
                    Some(std::time::Duration::from_secs(args.max_age_seconds)),
                )?;
                let report = SnapshotStore::from_storage(storage).prune(policy).await?;
                println!(
                    "snapshot retention completed; retained={} deleted={}",
                    report.retained.len(),
                    report.deleted.len()
                );
                for snapshot_id in report.deleted {
                    println!("deleted\t{snapshot_id}");
                }
                Ok(())
            }
        },
        AdminCommand::Restore(args) => {
            if args.storage.root.to_string_lossy() == args.target_prefix {
                bail!("restore target prefix must differ from the source prefix");
            }
            let source = build_storage(&args.storage.kernel_config()?)?;
            source.verify_runtime_semantics().await?;
            let target = build_storage(&args.storage.kernel_config_at(&args.target_prefix)?)?;
            target.verify_runtime_semantics().await?;
            let snapshot = SnapshotStore::from_storage(source)
                .restore(&args.snapshot, &target)
                .await?;
            println!(
                "restored snapshot={} instance={} target-prefix={}",
                snapshot.snapshot_id, snapshot.instance_id, args.target_prefix
            );
            Ok(())
        }
    }
}

async fn check_databases(storage: &Storage) -> Result<usize> {
    let mut database_ids = BTreeSet::new();
    for entry in storage
        .operator()
        .list_with("databases/")
        .recursive(true)
        .await?
    {
        let remainder = entry
            .path()
            .strip_prefix("databases/")
            .unwrap_or(entry.path())
            .trim_matches('/');
        if let Some(database_id) = remainder.split('/').next()
            && !database_id.is_empty()
        {
            database_ids.insert(database_id.to_owned());
        }
    }
    for database_id in &database_ids {
        let recovery = DatabaseStore::from_storage(storage.clone(), database_id)?
            .recover()
            .await?;
        if let Some(manifest) = &recovery.manifest {
            check_manifest_files(storage, manifest).await?;
        }
    }
    Ok(database_ids.len())
}

async fn check_manifest_files(storage: &Storage, manifest: &Manifest) -> Result<()> {
    for file in &manifest.files {
        let metadata = storage
            .operator()
            .stat(&file.key)
            .await
            .with_context(|| format!("manifest references missing SST {}", file.key))?;
        if !metadata.is_file() || metadata.content_length() != file.size_bytes {
            bail!("manifest SST size or type mismatch at {}", file.key);
        }
    }
    for file in &manifest.index_files {
        let metadata = storage
            .operator()
            .stat(&file.key)
            .await
            .with_context(|| format!("manifest references missing index SST {}", file.key))?;
        if !metadata.is_file() || metadata.content_length() != file.size_bytes {
            bail!("manifest index SST size or type mismatch at {}", file.key);
        }
    }
    Ok(())
}

async fn run_compaction(engine: Arc<Engine>) -> Result<()> {
    let (stop, mut stopped) = tokio::sync::oneshot::channel();
    let renewal_engine = engine.clone();
    let renewal = tokio::spawn(async move {
        let mut interval = tokio::time::interval(newerdb_storage::LEASE_RENEW);
        interval.tick().await;
        loop {
            tokio::select! {
                _ = &mut stopped => return Ok::<(), newerdb_engine::EngineError>(()),
                _ = interval.tick() => renewal_engine.renew_lease().await.map(|_| ())?,
            }
        }
    });
    let checkpoint = engine.compact_all().await;
    let _ = stop.send(());
    let renewal = renewal.await.context("compaction lease renewal task")?;
    engine.fence().await;
    checkpoint?;
    renewal?;
    Ok(())
}

impl StorageArgs {
    fn kernel_config(&self) -> Result<KernelStorageConfig> {
        self.kernel_config_at(&self.root.to_string_lossy())
    }

    fn kernel_config_at(&self, root: &str) -> Result<KernelStorageConfig> {
        match self.backend.as_str() {
            "fs" => Ok(KernelStorageConfig::Fs(FsStorageConfig::new(root))),
            "s3" => {
                let bucket = self
                    .bucket
                    .clone()
                    .context("--bucket or NEWERDB_S3_BUCKET is required for s3")?;
                let mut config = S3StorageConfig::new(bucket)
                    .with_root(root)
                    .with_region(&self.region);
                config.endpoint.clone_from(&self.endpoint);
                config.access_key_id = env::var("AWS_ACCESS_KEY_ID").ok();
                config.secret_access_key = env::var("AWS_SECRET_ACCESS_KEY").ok();
                Ok(KernelStorageConfig::S3(config))
            }
            _ => bail!("storage backend must be s3 or fs"),
        }
    }
}

async fn run_sql(mut args: SqlArgs) -> Result<()> {
    if let Some(url) = args.url.take() {
        apply_connection_url(&url, &mut args)?;
    }
    let address = format!("{}:{}", args.host, args.port);
    let stream = TcpStream::connect(&address)
        .await
        .with_context(|| format!("connect to {address}"))?;
    if args.tls {
        let mut roots = rustls::RootCertStore::empty();
        roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
        if let Some(path) = &args.tls_ca {
            let mut reader = BufReader::new(
                File::open(path).with_context(|| format!("open TLS CA {}", path.display()))?,
            );
            let certificates = rustls_pemfile::certs(&mut reader)
                .collect::<std::result::Result<Vec<_>, _>>()
                .with_context(|| format!("parse TLS CA {}", path.display()))?;
            if certificates.is_empty() {
                bail!("TLS CA file contains no certificates");
            }
            for certificate in certificates {
                roots
                    .add(certificate)
                    .context("add certificate to TLS root store")?;
            }
        }
        let builder = rustls::ClientConfig::builder().with_root_certificates(roots);
        let config = match (&args.tls_cert, &args.tls_key) {
            (Some(cert_path), Some(key_path)) => {
                let mut cert_reader = BufReader::new(File::open(cert_path).with_context(|| {
                    format!("open TLS client certificate {}", cert_path.display())
                })?);
                let certificates = rustls_pemfile::certs(&mut cert_reader)
                    .collect::<std::result::Result<Vec<_>, _>>()
                    .with_context(|| {
                        format!("parse TLS client certificate {}", cert_path.display())
                    })?;
                if certificates.is_empty() {
                    bail!("TLS client certificate file contains no certificates");
                }
                let private_key = rustls_pemfile::private_key(&mut BufReader::new(
                    File::open(key_path).with_context(|| {
                        format!("open TLS client private key {}", key_path.display())
                    })?,
                ))
                .with_context(|| format!("parse TLS client private key {}", key_path.display()))?
                .context("TLS client private key file contains no supported key")?;
                builder
                    .with_client_auth_cert(certificates, private_key)
                    .context("build mTLS client configuration")?
            }
            (None, None) => builder.with_no_client_auth(),
            _ => bail!("--tls-cert and --tls-key must be configured together"),
        };
        let server_name = rustls::pki_types::ServerName::try_from(
            args.tls_server_name
                .clone()
                .unwrap_or_else(|| args.host.clone()),
        )
        .context("host is not a valid TLS server name")?;
        let stream = TlsConnector::from(Arc::new(config))
            .connect(server_name, stream)
            .await
            .context("TLS handshake")?;
        return run_session(stream, args).await;
    }
    if args.tls_cert.is_some() || args.tls_key.is_some() {
        bail!("TLS client certificates require --tls or a newerdbs:// URL");
    }
    run_session(stream, args).await
}

fn apply_connection_url(url: &str, args: &mut SqlArgs) -> Result<()> {
    let (scheme, address) = url
        .split_once("://")
        .context("connection URL must start with newerdb:// or newerdbs://")?;
    args.tls = match scheme {
        "newerdb" => args.tls,
        "newerdbs" => true,
        _ => bail!("connection URL must use newerdb:// or newerdbs://"),
    };
    let (authority, database) = address.split_once('/').unwrap_or((address, "NEWERDB"));
    if database.is_empty() || database.contains('/') {
        bail!("connection URL must contain at most one database path segment");
    }
    let (host, port) = authority
        .rsplit_once(':')
        .map_or((authority, None), |(host, port)| (host, Some(port)));
    if host.is_empty() {
        bail!("connection URL host is empty");
    }
    host.clone_into(&mut args.host);
    if let Some(port) = port {
        args.port = port.parse().context("connection URL port is invalid")?;
    }
    database.clone_into(&mut args.database);
    Ok(())
}

async fn run_session<S>(stream: S, args: SqlArgs) -> Result<()>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let mut client = ClientConnection::new(stream);
    let password = env::var("NEWERDB_PASSWORD").ok();
    client
        .handshake(
            "newerdb-cli",
            args.database,
            args.username,
            password.as_deref(),
        )
        .await
        .context("protocol handshake")?;

    if let Some(sql) = args.command {
        print_messages(client.query(sql).await?)?;
        return Ok(());
    }

    let mut input = tokio::io::BufReader::new(tokio::io::stdin()).lines();
    loop {
        print!("newerdb> ");
        std::io::stdout().flush()?;
        let Some(line) = input.next_line().await? else {
            break;
        };
        let line = line.trim();
        if line.eq_ignore_ascii_case("\\q") || line.eq_ignore_ascii_case("quit") {
            break;
        }
        if line.is_empty() {
            continue;
        }
        print_messages(client.query(line).await?)?;
    }
    Ok(())
}

fn print_messages(messages: Vec<Message>) -> Result<()> {
    let mut columns = Vec::new();
    for message in messages {
        match message {
            Message::RowDescription {
                columns: description,
            } => {
                columns = description.into_iter().map(|column| column.name).collect();
                println!("{}", columns.join("\t"));
            }
            Message::DataBatch { rows } => {
                for row in rows {
                    let rendered: Vec<String> = row.iter().map(render_value).collect();
                    if !columns.is_empty() && rendered.len() != columns.len() {
                        bail!("server returned a row with an unexpected column count");
                    }
                    println!("{}", rendered.join("\t"));
                }
            }
            Message::CommandComplete { tag, affected_rows } => {
                println!("{tag} {affected_rows}");
            }
            Message::Error(error) => {
                eprintln!("ERROR {}: {}", error.sqlstate, error.message);
            }
            Message::Notice { message } => eprintln!("NOTICE: {message}"),
            Message::Ready { .. } => {}
            other => bail!("unexpected server message: {other:?}"),
        }
    }
    Ok(())
}

fn render_value(value: &Value) -> String {
    match value {
        Value::Null => "NULL".to_owned(),
        Value::Boolean(value) => value.to_string(),
        Value::SmallInt(value) => value.to_string(),
        Value::Integer(value) => value.to_string(),
        Value::BigInt(value) => value.to_string(),
        Value::Decimal(value)
        | Value::Text(value)
        | Value::Date(value)
        | Value::Time(value)
        | Value::Timestamp(value)
        | Value::Interval(value)
        | Value::Json(value) => value.clone(),
        Value::Real(value) => value.to_string(),
        Value::Double(value) => value.to_string(),
        Value::Binary(value) => format!("\\x{}", hex_encode(value)),
        Value::Uuid(value) => value.to_string(),
    }
}

fn hex_encode(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut output = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        output.push(char::from(HEX[usize::from(byte >> 4)]));
        output.push(char::from(HEX[usize::from(byte & 0x0f)]));
    }
    output
}
