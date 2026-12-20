//! The Tracegate desktop: owns one workspace on this machine and runs everything for it.
//!
//! `tracegate` opens the workspace (creating it on first use), runs its engine clock and its
//! workers in this process, serves the UI, the REST API and MCP on a loopback address, and
//! shows the UI. Only one process owns a workspace: started again while it runs, `tracegate`
//! only shows the running one. When it stops, nothing of Tracegate keeps running.

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use clap::{Args, Parser, Subcommand};
use tracegate::db::{App, StoreBusy};
use tracegate::http::{self, HttpOptions};
use tracegate::owner::{self, OwnerClient, OwnerInfo};
use tracegate::worker::{self, Client, WorkerOptions};

mod icon;
mod local_share;
#[cfg(target_os = "macos")]
mod menubar;
mod remote;
mod shell;
mod tray;

use shell::{BrowserShell, Shell};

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

#[derive(Args, Clone)]
struct DesktopArgs {
    /// Loopback address to serve the UI, the API and MCP on. When the port is taken, another
    /// free one is used. It is always a loopback address: other machines are answered only on
    /// the address of --remote, and only when it is given.
    #[arg(long, env = "TRACEGATE_ADDR", default_value = "127.0.0.1:8787")]
    addr: SocketAddr,
    /// Also answer other machines, at this address (such as 0.0.0.0:8443), over TLS only. Off by
    /// default: Tracegate answers on this machine only. Whoever has the access token of the run
    /// can then, from the network, do what you can do here, including running commands as you.
    /// Needs --tls-cert, --tls-key and --public-host. Not read from the environment: it is turned
    /// on only on the command line.
    #[arg(long, requires_all = ["tls_cert", "tls_key", "public_hosts"])]
    remote: Option<SocketAddr>,
    /// The host name other machines reach Tracegate by (as in its certificate), with --remote:
    /// requests there must be addressed to it. Repeat for several.
    #[arg(long = "public-host", requires = "remote")]
    public_hosts: Vec<String>,
    /// The certificate chain (PEM) for --remote.
    #[arg(long, requires = "remote")]
    tls_cert: Option<PathBuf>,
    /// The private key (PEM) of that certificate, for --remote. Keep it readable by you alone.
    #[arg(long, requires = "remote")]
    tls_key: Option<PathBuf>,
    /// Directory with the built UI. Default: `ui` beside the program.
    #[arg(long, env = "TRACEGATE_UI_DIR")]
    ui: Option<PathBuf>,
    /// How many commands of executable actions may run at the same time, on this machine, as
    /// the current user.
    #[arg(long, default_value_t = 2)]
    workers: usize,
    /// Pools the workers serve. Repeatable. Default: `default`. `*` serves every pool.
    #[arg(long = "pool")]
    pools: Vec<String>,
    /// Where each command gets its scratch directory. Default: <data-dir>/work.
    #[arg(long)]
    workdir: Option<PathBuf>,
    /// How long a message nobody waits for is kept for whoever comes to wait, when its sender
    /// does not say (`30s`, `10m`, `PT1H`). Default: it is not kept.
    #[arg(long, env = "TRACEGATE_MESSAGE_TTL")]
    message_ttl: Option<String>,
    /// Add the example templates when they are missing.
    #[arg(long)]
    seed: bool,
    /// Show an icon in the tray (Linux desktops) or the menu bar (macOS): its menu opens the UI and
    /// stops Tracegate. Tracegate.app shows it without being asked.
    #[arg(long)]
    tray: bool,
    /// Do not show the UI on start (for a start at login, or under a test).
    #[arg(long)]
    no_open: bool,
    /// The GitHub Copilot CLI the Copilot chat runs. Default: `copilot` on PATH.
    #[arg(long, env = "TRACEGATE_COPILOT")]
    copilot: Option<PathBuf>,
    /// A folder whose files results may cite as `file://` evidence: Tracegate reads such a file,
    /// keeps a copy and checks its SHA-256. Repeat for several. Nothing else is fetched.
    #[arg(long = "evidence-root")]
    evidence_roots: Vec<PathBuf>,
    /// Run a publication service on this machine with Tracegate, at this loopback address (such as
    /// 127.0.0.1:8790), its data in <data-dir>/share-<port>. One is also started for each project
    /// whose sharing address is an http address on this machine. One that already runs there is
    /// used as it is; one Tracegate started stops with it.
    #[arg(long, env = "TRACEGATE_LOCAL_SHARE")]
    local_share: Option<SocketAddr>,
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

/// Tracegate's folder in this user's application data.
fn default_data_dir() -> PathBuf {
    let env = |name: &str| std::env::var_os(name).filter(|v| !v.is_empty()).map(PathBuf::from);
    let base = if cfg!(windows) {
        env("LOCALAPPDATA").or_else(|| env("APPDATA")).map(|d| d.join("Tracegate"))
    } else if cfg!(target_os = "macos") {
        env("HOME").map(|h| h.join("Library/Application Support/Tracegate"))
    } else {
        env("XDG_DATA_HOME").or_else(|| env("HOME").map(|h| h.join(".local/share"))).map(|d| d.join("tracegate"))
    };
    base.unwrap_or_else(|| PathBuf::from(".")).join("workspace")
}

/// The built UI: the one named, or `ui` beside the program, or in the `Resources` of
/// Tracegate.app (macOS) when the program is the one in it (also reached through a link).
fn ui_dir(named: Option<PathBuf>) -> anyhow::Result<Option<PathBuf>> {
    if let Some(dir) = named {
        if !dir.join("index.html").exists() {
            anyhow::bail!("{} has no index.html; build the UI first (npm run build in frontend/)", dir.display());
        }
        return Ok(Some(dir));
    }
    let program = std::env::current_exe().and_then(|exe| exe.canonicalize()).ok();
    let Some(dir) = program.as_deref().and_then(Path::parent) else {
        return Ok(None);
    };
    Ok([dir.join("ui"), dir.join("../Resources/ui")].into_iter().find(|d| d.join("index.html").exists()))
}

/// Started as Tracegate.app (from the Finder, the Dock or `open`), not from a terminal: macOS gives
/// the program the path inside the bundle.
fn started_as_app() -> bool {
    cfg!(target_os = "macos")
        && std::env::args_os().next().is_some_and(|first| {
            let path = Path::new(&first);
            path.parent().is_some_and(|dir| {
                dir.ends_with("Contents/MacOS")
                    && dir.parent().and_then(Path::parent).and_then(Path::extension).is_some_and(|e| e == "app")
            })
        })
}

/// Resolves on Ctrl-C or, on Unix, when the process is asked to terminate (logout, shutdown).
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

/// A fresh access token for one run: 256 random bits.
fn new_token() -> String {
    format!("{}{}", uuid::Uuid::new_v4().simple(), uuid::Uuid::new_v4().simple())
}

/// Removes `owner.json` when the owner stops, however it stops.
struct Advertised(PathBuf);
impl Drop for Advertised {
    fn drop(&mut self) {
        owner::remove_owner_info(&self.0);
    }
}

fn main() -> anyhow::Result<()> {
    let runtime = tokio::runtime::Builder::new_multi_thread().enable_all().build()?;
    let program = move || runtime.block_on(run());
    // macOS: the main thread is AppKit's, for the icon in the menu bar.
    #[cfg(target_os = "macos")]
    return menubar::run(program);
    #[cfg(not(target_os = "macos"))]
    program()
}

async fn run() -> anyhow::Result<()> {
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
        None => desktop(data_dir, cli.desktop).await,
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

fn seed(app: &App) -> anyhow::Result<()> {
    for name in tracegate::seed::seed(app).map_err(|e| anyhow::anyhow!("{e}"))? {
        tracing::info!("added example template '{name}'");
    }
    Ok(())
}

/// The authoring chats: Claude and GitHub Copilot, each usable when this user has signed in to it.
/// They act through the public operations only, and ask the person before each change.
fn chats(app: &Arc<App>, data_dir: &Path, args: &DesktopArgs) -> anyhow::Result<Arc<tracegate_chat::Chats>> {
    use tracegate_chat::{claude::ClaudeProvider, copilot};
    let mcp = copilot::McpCommand {
        command: std::env::current_exe()?,
        args: vec!["--data-dir".into(), data_dir.display().to_string(), "mcp".into()],
    };
    // Copilot works in an empty folder outside the workspace, one per conversation.
    let scratch = std::env::temp_dir().join(format!("tracegate-copilot-{}", std::process::id()));
    let copilot = copilot::CopilotProvider::new(args.copilot.clone(), mcp, scratch);
    let runner: Arc<dyn tracegate::ops::Runner> = app.clone();
    Ok(Arc::new(tracegate_chat::Chats::new(runner, vec![Arc::new(ClaudeProvider), Arc::new(copilot)])))
}

fn open_or_explain(data_dir: &Path) -> anyhow::Result<App> {
    App::open(data_dir).map_err(|e| {
        if e.downcast_ref::<StoreBusy>().is_some() { anyhow::anyhow!("{e}: stop it first, or do this from its UI") } else { e }
    })
}

async fn desktop(data_dir: PathBuf, args: DesktopArgs) -> anyhow::Result<()> {
    if !args.addr.ip().is_loopback() {
        anyhow::bail!(
            "{} is not a loopback address: --addr is for this machine only; to answer other machines too, give --remote (over TLS)",
            args.addr
        );
    }
    // Other machines, only when asked: checked before anything starts.
    let tls = match (&args.remote, &args.tls_cert, &args.tls_key) {
        (Some(_), Some(cert), Some(key)) => Some(remote::tls_config(cert, key)?),
        _ => None,
    };
    let public_hosts: Vec<String> = {
        let mut hosts: Vec<String> = args.public_hosts.iter().map(|h| h.trim().to_string()).filter(|h| !h.is_empty()).collect();
        if let Some(ip) = args.remote.map(|a| a.ip()).filter(|ip| !ip.is_unspecified()) {
            hosts.push(ip.to_string());
        }
        hosts
    };
    if args.remote.is_some() && args.public_hosts.iter().all(|h| h.trim().is_empty()) {
        anyhow::bail!("--remote needs --public-host: the name other machines reach Tracegate by");
    }
    let shell: Arc<dyn Shell> = Arc::new(BrowserShell);
    let mut app = match App::open(&data_dir) {
        Ok(app) => app,
        Err(e) if e.downcast_ref::<StoreBusy>().is_some() => {
            // Started again while it runs (a second click on the launcher): the running one is shown.
            let owner = OwnerClient::find(&data_dir)
                .ok_or_else(|| anyhow::anyhow!("{e}, but it does not answer yet; try again in a moment"))?;
            tracing::info!("Tracegate already runs this workspace at {}", owner.base);
            if !args.no_open {
                shell.show(&owner.sign_in_link().map_err(|e| anyhow::anyhow!("{e}"))?);
            }
            return Ok(());
        }
        Err(e) => return Err(e),
    };
    if let Some(text) = args.message_ttl.as_deref() {
        app.message_ttl = tracegate::model::parse_duration_seconds(&serde_json::Value::String(text.to_string()))
            .filter(|s| *s >= 0.0)
            .ok_or_else(|| anyhow::anyhow!("--message-ttl '{text}' is not a duration such as 30s, 10m or PT1H"))?;
    }
    for root in &args.evidence_roots {
        let root = root.canonicalize().map_err(|e| anyhow::anyhow!("--evidence-root {}: {e}", root.display()))?;
        app.evidence_roots.write().map_err(|_| anyhow::anyhow!("evidence folders"))?.push(root);
    }
    let app = Arc::new(app);
    if args.seed {
        seed(&app)?;
    }
    let static_dir = ui_dir(args.ui.clone())?;
    if static_dir.is_none() {
        tracing::warn!("no built UI beside the program and none named with --ui: only the API and MCP are served");
    }
    // The publication services on this machine: started (or found running) before anything is
    // published, stopped (if started here) after the last publication.
    let local_shares = {
        let mut wanted: Vec<(std::net::SocketAddr, bool)> = args.local_share.map(|a| (a, true)).into_iter().collect();
        let urls = tracegate::publish::service_urls(&app).map_err(|e| anyhow::anyhow!("{e}"))?;
        for addr in urls.iter().filter_map(|u| local_share::loopback_of(u)) {
            if !wanted.iter().any(|(a, _)| *a == addr) {
                wanted.push((addr, false));
            }
        }
        // Started from this thread, which lasts as long as Tracegate: on Linux a service started
        // here is stopped when the thread that started it ends (so also if Tracegate is killed).
        let mut started = Vec::new();
        for (addr, named) in wanted {
            match local_share::LocalShare::start(addr, &data_dir, static_dir.as_deref()) {
                Ok(s) => started.push(s),
                Err(e) if named => anyhow::bail!("--local-share {addr}: {e}"),
                Err(e) => tracing::warn!("publication service at http://{addr}, which a project publishes to: {e}"),
            }
        }
        started
    };
    let listener = match tokio::net::TcpListener::bind(args.addr).await {
        Ok(listener) => listener,
        Err(e) if e.kind() == std::io::ErrorKind::AddrInUse => {
            let any = SocketAddr::new(args.addr.ip(), 0);
            tracing::info!("{} is taken; using another free port", args.addr);
            tokio::net::TcpListener::bind(any).await.map_err(|e| anyhow::anyhow!("cannot listen on {any}: {e}"))?
        }
        Err(e) => return Err(anyhow::anyhow!("cannot listen on {}: {e}", args.addr)),
    };
    let addr = listener.local_addr()?;
    let url = format!("http://{addr}");
    // The address for other machines: that port or none (it does not move to another one).
    let remote_listener = match (args.remote, tls) {
        (Some(at), Some(tls)) => {
            let tcp = tokio::net::TcpListener::bind(at)
                .await
                .map_err(|e| anyhow::anyhow!("--remote {at}: cannot listen there: {e}"))?;
            Some(remote::listen(tcp, tls)?)
        }
        _ => None,
    };
    let remote_url = match &remote_listener {
        Some(l) => Some(remote::url(&public_hosts[0], axum::serve::Listener::local_addr(l)?.port())),
        None => None,
    };
    // Touches of people's keys are taken from the desktop's own pages only, which the browser opens at localhost.
    app.set_web_origin(&owner::browser_base(&url));
    let token = new_token();
    let stop = Arc::new(AtomicBool::new(false));
    // The engine's clock: timers, schedules, and jobs whose worker went away.
    let clock = {
        let (app, stop) = (app.clone(), stop.clone());
        std::thread::Builder::new().name("clock".into()).spawn(move || {
            while !stop.load(Ordering::Relaxed) {
                if let Err(e) = app.tick() {
                    tracing::warn!("engine clock: {e}");
                }
                std::thread::sleep(Duration::from_millis(500));
            }
        })?
    };
    // Publication: queued revisions of shared projects go to their service in the background.
    // The engine never waits for it; with no shared project it does nothing.
    let publisher = {
        let (app, stop) = (app.clone(), stop.clone());
        std::thread::Builder::new().name("publisher".into()).spawn(move || {
            while !stop.load(Ordering::Relaxed) {
                let report = tracegate::publish::send::step(&app, tracegate::publish::send::now());
                for problem in report.problems {
                    tracing::warn!("publication: {problem}");
                }
                for _ in 0..4 {
                    if stop.load(Ordering::Relaxed) {
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(500));
                }
            }
        })?
    };
    let options = WorkerOptions {
        name: "desktop".into(),
        pools: if args.pools.is_empty() { vec!["default".into()] } else { args.pools.clone() },
        workdir: args.workdir.clone().unwrap_or_else(|| data_dir.join("work")),
        poll: Duration::from_millis(500),
        lease_seconds: 60.0,
    };
    tracing::info!(
        "{} worker(s) for pool(s) {}: commands of executable actions run on this machine, as this user",
        args.workers,
        options.pools.join(", ")
    );
    let workers = worker::spawn(Arc::new(Client::local(app.clone())), options, args.workers, stop.clone());
    let chats = chats(&app, &data_dir, &args)?;
    let mounted = vec![("/chat", tracegate_chat::routes::router(chats.clone()))];
    let router = http::router_with_remote(app.clone(), HttpOptions { static_dir, token: token.clone(), mounted }, &public_hosts);
    owner::write_owner_info(
        &data_dir,
        &OwnerInfo {
            pid: std::process::id(),
            url: url.clone(),
            token: token.clone(),
            workspace_id: app.workspace_id.clone(),
            started_at: tracegate::db::now(),
            remote_url: remote_url.clone(),
        },
    )?;
    let advertised = Advertised(data_dir.clone());
    tracing::info!("Tracegate runs the workspace in {} at {url} (API /api, MCP /mcp)", data_dir.display());
    if let Some(remote_url) = &remote_url {
        tracing::warn!(
            "Tracegate also answers other machines at {remote_url} (over TLS, as {}): whoever has the access token of this run can do there what you can do here, run commands as you included. A browser there signs in with `tracegate sign-in-link`. Touches of people's keys are made on this machine only.",
            public_hosts.join(", ")
        );
    }
    // Shows the UI signed in: a fresh one-time link each time.
    let open: tray::Open = {
        let (shell, data_dir) = (shell.clone(), data_dir.clone());
        Arc::new(move || match OwnerClient::find(&data_dir).map(|o| o.sign_in_link()) {
            Some(Ok(link)) => shell.show(&link),
            Some(Err(e)) => tracing::warn!("cannot open the UI: {e}"),
            None => tracing::warn!("cannot open the UI: Tracegate does not answer"),
        })
    };
    let quit = Arc::new(tokio::sync::Notify::new());
    let _shown = if args.tray || started_as_app() {
        match tray::show(url.clone(), open.clone(), quit.clone()).await {
            Ok(shown) => Some(shown),
            Err(e) => {
                tracing::warn!("no tray icon: {e}");
                None
            }
        }
    } else {
        None
    };
    if !args.no_open {
        // Asked once the server accepts connections, from a thread: the link is made over the API.
        let open = open.clone();
        tokio::task::spawn_blocking(move || open());
    }
    let (asked, was_asked) = tokio::sync::oneshot::channel::<()>();
    let (stop_serving, serving) = tokio::sync::watch::channel(false);
    tokio::spawn(async move {
        tokio::select! {
            _ = shutdown_signal() => {}
            _ = quit.notified() => tracing::info!("stopped from the tray"),
        }
        let _ = asked.send(());
        let _ = stop_serving.send(true);
    });
    let until_stopped = |mut serving: tokio::sync::watch::Receiver<bool>| async move {
        let _ = serving.wait_for(|stop| *stop).await;
    };
    // Asked to stop, it finishes what it is answering. A connection that stays open beyond that
    // (a stream someone listens on) does not keep it alive for long.
    let patience = async {
        if was_asked.await.is_ok() {
            tokio::time::sleep(Duration::from_secs(3)).await;
        } else {
            std::future::pending::<()>().await;
        }
    };
    let local = axum::serve(listener, router.clone()).with_graceful_shutdown(until_stopped(serving.clone()));
    let others = async {
        match remote_listener {
            Some(l) => {
                let marked = router.layer(axum::Extension(http::RemoteAccess { hosts: Arc::new(public_hosts.clone()) }));
                axum::serve(l, marked).with_graceful_shutdown(until_stopped(serving.clone())).await
            }
            None => Ok(()),
        }
    };
    tokio::select! {
        served = async { tokio::try_join!(std::future::IntoFuture::into_future(local), others) } => { served?; }
        _ = patience => tracing::info!("connections still open after 3 seconds were dropped"),
    }
    chats.close_all();
    tracing::info!("stopping: running commands are ended and handed back");
    stop.store(true, Ordering::Relaxed);
    for t in workers {
        let _ = t.join();
    }
    let _ = clock.join();
    let _ = publisher.join();
    drop(local_shares);
    drop(advertised);
    Ok(())
}
