//! The desktop program as a person starts it: one owner per workspace, a local API only its
//! own callers can use, MCP that goes through the owner, and nothing left running once it stops.

use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

const BIN: &str = env!("CARGO_BIN_EXE_tracegate");

struct Dir(PathBuf);
impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn scratch() -> Dir {
    Dir(std::env::temp_dir().join(format!("tracegate-desktop-{}", uuid::Uuid::new_v4().simple())))
}

struct Running(Child);
impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn start(dir: &Path) -> (Running, Value) {
    let child = Command::new(BIN)
        .args(["--no-open", "--workers", "1", "--addr", "127.0.0.1:0", "--data-dir"])
        .arg(dir)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let running = Running(child);
    let until = Instant::now() + Duration::from_secs(30);
    loop {
        if let Ok(text) = std::fs::read_to_string(dir.join("owner.json"))
            && let Ok(info) = serde_json::from_str::<Value>(&text)
        {
            return (running, info);
        }
        assert!(Instant::now() < until, "the desktop did not start");
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn agent() -> ureq::Agent {
    ureq::Agent::config_builder().http_status_as_error(false).max_redirects(0).build().into()
}

fn status_of(response: Result<ureq::http::Response<ureq::Body>, ureq::Error>) -> u16 {
    response.map(|r| r.status().as_u16()).unwrap_or(0)
}

#[cfg(unix)]
fn ask_to_stop(child: &Child) {
    unsafe {
        libc::kill(child.id() as i32, libc::SIGTERM);
    }
}

fn exited_within(child: &mut Child, limit: Duration) -> bool {
    let until = Instant::now() + limit;
    while Instant::now() < until {
        if child.try_wait().unwrap().is_some() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    false
}

#[test]
fn the_desktop_owns_its_workspace_alone_and_leaves_nothing_running() {
    let dir = scratch();
    let (mut running, info) = start(&dir.0);
    let base = info["url"].as_str().unwrap().to_string();
    let token = info["token"].as_str().unwrap().to_string();
    assert!(base.starts_with("http://127.0.0.1:"), "{base}");
    let a = agent();

    // Who it is; and its API answers only callers with the token of this run, on a local host name.
    let health: Value = a.get(format!("{base}/api/health")).call().unwrap().body_mut().read_json().unwrap();
    assert_eq!((health["name"].as_str(), health["role"].as_str()), (Some("tracegate"), Some("owner")));
    assert_eq!(status_of(a.get(format!("{base}/api/projects")).call()), 401);
    assert_eq!(status_of(a.get(format!("{base}/api/projects")).header("authorization", "Bearer wrong").call()), 401);
    let bearer = format!("Bearer {token}");
    let projects: Value =
        a.get(format!("{base}/api/projects")).header("authorization", &bearer).call().unwrap().body_mut().read_json().unwrap();
    assert_eq!(projects["projects"][0]["name"], "First project");
    assert_eq!(
        status_of(
            a.get(format!("{base}/api/projects")).header("authorization", &bearer).header("host", "tracegate.example.org").call()
        ),
        403,
        "a request addressed to another host name is refused (DNS rebinding)"
    );
    // Nothing outside the desktop takes jobs: there is no such route (only GET /jobs/{id} matches the path).
    let claim = status_of(
        a.post(format!("{base}/api/jobs/claim")).header("authorization", &bearer).send_json(json!({ "worker": "outside" })),
    );
    assert!(matches!(claim, 404 | 405), "{claim}");

    // A browser signs in with a one-time link: it gets the session cookie once.
    let ticket: Value = a
        .post(format!("{base}/api/session/ticket"))
        .header("authorization", &bearer)
        .send_empty()
        .unwrap()
        .body_mut()
        .read_json()
        .unwrap();
    let link = format!("{base}/api/session/open?ticket={}", ticket["ticket"].as_str().unwrap());
    let opened = a.get(&link).call().unwrap();
    assert_eq!(opened.status().as_u16(), 303);
    let cookie = opened.headers().get("set-cookie").unwrap().to_str().unwrap().to_string();
    assert!(cookie.contains("HttpOnly") && cookie.contains("SameSite=Strict"), "{cookie}");
    let session = cookie.split(';').next().unwrap().to_string();
    assert_eq!(status_of(a.get(format!("{base}/api/projects")).header("cookie", &session).call()), 200);
    assert_eq!(status_of(a.get(&link).call()), 401, "a sign-in link works once");

    // Started again, it shows the running one and leaves: there is never a second engine.
    let mut second = Command::new(BIN).args(["--no-open", "--data-dir"]).arg(&dir.0).stderr(Stdio::piped()).spawn().unwrap();
    assert!(exited_within(&mut second, Duration::from_secs(20)), "a second launch returns");
    let out = second.wait_with_output().unwrap();
    assert!(out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("already runs this workspace"));
    let seed = Command::new(BIN).args(["seed", "--data-dir"]).arg(&dir.0).output().unwrap();
    assert!(!seed.status.success(), "nothing else opens the store while it runs");
    assert!(String::from_utf8_lossy(&seed.stderr).contains("already runs the workspace"));
    let reset = Command::new(BIN).args(["reset-keys", "--data-dir"]).arg(&dir.0).output().unwrap();
    assert!(!reset.status.success(), "people's keys are not reset under a running desktop");
    assert!(String::from_utf8_lossy(&reset.stderr).contains("already runs the workspace"));

    // MCP over stdio works through the running desktop.
    let mut mcp = Command::new(BIN)
        .args(["mcp", "--data-dir"])
        .arg(&dir.0)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut input = mcp.stdin.take().unwrap();
    let mut output = BufReader::new(mcp.stdout.take().unwrap());
    let mut send = |message: Value| writeln!(input, "{message}").unwrap();
    let mut answer = |id: u64| -> Value {
        loop {
            let mut line = String::new();
            assert!(output.read_line(&mut line).unwrap() > 0, "the MCP server ended");
            let message: Value = serde_json::from_str(&line).unwrap();
            if message["id"] == id {
                return message;
            }
        }
    };
    send(json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {
        "protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": { "name": "test", "version": "0" } } }));
    assert_eq!(answer(1)["result"]["serverInfo"]["name"], "tracegate");
    send(json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }));
    send(json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list" }));
    let tools = answer(2);
    let names: Vec<&str> = tools["result"]["tools"].as_array().unwrap().iter().map(|t| t["name"].as_str().unwrap()).collect();
    assert!(names.contains(&"project_create") && !names.contains(&"job_claim"), "{names:?}");
    send(
        json!({ "jsonrpc": "2.0", "id": 3, "method": "tools/call", "params": { "name": "project_create", "arguments": { "name": "From MCP" } } }),
    );
    let made = answer(3);
    assert_eq!(made["result"]["structuredContent"]["name"], "From MCP", "{made}");
    let _ = mcp.kill();
    let _ = mcp.wait();
    // What MCP did is in the owner's store.
    let projects: Value =
        a.get(format!("{base}/api/projects")).header("authorization", &bearer).call().unwrap().body_mut().read_json().unwrap();
    assert!(projects["projects"].as_array().unwrap().iter().any(|p| p["name"] == "From MCP"));

    // Stopped, nothing of it runs: it no longer answers, and the store is free.
    #[cfg(unix)]
    {
        ask_to_stop(&running.0);
        assert!(exited_within(&mut running.0, Duration::from_secs(20)), "it stops when asked");
        assert!(!dir.0.join("owner.json").exists(), "it no longer advertises itself");
    }
    #[cfg(not(unix))]
    {
        running.0.kill().unwrap();
        running.0.wait().unwrap();
    }
    assert_eq!(status_of(a.get(format!("{base}/api/health")).call()), 0, "nothing answers any more");
    let mcp = Command::new(BIN).args(["mcp", "--data-dir"]).arg(&dir.0).stdin(Stdio::null()).output().unwrap();
    assert!(!mcp.status.success());
    assert!(String::from_utf8_lossy(&mcp.stderr).contains("start Tracegate first"));
    let seed = Command::new(BIN).args(["seed", "--data-dir"]).arg(&dir.0).output().unwrap();
    assert!(seed.status.success(), "the store is free again: {}", String::from_utf8_lossy(&seed.stderr));
    let reset = Command::new(BIN).args(["reset-keys", "--data-dir"]).arg(&dir.0).output().unwrap();
    assert!(reset.status.success(), "{}", String::from_utf8_lossy(&reset.stderr));
    assert!(String::from_utf8_lossy(&reset.stdout).contains("0 key(s) removed"));
}

#[test]
fn the_desktop_listens_on_loopback_only() {
    let dir = scratch();
    let out = Command::new(BIN).args(["--no-open", "--addr", "0.0.0.0:0", "--data-dir"]).arg(&dir.0).output().unwrap();
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("not a loopback address"));
}
