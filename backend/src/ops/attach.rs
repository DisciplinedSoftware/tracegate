//! Notes and documents attached to gates, actions, processes and items.
//!
//! Scope `process`: attached to the definition (guidance, checklists). Shown
//! for every item and copied into templates. Scope `item`: evidence about one
//! item at one state.

use base64::Engine;
use base64::engine::general_purpose::STANDARD as B64;
use rusqlite::params;
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{Value, json};

use super::{Ctx, Op, op};
use crate::db::{self, Document, Note, new_id, now};
use crate::error::{AppError, Result};

/// The most content a call may carry inline (text or base64 in JSON). Files of any size are
/// streamed in instead (see transfer.rs).
pub const MAX_DOCUMENT_BYTES: usize = 50 * 1024 * 1024;

pub fn ops() -> Vec<Op> {
    vec![
        op(
            "note_list",
            "GET",
            "/notes",
            "List notes. With process_id: the definition's notes. With item_id: the item's notes plus the definition's notes for context. Narrow with node_id.",
            note_list,
        ),
        op(
            "note_add",
            "POST",
            "/notes",
            "Attach a note to a gate, an action or any other node. Give process_id to attach it to the definition (guidance for every item) or item_id to attach it to one item.",
            note_add,
        ),
        op("note_update", "PATCH", "/notes/{note_id}", "Change the text of a note.", note_update),
        op("note_delete", "DELETE", "/notes/{note_id}", "Delete a note.", note_delete),
        op(
            "document_list",
            "GET",
            "/documents",
            "List documents. With process_id: the definition's documents. With item_id: the item's documents plus the definition's. Narrow with node_id.",
            document_list,
        ),
        op(
            "document_add",
            "POST",
            "/documents",
            "Attach a document to a gate, an action or any other node, on the definition (process_id) or on one item (item_id). Content is one of: `url` (a link), `text`, `content_base64` (a file of up to 50 MB), or `blob_sha256` (content already stored: a file of any size streamed with POST /api/uploads).",
            document_add,
        )
        .prepared(store_inline),
        op("document_get", "GET", "/documents/{document_id}", "Get a document's metadata.", document_get),
        op(
            "document_read",
            "GET",
            "/documents/{document_id}/data",
            "Get a document's content: text when it is text, base64 otherwise, or the URL for a link.",
            document_read,
        ),
        op("document_update", "PATCH", "/documents/{document_id}", "Rename or re-describe a document.", document_update),
        op("document_delete", "DELETE", "/documents/{document_id}", "Delete a document.", document_delete),
    ]
}

#[derive(Clone)]
struct Target {
    scope: &'static str,
    process_id: String,
    item_id: Option<String>,
    node_id: Option<String>,
    visit_id: Option<String>,
}

/// Works out what a note or document hangs on, and checks that it exists.
fn target(
    ctx: &Ctx,
    process_id: Option<&str>,
    item_id: Option<&str>,
    node: Option<&str>,
    visit_id: Option<&str>,
) -> Result<Target> {
    let (scope, process, item) = match (process_id, item_id) {
        (_, Some(item_id)) => {
            let item = db::load_item(ctx.tx, item_id)?;
            // A pinned item's nodes are those of its snapshot.
            let process = crate::snapshot::process_of_item(ctx.tx, &item)?;
            if process_id.is_some_and(|p| p != process.id) {
                return Err(AppError::invalid("item_id belongs to a different process than process_id"));
            }
            ("item", process, Some(item))
        }
        (Some(process_id), None) => ("process", db::load_process(ctx.tx, process_id)?, None),
        (None, None) => {
            return Err(AppError::invalid("give process_id (attach to the definition) or item_id (attach to one item)"));
        }
    };
    let node_id = match node.filter(|n| !n.is_empty()) {
        None => None,
        Some(n) => Some(
            process
                .graph
                .nodes
                .iter()
                .find(|x| x.id == n)
                .or_else(|| process.graph.nodes.iter().find(|x| !x.name.is_empty() && x.name.eq_ignore_ascii_case(n)))
                .map(|x| x.id.clone())
                .ok_or_else(|| AppError::not_found("node", n))?,
        ),
    };
    let mut visit = visit_id.map(str::to_string);
    if let Some(item) = &item {
        if let Some(v) = &visit {
            let v = db::load_visit(ctx.tx, v)?;
            if v.item_id != item.id {
                return Err(AppError::invalid("visit_id belongs to another item"));
            }
        } else if let Some(n) = &node_id {
            // Tie the attachment to the stay it was made during: the open one, else the latest.
            visit = db::item_visits(ctx.tx, &item.id)?
                .iter()
                .filter(|v| &v.node_id == n)
                .max_by_key(|v| (v.status != "closed", v.seq))
                .map(|v| v.id.clone());
        }
    } else if visit.is_some() {
        return Err(AppError::invalid("visit_id only applies together with item_id"));
    }
    ctx.touch(Some(&process.id), item.as_ref().map(|i| i.id.as_str()));
    Ok(Target { scope, process_id: process.id, item_id: item.map(|i| i.id), node_id, visit_id: visit })
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct ListInput {
    process_id: Option<String>,
    item_id: Option<String>,
    /// Only what is attached to this node (id). Use an empty string for what is attached to the process or item itself.
    node_id: Option<String>,
}

/// Returns `(process_id, item_id)` to filter on.
fn list_scope(ctx: &Ctx, input: &ListInput) -> Result<(String, Option<String>)> {
    match (&input.process_id, &input.item_id) {
        (_, Some(item_id)) => {
            let item = db::load_item(ctx.tx, item_id)?;
            Ok((item.process_id, Some(item.id)))
        }
        (Some(p), None) => Ok((db::load_process(ctx.tx, p)?.id, None)),
        (None, None) => Err(AppError::invalid("give process_id or item_id")),
    }
}

const LIST_WHERE: &str = "process_id = ?1 AND (scope = 'process' OR item_id = ?2) \
     AND (?3 IS NULL OR COALESCE(node_id, '') = ?3) ORDER BY created_at";

fn note_list(ctx: &Ctx, input: ListInput) -> Result<Value> {
    let (process_id, item_id) = list_scope(ctx, &input)?;
    let mut stmt = ctx.tx.prepare(&format!("SELECT {} FROM notes WHERE {LIST_WHERE}", db::NOTE_COLS))?;
    let notes = stmt
        .query_map(params![process_id, item_id, input.node_id], db::note_from_row)?
        .collect::<rusqlite::Result<Vec<Note>>>()?;
    Ok(json!({ "notes": notes }))
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct NoteAddInput {
    /// Attach to the process definition: guidance shown for every item.
    process_id: Option<String>,
    /// Attach to one item.
    item_id: Option<String>,
    /// The gate, action or other node (id or name). Omit to attach to the process or item as a whole.
    node_id: Option<String>,
    /// With item_id: the specific stay in that node. Defaults to the current or latest one.
    visit_id: Option<String>,
    body: String,
    author: Option<String>,
}

fn load_note(ctx: &Ctx, id: &str) -> Result<Note> {
    use rusqlite::OptionalExtension;
    ctx.tx
        .query_row(&format!("SELECT {} FROM notes WHERE id = ?1", db::NOTE_COLS), [id], db::note_from_row)
        .optional()?
        .ok_or_else(|| AppError::not_found("note", id))
}

fn note_add(ctx: &Ctx, input: NoteAddInput) -> Result<Note> {
    if input.body.trim().is_empty() {
        return Err(AppError::invalid("body is required"));
    }
    let t =
        target(ctx, input.process_id.as_deref(), input.item_id.as_deref(), input.node_id.as_deref(), input.visit_id.as_deref())?;
    let id = new_id("not");
    let at = now();
    ctx.tx.execute(
        "INSERT INTO notes (id, scope, process_id, item_id, node_id, visit_id, body, author, created_at, updated_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?9)",
        params![id, t.scope, t.process_id, t.item_id, t.node_id, t.visit_id, input.body, input.author.unwrap_or_default(), at],
    )?;
    load_note(ctx, &id)
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct NoteUpdateInput {
    note_id: String,
    body: String,
    /// Who makes the change, for the audit log.
    #[allow(dead_code)] // recorded by the audit log from the raw input
    actor: Option<String>,
}

fn note_update(ctx: &Ctx, input: NoteUpdateInput) -> Result<Note> {
    let note = load_note(ctx, &input.note_id)?;
    if input.body.trim().is_empty() {
        return Err(AppError::invalid("body cannot be empty"));
    }
    ctx.tx.execute("UPDATE notes SET body = ?2, updated_at = ?3 WHERE id = ?1", params![note.id, input.body, now()])?;
    ctx.touch(Some(&note.process_id), note.item_id.as_deref());
    load_note(ctx, &note.id)
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct NoteIdInput {
    note_id: String,
}

fn note_delete(ctx: &Ctx, input: NoteIdInput) -> Result<Value> {
    let note = load_note(ctx, &input.note_id)?;
    ctx.tx.execute("DELETE FROM notes WHERE id = ?1", [&note.id])?;
    ctx.touch(Some(&note.process_id), note.item_id.as_deref());
    Ok(json!({ "deleted": note.id }))
}

fn document_list(ctx: &Ctx, input: ListInput) -> Result<Value> {
    let (process_id, item_id) = list_scope(ctx, &input)?;
    let mut stmt = ctx.tx.prepare(&format!("SELECT {} FROM documents WHERE {LIST_WHERE}", db::DOCUMENT_COLS))?;
    let documents = stmt
        .query_map(params![process_id, item_id, input.node_id], db::document_from_row)?
        .collect::<rusqlite::Result<Vec<Document>>>()?;
    Ok(json!({ "documents": documents }))
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct DocumentAddInput {
    /// Attach to the process definition: reference material shown for every item.
    process_id: Option<String>,
    /// Attach to one item.
    item_id: Option<String>,
    /// The gate, action or other node (id or name). Omit to attach to the process or item as a whole.
    node_id: Option<String>,
    /// With item_id: the specific stay in that node. Defaults to the current or latest one.
    visit_id: Option<String>,
    /// File name or title. Required for text and base64 content; defaults to the URL for links.
    name: Option<String>,
    description: Option<String>,
    author: Option<String>,
    /// A link to a document stored elsewhere.
    url: Option<String>,
    /// Text content to store as a file.
    text: Option<String>,
    /// File content, base64 encoded.
    content_base64: Option<String>,
    /// Content already in Tracegate's store, by its SHA-256: a file streamed with POST /api/uploads
    /// (any size), or an artifact a worker stored.
    blob_sha256: Option<String>,
    /// e.g. text/markdown, application/pdf. Guessed from the name when omitted.
    media_type: Option<String>,
    /// Hand the document in as an artifact an open step of the item asks for (the `name` of one of
    /// the step's `asks`, listed in tracking.actions): it is attached to that stay in the step, and
    /// the step can be closed once every artifact it requires is there. Needs item_id; node_id or
    /// visit_id names the step when several open ones ask for the same name.
    ask: Option<String>,
    /// For workers: the job whose current attempt produced the file, with the token of that
    /// attempt. The document is attached to the job's item and state, and a result envelope of
    /// that attempt may cite it as evidence; no other attempt's result can.
    job_id: Option<String>,
    /// For responders: the external request the file is part of the result of, with the request's
    /// token. Its result may cite it; no other request's can.
    request_id: Option<String>,
    token: Option<String>,
}

fn guess_media_type(name: &str) -> &'static str {
    match name.rsplit('.').next().unwrap_or_default().to_lowercase().as_str() {
        "md" | "markdown" => "text/markdown",
        "txt" | "log" => "text/plain",
        "json" => "application/json",
        "yaml" | "yml" => "application/yaml",
        "xml" | "bpmn" => "application/xml",
        "csv" => "text/csv",
        "html" | "htm" => "text/html",
        "pdf" => "application/pdf",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "svg" => "image/svg+xml",
        "zip" => "application/zip",
        "docx" => "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
        "xlsx" => "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
        "pptx" => "application/vnd.openxmlformats-officedocument.presentationml.presentation",
        _ => "application/octet-stream",
    }
}

/// Writes small file content (given whole) to the blob store and records the document. Large
/// content is streamed into the store first (an upload, or a worker's artifact) and given as
/// `blob_sha256`.
#[allow(clippy::too_many_arguments)]
fn store_file(
    ctx: &Ctx,
    id: &str,
    t: &Target,
    name: &str,
    description: &str,
    media_type: &str,
    bytes: &[u8],
    author: &str,
) -> Result<()> {
    let blob = crate::blobstore::put_bytes(ctx.app.blobs.as_ref(), bytes).map_err(super::storage::blob_error)?;
    super::storage::link_blob(ctx, &blob.sha256, blob.size)?;
    insert_file(ctx, id, t, name, description, media_type, &blob.sha256, blob.size, author)
}

#[allow(clippy::too_many_arguments)]
fn insert_file(
    ctx: &Ctx,
    id: &str,
    t: &Target,
    name: &str,
    description: &str,
    media_type: &str,
    sha256: &str,
    size: u64,
    author: &str,
) -> Result<()> {
    ctx.tx.execute(
        "INSERT INTO documents (id, scope, process_id, item_id, node_id, visit_id, name, description, kind, media_type, size, sha256, author, created_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, 'file', ?9, ?10, ?11, ?12, ?13)",
        params![id, t.scope, t.process_id, t.item_id, t.node_id, t.visit_id, name, description, media_type, size as i64, sha256, author, now()],
    )?;
    Ok(())
}

/// Before the transaction: content given inline is decoded, hashed and stored, and the call goes
/// on with its `blob_sha256`, so no file is written while the store is held.
fn store_inline(app: &crate::db::App, input: &mut Value) -> Result<()> {
    let Some(map) = input.as_object_mut() else { return Ok(()) };
    if map.get("name").and_then(Value::as_str).is_none_or(|n| n.trim().is_empty()) || map.contains_key("blob_sha256") {
        return Ok(()); // refused, with the reason, by document_add
    }
    let bytes = match (map.get("text"), map.get("content_base64")) {
        (Some(Value::String(text)), None) => text.as_bytes().to_vec(),
        (None, Some(Value::String(b64))) => {
            let cleaned: String = b64.chars().filter(|c| !c.is_whitespace()).collect();
            B64.decode(cleaned).map_err(|e| AppError::invalid(format!("content_base64 is not valid base64: {e}")))?
        }
        _ => return Ok(()),
    };
    if bytes.len() > MAX_DOCUMENT_BYTES {
        return Err(AppError::invalid(format!(
            "content given inline is limited to {} MB: stream a larger file with POST /api/uploads, then give its blob_sha256",
            MAX_DOCUMENT_BYTES / 1024 / 1024
        )));
    }
    if map.contains_key("text") && map.get("media_type").and_then(Value::as_str).is_none_or(str::is_empty) {
        let name = map["name"].as_str().unwrap_or_default();
        let guess = guess_media_type(name);
        map.insert("media_type".into(), json!(if guess == "application/octet-stream" { "text/plain" } else { guess }));
    }
    let blob = crate::blobstore::put_bytes(app.blobs.as_ref(), &bytes).map_err(super::storage::blob_error)?;
    map.remove("text");
    map.remove("content_base64");
    map.insert("blob_sha256".into(), json!(blob.sha256));
    Ok(())
}

/// Attaches the captured output of a job to the state it ran for. Returns the document id.
pub fn store_job_log(ctx: &Ctx, job: &db::Job, text: &str, author: &str) -> Result<String> {
    let id = new_id("doc");
    let t = Target {
        scope: "item",
        process_id: job.process_id.clone(),
        item_id: Some(job.item_id.clone()),
        node_id: Some(job.node_id.clone()),
        visit_id: Some(job.visit_id.clone()),
    };
    let name = format!("{} run {} attempt {}.log", job.node_id, job.run, job.attempt);
    let description = format!("Output of the command run by worker '{author}'.");
    store_file(ctx, &id, &t, &name, &description, "text/plain", text.as_bytes(), author)?;
    Ok(id)
}

fn document_add(ctx: &Ctx, mut input: DocumentAddInput) -> Result<Document> {
    let Some(ask) = input.ask.take().map(|a| a.trim().to_string()).filter(|a| !a.is_empty()) else {
        return add_document(ctx, input);
    };
    if input.job_id.is_some() || input.request_id.is_some() {
        return Err(AppError::invalid(
            "ask is for what a person hands in; a job or an external request cites its files as evidence of its result",
        ));
    }
    let Some(item_id) = input.item_id.clone() else {
        return Err(AppError::invalid("ask needs item_id: an artifact is handed in for one item, at the step that asks for it"));
    };
    let item = db::load_item(ctx.tx, &item_id)?;
    let graph = crate::snapshot::graph_of_item(ctx.tx, &item)?;
    let visit = crate::asks::target(ctx.tx, &item, &graph, &ask, input.node_id.as_deref(), input.visit_id.as_deref())?;
    if input.url.is_some() && graph.node(&visit.node_id).is_some_and(|n| n.checks_hand_ins()) {
        return Err(AppError::invalid(format!(
            "'{}' has a command check '{ask}': hand in a file, which the command is given, not a link",
            visit.node_name
        )));
    }
    input.node_id = Some(visit.node_id.clone());
    input.visit_id = Some(visit.id.clone());
    let doc = add_document(ctx, input)?;
    ctx.tx.execute("UPDATE documents SET ask = ?2 WHERE id = ?1", params![doc.id, ask])?;
    db::load_document(ctx.tx, &doc.id)
}

fn add_document(ctx: &Ctx, input: DocumentAddInput) -> Result<Document> {
    let given = [input.url.is_some(), input.text.is_some(), input.content_base64.is_some(), input.blob_sha256.is_some()]
        .iter()
        .filter(|x| **x)
        .count();
    if given != 1 {
        return Err(AppError::invalid("give exactly one of url, text, content_base64 or blob_sha256"));
    }
    // A worker's upload for one attempt: it goes where the job is, and is marked as that attempt's.
    // (binding id, attempt id, where it goes)
    let bound: Option<(String, String, Target)> = match (&input.job_id, &input.request_id, &input.token) {
        (Some(_), Some(_), _) => return Err(AppError::invalid("give job_id or request_id, not both")),
        (Some(job_id), None, Some(token)) => {
            let job = super::job::must_hold(ctx, job_id, token)?;
            let t = Target {
                scope: "item",
                process_id: job.process_id.clone(),
                item_id: Some(job.item_id.clone()),
                node_id: Some(job.node_id.clone()),
                visit_id: Some(job.visit_id.clone()),
            };
            Some((job.id.clone(), job.attempt_id.clone().unwrap_or_default(), t))
        }
        (None, Some(request_id), Some(token)) => {
            let r = super::external::held(ctx, request_id, token)?;
            let t = Target {
                scope: "item",
                process_id: r.s("process_id").to_string(),
                item_id: Some(r.s("item_id").to_string()),
                node_id: Some(r.s("node_id").to_string()),
                visit_id: Some(r.s("visit_id").to_string()),
            };
            Some((r.id().to_string(), r.id().to_string(), t))
        }
        (None, None, None) => None,
        _ => return Err(AppError::invalid("job_id or request_id goes with token")),
    };
    if bound.is_some() && input.url.is_some() {
        return Err(AppError::invalid("an upload for a job attempt or an external request must be file content, not a link"));
    }
    let t = match &bound {
        Some((_, _, t)) => {
            ctx.touch(Some(&t.process_id), t.item_id.as_deref());
            t.clone()
        }
        None => target(
            ctx,
            input.process_id.as_deref(),
            input.item_id.as_deref(),
            input.node_id.as_deref(),
            input.visit_id.as_deref(),
        )?,
    };
    let id = new_id("doc");
    let (description, author) = (input.description.unwrap_or_default(), input.author.unwrap_or_default());
    if let Some(url) = input.url {
        if !(url.starts_with("http://") || url.starts_with("https://")) {
            return Err(AppError::invalid("url must start with http:// or https://"));
        }
        let name = input.name.filter(|n| !n.trim().is_empty()).unwrap_or_else(|| url.clone());
        ctx.tx.execute(
            "INSERT INTO documents (id, scope, process_id, item_id, node_id, visit_id, name, description, kind, url, author, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, 'link', ?9, ?10, ?11)",
            params![id, t.scope, t.process_id, t.item_id, t.node_id, t.visit_id, name, description, url, author, now()],
        )?;
        return db::load_document(ctx.tx, &id);
    }
    let name =
        input.name.filter(|n| !n.trim().is_empty()).ok_or_else(|| AppError::invalid("name is required for file content"))?;
    let is_text = input.text.is_some();
    if let Some(sha256) = input.blob_sha256 {
        // Content streamed into the store beforehand (POST /api/uploads, or a worker's artifact).
        let size = super::storage::stored_size(ctx, &sha256)?;
        let media_type = input.media_type.filter(|m| !m.is_empty()).unwrap_or_else(|| guess_media_type(&name).to_string());
        insert_file(ctx, &id, &t, &name, &description, &media_type, &sha256, size, &author)?;
        if let Some((owner, attempt, _)) = &bound {
            ctx.tx.execute("UPDATE documents SET job_id = ?2, attempt_id = ?3 WHERE id = ?1", params![id, owner, attempt])?;
        }
        return db::load_document(ctx.tx, &id);
    }
    let bytes = match (input.text, input.content_base64) {
        (Some(text), _) => text.into_bytes(),
        (_, Some(b64)) => {
            let cleaned: String = b64.chars().filter(|c| !c.is_whitespace()).collect();
            B64.decode(cleaned).map_err(|e| AppError::invalid(format!("content_base64 is not valid base64: {e}")))?
        }
        _ => unreachable!(),
    };
    if bytes.len() > MAX_DOCUMENT_BYTES {
        return Err(AppError::invalid(format!(
            "content given inline is limited to {} MB: stream a larger file with POST /api/uploads, then give its blob_sha256",
            MAX_DOCUMENT_BYTES / 1024 / 1024
        )));
    }
    let media_type = input.media_type.filter(|m| !m.is_empty()).unwrap_or_else(|| {
        let guess = guess_media_type(&name);
        if guess == "application/octet-stream" && is_text { "text/plain" } else { guess }.to_string()
    });
    store_file(ctx, &id, &t, &name, &description, &media_type, &bytes, &author)?;
    if let Some((owner, attempt, _)) = &bound {
        ctx.tx.execute("UPDATE documents SET job_id = ?2, attempt_id = ?3 WHERE id = ?1", params![id, owner, attempt])?;
    }
    db::load_document(ctx.tx, &id)
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct DocumentIdInput {
    document_id: String,
}

fn document_get(ctx: &Ctx, input: DocumentIdInput) -> Result<Document> {
    db::load_document(ctx.tx, &input.document_id)
}

fn document_read(ctx: &Ctx, input: DocumentIdInput) -> Result<Value> {
    let d = db::load_document(ctx.tx, &input.document_id)?;
    if d.kind == "link" {
        return Ok(json!({ "document": d, "encoding": "link", "content": d.url }));
    }
    let sha256 = d.sha256.clone().unwrap_or_default();
    if d.size.unwrap_or(0) as usize > MAX_DOCUMENT_BYTES {
        return Err(AppError::invalid(format!(
            "the document is larger than {} MB: download it from /api/documents/{}/content",
            MAX_DOCUMENT_BYTES / 1024 / 1024,
            d.id
        )));
    }
    let mut bytes = Vec::new();
    std::io::Read::read_to_end(&mut ctx.app.blobs.open(&sha256).map_err(super::storage::blob_error)?, &mut bytes)?;
    let textual = d.media_type.as_deref().is_some_and(|m| {
        m.starts_with("text/") || matches!(m, "application/json" | "application/yaml" | "application/xml" | "image/svg+xml")
    });
    match String::from_utf8(bytes) {
        Ok(text) if textual => Ok(json!({ "document": d, "encoding": "text", "content": text })),
        Ok(text) => Ok(json!({ "document": d, "encoding": "base64", "content": B64.encode(text.as_bytes()) })),
        Err(e) => Ok(json!({ "document": d, "encoding": "base64", "content": B64.encode(e.as_bytes()) })),
    }
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct DocumentUpdateInput {
    document_id: String,
    name: Option<String>,
    description: Option<String>,
    /// Who makes the change, for the audit log.
    #[allow(dead_code)] // recorded by the audit log from the raw input
    actor: Option<String>,
}

fn document_update(ctx: &Ctx, input: DocumentUpdateInput) -> Result<Document> {
    let d = db::load_document(ctx.tx, &input.document_id)?;
    let name = input.name.unwrap_or(d.name);
    if name.trim().is_empty() {
        return Err(AppError::invalid("name cannot be empty"));
    }
    ctx.tx.execute(
        "UPDATE documents SET name = ?2, description = ?3 WHERE id = ?1",
        params![d.id, name, input.description.unwrap_or(d.description)],
    )?;
    ctx.touch(Some(&d.process_id), d.item_id.as_deref());
    db::load_document(ctx.tx, &d.id)
}

fn document_delete(ctx: &Ctx, input: DocumentIdInput) -> Result<Value> {
    let d = db::load_document(ctx.tx, &input.document_id)?;
    // A document a result, a reconciliation or a failed attempt cited stays: it is evidence.
    super::storage::refuse_if_evidence(ctx, "document_id", &d.id, &format!("the document '{}'", d.name))?;
    // What a step was closed with stays: the item's variables name it.
    if let (Some(ask), Some(visit_id)) = (&d.ask, &d.visit_id)
        && db::load_visit(ctx.tx, visit_id).is_ok_and(|v| v.status == "closed")
    {
        return Err(AppError::conflict(format!(
            "the document '{}' was handed in as '{ask}' at a step that has been closed since: it is part of the run's record",
            d.name
        )));
    }
    // What a command is checking, or has checked, stays as it was given.
    if let (Some(_), Some(visit_id), Some(item_id)) = (&d.ask, &d.visit_id, &d.item_id)
        && let Ok(visit) = db::load_visit(ctx.tx, visit_id)
        && visit.status != "closed"
    {
        let item = db::load_item(ctx.tx, item_id)?;
        let graph = crate::snapshot::graph_of_item(ctx.tx, &item)?;
        if let Some(node) = graph.node(&visit.node_id)
            && let Some(why) = crate::asks::open_for_hand_in(ctx.tx, node, &visit)?
        {
            return Err(AppError::conflict(why));
        }
    }
    // Its content stays too while anything else refers to it, and goes with storage_collect after.
    ctx.tx.execute("DELETE FROM documents WHERE id = ?1", [&d.id])?;
    ctx.touch(Some(&d.process_id), d.item_id.as_deref());
    Ok(json!({ "deleted": d.id }))
}
