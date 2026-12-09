//! The worker: takes jobs from the engine, runs their commands, reports back.
//!
//! The same loop runs in two places. Inside the server (`tracegate serve
//! --workers N`) it calls the operations directly. As its own process
//! (`tracegate worker --server URL`) it calls them over REST, so it can run on
//! any machine that reaches the server: the laptop that holds the code, or one
//! VM of many. Either way it uses only `job_claim`, `job_heartbeat`,
//! `job_complete`, `job_fail` and `document_add`.

use std::collections::BTreeMap;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use base64::Engine;
use base64::engine::general_purpose::STANDARD as B64;
use serde_json::{Map, Value, json};

use crate::db::App;
use crate::ops::{self, attach::MAX_DOCUMENT_BYTES, job::MAX_LOG_BYTES};

/// How the worker reaches the engine.
pub enum Client {
    /// In the same process, on the same data directory.
    Local(Arc<App>),
    /// Over the REST API of a Tracegate server.
    Remote { base: String, token: Option<String>, agent: ureq::Agent },
}

pub struct CallError {
    /// HTTP status (or its equivalent for a local call). `None` when the server could not be reached.
    pub status: Option<u16>,
    pub message: String,
}

impl Client {
    pub fn remote(server: &str, token: Option<String>) -> Client {
        let config =
            ureq::Agent::config_builder().http_status_as_error(false).timeout_global(Some(Duration::from_secs(120))).build();
        Client::Remote { base: server.trim_end_matches('/').to_string(), token, agent: config.into() }
    }

    /// Calls one operation by name. Over HTTP the route comes from the same registry the server uses.
    pub fn call(&self, name: &str, input: Value) -> Result<Value, CallError> {
        match self {
            Client::Local(app) => {
                app.run(name, input, "worker").map_err(|e| CallError { status: Some(e.status()), message: e.to_string() })
            }
            Client::Remote { base, token, agent } => {
                let op = ops::find(name)
                    .ok_or_else(|| CallError { status: Some(404), message: format!("unknown operation '{name}'") })?;
                let mut body = input.as_object().cloned().unwrap_or_default();
                let mut path = String::new();
                for part in op.path.split('/').filter(|p| !p.is_empty()) {
                    path.push('/');
                    match part.strip_prefix('{').and_then(|p| p.strip_suffix('}')) {
                        Some(param) => path.push_str(body.remove(param).as_ref().and_then(Value::as_str).unwrap_or_default()),
                        None => path.push_str(part),
                    }
                }
                let url = format!("{base}/api{path}");
                let unreachable = |e: ureq::Error| CallError { status: None, message: format!("{url}: {e}") };
                let mut request = match op.method {
                    "POST" => agent.post(&url),
                    other => {
                        return Err(CallError {
                            status: Some(400),
                            message: format!("the worker does not call {other} operations"),
                        });
                    }
                };
                if let Some(t) = token {
                    request = request.header("authorization", format!("Bearer {t}"));
                }
                let mut response = request.send_json(Value::Object(body)).map_err(unreachable)?;
                let status = response.status().as_u16();
                let value: Value = response.body_mut().read_json().unwrap_or(Value::Null);
                if (200..300).contains(&status) {
                    Ok(value)
                } else {
                    let message =
                        value["error"]["message"].as_str().map(str::to_string).unwrap_or_else(|| format!("HTTP {status}"));
                    Err(CallError { status: Some(status), message })
                }
            }
        }
    }

    /// What the server says about itself (`GET /api/health`). Always fine for a local client.
    pub fn health(&self) -> Result<Value, CallError> {
        match self {
            Client::Local(_) => Ok(json!({ "status": "ok", "token_required": true })),
            Client::Remote { base, agent, .. } => {
                let url = format!("{base}/api/health");
                let mut response =
                    agent.get(&url).call().map_err(|e| CallError { status: None, message: format!("{url}: {e}") })?;
                let status = response.status().as_u16();
                match response.body_mut().read_json::<Value>() {
                    Ok(v) if status == 200 && v["name"] == "tracegate" => Ok(v),
                    _ => Err(CallError {
                        status: Some(status),
                        message: format!("{url} is not a Tracegate server (HTTP {status})"),
                    }),
                }
            }
        }
    }

    /// For results that must not be lost: tries again while the server cannot be reached.
    fn call_patiently(&self, name: &str, input: Value, stop: &AtomicBool) -> Result<Value, CallError> {
        let mut wait = Duration::from_secs(1);
        loop {
            match self.call(name, input.clone()) {
                Err(e)
                    if e.status.is_none_or(|s| s >= 500) && wait < Duration::from_secs(60) && !stop.load(Ordering::Relaxed) =>
                {
                    tracing::warn!("{name} failed ({}); trying again in {}s", e.message, wait.as_secs());
                    std::thread::sleep(wait);
                    wait *= 2;
                }
                other => return other,
            }
        }
    }
}

#[derive(Clone)]
pub struct WorkerOptions {
    /// Shown on the jobs this worker runs.
    pub name: String,
    pub pools: Vec<String>,
    /// Where each job gets its scratch directory.
    pub workdir: PathBuf,
    /// How long to wait before asking again when there is no work.
    pub poll: Duration,
    pub lease_seconds: f64,
}

/// Whether a server URL points at this machine itself.
pub fn is_local_server(server: &str) -> bool {
    let rest = server.split_once("://").map(|(_, r)| r).unwrap_or(server);
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    let host_port = authority.rsplit_once('@').map(|(_, h)| h).unwrap_or(authority);
    let host = match host_port.strip_prefix('[') {
        Some(v6) => v6.split(']').next().unwrap_or_default(),
        None => host_port.rsplit_once(':').map(|(h, _)| h).unwrap_or(host_port),
    };
    host.eq_ignore_ascii_case("localhost") || host.parse::<std::net::IpAddr>().is_ok_and(|ip| ip.is_loopback())
}

pub fn host_name() -> String {
    std::fs::read_to_string("/proc/sys/kernel/hostname")
        .ok()
        .or_else(|| std::env::var("HOSTNAME").ok())
        .or_else(|| std::env::var("COMPUTERNAME").ok())
        .map(|h| h.trim().to_string())
        .unwrap_or_default()
}

/// One worker: asks for work until `stop` is set.
pub fn run(client: &Client, options: &WorkerOptions, stop: &AtomicBool) {
    let host = host_name();
    let mut unreachable = false;
    while !stop.load(Ordering::Relaxed) {
        let claim = client.call(
            "job_claim",
            json!({
                "worker": options.name, "pools": options.pools, "lease_seconds": options.lease_seconds,
                "host": host, "version": env!("CARGO_PKG_VERSION"),
            }),
        );
        match claim {
            Ok(v) if v["job"].is_object() => {
                unreachable = false;
                execute(client, options, &v["job"], stop);
                continue; // there may be more work: ask again right away
            }
            Ok(_) => unreachable = false,
            Err(e) => {
                if !unreachable {
                    tracing::warn!("worker '{}' cannot get work: {}", options.name, e.message);
                }
                unreachable = true;
            }
        }
        let until = Instant::now() + if unreachable { options.poll.max(Duration::from_secs(5)) } else { options.poll };
        while Instant::now() < until && !stop.load(Ordering::Relaxed) {
            std::thread::sleep(Duration::from_millis(50).min(options.poll));
        }
    }
}

/// Starts `count` workers on threads of this process.
pub fn spawn(
    client: Arc<Client>,
    options: WorkerOptions,
    count: usize,
    stop: Arc<AtomicBool>,
) -> Vec<std::thread::JoinHandle<()>> {
    (1..=count)
        .map(|n| {
            let (client, stop) = (client.clone(), stop.clone());
            let mut options = options.clone();
            if count > 1 {
                options.name = format!("{}-{n}", options.name);
            }
            std::thread::Builder::new()
                .name(format!("worker-{n}"))
                .spawn(move || run(&client, &options, &stop))
                .expect("could not start a worker thread")
        })
        .collect()
}

#[cfg(unix)]
fn signal_group(child: &Child, signal: i32) {
    // The command runs in its own process group, so that everything it started stops with it.
    unsafe {
        libc::killpg(child.id() as i32, signal);
    }
}

fn stop_command(child: &mut Child) {
    #[cfg(unix)]
    {
        signal_group(child, libc::SIGTERM);
        let deadline = Instant::now() + Duration::from_secs(3);
        while Instant::now() < deadline {
            if matches!(child.try_wait(), Ok(Some(_))) {
                return;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        signal_group(child, libc::SIGKILL);
    }
    let _ = child.kill();
    let _ = child.wait();
}

fn exit_code(status: std::process::ExitStatus) -> i64 {
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        if let Some(signal) = status.signal() {
            return 128 + signal as i64;
        }
    }
    status.code().unwrap_or(-1) as i64
}

/// The end of a log file, at most `MAX_LOG_BYTES`.
fn read_log(path: &Path) -> String {
    let Ok(mut file) = File::open(path) else { return String::new() };
    let len = file.metadata().map(|m| m.len()).unwrap_or(0);
    let keep = (MAX_LOG_BYTES - 4096) as u64;
    let mut prefix = String::new();
    if len > keep {
        let _ = file.seek(SeekFrom::Start(len - keep));
        prefix = format!("[... the first {} bytes of output were dropped ...]\n", len - keep);
    }
    let mut bytes = Vec::new();
    let _ = file.read_to_end(&mut bytes);
    prefix + &String::from_utf8_lossy(&bytes)
}

fn env_name(variable: &str) -> String {
    variable.chars().map(|c| if c.is_ascii_alphanumeric() { c.to_ascii_uppercase() } else { '_' }).collect()
}

fn files_under(dir: &Path, base: &Path, out: &mut Vec<(String, PathBuf)>) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    let mut entries: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
    entries.sort();
    for path in entries {
        if path.is_dir() {
            files_under(&path, base, out);
        } else if path.is_file() {
            let name = path.strip_prefix(base).unwrap_or(&path).to_string_lossy().replace(std::path::MAIN_SEPARATOR, "/");
            out.push((name, path));
        }
    }
}

enum Ended {
    Exited(i64),
    TimedOut,
    /// The engine took the job away (cancelled, closed by hand, or given to someone else).
    Withdrawn,
    /// This worker is shutting down.
    Stopped,
}

fn execute(client: &Client, options: &WorkerOptions, job: &Value, stop: &AtomicBool) {
    let text = |v: &Value| v.as_str().unwrap_or_default().to_string();
    let (job_id, token) = (text(&job["id"]), text(&job["token"]));
    let spec = &job["spec"];
    let command = text(&spec["command"]);
    let node = text(&job["node"]["name"]);
    let item = text(&job["item"]["name"]);
    tracing::info!("worker '{}' runs '{node}' for '{item}' ({job_id}, attempt {})", options.name, job["attempt"]);
    let fail = |error: String, log: String| {
        tracing::warn!("job {job_id} failed: {error}");
        if let Err(e) =
            client.call_patiently("job_fail", json!({ "job_id": job_id, "token": token, "error": error, "log": log }), stop)
        {
            tracing::warn!("job {job_id}: the failure could not be reported: {}", e.message);
        }
    };

    let script_file = spec["script_file"].as_str().filter(|f| !f.contains(['/', '\\'])).unwrap_or("script.sh");
    // A directory of its own for the job: scratch space, the output file and the artifacts.
    let home = options.workdir.join(format!("{job_id}-{}", job["attempt"]));
    let (scratch, artifacts) = (home.join("work"), home.join("artifacts"));
    let prepared = std::fs::create_dir_all(&scratch)
        .and_then(|_| std::fs::create_dir_all(&artifacts))
        .and_then(|_| std::fs::write(home.join("variables.json"), job["variables"].to_string()))
        // The script of a script task: the command names it as "$TG_SCRIPT".
        .and_then(|_| match spec["script"].as_str() {
            Some(script) => std::fs::write(home.join(script_file), script),
            None => Ok(()),
        })
        .and_then(|_| File::create(home.join("output.log")))
        .and_then(|log| Ok((log.try_clone()?, log)));
    let (out, err) = match prepared {
        Ok(pair) => pair,
        Err(e) => return fail(format!("The worker could not prepare {}: {e}.", home.display()), String::new()),
    };
    let home = home.canonicalize().unwrap_or(home);
    let cwd = match spec["dir"].as_str().filter(|d| !d.is_empty()) {
        Some(dir) if Path::new(dir).is_dir() => PathBuf::from(dir),
        Some(dir) => {
            let _ = std::fs::remove_dir_all(&home);
            return fail(format!("The directory '{dir}' does not exist on worker '{}'.", options.name), String::new());
        }
        None => home.join("work"),
    };

    let mut env: BTreeMap<String, String> = BTreeMap::new();
    if let Some(vars) = job["variables"].as_object() {
        for (k, v) in vars {
            let value = match v {
                Value::String(s) => s.clone(),
                Value::Number(_) | Value::Bool(_) => v.to_string(),
                _ => continue,
            };
            env.insert(format!("TG_VAR_{}", env_name(k)), value);
        }
    }
    for (k, v) in [
        ("TG_JOB_ID", job_id.clone()),
        ("TG_ITEM_ID", text(&job["item"]["id"])),
        ("TG_ITEM_NAME", item.clone()),
        ("TG_ITEM_REF", text(&job["item"]["external_ref"])),
        ("TG_PROCESS_ID", text(&job["process"]["id"])),
        ("TG_NODE_ID", text(&job["node"]["id"])),
        ("TG_RUN", job["run"].to_string()),
        ("TG_ATTEMPT", job["attempt"].to_string()),
        ("TG_VARIABLES", home.join("variables.json").to_string_lossy().into_owned()),
        ("TG_OUTPUT", home.join("output.json").to_string_lossy().into_owned()),
        ("TG_SCRIPT", home.join(script_file).to_string_lossy().into_owned()),
        ("TG_ARTIFACTS", home.join("artifacts").to_string_lossy().into_owned()),
    ] {
        env.insert(k.into(), v);
    }
    if let Some(extra) = spec["env"].as_object() {
        for (k, v) in extra {
            env.insert(k.clone(), text(v));
        }
    }

    let mut process = if cfg!(windows) { Command::new("cmd") } else { Command::new("sh") };
    process.arg(if cfg!(windows) { "/C" } else { "-c" }).arg(&command);
    process.current_dir(&cwd).envs(&env).stdin(Stdio::null()).stdout(out).stderr(err);
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        process.process_group(0);
    }
    let started = Instant::now();
    let header = format!(
        "$ {command}\n# worker {} on {}, in {}, run {} attempt {}, started {}\n",
        options.name,
        host_name(),
        cwd.display(),
        job["run"],
        job["attempt"],
        crate::db::now()
    );
    let mut child = match process.spawn() {
        Ok(c) => c,
        Err(e) => {
            let _ = std::fs::remove_dir_all(&home);
            return fail(format!("The command could not be started: {e}."), header);
        }
    };

    let timeout = Duration::from_secs_f64(spec["timeout_seconds"].as_f64().filter(|s| *s > 0.0).unwrap_or(3600.0));
    let lease = job["lease_seconds"].as_f64().unwrap_or(options.lease_seconds).max(1.0);
    let beat = Duration::from_secs_f64((lease / 3.0).clamp(0.2, 5.0));
    let mut next_beat = Instant::now() + beat;
    let held = |client: &Client| -> Option<bool> {
        match client.call("job_heartbeat", json!({ "job_id": job_id, "token": token, "lease_seconds": lease })) {
            Ok(v) => Some(v["continue"] != json!(false)),
            Err(e) if e.status == Some(404) => Some(false), // the item or its process was deleted
            Err(_) => None,                                 // not reachable right now: keep working
        }
    };
    let ended = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Ended::Exited(exit_code(status)),
            Ok(None) => {}
            Err(_) => break Ended::Exited(-1),
        }
        if stop.load(Ordering::Relaxed) {
            stop_command(&mut child);
            break Ended::Stopped;
        }
        if started.elapsed() > timeout {
            stop_command(&mut child);
            break Ended::TimedOut;
        }
        if Instant::now() >= next_beat {
            next_beat = Instant::now() + beat;
            if held(client) == Some(false) {
                stop_command(&mut child);
                break Ended::Withdrawn;
            }
        }
        std::thread::sleep(Duration::from_millis(40));
    };
    let seconds = started.elapsed().as_secs_f64();
    let mut log = header + &read_log(&home.join("output.log"));
    if !log.ends_with('\n') {
        log.push('\n');
    }

    match ended {
        Ended::Stopped => {
            tracing::info!("job {job_id}: stopped because the worker is shutting down; the engine will hand it out again")
        }
        Ended::Withdrawn => tracing::info!("job {job_id}: the engine withdrew the job; its command was stopped"),
        Ended::TimedOut => {
            log.push_str(&format!("# stopped after {seconds:.1}s: the time limit is {}s\n", timeout.as_secs_f64()));
            fail(format!("The command was stopped after its time limit of {}s.", timeout.as_secs_f64()), log);
        }
        Ended::Exited(code) => {
            log.push_str(&format!("# exit code {code} after {seconds:.1}s\n"));
            let mut output = Map::new();
            match std::fs::read_to_string(home.join("output.json")) {
                Ok(text) if text.trim().is_empty() => {}
                Ok(text) => match serde_json::from_str::<Value>(&text) {
                    Ok(Value::Object(map)) => output = map,
                    Ok(_) => log.push_str("# $TG_OUTPUT was ignored: it must hold a JSON object\n"),
                    Err(e) => log.push_str(&format!("# $TG_OUTPUT was ignored: it is not valid JSON ({e})\n")),
                },
                Err(_) => {}
            }
            // Only attach artifacts for a job that is still ours.
            if held(client) == Some(false) {
                tracing::info!("job {job_id}: the engine withdrew the job; its result is discarded");
            } else {
                let mut files = Vec::new();
                files_under(&home.join("artifacts"), &home.join("artifacts"), &mut files);
                for (name, path) in files {
                    let attached = std::fs::read(&path).map_err(|e| e.to_string()).and_then(|bytes| {
                        if bytes.len() > MAX_DOCUMENT_BYTES {
                            return Err(format!("it is larger than {} MB", MAX_DOCUMENT_BYTES / 1024 / 1024));
                        }
                        let input = json!({
                            "item_id": job["item"]["id"], "node_id": job["node"]["id"], "visit_id": job["visit_id"],
                            "name": name, "content_base64": B64.encode(&bytes), "author": options.name,
                            "description": format!("Produced by the command of '{node}', run {}.", job["run"]),
                        });
                        client.call_patiently("document_add", input, stop).map(|_| ()).map_err(|e| e.message)
                    });
                    match attached {
                        Ok(()) => log.push_str(&format!("# attached {name}\n")),
                        Err(why) => log.push_str(&format!("# {name} was not attached: {why}\n")),
                    }
                }
                let report = json!({ "job_id": job_id, "token": token, "exit_code": code, "output": output, "log": log });
                match client.call_patiently("job_complete", report, stop) {
                    Ok(v) => tracing::info!("job {job_id}: exit code {code}, now {}", v["job"]["status"].as_str().unwrap_or("?")),
                    Err(e) => tracing::warn!("job {job_id}: the result was not accepted: {}", e.message),
                }
            }
        }
    }
    let _ = std::fs::remove_dir_all(&home);
}

#[cfg(test)]
mod tests {
    use super::is_local_server;

    #[test]
    fn tells_local_servers_from_others() {
        for local in ["http://127.0.0.1:8787", "http://localhost:8787/", "https://LOCALHOST", "http://[::1]:8787", "127.0.0.1:1"]
        {
            assert!(is_local_server(local), "{local}");
        }
        for other in [
            "https://tracegate.example.org",
            "http://10.0.0.5:8787",
            "http://localhost.example.org",
            "http://127.0.0.1@evil.example",
        ] {
            assert!(!is_local_server(other), "{other}");
        }
    }
}
