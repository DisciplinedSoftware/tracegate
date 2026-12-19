//! A revision of a project, made from one consistent read of the store: every record the viewer
//! needs (the same read models the desktop shows), the pinned definitions items ran on, and the
//! evidence bytes. Nothing is computed by the service: it shows what is here.

use std::collections::{BTreeMap, BTreeSet};
use std::io::Read;

use rusqlite::{OptionalExtension, params};
use serde_json::{Map, Value, json};
use tracegate_types::publication::{Entry, FORMAT, MANIFEST_VERSION, Manifest, canonical, sha256_hex};

use super::scan;
use crate::db;
use crate::error::Result;
use crate::ops::{Ctx, call_in};

/// One object of a revision before it is stored.
pub struct Object {
    pub section: &'static str,
    pub entry: Entry,
    /// The canonical bytes of a record; `None` for a blob, which is in the blob store already.
    pub bytes: Option<Vec<u8>>,
}

pub struct Built {
    pub manifest: Manifest,
    pub objects: Vec<Object>,
    /// What looks like a credential, not yet reviewed: the revision is blocked while any is left.
    pub findings: Vec<Value>,
    /// Evidence that could not be checked, waiting for a person's decision.
    pub review: Vec<Value>,
    /// Evidence a person chose to withhold: listed by digest, without its bytes.
    pub withheld: Vec<Value>,
}

impl Built {
    pub fn blocked(&self) -> bool {
        !self.findings.is_empty() || !self.review.is_empty()
    }

    /// What changes only when work is done: definitions, history and evidence. Reports and states
    /// are read "as of now" and follow them; the note of the revision is left out too.
    pub fn content(&self) -> BTreeSet<(String, String)> {
        content(self.objects.iter().map(|o| (o.section, &o.entry)))
    }
}

/// Keys whose values are credentials of the runtime itself (a job's token): never published.
fn is_credential_key(key: &str) -> bool {
    key == "token" || key.ends_with("_token") || key == "credential"
}

fn without_credentials(value: Value) -> Value {
    match value {
        Value::Object(map) => Value::Object(
            map.into_iter()
                .filter(|(k, v)| !(is_credential_key(k) && v.is_string()))
                .map(|(k, v)| (k, without_credentials(v)))
                .collect(),
        ),
        Value::Array(items) => Value::Array(items.into_iter().map(without_credentials).collect()),
        other => other,
    }
}

/// Rows of a query as JSON objects, column by column.
fn rows(ctx: &Ctx, sql: &str, args: &[&dyn rusqlite::ToSql]) -> Result<Vec<Value>> {
    let mut stmt = ctx.tx.prepare(sql)?;
    let names: Vec<String> = stmt.column_names().map(|n| n.to_string()).collect();
    let out = stmt
        .query_map(args, |r| {
            let mut obj = Map::new();
            for (i, name) in names.iter().enumerate() {
                let v = match r.get_ref(i)? {
                    rusqlite::types::ValueRef::Null => Value::Null,
                    rusqlite::types::ValueRef::Integer(n) => json!(n),
                    rusqlite::types::ValueRef::Real(f) => json!(f),
                    rusqlite::types::ValueRef::Text(t) => {
                        let text = String::from_utf8_lossy(t).to_string();
                        // Columns that hold JSON are published as JSON.
                        match serde_json::from_str::<Value>(&text) {
                            Ok(v @ (Value::Object(_) | Value::Array(_))) => v,
                            _ => Value::String(text),
                        }
                    }
                    rusqlite::types::ValueRef::Blob(b) => json!(format!("<{} bytes>", b.len())),
                };
                obj.insert(name.clone(), v);
            }
            Ok(Value::Object(obj))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(out)
}

struct Collector<'a> {
    ctx: &'a Ctx<'a>,
    objects: Vec<Object>,
    findings: Vec<Value>,
    reviewed: BTreeMap<String, (String, String)>,
    /// The secrets this machine holds, by hash: found wherever they would be published.
    known: scan::Known,
}

impl Collector<'_> {
    fn record(&mut self, section: &'static str, id: String, name: &str, value: Value) {
        let text = canonical(&without_credentials(value));
        for f in scan::scan_known(&id, &text, &self.known) {
            let subject = format!("finding:{}", f["fingerprint"].as_str().unwrap_or(""));
            if !matches!(self.reviewed.get(&subject), Some((d, _)) if d == "not_secret") {
                self.findings.push(f);
            }
        }
        let bytes = text.into_bytes();
        self.objects.push(Object {
            section,
            entry: Entry {
                id,
                kind: "record".into(),
                sha256: sha256_hex(&bytes),
                size: bytes.len() as u64,
                name: name.to_string(),
            },
            bytes: Some(bytes),
        });
    }

    /// A read model from an operation; one that fails says why, instead of failing the revision.
    fn read_model(&mut self, section: &'static str, id: String, name: &str, op: &str, input: Value) {
        let value = call_in(self.ctx, op, input).unwrap_or_else(|e| json!({ "unavailable": e.to_string() }));
        self.record(section, id, name, value);
    }
}

/// How many audit entries one `process:<id>/audit:<n>` record holds.
pub const AUDIT_CHUNK: usize = 500;

/// The largest file whose bytes are published when the project has not said (10 MiB).
pub const DEFAULT_MAX_FILE_BYTES: u64 = 10 * 1024 * 1024;

/// The whole audit log of a process, oldest first, in records of `AUDIT_CHUNK` entries:
/// `process:<id>/audit:<n>`, listed by `process:<id>/audit`. Entries are only ever added, so every
/// full record keeps its bytes and its digest from one revision to the next, and the service,
/// which takes only the objects it lacks, is sent the last one alone.
fn audit(c: &mut Collector, process: &str, name: &str) -> Result<()> {
    let entries = rows(
        c.ctx,
        "SELECT id, at, op, source, actor, process_id, item_id, detail FROM audit_log WHERE process_id = ?1 ORDER BY id",
        &[&process],
    )?;
    let mut chunks = Vec::new();
    for (n, chunk) in entries.chunks(AUDIT_CHUNK).enumerate() {
        let key = format!("process:{process}/audit:{n}");
        c.record(
            "history",
            key.clone(),
            name,
            json!({ "process_id": process, "chunk": n, "first": n * AUDIT_CHUNK, "entries": chunk }),
        );
        chunks.push(json!({ "id": key, "count": chunk.len() }));
    }
    c.record(
        "history",
        format!("process:{process}/audit"),
        name,
        json!({ "process_id": process, "total": entries.len(), "chunk_size": AUDIT_CHUNK, "chunks": chunks }),
    );
    Ok(())
}

/// How many states one `trace:` record holds.
const TRACE_PAGE: u32 = 500;

/// The states of an item, one record per page of one scope: `trace:<item>:top:<page>` for the top
/// level and `trace:<item>:<visit>:<page>` for what a visit holds. Each page names the next.
fn trace(c: &mut Collector, item: &str, name: &str) -> Result<()> {
    let mut scopes: Vec<Option<String>> = vec![None];
    // Which record holds each state: a link to one state opens its page, not the pages before it.
    let mut pages: BTreeMap<String, String> = BTreeMap::new();
    while let Some(scope) = scopes.pop() {
        let (mut page, mut after) = (0, Value::Null);
        loop {
            let got = call_in(
                c.ctx,
                "item_trace",
                json!({ "item_id": item, "scope_id": scope, "after_seq": after, "limit": TRACE_PAGE }),
            )?;
            let label = scope.as_deref().unwrap_or("top");
            let id = format!("trace:{item}:{label}:{page}");
            for v in got["visits"].as_array().into_iter().flatten() {
                if v["inside"].as_i64().unwrap_or(0) > 0 {
                    scopes.push(v["id"].as_str().map(str::to_string));
                }
                if let Some(visit) = v["id"].as_str() {
                    pages.insert(visit.to_string(), id.clone());
                }
            }
            let next = got["next_after_seq"].clone();
            let next_id = if next.is_null() { Value::Null } else { json!(format!("trace:{item}:{label}:{}", page + 1)) };
            let previous_id = if page == 0 { Value::Null } else { json!(format!("trace:{item}:{label}:{}", page - 1)) };
            c.record(
                "history",
                id,
                name,
                json!({ "item_id": item, "scope_id": scope, "page": page, "visits": got["visits"], "next": next_id, "previous": previous_id }),
            );
            if next.is_null() {
                break;
            }
            (page, after) = (page + 1, next);
        }
    }
    c.record("history", format!("trace:{item}:index"), name, json!({ "item_id": item, "pages": pages }));
    Ok(())
}

/// The revision `revision` of a project, following `parent`. Reads only: storing it is the caller's.
pub fn build(ctx: &Ctx, project_id: &str, publisher_id: &str, revision: u64, parent: Option<u64>, at: &str) -> Result<Built> {
    let reviewed: BTreeMap<String, (String, String)> =
        rows(ctx, "SELECT subject, decision, reason FROM share_reviews WHERE project_id = ?1", &[&project_id])?
            .into_iter()
            .map(|r| {
                (
                    r["subject"].as_str().unwrap_or("").to_string(),
                    (r["decision"].as_str().unwrap_or("").to_string(), r["reason"].as_str().unwrap_or("").to_string()),
                )
            })
            .collect();
    // The publisher credentials of the services this workspace shares with, and the environment's
    // secrets: never published, whatever they look like.
    let services = rows(ctx, "SELECT DISTINCT service_url FROM sharing", &[])?;
    let known = scan::known_with(
        services
            .iter()
            .filter_map(|r| r["service_url"].as_str())
            .filter_map(|url| super::secrets::credential(url).ok().flatten().map(|(v, _)| v)),
    );
    let mut c = Collector { ctx, objects: Vec::new(), findings: Vec::new(), reviewed, known };

    let project = call_in(ctx, "project_get", json!({ "project_id": project_id }))?;
    let project_name = project["name"].as_str().unwrap_or("").to_string();
    c.record("project", "project".into(), &project_name, project);

    let processes = db::list_processes(ctx.tx, Some("process"), Some(project_id))?;
    // What every item of the project holds and waits for, worked out once.
    let mut locks = crate::locks::published(ctx, project_id)?;
    let mut snapshots = BTreeSet::new();
    // The diagrams pinned items ran on, by the digest of the diagram: published once each.
    let mut pinned_graphs: BTreeMap<String, Value> = BTreeMap::new();
    // What the viewer lists first: the processes and their items, without loading each one.
    let mut index = Vec::new();
    for p in &processes {
        let mut items_index = Vec::new();
        c.read_model("definitions", format!("process:{}", p.id), &p.name, "process_get", json!({ "process_id": p.id }));
        c.read_model(
            "definitions",
            format!("process:{}/drawing", p.id),
            &p.name,
            "process_drawing",
            json!({ "process_id": p.id }),
        );
        c.read_model("history", format!("process:{}/documents", p.id), &p.name, "document_list", json!({ "process_id": p.id }));
        c.read_model("history", format!("process:{}/notes", p.id), &p.name, "note_list", json!({ "process_id": p.id }));
        audit(&mut c, &p.id, &p.name)?;
        c.read_model("reports", format!("report:process:{}", p.id), &p.name, "report_process", json!({ "process_id": p.id }));
        for item in db::list_items_archived(ctx.tx, Some(&p.id), None, true)? {
            let (id, name) = (item.id.clone(), item.name.clone());
            items_index.push(json!({ "id": id, "name": name, "status": item.status, "outcome": item.outcome,
                                     "created_at": item.created_at, "updated_at": item.updated_at, "parent_item_id": item.parent_item_id }));
            if let Some(s) = &item.snapshot_id {
                snapshots.insert(s.clone());
            }
            // The item as the desktop shows it; a pinned diagram is published once, by reference.
            let mut state =
                call_in(ctx, "item_get", json!({ "item_id": id })).unwrap_or_else(|e| json!({ "unavailable": e.to_string() }));
            if let Some(graph) = state.get_mut("snapshot").and_then(|s| s.as_object_mut()).and_then(|s| s.remove("graph")) {
                let key = format!("pinned:{}", sha256_hex(canonical(&graph).as_bytes()));
                state["snapshot"]["graph_record"] = json!(key);
                pinned_graphs.entry(key).or_insert(graph);
            }
            c.record("states", format!("item:{id}/state"), &name, state);
            c.read_model("states", format!("item:{id}/gates"), &name, "item_gates", json!({ "item_id": id }));
            c.read_model("states", format!("item:{id}/progress"), &name, "item_progress", json!({ "item_id": id }));
            // The states it went through are read one scope at a time (`trace:` records), not at once.
            let mut history = call_in(ctx, "item_history", json!({ "item_id": id }))
                .unwrap_or_else(|e| json!({ "unavailable": e.to_string() }));
            if let Some(h) = history.as_object_mut() {
                h.remove("visits");
                h.remove("events");
                h.insert("trace".into(), json!(format!("trace:{id}:top:0")));
            }
            c.record("history", format!("item:{id}/history"), &name, history);
            trace(&mut c, &id, &name)?;
            c.read_model("history", format!("item:{id}/jobs"), &name, "job_list", json!({ "item_id": id }));
            c.read_model("history", format!("item:{id}/external"), &name, "external_list", json!({ "item_id": id }));
            c.read_model("history", format!("item:{id}/notes"), &name, "note_list", json!({ "item_id": id }));
            c.read_model("history", format!("item:{id}/documents"), &name, "document_list", json!({ "item_id": id }));
            // Each attempt as it went, with the step it was for; its lease token is the worker's
            // key to report, and is never published.
            let mut attempts = rows(
                ctx,
                "SELECT a.*, j.node_id AS node_id, j.node_name AS node_name FROM job_attempts a JOIN jobs j ON j.id = a.job_id
                  WHERE j.item_id = ?1 ORDER BY a.rowid",
                &[&id],
            )?;
            for a in &mut attempts {
                if let Some(a) = a.as_object_mut() {
                    a.remove("token");
                }
            }
            let evidence = rows(ctx, "SELECT * FROM evidence WHERE item_id = ?1 ORDER BY created_at, id", &[&id])?;
            let receipts = rows(ctx, "SELECT * FROM receipts WHERE item_id = ?1 ORDER BY rowid", &[&id])?;
            // The locks and capacity it holds and waits for, and those it held before (none: no record).
            if let Some(l) = locks.remove(&id) {
                c.record("states", format!("item:{id}/locks"), &name, l);
            }
            // Its steps, attempts and waits on one time line, with the runs it called (those of
            // another project named as such only).
            let timeline = crate::waits::timeline(ctx, &id, true, Some(project_id))?;
            c.record("history", format!("item:{id}/timeline"), &name, timeline);
            c.record(
                "history",
                format!("item:{id}/attempts"),
                &name,
                json!({ "attempts": attempts, "evidence": evidence, "receipts": receipts }),
            );
        }
        index.push(json!({ "id": p.id, "name": p.name, "version": p.version, "items": items_index }));
    }
    // Campaigns of this project only: a report rolling up other projects is never published.
    let campaigns = rows(ctx, "SELECT id, name FROM campaigns WHERE project_id = ?1 ORDER BY name, id", &[&project_id])?;
    c.record(
        "project",
        "index".into(),
        "Index",
        json!({ "processes": index, "campaigns": campaigns.iter().map(|r| json!({ "id": r["id"], "name": r["name"] })).collect::<Vec<_>>() }),
    );
    for (key, graph) in pinned_graphs {
        let drawing = call_in(ctx, "process_drawing", json!({ "graph": graph })).unwrap_or(Value::Null);
        c.record("definitions", key, "Pinned diagram", json!({ "graph": graph, "drawing": drawing }));
    }
    // How each kind of node is drawn, for the viewer's diagrams.
    c.read_model("definitions", "meta:kinds".into(), "Kinds", "meta_kinds", json!({}));
    // The definitions each item was pinned to when it started: the history shows what ran, not
    // what the definition says now.
    for s in &snapshots {
        let snapshot = rows(ctx, "SELECT * FROM snapshots WHERE id = ?1", &[s])?;
        let mut digests = BTreeSet::new();
        if let Some(manifest) = snapshot.first().map(|r| &r["manifest"]) {
            collect_digests(manifest, &mut digests);
        }
        let mut definitions = Vec::new();
        for d in &digests {
            definitions.extend(rows(ctx, "SELECT * FROM snapshot_definitions WHERE digest = ?1", &[d])?);
        }
        c.record("definitions", format!("snapshot:{s}"), s, json!({ "snapshot": snapshot.first(), "definitions": definitions }));
    }
    c.read_model("reports", "report:overview".into(), "Overview", "report_overview", json!({ "project_id": project_id }));
    // The campaign reports, computed as the desktop computes them, open intervals counted to the
    // moment the revision was taken: the same numbers as the desktop's at that moment.
    // Each also without its archived runs (`…/without-archived`): the reader's filter.
    for archived in [true, false] {
        let suffix = if archived { "" } else { "/without-archived" };
        c.read_model(
            "reports",
            format!("report:campaign:all{suffix}"),
            "All runs",
            "report_campaign",
            json!({ "project_id": project_id, "as_of": at, "archived": archived }),
        );
        for r in &campaigns {
            let id = r["id"].as_str().unwrap_or_default();
            let name = r["name"].as_str().unwrap_or_default();
            c.read_model(
                "reports",
                format!("report:campaign:{id}{suffix}"),
                name,
                "report_campaign",
                json!({ "campaign_id": id, "as_of": at, "archived": archived }),
            );
        }
    }
    c.read_model(
        "reports",
        "report:dependencies".into(),
        "Dependencies",
        "report_dependencies",
        json!({ "project_id": project_id }),
    );

    // The evidence and documents whose bytes are here.
    let blobs = rows(
        ctx,
        "SELECT d.sha256 AS sha256, d.size AS size, d.name AS name FROM documents d JOIN processes p ON p.id = d.process_id
          WHERE p.project_id = ?1 AND d.kind = 'file' AND d.sha256 IS NOT NULL
         UNION ALL
         SELECT e.sha256, e.size, e.name FROM evidence e JOIN items i ON i.id = e.item_id JOIN processes p ON p.id = i.process_id
          WHERE p.project_id = ?1 AND e.verified = 'bytes' AND e.sha256 IS NOT NULL",
        &[&project_id],
    )?;
    let mut seen = BTreeSet::new();
    let (mut review, mut withheld, mut too_large) = (Vec::new(), Vec::new(), Vec::new());
    // Bytes are published only up to the project's limit, and only once checked.
    let max_file_bytes: u64 = ctx
        .tx
        .query_row("SELECT max_file_bytes FROM sharing WHERE project_id = ?1", [&project_id], |r| r.get::<_, i64>(0))
        .optional()?
        .map_or(DEFAULT_MAX_FILE_BYTES, |v| v.max(0) as u64);
    for b in blobs {
        let sha = b["sha256"].as_str().unwrap_or("").to_string();
        if !seen.insert(sha.clone()) {
            continue;
        }
        let name = b["name"].as_str().unwrap_or("").to_string();
        let subject = format!("blob:{sha}");
        let decision = c.reviewed.get(&subject).cloned();
        if let Some((d, reason)) = &decision
            && d == "withhold"
        {
            withheld.push(json!({ "sha256": sha, "name": name, "reason": reason }));
            continue;
        }
        let Ok(size) = ctx.app.blobs.size(&sha) else {
            c.findings.push(json!({ "object": subject, "kind": "missing content", "excerpt": name,
                "detail": "its bytes are not in the store; restore them or withhold it" }));
            continue;
        };
        if size > max_file_bytes {
            too_large.push(json!({ "sha256": sha, "name": name, "size": size }));
            continue;
        }
        let id = format!("blob:{sha}");
        let mut checked = false;
        if size <= scan::MAX_SCANNED {
            let read = || {
                let mut bytes = Vec::new();
                ctx.app.blobs.open(&sha).ok()?.read_to_end(&mut bytes).ok()?;
                Some(bytes)
            };
            if let Some(found) = scan::scan_stored(&sha, &c.known, read) {
                checked = true;
                for f in found {
                    let s = format!("finding:{}", f["fingerprint"].as_str().unwrap_or(""));
                    if !matches!(c.reviewed.get(&s), Some((d, _)) if d == "not_secret") {
                        c.findings.push(f);
                    }
                }
            }
        }
        if !checked && !matches!(&decision, Some((d, _)) if d == "publish") {
            review.push(json!({ "sha256": sha, "name": name, "size": size,
                "why": if size > scan::MAX_SCANNED { "too large to check" } else { "its content cannot be read as text" } }));
            continue;
        }
        c.objects.push(Object {
            section: "evidence",
            entry: Entry { id, kind: "blob".into(), sha256: sha, size, name },
            bytes: None,
        });
    }

    // The note of this revision: when it was taken, and what a person withheld.
    let note = json!({
        "project_id": project_id, "revision": revision, "parent_revision": parent, "taken_at": at,
        "runtime_version": env!("CARGO_PKG_VERSION"), "withheld": withheld,
        "max_file_bytes": max_file_bytes, "too_large": too_large,
    });
    c.record("project", "publication".into(), "This revision", note);

    let mut sections: BTreeMap<String, Vec<Entry>> = BTreeMap::new();
    for o in &c.objects {
        sections.entry(o.section.to_string()).or_default().push(o.entry.clone());
    }
    let manifest = Manifest {
        format: FORMAT.into(),
        manifest_version: MANIFEST_VERSION,
        schema_version: tracegate_types::SCHEMA_VERSION,
        publisher_id: publisher_id.to_string(),
        project_id: project_id.to_string(),
        revision,
        parent_revision: parent,
        created_at: at.to_string(),
        sections,
        journal_head: crate::journal::head(ctx.tx, project_id)?
            .map(|h| tracegate_types::publication::JournalHead { n: h.n, hash: h.hash }),
    };
    Ok(Built { manifest, objects: c.objects, findings: c.findings, review, withheld })
}

/// See [`Built::content`].
pub fn content<'a>(entries: impl Iterator<Item = (&'a str, &'a Entry)>) -> BTreeSet<(String, String)> {
    entries
        .filter(|(section, e)| matches!(*section, "definitions" | "history" | "evidence" | "project") && e.id != "publication")
        .map(|(_, e)| (e.id.clone(), e.sha256.clone()))
        .collect()
}

fn collect_digests(value: &Value, out: &mut BTreeSet<String>) {
    match value {
        Value::Object(map) => {
            for (k, v) in map {
                match (k.as_str(), v) {
                    ("digest", Value::String(d)) => {
                        out.insert(d.clone());
                    }
                    _ => collect_digests(v, out),
                }
            }
        }
        Value::Array(items) => items.iter().for_each(|v| collect_digests(v, out)),
        _ => {}
    }
}

/// Keeps the records of a revision in the blob store and lists its objects, so that they stay
/// until the service has them.
pub fn store(ctx: &Ctx, seq: i64, built: &Built) -> Result<()> {
    for o in &built.objects {
        if let Some(bytes) = &o.bytes
            && !ctx.app.blobs.exists(&o.entry.sha256)
        {
            let blob = crate::blobstore::put_bytes(ctx.app.blobs.as_ref(), bytes).map_err(crate::ops::storage::blob_error)?;
            if blob.new {
                ctx.blob_created(ctx.app.blobs.path(&blob.sha256));
            }
        }
        crate::ops::storage::link_blob(ctx, &o.entry.sha256, o.entry.size)?;
        ctx.tx.execute(
            "INSERT OR IGNORE INTO publication_objects (publication_seq, sha256, size, kind) VALUES (?1, ?2, ?3, ?4)",
            params![seq, o.entry.sha256, o.entry.size as i64, o.entry.kind],
        )?;
    }
    Ok(())
}
