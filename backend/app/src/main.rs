//! `tracegate-app`: the Tracegate desktop in a window of its own, with an icon in the tray (Linux),
//! the menu bar (macOS) or the notification area (Windows).
//!
//! It runs the same desktop as `tracegate` (the library `tracegate_desktop`), in this process: it
//! owns the workspace, runs the commands of executable actions (nothing else does: the publication
//! service only shows what is published), and serves the API and MCP while it runs.
//! - Closing the window hides it: Tracegate goes on in the tray.
//! - The tray's Quit asks first, saying what quitting stops.
//! - Started again while it runs, the running one shows its window.
//! - `--hidden` starts it in the tray only, as at login.

#![cfg_attr(windows, windows_subsystem = "windows")]

mod confirm;
mod login;
#[cfg(not(target_os = "linux"))]
mod native_tray;

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use clap::Parser;
use tao::dpi::LogicalSize;
use tao::event::{Event, WindowEvent};
use tao::event_loop::{ControlFlow, EventLoopBuilder, EventLoopProxy, EventLoopWindowTarget};
use tao::window::{Window, WindowBuilder};
use tokio::sync::Notify;
use tracegate_desktop::shell::Shell;
use tracegate_desktop::tray::open_in_browser;
use tracegate_desktop::{DesktopArgs, Host, Running, default_data_dir};
use wry::{NewWindowResponse, WebView, WebViewBuilder};

#[derive(Parser)]
#[command(name = "tracegate-app", version, about = "Tracegate in a window of its own, with an icon in the tray.")]
struct Cli {
    /// Where the workspace is kept. Default: Tracegate's folder in this user's application data.
    #[arg(long, env = "TRACEGATE_DATA_DIR")]
    data_dir: Option<PathBuf>,
    /// Start in the tray, without showing the window (as at login).
    #[arg(long)]
    hidden: bool,
    #[command(flatten)]
    desktop: DesktopArgs,
}

/// What a person asks of the app, from its tray menu or the window.
#[derive(Debug, Clone, Copy)]
pub enum Action {
    Open,
    Browser,
    ToggleLogin,
    Quit,
}

enum UserEvent {
    /// The desktop serves.
    Ready(Running),
    /// Show the window, signed in with this one-time link if it has no page yet.
    Show(String),
    Act(Action),
    /// A link of the desktop's own that the page wanted in a new window: shown in the browser.
    OwnInBrowser(String),
    Downloaded(PathBuf),
    Refresh,
    /// The desktop stopped (with what went wrong, if something did).
    Stopped(Option<String>),
}

type Proxy = Arc<Mutex<EventLoopProxy<UserEvent>>>;

fn send(proxy: &Proxy, event: UserEvent) -> bool {
    proxy.lock().unwrap_or_else(|e| e.into_inner()).send_event(event).is_ok()
}

/// The desktop shows its UI here: in the app's window.
struct WindowShell(Proxy);

impl Shell for WindowShell {
    fn show(&self, url: &str) {
        send(&self.0, UserEvent::Show(url.to_string()));
    }
}

fn main() -> std::process::ExitCode {
    let cli = Cli::parse();
    let data_dir = cli.data_dir.clone().unwrap_or_else(default_data_dir);
    logging(&data_dir);
    match run(cli, data_dir) {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(e) => {
            confirm::error(&format!("{e:#}"));
            std::process::ExitCode::FAILURE
        }
    }
}

/// Logs go to stderr and to `tracegate-app.log` beside the workspace, in Tracegate's folder (on
/// Windows the app has no console to show them).
fn logging(data_dir: &Path) {
    use tracing_subscriber::fmt::writer::MakeWriterExt;
    let filter = || {
        tracing_subscriber::EnvFilter::try_from_default_env()
            .unwrap_or_else(|_| "tracegate=info,tracegate_desktop=info,tracegate_app=info,tower_http=warn".into())
    };
    let file = data_dir.parent().and_then(|dir| {
        std::fs::create_dir_all(dir).ok()?;
        let path = dir.join("tracegate-app.log");
        // Added to, not replaced: a second start (which only shows the running one) must not wipe
        // the running one's log. Started again from empty once it is large.
        let large = std::fs::metadata(&path).is_ok_and(|m| m.len() > 10 << 20);
        std::fs::OpenOptions::new().create(true).append(!large).write(true).truncate(large).open(path).ok()
    });
    match file {
        Some(file) => tracing_subscriber::fmt()
            .with_ansi(false)
            .with_writer(std::io::stderr.and(Mutex::new(file)))
            .with_env_filter(filter())
            .init(),
        None => tracing_subscriber::fmt().with_writer(std::io::stderr).with_env_filter(filter()).init(),
    }
}

struct State {
    proxy: Proxy,
    quit: Arc<Notify>,
    running: Option<Running>,
    window: Option<(Window, WebView)>,
    status: Arc<Mutex<String>>,
    places: login::Places,
    stopping: bool,
    /// The desktop's thread, until it has ended.
    desktop: Option<std::thread::JoinHandle<()>>,
    /// Dropped when the event loop ends: the desktop's thread then knows it may simply return.
    ending: Option<std::sync::mpsc::Sender<()>>,
    #[cfg(target_os = "linux")]
    tray: Option<tracegate_desktop::tray::Shown>,
    #[cfg(not(target_os = "linux"))]
    tray: Option<native_tray::Tray>,
}

fn run(cli: Cli, data_dir: PathBuf) -> anyhow::Result<()> {
    #[allow(unused_mut)]
    let mut event_loop = EventLoopBuilder::<UserEvent>::with_user_event().build();
    #[cfg(target_os = "macos")]
    if cli.hidden {
        use tao::platform::macos::{ActivationPolicy, EventLoopExtMacOS};
        // No Dock icon while there is no window.
        event_loop.set_activation_policy(ActivationPolicy::Accessory);
    }
    let proxy: Proxy = Arc::new(Mutex::new(event_loop.create_proxy()));
    let quit = Arc::new(Notify::new());
    let mut args = cli.desktop.clone();
    // The window is shown when the desktop shows its UI; hidden, it is not.
    args.no_open = args.no_open || cli.hidden;
    // The desktop, on a thread of its own: the main thread is the window's.
    let (ending, ended) = std::sync::mpsc::channel::<()>();
    let desktop = {
        let (proxy, quit) = (proxy.clone(), quit.clone());
        std::thread::Builder::new().name("desktop".into()).spawn(move || {
            let ready = proxy.clone();
            let host = Host {
                shell: Arc::new(WindowShell(proxy.clone())),
                quit,
                ready: Some(Box::new(move |running| {
                    send(&ready, UserEvent::Ready(running));
                })),
            };
            let result = tokio::runtime::Builder::new_multi_thread().enable_all().build().map_err(anyhow::Error::from).and_then(
                |runtime| {
                    let result = runtime.block_on(tracegate_desktop::desktop(data_dir, args, host));
                    runtime.shutdown_timeout(Duration::from_secs(5));
                    result
                },
            );
            let failed = result.is_err();
            send(&proxy, UserEvent::Stopped(result.err().map(|e| format!("{e:#}"))));
            // The event loop ends on that, unless it cannot take it now: a dialog open when the
            // system stops Tracegate (SIGTERM) holds it. The desktop has stopped, so the app ends.
            if let Err(std::sync::mpsc::RecvTimeoutError::Timeout) = ended.recv_timeout(Duration::from_secs(10)) {
                tracing::warn!(
                    "the desktop has stopped but the window did not end within 10s (a dialog open?): Tracegate ends now"
                );
                std::process::exit(if failed { 1 } else { 0 });
            }
        })?
    };
    let mut state = State {
        proxy: proxy.clone(),
        quit,
        running: None,
        window: None,
        status: Arc::new(Mutex::new("Starting…".into())),
        places: login::Places::of_this_user(),
        stopping: false,
        tray: None,
        desktop: Some(desktop),
        ending: Some(ending),
    };
    event_loop.run(move |event, target, control_flow| {
        *control_flow = ControlFlow::Wait;
        match event {
            Event::UserEvent(UserEvent::Ready(running)) => {
                state.running = Some(running);
                state.refresh();
                state.show_tray();
                // The status line follows what runs.
                let proxy = state.proxy.clone();
                std::thread::spawn(move || {
                    while {
                        std::thread::sleep(Duration::from_secs(3));
                        send(&proxy, UserEvent::Refresh)
                    } {}
                });
            }
            Event::UserEvent(UserEvent::Show(link)) => state.show_window(target, Some(&link)),
            Event::UserEvent(UserEvent::Act(action)) => state.act(action, target),
            Event::UserEvent(UserEvent::OwnInBrowser(url)) => state.own_in_browser(url),
            Event::UserEvent(UserEvent::Downloaded(path)) => {
                confirm::info("Saved", &format!("Saved as {}", path.display()));
            }
            Event::UserEvent(UserEvent::Refresh) => state.refresh(),
            Event::UserEvent(UserEvent::Stopped(problem)) => {
                if let Some(problem) = problem {
                    confirm::error(&problem);
                }
                state.window = None;
                state.tray = None;
                *control_flow = ControlFlow::Exit;
            }
            // Closed, the window hides in the tray; with no tray icon to come back from, closing it
            // asks whether to quit.
            Event::WindowEvent { event: WindowEvent::CloseRequested, .. } => {
                if state.tray_shown() {
                    state.hide_window(target)
                } else {
                    state.act(Action::Quit, target)
                }
            }
            #[cfg(target_os = "macos")]
            Event::Reopen { .. } => state.act(Action::Open, target),
            // The end of the app, whatever ended it: Quit, or the system (logging out, Quit in the
            // Dock), which asks nothing and waits for nothing.
            Event::LoopDestroyed => state.let_go(),
            _ => {}
        }
    });
}

impl State {
    /// Whether the tray icon is there to bring the window back (on Linux: whether a panel shows it).
    fn tray_shown(&self) -> bool {
        #[cfg(target_os = "linux")]
        return self.tray.as_ref().is_some_and(|tray| tray.on_a_panel());
        #[cfg(not(target_os = "linux"))]
        return self.tray.is_some();
    }

    /// Stops the desktop if it still runs, and waits (a while) until it has: its commands are
    /// handed back and the workspace let go, for the next start.
    fn let_go(&mut self) {
        drop(self.ending.take());
        let Some(desktop) = self.desktop.take() else { return };
        if !desktop.is_finished() {
            tracing::info!("Tracegate is ended by the system: the desktop stops first");
            self.quit.notify_one();
            let until = std::time::Instant::now() + Duration::from_secs(15);
            while !desktop.is_finished() && std::time::Instant::now() < until {
                std::thread::sleep(Duration::from_millis(50));
            }
        }
        if desktop.is_finished() {
            let _ = desktop.join();
        } else {
            tracing::warn!("the desktop did not stop within 15s: Tracegate ends without waiting for it");
        }
    }

    fn act(&mut self, action: Action, target: &EventLoopWindowTarget<UserEvent>) {
        let Some(running) = self.running.clone() else { return };
        match action {
            Action::Open => self.show_window(target, None),
            Action::Browser => {
                std::thread::spawn(move || match running.sign_in_link() {
                    Ok(link) => open_in_browser(&link),
                    Err(e) => tracing::warn!("cannot open the UI in the browser: {e}"),
                });
            }
            Action::ToggleLogin => {
                let on = !login::enabled(&self.places);
                if let Err(e) = login::set(&self.places, on, &login::command()) {
                    confirm::error(&format!(
                        "Tracegate could not {} starting at login: {e}",
                        if on { "turn on" } else { "turn off" }
                    ));
                }
                self.refresh();
            }
            Action::Quit => {
                if self.stopping {
                    return;
                }
                if confirm::quit(running.commands_running()) {
                    self.stopping = true;
                    self.hide_window(target);
                    self.refresh();
                    // The desktop stops (its commands too), then says so: the app ends then.
                    self.quit.notify_one();
                }
            }
        }
    }

    /// Shows the window. Made the first time, signed in with `link` (or one asked for now).
    fn show_window(&mut self, target: &EventLoopWindowTarget<UserEvent>, link: Option<&str>) {
        if self.stopping {
            return;
        }
        if self.window.is_none() {
            let Some(link) = link else {
                // A link first: asked over the API, from a thread of its own.
                if let Some(running) = self.running.clone() {
                    let proxy = self.proxy.clone();
                    std::thread::spawn(move || match running.sign_in_link() {
                        Ok(link) => {
                            send(&proxy, UserEvent::Show(link));
                        }
                        Err(e) => tracing::warn!("cannot open the window: {e}"),
                    });
                }
                return;
            };
            match self.make_window(target, link) {
                Ok(made) => self.window = Some(made),
                Err(e) => {
                    confirm::error(&format!("Tracegate cannot open its window ({e:#}); it is opened in the browser instead."));
                    open_in_browser(link);
                    return;
                }
            }
        }
        #[cfg(target_os = "macos")]
        {
            use tao::platform::macos::{ActivationPolicy, EventLoopWindowTargetExtMacOS};
            target.set_activation_policy_at_runtime(ActivationPolicy::Regular);
        }
        if let Some((window, _)) = &self.window {
            window.set_visible(true);
            window.set_minimized(false);
            window.set_focus();
            tracing::info!("the window is shown");
        }
    }

    fn hide_window(&mut self, _target: &EventLoopWindowTarget<UserEvent>) {
        if let Some((window, _)) = &self.window {
            window.set_visible(false);
            tracing::info!("the window is hidden: Tracegate goes on in the tray");
        }
        #[cfg(target_os = "macos")]
        {
            use tao::platform::macos::{ActivationPolicy, EventLoopWindowTargetExtMacOS};
            _target.set_activation_policy_at_runtime(ActivationPolicy::Accessory);
        }
    }

    fn make_window(&self, target: &EventLoopWindowTarget<UserEvent>, link: &str) -> anyhow::Result<(Window, WebView)> {
        const SIZE: usize = 256;
        let icon = tao::window::Icon::from_rgba(tracegate_desktop::icon::rgba(SIZE), SIZE as u32, SIZE as u32).ok();
        let window = WindowBuilder::new()
            .with_title("Tracegate")
            .with_inner_size(LogicalSize::new(1280.0, 840.0))
            .with_min_inner_size(LogicalSize::new(720.0, 480.0))
            .with_window_icon(icon)
            .build(target)?;
        let own = own_origins(self.running.as_ref());
        let builder = WebViewBuilder::new()
            .with_url(link)
            // The page knows it is in the app (to say that a key is touched in the browser).
            .with_initialization_script("window.__TRACEGATE_APP__ = true;")
            // The page copies addresses and keys to the clipboard (Linux and Windows ask for this).
            .with_clipboard(true)
            .with_on_page_load_handler(|event, url| {
                if matches!(event, wry::PageLoadEvent::Finished) {
                    tracing::info!("the window shows {}", url.split(['?', '#']).next().unwrap_or_default());
                }
            })
            .with_navigation_handler({
                let own = own.clone();
                move |url: String| {
                    if is_own(&own, &url) || ["about:", "blob:", "data:"].iter().any(|s| url.starts_with(s)) {
                        return true;
                    }
                    // Another site: the browser, not this window.
                    if url.starts_with("http://") || url.starts_with("https://") || url.starts_with("mailto:") {
                        open_in_browser(&url);
                    }
                    false
                }
            })
            .with_new_window_req_handler({
                let proxy = self.proxy.clone();
                move |url: String, _features| {
                    if is_own(&own, &url) {
                        send(&proxy, UserEvent::OwnInBrowser(url));
                    } else if url.starts_with("http://") || url.starts_with("https://") {
                        open_in_browser(&url);
                    }
                    NewWindowResponse::Deny
                }
            })
            .with_download_started_handler(|_url: String, path: &mut PathBuf| {
                let name = path.file_name().map(|n| n.to_os_string()).unwrap_or_else(|| "download".into());
                let folder = downloads();
                let _ = std::fs::create_dir_all(&folder);
                *path = unused(&folder.join(name));
                true
            })
            .with_download_completed_handler({
                let proxy = self.proxy.clone();
                move |url: String, path: Option<PathBuf>, done: bool| match (done, path) {
                    (true, Some(path)) if !path.as_os_str().is_empty() => {
                        send(&proxy, UserEvent::Downloaded(path));
                    }
                    (true, _) => tracing::info!("downloaded {url} into {}", downloads().display()),
                    (false, _) => tracing::warn!("the download of {url} did not finish"),
                }
            });
        #[cfg(target_os = "linux")]
        let webview = {
            use tao::platform::unix::WindowExtUnix;
            use webkit2gtk::{SettingsExt, WebViewExt};
            use wry::WebViewBuilderExtUnix;
            use wry::WebViewExtUnix;
            let vbox = window.default_vbox().ok_or_else(|| anyhow::anyhow!("the window has no box for the page"))?;
            let webview = builder.build_gtk(vbox)?;
            // A page may ask for a new window without a click just before (a key touch, sent to
            // the browser once the API asked for it): WebKitGTK refuses that by default. Every new
            // window goes to the handler above, which opens none here.
            if let Some(settings) = WebViewExt::settings(&webview.webview()) {
                settings.set_javascript_can_open_windows_automatically(true);
            }
            webview
        };
        #[cfg(not(target_os = "linux"))]
        let webview = builder.build(&window)?;
        Ok((window, webview))
    }

    /// A page of the desktop that the page wanted in a new window: in the browser, signed in there.
    fn own_in_browser(&self, url: String) {
        let Some(running) = self.running.clone() else { return };
        std::thread::spawn(move || {
            let path = own_origins(Some(&running)).iter().find_map(|o| url.strip_prefix(o.as_str())).unwrap_or("/").to_string();
            match running.sign_in_link() {
                Ok(link) => open_in_browser(&format!("{link}&to={}", encode(&path))),
                Err(e) => tracing::warn!("cannot open {url} in the browser: {e}"),
            }
        });
    }

    fn refresh(&mut self) {
        let text = match (&self.running, self.stopping) {
            (_, true) => "Stopping…".to_string(),
            (None, _) => "Starting…".to_string(),
            (Some(running), false) => match running.commands_running() {
                0 => format!("Running at {}", running.url),
                1 => format!("Running at {} · 1 command running", running.url),
                n => format!("Running at {} · {n} commands running", running.url),
            },
        };
        *self.status.lock().unwrap_or_else(|e| e.into_inner()) = text.clone();
        #[cfg(target_os = "linux")]
        if let Some(tray) = &self.tray {
            tray.refresh();
        }
        #[cfg(not(target_os = "linux"))]
        if let Some(tray) = &self.tray {
            tray.refresh(&text, login::enabled(&self.places));
        }
    }

    fn show_tray(&mut self) {
        let proxy = self.proxy.clone();
        let act: Arc<dyn Fn(Action) + Send + Sync> = Arc::new(move |action| {
            send(&proxy, UserEvent::Act(action));
        });
        #[cfg(target_os = "linux")]
        let shown = {
            let (status, places) = (self.status.clone(), self.places.clone());
            let on = |action: Action| -> tracegate_desktop::tray::Open {
                let act = act.clone();
                Arc::new(move || act(action))
            };
            tracegate_desktop::tray::show(tracegate_desktop::tray::Menu {
                open: on(Action::Open),
                status: Arc::new(move || status.lock().unwrap_or_else(|e| e.into_inner()).clone()),
                browser: on(Action::Browser),
                at_login: Arc::new(move || login::enabled(&places)),
                set_at_login: {
                    let act = act.clone();
                    Arc::new(move |_on| act(Action::ToggleLogin))
                },
                quit: on(Action::Quit),
            })
        };
        #[cfg(not(target_os = "linux"))]
        let shown = {
            let status = self.status.lock().unwrap_or_else(|e| e.into_inner()).clone();
            native_tray::Tray::new(&status, login::enabled(&self.places), act)
        };
        match shown {
            Ok(tray) => {
                #[cfg(target_os = "macos")]
                tracing::info!("the icon is shown in the menu bar");
                #[cfg(windows)]
                tracing::info!("the icon is shown in the notification area");
                self.tray = Some(tray);
            }
            Err(e) => tracing::warn!("no tray icon: {e}; closing the window asks whether to quit Tracegate"),
        }
    }
}

/// The addresses of the desktop's own pages: as the window has them (localhost) and as programs do.
fn own_origins(running: Option<&Running>) -> Vec<String> {
    running.map(|r| vec![tracegate::owner::browser_base(&r.url), r.url.clone()]).unwrap_or_default()
}

fn is_own(own: &[String], url: &str) -> bool {
    own.iter().any(|o| url == o.as_str() || url.strip_prefix(o.as_str()).is_some_and(|rest| rest.starts_with(['/', '?', '#'])))
}

/// A path for the `to` of a sign-in link.
fn encode(path: &str) -> String {
    path.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' | b'/' => (b as char).to_string(),
            _ => format!("%{b:02X}"),
        })
        .collect()
}

/// This user's Downloads folder.
fn downloads() -> PathBuf {
    let home =
        std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" }).map(PathBuf::from).unwrap_or_else(|| ".".into());
    home.join("Downloads")
}

/// `path`, or `name (2).ext` and so on when it is taken: a download never replaces a file.
fn unused(path: &Path) -> PathBuf {
    if !path.exists() {
        return path.to_path_buf();
    }
    let stem = path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    let ext = path.extension().map(|e| format!(".{}", e.to_string_lossy())).unwrap_or_default();
    (2..).map(|n| path.with_file_name(format!("{stem} ({n}){ext}"))).find(|p| !p.exists()).unwrap_or_else(|| path.to_path_buf())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_window_keeps_the_desktops_pages_and_sends_the_rest_to_the_browser() {
        let own = vec!["http://localhost:8787".to_string(), "http://127.0.0.1:8787".to_string()];
        assert!(is_own(&own, "http://localhost:8787/items/1"));
        assert!(is_own(&own, "http://127.0.0.1:8787"));
        assert!(is_own(&own, "http://localhost:8787?x"));
        assert!(!is_own(&own, "http://localhost:87870/"), "another port");
        assert!(!is_own(&own, "http://localhost:8787.evil.example/"));
        assert!(!is_own(&own, "https://github.com/"));
        assert_eq!(encode("/api/documents/d 1/content?x=1&y"), "/api/documents/d%201/content%3Fx%3D1%26y");
    }

    #[test]
    fn a_download_never_replaces_a_file() {
        let dir = std::env::temp_dir().join(format!("tracegate-app-dl-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let first = dir.join("proof-x.json");
        assert_eq!(unused(&first), first);
        std::fs::write(&first, "1").unwrap();
        assert_eq!(unused(&first), dir.join("proof-x (2).json"));
        std::fs::write(dir.join("proof-x (2).json"), "2").unwrap();
        assert_eq!(unused(&first), dir.join("proof-x (3).json"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
