//! The tray icon of the desktop: it opens the UI (signed in) and stops Tracegate. On Linux over the
//! StatusNotifierItem protocol (KDE, and GNOME with the AppIndicator extension, which Ubuntu ships
//! switched on); on macOS in the menu bar (`menubar`).

use std::sync::Arc;

use tokio::sync::Notify;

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
pub struct Shown(#[allow(dead_code)] ksni::Handle<linux::Mark>);
#[cfg(not(target_os = "linux"))]
pub struct Shown;

/// Opens the UI, signed in: makes a fresh sign-in link and shows it.
pub type Open = Arc<dyn Fn() + Send + Sync>;

/// Shows the tray icon of the desktop reached at `url`. Its menu opens the UI with `open`, and
/// stops Tracegate by waking `quit`. An error says why there is no icon (there is no
/// desktop session, or this is Windows); the server does without. On a desktop whose panel
/// shows no such icons, or does not yet (a server started at login may be up before the panel),
/// this succeeds, says so in the log, and the icon appears when the panel is ready for it.
pub async fn show(url: String, open: Open, quit: Arc<Notify>) -> Result<Shown, String> {
    #[cfg(target_os = "linux")]
    {
        use ksni::TrayMethods;
        linux::Mark { url, open, quit }.assume_sni_available(true).spawn().await.map(Shown).map_err(|e| e.to_string())
    }
    #[cfg(target_os = "macos")]
    {
        crate::menubar::show(url, open, quit).await.map(|()| Shown)
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        let _ = (url, open, quit);
        Err("a tray icon is shown on Linux desktops and in macOS's menu bar only".into())
    }
}

#[cfg(target_os = "linux")]
pub mod linux {
    use std::sync::Arc;

    use tokio::sync::Notify;

    pub struct Mark {
        pub url: String,
        pub open: super::Open,
        pub quit: Arc<Notify>,
    }

    impl Mark {
        /// Opens the UI from a thread of its own: making the sign-in link asks the API, which must
        /// not wait on the tray's D-Bus handler (the panel waits for its answer).
        fn open_ui(&self) {
            let open = self.open.clone();
            std::thread::spawn(move || open());
        }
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
            ksni::ToolTip { title: "Tracegate".into(), description: self.url.clone(), ..Default::default() }
        }
        fn watcher_offline(&self, _reason: ksni::OfflineReason) -> bool {
            tracing::warn!(
                "no tray icon for now: this desktop shows none (on GNOME the AppIndicator extension does); it appears when one does"
            );
            true
        }
        fn watcher_online(&self) {
            tracing::info!("the tray icon is shown");
        }
        /// A click on the icon itself, on desktops that tell it from opening the menu.
        fn activate(&mut self, _x: i32, _y: i32) {
            self.open_ui();
        }
        fn menu(&self) -> Vec<ksni::MenuItem<Self>> {
            use ksni::menu::StandardItem;
            vec![
                StandardItem {
                    label: "Open Tracegate".into(),
                    activate: Box::new(|this: &mut Self| this.open_ui()),
                    ..Default::default()
                }
                .into(),
                StandardItem { label: self.url.clone(), enabled: false, ..Default::default() }.into(),
                ksni::MenuItem::Separator,
                StandardItem {
                    label: "Quit".into(),
                    activate: Box::new(|this: &mut Self| this.quit.notify_one()),
                    ..Default::default()
                }
                .into(),
            ]
        }
    }
}
