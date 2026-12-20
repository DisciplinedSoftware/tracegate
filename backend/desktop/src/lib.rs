//! The Tracegate desktop: owns one workspace on this machine and runs everything for it.
//!
//! [`desktop`] opens the workspace (creating it on first use), runs its engine clock and its
//! workers in this process, serves the UI, the REST API and MCP on a loopback address, and shows
//! the UI through the [`Host`] that runs it: the system browser for the `tracegate` program, its
//! own window for the app (`tracegate-app`). Only one process owns a workspace: started again
//! while it runs, it asks the running one to show itself. When it stops, nothing of Tracegate keeps
//! running. Commands run here only: the publication service (`tracegate-share`) never runs any.

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use clap::Args;
use tokio::sync::Notify;
use tracegate::db::{App, StoreBusy};
use tracegate::http::{self, HttpOptions};
use tracegate::owner::{self, OwnerClient, OwnerInfo};
use tracegate::worker::{self, Client, WorkerOptions};

pub mod icon;
mod local_share;
mod remote;
pub mod shell;
pub mod tray;

use shell::{BrowserShell, Shell};

/// What runs the desktop gives it: how to show the UI, when to stop, and whom to tell it serves.
pub struct Host {
    /// Shows the UI: the system browser, or a window of the host's own.
    pub shell: Arc<dyn Shell>,
    /// Stops the desktop when woken (a tray's Quit), as a signal to the process does.
    pub quit: Arc<Notify>,
    /// Told once, when the desktop serves (from a thread of its own: it may ask the API).
    pub ready: Option<Box<dyn FnOnce(Running) + Send>>,
}

impl Host {
    /// The `tracegate` program's: the browser, stopped by a signal.
    pub fn browser() -> Host {
        Host { shell: Arc::new(BrowserShell), quit: Arc::new(Notify::new()), ready: None }
    }
}

/// The desktop as it runs, for its host.
#[derive(Clone)]
pub struct Running {
    /// Its loopback address.
    pub url: String,
    pub data_dir: PathBuf,
    pub app: Arc<App>,
}

impl Running {
    /// A one-time link that signs a browser (or the host's window) in.
    pub fn sign_in_link(&self) -> anyhow::Result<String> {
        let owner = OwnerClient::find(&self.data_dir).ok_or_else(|| anyhow::anyhow!("Tracegate does not answer"))?;
        owner.sign_in_link().map_err(|e| anyhow::anyhow!("{e}"))
    }
    /// How many commands of executable actions run now.
    pub fn commands_running(&self) -> usize {
        self.app
            .run("job_list", serde_json::json!({ "status": "running" }), "desktop")
            .ok()
            .and_then(|list| list["jobs"].as_array().map(|jobs| jobs.iter().filter(|j| j["kind"] != "timer").count()))
            .unwrap_or(0)
    }
}

/// How the desktop runs: its addresses, workers, UI and the rest (the `tracegate` program's options).
#[derive(Args, Clone)]
pub struct DesktopArgs {
    /// Loopback address to serve the UI, the API and MCP on. When the port is taken, another
    /// free one is used. It is always a loopback address: other machines are answered only on
    /// the address of --remote, and only when it is given.
    #[arg(long, env = "TRACEGATE_ADDR", default_value = "127.0.0.1:8787")]
    pub addr: SocketAddr,
    /// Also answer other machines, at this address (such as 0.0.0.0:8443), over TLS only. Off by
    /// default: Tracegate answers on this machine only. Whoever has the access token of the run
    /// can then, from the network, do what you can do here, including running commands as you.
    /// Needs --tls-cert, --tls-key and --public-host. Not read from the environment: it is turned
    /// on only on the command line.
    #[arg(long, requires_all = ["tls_cert", "tls_key", "public_hosts"])]
    pub remote: Option<SocketAddr>,
    /// The host name other machines reach Tracegate by (as in its certificate), with --remote:
    /// requests there must be addressed to it. Repeat for several.
    #[arg(long = "public-host", requires = "remote")]
    pub public_hosts: Vec<String>,
    /// The certificate chain (PEM) for --remote.
    #[arg(long, requires = "remote")]
    pub tls_cert: Option<PathBuf>,
    /// The private key (PEM) of that certificate, for --remote. Keep it readable by you alone.
    #[arg(long, requires = "remote")]
    pub tls_key: Option<PathBuf>,
    /// Directory with the built UI. Default: `ui` beside the program.
    #[arg(long, env = "TRACEGATE_UI_DIR")]
    pub ui: Option<PathBuf>,
    /// How many commands of executable actions may run at the same time, on this machine, as
    /// the current user.
    #[arg(long, default_value_t = 2)]
    pub workers: usize,
    /// Pools the workers serve. Repeatable. Default: every pool (`*`): the desktop runs all the
    /// workspace's commands. Name pools only to leave the others' jobs waiting.
    #[arg(long = "pool")]
    pub pools: Vec<String>,
    /// Where each command gets its scratch directory. Default: <data-dir>/work.
    #[arg(long)]
    pub workdir: Option<PathBuf>,
    /// How long a message nobody waits for is kept for whoever comes to wait, when its sender
    /// does not say (`30s`, `10m`, `PT1H`). Default: it is not kept.
    #[arg(long, env = "TRACEGATE_MESSAGE_TTL")]
    pub message_ttl: Option<String>,
    /// Add the example templates when they are missing.
    #[arg(long)]
    pub seed: bool,
    /// No longer used: the tray icon is the app's (`tracegate-app`). Accepted so that older
    /// launchers still start.
    #[arg(long, hide = true)]
    pub tray: bool,
    /// Do not show the UI on start (for a start at login, or under a test).
    #[arg(long)]
    pub no_open: bool,
    /// The GitHub Copilot CLI the Copilot chat runs. Default: `copilot` on PATH.
    #[arg(long, env = "TRACEGATE_COPILOT")]
    pub copilot: Option<PathBuf>,
    /// A folder whose files results may cite as `file://` evidence: Tracegate reads such a file,
    /// keeps a copy and checks its SHA-256. Repeat for several. Nothing else is fetched.
    #[arg(long = "evidence-root")]
    pub evidence_roots: Vec<PathBuf>,
    /// Run a publication service on this machine with Tracegate, at this loopback address (such as
    /// 127.0.0.1:8790), its data in <data-dir>/share-<port>. One is also started for each project
    /// whose sharing address is an http address on this machine. One that already runs there is
    /// used as it is; one Tracegate started stops with it.
    #[arg(long, env = "TRACEGATE_LOCAL_SHARE")]
    pub local_share: Option<SocketAddr>,
}

/// Tracegate's folder in this user's application data.
pub fn default_data_dir() -> PathBuf {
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
pub fn ui_dir(named: Option<PathBuf>) -> anyhow::Result<Option<PathBuf>> {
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

/// Adds the example templates that are missing.
pub fn seed(app: &App) -> anyhow::Result<()> {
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

/// Runs the desktop on the workspace in `data_dir` until it is asked to stop.
pub async fn desktop(data_dir: PathBuf, args: DesktopArgs, host: Host) -> anyhow::Result<()> {
    if args.tray {
        tracing::warn!("--tray is no longer used: the tray icon is the app's (tracegate-app)");
    }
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
    let shell = host.shell.clone();
    let mut app = match App::open(&data_dir) {
        Ok(app) => app,
        Err(e) if e.downcast_ref::<StoreBusy>().is_some() => {
            // Started again while it runs (a second click on the launcher): the running one shows
            // itself (its window, or the browser). One that cannot be asked (an earlier version) is
            // opened in the browser from here.
            let owner = OwnerClient::find(&data_dir)
                .ok_or_else(|| anyhow::anyhow!("{e}, but it does not answer yet; try again in a moment"))?;
            tracing::info!("Tracegate already runs this workspace at {}", owner.base);
            if !args.no_open && owner.show().is_err() {
                BrowserShell.show(&owner.sign_in_link().map_err(|e| anyhow::anyhow!("{e}"))?);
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
        pools: if args.pools.is_empty() { vec!["*".into()] } else { args.pools.clone() },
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
    // Shows the UI signed in: a fresh one-time link each time.
    let open: tray::Open = {
        let (shell, data_dir) = (shell.clone(), data_dir.clone());
        Arc::new(move || match OwnerClient::find(&data_dir).map(|o| o.sign_in_link()) {
            Some(Ok(link)) => shell.show(&link),
            Some(Err(e)) => tracing::warn!("cannot open the UI: {e}"),
            None => tracing::warn!("cannot open the UI: Tracegate does not answer"),
        })
    };
    let mounted = vec![("/chat", tracegate_chat::routes::router(chats.clone())), ("/desktop", show_route(open.clone()))];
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
    let quit = host.quit.clone();
    if let Some(ready) = host.ready {
        let running = Running { url: url.clone(), data_dir: data_dir.clone(), app: app.clone() };
        tokio::task::spawn_blocking(move || ready(running));
    }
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
            _ = quit.notified() => tracing::info!("asked to stop"),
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

/// `POST /api/desktop/show`: shows the UI of this desktop (its window, or the browser), for a second
/// start on this machine. Not from other machines (`--remote`): there it would open nothing they see.
fn show_route(open: tray::Open) -> axum::Router {
    use axum::{Extension, http::StatusCode, response::IntoResponse, routing::post};
    axum::Router::new().route(
        "/show",
        post(move |remote: Option<Extension<http::RemoteAccess>>| async move {
            if remote.is_some() {
                return (StatusCode::FORBIDDEN, "the desktop is shown from this machine only").into_response();
            }
            tokio::task::spawn_blocking(move || open());
            StatusCode::NO_CONTENT.into_response()
        }),
    )
}
