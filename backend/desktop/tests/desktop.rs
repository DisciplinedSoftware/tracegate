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
    start_with(dir, &[])
}

fn start_with(dir: &Path, extra: &[&str]) -> (Running, Value) {
    // What it says goes beside its folder (inside, the folder would no longer be empty).
    let said = dir.with_extension("stderr");
    let child = Command::new(BIN)
        .args(["--no-open", "--workers", "1", "--addr", "127.0.0.1:0", "--data-dir"])
        .arg(dir)
        .args(extra)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(std::fs::File::create(&said).unwrap())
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
        assert!(Instant::now() < until, "the desktop did not start: {}", std::fs::read_to_string(&said).unwrap_or_default());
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
    assert!(!cookie.contains("Secure"), "on this machine, over HTTP: {cookie}");
    let session = cookie.split(';').next().unwrap().to_string();
    assert_eq!(status_of(a.get(format!("{base}/api/projects")).header("cookie", &session).call()), 200);
    assert_eq!(status_of(a.get(&link).call()), 401, "a sign-in link works once");
    assert_eq!(opened.headers().get("location").unwrap(), "/", "it lands on the UI");
    // A link may land on a page of the desktop (the app opens its own links in the browser so),
    // never on another site.
    let lands = |to: &str| {
        let ticket: Value = a
            .post(format!("{base}/api/session/ticket"))
            .header("authorization", &bearer)
            .send_empty()
            .unwrap()
            .body_mut()
            .read_json()
            .unwrap();
        let opened =
            a.get(format!("{base}/api/session/open?ticket={}&to={to}", ticket["ticket"].as_str().unwrap())).call().unwrap();
        assert_eq!(opened.status().as_u16(), 303);
        opened.headers().get("location").unwrap().to_str().unwrap().to_string()
    };
    assert_eq!(lands("%2Fapi%2Fdocuments%2Fd1%2Fcontent%3Fx%3D1"), "/api/documents/d1/content?x=1");
    for elsewhere in
        ["%2F%2Fevil.example%2F", "https%3A%2F%2Fevil.example%2F", "%2F%5Cevil.example", "evil", "%2Fa%0D%0ALocation%3A%20x"]
    {
        assert_eq!(lands(elsewhere), "/", "{elsewhere}");
    }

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

/// A certificate for `tracegate.test` and 127.0.0.1, made for this test only (its key is in the
/// test's scratch folder, gone with it).
fn test_certificate(dir: &Path) -> (PathBuf, PathBuf) {
    std::fs::create_dir_all(dir).unwrap();
    let key = rcgen::KeyPair::generate_for(&rcgen::PKCS_ECDSA_P256_SHA256).unwrap();
    let mut params = rcgen::CertificateParams::new(vec!["tracegate.test".to_string(), "127.0.0.1".to_string()]).unwrap();
    params.is_ca = rcgen::IsCa::ExplicitNoCa;
    params.key_usages = vec![rcgen::KeyUsagePurpose::DigitalSignature];
    params.extended_key_usages = vec![rcgen::ExtendedKeyUsagePurpose::ServerAuth];
    let cert = params.self_signed(&key).unwrap();
    let (cert_path, key_path) = (dir.join("cert.pem"), dir.join("key.pem"));
    std::fs::write(&cert_path, cert.pem()).unwrap();
    std::fs::write(&key_path, key.serialize_pem()).unwrap();
    (cert_path, key_path)
}

#[test]
fn other_machines_are_answered_only_when_asked_over_tls_and_at_the_names_given() {
    let dir = scratch();
    // Not without TLS and a name: refused before anything starts.
    let out = Command::new(BIN).args(["--no-open", "--remote", "127.0.0.1:0", "--data-dir"]).arg(&dir.0).output().unwrap();
    assert!(!out.status.success());
    let said = String::from_utf8_lossy(&out.stderr);
    assert!(said.contains("--tls-cert") && said.contains("--public-host"), "{said}");
    // Not from the environment either: only the command line turns it on.
    let out = Command::new(BIN)
        .args(["--no-open", "--data-dir"])
        .arg(&dir.0)
        .env("TRACEGATE_REMOTE", "0.0.0.0:0")
        .args(["openapi"])
        .output()
        .unwrap();
    assert!(out.status.success());
    // A default run answers this machine only, and says no address for others.
    let (running, info) = start(&dir.0);
    assert!(info.get("remote_url").is_none(), "{info}");
    let link = Command::new(BIN).args(["sign-in-link", "--data-dir"]).arg(&dir.0).output().unwrap();
    assert!(!link.status.success());
    assert!(String::from_utf8_lossy(&link.stderr).contains("answers this machine only"));
    drop(running);
    std::thread::sleep(Duration::from_millis(300));

    let (cert, key) = test_certificate(&dir.0.join("tls"));
    let data = dir.0.join("remote");
    let (cert_arg, key_arg) = (cert.to_str().unwrap(), key.to_str().unwrap());
    let (_running, info) = start_with(
        &data,
        &["--remote", "127.0.0.1:0", "--public-host", "tracegate.test", "--tls-cert", cert_arg, "--tls-key", key_arg],
    );
    let remote_url = info["remote_url"].as_str().unwrap().to_string();
    assert!(remote_url.starts_with("https://tracegate.test:"), "{remote_url}");
    let port = remote_url.rsplit(':').next().unwrap().to_string();
    let token = info["token"].as_str().unwrap().to_string();
    assert!(info["url"].as_str().unwrap().starts_with("http://127.0.0.1:"), "programs here keep the loopback address");
    // A client that trusts the certificate, reaching it at its address (also a name it answers to).
    let pem = std::fs::read(&cert).unwrap();
    let certs: Vec<ureq::tls::Certificate<'static>> = ureq::tls::parse_pem(&pem)
        .filter_map(|item| match item.unwrap() {
            ureq::tls::PemItem::Certificate(c) => Some(c),
            _ => None,
        })
        .collect();
    let tls = ureq::tls::TlsConfig::builder().root_certs(ureq::tls::RootCerts::new_with_certs(&certs)).build();
    let a: ureq::Agent =
        ureq::Agent::config_builder().http_status_as_error(false).max_redirects(0).tls_config(tls).build().into();
    let base = format!("https://127.0.0.1:{port}");
    let health = a.get(format!("{base}/api/health")).call();
    assert_eq!(health.as_ref().map(|r| r.status().as_u16()).map_err(|e| e.to_string()), Ok(200));
    // The token is needed there as here.
    assert_eq!(status_of(a.get(format!("{base}/api/projects")).call()), 401);
    let bearer = format!("Bearer {token}");
    assert_eq!(status_of(a.get(format!("{base}/api/projects")).header("authorization", &bearer).call()), 200);
    // Addressed to another name: refused, the UI's files and MCP included.
    for path in ["/api/projects", "/mcp", "/"] {
        let other = a.get(format!("{base}{path}")).header("authorization", &bearer).header("host", "rebound.example").call();
        assert_eq!(status_of(other), 403, "{path}");
    }
    // Nor as this machine's names, which are for its own address.
    let local_name = a.get(format!("{base}/api/projects")).header("authorization", &bearer).header("host", "localhost").call();
    assert_eq!(status_of(local_name), 403);
    // Nor asked from there to show itself: that is for a second start on this machine.
    let show = a.post(format!("{base}/api/desktop/show")).header("authorization", &bearer).send_empty();
    assert_eq!(status_of(show), 403);
    // Plain HTTP there gets no answer.
    assert_eq!(status_of(agent().get(format!("http://127.0.0.1:{port}/api/health")).call()), 0);
    // A browser there signs in with a one-time link, and gets a cookie sent over TLS only.
    let link = Command::new(BIN).args(["sign-in-link", "--data-dir"]).arg(&data).output().unwrap();
    assert!(link.status.success(), "{}", String::from_utf8_lossy(&link.stderr));
    let link = String::from_utf8_lossy(&link.stdout).trim().to_string();
    assert!(link.starts_with(&format!("{remote_url}/api/session/open?ticket=")), "{link}");
    let ticket = link.split_once("?").unwrap().1;
    let opened = a.get(format!("{base}/api/session/open?{ticket}")).call().unwrap();
    assert_eq!(opened.status().as_u16(), 303);
    let cookie = opened.headers().get("set-cookie").unwrap().to_str().unwrap().to_string();
    assert!(cookie.contains("Secure") && cookie.contains("HttpOnly"), "{cookie}");
    assert_eq!(status_of(a.get(format!("{base}/api/session/open?{ticket}")).call()), 401, "once");
    // The address of this machine is as it was: localhost names only.
    let local = info["url"].as_str().unwrap();
    let here =
        agent().get(format!("{local}/api/projects")).header("authorization", &bearer).header("host", "tracegate.test").call();
    assert_eq!(status_of(here), 403);
}

/// Started again while it runs, the desktop asks the running one to show itself (its window, or the
/// browser), with the token of the run; the second one leaves. Here the running one's browser is a
/// stand-in that notes what it was asked to open.
#[cfg(target_os = "linux")]
#[test]
fn a_second_start_asks_the_running_desktop_to_show_itself() {
    use std::os::unix::fs::PermissionsExt;
    let dir = scratch();
    let bin = dir.0.with_extension("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let noted = dir.0.with_extension("opened");
    let opener = bin.join("xdg-open");
    std::fs::write(&opener, format!("#!/bin/sh\necho \"$1\" >> '{}'\n", noted.display())).unwrap();
    std::fs::set_permissions(&opener, std::fs::Permissions::from_mode(0o755)).unwrap();
    let path = format!("{}:{}", bin.display(), std::env::var("PATH").unwrap_or_default());
    let child = Command::new(BIN)
        .args(["--no-open", "--workers", "1", "--addr", "127.0.0.1:0", "--data-dir"])
        .arg(&dir.0)
        .env("PATH", &path)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let _running = Running(child);
    let until = Instant::now() + Duration::from_secs(30);
    let info: Value = loop {
        if let Some(info) = std::fs::read_to_string(dir.0.join("owner.json")).ok().and_then(|t| serde_json::from_str(&t).ok()) {
            break info;
        }
        assert!(Instant::now() < until, "the desktop did not start");
        std::thread::sleep(Duration::from_millis(50));
    };
    // Not without the token.
    let url = info["url"].as_str().unwrap();
    assert_eq!(status_of(agent().post(format!("{url}/api/desktop/show")).send_empty()), 401);
    // A second start, which would show the UI: the running one does, and the second one leaves.
    let mut second = Command::new(BIN).args(["--data-dir"]).arg(&dir.0).stderr(Stdio::piped()).spawn().unwrap();
    assert!(exited_within(&mut second, Duration::from_secs(20)), "a second launch returns");
    assert!(second.wait().unwrap().success());
    let until = Instant::now() + Duration::from_secs(10);
    let opened = loop {
        let text = std::fs::read_to_string(&noted).unwrap_or_default();
        if !text.is_empty() {
            break text;
        }
        assert!(Instant::now() < until, "the running desktop opened nothing");
        std::thread::sleep(Duration::from_millis(50));
    };
    assert!(opened.trim().starts_with("http://localhost:") && opened.contains("/api/session/open?ticket="), "{opened}");
    let _ = std::fs::remove_dir_all(&bin);
    let _ = std::fs::remove_file(&noted);
}

/// The workers that asked for work lately, as the desktop at `info` lists them.
fn workers_of(info: &Value) -> Vec<Value> {
    let (base, token) = (info["url"].as_str().unwrap(), info["token"].as_str().unwrap());
    let until = Instant::now() + Duration::from_secs(30);
    loop {
        let listed: Value = agent()
            .get(format!("{base}/api/workers"))
            .header("authorization", format!("Bearer {token}"))
            .call()
            .unwrap()
            .body_mut()
            .read_json()
            .unwrap();
        let workers = listed["workers"].as_array().cloned().unwrap_or_default();
        if !workers.is_empty() {
            return workers;
        }
        assert!(Instant::now() < until, "no worker asked for work: {listed}");
        std::thread::sleep(Duration::from_millis(100));
    }
}

#[test]
fn the_desktops_workers_serve_every_pool_unless_told_otherwise() {
    let dir = scratch();
    let (running, info) = start(&dir.0);
    let workers = workers_of(&info);
    assert_eq!(workers.len(), 1, "{workers:?}");
    assert_eq!(workers[0]["pools"], json!(["*"]), "by default the desktop runs the commands of every pool");
    assert_eq!(workers[0]["online"], true);
    drop(running);

    let dir = scratch();
    let (_running, info) = start_with(&dir.0, &["--pool", "default", "--pool", "build"]);
    assert_eq!(workers_of(&info)[0]["pools"], json!(["default", "build"]), "--pool names the only pools served");
}
