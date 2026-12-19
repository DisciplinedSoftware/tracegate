//! Sending queued revisions and requests to the publication service, in the background.
//!
//! [`step`] does one pass: for each shared project that is not paused, it checks automatic
//! sharing, sends the requests that wait (revoked links, withdrawal), then the queued revisions,
//! oldest first. Each revision is staged, then only the objects the service lacks are sent, each
//! from where the service says it stopped, then it is committed. A failure leaves everything as
//! it was and is retried later, backing off. No transaction is held while the network is used.

use std::io::{Read, Seek, SeekFrom};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use chrono::{DateTime, Utc};
use rusqlite::{OptionalExtension, params};
use serde_json::{Value, json};
use tracegate_types::publication::{Manifest, Receipt};

use super::{secrets, sharing};
use crate::db::App;
use crate::error::{AppError, Result};

/// How much of an object one request sends.
static CHUNK: AtomicUsize = AtomicUsize::new(4 * 1024 * 1024);
/// How often automatic sharing looks for changes.
pub const AUTO_EVERY: Duration = Duration::from_secs(10);

/// Sends objects in parts of this many bytes (tests use small parts).
pub fn set_chunk_size(bytes: usize) {
    CHUNK.store(bytes.max(1), Ordering::Relaxed);
}

#[derive(Debug)]
pub enum SendError {
    /// No answer: the service is down, unreachable, or the connection broke.
    Unreachable(String),
    /// The service answered with a refusal.
    Refused(u16, String),
}

impl std::fmt::Display for SendError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SendError::Unreachable(m) => write!(f, "the service cannot be reached: {m}"),
            SendError::Refused(status, m) => write!(f, "the service refused ({status}): {m}"),
        }
    }
}

type Sent<T> = std::result::Result<T, SendError>;

pub struct Client {
    base: String,
    credential: String,
    agent: ureq::Agent,
}

impl Client {
    pub fn new(service_url: &str, credential: &str) -> Client {
        let agent: ureq::Agent = ureq::Agent::config_builder()
            .http_status_as_error(false)
            .timeout_connect(Some(Duration::from_secs(10)))
            .timeout_global(Some(Duration::from_secs(300)))
            .build()
            .into();
        Client { base: format!("{}/api/publish", service_url.trim_end_matches('/')), credential: credential.to_string(), agent }
    }

    fn call(&self, method: &str, path: &str, body: Option<&[u8]>) -> Sent<Value> {
        let url = format!("{}{path}", self.base);
        let request = ureq::http::Request::builder()
            .method(method)
            .uri(&url)
            .header("Authorization", format!("Bearer {}", self.credential))
            .header("Content-Type", "application/octet-stream");
        let response = match body {
            Some(b) => self.agent.run(request.body(b.to_vec()).map_err(|e| SendError::Unreachable(e.to_string()))?),
            None => self.agent.run(request.body(()).map_err(|e| SendError::Unreachable(e.to_string()))?),
        };
        let mut response = response.map_err(|e| SendError::Unreachable(e.to_string()))?;
        let status = response.status().as_u16();
        let text = response.body_mut().read_to_string().map_err(|e| SendError::Unreachable(e.to_string()))?;
        let value: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
        if (200..300).contains(&status) {
            Ok(value)
        } else {
            Err(SendError::Refused(status, value["error"].as_str().map(str::to_string).unwrap_or(text)))
        }
    }

    pub fn whoami(&self) -> Sent<Value> {
        self.call("GET", "/whoami", None)
    }
    pub fn status(&self, project: &str) -> Sent<Value> {
        self.call("GET", &format!("/projects/{project}"), None)
    }
    fn stage(&self, project: &str, manifest: &[u8]) -> Sent<Value> {
        self.call("POST", &format!("/projects/{project}/revisions"), Some(manifest))
    }
    fn object_status(&self, project: &str, sha: &str) -> Sent<Value> {
        self.call("GET", &format!("/projects/{project}/objects/{sha}"), None)
    }
    fn object_put(&self, project: &str, sha: &str, offset: u64, bytes: &[u8]) -> Sent<Value> {
        self.call("PUT", &format!("/projects/{project}/objects/{sha}?offset={offset}"), Some(bytes))
    }
    fn commit(&self, project: &str, revision: u64) -> Sent<Value> {
        self.call("POST", &format!("/projects/{project}/revisions/{revision}/commit"), None)
    }
    pub fn links(&self, project: &str) -> Sent<Value> {
        self.call("GET", &format!("/projects/{project}/links"), None)
    }
    pub fn link_create(&self, project: &str, label: &str) -> Sent<Value> {
        self.call("POST", &format!("/projects/{project}/links"), Some(json!({ "label": label }).to_string().as_bytes()))
    }
    pub fn link_rotate(&self, project: &str, link: &str) -> Sent<Value> {
        self.call("POST", &format!("/projects/{project}/links/{link}/rotate"), None)
    }
    fn link_revoke(&self, project: &str, link: &str) -> Sent<Value> {
        self.call("DELETE", &format!("/projects/{project}/links/{link}"), None)
    }
    fn withdraw(&self, project: &str) -> Sent<Value> {
        self.call("POST", &format!("/projects/{project}/withdraw"), None)
    }
}

/// The clock [`step`] normally goes by.
pub fn now() -> DateTime<Utc> {
    Utc::now()
}

fn stamp(at: DateTime<Utc>) -> String {
    at.format("%Y-%m-%dT%H:%M:%S%.3fZ").to_string()
}

/// The wait before the next try: 5 s, doubling, at most 10 minutes.
fn backoff(attempts: i64) -> chrono::Duration {
    chrono::Duration::seconds((5i64 << attempts.clamp(0, 7)).min(600))
}

fn conn(app: &App) -> Result<std::sync::MutexGuard<'_, rusqlite::Connection>> {
    app.db.lock().map_err(|_| AppError::Internal("database lock poisoned".into()))
}

/// What one pass did, for logs and tests.
#[derive(Debug, Default)]
pub struct StepReport {
    pub committed: Vec<(String, u64)>,
    pub queued_by_auto: Vec<String>,
    pub problems: Vec<String>,
}

/// One pass over every shared project. `now` is the clock it goes by (tests move it).
pub fn step(app: &App, now: DateTime<Utc>) -> StepReport {
    let mut report = StepReport::default();
    let projects: Vec<String> = match conn(app).and_then(|c| {
        let mut stmt = c.prepare("SELECT project_id FROM sharing WHERE paused = 0 ORDER BY project_id")?;
        let rows = stmt.query_map([], |r| r.get(0))?.collect::<rusqlite::Result<Vec<String>>>()?;
        Ok(rows)
    }) {
        Ok(p) => p,
        Err(e) => {
            report.problems.push(e.to_string());
            return report;
        }
    };
    for project in projects {
        auto(app, &project, now, &mut report);
        run_requests(app, &project, now);
        if let Err(e) = send_queued(app, &project, now, &mut report) {
            report.problems.push(format!("{project}: {e}"));
        }
    }
    report
}

/// Automatic sharing: a new revision when the project changed since the last one.
fn auto(app: &App, project: &str, now: DateTime<Utc>, report: &mut StepReport) {
    let due = conn(app).and_then(|c| {
        Ok(c.query_row(
            "SELECT auto = 1 AND (auto_checked_at IS NULL OR auto_checked_at <= ?2)
                AND NOT EXISTS (SELECT 1 FROM publications WHERE project_id = ?1 AND state IN ('queued', 'sending', 'conflict'))
               FROM sharing WHERE project_id = ?1",
            params![project, stamp(now - chrono::Duration::from_std(AUTO_EVERY).unwrap_or_default())],
            |r| r.get::<_, bool>(0),
        )?)
    });
    if !matches!(due, Ok(true)) {
        return;
    }
    // Nothing changed in the store since the last look: no revision is built (building one reads
    // the whole project under the store's lock). What changed is then compared with the last
    // revision, so a change elsewhere, or one that publishes nothing new, queues nothing.
    let changes = app.changes.load(std::sync::atomic::Ordering::Relaxed);
    let mut seen = app.auto_seen.lock().unwrap_or_else(|e| e.into_inner());
    if seen.get(project) == Some(&changes) {
        return;
    }
    if let Ok(c) = conn(app) {
        let _ = c.execute("UPDATE sharing SET auto_checked_at = ?2 WHERE project_id = ?1", params![project, stamp(now)]);
    }
    match app.run("share_auto_queue", json!({ "project_id": project }), "rest") {
        Ok(v) => {
            seen.insert(project.to_string(), changes);
            if !v.is_null() {
                report.queued_by_auto.push(project.to_string());
            }
        }
        Err(e) => report.problems.push(format!("{project}: automatic sharing: {e}")),
    }
}

/// Sends the requests of a project that are due. Errors stay on each request.
pub fn run_requests(app: &App, project: &str, now: DateTime<Utc>) {
    let pending: Vec<(String, String, String, i64)> = match conn(app).and_then(|c| {
        let mut stmt = c.prepare(
            "SELECT id, kind, target, attempts FROM share_requests
              WHERE project_id = ?1 AND state = 'pending' AND (next_try_at IS NULL OR next_try_at <= ?2) ORDER BY created_at",
        )?;
        let rows = stmt
            .query_map(params![project, stamp(now)], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }) {
        Ok(p) => p,
        Err(_) => return,
    };
    if pending.is_empty() {
        return;
    }
    let client = match client(app, project) {
        Ok(c) => c,
        Err(e) => {
            for (id, _, _, attempts) in &pending {
                note_request(app, id, *attempts, now, &e.to_string());
            }
            return;
        }
    };
    for (id, kind, target, attempts) in pending {
        let result = match kind.as_str() {
            "link_revoke" => client.link_revoke(project, &target),
            _ => client.withdraw(project),
        };
        match result {
            // A link or project the service does not know is not shown by it either.
            Ok(_) | Err(SendError::Refused(404, _)) => {
                if let Ok(c) = conn(app) {
                    let _ = c.execute(
                        "UPDATE share_requests SET state = 'done', done_at = ?2, last_error = '' WHERE id = ?1",
                        params![id, stamp(now)],
                    );
                    if kind == "withdraw" {
                        let _ = c.execute(
                            "UPDATE sharing SET server_head = NULL, updated_at = ?2 WHERE project_id = ?1",
                            params![project, stamp(now)],
                        );
                    }
                }
            }
            Err(e) => note_request(app, &id, attempts, now, &e.to_string()),
        }
    }
}

fn note_request(app: &App, id: &str, attempts: i64, now: DateTime<Utc>, error: &str) {
    if let Ok(c) = conn(app) {
        let _ = c.execute(
            "UPDATE share_requests SET attempts = attempts + 1, next_try_at = ?2, last_error = ?3 WHERE id = ?1",
            params![id, stamp(now + backoff(attempts)), error],
        );
    }
}

fn client(app: &App, project: &str) -> Result<Client> {
    let s = sharing(&*conn(app)?, project)?.ok_or_else(|| AppError::invalid("not shared"))?;
    let (credential, _) = secrets::credential(&s.service_url)
        .map_err(AppError::invalid)?
        .ok_or_else(|| AppError::invalid("no publisher credential is kept for this service"))?;
    Ok(Client::new(&s.service_url, &credential))
}

struct Queued {
    seq: i64,
    revision: u64,
    parent: Option<u64>,
    manifest: String,
    sha: String,
    attempts: i64,
    commit_sent: bool,
}

fn next_queued(app: &App, project: &str, now: DateTime<Utc>) -> Result<Option<Queued>> {
    Ok(conn(app)?
        .query_row(
            "SELECT seq, revision, parent_revision, manifest, manifest_sha256, attempts, commit_sent, next_try_at FROM publications
              WHERE project_id = ?1 AND state IN ('queued', 'sending') ORDER BY seq LIMIT 1",
            [project],
            |r| {
                let due: Option<String> = r.get(7)?;
                Ok((
                    Queued {
                        seq: r.get(0)?,
                        revision: r.get::<_, i64>(1)? as u64,
                        parent: r.get::<_, Option<i64>>(2)?.map(|p| p as u64),
                        manifest: r.get(3)?,
                        sha: r.get(4)?,
                        attempts: r.get(5)?,
                        commit_sent: r.get::<_, i64>(6)? != 0,
                    },
                    due,
                ))
            },
        )
        .optional()?
        .filter(|(_, due)| due.as_deref().is_none_or(|d| d <= stamp(now).as_str()))
        .map(|(q, _)| q))
}

/// Sends the queued revisions of a project, oldest first, until one cannot go.
fn send_queued(app: &App, project: &str, now: DateTime<Utc>, report: &mut StepReport) -> Result<()> {
    while let Some(q) = next_queued(app, project, now)? {
        let client = match client(app, project) {
            Ok(c) => c,
            Err(e) => {
                retry_later(app, project, &q, now, &e.to_string())?;
                return Ok(());
            }
        };
        {
            let c = conn(app)?;
            c.execute("UPDATE sharing SET last_attempt_at = ?2 WHERE project_id = ?1", params![project, stamp(now)])?;
            c.execute("UPDATE publications SET state = 'sending' WHERE seq = ?1", [q.seq])?;
        }
        match send_one(app, &client, project, &q) {
            Ok(receipt) => {
                acknowledged(app, project, &q, &receipt, now)?;
                report.committed.push((project.to_string(), q.revision));
            }
            Err(SendError::Refused(409, m)) => {
                let c = conn(app)?;
                c.execute(
                    "UPDATE publications SET state = 'conflict', last_error = ?2, next_try_at = NULL WHERE seq = ?1",
                    params![q.seq, format!("{m}. Repair it: a new revision is made that follows what the service shows.")],
                )?;
                c.execute("UPDATE sharing SET last_error = ?2 WHERE project_id = ?1", params![project, m])?;
                return Ok(());
            }
            Err(e) => {
                retry_later(app, project, &q, now, &e.to_string())?;
                return Ok(());
            }
        }
    }
    Ok(())
}

fn retry_later(app: &App, project: &str, q: &Queued, now: DateTime<Utc>, error: &str) -> Result<()> {
    let c = conn(app)?;
    c.execute(
        "UPDATE publications SET attempts = attempts + 1, next_try_at = ?2, last_error = ?3 WHERE seq = ?1",
        params![q.seq, stamp(now + backoff(q.attempts)), error],
    )?;
    c.execute("UPDATE sharing SET last_error = ?2 WHERE project_id = ?1", params![project, error])?;
    Ok(())
}

fn acknowledged(app: &App, project: &str, q: &Queued, receipt: &Receipt, now: DateTime<Utc>) -> Result<()> {
    let c = conn(app)?;
    c.execute(
        "UPDATE publications SET state = 'committed', acked_at = ?2, receipt = ?3, last_error = '', next_try_at = NULL WHERE seq = ?1",
        params![q.seq, stamp(now), serde_json::to_string(receipt)?],
    )?;
    c.execute(
        "UPDATE sharing SET server_head = ?2, server_last = MAX(server_last, ?2), last_success_at = ?3, last_error = '' WHERE project_id = ?1",
        params![project, q.revision as i64, stamp(now)],
    )?;
    Ok(())
}

fn receipt_of(v: &Value) -> Sent<Receipt> {
    serde_json::from_value(v["receipt"].clone()).map_err(|e| SendError::Refused(502, format!("an answer without a receipt: {e}")))
}

/// Stages, sends what is missing, commits. The service shows the revision only once committed.
fn send_one(app: &App, client: &Client, project: &str, q: &Queued) -> Sent<Receipt> {
    let status = client.status(project)?;
    let head = status["head"].as_u64();
    if head != q.parent && !(q.commit_sent && head == Some(q.revision)) {
        // Shown already (the acknowledgment was lost), or the service moved on: staging says which.
        if head.is_none_or(|h| h < q.revision) {
            return Err(SendError::Refused(
                409,
                format!(
                    "revision {} follows revision {}, but the service shows {}",
                    q.revision,
                    q.parent.map(|p| p.to_string()).unwrap_or_else(|| "none".into()),
                    head.map(|h| h.to_string()).unwrap_or_else(|| "none".into())
                ),
            ));
        }
    }
    let staged = client.stage(project, q.manifest.as_bytes())?;
    if staged["state"] == "committed" {
        let receipt = receipt_of(&staged)?;
        if receipt.manifest_sha256 != q.sha {
            return Err(SendError::Refused(409, "the service shows other content under this revision".into()));
        }
        return Ok(receipt);
    }
    let manifest: Manifest = serde_json::from_str(&q.manifest).map_err(|e| SendError::Refused(500, e.to_string()))?;
    for m in staged["missing"].as_array().cloned().unwrap_or_default() {
        let sha = m["sha256"].as_str().unwrap_or("").to_string();
        let size = manifest.entries().find(|e| e.sha256 == sha).map(|e| e.size).unwrap_or(0);
        send_object(app, client, project, &sha, size)?;
    }
    if !q.commit_sent
        && let Ok(c) = conn(app)
    {
        // From here the service may show it, whatever answer comes back: never supersede it now.
        let _ = c.execute("UPDATE publications SET commit_sent = 1 WHERE seq = ?1", [q.seq]);
    }
    let committed = client.commit(project, q.revision)?;
    receipt_of(&committed)
}

/// Sends one object from where the service says it stopped.
fn send_object(app: &App, client: &Client, project: &str, sha: &str, size: u64) -> Sent<()> {
    let mut at = client.object_status(project, sha)?;
    if at["complete"] == true {
        return Ok(());
    }
    let mut file = app.blobs.open(sha).map_err(|e| SendError::Refused(500, format!("{sha} is not in the store here: {e}")))?;
    let chunk = CHUNK.load(Ordering::Relaxed);
    let mut buf = vec![0u8; chunk];
    let mut refused = 0;
    loop {
        let offset = at["received"].as_u64().unwrap_or(0);
        if offset >= size {
            return Ok(());
        }
        file.seek(SeekFrom::Start(offset)).map_err(|e| SendError::Refused(500, e.to_string()))?;
        let want = chunk.min((size - offset) as usize);
        file.read_exact(&mut buf[..want]).map_err(|e| SendError::Refused(500, e.to_string()))?;
        match client.object_put(project, sha, offset, &buf[..want]) {
            Ok(v) if v["complete"] == true => return Ok(()),
            Ok(v) => {
                refused = 0;
                at = v;
            }
            // The service has another part than expected: ask where it stands, and go on from there.
            Err(SendError::Refused(409, m)) => {
                refused += 1;
                if refused > 3 {
                    return Err(SendError::Refused(409, m));
                }
                at = client.object_status(project, sha)?;
            }
            Err(e) => return Err(e),
        }
    }
}
