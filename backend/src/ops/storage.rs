//! Stored content and evidence: what refers to which blob, what is kept for good, what may go.
//!
//! A blob is kept as long as a document or a piece of evidence refers to it. Evidence (what an
//! accepted result, a failed attempt, a reconciliation or an answered external request cited) is
//! never changed nor deleted, and keeps the item and the document it names from being deleted.
//! Collection removes only blobs nothing refers to, older than [`GRACE`], after checking again in
//! the transaction that removes them.

use std::collections::BTreeSet;
use std::time::SystemTime;

use rusqlite::{OptionalExtension, params};
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{Value, json};

use super::{Ctx, Op, direct_op, op};
use crate::blobstore::{BlobError, GRACE, is_sha256};
use crate::contract;
use crate::db::{self, App, new_id, now};
use crate::error::{AppError, Result};

pub fn ops() -> Vec<Op> {
    vec![
        op(
            "storage_usage",
            "GET",
            "/storage",
            "How much the workspace's stored content takes: kept for documents and evidence, unreferenced (what storage_collect would remove), and uploads not finished.",
            storage_usage,
        ),
        op(
            "storage_collect",
            "POST",
            "/storage/collect",
            "Remove stored content nothing refers to any more (and uploads abandoned for a day). `dry_run` (the default) only reports what would go. Evidence and what documents refer to are never removed.",
            storage_collect,
        ),
        direct_op(
            "document_verify",
            "GET",
            "/documents/{document_id}/verify",
            "Read a file document's stored content again and check it still has its SHA-256.",
            document_verify,
        ),
        direct_op(
            "storage_verify",
            "GET",
            "/storage/verify",
            "Read all stored content again and check each still has its SHA-256: what is damaged or missing, and which documents and evidence refer to it.",
            storage_verify,
        ),
        direct_op(
            "workspace_backup",
            "POST",
            "/storage/backup",
            "Copy the workspace to `target` (a new or empty folder): a consistent copy of the database, and the stored content it refers to, checked as it is copied. Collection waits meanwhile. To restore, open the copy as the workspace (stop Tracegate, put the folder in place, start it).",
            workspace_backup,
        ),
        op(
            "evidence_list",
            "GET",
            "/evidence",
            "The evidence kept for an item (or a process): what each accepted result, failed attempt, reconciliation and answered request cited, with its SHA-256, whether Tracegate holds its bytes (`verified: bytes`) or only a citation, and where it came from.",
            evidence_list,
        ),
    ]
}

pub fn blob_error(e: BlobError) -> AppError {
    match e {
        BlobError::NoUpload(_) | BlobError::Missing(_) => AppError::NotFound(e.to_string()),
        BlobError::WrongOffset { .. } | BlobError::Busy(_) => AppError::Conflict(e.to_string()),
        BlobError::Corrupt(_) | BlobError::Io(_) | BlobError::Full => AppError::Internal(e.to_string()),
        BlobError::TooLarge { .. } | BlobError::WrongSize { .. } | BlobError::WrongDigest { .. } => {
            AppError::Invalid(e.to_string())
        }
    }
}

/// Records that the bytes of `sha256` are in the store.
pub fn link_blob(ctx: &Ctx, sha256: &str, size: u64) -> Result<()> {
    ctx.tx.execute(
        "INSERT OR IGNORE INTO blobs (sha256, size, created_at) VALUES (?1, ?2, ?3)",
        params![sha256, size as i64, now()],
    )?;
    Ok(())
}

/// The size of stored content, which must be in the store.
pub fn stored_size(ctx: &Ctx, sha256: &str) -> Result<u64> {
    if !is_sha256(sha256) {
        return Err(AppError::invalid("blob_sha256 must be 64 lower-case hex digits"));
    }
    let size = ctx.app.blobs.size(sha256).map_err(|_| {
        AppError::NotFound(format!("there is no stored content with the SHA-256 {sha256}; upload it first (POST /api/uploads)"))
    })?;
    link_blob(ctx, sha256, size)?;
    Ok(size)
}

/// How many evidence records refer to it (`column` = `item_id`, `process_id` or `document_id`).
pub fn evidence_count(ctx: &Ctx, column: &str, id: &str) -> Result<i64> {
    Ok(ctx.tx.query_row(&format!("SELECT COUNT(*) FROM evidence WHERE {column} = ?1"), [id], |r| r.get(0))?)
}

/// Records that are kept whatever happens to what they are about: evidence and receipts. An item
/// or process with any is archived instead of deleted.
pub fn kept_count(ctx: &Ctx, column: &str, id: &str) -> Result<i64> {
    // Receipts, and bypasses (asked for, decided or not): the record of what was let past.
    let receipts: i64 = match column {
        "item_id" => ctx.tx.query_row(
            "SELECT (SELECT COUNT(*) FROM receipts WHERE item_id = ?1) + (SELECT COUNT(*) FROM bypasses WHERE item_id = ?1)",
            [id],
            |r| r.get(0),
        )?,
        "process_id" => ctx.tx.query_row(
            "SELECT (SELECT COUNT(*) FROM receipts WHERE item_id IN (SELECT id FROM items WHERE process_id = ?1))
                  + (SELECT COUNT(*) FROM bypasses WHERE item_id IN (SELECT id FROM items WHERE process_id = ?1))",
            [id],
            |r| r.get(0),
        )?,
        _ => 0,
    };
    Ok(evidence_count(ctx, column, id)? + receipts)
}

/// Refuses to delete a document evidence refers to.
pub fn refuse_if_evidence(ctx: &Ctx, column: &str, id: &str, what: &str) -> Result<()> {
    let n = evidence_count(ctx, column, id)?;
    if n > 0 {
        return Err(AppError::conflict(format!(
            "{what} is cited as evidence ({n} record{}): evidence is kept, with what it is evidence of. Deleting its item or process archives them instead.",
            if n == 1 { "" } else { "s" }
        )));
    }
    Ok(())
}

/// Where a piece of evidence was cited.
pub struct Cited<'a> {
    pub kind: &'a str,
    pub item_id: &'a str,
    pub visit_id: Option<&'a str>,
    pub node_id: Option<&'a str>,
    pub operation_id: Option<&'a str>,
    pub job_id: Option<&'a str>,
    pub attempt_id: Option<&'a str>,
    pub request_id: Option<&'a str>,
    pub outcome: Option<&'a str>,
    pub actor: &'a str,
}

/// Keeps each checked piece of evidence (as `contract::validate` returns them) for good.
pub fn record_evidence(ctx: &Ctx, cited: &Cited, entries: &[Value]) -> Result<()> {
    if entries.is_empty() {
        return Ok(());
    }
    let item = db::load_item(ctx.tx, cited.item_id)?;
    let project_id: Option<String> = ctx
        .tx
        .query_row("SELECT project_id FROM processes WHERE id = ?1", [&item.process_id], |r| r.get(0))
        .optional()?
        .flatten();
    for entry in entries {
        let text = |k: &str| entry.get(k).and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_string);
        let sha256 = text("sha256");
        let document_id = text("document_id");
        let verified = if document_id.is_some() || entry.get("verified").and_then(Value::as_str) == Some("bytes") {
            "bytes"
        } else {
            "citation"
        };
        let size: Option<i64> = match &sha256 {
            Some(sha) if verified == "bytes" => Some(stored_size(ctx, sha)? as i64),
            _ => None,
        };
        ctx.tx.execute(
            "INSERT INTO evidence (id, kind, role, verified, sha256, size, locator, document_id, name, project_id, process_id,
                 item_id, visit_id, node_id, operation_id, job_id, attempt_id, request_id, snapshot_id, outcome, actor, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, ?20, ?21, ?22)",
            params![
                new_id("evd"),
                cited.kind,
                text("role").unwrap_or_default(),
                verified,
                sha256,
                size,
                text("locator"),
                document_id,
                text("name").unwrap_or_default(),
                project_id,
                item.process_id,
                item.id,
                cited.visit_id,
                cited.node_id,
                cited.operation_id,
                cited.job_id,
                cited.attempt_id,
                cited.request_id,
                item.snapshot_id,
                cited.outcome,
                cited.actor,
                now()
            ],
        )?;
    }
    Ok(())
}

/// Keeps what a failed attempt of a job uploaded, as the evidence of that failure.
pub fn record_failed_attempt(ctx: &Ctx, job: &db::Job, attempt_id: &str, actor: &str) -> Result<()> {
    let mut stmt = ctx.tx.prepare(&format!(
        "SELECT {} FROM documents WHERE job_id = ?1 AND attempt_id = ?2 AND kind = 'file'",
        db::DOCUMENT_COLS
    ))?;
    let docs = stmt.query_map(params![job.id, attempt_id], db::document_from_row)?.collect::<rusqlite::Result<Vec<_>>>()?;
    drop(stmt);
    let entries: Vec<Value> =
        docs.iter().map(|d| json!({ "role": "artifact", "document_id": d.id, "sha256": d.sha256, "name": d.name })).collect();
    record_evidence(
        ctx,
        &Cited {
            kind: "failed_attempt",
            item_id: &job.item_id,
            visit_id: Some(&job.visit_id),
            node_id: Some(&job.node_id),
            operation_id: Some(&job.operation_id),
            job_id: Some(&job.id),
            attempt_id: Some(attempt_id),
            request_id: None,
            outcome: None,
            actor,
        },
        &entries,
    )
}

/// Every SHA-256 something refers to.
fn referenced(ctx: &Ctx) -> Result<BTreeSet<String>> {
    let mut stmt = ctx.tx.prepare(
        "SELECT sha256 FROM documents WHERE kind = 'file' AND sha256 IS NOT NULL
         UNION SELECT sha256 FROM evidence WHERE sha256 IS NOT NULL AND verified = 'bytes'
         UNION SELECT o.sha256 FROM publication_objects o JOIN publications p ON p.seq = o.publication_seq
                WHERE p.state IN ('blocked', 'queued', 'sending', 'conflict')",
    )?;
    let all = stmt.query_map([], |r| r.get::<_, String>(0))?.collect::<rusqlite::Result<BTreeSet<_>>>()?;
    Ok(all)
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct NoInput {}

fn storage_usage(ctx: &Ctx, _input: NoInput) -> Result<Value> {
    let blobs = ctx.app.blobs.list().map_err(blob_error)?;
    let refs = referenced(ctx)?;
    let (mut kept, mut kept_bytes, mut loose, mut loose_bytes) = (0u64, 0u64, 0u64, 0u64);
    for (sha, size, _) in &blobs {
        if refs.contains(sha) {
            kept += 1;
            kept_bytes += size;
        } else {
            loose += 1;
            loose_bytes += size;
        }
    }
    let uploads = ctx.app.blobs.stale_uploads(SystemTime::now() + GRACE).map_err(blob_error)?;
    let evidence: i64 = ctx.tx.query_row("SELECT COUNT(*) FROM evidence", [], |r| r.get(0))?;
    let missing: Vec<String> = refs.iter().filter(|s| !ctx.app.blobs.exists(s)).cloned().collect();
    Ok(json!({
        "blobs": blobs.len(), "bytes": kept_bytes + loose_bytes,
        "referenced": { "blobs": kept, "bytes": kept_bytes },
        "unreferenced": { "blobs": loose, "bytes": loose_bytes },
        "uploads": { "count": uploads.len(), "bytes": uploads.iter().map(|(_, n)| n).sum::<u64>() },
        "evidence_records": evidence,
        "missing": missing,
    }))
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct CollectInput {
    /// Only report what would be removed (the default). `false` removes it.
    dry_run: Option<bool>,
}

fn storage_collect(ctx: &Ctx, input: CollectInput) -> Result<Value> {
    let dry_run = input.dry_run.unwrap_or(true);
    // A backup copying content now must find all it refers to.
    let _no_backup = match ctx.app.backup.try_lock() {
        Ok(guard) => Some(guard),
        Err(std::sync::TryLockError::WouldBlock) if !dry_run => {
            return Err(AppError::conflict("a backup is being taken; collect when it is done"));
        }
        Err(_) => None,
    };
    // In the write transaction: no reference can be added while this decides.
    let refs = referenced(ctx)?;
    let settled = SystemTime::now() - GRACE;
    let mut removed = Vec::new();
    let mut bytes = 0u64;
    for (sha, size, written) in ctx.app.blobs.list().map_err(blob_error)? {
        // A blob is written before the document that refers to it: a young one may be on its way.
        if refs.contains(&sha) || written > settled {
            continue;
        }
        if !dry_run {
            // Removed now, while this transaction keeps any new reference out. Should the
            // transaction fail, nothing referred to it anyway.
            ctx.tx.execute("DELETE FROM blobs WHERE sha256 = ?1", [&sha])?;
            ctx.app.blobs.remove(&sha).map_err(blob_error)?;
        }
        bytes += size;
        removed.push(json!({ "sha256": sha, "size": size }));
    }
    let abandoned = ctx.app.blobs.stale_uploads(SystemTime::now() - GRACE * 24).map_err(blob_error)?;
    let mut uploads = Vec::new();
    for (upload, bytes) in &abandoned {
        // One still receiving a part is not abandoned after all.
        if !dry_run && ctx.app.blobs.abort(&upload.id).is_err() {
            continue;
        }
        uploads.push(json!({ "upload_id": upload.id, "bytes": bytes }));
    }
    Ok(json!({ "dry_run": dry_run, "blobs": removed, "bytes": bytes, "uploads": uploads }))
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct DocumentIdInput {
    document_id: String,
}

fn verify_one(app: &App, sha256: &str) -> Value {
    match app.blobs.verify(sha256) {
        Ok(size) => json!({ "sha256": sha256, "size": size, "intact": true }),
        Err(e) => json!({ "sha256": sha256, "intact": false, "problem": e.to_string() }),
    }
}

fn document_verify(app: &App, input: DocumentIdInput) -> Result<Value> {
    let d = app.run("document_get", json!({ "document_id": input.document_id }), "internal")?;
    let Some(sha256) = d["sha256"].as_str().filter(|_| d["kind"] == "file") else {
        return Err(AppError::invalid("only file documents have stored content"));
    };
    // Read without holding the store: the content does not change, and is not removed while referred to.
    let mut out = verify_one(app, sha256);
    out["document_id"] = d["id"].clone();
    Ok(out)
}

fn storage_verify(app: &App, _input: NoInput) -> Result<Value> {
    let refs: Vec<(String, Vec<String>)> = {
        let conn = app.db.lock().map_err(|_| AppError::Internal("database lock poisoned".into()))?;
        let mut stmt = conn.prepare(
            "SELECT sha256, group_concat(ref) FROM (
                 SELECT sha256, id AS ref FROM documents WHERE kind = 'file' AND sha256 IS NOT NULL
                 UNION ALL SELECT sha256, id FROM evidence WHERE verified = 'bytes' AND sha256 IS NOT NULL)
             GROUP BY sha256 ORDER BY sha256",
        )?;
        stmt.query_map([], |r| {
            let ids: String = r.get(1)?;
            Ok((r.get::<_, String>(0)?, ids.split(',').map(str::to_string).collect()))
        })?
        .collect::<rusqlite::Result<_>>()?
    };
    let mut damaged = Vec::new();
    let mut checked = 0u64;
    for (sha, referred) in &refs {
        let mut one = verify_one(app, sha);
        checked += 1;
        if one["intact"] != json!(true) {
            one["referred_by"] = json!(referred);
            damaged.push(one);
        }
    }
    Ok(json!({ "checked": checked, "intact": damaged.is_empty(), "damaged": damaged }))
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct BackupInput {
    /// An absolute path: a folder that does not exist yet, or is empty.
    target: String,
}

fn workspace_backup(app: &App, input: BackupInput) -> Result<Value> {
    let target = std::path::PathBuf::from(&input.target);
    if !target.is_absolute() {
        return Err(AppError::invalid("target must be an absolute path"));
    }
    if target.exists() && std::fs::read_dir(&target)?.next().is_some() {
        return Err(AppError::invalid("target must be a new or empty folder"));
    }
    let _collection_waits = app.backup.lock().map_err(|_| AppError::Internal("backup lock poisoned".into()))?;
    std::fs::create_dir_all(&target)?;
    // The database, as of one moment, and what it refers to.
    let referenced: Vec<String> = {
        let conn = app.db.lock().map_err(|_| AppError::Internal("database lock poisoned".into()))?;
        conn.execute("VACUUM INTO ?1", [target.join("tracegate.db").to_string_lossy().as_ref()])?;
        let mut stmt = conn.prepare(
            "SELECT sha256 FROM documents WHERE kind = 'file' AND sha256 IS NOT NULL
             UNION SELECT sha256 FROM evidence WHERE sha256 IS NOT NULL AND verified = 'bytes'",
        )?;
        stmt.query_map([], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?
    };
    std::fs::copy(app.data_dir.join(db::MARKER_FILE), target.join(db::MARKER_FILE))?;
    // The content: immutable, and not collected while this runs. Each copy is checked.
    let copy = crate::blobstore::LocalBlobStore::new(&target.join("blobs")).map_err(AppError::from)?;
    let (mut bytes, mut missing) = (0u64, Vec::new());
    for sha in &referenced {
        match app.blobs.open(sha) {
            Ok(mut from) => {
                let blob = {
                    use crate::blobstore::BlobStore;
                    let upload = copy.begin(None, Some(sha)).map_err(blob_error)?;
                    copy.append(&upload.id, 0, &mut from).map_err(blob_error)?;
                    copy.finish(&upload.id, None)
                };
                match blob {
                    Ok(b) => bytes += b.size,
                    Err(e) => missing.push(json!({ "sha256": sha, "problem": e.to_string() })),
                }
            }
            Err(e) => missing.push(json!({ "sha256": sha, "problem": e.to_string() })),
        }
    }
    Ok(json!({
        "target": target, "blobs": referenced.len() - missing.len(), "bytes": bytes,
        "complete": missing.is_empty(), "not_copied": missing,
    }))
}

/// Before a result or a reconciliation is checked: each `file://` locator it cites is read under
/// the approved evidence folders, hashed and kept, so the evidence is verified bytes rather than a
/// citation. A file outside those folders is refused; a file that does not have the SHA-256 cited
/// has changed, and is refused too. Other locators are left as they are and never fetched.
pub fn resolve_locators(app: &App, input: &mut Value) -> Result<()> {
    let mut entries: Vec<&mut Value> = Vec::new();
    let Some(map) = input.as_object_mut() else { return Ok(()) };
    for (key, value) in map.iter_mut() {
        match (key.as_str(), value) {
            ("evidence", Value::Array(list)) => entries.extend(list.iter_mut()),
            ("result", Value::Object(envelope)) => {
                if let Some(Value::Array(list)) = envelope.get_mut("evidence") {
                    entries.extend(list.iter_mut());
                }
            }
            _ => {}
        }
    }
    for entry in entries {
        let Some(fields) = entry.as_object_mut() else { continue };
        // Only this step says what it read: nothing a caller sends can claim it.
        fields.remove(contract::RESOLVED);
        fields.remove(contract::UNRESOLVED);
        // A cited document: its stored content is read again, whole, and must still have its digest.
        if let Some(document_id) = fields.get("document_id").and_then(Value::as_str).map(str::to_string) {
            let stored = app
                .run("document_get", json!({ "document_id": document_id }), "internal")
                .ok()
                .and_then(|d| d["sha256"].as_str().map(str::to_string));
            if let Some(sha) = stored {
                match app.blobs.verify(&sha) {
                    Ok(_) => fields.insert(contract::RESOLVED.into(), json!(sha)),
                    Err(e) => fields.insert(contract::UNRESOLVED.into(), json!(e.to_string())),
                };
            }
            continue;
        }
        let Some(locator) = fields.get("locator").and_then(Value::as_str).map(str::to_string) else { continue };
        let Some(rest) = locator.strip_prefix("file://") else { continue };
        // A file that cannot be read, or has changed, is not an error of the call: the result is
        // then refused by its contract, with the reason, as any other result that does not meet it.
        let outcome = resolve_path(app, rest).and_then(|path| {
            crate::blobstore::put_file(app.blobs.as_ref(), &path).map_err(|e| format!("it cannot be read ({e})"))
        });
        match outcome {
            Ok(blob) => match fields.get("sha256").and_then(Value::as_str) {
                Some(cited) if cited != blob.sha256 => {
                    let why = format!("it has changed: its content has the SHA-256 {}, not the {cited} cited", blob.sha256);
                    fields.insert(contract::UNRESOLVED.into(), json!(why));
                }
                cited => {
                    if cited.is_none() {
                        fields.insert("sha256".into(), json!(blob.sha256));
                    }
                    fields.insert(contract::RESOLVED.into(), json!(blob.sha256));
                }
            },
            Err(why) => {
                fields.insert(contract::UNRESOLVED.into(), json!(why));
            }
        }
    }
    Ok(())
}

/// The file a `file://` locator names, if it is under an approved evidence folder.
fn resolve_path(app: &App, rest: &str) -> std::result::Result<std::path::PathBuf, String> {
    // file:///abs/path, or file://localhost/abs/path. %XX escapes are decoded.
    let rest = rest.strip_prefix("localhost").unwrap_or(rest);
    let mut bytes = Vec::new();
    let raw = rest.as_bytes();
    let mut i = 0;
    while i < raw.len() {
        if raw[i] == b'%'
            && i + 2 < raw.len()
            && let Some(b) = std::str::from_utf8(&raw[i + 1..i + 3]).ok().and_then(|h| u8::from_str_radix(h, 16).ok())
        {
            bytes.push(b);
            i += 3;
            continue;
        }
        bytes.push(raw[i]);
        i += 1;
    }
    let text = String::from_utf8(bytes).map_err(|_| "the path is not UTF-8".to_string())?;
    // Windows: file:///C:/dir/file
    let text = match text.strip_prefix('/') {
        Some(t) if t.as_bytes().get(1) == Some(&b':') => t.to_string(),
        _ => text,
    };
    let path = std::path::PathBuf::from(&text);
    if !path.is_absolute() {
        return Err("a file:// locator needs an absolute path".into());
    }
    let real = path.canonicalize().map_err(|e| format!("it cannot be read ({e})"))?;
    let roots = app.evidence_roots.read().map_err(|_| "the evidence folders cannot be read".to_string())?;
    if roots.is_empty() {
        return Err("no evidence folder is approved (start Tracegate with --evidence-root)".into());
    }
    if !roots.iter().filter_map(|r| r.canonicalize().ok()).any(|root| real.starts_with(&root)) {
        return Err("it is not under an approved evidence folder".into());
    }
    if !real.is_file() {
        return Err("it is not a file".into());
    }
    Ok(real)
}

/// Moves content kept the earlier way (`blobs/<document id>`) to where it is kept now (by its
/// SHA-256), checking each on the way. Run when a store is opened.
pub fn migrate_flat_blobs(app: &App) -> anyhow::Result<()> {
    let dir = app.data_dir.join("blobs");
    let flat: Vec<(String, std::path::PathBuf)> = std::fs::read_dir(&dir)?
        .filter_map(|e| e.ok())
        .filter(|e| e.file_type().is_ok_and(|t| t.is_file()))
        .filter_map(|e| Some((e.file_name().to_str()?.to_string(), e.path())))
        .filter(|(name, _)| name.starts_with("doc_"))
        .collect();
    if flat.is_empty() {
        return Ok(());
    }
    let conn = app.db.lock().map_err(|_| anyhow::anyhow!("database lock poisoned"))?;
    let mut moved = 0;
    for (id, path) in flat {
        let recorded: Option<String> =
            conn.query_row("SELECT sha256 FROM documents WHERE id = ?1", [&id], |r| r.get(0)).optional()?.flatten();
        let Some(recorded) = recorded else {
            tracing::warn!("blobs/{id} belongs to no document; it is left where it is");
            continue;
        };
        let blob = crate::blobstore::put_file(app.blobs.as_ref(), &path)?;
        if blob.sha256 != recorded {
            tracing::warn!("blobs/{id} no longer has the SHA-256 of its document; it is kept apart, as it was");
            continue;
        }
        conn.execute(
            "INSERT OR IGNORE INTO blobs (sha256, size, created_at) VALUES (?1, ?2, ?3)",
            params![blob.sha256, blob.size as i64, now()],
        )?;
        std::fs::remove_file(&path)?;
        moved += 1;
    }
    tracing::info!("{moved} stored file(s) moved to content-addressed storage");
    Ok(())
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct EvidenceListInput {
    item_id: Option<String>,
    process_id: Option<String>,
}

fn evidence_list(ctx: &Ctx, input: EvidenceListInput) -> Result<Value> {
    if input.item_id.is_none() && input.process_id.is_none() {
        return Err(AppError::invalid("give item_id or process_id"));
    }
    let mut stmt = ctx.tx.prepare(
        "SELECT id, kind, role, verified, sha256, size, locator, document_id, name, project_id, process_id, item_id, visit_id,
                node_id, operation_id, job_id, attempt_id, request_id, snapshot_id, outcome, actor, created_at
         FROM evidence WHERE (?1 IS NULL OR item_id = ?1) AND (?2 IS NULL OR process_id = ?2) ORDER BY created_at, rowid",
    )?;
    let names = [
        "id",
        "kind",
        "role",
        "verified",
        "sha256",
        "size",
        "locator",
        "document_id",
        "name",
        "project_id",
        "process_id",
        "item_id",
        "visit_id",
        "node_id",
        "operation_id",
        "job_id",
        "attempt_id",
        "request_id",
        "snapshot_id",
        "outcome",
        "actor",
        "created_at",
    ];
    let rows = stmt
        .query_map(params![input.item_id, input.process_id], |r| {
            let mut row = serde_json::Map::new();
            for (i, name) in names.iter().enumerate() {
                let v: rusqlite::types::Value = r.get(i)?;
                let v = match v {
                    rusqlite::types::Value::Null => continue,
                    rusqlite::types::Value::Integer(n) => json!(n),
                    rusqlite::types::Value::Text(t) => json!(t),
                    other => json!(format!("{other:?}")),
                };
                row.insert((*name).to_string(), v);
            }
            Ok(Value::Object(row))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(json!({ "evidence": rows }))
}
