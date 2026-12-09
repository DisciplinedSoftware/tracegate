use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use clap::{Parser, Subcommand};
use tracegate::db::App;
use tracegate::http::{self, HttpOptions};
use tracegate::worker::{self, Client, WorkerOptions};

#[derive(Parser)]
#[command(name = "tracegate", version, about = "Map a process, track items through its gates, keep the trace.")]
struct Cli {
    /// Where the database and attached documents are stored.
    #[arg(long, env = "TRACEGATE_DATA_DIR", default_value = "tracegate-data", global = true)]
    data_dir: PathBuf,
    /// How long a message nobody waits for is kept for whoever comes to wait, when its sender
    /// does not say (`30s`, `10m`, `PT1H`). Default: it is not kept.
    #[arg(long, env = "TRACEGATE_MESSAGE_TTL", global = true)]
    message_ttl: Option<String>,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Run the server: REST API under /api, MCP at /mcp, and optionally the web UI.
    Serve {
        #[arg(long, env = "TRACEGATE_ADDR", default_value = "127.0.0.1:8787")]
        addr: SocketAddr,
        /// Directory with the built frontend (frontend/dist) to serve at /.
        #[arg(long, env = "TRACEGATE_STATIC_DIR")]
        static_dir: Option<PathBuf>,
        /// Host name (or host:port) the server may be reached under, besides localhost. Repeatable.
        /// On a loopback address only localhost is accepted unless this is given; on any other
        /// address every host is accepted unless this is given.
        #[arg(long = "allowed-host")]
        allowed_hosts: Vec<String>,
        /// Add the example templates when they are missing.
        #[arg(long)]
        seed: bool,
        /// Show an icon in the tray of the desktop: its menu opens the web UI in the browser and
        /// stops the server. Linux desktops only; without a tray the server runs all the same.
        #[arg(long)]
        tray: bool,
        /// Open the web UI in the browser once the server listens. When a Tracegate already
        /// answers on the address, only that is done: starting it twice does no harm.
        #[arg(long)]
        open: bool,
        /// Access token every API and MCP caller must present (the web UI asks for it once).
        /// Needed to run workers on a server other machines can reach.
        #[arg(long, env = "TRACEGATE_TOKEN", hide_env_values = true)]
        token: Option<String>,
        /// Run this many workers inside the server: commands of executable actions then run on
        /// this machine, as the user the server runs as. Default 0: the server runs no commands.
        #[arg(long, default_value_t = 0)]
        workers: usize,
        /// Pools the built-in workers serve. Repeatable. Default: `default`.
        #[arg(long = "pool")]
        pools: Vec<String>,
        /// Where the built-in workers keep each job's scratch directory. Default: <data-dir>/work.
        #[arg(long)]
        workdir: Option<PathBuf>,
    },
    /// Run a worker that takes jobs from a Tracegate server and runs their commands on this machine.
    Worker {
        /// The server, e.g. https://tracegate.example.org or http://127.0.0.1:8787.
        #[arg(long, env = "TRACEGATE_SERVER")]
        server: String,
        /// The server's access token.
        #[arg(long, env = "TRACEGATE_TOKEN", hide_env_values = true)]
        token: Option<String>,
        /// Pools this worker serves. Repeatable. Default: `default`. `*` serves every pool.
        #[arg(long = "pool")]
        pools: Vec<String>,
        /// Name shown on the jobs this worker runs. Default: the host name.
        #[arg(long)]
        name: Option<String>,
        /// How many jobs to run at the same time.
        #[arg(long, default_value_t = 1)]
        concurrency: usize,
        /// Where each job gets its scratch directory.
        #[arg(long, default_value = "tracegate-work")]
        workdir: PathBuf,
        /// Seconds to wait before asking again when there is no work.
        #[arg(long, default_value_t = 2.0)]
        poll_seconds: f64,
        /// Seconds without a sign of life after which the server gives a job to another worker.
        #[arg(long, default_value_t = 60.0)]
        lease_seconds: f64,
        /// Take jobs from a server on another machine even though it asks for no access token.
        /// Only for a server that is protected some other way, e.g. by a proxy that authenticates.
        #[arg(long)]
        allow_open_server: bool,
    },
    /// Run the MCP server on stdin/stdout, working directly on the data directory.
    Mcp,
    /// Add the example templates when they are missing.
    Seed,
    /// Print the OpenAPI description of the REST API.
    Openapi,
}

/// Resolves on Ctrl-C or, on Unix, when the process is asked to terminate (service stop, VM shutdown).
/// Where a browser on this machine reaches a server listening on this address.
fn url_of(addr: &SocketAddr) -> String {
    if addr.ip().is_unspecified() { format!("http://127.0.0.1:{}", addr.port()) } else { format!("http://{addr}") }
}

/// Whether a Tracegate answers at this address.
fn answers(url: &str) -> bool {
    let agent: ureq::Agent = ureq::Agent::config_builder().timeout_global(Some(Duration::from_secs(2))).build().into();
    agent
        .get(format!("{url}/api/health"))
        .call()
        .ok()
        .and_then(|mut answer| answer.body_mut().read_json::<serde_json::Value>().ok())
        .is_some_and(|health| health["name"] == "tracegate")
}

async fn shutdown_signal() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        if let Ok(mut terminate) = signal(SignalKind::terminate()) {
            tokio::select! {
                _ = tokio::signal::ctrl_c() => {}
                _ = terminate.recv() => {}
            }
            return;
        }
    }
    let _ = tokio::signal::ctrl_c().await;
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
    if let Command::Openapi = cli.command {
        println!("{}", serde_json::to_string_pretty(&tracegate::ops::openapi())?);
        return Ok(());
    }
    let stop = Arc::new(AtomicBool::new(false));
    if let Command::Worker { server, token, pools, name, concurrency, workdir, poll_seconds, lease_seconds, allow_open_server } =
        cli.command
    {
        let client = Arc::new(Client::remote(&server, token.filter(|t| !t.is_empty())));
        // Whoever can reach an open server decides what this machine runs. Find out before taking any job.
        let mut told = false;
        let health = loop {
            match client.health() {
                Ok(v) => break v,
                Err(e) if e.status.is_some() => anyhow::bail!("{}", e.message),
                Err(e) => {
                    if !told {
                        tracing::warn!("waiting for the server: {}", e.message);
                        told = true;
                    }
                    tokio::select! {
                        _ = shutdown_signal() => return Ok(()),
                        _ = tokio::time::sleep(Duration::from_secs(3)) => {}
                    }
                }
            }
        };
        if !worker::is_local_server(&server) && health["token_required"] != true && !allow_open_server {
            anyhow::bail!(
                "{server} asks for no access token, so anyone who can reach it could make this machine run commands. \
                 Start that server with --token, or pass --allow-open-server if it is protected another way."
            );
        }
        let options = WorkerOptions {
            name: name.unwrap_or_else(|| Some(worker::host_name()).filter(|h| !h.is_empty()).unwrap_or_else(|| "worker".into())),
            pools: if pools.is_empty() { vec!["default".into()] } else { pools },
            workdir,
            poll: Duration::from_secs_f64(poll_seconds.clamp(0.05, 300.0)),
            lease_seconds,
        };
        tracing::info!(
            "worker '{}' takes jobs of pool(s) {} from {server}; commands run on this machine as the current user",
            options.name,
            options.pools.join(", ")
        );
        let threads = worker::spawn(client, options, concurrency.max(1), stop.clone());
        shutdown_signal().await;
        tracing::info!("stopping: running commands are ended and handed back to the server");
        stop.store(true, Ordering::Relaxed);
        for t in threads {
            let _ = t.join();
        }
        return Ok(());
    }
    // Started again while it runs (a second click on the launcher): the one that runs is opened,
    // and its data is not touched.
    if let Command::Serve { addr, open: true, .. } = &cli.command {
        let url = url_of(addr);
        if answers(&url) {
            tracing::info!("a Tracegate already runs at {url}: opening it");
            tracegate::tray::open_in_browser(&url);
            return Ok(());
        }
    }
    let mut app = App::open(&cli.data_dir)?;
    if let Some(text) = cli.message_ttl.as_deref() {
        app.message_ttl = tracegate::model::parse_duration_seconds(&serde_json::Value::String(text.to_string()))
            .filter(|s| *s >= 0.0)
            .ok_or_else(|| anyhow::anyhow!("--message-ttl '{text}' is not a duration such as 30s, 10m or PT1H"))?;
    }
    let app = Arc::new(app);
    // The engine's clock: timers and jobs whose worker went away.
    let clock = {
        let (app, stop) = (app.clone(), stop.clone());
        move || {
            while !stop.load(Ordering::Relaxed) {
                if let Err(e) = app.tick() {
                    tracing::warn!("engine clock: {e}");
                }
                std::thread::sleep(Duration::from_millis(500));
            }
        }
    };
    let seed = |app: &App| -> anyhow::Result<()> {
        for name in tracegate::seed::seed(app).map_err(|e| anyhow::anyhow!("{e}"))? {
            tracing::info!("added example template '{name}'");
        }
        Ok(())
    };
    match cli.command {
        Command::Serve { addr, static_dir, allowed_hosts, seed: do_seed, tray, open, token, workers, pools, workdir } => {
            let token = token.filter(|t| !t.is_empty());
            if workers > 0 && !addr.ip().is_loopback() && token.is_none() {
                anyhow::bail!(
                    "--workers on {addr} needs --token: without it anyone who reaches this address could make the server run commands"
                );
            }
            if do_seed {
                seed(&app)?;
            }
            if let Some(dir) = &static_dir
                && !dir.join("index.html").exists()
            {
                anyhow::bail!("{} has no index.html; build the frontend first (npm run build in frontend/)", dir.display());
            }
            let allowed_hosts = if addr.ip().is_loopback() || !allowed_hosts.is_empty() {
                Some(http::LOCAL_HOSTS.iter().map(|h| h.to_string()).chain(allowed_hosts).collect())
            } else {
                if token.is_none() {
                    tracing::warn!(
                        "listening on {addr} without --token: anyone who reaches this address can read and change everything, \
                         and can queue commands for connected workers"
                    );
                }
                None
            };
            let url = url_of(&addr);
            let listener = match tokio::net::TcpListener::bind(addr).await {
                Ok(listener) => listener,
                Err(e) if open && e.kind() == std::io::ErrorKind::AddrInUse && answers(&url) => {
                    tracing::info!("a Tracegate already runs at {url}: opening it");
                    tracegate::tray::open_in_browser(&url);
                    return Ok(());
                }
                Err(e) => return Err(anyhow::anyhow!("cannot listen on {addr}: {e}")),
            };
            std::thread::spawn(clock);
            let threads = if workers > 0 {
                let options = WorkerOptions {
                    name: "server".into(),
                    pools: if pools.is_empty() { vec!["default".into()] } else { pools },
                    workdir: workdir.unwrap_or_else(|| cli.data_dir.join("work")),
                    poll: Duration::from_millis(500),
                    lease_seconds: 60.0,
                };
                tracing::info!(
                    "{workers} built-in worker(s) for pool(s) {}: commands of executable actions run on this machine",
                    options.pools.join(", ")
                );
                worker::spawn(Arc::new(Client::Local(app.clone())), options, workers, stop.clone())
            } else {
                Vec::new()
            };
            let router = http::router(app, HttpOptions { static_dir, allowed_hosts, token });
            tracing::info!("Tracegate listening on http://{addr} (API /api, MCP /mcp), data in {}", cli.data_dir.display());
            // The icon in the tray, kept for as long as the server runs; its Quit ends the server.
            let quit = Arc::new(tokio::sync::Notify::new());
            let _shown = if tray {
                match tracegate::tray::show(url.clone(), quit.clone()).await {
                    Ok(shown) => Some(shown),
                    Err(e) => {
                        tracing::warn!("no tray icon: {e}");
                        None
                    }
                }
            } else {
                None
            };
            if open {
                tracegate::tray::open_in_browser(&url);
            }
            let (asked, was_asked) = tokio::sync::oneshot::channel::<()>();
            let stopped = async move {
                tokio::select! {
                    _ = shutdown_signal() => {}
                    _ = quit.notified() => tracing::info!("stopped from the tray"),
                }
                let _ = asked.send(());
            };
            // Asked to stop, the server finishes what it is answering. A connection that stays
            // open beyond that (a stream someone listens on, a request never finished) does not
            // keep it alive for long.
            let patience = async {
                if was_asked.await.is_ok() {
                    tokio::time::sleep(Duration::from_secs(3)).await;
                } else {
                    std::future::pending::<()>().await;
                }
            };
            tokio::select! {
                served = axum::serve(listener, router).with_graceful_shutdown(stopped) => served?,
                _ = patience => tracing::info!("connections still open after 3 seconds were dropped"),
            }
            stop.store(true, Ordering::Relaxed);
            for t in threads {
                let _ = t.join();
            }
        }
        Command::Mcp => {
            std::thread::spawn(clock);
            tracegate::mcp::serve_stdio(app).await?
        }
        Command::Seed => seed(&app)?,
        Command::Openapi | Command::Worker { .. } => unreachable!(),
    }
    Ok(())
}
