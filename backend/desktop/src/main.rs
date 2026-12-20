//! `tracegate`: the desktop without a window of its own (see the library), and its commands:
//! MCP on stdio, `verify`, `seed` and the rest. It shows the UI in the browser. The app with a
//! window and a tray icon is `tracegate-app` (backend/app), which runs the same desktop.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use clap::{Parser, Subcommand};
use tracegate::db::{App, StoreBusy};
use tracegate::owner::OwnerClient;
use tracegate_desktop::{DesktopArgs, Host, default_data_dir, desktop, seed};

#[derive(Parser)]
#[command(name = "tracegate", version, about = "Map a process, track items through its gates, keep the trace.")]
struct Cli {
    /// Where the workspace is kept: its database, documents and evidence. Default: Tracegate's
    /// folder in this user's application data.
    #[arg(long, env = "TRACEGATE_DATA_DIR", global = true)]
    data_dir: Option<PathBuf>,
    #[command(subcommand)]
    command: Option<Command>,
    #[command(flatten)]
    desktop: DesktopArgs,
}

#[derive(Subcommand)]
enum Command {
    /// MCP on stdin/stdout for clients that start a program. It works through the Tracegate
    /// that runs this workspace, which must be started first.
    Mcp {
        /// Work as this conversation of the desktop's chat: each change waits for the person
        /// there. Given by the desktop to the agent it starts (GitHub Copilot).
        #[arg(long)]
        chat: Option<String>,
    },
    /// Add the example templates when they are missing. Needs the workspace not to be running.
    Seed,
    /// Remove every person's key (passkeys, security keys), revoke their recovery codes and stop
    /// asking for touches: the last way back when every key is lost. Needs the workspace not to be
    /// running. The journal keeps that it was done, and from here.
    ResetKeys,
    /// Print a one-time link that signs a browser on another machine in, when the Tracegate that runs
    /// this workspace answers other machines (--remote). It works once, within two minutes.
    SignInLink,
    /// Print the OpenAPI description of the local REST API.
    Openapi,
    /// Check a proof: a run's proof bundle (exported from its page), or a copy of a workspace's
    /// database (tracegate.db) or its folder. Says where something was changed, removed, moved or
    /// added. Needs no running Tracegate. Exits with 1 when the proof does not hold.
    Verify {
        /// The bundle (.json), the database, or the workspace folder.
        path: PathBuf,
        /// The journal heads the publication service kept (as the viewer offers them): also show
        /// that the history was not rewritten or cut short since they were published.
        #[arg(long)]
        heads: Option<PathBuf>,
    },
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    // Logs go to stderr: in `mcp` mode stdout carries the protocol.
    tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "tracegate=info,tower_http=warn".into()),
        )
        .init();
    let cli = Cli::parse();
    let data_dir = cli.data_dir.clone().unwrap_or_else(default_data_dir);
    match cli.command {
        Some(Command::Openapi) => {
            println!("{}", serde_json::to_string_pretty(&tracegate::ops::openapi())?);
            Ok(())
        }
        Some(Command::Mcp { chat }) => {
            let owner = OwnerClient::find(&data_dir).ok_or_else(|| {
                anyhow::anyhow!(
                    "no Tracegate runs the workspace in {}: start Tracegate first, then connect again",
                    data_dir.display()
                )
            })?;
            tracing::info!("MCP on stdio, through the Tracegate at {}", owner.base);
            match chat {
                Some(session) => {
                    let bridge = tracegate_chat::bridge::ChatBridge::find(&data_dir, &session)
                        .ok_or_else(|| anyhow::anyhow!("no Tracegate runs the workspace in {}", data_dir.display()))?;
                    tracegate::mcp::serve_stdio(Arc::new(bridge)).await
                }
                None => tracegate::mcp::serve_stdio(Arc::new(owner)).await,
            }
        }
        Some(Command::Seed) => {
            let app = open_or_explain(&data_dir)?;
            seed(&app)
        }
        Some(Command::ResetKeys) => {
            let app = open_or_explain(&data_dir)?;
            let done = app
                .run("person_keys_reset", serde_json::json!({ "actor": "the command line" }), "cli")
                .map_err(|e| anyhow::anyhow!("{e}"))?;
            println!(
                "{} key(s) removed, recovery codes revoked, touches no longer asked for. Add keys again from the People page.",
                done["removed_keys"]
            );
            Ok(())
        }
        Some(Command::SignInLink) => {
            let owner = OwnerClient::find(&data_dir)
                .ok_or_else(|| anyhow::anyhow!("no Tracegate runs the workspace in {}", data_dir.display()))?;
            match owner.remote_sign_in_link() {
                Some(link) => {
                    println!("{}", link.map_err(|e| anyhow::anyhow!("{e}"))?);
                    Ok(())
                }
                None => anyhow::bail!(
                    "this Tracegate answers this machine only (start it with --remote to reach it from others); here, open it from its launcher"
                ),
            }
        }
        Some(Command::Verify { path, heads }) => verify(&path, heads.as_deref()),
        None => desktop(data_dir, cli.desktop, Host::browser()).await,
    }
}

/// `tracegate verify`: prints what holds and where it does not; exits with 1 when it does not.
fn verify(path: &Path, heads: Option<&Path>) -> anyhow::Result<()> {
    use tracegate::journal;
    let heads = match heads {
        Some(h) => journal::parse_heads(&std::fs::read_to_string(h)?).map_err(|e| anyhow::anyhow!("{}: {e}", h.display()))?,
        None => Vec::new(),
    };
    let path = if path.is_dir() { path.join("tracegate.db") } else { path.to_path_buf() };
    let mut head = [0u8; 16];
    let is_db = std::fs::File::open(&path).and_then(|mut f| std::io::Read::read_exact(&mut f, &mut head)).is_ok()
        && &head == b"SQLite format 3\0";
    let (what, report) = if is_db {
        ("database", journal::verify_db(&path, &heads).map_err(|e| anyhow::anyhow!("{e}"))?)
    } else {
        let bundle: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&path)?)
            .map_err(|e| anyhow::anyhow!("{}: not a proof bundle: {e}", path.display()))?;
        ("proof bundle", journal::verify_bundle(&bundle, &heads))
    };
    let entries: u64 = report.chains.values().sum();
    println!(
        "{}: {what}, {entries} journal entr{} in {} chain{}{}{}",
        path.display(),
        if entries == 1 { "y" } else { "ies" },
        report.chains.len(),
        if report.chains.len() == 1 { "" } else { "s" },
        if is_db { format!(", {} rows checked against it", report.rows) } else { String::new() },
        if heads.is_empty() { String::new() } else { format!(", {} published head(s)", heads.len()) },
    );
    for note in &report.notes {
        println!("note: {note}");
    }
    if report.ok() {
        println!("ok: nothing was changed, removed, moved or added");
        Ok(())
    } else {
        for p in &report.problems {
            println!("not ok: {p}");
        }
        std::process::exit(1);
    }
}

fn open_or_explain(data_dir: &Path) -> anyhow::Result<App> {
    App::open(data_dir).map_err(|e| {
        if e.downcast_ref::<StoreBusy>().is_some() { anyhow::anyhow!("{e}: stop it first, or do this from its UI") } else { e }
    })
}
