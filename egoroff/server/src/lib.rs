#![warn(unused_extern_crates)]
#![warn(clippy::unwrap_in_result)]
#![warn(clippy::unwrap_used)]
#![allow(clippy::missing_errors_doc)]

use anyhow::{Context, Result, anyhow};
use axum::Router;

use kernel::graph::{SiteGraph, SiteSection};
use std::env;
use std::sync::Arc;
use std::{fs::File, io::BufReader};
use std::{net::SocketAddr, path::PathBuf};
use tokio::signal;
use tracing_subscriber::prelude::__tracing_subscriber_SubscriberExt;
use tracing_subscriber::util::SubscriberInitExt;

mod atom;
mod auth;
mod body;
mod domain;
mod file_store;
mod handlers;
mod indie;
mod micropub;
mod rest;
mod search_index;
mod sitemap;

pub use search_index::{ReindexOutcome, reindex};

pub const SESSIONS_DATABASE: &str = "egoroff_sessions.db";

static BASE_PATH: std::sync::LazyLock<PathBuf> = std::sync::LazyLock::new(base_path);
static SITE_MAP: std::sync::LazyLock<Option<SiteSection>> = std::sync::LazyLock::new(make_site_map);

pub struct ServerConfig {
    pub http_port: u16,
    pub store_uri: String,
    pub certs_path: String,
    pub data_path: PathBuf,
}

impl ServerConfig {
    pub fn from_env() -> Result<Self> {
        let http_port = env::var("EGOROFF_HTTP_PORT")
            .unwrap_or_else(|_| String::from("4200"))
            .parse::<u16>()
            .context("EGOROFF_HTTP_PORT must be a valid port number (0–65535)")?;

        Ok(Self {
            http_port,
            store_uri: env::var("EGOROFF_STORE_URI").unwrap_or_default(),
            certs_path: env::var("EGOROFF_CERT_DIR").unwrap_or_default(),
            data_path: data_path()?,
        })
    }
}

fn data_path() -> Result<PathBuf> {
    if let Some(path) = env::var_os("EGOROFF_DATA_DIR") {
        Ok(PathBuf::from(path))
    } else {
        env::current_dir().context("Cannot determine current directory for data path")
    }
}

fn base_path() -> PathBuf {
    if let Ok(d) = env::var("EGOROFF_HOME_DIR") {
        PathBuf::from(d)
    } else {
        env::current_dir().unwrap_or_else(|e| {
            tracing::warn!("Cannot determine current dir for base path: {e}");
            PathBuf::default()
        })
    }
}

fn make_site_map() -> Option<SiteSection> {
    match read_site_map(&BASE_PATH) {
        Ok(root) => Some(root),
        Err(e) => {
            tracing::error!("{e:#}");
            None
        }
    }
}

fn read_site_map(base_path: &std::path::Path) -> Result<SiteSection> {
    let path = base_path.join("static/map.json");
    let file = File::open(&path).with_context(|| format!("Cannot open {}", path.display()))?;
    serde_json::from_reader(BufReader::new(file))
        .with_context(|| format!("Cannot read site sections from {}", path.display()))
}

pub async fn run() -> Result<()> {
    tracing_subscriber::registry()
        .with(tracing_subscriber::EnvFilter::new(
            std::env::var("RUST_LOG")
                .unwrap_or_else(|_| "server=debug,axum=debug,hyper=info,tower=debug".into()),
        ))
        .with(tracing_subscriber::fmt::layer())
        .init();

    let cfg = ServerConfig::from_env()?;

    tracing::debug!("Base path {}", BASE_PATH.display());
    tracing::debug!("Data path {}", cfg.data_path.display());

    let root = SITE_MAP
        .as_ref()
        .ok_or(anyhow!("Site root cannot be created"))?;
    let site_graph = Arc::new(SiteGraph::new(root));

    let app = rest::create_routes(
        &BASE_PATH,
        site_graph,
        &cfg.data_path,
        file_store::FileStore::new(&cfg.store_uri),
        cfg.certs_path,
    )
    .context("Routes creation error")?;
    search_index::warn_if_unready(&cfg.data_path.join(kernel::sqlite::DATABASE));

    http_server(cfg.http_port, app)
        .await
        .context("Failed to start http server")
}

async fn http_server(port: u16, app: Router) -> Result<()> {
    let listen_socket = SocketAddr::from(([0, 0, 0, 0], port));
    let listener = tokio::net::TcpListener::bind(listen_socket)
        .await
        .with_context(|| format!("Failed to bind to port {port}"))?;

    axum::serve(listener, app)
        .with_graceful_shutdown(shutdown_signal())
        .await
        .context("Server error")
}

async fn shutdown_signal() {
    #[cfg(unix)]
    let terminate = async {
        signal::unix::signal(signal::unix::SignalKind::terminate())
            .expect("failed to install signal handler")
            .recv()
            .await;
        tracing::info!("terminate signal received in task, starting graceful shutdown");
    };

    #[cfg(unix)]
    let quit = async {
        signal::unix::signal(signal::unix::SignalKind::quit())
            .expect("failed to install signal handler")
            .recv()
            .await;
        tracing::info!("quit signal received in task, starting graceful shutdown");
    };

    #[cfg(unix)]
    let interrupt = async {
        signal::unix::signal(signal::unix::SignalKind::interrupt())
            .expect("failed to install signal handler")
            .recv()
            .await;
        tracing::info!("interrupt signal received in task, starting graceful shutdown");
    };

    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();

    #[cfg(not(unix))]
    let quit = std::future::pending::<()>();

    #[cfg(not(unix))]
    let interrupt = async {
        signal::ctrl_c()
            .await
            .expect("failed to install Ctrl+C handler");
        tracing::info!("ctrl_c signal received in task, starting graceful shutdown");
    };

    tokio::select! {
        () = terminate => {},
        () = quit => {},
        () = interrupt => {},
    }
}
