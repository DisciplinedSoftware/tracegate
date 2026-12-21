//! The worker: takes jobs from the engine, runs their commands, reports back.
//!
//! Workers run inside the desktop that owns the workspace, on threads of its process, and
//! call the operations directly. Commands therefore run on the owner's machine, as the owner.
//! There are no remote workers: nothing outside this process can take a job. A worker uses only
//! `job_claim`, `job_heartbeat`, `job_complete`, `job_fail` and `document_add`.

use std::collections::BTreeMap;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use serde_json::{Map, Value, json};

use crate::db::App;
use crate::ops::job::MAX_LOG_BYTES;

pub mod tree;

/// How the worker reaches the engine: in the same process, on the same store.
pub struct Client(pub Arc<App>);

pub struct CallError {
    /// HTTP status equivalent of the failure.
    pub status: Option<u16>,
    pub message: String,
}

impl Client {
    pub fn local(app: Arc<App>) -> Client {
        Client(app)
    }

    /// Calls one operation by name.
    pub fn call(&self, name: &str, input: Value) -> Result<Value, CallError> {
        self.0.run(name, input, "worker").map_err(|e| CallError { status: Some(e.status()), message: e.to_string() })
    }

    /// For results that must not be lost: tries again while the store is busy.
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
        let input = json!({
            "worker": options.name, "pools": options.pools, "lease_seconds": options.lease_seconds,
            "host": host, "version": env!("CARGO_PKG_VERSION"), "capabilities": CAPABILITIES,
        });
        let claim = client.call("job_claim", input);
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

/// A document's name as a file name of the job's folder: its last part, without anything a path
/// could be made of.
fn safe_file_name(name: &str) -> String {
    let last = name.rsplit(['/', '\\']).next().unwrap_or_default();
    let clean: String =
        last.chars().map(|c| if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-') { c } else { '_' }).take(120).collect();
    let clean = clean.trim_start_matches('.').to_string();
    if clean.is_empty() { "file".into() } else { clean }
}

/// Puts what the job is given (`spec.given`: the artifacts its step uses and those handed in to
/// it) into the job's folder, as `given/<name>/<file>`, read from the store by the SHA-256 the
/// job was queued with and checked against it once written. `given.json` (`$TG_ALL_GIVEN`) lists
/// them all, links with their address only. Returns the variables that name them:
/// `TG_GIVEN_<NAME>` for the latest file of each name.
fn place_given(app: &App, spec: &Value, home: &Path) -> Result<Vec<(String, String)>, String> {
    let root = home.join("given");
    std::fs::create_dir_all(&root).map_err(|e| format!("The worker could not prepare {}: {e}.", root.display()))?;
    let mut manifest = Vec::new();
    let mut env = Vec::new();
    for entry in spec["given"].as_array().map(Vec::as_slice).unwrap_or_default() {
        let name = entry["name"].as_str().unwrap_or_default();
        let mut listed = entry.clone();
        if let Some(sha) = entry["sha256"].as_str() {
            if name.is_empty() || !name.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_') {
                return Err(format!("The job is given a file under '{name}', which is not an artifact name."));
            }
            let file = safe_file_name(entry["file"].as_str().unwrap_or_default());
            let dir = root.join(name);
            let problem = |e: String| format!("The file '{file}' given as '{name}' could not be put in the job's folder: {e}.");
            std::fs::create_dir_all(&dir).map_err(|e| problem(e.to_string()))?;
            // Two of one name that are called alike are kept apart.
            let mut path = dir.join(&file);
            for n in 2.. {
                if !path.exists() {
                    break;
                }
                path = dir.join(format!("{n}-{file}"));
            }
            let mut from = app.blobs.open(sha).map_err(|e| problem(e.to_string()))?;
            let mut to = File::create(&path).map_err(|e| problem(e.to_string()))?;
            std::io::copy(&mut from, &mut to).map_err(|e| problem(e.to_string()))?;
            drop(to);
            let (written, _) =
                File::open(&path).and_then(|mut f| crate::blobstore::digest(&mut f)).map_err(|e| problem(e.to_string()))?;
            if written != sha {
                return Err(format!(
                    "The file '{file}' given as '{name}' is not the one the job was queued with: its SHA-256 is {written}, not {sha}."
                ));
            }
            let path = path.to_string_lossy().into_owned();
            listed["path"] = json!(path);
            env.retain(|(k, _): &(String, String)| *k != format!("TG_GIVEN_{}", env_name(name)));
            env.push((format!("TG_GIVEN_{}", env_name(name)), path));
        }
        manifest.push(listed);
    }
    std::fs::write(home.join("given.json"), Value::Array(manifest).to_string())
        .map_err(|e| format!("The worker could not write given.json: {e}."))?;
    Ok(env)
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
    /// No heartbeat got through for longer than the lease: the engine has taken the job back by now.
    LeaseLost,
    /// This worker is shutting down.
    Stopped,
}

/// What this worker supports beyond plain commands; sent with every claim.
pub const CAPABILITIES: [&str; 2] = ["result_contract", "protected"];

/// Keeps the lease of a running job from a thread of its own, so that a server that is slow to
/// answer never holds up stopping the command. Tells the job's thread when the job was taken away,
/// or when no heartbeat has got through for longer than the lease.
struct Heartbeat {
    withdrawn: AtomicBool,
    last_ok: std::sync::Mutex<Instant>,
    done: AtomicBool,
}

impl Heartbeat {
    fn new() -> Heartbeat {
        Heartbeat {
            withdrawn: AtomicBool::new(false),
            last_ok: std::sync::Mutex::new(Instant::now()),
            done: AtomicBool::new(false),
        }
    }
    fn beat(&self, client: &Client, job_id: &str, token: &str, lease: f64) {
        match client.call("job_heartbeat", json!({ "job_id": job_id, "token": token, "lease_seconds": lease })) {
            Ok(v) => {
                *self.last_ok.lock().unwrap_or_else(|e| e.into_inner()) = Instant::now();
                if v["continue"] == json!(false) {
                    self.withdrawn.store(true, Ordering::Relaxed);
                }
            }
            // The item or its process was deleted.
            Err(e) if e.status == Some(404) => self.withdrawn.store(true, Ordering::Relaxed),
            Err(_) => {} // not reachable right now: keep working while the lease lasts
        }
    }
    fn silent_for(&self) -> Duration {
        self.last_ok.lock().unwrap_or_else(|e| e.into_inner()).elapsed()
    }
}

fn execute(client: &Client, options: &WorkerOptions, job: &Value, stop: &AtomicBool) {
    let text = |v: &Value| v.as_str().unwrap_or_default().to_string();
    let (job_id, token) = (text(&job["id"]), text(&job["token"]));
    let spec = &job["spec"];
    let command = text(&spec["command"]);
    let node = text(&job["node"]["name"]);
    let item = text(&job["item"]["name"]);
    // With a result contract the command reports an envelope and its artifacts are uploaded for this attempt.
    let strict = spec.get("result").is_some_and(Value::is_object);
    let protected = spec["protected"] == json!(true);
    tracing::info!("worker '{}' runs '{node}' for '{item}' ({job_id}, attempt {})", options.name, job["attempt"]);
    // `launched`: whether the command may have started. Only a protected job cares; an older
    // server would refuse the field, and never hands out protected jobs.
    let fail = |error: String, log: String, launched: bool| {
        tracing::warn!("job {job_id} failed: {error}");
        let mut report = json!({ "job_id": job_id, "token": token, "error": error, "log": log });
        if strict || protected {
            report["launched"] = json!(launched);
        }
        if let Err(e) = client.call_patiently("job_fail", report, stop) {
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
        Err(e) => return fail(format!("The worker could not prepare {}: {e}.", home.display()), String::new(), false),
    };
    let home = home.canonicalize().unwrap_or(home);
    let cwd = match spec["dir"].as_str().filter(|d| !d.is_empty()) {
        Some(dir) if Path::new(dir).is_dir() => PathBuf::from(dir),
        Some(dir) => {
            let _ = std::fs::remove_dir_all(&home);
            return fail(format!("The directory '{dir}' does not exist on worker '{}'.", options.name), String::new(), false);
        }
        None => home.join("work"),
    };
    let given = match place_given(&client.0, spec, &home) {
        Ok(given) => given,
        Err(problem) => {
            let _ = std::fs::remove_dir_all(&home);
            return fail(problem, String::new(), false);
        }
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
        ("TG_OPERATION_ID", text(&job["operation_id"])),
        ("TG_ATTEMPT_ID", text(&job["attempt_id"])),
        ("TG_DEFINITION_DIGEST", text(&job["definition_digest"])),
        ("TG_VARIABLES", home.join("variables.json").to_string_lossy().into_owned()),
        ("TG_OUTPUT", home.join("output.json").to_string_lossy().into_owned()),
        ("TG_SCRIPT", home.join(script_file).to_string_lossy().into_owned()),
        ("TG_ARTIFACTS", home.join("artifacts").to_string_lossy().into_owned()),
        ("TG_GIVEN", home.join("given").to_string_lossy().into_owned()),
        // Outside the names TG_GIVEN_<NAME> can take, whatever an artifact is called.
        ("TG_ALL_GIVEN", home.join("given.json").to_string_lossy().into_owned()),
    ] {
        env.insert(k.into(), v);
    }
    env.extend(given);
    if strict {
        env.insert("TG_RESULT_CONTRACT".into(), spec["result"].to_string());
    }
    if let Some(extra) = spec["env"].as_object() {
        for (k, v) in extra {
            env.insert(k.clone(), text(v));
        }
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
    let mut tree = match tree::Tree::spawn(&command, |process| {
        process.current_dir(&cwd).envs(&env).stdin(Stdio::null()).stdout(out).stderr(err);
    }) {
        Ok(t) => t,
        Err(e) => {
            let _ = std::fs::remove_dir_all(&home);
            return fail(format!("The command could not be started: {e}."), header, false);
        }
    };

    let timeout = Duration::from_secs_f64(spec["timeout_seconds"].as_f64().filter(|s| *s > 0.0).unwrap_or(3600.0));
    let lease = job["lease_seconds"].as_f64().unwrap_or(options.lease_seconds).max(1.0);
    let beat = Duration::from_secs_f64((lease / 3.0).clamp(0.2, 5.0));
    let heartbeat = Heartbeat::new();
    std::thread::scope(|scope| {
        // Heartbeats go on while the command runs and while its artifacts are uploaded.
        scope.spawn(|| {
            let mut next = Instant::now() + beat;
            while !heartbeat.done.load(Ordering::Relaxed) {
                if Instant::now() >= next {
                    heartbeat.beat(client, &job_id, &token, lease);
                    next = Instant::now() + beat;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
        });
        let ended = loop {
            match tree.ended() {
                Ok(Some(_)) => break Ended::Exited(tree.finish().map(tree::exit_code).unwrap_or(-1)),
                Ok(None) => {}
                Err(_) => break Ended::Exited(tree.finish().map(tree::exit_code).unwrap_or(-1)),
            }
            if stop.load(Ordering::Relaxed) {
                tree.stop();
                break Ended::Stopped;
            }
            if started.elapsed() > timeout {
                tree.stop();
                break Ended::TimedOut;
            }
            if heartbeat.withdrawn.load(Ordering::Relaxed) {
                tree.stop();
                break Ended::Withdrawn;
            }
            if heartbeat.silent_for() > Duration::from_secs_f64(lease) {
                tree.stop();
                break Ended::LeaseLost;
            }
            std::thread::sleep(Duration::from_millis(20));
        };
        finish(client, options, job, stop, &home, &header, ended, started, timeout, strict, &heartbeat, &fail);
        heartbeat.done.store(true, Ordering::Relaxed);
    });
    drop(tree);
    let _ = std::fs::remove_dir_all(&home);
}

/// After the command: reports how it ended, with its log, its output and its artifacts.
#[allow(clippy::too_many_arguments)]
fn finish(
    client: &Client,
    options: &WorkerOptions,
    job: &Value,
    stop: &AtomicBool,
    home: &Path,
    header: &str,
    ended: Ended,
    started: Instant,
    timeout: Duration,
    strict: bool,
    heartbeat: &Heartbeat,
    fail: &dyn Fn(String, String, bool),
) {
    let text = |v: &Value| v.as_str().unwrap_or_default().to_string();
    let (job_id, token) = (text(&job["id"]), text(&job["token"]));
    let node = text(&job["node"]["name"]);
    let protected = job["spec"]["protected"] == json!(true);
    let seconds = started.elapsed().as_secs_f64();
    let mut log = header.to_string() + &read_log(&home.join("output.log"));
    if !log.ends_with('\n') {
        log.push('\n');
    }
    match ended {
        Ended::Stopped if protected => {
            // A protected command stopped halfway may have had its effect: say so rather than let
            // the lease run out, so that a person looks at it at once.
            log.push_str(&format!("# stopped after {seconds:.1}s: the worker is shutting down\n"));
            fail("The command was stopped because its worker is shutting down.".into(), log, true);
        }
        Ended::Stopped => {
            tracing::info!("job {job_id}: stopped because the worker is shutting down; the engine will hand it out again")
        }
        Ended::Withdrawn => {
            tracing::info!("job {job_id}: the engine withdrew the job; its command was stopped");
            // What the job held is let go only now that nothing of it runs.
            if let Err(e) = client.call_patiently("job_stopped", json!({ "job_id": job_id, "token": token }), stop) {
                tracing::warn!("job {job_id}: could not say its command stopped: {}", e.message);
            }
        }
        Ended::LeaseLost => tracing::warn!(
            "job {job_id}: no heartbeat reached the server for longer than the lease; the command was stopped, as the engine has taken the job back"
        ),
        Ended::TimedOut => {
            log.push_str(&format!("# stopped after {seconds:.1}s: the time limit is {}s\n", timeout.as_secs_f64()));
            fail(format!("The command was stopped after its time limit of {}s.", timeout.as_secs_f64()), log, true);
        }
        Ended::Exited(code) => {
            log.push_str(&format!("# exit code {code} after {seconds:.1}s\n"));
            let mut output = Map::new();
            let mut envelope: Option<Value> = None;
            let mut result_problem: Option<String> = None;
            match std::fs::read_to_string(home.join("output.json")) {
                Ok(text) if text.trim().is_empty() => {
                    if strict {
                        result_problem = Some("$TG_OUTPUT is empty".into());
                    }
                }
                Ok(text) => match serde_json::from_str::<Value>(&text) {
                    Ok(Value::Object(map)) if strict => envelope = Some(Value::Object(map)),
                    Ok(Value::Object(map)) => output = map,
                    Ok(_) if strict => result_problem = Some("$TG_OUTPUT does not hold a JSON object".into()),
                    Ok(_) => log.push_str("# $TG_OUTPUT was ignored: it must hold a JSON object\n"),
                    Err(e) if strict => result_problem = Some(format!("$TG_OUTPUT is not valid JSON ({e})")),
                    Err(e) => log.push_str(&format!("# $TG_OUTPUT was ignored: it is not valid JSON ({e})\n")),
                },
                Err(e) if strict && e.kind() == std::io::ErrorKind::NotFound => {
                    result_problem = Some("the command wrote no $TG_OUTPUT".into())
                }
                Err(e) if strict => result_problem = Some(format!("$TG_OUTPUT cannot be read ({e})")),
                Err(_) => {}
            }
            if let Some(problem) = &result_problem {
                log.push_str(&format!("# no usable result: {problem}\n"));
            }
            // Only attach artifacts for a job that is still ours.
            if heartbeat.withdrawn.load(Ordering::Relaxed) || still_ours(client, &job_id, &token) == Some(false) {
                tracing::info!("job {job_id}: the engine withdrew the job; its result is discarded");
                return;
            }
            let mut files = Vec::new();
            files_under(&home.join("artifacts"), &home.join("artifacts"), &mut files);
            let mut uploaded: BTreeMap<String, (String, String)> = BTreeMap::new();
            let mut upload_failures = Vec::new();
            for (name, path) in files {
                // Streamed into the store, whatever its size, and hashed on the way.
                let stored = crate::blobstore::put_file(client.0.blobs.as_ref(), &path).map_err(|e| e.to_string());
                let attached = stored.and_then(|blob| {
                    let mut input = json!({
                        "name": name, "blob_sha256": blob.sha256, "author": options.name,
                        "description": format!("Produced by the command of '{node}', run {}.", job["run"]),
                    });
                    if strict {
                        // Bound to this attempt: only this attempt's result may cite it.
                        input["job_id"] = json!(job_id);
                        input["token"] = json!(token);
                    } else {
                        input["item_id"] = job["item"]["id"].clone();
                        input["node_id"] = job["node"]["id"].clone();
                        input["visit_id"] = job["visit_id"].clone();
                    }
                    let sha = blob.sha256;
                    client
                        .call_patiently("document_add", input, stop)
                        .map(|doc| (doc["id"].as_str().unwrap_or_default().to_string(), sha))
                        .map_err(|e| e.message)
                });
                match attached {
                    Ok(doc) => {
                        log.push_str(&format!("# attached {name}\n"));
                        uploaded.insert(name, doc);
                    }
                    Err(why) => {
                        log.push_str(&format!("# {name} was not attached: {why}\n"));
                        upload_failures.push(format!("{name}: {why}"));
                    }
                }
            }
            let report = if strict {
                // Evidence named by artifact gets the document it was uploaded as, and its digest.
                if let Some(evidence) = envelope.as_mut().and_then(|e| e.get_mut("evidence")).and_then(Value::as_array_mut) {
                    for entry in evidence.iter_mut() {
                        let Some(artifact) = entry.get("artifact").and_then(Value::as_str).map(str::to_string) else { continue };
                        if let Some((document_id, sha)) = uploaded.get(&artifact) {
                            entry["document_id"] = json!(document_id);
                            if entry.get("sha256").is_none() {
                                entry["sha256"] = json!(sha);
                            }
                        }
                    }
                }
                json!({ "job_id": job_id, "token": token, "exit_code": code, "log": log,
                        "result": envelope, "result_problem": result_problem, "upload_failures": upload_failures })
            } else {
                json!({ "job_id": job_id, "token": token, "exit_code": code, "output": output, "log": log })
            };
            match client.call_patiently("job_complete", report, stop) {
                Ok(v) if v["accepted"] == json!(false) => {
                    tracing::warn!("job {job_id}: {}", v["message"].as_str().unwrap_or("the result was not accepted"))
                }
                Ok(v) => tracing::info!("job {job_id}: exit code {code}, now {}", v["job"]["status"].as_str().unwrap_or("?")),
                Err(e) => tracing::warn!("job {job_id}: the result was not accepted: {}", e.message),
            }
        }
    }
}

/// Whether the job is still this worker's: `None` when the server cannot be reached.
fn still_ours(client: &Client, job_id: &str, token: &str) -> Option<bool> {
    match client.call("job_heartbeat", json!({ "job_id": job_id, "token": token })) {
        Ok(v) => Some(v["continue"] != json!(false)),
        Err(e) if e.status == Some(404) => Some(false),
        Err(_) => None,
    }
}
