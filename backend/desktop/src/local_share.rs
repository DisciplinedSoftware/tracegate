//! The publication service on this machine, started with the desktop: for each loopback address a
//! project publishes to, and the one `--local-share` names. One that already answers there is used
//! as it is and left running; one the desktop started is stopped with it.

use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

/// How long a service started here has to answer.
const READY_WITHIN: Duration = Duration::from_secs(20);

/// A publication service the desktop started (stopped when this is dropped), or found running.
pub struct LocalShare {
    pub addr: SocketAddr,
    child: Option<Child>,
}

/// What answers at `addr`: the role it says (`share` for a publication service), or nothing.
fn role_at(addr: SocketAddr) -> Option<String> {
    let agent: ureq::Agent =
        ureq::Agent::config_builder().timeout_global(Some(Duration::from_millis(800))).http_status_as_error(false).build().into();
    let mut response = agent.get(format!("http://{addr}/api/health")).call().ok()?;
    let health: serde_json::Value = response.body_mut().read_json().ok()?;
    Some(health["role"].as_str().unwrap_or("").to_string())
}

/// The loopback address a sharing address names (`http://127.0.0.1:8790`, `http://localhost:8790`),
/// or nothing when it is on another machine.
pub fn loopback_of(service_url: &str) -> Option<SocketAddr> {
    let rest = service_url.strip_prefix("http://")?;
    let authority = rest.split(['/', '?', '#']).next()?;
    let (host, port) = match authority.rsplit_once(':') {
        Some((h, p)) if !p.contains(']') => (h, p.parse::<u16>().ok()?),
        _ => (authority, 80),
    };
    let host = host.trim_start_matches('[').trim_end_matches(']');
    let ip = if host.eq_ignore_ascii_case("localhost") {
        IpAddr::V4(Ipv4Addr::LOCALHOST)
    } else {
        // A name other than localhost is not looked up: it is not taken for this machine.
        host.parse::<IpAddr>().ok()?
    };
    ip.is_loopback().then_some(SocketAddr::new(ip, port))
}

/// The service's program: `TRACEGATE_SHARE_BIN`, else beside this program, else on the PATH.
fn program() -> PathBuf {
    if let Some(p) = std::env::var_os("TRACEGATE_SHARE_BIN") {
        return PathBuf::from(p);
    }
    let name = if cfg!(windows) { "tracegate-share.exe" } else { "tracegate-share" };
    std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(|d| d.join(name)))
        .filter(|p| p.exists())
        .unwrap_or_else(|| PathBuf::from(name))
}

impl LocalShare {
    /// The service at `addr`: the one that answers there, or one started with its data in
    /// `<workspace>/share-<port>` and the viewer from `viewer_dir`, once it answers.
    pub fn start(addr: SocketAddr, workspace: &Path, viewer_dir: Option<&Path>) -> anyhow::Result<LocalShare> {
        if !addr.ip().is_loopback() {
            anyhow::bail!("{addr} is not on this machine");
        }
        match role_at(addr) {
            Some(role) if role == "share" => {
                tracing::info!("the publication service at http://{addr} already runs: used as it is, left running");
                return Ok(LocalShare { addr, child: None });
            }
            Some(role) => anyhow::bail!("http://{addr} answers, but as '{role}', not as a publication service"),
            None => {}
        }
        if std::net::TcpListener::bind(addr).is_err() {
            anyhow::bail!("{addr} is taken by something that is not a publication service");
        }
        let data = workspace.join(format!("share-{}", addr.port()));
        let mut command = Command::new(program());
        command.arg("--data-dir").arg(&data).arg("--addr").arg(addr.to_string()).stdin(Stdio::null());
        if let Some(dir) = viewer_dir {
            command.arg("--viewer-dir").arg(dir);
        }
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            // A group of its own: Ctrl-C in the terminal stops the desktop, which then stops the
            // service after its last publication, not before.
            command.process_group(0);
        }
        #[cfg(target_os = "linux")]
        {
            use std::os::unix::process::CommandExt;
            // If the desktop dies without stopping it, it is stopped too. Linux ties this to the
            // thread that starts it, not the process: start it from one that lasts.
            unsafe {
                command.pre_exec(|| {
                    libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM);
                    Ok(())
                });
            }
        }
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            // No console window of its own (the app has none to share).
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            command.creation_flags(CREATE_NO_WINDOW);
        }
        let mut child =
            command.spawn().map_err(|e| anyhow::anyhow!("cannot start {}: {e}", command.get_program().to_string_lossy()))?;
        let started = Instant::now();
        loop {
            if role_at(addr).as_deref() == Some("share") {
                break;
            }
            if let Some(status) = child.try_wait()? {
                anyhow::bail!("the publication service stopped as it started ({status})");
            }
            if started.elapsed() > READY_WITHIN {
                let _ = child.kill();
                anyhow::bail!("the publication service did not answer at http://{addr} within {}s", READY_WITHIN.as_secs());
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        tracing::info!("publication service started at http://{addr}, data in {}", data.display());
        Ok(LocalShare { addr, child: Some(child) })
    }
}

impl Drop for LocalShare {
    fn drop(&mut self) {
        let Some(child) = self.child.as_mut() else { return };
        #[cfg(unix)]
        {
            // Asked to stop, as at a logout; made to after a few seconds.
            unsafe {
                libc::kill(child.id() as libc::pid_t, libc::SIGTERM);
            }
            let asked = Instant::now();
            while asked.elapsed() < Duration::from_secs(5) {
                if let Ok(Some(_)) = child.try_wait() {
                    tracing::info!("publication service at http://{} stopped", self.addr);
                    return;
                }
                std::thread::sleep(Duration::from_millis(50));
            }
        }
        let _ = child.kill();
        let _ = child.wait();
        tracing::info!("publication service at http://{} stopped", self.addr);
    }
}

#[cfg(test)]
mod tests {
    use super::loopback_of;

    #[test]
    fn a_sharing_address_on_this_machine_is_found() {
        assert_eq!(loopback_of("http://127.0.0.1:8790").unwrap().to_string(), "127.0.0.1:8790");
        assert_eq!(loopback_of("http://localhost:8791/").unwrap().to_string(), "127.0.0.1:8791");
        assert_eq!(loopback_of("http://[::1]:8792").unwrap().to_string(), "[::1]:8792");
        assert_eq!(loopback_of("http://127.0.0.1").unwrap().port(), 80);
        assert_eq!(loopback_of("https://127.0.0.1:8790"), None, "https is someone else's to start");
        assert_eq!(loopback_of("http://192.0.2.7:8790"), None);
        assert_eq!(loopback_of("http://share.example.org"), None);
    }
}
