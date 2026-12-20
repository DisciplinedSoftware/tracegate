//! The optional Tracegate publication service.
//!
//! It keeps what desktops publish and shows it read-only. It has no workflow runtime: it does
//! not depend on the `tracegate` crate, so it cannot evaluate a definition, run a command, fire a
//! timer or create a job (tests/boundary.rs keeps it that way). Its only jobs are:
//!
//! - **Publishers** (a desktop, with a credential made by `tracegate-share publisher add`) stage a
//!   revision of a project, send the objects the service lacks, and commit it. A revision becomes
//!   visible in one step, only once every object it lists is here and checked.
//! - **Viewers** hold a private, revocable link to one project. They exchange it for a session
//!   bound to that project, and read its published revisions. Nothing they can call changes
//!   anything but their own session.
//!
//! ```text
//! Publisher (Authorization: Bearer tgp_…)
//! GET    /api/publish/whoami
//! GET    /api/publish/projects/{p}                          head, staged revision
//! POST   /api/publish/projects/{p}/revisions                <manifest> → staged + missing objects
//! GET    /api/publish/projects/{p}/objects/{sha}            how much of it arrived
//! PUT    /api/publish/projects/{p}/objects/{sha}?offset=N   <bytes>
//! POST   /api/publish/projects/{p}/revisions/{r}/commit     → receipt
//! GET    /api/publish/projects/{p}/links                    POST: a new link (its token, once)
//! DELETE /api/publish/projects/{p}/links/{id}               POST …/{id}/rotate
//! POST   /api/publish/projects/{p}/withdraw
//!
//! Viewer (a link's token, then the session cookie of one project)
//! POST   /api/view/session                                   {token} → {project_id}
//! GET    /api/view/projects/{p}                              revisions, head, as of
//! GET    /api/view/projects/{p}/revisions/{r}                its manifest
//! GET    /api/view/projects/{p}/revisions/{r}/records/{sha}  a record (JSON)
//! GET    /api/view/projects/{p}/revisions/{r}/blobs/{sha}    a blob, as a download
//! DELETE /api/view/projects/{p}/session
//! ```

use std::collections::BTreeMap;
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use axum::body::{Body, Bytes};
use axum::extract::{DefaultBodyLimit, Path as UrlPath, Query, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post};
use axum::{Json, Router, middleware};
use rusqlite::{Connection, OptionalExtension, params};
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tracegate_types::publication::{Manifest, Receipt, is_sha256, sha256_hex};

/// How long a viewer session lasts at most; revocation ends it sooner, on the next request.
const SESSION_HOURS: i64 = 12;
/// The most one request may send of an object; larger objects come in several, by offset.
pub const MAX_CHUNK: usize = 16 * 1024 * 1024;
/// The largest manifest accepted.
const MAX_MANIFEST: usize = 64 * 1024 * 1024;

pub struct Config {
    pub data_dir: PathBuf,
    /// The most bytes the service keeps, objects and uploads in progress together. `None`: no limit.
    pub max_bytes: Option<u64>,
    /// Where the built viewer is (`viewer.html` and its assets). `None`: the API only.
    pub viewer_dir: Option<PathBuf>,
    /// Mark session cookies `Secure`: on whenever the service is reached over HTTPS.
    pub secure_cookies: bool,
}

pub struct Share {
    db: Mutex<Connection>,
    dir: PathBuf,
    max_bytes: Option<u64>,
    secure_cookies: bool,
    viewer_dir: Option<PathBuf>,
}

#[derive(Debug)]
pub struct ShareError {
    status: StatusCode,
    message: String,
}

impl ShareError {
    fn new(status: StatusCode, message: impl Into<String>) -> ShareError {
        ShareError { status, message: message.into() }
    }
    fn not_found() -> ShareError {
        ShareError::new(StatusCode::NOT_FOUND, "not found")
    }
    fn unauthorized(message: &str) -> ShareError {
        ShareError::new(StatusCode::UNAUTHORIZED, message)
    }
    fn conflict(message: impl Into<String>) -> ShareError {
        ShareError::new(StatusCode::CONFLICT, message)
    }
    fn invalid(message: impl Into<String>) -> ShareError {
        ShareError::new(StatusCode::UNPROCESSABLE_ENTITY, message)
    }
    fn storage() -> ShareError {
        ShareError::new(
            StatusCode::INSUFFICIENT_STORAGE,
            "the service has not enough room for this revision; nothing of it is shown",
        )
    }
}

impl From<rusqlite::Error> for ShareError {
    fn from(e: rusqlite::Error) -> ShareError {
        tracing::error!("storage: {e}");
        ShareError::new(StatusCode::INTERNAL_SERVER_ERROR, "storage error")
    }
}

impl From<std::io::Error> for ShareError {
    fn from(e: std::io::Error) -> ShareError {
        tracing::error!("files: {e}");
        ShareError::new(StatusCode::INTERNAL_SERVER_ERROR, "storage error")
    }
}

impl IntoResponse for ShareError {
    fn into_response(self) -> Response {
        (self.status, Json(json!({ "error": self.message }))).into_response()
    }
}

type Result<T> = std::result::Result<T, ShareError>;

const SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS service (key TEXT PRIMARY KEY, value TEXT NOT NULL);
-- Who may publish: a desktop installation. Only the digest of its credential is kept.
CREATE TABLE IF NOT EXISTS publishers (
    id           TEXT PRIMARY KEY,
    name         TEXT NOT NULL,
    token_sha256 TEXT NOT NULL UNIQUE,
    created_at   TEXT NOT NULL,
    revoked_at   TEXT
);
-- A project belongs to the publisher that first published it.
CREATE TABLE IF NOT EXISTS projects (
    id             TEXT PRIMARY KEY,
    publisher_id   TEXT NOT NULL REFERENCES publishers(id),
    head           INTEGER,
    -- The highest revision ever shown: a revision is never replaced by an older one, also after a withdrawal.
    last_revision  INTEGER NOT NULL DEFAULT 0,
    created_at     TEXT NOT NULL,
    withdrawn_at   TEXT
);
-- Committed revisions: complete, checked, visible.
CREATE TABLE IF NOT EXISTS revisions (
    project_id      TEXT NOT NULL REFERENCES projects(id),
    revision        INTEGER NOT NULL,
    parent          INTEGER,
    manifest_sha256 TEXT NOT NULL,
    manifest        TEXT NOT NULL,
    created_at      TEXT NOT NULL,
    committed_at    TEXT NOT NULL,
    PRIMARY KEY (project_id, revision)
);
-- The revision being sent, not visible until committed. One per project.
CREATE TABLE IF NOT EXISTS staged (
    project_id      TEXT PRIMARY KEY REFERENCES projects(id),
    revision        INTEGER NOT NULL,
    manifest_sha256 TEXT NOT NULL,
    manifest        TEXT NOT NULL,
    staged_at       TEXT NOT NULL
);
-- The objects a project has here. Bytes are kept once by digest, but a project sees only those it sent.
CREATE TABLE IF NOT EXISTS objects (
    project_id TEXT NOT NULL,
    sha256     TEXT NOT NULL,
    size       INTEGER NOT NULL,
    PRIMARY KEY (project_id, sha256)
);
-- Private links to one project. Only the digest of the token is kept.
CREATE TABLE IF NOT EXISTS links (
    id           TEXT PRIMARY KEY,
    project_id   TEXT NOT NULL REFERENCES projects(id),
    label        TEXT NOT NULL DEFAULT '',
    token_sha256 TEXT NOT NULL UNIQUE,
    created_at   TEXT NOT NULL,
    revoked_at   TEXT
);
CREATE TABLE IF NOT EXISTS sessions (
    token_sha256 TEXT PRIMARY KEY,
    link_id      TEXT NOT NULL REFERENCES links(id),
    project_id   TEXT NOT NULL,
    created_at   TEXT NOT NULL,
    expires_at   TEXT NOT NULL
);
-- The end of the project's journal each committed revision carried: kept for good, even after a
-- withdrawal, so that a journal rewritten later on the desktop no longer matches them.
CREATE TABLE IF NOT EXISTS journal_heads (
    seq         INTEGER PRIMARY KEY AUTOINCREMENT,
    project_id  TEXT NOT NULL,
    revision    INTEGER NOT NULL,
    n           INTEGER NOT NULL,
    hash        TEXT NOT NULL,
    received_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS journal_heads_project ON journal_heads(project_id, seq);
CREATE TRIGGER IF NOT EXISTS journal_heads_fixed BEFORE UPDATE ON journal_heads
BEGIN SELECT RAISE(ABORT, 'a journal head is never changed'); END;
CREATE TRIGGER IF NOT EXISTS journal_heads_kept BEFORE DELETE ON journal_heads
BEGIN SELECT RAISE(ABORT, 'a journal head is never deleted'); END;
-- Each project's campaign report of all its runs (and without its archived runs), as its latest
-- revision carries it: what a reader who may read several projects gets merged.
CREATE TABLE IF NOT EXISTS reports (
    project_id   TEXT NOT NULL,
    variant      TEXT NOT NULL,
    revision     INTEGER NOT NULL,
    project_name TEXT NOT NULL,
    body         TEXT NOT NULL,
    PRIMARY KEY (project_id, variant)
);
-- Merged reports, by the projects and revisions they are made of ('variant|p1@r1|p2@r2|'): made
-- once, removed when one of those projects publishes again or is withdrawn.
CREATE TABLE IF NOT EXISTS merged_reports (
    key     TEXT PRIMARY KEY,
    body    TEXT NOT NULL,
    made_at TEXT NOT NULL
);
-- What happened to publications and access. A link names no person, and neither does this.
CREATE TABLE IF NOT EXISTS events (
    seq        INTEGER PRIMARY KEY AUTOINCREMENT,
    at         TEXT NOT NULL,
    kind       TEXT NOT NULL,
    project_id TEXT,
    detail     TEXT NOT NULL DEFAULT '{}'
);
"#;

pub fn now() -> String {
    chrono::Utc::now().format("%Y-%m-%dT%H:%M:%S%.3fZ").to_string()
}

/// A secret with a prefix that says what it is for: `tgp` publisher, `tgv` viewer link, `tgs` session.
fn new_secret(prefix: &str) -> String {
    format!("{prefix}_{}{}", uuid::Uuid::new_v4().simple(), uuid::Uuid::new_v4().simple())
}

fn new_id(prefix: &str) -> String {
    format!("{prefix}_{}", &uuid::Uuid::new_v4().simple().to_string()[..12])
}

fn digest(secret: &str) -> String {
    sha256_hex(secret.as_bytes())
}

impl Share {
    pub fn open(config: Config) -> anyhow::Result<Share> {
        if config.data_dir.join("workspace.json").exists() {
            anyhow::bail!("{} is a desktop's workspace; the publication service keeps its own data", config.data_dir.display());
        }
        fs::create_dir_all(config.data_dir.join("objects"))?;
        fs::create_dir_all(config.data_dir.join("uploads"))?;
        let conn = Connection::open(config.data_dir.join("share.db"))?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.pragma_update(None, "foreign_keys", "ON")?;
        conn.execute_batch(SCHEMA)?;
        conn.execute("INSERT OR IGNORE INTO service (key, value) VALUES ('role', 'share')", [])?;
        let share = Share {
            db: Mutex::new(conn),
            dir: config.data_dir,
            max_bytes: config.max_bytes,
            secure_cookies: config.secure_cookies,
            viewer_dir: config.viewer_dir,
        };
        // Projects published before reports were kept here: their latest revision's.
        {
            let db = share.db();
            let heads: Vec<(String, i64)> = db
                .prepare(
                    "SELECT id, head FROM projects WHERE head IS NOT NULL AND withdrawn_at IS NULL
                       AND id NOT IN (SELECT project_id FROM reports)",
                )?
                .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
                .collect::<rusqlite::Result<_>>()?;
            for (project, head) in heads {
                // One that cannot be read is left out of merged reports until it publishes again.
                let kept = revision_manifest(&db, &project, head as u64)
                    .and_then(|manifest| share.keep_reports(&db, &project, head as u64, &manifest));
                if let Err(e) = kept {
                    tracing::warn!("the reports of project {project} (revision {head}) cannot be read: {}", e.message);
                }
            }
        }
        Ok(share)
    }

    /// Keeps the campaign reports of a project's revision just committed, in place of the earlier
    /// ones, and forgets the merged reports made with them.
    fn keep_reports(&self, db: &Connection, project: &str, revision: u64, manifest: &Manifest) -> Result<()> {
        forget_reports(db, project)?;
        let read = |id: &str| -> Result<Option<Value>> {
            let Some(e) = manifest.entries().find(|e| e.id == id && e.kind == "record") else { return Ok(None) };
            let text = fs::read_to_string(self.object_path(&e.sha256))?;
            Ok(Some(serde_json::from_str(&text).map_err(|_| ShareError::invalid(format!("{id} is not JSON")))?))
        };
        let name = read("project")?.and_then(|p| p["name"].as_str().map(str::to_string)).unwrap_or_else(|| project.to_string());
        for (variant, id) in [("all", "report:campaign:all"), ("all/without-archived", "report:campaign:all/without-archived")] {
            if let Some(report) = read(id)? {
                db.execute(
                    "INSERT INTO reports (project_id, variant, revision, project_name, body) VALUES (?1, ?2, ?3, ?4, ?5)",
                    params![project, variant, revision as i64, name, report.to_string()],
                )?;
            }
        }
        Ok(())
    }

    fn db(&self) -> std::sync::MutexGuard<'_, Connection> {
        self.db.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// A new publisher and its credential, shown this once.
    pub fn add_publisher(&self, name: &str) -> anyhow::Result<(String, String)> {
        let (id, token) = (new_id("pub"), new_secret("tgp"));
        self.db().execute(
            "INSERT INTO publishers (id, name, token_sha256, created_at) VALUES (?1, ?2, ?3, ?4)",
            params![id, name, digest(&token), now()],
        )?;
        Ok((id, token))
    }

    pub fn list_publishers(&self) -> anyhow::Result<Vec<Value>> {
        let db = self.db();
        let mut stmt = db.prepare("SELECT id, name, created_at, revoked_at FROM publishers ORDER BY created_at")?;
        let rows = stmt
            .query_map([], |r| {
                Ok(json!({ "id": r.get::<_, String>(0)?, "name": r.get::<_, String>(1)?, "created_at": r.get::<_, String>(2)?, "revoked_at": r.get::<_, Option<String>>(3)? }))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }

    pub fn revoke_publisher(&self, id: &str) -> anyhow::Result<bool> {
        Ok(self.db().execute("UPDATE publishers SET revoked_at = ?2 WHERE id = ?1 AND revoked_at IS NULL", params![id, now()])?
            > 0)
    }

    fn object_path(&self, sha: &str) -> PathBuf {
        self.dir.join("objects").join(&sha[..2]).join(sha)
    }

    fn upload_path(&self, project: &str, sha: &str) -> PathBuf {
        self.dir.join("uploads").join(project).join(format!("{sha}.part"))
    }

    /// What the service holds: every object once, and the uploads in progress.
    fn used_bytes(&self, db: &Connection) -> Result<u64> {
        let objects: i64 = db.query_row(
            "SELECT COALESCE(SUM(size), 0) FROM (SELECT sha256, MAX(size) AS size FROM objects GROUP BY sha256)",
            [],
            |r| r.get(0),
        )?;
        let mut uploads = 0u64;
        if let Ok(projects) = fs::read_dir(self.dir.join("uploads")) {
            for p in projects.flatten() {
                for f in fs::read_dir(p.path()).into_iter().flatten().flatten() {
                    uploads += f.metadata().map(|m| m.len()).unwrap_or(0);
                }
            }
        }
        Ok(objects as u64 + uploads)
    }

    fn event(db: &Connection, kind: &str, project: Option<&str>, detail: Value) -> Result<()> {
        db.execute(
            "INSERT INTO events (at, kind, project_id, detail) VALUES (?1, ?2, ?3, ?4)",
            params![now(), kind, project, detail.to_string()],
        )?;
        Ok(())
    }
}

// ---------------------------------------------------------------------------------------------
// Publisher side.

struct Publisher {
    id: String,
}

/// The publisher a request comes from: a bearer credential of a publisher, never a cookie nor a
/// viewer's token.
fn publisher(share: &Share, headers: &HeaderMap) -> Result<Publisher> {
    let token = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .ok_or_else(|| ShareError::unauthorized("a publisher credential is needed"))?;
    if !token.starts_with("tgp_") {
        return Err(ShareError::unauthorized("this is not a publisher credential"));
    }
    let id: Option<String> = share
        .db()
        .query_row("SELECT id FROM publishers WHERE token_sha256 = ?1 AND revoked_at IS NULL", [digest(token)], |r| r.get(0))
        .optional()?;
    id.map(|id| Publisher { id }).ok_or_else(|| ShareError::unauthorized("unknown or revoked publisher credential"))
}

/// The project, which must belong to this publisher. `create`: a project not seen yet is taken.
fn own_project(db: &Connection, publisher: &Publisher, project: &str, create: bool) -> Result<ProjectRow> {
    let row = project_row(db, project)?;
    match row {
        Some(p) if p.publisher_id == publisher.id => Ok(p),
        // Another publisher's project is not said to exist.
        Some(_) => Err(ShareError::not_found()),
        None if create => {
            db.execute(
                "INSERT INTO projects (id, publisher_id, created_at) VALUES (?1, ?2, ?3)",
                params![project, publisher.id, now()],
            )?;
            Ok(ProjectRow { publisher_id: publisher.id.clone(), head: None, last_revision: 0, withdrawn_at: None })
        }
        None => Err(ShareError::not_found()),
    }
}

struct ProjectRow {
    publisher_id: String,
    head: Option<u64>,
    last_revision: u64,
    withdrawn_at: Option<String>,
}

fn project_row(db: &Connection, project: &str) -> Result<Option<ProjectRow>> {
    Ok(db
        .query_row("SELECT publisher_id, head, last_revision, withdrawn_at FROM projects WHERE id = ?1", [project], |r| {
            Ok(ProjectRow {
                publisher_id: r.get(0)?,
                head: r.get::<_, Option<i64>>(1)?.map(|h| h as u64),
                last_revision: r.get::<_, i64>(2)? as u64,
                withdrawn_at: r.get(3)?,
            })
        })
        .optional()?)
}

fn committed(db: &Connection, project: &str, revision: u64) -> Result<Option<Receipt>> {
    Ok(db
        .query_row(
            "SELECT manifest_sha256, committed_at FROM revisions WHERE project_id = ?1 AND revision = ?2",
            params![project, revision as i64],
            |r| Ok(Receipt { project_id: project.to_string(), revision, manifest_sha256: r.get(0)?, committed_at: r.get(1)? }),
        )
        .optional()?)
}

async fn whoami(State(share): State<Arc<Share>>, headers: HeaderMap) -> Result<Json<Value>> {
    let p = publisher(&share, &headers)?;
    let name: String = share.db().query_row("SELECT name FROM publishers WHERE id = ?1", [&p.id], |r| r.get(0))?;
    Ok(Json(json!({ "publisher_id": p.id, "name": name })))
}

async fn project_status(
    State(share): State<Arc<Share>>,
    headers: HeaderMap,
    UrlPath(project): UrlPath<String>,
) -> Result<Json<Value>> {
    let p = publisher(&share, &headers)?;
    let db = share.db();
    let Some(row) = project_row(&db, &project)?.filter(|r| r.publisher_id == p.id) else {
        return Ok(Json(json!({ "project_id": project, "head": null, "last_revision": 0, "staged": null, "known": false })));
    };
    let staged: Option<(i64, String)> = db
        .query_row("SELECT revision, manifest_sha256 FROM staged WHERE project_id = ?1", [&project], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })
        .optional()?;
    let head_sha: Option<String> = match row.head {
        Some(h) => committed(&db, &project, h)?.map(|r| r.manifest_sha256),
        None => None,
    };
    let links: i64 =
        db.query_row("SELECT COUNT(*) FROM links WHERE project_id = ?1 AND revoked_at IS NULL", [&project], |r| r.get(0))?;
    Ok(Json(json!({
        "project_id": project, "known": true, "head": row.head, "head_manifest_sha256": head_sha, "last_revision": row.last_revision,
        "staged": staged.map(|(r, s)| json!({ "revision": r, "manifest_sha256": s })), "withdrawn_at": row.withdrawn_at, "links": links,
    })))
}

/// Stages a revision: checks it can follow what is shown, and says which objects to send.
async fn stage(
    State(share): State<Arc<Share>>,
    headers: HeaderMap,
    UrlPath(project): UrlPath<String>,
    body: Bytes,
) -> Result<Json<Value>> {
    let p = publisher(&share, &headers)?;
    let manifest_sha = sha256_hex(&body);
    let manifest: Manifest = serde_json::from_slice(&body).map_err(|e| ShareError::invalid(format!("not a manifest: {e}")))?;
    manifest.check().map_err(ShareError::invalid)?;
    if manifest.project_id != project {
        return Err(ShareError::invalid("the manifest is of another project"));
    }
    if manifest.publisher_id != p.id {
        return Err(ShareError::invalid("the manifest names another publisher"));
    }
    let mut db = share.db();
    let tx = db.transaction()?;
    let row = own_project(&tx, &p, &project, true)?;
    // The same revision again: already shown (an acknowledgment that was lost), or a conflict.
    if let Some(receipt) = committed(&tx, &project, manifest.revision)? {
        if receipt.manifest_sha256 == manifest_sha {
            return Ok(Json(json!({ "state": "committed", "receipt": receipt, "missing": [] })));
        }
        return Err(ShareError::conflict(format!(
            "revision {} is already shown with other content; publish a new revision that follows revision {}",
            manifest.revision,
            row.head.map(|h| h.to_string()).unwrap_or_else(|| "none".into())
        )));
    }
    if manifest.revision <= row.last_revision {
        return Err(ShareError::conflict(format!(
            "revision {} is older than revision {} already shown; it would replace newer material",
            manifest.revision, row.last_revision
        )));
    }
    if manifest.parent_revision != row.head {
        return Err(ShareError::conflict(format!(
            "revision {} follows revision {}, but the service shows {}: publish it again after the shown one",
            manifest.revision,
            manifest.parent_revision.map(|h| h.to_string()).unwrap_or_else(|| "none".into()),
            row.head.map(|h| h.to_string()).unwrap_or_else(|| "none".into())
        )));
    }
    // What is missing, and whether there is room for it.
    let mut wanted: BTreeMap<&str, u64> = BTreeMap::new();
    for e in manifest.entries() {
        if let Some(size) = wanted.insert(&e.sha256, e.size)
            && size != e.size
        {
            return Err(ShareError::invalid(format!("'{}' is listed with two sizes", e.sha256)));
        }
    }
    let mut missing = Vec::new();
    let mut new_bytes = 0u64;
    for (sha, size) in &wanted {
        let have: bool =
            tx.query_row("SELECT COUNT(*) > 0 FROM objects WHERE project_id = ?1 AND sha256 = ?2", params![project, sha], |r| {
                r.get(0)
            })?;
        if !have {
            missing.push(json!({ "sha256": sha, "size": size }));
            let anywhere: bool = tx.query_row("SELECT COUNT(*) > 0 FROM objects WHERE sha256 = ?1", [sha], |r| r.get(0))?;
            if !anywhere {
                new_bytes += size;
            }
        }
    }
    if let Some(max) = share.max_bytes
        && share.used_bytes(&tx)? + new_bytes > max
    {
        return Err(ShareError::storage());
    }
    tx.execute(
        "INSERT INTO staged (project_id, revision, manifest_sha256, manifest, staged_at) VALUES (?1, ?2, ?3, ?4, ?5)
         ON CONFLICT (project_id) DO UPDATE SET revision = ?2, manifest_sha256 = ?3, manifest = ?4, staged_at = ?5",
        params![project, manifest.revision as i64, manifest_sha, String::from_utf8_lossy(&body), now()],
    )?;
    tx.commit()?;
    Ok(Json(json!({ "state": "staged", "revision": manifest.revision, "manifest_sha256": manifest_sha, "missing": missing })))
}

fn staged_manifest(db: &Connection, project: &str) -> Result<Option<(u64, String, Manifest)>> {
    let row: Option<(i64, String, String)> = db
        .query_row("SELECT revision, manifest_sha256, manifest FROM staged WHERE project_id = ?1", [project], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?))
        })
        .optional()?;
    Ok(match row {
        Some((rev, sha, text)) => {
            Some((rev as u64, sha, serde_json::from_str(&text).map_err(|e| ShareError::invalid(e.to_string()))?))
        }
        None => None,
    })
}

async fn object_status(
    State(share): State<Arc<Share>>,
    headers: HeaderMap,
    UrlPath((project, sha)): UrlPath<(String, String)>,
) -> Result<Json<Value>> {
    let p = publisher(&share, &headers)?;
    if !is_sha256(&sha) {
        return Err(ShareError::invalid("not a SHA-256"));
    }
    let db = share.db();
    own_project(&db, &p, &project, false)?;
    let have: bool =
        db.query_row("SELECT COUNT(*) > 0 FROM objects WHERE project_id = ?1 AND sha256 = ?2", params![project, sha], |r| {
            r.get(0)
        })?;
    let received = if have { None } else { fs::metadata(share.upload_path(&project, &sha)).ok().map(|m| m.len()) };
    Ok(Json(json!({ "sha256": sha, "complete": have, "received": received.unwrap_or(0) })))
}

#[derive(Deserialize)]
struct Offset {
    #[serde(default)]
    offset: u64,
}

/// Receives part of an object of the staged revision, at the offset where the last part stopped.
/// Once complete, its digest and size are checked before it is kept.
async fn object_put(
    State(share): State<Arc<Share>>,
    headers: HeaderMap,
    UrlPath((project, sha)): UrlPath<(String, String)>,
    Query(at): Query<Offset>,
    body: Bytes,
) -> Result<Json<Value>> {
    let p = publisher(&share, &headers)?;
    if !is_sha256(&sha) {
        return Err(ShareError::invalid("not a SHA-256"));
    }
    let db = share.db();
    own_project(&db, &p, &project, false)?;
    let Some((_, _, manifest)) = staged_manifest(&db, &project)? else {
        return Err(ShareError::conflict("no revision is being sent for this project"));
    };
    // Only what the staged revision lists is taken.
    let Some(size) = manifest.entries().find(|e| e.sha256 == sha).map(|e| e.size) else {
        return Err(ShareError::conflict("the revision being sent does not list this object"));
    };
    let have: bool =
        db.query_row("SELECT COUNT(*) > 0 FROM objects WHERE project_id = ?1 AND sha256 = ?2", params![project, sha], |r| {
            r.get(0)
        })?;
    if have {
        return Ok(Json(json!({ "sha256": sha, "complete": true, "received": size })));
    }
    let part = share.upload_path(&project, &sha);
    fs::create_dir_all(part.parent().unwrap())?;
    let received = fs::metadata(&part).map(|m| m.len()).unwrap_or(0);
    if at.offset != received {
        return Err(ShareError::conflict(format!("{received} bytes of it arrived; send from there")));
    }
    if received + body.len() as u64 > size {
        let _ = fs::remove_file(&part);
        return Err(ShareError::invalid("more bytes than the manifest lists; the upload is discarded"));
    }
    if let Some(max) = share.max_bytes
        && share.used_bytes(&db)? + body.len() as u64 > max
    {
        return Err(ShareError::storage());
    }
    {
        let mut f = OpenOptions::new().create(true).append(true).open(&part)?;
        f.write_all(&body)?;
        f.sync_data()?;
    }
    let received = received + body.len() as u64;
    if received < size {
        return Ok(Json(json!({ "sha256": sha, "complete": false, "received": received })));
    }
    let actual = file_digest(&part)?;
    if actual != sha {
        let _ = fs::remove_file(&part);
        return Err(ShareError::invalid("the bytes received do not have the digest the manifest lists; the upload is discarded"));
    }
    let target = share.object_path(&sha);
    fs::create_dir_all(target.parent().unwrap())?;
    if target.exists() {
        fs::remove_file(&part)?;
    } else {
        fs::rename(&part, &target)?;
    }
    db.execute(
        "INSERT OR IGNORE INTO objects (project_id, sha256, size) VALUES (?1, ?2, ?3)",
        params![project, sha, size as i64],
    )?;
    Ok(Json(json!({ "sha256": sha, "complete": true, "received": size })))
}

fn file_digest(path: &Path) -> std::io::Result<String> {
    let mut f = File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 256 * 1024];
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hasher.finalize().iter().map(|b| format!("{b:02x}")).collect())
}

/// Makes the staged revision the one shown, in one step, once every object it lists is here.
async fn commit(
    State(share): State<Arc<Share>>,
    headers: HeaderMap,
    UrlPath((project, revision)): UrlPath<(String, u64)>,
) -> Result<Json<Value>> {
    let p = publisher(&share, &headers)?;
    let mut db = share.db();
    let tx = db.transaction()?;
    let row = own_project(&tx, &p, &project, false)?;
    if let Some(receipt) = committed(&tx, &project, revision)? {
        // Committed already: the acknowledgment was lost. The same receipt again.
        return Ok(Json(json!({ "state": "committed", "receipt": receipt })));
    }
    let Some((staged_rev, manifest_sha, manifest)) = staged_manifest(&tx, &project)? else {
        return Err(ShareError::conflict("no revision is being sent for this project"));
    };
    if staged_rev != revision {
        return Err(ShareError::conflict(format!("revision {staged_rev} is being sent, not {revision}")));
    }
    if manifest.parent_revision != row.head {
        return Err(ShareError::conflict("the service shows another revision now; stage this one again"));
    }
    let mut missing = Vec::new();
    for e in manifest.entries() {
        let size: Option<i64> = tx
            .query_row("SELECT size FROM objects WHERE project_id = ?1 AND sha256 = ?2", params![project, e.sha256], |r| r.get(0))
            .optional()?;
        if size != Some(e.size as i64) || !share.object_path(&e.sha256).exists() {
            missing.push(e.sha256.clone());
        }
    }
    if !missing.is_empty() {
        return Err(ShareError::conflict(format!(
            "{} object{} of the revision {} not here yet; nothing of it is shown",
            missing.len(),
            if missing.len() == 1 { "" } else { "s" },
            if missing.len() == 1 { "is" } else { "are" }
        )));
    }
    let at = now();
    tx.execute(
        "INSERT INTO revisions (project_id, revision, parent, manifest_sha256, manifest, created_at, committed_at)
         SELECT project_id, revision, ?2, manifest_sha256, manifest, ?3, ?4 FROM staged WHERE project_id = ?1",
        params![project, manifest.parent_revision.map(|r| r as i64), manifest.created_at, at],
    )?;
    tx.execute(
        "UPDATE projects SET head = ?2, last_revision = ?2, withdrawn_at = NULL WHERE id = ?1",
        params![project, revision as i64],
    )?;
    tx.execute("DELETE FROM staged WHERE project_id = ?1", [&project])?;
    if let Some(h) = &manifest.journal_head {
        tx.execute(
            "INSERT INTO journal_heads (project_id, revision, n, hash, received_at) VALUES (?1, ?2, ?3, ?4, ?5)",
            params![project, revision as i64, h.n as i64, h.hash, at],
        )?;
    }
    share.keep_reports(&tx, &project, revision, &manifest)?;
    Share::event(&tx, "revision_committed", Some(&project), json!({ "revision": revision, "manifest_sha256": manifest_sha }))?;
    tx.commit()?;
    let receipt = Receipt { project_id: project, revision, manifest_sha256: manifest_sha, committed_at: at };
    Ok(Json(json!({ "state": "committed", "receipt": receipt })))
}

#[derive(Deserialize, Default)]
struct LinkInput {
    #[serde(default)]
    label: String,
}

fn link_rows(db: &Connection, project: &str) -> Result<Vec<Value>> {
    let mut stmt = db.prepare("SELECT id, label, created_at, revoked_at FROM links WHERE project_id = ?1 ORDER BY created_at")?;
    let rows = stmt
        .query_map([project], |r| {
            Ok(json!({ "id": r.get::<_, String>(0)?, "label": r.get::<_, String>(1)?, "created_at": r.get::<_, String>(2)?, "revoked_at": r.get::<_, Option<String>>(3)? }))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows)
}

async fn links_list(
    State(share): State<Arc<Share>>,
    headers: HeaderMap,
    UrlPath(project): UrlPath<String>,
) -> Result<Json<Value>> {
    let p = publisher(&share, &headers)?;
    let db = share.db();
    own_project(&db, &p, &project, false)?;
    Ok(Json(json!({ "links": link_rows(&db, &project)? })))
}

fn make_link(db: &Connection, project: &str, label: &str) -> Result<Value> {
    let (id, token) = (new_id("lnk"), new_secret("tgv"));
    db.execute(
        "INSERT INTO links (id, project_id, label, token_sha256, created_at) VALUES (?1, ?2, ?3, ?4, ?5)",
        params![id, project, label, digest(&token), now()],
    )?;
    Share::event(db, "link_created", Some(project), json!({ "link_id": id }))?;
    Ok(json!({ "id": id, "label": label, "token": token }))
}

async fn link_create(
    State(share): State<Arc<Share>>,
    headers: HeaderMap,
    UrlPath(project): UrlPath<String>,
    body: Bytes,
) -> Result<Json<Value>> {
    let p = publisher(&share, &headers)?;
    let input: LinkInput = if body.is_empty() {
        LinkInput::default()
    } else {
        serde_json::from_slice(&body).map_err(|e| ShareError::invalid(e.to_string()))?
    };
    let db = share.db();
    own_project(&db, &p, &project, true)?;
    Ok(Json(make_link(&db, &project, &input.label)?))
}

fn revoke_link(db: &Connection, project: &str, link: &str) -> Result<bool> {
    let known: bool =
        db.query_row("SELECT COUNT(*) > 0 FROM links WHERE id = ?1 AND project_id = ?2", params![link, project], |r| r.get(0))?;
    if !known {
        return Err(ShareError::not_found());
    }
    let changed = db.execute(
        "UPDATE links SET revoked_at = ?3 WHERE id = ?1 AND project_id = ?2 AND revoked_at IS NULL",
        params![link, project, now()],
    )?;
    db.execute("DELETE FROM sessions WHERE link_id = ?1", [link])?;
    if changed > 0 {
        Share::event(db, "link_revoked", Some(project), json!({ "link_id": link }))?;
    }
    Ok(changed > 0)
}

async fn link_revoke(
    State(share): State<Arc<Share>>,
    headers: HeaderMap,
    UrlPath((project, link)): UrlPath<(String, String)>,
) -> Result<Json<Value>> {
    let p = publisher(&share, &headers)?;
    let db = share.db();
    own_project(&db, &p, &project, false)?;
    let changed = revoke_link(&db, &project, &link)?;
    // Revoking twice is the same as once: a repeated request after a lost answer is fine.
    Ok(Json(json!({ "id": link, "revoked": true, "already": !changed })))
}

async fn link_rotate(
    State(share): State<Arc<Share>>,
    headers: HeaderMap,
    UrlPath((project, link)): UrlPath<(String, String)>,
) -> Result<Json<Value>> {
    let p = publisher(&share, &headers)?;
    let mut db = share.db();
    let tx = db.transaction()?;
    own_project(&tx, &p, &project, false)?;
    let label: Option<String> = tx
        .query_row("SELECT label FROM links WHERE id = ?1 AND project_id = ?2", params![link, project], |r| r.get(0))
        .optional()?;
    let Some(label) = label else { return Err(ShareError::not_found()) };
    revoke_link(&tx, &project, &link)?;
    let new = make_link(&tx, &project, &label)?;
    tx.commit()?;
    Ok(Json(json!({ "revoked": link, "link": new })))
}

/// Takes a project's published material away: every revision, its objects and its links.
async fn withdraw(State(share): State<Arc<Share>>, headers: HeaderMap, UrlPath(project): UrlPath<String>) -> Result<Json<Value>> {
    let p = publisher(&share, &headers)?;
    let mut db = share.db();
    let tx = db.transaction()?;
    own_project(&tx, &p, &project, false)?;
    let shas: Vec<String> = {
        let mut stmt = tx.prepare("SELECT sha256 FROM objects WHERE project_id = ?1")?;
        stmt.query_map([&project], |r| r.get(0))?.collect::<rusqlite::Result<Vec<_>>>()?
    };
    tx.execute("DELETE FROM revisions WHERE project_id = ?1", [&project])?;
    tx.execute("DELETE FROM staged WHERE project_id = ?1", [&project])?;
    tx.execute("DELETE FROM objects WHERE project_id = ?1", [&project])?;
    tx.execute("DELETE FROM sessions WHERE project_id = ?1", [&project])?;
    forget_reports(&tx, &project)?;
    tx.execute("UPDATE links SET revoked_at = ?2 WHERE project_id = ?1 AND revoked_at IS NULL", params![project, now()])?;
    tx.execute("UPDATE projects SET head = NULL, withdrawn_at = ?2 WHERE id = ?1", params![project, now()])?;
    Share::event(&tx, "withdrawn", Some(&project), json!({}))?;
    let mut orphans = Vec::new();
    for sha in shas {
        let used: bool = tx.query_row("SELECT COUNT(*) > 0 FROM objects WHERE sha256 = ?1", [&sha], |r| r.get(0))?;
        if !used {
            orphans.push(sha);
        }
    }
    tx.commit()?;
    for sha in orphans {
        let _ = fs::remove_file(share.object_path(&sha));
    }
    let _ = fs::remove_dir_all(share.dir.join("uploads").join(&project));
    Ok(Json(json!({ "project_id": project, "withdrawn": true })))
}

// ---------------------------------------------------------------------------------------------
// Viewer side.

fn cookie_name(project: &str) -> String {
    format!("tgv_{}", project.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '_').collect::<String>())
}

#[derive(Deserialize)]
struct SessionInput {
    token: String,
}

/// Exchanges a link's token for a session of its project, kept in a cookie scripts cannot read.
async fn session_create(State(share): State<Arc<Share>>, headers: HeaderMap, body: Bytes) -> Result<Response> {
    if headers.contains_key(header::AUTHORIZATION) {
        return Err(ShareError::unauthorized("viewer routes take a link, not a credential"));
    }
    let input: SessionInput = serde_json::from_slice(&body).map_err(|_| ShareError::invalid("send {\"token\": …}"))?;
    if !input.token.starts_with("tgv_") {
        return Err(ShareError::unauthorized("this link is not valid"));
    }
    let db = share.db();
    let link: Option<(String, String)> = db
        .query_row(
            "SELECT l.id, l.project_id FROM links l JOIN projects p ON p.id = l.project_id
              WHERE l.token_sha256 = ?1 AND l.revoked_at IS NULL AND p.withdrawn_at IS NULL",
            [digest(&input.token)],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    let Some((link_id, project)) = link else {
        return Err(ShareError::unauthorized("this link is not valid, or was revoked"));
    };
    let session = new_secret("tgs");
    let expires = chrono::Utc::now() + chrono::Duration::hours(SESSION_HOURS);
    db.execute(
        "INSERT INTO sessions (token_sha256, link_id, project_id, created_at, expires_at) VALUES (?1, ?2, ?3, ?4, ?5)",
        params![digest(&session), link_id, project, now(), expires.format("%Y-%m-%dT%H:%M:%S%.3fZ").to_string()],
    )?;
    Share::event(&db, "session_opened", Some(&project), json!({ "link_id": link_id }))?;
    let cookie = format!(
        "{}={session}; HttpOnly; SameSite=Strict; Path=/api/view; Max-Age={}{}",
        cookie_name(&project),
        SESSION_HOURS * 3600,
        if share.secure_cookies { "; Secure" } else { "" }
    );
    let mut response = Json(json!({ "project_id": project })).into_response();
    response.headers_mut().insert(header::SET_COOKIE, HeaderValue::from_str(&cookie).map_err(|_| ShareError::invalid("cookie"))?);
    Ok(response)
}

/// The session of a request for `project`, checked anew each time: its link not revoked, the
/// project not withdrawn. Anything else looks like a project that does not exist.
fn viewer(share: &Share, headers: &HeaderMap, project: &str) -> Result<String> {
    if headers.contains_key(header::AUTHORIZATION) {
        return Err(ShareError::unauthorized("viewer routes take a link, not a credential"));
    }
    let name = cookie_name(project);
    let session = headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(';'))
        .filter_map(|c| c.trim().split_once('='))
        .find(|(k, _)| *k == name)
        .map(|(_, v)| v.to_string())
        .ok_or_else(|| ShareError::unauthorized("open the link again"))?;
    let held = session_holds(&share.db(), &session)?;
    match held {
        Some((link, p)) if p == project => Ok(link),
        _ => Err(ShareError::unauthorized("this link was revoked, or the session ended; open the link again")),
    }
}

/// The link and project of a session that still holds: not ended, its link not revoked, its
/// project not withdrawn.
fn session_holds(db: &Connection, session: &str) -> Result<Option<(String, String)>> {
    Ok(db
        .query_row(
            "SELECT s.link_id, s.project_id FROM sessions s JOIN links l ON l.id = s.link_id JOIN projects p ON p.id = s.project_id
              WHERE s.token_sha256 = ?1 AND l.revoked_at IS NULL AND p.withdrawn_at IS NULL AND s.expires_at > ?2",
            params![digest(session), now()],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?)
}

async fn view_project(
    State(share): State<Arc<Share>>,
    headers: HeaderMap,
    UrlPath(project): UrlPath<String>,
) -> Result<Json<Value>> {
    viewer(&share, &headers, &project)?;
    let db = share.db();
    let row = project_row(&db, &project)?.ok_or_else(ShareError::not_found)?;
    let mut stmt =
        db.prepare("SELECT revision, parent, manifest_sha256, created_at, committed_at FROM revisions WHERE project_id = ?1 ORDER BY revision DESC")?;
    let revisions = stmt
        .query_map([&project], |r| {
            Ok(json!({ "revision": r.get::<_, i64>(0)?, "parent": r.get::<_, Option<i64>>(1)?, "manifest_sha256": r.get::<_, String>(2)?, "created_at": r.get::<_, String>(3)?, "committed_at": r.get::<_, String>(4)? }))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(Json(json!({ "project_id": project, "head": row.head, "revisions": revisions, "served_at": now() })))
}

fn revision_manifest(db: &Connection, project: &str, revision: u64) -> Result<Manifest> {
    let text: Option<String> = db
        .query_row(
            "SELECT manifest FROM revisions WHERE project_id = ?1 AND revision = ?2",
            params![project, revision as i64],
            |r| r.get(0),
        )
        .optional()?;
    let text = text.ok_or_else(ShareError::not_found)?;
    serde_json::from_str(&text).map_err(|e| ShareError::invalid(e.to_string()))
}

/// Every journal head the project's revisions carried, oldest first: what a proof is checked against.
pub fn journal_heads(db: &Connection, project: &str) -> Result<Vec<Value>> {
    let mut stmt = db.prepare("SELECT revision, n, hash, received_at FROM journal_heads WHERE project_id = ?1 ORDER BY seq")?;
    let heads = stmt
        .query_map([project], |r| {
            Ok(json!({ "project_id": project, "revision": r.get::<_, i64>(0)?, "n": r.get::<_, i64>(1)?,
                       "hash": r.get::<_, String>(2)?, "received_at": r.get::<_, String>(3)? }))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(heads)
}

async fn view_journal_heads(
    State(share): State<Arc<Share>>,
    headers: HeaderMap,
    UrlPath(project): UrlPath<String>,
) -> Result<Json<Value>> {
    viewer(&share, &headers, &project)?;
    let db = share.db();
    Ok(Json(json!({ "project_id": project, "heads": journal_heads(&db, &project)?, "served_at": now() })))
}

async fn publisher_journal_heads(
    State(share): State<Arc<Share>>,
    headers: HeaderMap,
    UrlPath(project): UrlPath<String>,
) -> Result<Json<Value>> {
    let p = publisher(&share, &headers)?;
    let db = share.db();
    own_project(&db, &p, &project, false)?;
    Ok(Json(json!({ "project_id": project, "heads": journal_heads(&db, &project)?, "served_at": now() })))
}

async fn view_revision(
    State(share): State<Arc<Share>>,
    headers: HeaderMap,
    UrlPath((project, revision)): UrlPath<(String, u64)>,
) -> Result<Json<Manifest>> {
    viewer(&share, &headers, &project)?;
    Ok(Json(revision_manifest(&share.db(), &project, revision)?))
}

/// An object of a revision, only if the revision lists it with this kind, and the project has it.
fn listed(share: &Share, project: &str, revision: u64, sha: &str, kind: &str) -> Result<(PathBuf, String)> {
    let db = share.db();
    let manifest = revision_manifest(&db, project, revision)?;
    let entry = manifest.entries().find(|e| e.sha256 == sha && e.kind == kind).ok_or_else(ShareError::not_found)?;
    let have: bool =
        db.query_row("SELECT COUNT(*) > 0 FROM objects WHERE project_id = ?1 AND sha256 = ?2", params![project, sha], |r| {
            r.get(0)
        })?;
    if !have {
        return Err(ShareError::not_found());
    }
    Ok((share.object_path(sha), entry.name.clone()))
}

async fn view_record(
    State(share): State<Arc<Share>>,
    headers: HeaderMap,
    UrlPath((project, revision, sha)): UrlPath<(String, u64, String)>,
) -> Result<Response> {
    viewer(&share, &headers, &project)?;
    let (path, _) = listed(&share, &project, revision, &sha, "record")?;
    let bytes = fs::read(path)?;
    Ok(([(header::CONTENT_TYPE, "application/json")], bytes).into_response())
}

/// A file name that is safe in a header: letters, digits and a few marks.
fn safe_name(name: &str, sha: &str) -> String {
    let clean: String =
        name.chars().filter(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_' | ' ')).take(120).collect();
    let clean = clean.trim().trim_start_matches('.').to_string();
    if clean.is_empty() { format!("{}.bin", &sha[..12]) } else { clean }
}

/// A blob, as an inert download: never shown or run in the page.
async fn view_blob(
    State(share): State<Arc<Share>>,
    headers: HeaderMap,
    UrlPath((project, revision, sha)): UrlPath<(String, u64, String)>,
) -> Result<Response> {
    viewer(&share, &headers, &project)?;
    let (path, name) = listed(&share, &project, revision, &sha, "blob")?;
    let file = tokio::fs::File::open(path).await?;
    let body = Body::from_stream(tokio_util::io::ReaderStream::new(file));
    let mut response = Response::new(body);
    let h = response.headers_mut();
    h.insert(header::CONTENT_TYPE, HeaderValue::from_static("application/octet-stream"));
    h.insert(header::CONTENT_SECURITY_POLICY, HeaderValue::from_static("sandbox"));
    h.insert(
        header::CONTENT_DISPOSITION,
        HeaderValue::from_str(&format!("attachment; filename=\"{}\"", safe_name(&name, &sha)))
            .map_err(|_| ShareError::invalid("name"))?,
    );
    Ok(response)
}

async fn session_end(State(share): State<Arc<Share>>, headers: HeaderMap, UrlPath(project): UrlPath<String>) -> Result<Response> {
    let _ = viewer(&share, &headers, &project);
    let cookie = format!("{}=; HttpOnly; SameSite=Strict; Path=/api/view; Max-Age=0", cookie_name(&project));
    let mut response = StatusCode::NO_CONTENT.into_response();
    response.headers_mut().insert(header::SET_COOKIE, HeaderValue::from_str(&cookie).map_err(|_| ShareError::invalid("cookie"))?);
    Ok(response)
}

fn forget_reports(db: &Connection, project: &str) -> Result<()> {
    db.execute("DELETE FROM reports WHERE project_id = ?1", [project])?;
    db.execute("DELETE FROM merged_reports WHERE instr(key, '|' || ?1 || '@') > 0", [project])?;
    Ok(())
}

/// The projects a request may read: those of its sessions (one cookie each, sent to every viewer
/// route), each checked as `viewer` checks it. A session that does not hold is passed over, and
/// says nothing of its project.
fn readable_projects(share: &Share, headers: &HeaderMap) -> Result<Vec<String>> {
    if headers.contains_key(header::AUTHORIZATION) {
        return Err(ShareError::unauthorized("viewer routes take a link, not a credential"));
    }
    let cookies: Vec<(String, String)> = headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(';'))
        .filter_map(|c| c.trim().split_once('='))
        .filter(|(k, _)| k.starts_with("tgv_"))
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();
    let db = share.db();
    let mut projects = std::collections::BTreeSet::new();
    for (name, session) in cookies {
        if let Some((_, p)) = session_holds(&db, &session)?.filter(|(_, p)| cookie_name(p) == name) {
            projects.insert(p);
        }
    }
    if projects.is_empty() {
        return Err(ShareError::unauthorized("open a link to a project first"));
    }
    Ok(projects.into_iter().collect())
}

#[derive(Deserialize)]
struct MergedInput {
    /// `0`: without archived runs.
    archived: Option<String>,
}

/// The campaign report of all the runs of every project this reader may read, merged as the
/// desktop merges its own projects': each project's figures as its latest revision has them.
async fn view_merged_report(
    State(share): State<Arc<Share>>,
    headers: HeaderMap,
    Query(input): Query<MergedInput>,
) -> Result<Json<Value>> {
    let projects = readable_projects(&share, &headers)?;
    let variant = if input.archived.as_deref() == Some("0") { "all/without-archived" } else { "all" };
    let db = share.db();
    let mut kept: Vec<(String, i64, String, String)> = Vec::new();
    for p in &projects {
        let row = db
            .query_row(
                "SELECT revision, project_name, body FROM reports WHERE project_id = ?1 AND variant = ?2",
                params![p, variant],
                |r| Ok((p.clone(), r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()?;
        kept.extend(row);
    }
    let key = format!("{variant}|{}", kept.iter().map(|(p, r, _, _)| format!("{p}@{r}|")).collect::<String>());
    let made: Option<String> = db.query_row("SELECT body FROM merged_reports WHERE key = ?1", [&key], |r| r.get(0)).optional()?;
    let mut merged: Value = match made {
        Some(body) => serde_json::from_str(&body).map_err(|_| ShareError::storage())?,
        None => {
            let reports: Vec<Value> =
                kept.iter().map(|(_, _, _, body)| serde_json::from_str(body).unwrap_or(Value::Null)).collect();
            let parts: Vec<tracegate_types::report::Part> = kept
                .iter()
                .zip(&reports)
                .map(|((p, r, name, _), report)| tracegate_types::report::Part {
                    project_id: p,
                    project_name: name,
                    revision: Some(*r as u64),
                    report,
                })
                .collect();
            let mut merged = tracegate_types::report::merge(&parts);
            merged["scope"]["archived"] = json!(variant == "all");
            db.execute(
                "INSERT OR REPLACE INTO merged_reports (key, body, made_at) VALUES (?1, ?2, ?3)",
                params![key, merged.to_string(), now()],
            )?;
            merged
        }
    };
    merged["served_at"] = json!(now());
    Ok(Json(merged))
}

fn health() -> tracegate_types::Health {
    tracegate_types::Health {
        status: "ok".into(),
        name: "tracegate".into(),
        role: "share".into(),
        version: env!("CARGO_PKG_VERSION").into(),
        schema_version: tracegate_types::SCHEMA_VERSION,
    }
}

/// Headers every answer carries: nothing is sent on as a referrer, sniffed, framed or cached.
async fn hardened(request: axum::extract::Request, next: middleware::Next) -> Response {
    let api = request.uri().path().starts_with("/api/");
    let mut response = next.run(request).await;
    let h = response.headers_mut();
    h.insert(header::REFERRER_POLICY, HeaderValue::from_static("no-referrer"));
    h.insert(header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    h.insert(header::X_FRAME_OPTIONS, HeaderValue::from_static("DENY"));
    if api {
        h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    } else if !h.contains_key(header::CONTENT_SECURITY_POLICY) {
        h.insert(
            header::CONTENT_SECURITY_POLICY,
            HeaderValue::from_static(
                "default-src 'self'; img-src 'self' data:; style-src 'self' 'unsafe-inline'; connect-src 'self'; frame-ancestors 'none'; base-uri 'none'; form-action 'none'",
            ),
        );
    }
    response
}

pub fn router(share: Arc<Share>) -> Router {
    let publish = Router::new()
        .route("/whoami", get(whoami))
        .route("/projects/{project}", get(project_status))
        .route("/projects/{project}/revisions", post(stage).layer(DefaultBodyLimit::max(MAX_MANIFEST)))
        .route("/projects/{project}/revisions/{revision}/commit", post(commit))
        .route("/projects/{project}/objects/{sha}", get(object_status).put(object_put).layer(DefaultBodyLimit::max(MAX_CHUNK)))
        .route("/projects/{project}/links", get(links_list).post(link_create))
        .route("/projects/{project}/links/{link}", delete(link_revoke))
        .route("/projects/{project}/links/{link}/rotate", post(link_rotate))
        .route("/projects/{project}/withdraw", post(withdraw))
        .route("/projects/{project}/journal-heads", get(publisher_journal_heads));
    let view = Router::new()
        .route("/session", post(session_create))
        .route("/reports/campaign", get(view_merged_report))
        .route("/projects/{project}", get(view_project))
        .route("/projects/{project}/session", delete(session_end))
        .route("/projects/{project}/journal-heads", get(view_journal_heads))
        .route("/projects/{project}/revisions/{revision}", get(view_revision))
        .route("/projects/{project}/revisions/{revision}/records/{sha}", get(view_record))
        .route("/projects/{project}/revisions/{revision}/blobs/{sha}", get(view_blob));
    let api = Router::new()
        .route("/health", get(|| async { Json(health()) }))
        .nest("/publish", publish)
        .nest("/view", view)
        .fallback(|| async { ShareError::not_found() });
    let mut router = Router::new().nest("/api", api);
    if let Some(dir) = share.viewer_dir.clone() {
        let page = dir.join("viewer.html");
        router = router
            .route_service("/view", tower_http::services::ServeFile::new(&page))
            .route_service("/", tower_http::services::ServeFile::new(&page))
            .route_service("/favicon.svg", tower_http::services::ServeFile::new(dir.join("favicon.svg")))
            .nest_service("/assets", tower_http::services::ServeDir::new(dir.join("assets")));
    }
    router.layer(middleware::from_fn(hardened)).with_state(share)
}

/// Every project, for the operator's own listing on the command line (never over HTTP).
pub fn list_projects(share: &Share) -> anyhow::Result<Vec<Value>> {
    let db = share.db();
    let mut stmt = db.prepare("SELECT id, publisher_id, head, withdrawn_at FROM projects ORDER BY id")?;
    let rows = stmt
        .query_map([], |r| {
            Ok(json!({ "id": r.get::<_, String>(0)?, "publisher_id": r.get::<_, String>(1)?, "head": r.get::<_, Option<i64>>(2)?, "withdrawn_at": r.get::<_, Option<String>>(3)? }))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows)
}
