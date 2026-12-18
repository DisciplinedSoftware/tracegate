//! The optional Tracegate publication service.
//!
//! It keeps what desktops publish and shows it read-only. It has no workflow runtime: it does
//! not depend on the `tracegate` crate, so it cannot evaluate a definition, run a command,
//! fire a timer or create a job (tests/boundary.rs keeps it that way). This first version only
//! answers who it is; receiving publications and serving viewers come with their own slices.

use std::net::SocketAddr;
use std::path::PathBuf;

use axum::{Json, Router, routing::get};
use clap::Parser;

#[derive(Parser)]
#[command(name = "tracegate-share", version, about = "Keeps what Tracegate desktops publish and shows it read-only.")]
struct Cli {
    /// Where published revisions are kept. Never a desktop's workspace.
    #[arg(long, env = "TRACEGATE_SHARE_DATA_DIR", default_value = "tracegate-share-data")]
    data_dir: PathBuf,
    #[arg(long, env = "TRACEGATE_SHARE_ADDR", default_value = "127.0.0.1:8790")]
    addr: SocketAddr,
}

fn health() -> tracegate_types::Health {
    tracegate_types::Health {
        status: "ok".into(),
        name: "tracegate".into(),
        role: "share".into(),
        version: env!("CARGO_PKG_VERSION").into(),
        schema_version: tracegate_types::SCHEMA_VERSION,
    }
}

pub fn router() -> Router {
    Router::new().route("/api/health", get(|| async { Json(health()) }))
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "tracegate_share=info".into()))
        .init();
    let cli = Cli::parse();
    if cli.data_dir.join("workspace.json").exists() {
        anyhow::bail!("{} is a desktop's workspace; the publication service keeps its own data", cli.data_dir.display());
    }
    std::fs::create_dir_all(&cli.data_dir)?;
    let listener = tokio::net::TcpListener::bind(cli.addr).await?;
    tracing::info!("publication service at http://{}, data in {}", listener.local_addr()?, cli.data_dir.display());
    axum::serve(listener, router()).await?;
    Ok(())
}
