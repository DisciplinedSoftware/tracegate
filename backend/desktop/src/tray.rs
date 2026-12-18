//! The tray icon of the desktop: it opens the UI (signed in) and stops Tracegate. Linux only, over the StatusNotifierItem protocol (KDE, and GNOME with
//! the AppIndicator extension, which Ubuntu ships switched on).

use std::sync::Arc;

use tokio::sync::Notify;

/// The Tracegate mark as a panel wants it: `size` x `size` pixels, ARGB32 in network byte order.
/// The same drawing as `frontend/public/favicon.svg`: a blue square with round corners, and in
/// white a gate (a diamond) with the line that runs into it and out of it.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))] // drawn only for the Linux tray (and its test)
pub fn icon(size: usize) -> Vec<u8> {
    const BLUE: [f64; 3] = [29.0, 78.0, 216.0];
    const STROKE: f64 = 1.3;
    const LINES: [((f64, f64), (f64, f64)); 6] = [
        ((5.0, 16.0), (12.0, 16.0)),
        ((20.0, 16.0), (27.0, 16.0)),
        ((16.0, 9.0), (23.0, 16.0)),
        ((23.0, 16.0), (16.0, 23.0)),
        ((16.0, 23.0), (9.0, 16.0)),
        ((9.0, 16.0), (16.0, 9.0)),
    ];
    let to_line = |p: (f64, f64), (a, b): ((f64, f64), (f64, f64))| {
        let (dx, dy) = (b.0 - a.0, b.1 - a.1);
        let along = (((p.0 - a.0) * dx + (p.1 - a.1) * dy) / (dx * dx + dy * dy)).clamp(0.0, 1.0);
        ((p.0 - a.0 - along * dx).powi(2) + (p.1 - a.1 - along * dy).powi(2)).sqrt()
    };
    // Inside the square of 32 with corners of radius 7.
    let inside = |p: (f64, f64)| {
        let (qx, qy) = ((p.0 - 16.0).abs() - 9.0, (p.1 - 16.0).abs() - 9.0);
        (qx.max(0.0).powi(2) + qy.max(0.0).powi(2)).sqrt() + qx.max(qy).min(0.0) <= 7.0
    };
    const SAMPLES: usize = 4;
    let mut out = Vec::with_capacity(size * size * 4);
    for y in 0..size {
        for x in 0..size {
            let (mut covered, mut colour) = (0.0, [0.0; 3]);
            for sy in 0..SAMPLES {
                for sx in 0..SAMPLES {
                    let at = |pixel: usize, sample: usize| {
                        (pixel as f64 + (sample as f64 + 0.5) / SAMPLES as f64) * 32.0 / size as f64
                    };
                    let p = (at(x, sx), at(y, sy));
                    if !inside(p) {
                        continue;
                    }
                    covered += 1.0;
                    let white = LINES.iter().any(|line| to_line(p, *line) <= STROKE);
                    for (sum, blue) in colour.iter_mut().zip(BLUE) {
                        *sum += if white { 255.0 } else { blue };
                    }
                }
            }
            let alpha = covered / (SAMPLES * SAMPLES) as f64;
            out.push((alpha * 255.0).round() as u8);
            out.extend(colour.map(|sum| if covered > 0.0 { (sum / covered).round() as u8 } else { 0 }));
        }
    }
    out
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
pub struct Shown(#[allow(dead_code)] ksni::Handle<linux::Mark>);
#[cfg(not(target_os = "linux"))]
pub struct Shown;

/// Opens the UI, signed in: makes a fresh sign-in link and shows it.
pub type Open = Arc<dyn Fn() + Send + Sync>;

/// Shows the tray icon of the desktop reached at `url`. Its menu opens the UI with `open`, and
/// stops Tracegate by waking `quit`. An error says why there is no icon (there is no
/// desktop session, or this is not Linux); the server does without. On a desktop whose panel
/// shows no such icons, or does not yet (a server started at login may be up before the panel),
/// this succeeds, says so in the log, and the icon appears when the panel is ready for it.
pub async fn show(url: String, open: Open, quit: Arc<Notify>) -> Result<Shown, String> {
    #[cfg(target_os = "linux")]
    {
        use ksni::TrayMethods;
        linux::Mark { url, open, quit }.assume_sni_available(true).spawn().await.map(Shown).map_err(|e| e.to_string())
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (url, open, quit);
        Err("a tray icon is only shown on Linux desktops".into())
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
            [22, 32, 48, 64].map(|size| ksni::Icon { width: size, height: size, data: super::icon(size as usize) }).into()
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

#[cfg(test)]
mod tests {
    use super::icon;

    #[test]
    fn the_icon_is_the_mark_on_a_square_with_round_corners() {
        for size in [22, 32, 64] {
            let data = icon(size);
            assert_eq!(data.len(), size * size * 4);
            let pixel = |x: usize, y: usize| <[u8; 4]>::try_from(&data[(y * size + x) * 4..][..4]).unwrap();
            let at = |x: f64, y: f64| pixel((x * size as f64 / 32.0) as usize, (y * size as f64 / 32.0) as usize);
            assert_eq!(at(0.0, 0.0)[0], 0, "the corner is clear");
            assert_eq!(at(16.0, 16.0), [255, 29, 78, 216], "blue inside the gate");
            assert_eq!(at(8.0, 16.0), [255, 255, 255, 255], "the line into the gate is white");
            assert_eq!(at(19.5, 12.5), [255, 255, 255, 255], "so is the gate");
            assert_eq!(at(16.0, 3.0), [255, 29, 78, 216], "blue above it");
        }
    }
}
