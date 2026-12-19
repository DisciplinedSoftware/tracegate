//! The optional Tracegate publication service: see the library for what it does and does not do.

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;

use clap::{Parser, Subcommand};
use tracegate_share::{Config, Share, router};

#[derive(Parser)]
#[command(name = "tracegate-share", version, about = "Keeps what Tracegate desktops publish and shows it read-only.")]
struct Cli {
    /// Where published revisions are kept. Never a desktop's workspace.
    #[arg(long, env = "TRACEGATE_SHARE_DATA_DIR", default_value = "tracegate-share-data", global = true)]
    data_dir: PathBuf,
    #[arg(long, env = "TRACEGATE_SHARE_ADDR", default_value = "127.0.0.1:8790")]
    addr: SocketAddr,
    /// The most bytes kept, objects and uploads in progress together (e.g. 10G). Unlimited by default.
    #[arg(long, env = "TRACEGATE_SHARE_MAX_BYTES")]
    max_bytes: Option<String>,
    /// The built viewer (the `dist` folder of the frontend, with viewer.html).
    #[arg(long, env = "TRACEGATE_SHARE_VIEWER_DIR")]
    viewer_dir: Option<PathBuf>,
    /// The address people reach the service at. When it is https, session cookies are marked Secure.
    /// Put the service behind HTTPS whenever it is reached from another machine.
    #[arg(long, env = "TRACEGATE_SHARE_PUBLIC_URL")]
    public_url: Option<String>,
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Subcommand)]
enum Command {
    /// Publishers: the desktops that may publish here.
    Publisher {
        #[command(subcommand)]
        action: PublisherAction,
    },
    /// The projects published here, for the operator.
    Projects,
}

#[derive(Subcommand)]
enum PublisherAction {
    /// A new publisher. Its credential is shown once: give it to the desktop (it keeps it in the
    /// system's credential store).
    Add {
        name: String,
    },
    List,
    /// It can no longer publish. What it published stays.
    Revoke {
        id: String,
    },
}

fn parse_size(text: &str) -> anyhow::Result<u64> {
    let t = text.trim().to_ascii_uppercase();
    let (digits, factor) = match t.chars().last() {
        Some('K') => (&t[..t.len() - 1], 1u64 << 10),
        Some('M') => (&t[..t.len() - 1], 1 << 20),
        Some('G') => (&t[..t.len() - 1], 1 << 30),
        Some('T') => (&t[..t.len() - 1], 1 << 40),
        _ => (t.as_str(), 1),
    };
    Ok(digits.trim().parse::<u64>()? * factor)
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "tracegate_share=info".into()))
        .init();
    let cli = Cli::parse();
    let share = Share::open(Config {
        data_dir: cli.data_dir.clone(),
        max_bytes: cli.max_bytes.as_deref().map(parse_size).transpose()?,
        viewer_dir: cli.viewer_dir.clone(),
        secure_cookies: cli.public_url.as_deref().is_some_and(|u| u.starts_with("https://")),
    })?;
    match cli.command {
        Some(Command::Publisher { action: PublisherAction::Add { name } }) => {
            let (id, token) = share.add_publisher(&name)?;
            println!("publisher {id}\ncredential (shown once): {token}");
            return Ok(());
        }
        Some(Command::Publisher { action: PublisherAction::List }) => {
            for p in share.list_publishers()? {
                println!("{p}");
            }
            return Ok(());
        }
        Some(Command::Publisher { action: PublisherAction::Revoke { id } }) => {
            println!("{}", if share.revoke_publisher(&id)? { "revoked" } else { "no such publisher, or revoked already" });
            return Ok(());
        }
        Some(Command::Projects) => {
            for p in tracegate_share::list_projects(&share)? {
                println!("{p}");
            }
            return Ok(());
        }
        None => {}
    }
    let listener = tokio::net::TcpListener::bind(cli.addr).await?;
    tracing::info!("publication service at http://{}, data in {}", listener.local_addr()?, cli.data_dir.display());
    axum::serve(listener, router(Arc::new(share)))
        .with_graceful_shutdown(async {
            // Ctrl-C, or (on Unix) asked to stop: by the desktop that started it, at a logout.
            #[cfg(unix)]
            if let Ok(mut terminate) = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
                tokio::select! {
                    _ = tokio::signal::ctrl_c() => {}
                    _ = terminate.recv() => {}
                }
                return;
            }
            let _ = tokio::signal::ctrl_c().await;
        })
        .await?;
    Ok(())
}
