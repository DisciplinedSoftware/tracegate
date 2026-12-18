//! How the desktop shows its UI.
//!
//! The runtime does not depend on how its UI is shown: the host hands a [`Shell`] a sign-in link
//! to the owner's local UI and the shell shows it. Today the only shell is the system browser.
//! A native window (a webview around the same bundled UI) is another implementation of this
//! trait; it needs nothing else from the runtime.

pub trait Shell: Send + Sync {
    /// Shows the UI at `url`: a one-time sign-in link to the owner's loopback address.
    fn show(&self, url: &str);
}

/// Opens the UI in the browser this desktop is set up with.
pub struct BrowserShell;

impl Shell for BrowserShell {
    fn show(&self, url: &str) {
        crate::tray::open_in_browser(url);
    }
}
