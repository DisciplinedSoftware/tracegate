//! The tray icon of the app (`tracegate-app`) on Linux, over the StatusNotifierItem protocol (KDE,
//! and GNOME with the AppIndicator extension, which Ubuntu ships switched on). The app gives the
//! [`Menu`]: what each item does. On macOS and Windows the app shows its icon itself (tray-icon).

use std::sync::Arc;

/// Something the menu does, from a thread of its own.
pub type Open = Arc<dyn Fn() + Send + Sync>;

/// The tray's menu, as the app wants it.
#[derive(Clone)]
pub struct Menu {
    /// Shows the app's window (also a click on the icon itself).
    pub open: Open,
    /// The line under it: whether it runs, at which address, and how many commands run.
    pub status: Arc<dyn Fn() -> String + Send + Sync>,
    /// Opens the UI in the system browser (for what the window cannot do, such as touching a key).
    pub browser: Open,
    /// Whether it starts at login, and the switch for it.
    pub at_login: Arc<dyn Fn() -> bool + Send + Sync>,
    pub set_at_login: Arc<dyn Fn(bool) + Send + Sync>,
    /// Asks whether to quit, and quits.
    pub quit: Open,
}

/// Opens an address in the browser the desktop is set up with.
pub fn open_in_browser(url: &str) {
    use std::process::{Command, Stdio};
    let mut command = if cfg!(target_os = "macos") {
        Command::new("open")
    } else if cfg!(windows) {
        let mut command = Command::new("cmd");
        command.args(["/C", "start", ""]);
        command
    } else {
        Command::new("xdg-open")
    };
    match command.arg(url).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn() {
        // Waited for, so that it does not stay behind as a zombie.
        Ok(mut child) => drop(std::thread::spawn(move || child.wait())),
        Err(e) => tracing::warn!("could not open {url} in a browser: {e}"),
    }
}

/// The icon in the tray, for as long as this is kept.
#[cfg(target_os = "linux")]
pub struct Shown(ksni::blocking::Handle<linux::Mark>, Arc<std::sync::atomic::AtomicBool>);

#[cfg(target_os = "linux")]
impl Shown {
    /// Reads the menu again (its status line, the login switch).
    pub fn refresh(&self) {
        self.0.update(|_| {});
    }
    /// Whether a panel shows the icon now (none does on a desktop without such icons, or before
    /// its panel is up).
    pub fn on_a_panel(&self) -> bool {
        self.1.load(std::sync::atomic::Ordering::Relaxed)
    }
}

/// Shows the tray icon. An error says why there is none (no desktop session); the app does without.
/// On a desktop whose panel shows no such icons, or does not yet (an app started at login may be up
/// before the panel), this succeeds, says so in the log, and the icon appears when the panel is ready.
#[cfg(target_os = "linux")]
pub fn show(menu: Menu) -> Result<Shown, String> {
    use ksni::blocking::TrayMethods;
    let online = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let mark = linux::Mark { menu, online: online.clone() };
    mark.assume_sni_available(true).spawn().map(|handle| Shown(handle, online)).map_err(|e| e.to_string())
}

#[cfg(target_os = "linux")]
pub mod linux {
    use std::sync::atomic::{AtomicBool, Ordering};

    pub struct Mark {
        pub menu: super::Menu,
        pub online: std::sync::Arc<AtomicBool>,
    }

    /// Runs a menu action from a thread of its own: the panel waits for the D-Bus handler's answer,
    /// and an action may ask the API or show a dialog.
    fn run(action: &super::Open) {
        let action = action.clone();
        std::thread::spawn(move || action());
    }

    impl ksni::Tray for Mark {
        fn id(&self) -> String {
            "tracegate".into()
        }
        fn title(&self) -> String {
            "Tracegate".into()
        }
        fn icon_pixmap(&self) -> Vec<ksni::Icon> {
            [22, 32, 48, 64].map(|size| ksni::Icon { width: size, height: size, data: crate::icon::argb(size as usize) }).into()
        }
        fn tool_tip(&self) -> ksni::ToolTip {
            ksni::ToolTip { title: "Tracegate".into(), description: (self.menu.status)(), ..Default::default() }
        }
        fn watcher_offline(&self, _reason: ksni::OfflineReason) -> bool {
            self.online.store(false, Ordering::Relaxed);
            tracing::warn!(
                "no tray icon for now: this desktop shows none (on GNOME the AppIndicator extension does); it appears when one does"
            );
            true
        }
        fn watcher_online(&self) {
            self.online.store(true, Ordering::Relaxed);
            tracing::info!("the tray icon is shown");
        }
        /// A click on the icon itself, on desktops that tell it from opening the menu.
        fn activate(&mut self, _x: i32, _y: i32) {
            run(&self.menu.open);
        }
        fn menu(&self) -> Vec<ksni::MenuItem<Self>> {
            use ksni::menu::{CheckmarkItem, StandardItem};
            vec![
                StandardItem {
                    label: "Open Tracegate".into(),
                    activate: Box::new(|this: &mut Self| run(&this.menu.open)),
                    ..Default::default()
                }
                .into(),
                StandardItem { label: (self.menu.status)(), enabled: false, ..Default::default() }.into(),
                StandardItem {
                    label: "Open in the browser".into(),
                    activate: Box::new(|this: &mut Self| run(&this.menu.browser)),
                    ..Default::default()
                }
                .into(),
                ksni::MenuItem::Separator,
                CheckmarkItem {
                    label: "Start at login".into(),
                    checked: (self.menu.at_login)(),
                    activate: Box::new(|this: &mut Self| {
                        let on = !(this.menu.at_login)();
                        (this.menu.set_at_login)(on);
                    }),
                    ..Default::default()
                }
                .into(),
                ksni::MenuItem::Separator,
                StandardItem {
                    label: "Quit Tracegate…".into(),
                    activate: Box::new(|this: &mut Self| run(&this.menu.quit)),
                    ..Default::default()
                }
                .into(),
            ]
        }
    }
}
