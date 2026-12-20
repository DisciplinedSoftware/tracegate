//! The menu-bar icon on macOS: its menu opens the UI (signed in) and quits Tracegate, as the tray
//! icon does on Linux. AppKit wants the main thread, and an event loop running there: so on macOS
//! the program runs on a thread of its own, and the main thread waits until the icon is asked for
//! ([`show`]); then it runs AppKit for as long as the program lives. When nothing asks for it (a
//! command such as `verify`, or a start that only opens the UI of the Tracegate already running),
//! it only waits for the program.

use std::panic::AssertUnwindSafe;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};

use tokio::sync::{Notify, oneshot};

struct Request {
    url: String,
    open: crate::tray::Open,
    quit: Arc<Notify>,
    shown: oneshot::Sender<Result<(), String>>,
}

/// Where [`show`] asks the main thread for the icon, while the program runs.
static ASK: Mutex<Option<mpsc::Sender<Request>>> = Mutex::new(None);
/// The main thread runs AppKit: only the program's thread can end the process.
static RUNNING_APPKIT: AtomicBool = AtomicBool::new(false);

/// Runs `program` on a thread of its own and keeps the main thread for AppKit. Returns what the
/// program returns, unless the icon was shown: then the process ends with the program.
pub fn run(program: impl FnOnce() -> anyhow::Result<()> + Send + 'static) -> anyhow::Result<()> {
    let (ask, asked) = mpsc::channel();
    *ASK.lock().unwrap_or_else(|e| e.into_inner()) = Some(ask);
    let worker = std::thread::Builder::new().name("tracegate".into()).spawn(move || {
        let result = std::panic::catch_unwind(AssertUnwindSafe(program))
            .unwrap_or_else(|_| Err(anyhow::anyhow!("Tracegate stopped on an internal error")));
        // No more asking: the main thread stops waiting for it.
        ASK.lock().unwrap_or_else(|e| e.into_inner()).take();
        if RUNNING_APPKIT.load(Ordering::SeqCst) {
            let code = match &result {
                Ok(()) => 0,
                Err(e) => {
                    eprintln!("Error: {e:?}");
                    1
                }
            };
            std::process::exit(code);
        }
        result
    })?;
    match asked.recv() {
        Ok(request) => {
            RUNNING_APPKIT.store(true, Ordering::SeqCst);
            run_appkit(request)
        }
        Err(_) => worker.join().unwrap_or_else(|_| Err(anyhow::anyhow!("Tracegate stopped on an internal error"))),
    }
}

/// Shows the icon of the desktop reached at `url`, from the main thread. Its menu opens the UI
/// with `open` and stops Tracegate by waking `quit`.
pub async fn show(url: String, open: crate::tray::Open, quit: Arc<Notify>) -> Result<(), String> {
    let (shown, answer) = oneshot::channel();
    let ask = ASK.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let ask = ask.ok_or("the menu bar is not available to this program")?;
    ask.send(Request { url, open, quit, shown }).map_err(|_| "the menu bar is not available to this program")?;
    let shown = answer.await.unwrap_or_else(|_| Err("the menu bar did not answer".into()));
    if shown.is_ok() {
        tracing::info!("the icon is shown in the menu bar");
    }
    shown
}

fn run_appkit(request: Request) -> ! {
    use objc2::MainThreadMarker;
    use objc2_app_kit::{NSApplication, NSApplicationActivationPolicy};
    let main_thread = MainThreadMarker::new().expect("AppKit runs on the main thread");
    let app = NSApplication::sharedApplication(main_thread);
    // No Dock icon and no menus of its own: the icon in the menu bar is all of it.
    app.setActivationPolicy(NSApplicationActivationPolicy::Accessory);
    // Made once the event loop runs, as tray-icon asks on macOS.
    dispatch2::DispatchQueue::main().exec_async(move || {
        let made = icon(&request);
        let answer = made.as_ref().map(|_| ()).map_err(Clone::clone);
        if let Ok(icon) = made {
            // Kept for as long as the process lives.
            std::mem::forget(icon);
        }
        let _ = request.shown.send(answer);
    });
    app.run();
    // AppKit's loop returns only when something stops it, and nothing here does.
    loop {
        std::thread::park();
    }
}

fn icon(request: &Request) -> Result<tray_icon::TrayIcon, String> {
    use tray_icon::menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem};
    let open_item = MenuItem::new("Open Tracegate", true, None);
    let address = MenuItem::new(&request.url, false, None);
    let quit_item = MenuItem::new("Quit Tracegate", true, None);
    let menu = Menu::new();
    menu.append_items(&[&open_item, &address, &PredefinedMenuItem::separator(), &quit_item]).map_err(|e| e.to_string())?;
    let (open_id, quit_id) = (open_item.id().clone(), quit_item.id().clone());
    let (open, quit) = (request.open.clone(), request.quit.clone());
    MenuEvent::set_event_handler(Some(Arc::new(move |event: MenuEvent| {
        if event.id == open_id {
            // From a thread of its own: making the sign-in link asks the API.
            let open = open.clone();
            std::thread::spawn(move || open());
        } else if event.id == quit_id {
            quit.notify_one();
        }
    })));
    // 18 points high, drawn at twice that for Retina screens.
    const SIZE: usize = 36;
    let image = tray_icon::Icon::from_rgba(crate::icon::rgba(SIZE), SIZE as u32, SIZE as u32).map_err(|e| e.to_string())?;
    tray_icon::TrayIconBuilder::new()
        .with_menu(Box::new(menu))
        .with_tooltip(format!("Tracegate: {}", request.url))
        .with_icon(image)
        .build()
        .map_err(|e| e.to_string())
}
