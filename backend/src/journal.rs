//! The journal: every change of the state of the workspace, in order, never changed nor removed,
//! each entry bound to the one before it by a hash. A proof of what was done.
//!
//! What is recorded. Each operation (the audit log is a view of these entries), and each row
//! written, changed or deleted in the tables that hold the state of work: items and the states they
//! went through, runs and their attempts, outside requests, evidence and receipts, locks held,
//! decisions, notes and documents, definitions and their versions. A database trigger notes which
//! row changed; before its transaction commits, `drain` writes one entry per row with the row as it
//! now is (as it was, for a deletion). So whatever part of Tracegate makes the change, it is
//! recorded, and in the same transaction. Worker lease keys (`token` columns) are left out; a long
//! text (a diagram) is kept by its SHA-256 and length.
//!
//! How it is bound. Entries form one chain per project (and one for the workspace's own things,
//! project `""`). Entry `n` of a chain has a body: canonical JSON text (sorted keys, no spaces),
//! kept as it was written and never re-serialised, which names the entry's project, process and
//! item. Then
//!
//! ```text
//! body_hash = sha256(body)                          (hex)
//! tag       = sha256(item id), or "" for an entry about no item
//! hash      = sha256(prev ‖ tag ‖ body_hash)        (hex, of the ASCII text)
//! prev      = hash of entry n-1 (64 zeros for entry 0)
//! ```
//!
//! So a run's proof bundle can carry the bodies about that run and only the tags and hashes of the
//! others, and still be checked end to end against a head (`n`, `hash`) kept elsewhere: each
//! publication sends its project's head to the publication service, which keeps every head it
//! receives. The tag shows which entries are about the run: one left without its content is seen.
//!
//! What `verify` finds. In a database or a bundle: an entry changed, removed, moved or added (the
//! chain or the numbering breaks there). In a database, also a row of the state tables changed or
//! deleted behind the journal's back. In a bundle, also an entry about the run without its content,
//! and evidence, receipts or definitions listed otherwise than its journal recorded them. What the
//! chain alone cannot show: a removed tail, or a journal rewritten and hashed again from some point
//! on. Those need a head kept elsewhere: given the heads the service received, `verify` says where
//! the journal no longer matches them.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::Path;

use rusqlite::{Connection, OpenFlags, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

use crate::db::now;
use crate::error::Result;

/// The tables whose rows are journaled, with the columns whose changes alone are not worth an entry
/// (they are left out of the entry too: a heartbeat moving a lease is not a state change).
pub const TABLES: &[(&str, &[&str])] = &[
    ("projects", &["updated_at"]),
    ("campaigns", &["updated_at"]),
    ("processes", &["updated_at"]),
    ("items", &["updated_at"]),
    ("visits", &[]),
    ("notes", &["updated_at"]),
    ("documents", &[]),
    ("jobs", &["lease_until"]),
    ("job_attempts", &[]),
    ("job_recoveries", &[]),
    ("external_requests", &["lease_until", "updated_at"]),
    ("external_recoveries", &[]),
    ("evidence", &[]),
    ("receipts", &[]),
    ("holds", &[]),
    ("decisions", &[]),
    ("messages", &[]),
    ("snapshots", &[]),
    ("input_versions", &[]),
    ("progress_marks", &[]),
    ("capacity_pools", &["updated_at"]),
    ("waits", &[]),
    ("pauses", &[]),
    ("bypass_rules", &[]),
    ("bypasses", &[]),
    ("people", &[]),
    // A key's counter and last use move with every touch: not state changes of their own.
    ("person_keys", &["sign_count", "last_used_at"]),
    ("step_ups", &[]),
    ("person_key_policy", &[]),
    ("person_recovery", &[]),
];

/// Columns never written to the journal: the keys workers and outside requests report with.
const HIDDEN: &[&str] = &["token", "credential"];

/// A text longer than this is kept by its digest and length.
const LONG: usize = 4096;

/// The `prev` of the first entry of a chain.
pub const GENESIS: &str = "0000000000000000000000000000000000000000000000000000000000000000";

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS journal (
    seq        INTEGER PRIMARY KEY AUTOINCREMENT,
    -- The chain: one per project; '' for the workspace's own things (templates, settings).
    project_id TEXT NOT NULL DEFAULT '',
    n          INTEGER NOT NULL,
    -- Copies of what the body says, to find entries by; `verify` checks they agree with it.
    at         TEXT NOT NULL,
    kind       TEXT NOT NULL,
    subject    TEXT NOT NULL DEFAULT '',
    process_id TEXT,
    item_id    TEXT,
    op         TEXT NOT NULL DEFAULT '',
    source     TEXT NOT NULL DEFAULT '',
    actor      TEXT NOT NULL DEFAULT '',
    detail     TEXT NOT NULL DEFAULT '{}',
    body       TEXT NOT NULL,
    body_hash  TEXT NOT NULL,
    prev       TEXT NOT NULL,
    hash       TEXT NOT NULL,
    UNIQUE (project_id, n)
);
CREATE INDEX IF NOT EXISTS journal_item ON journal(item_id, seq);
CREATE INDEX IF NOT EXISTS journal_subject ON journal(subject, seq);
CREATE INDEX IF NOT EXISTS journal_process ON journal(process_id, kind, seq);
CREATE TRIGGER IF NOT EXISTS journal_fixed BEFORE UPDATE ON journal
BEGIN SELECT RAISE(ABORT, 'the journal is never changed'); END;
CREATE TRIGGER IF NOT EXISTS journal_kept BEFORE DELETE ON journal
BEGIN SELECT RAISE(ABORT, 'the journal is never deleted'); END;
-- The long texts the journal keeps by their digest, in full: what a report as of an earlier moment
-- is rebuilt from (`asof`). Kept from `journal.texts_started` on; never changed.
CREATE TABLE IF NOT EXISTS journal_texts (
    sha256 TEXT PRIMARY KEY,
    text   TEXT NOT NULL
);
CREATE TRIGGER IF NOT EXISTS journal_texts_fixed BEFORE UPDATE ON journal_texts
BEGIN SELECT RAISE(ABORT, 'the journal is never changed'); END;
CREATE TRIGGER IF NOT EXISTS journal_texts_kept BEFORE DELETE ON journal_texts
BEGIN SELECT RAISE(ABORT, 'the journal is never deleted'); END;
-- Rows changed in the transaction under way, noted by the triggers below, written to the journal
-- (and removed from here) before it commits.
CREATE TABLE IF NOT EXISTS journal_pending (
    id     INTEGER PRIMARY KEY,
    tbl    TEXT NOT NULL,
    rid    INTEGER NOT NULL,
    action TEXT NOT NULL,
    row    TEXT NOT NULL
);
";

/// The columns of `table` the journal keeps.
fn kept_columns(conn: &Connection, table: &str, ignored: &[&str]) -> Result<Vec<String>> {
    Ok(columns(conn, table)?.into_iter().filter(|c| !HIDDEN.contains(&c.as_str()) && !ignored.contains(&c.as_str())).collect())
}

/// The SQL giving a row as a JSON object of `columns`, read on `side` (`NEW.`, `OLD.` or nothing).
/// A text is taken as text: one written by a JSON function would otherwise be nested as JSON, and
/// differ from the same text read back later.
fn row_json(columns: &[String], side: &str) -> String {
    let parts: Vec<String> = columns
        .iter()
        .map(|c| format!("'{c}', CASE typeof({side}\"{c}\") WHEN 'text' THEN {side}\"{c}\" || '' ELSE {side}\"{c}\" END"))
        .collect();
    format!("json_object({})", parts.join(", "))
}

/// Creates the journal, turns a store's audit log table into the view of its operations (its
/// entries become the first of the journal, with the same ids), and (re)makes the triggers, for
/// the columns the tables have now. All of it or nothing.
pub fn install(conn: &Connection) -> Result<()> {
    let tx = conn.unchecked_transaction()?;
    tx.execute_batch(SCHEMA)?;
    let audit_is_table: bool =
        tx.query_row("SELECT COUNT(*) > 0 FROM sqlite_master WHERE type = 'table' AND name = 'audit_log'", [], |r| r.get(0))?;
    if audit_is_table {
        migrate_audit(&tx)?;
    }
    tx.execute_batch(
        "CREATE VIEW IF NOT EXISTS audit_log AS
           SELECT seq AS id, at, op, source, actor, process_id, item_id, detail FROM journal WHERE kind = 'op';",
    )?;
    let started: bool = tx.query_row("SELECT COUNT(*) > 0 FROM journal WHERE kind = 'journal.started'", [], |r| r.get(0))?;
    for (table, ignored) in TABLES {
        let kept = kept_columns(&tx, table, ignored)?;
        if kept.is_empty() {
            continue;
        }
        let watched: Vec<String> = kept.iter().map(|c| format!("OLD.\"{c}\" IS NOT NEW.\"{c}\"")).collect();
        tx.execute_batch(&format!(
            "DROP TRIGGER IF EXISTS journal_{table}_ins; DROP TRIGGER IF EXISTS journal_{table}_upd; DROP TRIGGER IF EXISTS journal_{table}_del;
             CREATE TRIGGER journal_{table}_ins AFTER INSERT ON {table}
             BEGIN INSERT INTO journal_pending (tbl, rid, action, row) VALUES ('{table}', NEW.rowid, 'insert', {new}); END;
             CREATE TRIGGER journal_{table}_upd AFTER UPDATE ON {table} WHEN {changed}
             BEGIN INSERT INTO journal_pending (tbl, rid, action, row) VALUES ('{table}', NEW.rowid, 'update', {new}); END;
             CREATE TRIGGER journal_{table}_del AFTER DELETE ON {table}
             BEGIN INSERT INTO journal_pending (tbl, rid, action, row) VALUES ('{table}', OLD.rowid, 'delete', {old}); END;",
            new = row_json(&kept, "NEW."),
            old = row_json(&kept, "OLD."),
            changed = watched.join(" OR "),
        ))?;
        // A store that had rows before it had a journal: each is recorded once, as it is, so that
        // every row has an entry to be checked against.
        if !started {
            tx.execute(
                &format!(
                    "INSERT INTO journal_pending (tbl, rid, action, row) SELECT '{table}', rowid, 'existing', {} FROM {table}",
                    row_json(&kept, "")
                ),
                [],
            )?;
        }
    }
    if !started {
        let at = now();
        append(&tx, Entry::of("", "journal.started", &at))?;
    }
    drain(&tx)?;
    // From here on every long text is kept in full too. A journal begun before that keeps them from
    // now: the ones the rows hold now are kept, so that every moment from here on can be rebuilt.
    let texts: bool = tx.query_row("SELECT COUNT(*) > 0 FROM journal WHERE kind = 'journal.texts_started'", [], |r| r.get(0))?;
    if !texts {
        for (table, ignored) in TABLES {
            for column in kept_columns(&tx, table, ignored)? {
                let long: Vec<String> = {
                    let mut stmt = tx.prepare(&format!(
                        "SELECT \"{column}\" FROM {table} WHERE typeof(\"{column}\") = 'text' AND length(CAST(\"{column}\" AS BLOB)) > {LONG}"
                    ))?;
                    stmt.query_map([], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?
                };
                for text in long {
                    keep_texts(&tx, &json!({ "text": text }))?;
                }
            }
        }
        append(&tx, Entry::of("", "journal.texts_started", &now()))?;
    }
    tx.commit()?;
    Ok(())
}

/// Keeps in full each long text of a row the journal keeps by its digest.
fn keep_texts(conn: &Connection, row: &Value) -> Result<()> {
    for v in row.as_object().into_iter().flat_map(|m| m.values()) {
        if let Value::String(s) = v
            && s.len() > LONG
        {
            conn.execute(
                "INSERT OR IGNORE INTO journal_texts (sha256, text) VALUES (?1, ?2)",
                params![sha256_hex(s.as_bytes()), s],
            )?;
        }
    }
    Ok(())
}

/// The full text of a long text the journal keeps by its digest, when it was kept. A kept text
/// that is not the one its digest names is refused.
pub fn kept_text(conn: &Connection, sha256: &str) -> Result<Option<String>> {
    let text: Option<String> =
        conn.query_row("SELECT text FROM journal_texts WHERE sha256 = ?1", [sha256], |r| r.get(0)).optional()?;
    match text {
        Some(t) if sha256_hex(t.as_bytes()) != sha256 => {
            Err(crate::error::AppError::Internal(format!("the long text kept as {sha256} is not that text: it was changed")))
        }
        other => Ok(other),
    }
}

fn columns(conn: &Connection, table: &str) -> Result<Vec<String>> {
    let mut stmt = conn.prepare("SELECT name FROM pragma_table_info(?1) ORDER BY cid")?;
    let names = stmt.query_map([table], |r| r.get::<_, String>(0))?.collect::<rusqlite::Result<_>>()?;
    Ok(names)
}

/// The audit log of a store made before the journal: its entries, in order, with the same ids.
fn migrate_audit(conn: &Connection) -> Result<()> {
    conn.execute_batch("ALTER TABLE audit_log RENAME TO audit_log_before_journal;")?;
    type AuditRow = (i64, String, String, String, String, Option<String>, Option<String>, String);
    let rows: Vec<AuditRow> = {
        let mut stmt = conn
            .prepare("SELECT id, at, op, source, actor, process_id, item_id, detail FROM audit_log_before_journal ORDER BY id")?;
        stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?, r.get(7)?)))?
            .collect::<rusqlite::Result<_>>()?
    };
    for (id, at, op, source, actor, process, item, detail) in rows {
        let mut e = op_entry(conn, &at, &op, &source, &actor, process.as_deref(), item.as_deref(), &detail)?;
        e.seq = Some(id);
        append(conn, e)?;
    }
    conn.execute_batch("DROP TABLE audit_log_before_journal;")?;
    Ok(())
}

/// One entry to write. Its body is `fields` with its kind, time, project, process and item.
struct Entry {
    seq: Option<i64>,
    project_id: String,
    at: String,
    kind: String,
    subject: String,
    process_id: Option<String>,
    item_id: Option<String>,
    op: String,
    source: String,
    actor: String,
    detail: String,
    fields: Map<String, Value>,
}

impl Entry {
    fn of(project: &str, kind: &str, at: &str) -> Entry {
        Entry {
            seq: None,
            project_id: project.into(),
            at: at.into(),
            kind: kind.into(),
            subject: String::new(),
            process_id: None,
            item_id: None,
            op: String::new(),
            source: String::new(),
            actor: String::new(),
            detail: "{}".into(),
            fields: Map::new(),
        }
    }

    fn body(&self) -> Value {
        let mut body = self.fields.clone();
        body.insert("kind".into(), json!(self.kind));
        body.insert("at".into(), json!(self.at));
        body.insert("project_id".into(), json!(self.project_id));
        body.insert("process_id".into(), json!(self.process_id));
        body.insert("item_id".into(), json!(self.item_id));
        if !self.subject.is_empty() {
            body.insert("subject".into(), json!(self.subject));
        }
        Value::Object(body)
    }
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes).iter().map(|b| format!("{b:02x}")).collect()
}

/// What binds an entry to the item it is about: the SHA-256 of the item's id, or nothing.
pub fn tag(item: Option<&str>) -> String {
    item.filter(|i| !i.is_empty()).map(|i| sha256_hex(i.as_bytes())).unwrap_or_default()
}

/// The hash binding an entry to the one before it and to the item it is about.
pub fn chain_hash(prev: &str, tag: &str, body_hash: &str) -> String {
    sha256_hex(format!("{prev}{tag}{body_hash}").as_bytes())
}

/// Writes one entry at the end of its project's chain. Returns its `seq`.
fn append(conn: &Connection, e: Entry) -> Result<i64> {
    let body = tracegate_types::publication::canonical(&e.body());
    let body_hash = sha256_hex(body.as_bytes());
    let last: Option<(i64, String)> = conn
        .query_row("SELECT n, hash FROM journal WHERE project_id = ?1 ORDER BY n DESC LIMIT 1", [&e.project_id], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })
        .optional()?;
    let (n, prev) = match last {
        Some((n, hash)) => (n + 1, hash),
        None => (0, GENESIS.to_string()),
    };
    let hash = chain_hash(&prev, &tag(e.item_id.as_deref()), &body_hash);
    conn.execute(
        "INSERT INTO journal (seq, project_id, n, at, kind, subject, process_id, item_id, op, source, actor, detail, body, body_hash, prev, hash)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16)",
        params![
            e.seq,
            e.project_id,
            n,
            e.at,
            e.kind,
            e.subject,
            e.process_id,
            e.item_id,
            e.op,
            e.source,
            e.actor,
            e.detail,
            body,
            body_hash,
            prev,
            hash
        ],
    )?;
    Ok(conn.last_insert_rowid())
}

/// What the journal last recorded of `column` for entries matching `filter` (a row since deleted).
fn remembered(conn: &Connection, column: &str, filter: &str, value: &str) -> Result<Option<String>> {
    Ok(conn
        .query_row(
            &format!("SELECT {column} FROM journal WHERE {filter} = ?1 AND {column} IS NOT NULL ORDER BY seq DESC LIMIT 1"),
            [value],
            |r| r.get(0),
        )
        .optional()?)
}

/// The project a process belongs to ('' for a template or one no longer there).
fn project_of_process(conn: &Connection, process: &str) -> Result<String> {
    let found: Option<Option<String>> =
        conn.query_row("SELECT project_id FROM processes WHERE id = ?1", [process], |r| r.get(0)).optional()?;
    Ok(match found {
        Some(p) => p.unwrap_or_default(),
        // Gone (deleted in this transaction): the journal remembers where it was.
        None => remembered(conn, "project_id", "process_id", process)?.unwrap_or_default(),
    })
}

/// The process of an item, from the store or, for one deleted, from the journal.
fn process_of_item(conn: &Connection, item: &str) -> Result<Option<String>> {
    if let Some(p) = conn.query_row("SELECT process_id FROM items WHERE id = ?1", [item], |r| r.get(0)).optional()? {
        return Ok(Some(p));
    }
    remembered(conn, "process_id", "item_id", item)
}

/// The item a row of `table` named `id` belongs to, through `sql`, or as the journal remembers it.
fn item_through(conn: &Connection, sql: &str, table: &str, id: &str) -> Result<Option<String>> {
    if let Some(i) = conn.query_row(sql, [id], |r| r.get::<_, Option<String>>(0)).optional()?.flatten() {
        return Ok(Some(i));
    }
    remembered(conn, "item_id", "subject", &format!("{table}:{id}"))
}

/// Whose a row is: its project, process and item.
fn owner(conn: &Connection, table: &str, row: &Map<String, Value>) -> Result<(String, Option<String>, Option<String>)> {
    let text = |k: &str| row.get(k).and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_string);
    let item = match (table, text("job_id"), text("request_id"), text("id")) {
        ("items", ..) => text("id"),
        ("job_attempts" | "job_recoveries", Some(job), ..) => {
            item_through(conn, "SELECT item_id FROM jobs WHERE id = ?1", "jobs", &job)?
        }
        ("external_recoveries", _, Some(request), _) => {
            item_through(conn, "SELECT item_id FROM external_requests WHERE id = ?1", "external_requests", &request)?
        }
        // The definitions an item is pinned to are its own (each item has its snapshot).
        ("snapshots", _, _, Some(id)) => item_through(conn, "SELECT id FROM items WHERE snapshot_id = ?1", "snapshots", &id)?,
        _ => text("item_id"),
    };
    let process = match table {
        "processes" => text("id"),
        "items" => text("process_id"),
        _ => match text("process_id") {
            Some(p) => Some(p),
            None => match &item {
                Some(i) => process_of_item(conn, i)?,
                None => None,
            },
        },
    };
    let project = match table {
        "projects" => text("id").unwrap_or_default(),
        "processes" | "campaigns" => text("project_id").unwrap_or_default(),
        _ => match (text("project_id"), &process) {
            (Some(p), _) => p,
            (None, Some(p)) => project_of_process(conn, p)?,
            (None, None) => String::new(),
        },
    };
    Ok((project, process, item))
}

/// A row as the journal keeps it: long texts by their digest.
fn kept_row(row: Value) -> Value {
    match row {
        Value::Object(map) => Value::Object(
            map.into_iter()
                .map(|(k, v)| match v {
                    Value::String(s) if s.len() > LONG => (k, json!({ "sha256": sha256_hex(s.as_bytes()), "length": s.len() })),
                    other => (k, other),
                })
                .collect(),
        ),
        other => other,
    }
}

/// The key that names a row in its table.
pub(crate) fn key_of(table: &str, row: &Map<String, Value>) -> String {
    let text = |k: &str| match row.get(k) {
        Some(Value::String(s)) => s.clone(),
        Some(other) => other.to_string(),
        None => String::new(),
    };
    match table {
        "job_attempts" => text("attempt_id"),
        "capacity_pools" => text("name"),
        "input_versions" => format!("{}/{}/{}", text("item_id"), text("name"), text("version")),
        _ => text("id"),
    }
}

/// Writes an entry for each row changed in the transaction under way. Call before it commits.
/// Returns how many entries it wrote.
pub fn drain(conn: &Connection) -> Result<usize> {
    let pending: Vec<(String, String, String)> = {
        let mut stmt = conn.prepare("SELECT tbl, action, row FROM journal_pending ORDER BY id")?;
        stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?.collect::<rusqlite::Result<_>>()?
    };
    if pending.is_empty() {
        return Ok(0);
    }
    // One entry per row, by its key (a deleted row's place may be taken by a new one in the same
    // transaction), in the order rows were first touched: the row as it ended up.
    let mut order: Vec<(String, String)> = Vec::new();
    let mut last: HashMap<(String, String), (BTreeSet<String>, String, Value)> = HashMap::new();
    for (tbl, action, row) in pending {
        let row: Value = serde_json::from_str(&row).unwrap_or(Value::Null);
        keep_texts(conn, &row)?;
        let row = kept_row(row);
        let key = (tbl.clone(), key_of(&tbl, row.as_object().unwrap_or(&Map::new())));
        let e = last.entry(key.clone()).or_insert_with(|| {
            order.push(key.clone());
            (BTreeSet::new(), String::new(), Value::Null)
        });
        e.0.insert(action.clone());
        e.1 = action;
        e.2 = row;
    }
    let at = now();
    let mut written = 0;
    for key in order {
        let (actions, final_action, row) = last.remove(&key).expect("noted");
        let action = match final_action.as_str() {
            "delete" => "delete",
            "existing" => "existing",
            _ if actions.contains("delete") => "update",
            _ if actions.contains("insert") => "insert",
            _ => "update",
        };
        let map = row.as_object().cloned().unwrap_or_default();
        let (project, process, item) = owner(conn, &key.0, &map)?;
        let kind = format!("{}.{action}", key.0);
        let mut e = Entry::of(&project, &kind, &at);
        e.subject = format!("{}:{}", key.0, key.1);
        e.process_id = process;
        e.item_id = item;
        e.fields.insert("row".into(), row);
        append(conn, e)?;
        written += 1;
    }
    conn.execute("DELETE FROM journal_pending", [])?;
    Ok(written)
}

#[allow(clippy::too_many_arguments)]
fn op_entry(
    conn: &Connection,
    at: &str,
    op: &str,
    source: &str,
    actor: &str,
    process: Option<&str>,
    item: Option<&str>,
    detail: &str,
) -> Result<Entry> {
    let process = match (process, item) {
        (Some(p), _) => Some(p.to_string()),
        (None, Some(i)) => process_of_item(conn, i)?,
        (None, None) => None,
    };
    let detail_value: Value = serde_json::from_str(detail).unwrap_or(Value::String(detail.to_string()));
    // An operation on a project's own things (its settings, campaigns, sharing) is in its chain.
    let named_project = detail_value.get("project_id").and_then(Value::as_str).filter(|p| !p.is_empty()).map(str::to_string);
    let project = match (&process, named_project) {
        (Some(p), _) => project_of_process(conn, p)?,
        (None, Some(p)) => p,
        (None, None) => String::new(),
    };
    let mut e = Entry::of(&project, "op", at);
    e.process_id = process;
    e.item_id = item.map(str::to_string);
    e.op = op.into();
    e.source = source.into();
    e.actor = actor.into();
    e.detail = detail.into();
    e.fields.insert("op".into(), json!(op));
    e.fields.insert("source".into(), json!(source));
    e.fields.insert("actor".into(), json!(actor));
    e.fields.insert("detail".into(), detail_value);
    Ok(e)
}

/// Records an operation (what the audit log shows), after the entries of the rows it changed.
#[allow(clippy::too_many_arguments)]
pub fn record_op(
    conn: &Connection,
    op: &str,
    source: &str,
    actor: &str,
    process: Option<&str>,
    item: Option<&str>,
    detail: &str,
) -> Result<()> {
    drain(conn)?;
    let e = op_entry(conn, &now(), op, source, actor, process, item, detail)?;
    append(conn, e)?;
    Ok(())
}

/// The last entry of a project's chain.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Head {
    #[serde(default)]
    pub project_id: String,
    pub n: u64,
    pub hash: String,
    /// The revision that carried it, when it came from the publication service.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revision: Option<u64>,
}

pub fn head(conn: &Connection, project: &str) -> Result<Option<Head>> {
    Ok(conn
        .query_row("SELECT n, hash FROM journal WHERE project_id = ?1 ORDER BY n DESC LIMIT 1", [project], |r| {
            Ok(Head { project_id: project.to_string(), n: r.get::<_, i64>(0)? as u64, hash: r.get(1)?, revision: None })
        })
        .optional()?)
}

// ---------------------------------------------------------------------------------------------
// Proof bundles.

/// Why an entry's content is not in a bundle though it is about the run.
pub const WITHHELD: &str = "it holds what looks like a credential";

/// The proof of one run: its project's chain, with the bodies of the entries about the run (and
/// the runs it called) and only the tags and hashes of the others; its evidence and receipts; what
/// it ran on. Checked by `verify_bundle` without the workspace. A body in which the credential
/// checks find something is left out too, and marked as withheld.
pub fn bundle(conn: &Connection, item_id: &str) -> Result<Value> {
    let (name, process): (String, String) =
        conn.query_row("SELECT name, process_id FROM items WHERE id = ?1", [item_id], |r| Ok((r.get(0)?, r.get(1)?)))?;
    let project = project_of_process(conn, &process)?;
    // The run and every run it called, at any depth.
    let mut items: BTreeSet<String> = BTreeSet::from([item_id.to_string()]);
    loop {
        let mut more = Vec::new();
        {
            let mut stmt = conn.prepare("SELECT id FROM items WHERE parent_item_id = ?1")?;
            for i in &items {
                for child in stmt.query_map([i], |r| r.get::<_, String>(0))? {
                    let child = child?;
                    if !items.contains(&child) {
                        more.push(child);
                    }
                }
            }
        }
        if more.is_empty() {
            break;
        }
        items.extend(more);
    }
    let list: Vec<String> = items.iter().cloned().collect();
    let placeholders = (1..=list.len()).map(|i| format!("?{i}")).collect::<Vec<_>>().join(", ");
    let processes: BTreeSet<String> = {
        let mut stmt =
            conn.prepare(&format!("SELECT DISTINCT 'processes:' || process_id FROM items WHERE id IN ({placeholders})"))?;
        stmt.query_map(rusqlite::params_from_iter(list.iter()), |r| r.get::<_, String>(0))?.collect::<rusqlite::Result<_>>()?
    };
    let known = crate::publish::scan::known_with(Vec::<String>::new());
    let mut chain = Vec::new();
    let mut withheld = 0;
    {
        let mut stmt =
            conn.prepare("SELECT n, seq, item_id, subject, body, body_hash, hash FROM journal WHERE project_id = ?1 ORDER BY n")?;
        let rows = stmt.query_map([&project], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, Option<String>>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, String>(4)?,
                r.get::<_, String>(5)?,
                r.get::<_, String>(6)?,
            ))
        })?;
        for row in rows {
            let (n, seq, item, subject, body, body_hash, hash) = row?;
            let about = item.as_ref().is_some_and(|i| items.contains(i)) || processes.contains(&subject);
            let mut e = json!({ "n": n, "seq": seq, "tag": tag(item.as_deref()), "body_hash": body_hash, "hash": hash });
            if about {
                if crate::publish::scan::scan_known("journal", &body, &known).is_empty() {
                    e["body"] = json!(body);
                } else {
                    e["withheld"] = json!(WITHHELD);
                    withheld += 1;
                }
            }
            chain.push(e);
        }
    }
    let rows = |sql: &str| -> Result<Vec<Value>> {
        let mut stmt = conn.prepare(&sql.replace("{items}", &placeholders))?;
        let out = stmt
            .query_map(rusqlite::params_from_iter(list.iter()), |r| {
                let mut m = Map::new();
                for (i, c) in r.as_ref().column_names().enumerate() {
                    let v: rusqlite::types::Value = r.get(i)?;
                    m.insert(
                        c.to_string(),
                        match v {
                            rusqlite::types::Value::Null => Value::Null,
                            rusqlite::types::Value::Integer(i) => json!(i),
                            rusqlite::types::Value::Real(f) => json!(f),
                            rusqlite::types::Value::Text(t) => json!(t),
                            rusqlite::types::Value::Blob(_) => Value::Null,
                        },
                    );
                }
                Ok(Value::Object(m))
            })?
            .collect::<rusqlite::Result<_>>()?;
        Ok(out)
    };
    let evidence = rows(
        "SELECT id, item_id, role, verified, sha256, size, name, attempt_id FROM evidence WHERE item_id IN ({items}) ORDER BY created_at, id",
    )?;
    let receipts = rows(
        "SELECT id, item_id, node_id, outcome, accepted, status, fingerprint, created_at FROM receipts WHERE item_id IN ({items}) ORDER BY rowid",
    )?;
    // Each step a person let the run past without its proof, and who asked, confirmed and decided.
    let mut bypasses = rows(
        "SELECT id, item_id, node_id, kind, approval, state, reason, requested_by, confirmed_by, decided_by, decided_at,
                confirmed_touch, decided_touch, key_policy
           FROM bypasses WHERE item_id IN ({items}) ORDER BY requested_at, id",
    )?;
    // A reason that looks like a credential is not repeated here: its journal entries are given by
    // hash only, for the same reason.
    for b in &mut bypasses {
        if !crate::publish::scan::scan_known("bypass", b["reason"].as_str().unwrap_or(""), &known).is_empty() {
            b["reason"] = Value::Null;
            b["reason_withheld"] = json!(WITHHELD);
        }
    }
    // The touches of people's keys about these runs, as signed; and how each key that signed came
    // in, back to a key that came in without a touch (`keys::registrations`).
    let touches = rows(&format!("SELECT {TOUCH_COLUMNS} FROM step_ups WHERE item_id IN ({{items}}) ORDER BY at, id"))?;
    let (keys, endorsements) = registrations(conn, &touches)?;
    let definitions = rows(
        "SELECT i.id AS item_id, i.snapshot_id, s.digest, p.id AS process_id, p.version FROM items i
           LEFT JOIN snapshots s ON s.id = i.snapshot_id LEFT JOIN processes p ON p.id = i.process_id WHERE i.id IN ({items})",
    )?;
    let head = head(conn, &project)?;
    Ok(json!({
        "format": "tracegate-proof", "version": 1, "exported_at": now(),
        "project_id": project, "item": { "id": item_id, "name": name, "process_id": process }, "items": list,
        "definitions": definitions, "evidence": evidence, "receipts": receipts, "bypasses": bypasses,
        "touches": touches, "keys": keys, "endorsements": endorsements, "withheld": withheld,
        "head": head, "chain": chain,
    }))
}

/// What a proof gives of each touch: all that `verify` needs to check its signature.
const TOUCH_COLUMNS: &str = "id, op, statement, key_id, person_id, person_name, credential_id, fingerprint, alg, public_key,
     authenticator_data, client_data, signature, origin, user_verified, item_id, at";

/// The keys that signed `touches`, and the touches each was let in with, back to keys that came in
/// without one (a first key, or one added with a recovery code). They are the workspace's, not a
/// project's: their journal is not in the bundle, so `verify` checks them by their signatures.
fn registrations(conn: &Connection, touches: &[Value]) -> Result<(Vec<Value>, Vec<Value>)> {
    let row = |sql: &str, id: &str| -> Result<Option<Value>> {
        let mut stmt = conn.prepare(sql)?;
        let names: Vec<String> = stmt.column_names().map(str::to_string).collect();
        Ok(stmt
            .query_row([id], |r| {
                let mut m = Map::new();
                for (i, c) in names.iter().enumerate() {
                    let v: rusqlite::types::Value = r.get(i)?;
                    m.insert(
                        c.clone(),
                        match v {
                            rusqlite::types::Value::Integer(i) => json!(i),
                            rusqlite::types::Value::Text(t) => json!(t),
                            _ => Value::Null,
                        },
                    );
                }
                Ok(Value::Object(m))
            })
            .optional()?)
    };
    let key_sql = "SELECT id, person_id, person_name, fingerprint, alg, public_key, endorsed_by, recovered_with, created_at,
                          removed_at, removed_by FROM person_keys WHERE id = ?1";
    let touch_sql = format!("SELECT {TOUCH_COLUMNS} FROM step_ups WHERE id = ?1");
    let mut keys: BTreeMap<String, Value> = BTreeMap::new();
    let mut endorsements: BTreeMap<String, Value> = BTreeMap::new();
    let mut next: Vec<String> = touches.iter().filter_map(|t| t["key_id"].as_str()).map(str::to_string).collect();
    while let Some(id) = next.pop() {
        if keys.contains_key(&id) {
            continue;
        }
        let Some(key) = row(key_sql, &id)? else { continue };
        if let Some(by) = key["endorsed_by"].as_str().filter(|b| !endorsements.contains_key(*b))
            && let Some(touch) = row(&touch_sql, by)?
        {
            if let Some(k) = touch["key_id"].as_str() {
                next.push(k.to_string());
            }
            endorsements.insert(by.to_string(), touch);
        }
        keys.insert(id, key);
    }
    Ok((keys.into_values().collect(), endorsements.into_values().collect()))
}

// ---------------------------------------------------------------------------------------------
// Verification.

/// What `verify` found.
#[derive(Debug, Default, Serialize)]
pub struct Report {
    /// How many entries were checked, by chain.
    pub chains: BTreeMap<String, u64>,
    /// How many rows of the state tables were checked against the journal.
    pub rows: u64,
    /// Every place where something does not hold, in order.
    pub problems: Vec<String>,
    /// What holds but is worth saying (entries withheld from a bundle).
    pub notes: Vec<String>,
}

impl Report {
    pub fn ok(&self) -> bool {
        self.problems.is_empty()
    }
}

fn chain_name(project: &str) -> String {
    if project.is_empty() { "the workspace's chain".into() } else { format!("project {project}") }
}

/// One entry of a chain as `check_chain` reads it.
struct Link {
    n: i64,
    /// The `prev` it states, when it states one (a database does; a bundle does not).
    prev: Option<String>,
    /// Its content, when it is given.
    body: Option<String>,
    tag: String,
    body_hash: String,
    hash: String,
    label: String,
}

/// Checks one chain given in order: numbering, links, hashes, contents where given, and that a
/// content names the item its tag says. Returns the hash of each entry by its place.
fn check_chain(report: &mut Report, project: &str, entries: impl Iterator<Item = Link>) -> BTreeMap<u64, String> {
    let mut expected_n = 0i64;
    let mut prev = GENESIS.to_string();
    let mut hashes = BTreeMap::new();
    let mut count = 0;
    let chain = chain_name(project);
    for l in entries {
        let (n, label) = (l.n, &l.label);
        count += 1;
        if n != expected_n {
            report.problems.push(format!(
                "{chain}: entry {n} ({label}) comes where entry {expected_n} should: an entry is missing, added or moved before it"
            ));
            expected_n = n;
        }
        if let Some(p) = &l.prev
            && *p != prev
        {
            report.problems.push(format!(
                "{chain}: entry {n} ({label}) does not follow the entry before it: an entry is missing, added or moved before it"
            ));
        }
        if let Some(b) = &l.body {
            if sha256_hex(b.as_bytes()) != l.body_hash {
                report.problems.push(format!("{chain}: entry {n} ({label}) was changed: its content does not match its hash"));
            } else {
                let item = serde_json::from_str::<Value>(b).ok().and_then(|v| v["item_id"].as_str().map(str::to_string));
                if tag(item.as_deref()) != l.tag {
                    report.problems.push(format!("{chain}: entry {n} ({label}) is bound to another item than its content names"));
                }
            }
        }
        if chain_hash(&prev, &l.tag, &l.body_hash) != l.hash {
            report.problems.push(format!(
                "{chain}: entry {n} ({label}) does not hash to what it says: it was changed, or an entry before it is missing, added or moved"
            ));
        }
        hashes.insert(n as u64, l.hash.clone());
        prev = l.hash;
        expected_n += 1;
    }
    report.chains.insert(project.to_string(), count);
    hashes
}

fn check_heads(report: &mut Report, project: &str, hashes: &BTreeMap<u64, String>, heads: &[Head]) {
    let last = hashes.keys().next_back().copied();
    for h in heads.iter().filter(|h| h.project_id == project) {
        let at = h.revision.map(|r| format!(" with revision {r}")).unwrap_or_default();
        match hashes.get(&h.n) {
            Some(hash) if *hash == h.hash => {}
            Some(_) => report.problems.push(format!(
                "{}: entry {} is not the one the publication service received{at}: the journal was rewritten from there or before",
                chain_name(project),
                h.n
            )),
            None if last.is_none_or(|l| h.n > l) => report.problems.push(format!(
                "{}: the journal ends {} but the publication service received entry {}{at}: entries were removed from its end",
                chain_name(project),
                last.map(|l| format!("at entry {l}")).unwrap_or_else(|| "before its first entry".into()),
                h.n
            )),
            None => {}
        }
    }
}

/// Checks a copy of a workspace's database (`tracegate.db`): every chain, every entry's columns
/// against its content, every row of the state tables against what the journal last recorded of
/// it (and every row it recorded and never saw deleted is there), and the heads given (from the
/// publication service).
pub fn verify_db(path: &Path, heads: &[Head]) -> Result<Report> {
    let conn = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX)?;
    let mut report = Report::default();
    let projects: Vec<String> = {
        let mut stmt = conn.prepare("SELECT DISTINCT project_id FROM journal ORDER BY project_id")?;
        stmt.query_map([], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?
    };
    // What the journal last says of each row (null: deleted), to compare with the row.
    let mut last_seen: HashMap<String, (i64, Value)> = HashMap::new();
    for project in &projects {
        type Row = (i64, i64, String, String, String, Option<String>, Option<String>, String, String, String, String);
        type Sealed = (String, String, String, String);
        let mut stmt = conn.prepare(
            "SELECT seq, n, at, kind, subject, process_id, item_id, op, source, actor, detail, body, body_hash, prev, hash
               FROM journal WHERE project_id = ?1 ORDER BY seq",
        )?;
        let rows: Vec<(Row, Sealed)> = stmt
            .query_map([project], |r| {
                Ok((
                    (
                        r.get(0)?,
                        r.get(1)?,
                        r.get(2)?,
                        r.get(3)?,
                        r.get(4)?,
                        r.get(5)?,
                        r.get(6)?,
                        r.get(7)?,
                        r.get(8)?,
                        r.get(9)?,
                        r.get(10)?,
                    ),
                    (r.get(11)?, r.get(12)?, r.get(13)?, r.get(14)?),
                ))
            })?
            .collect::<rusqlite::Result<_>>()?;
        for ((seq, n, at, kind, subject, process, item, op, source, actor, detail), (body, ..)) in &rows {
            let parsed: Value = serde_json::from_str(body).unwrap_or(Value::Null);
            let label = format!("seq {seq}, {kind}{}", if subject.is_empty() { String::new() } else { format!(" {subject}") });
            let says = |k: &str| parsed.get(k).cloned().unwrap_or(Value::Null);
            let mut disagree = Vec::new();
            for (field, column) in [
                ("kind", json!(kind)),
                ("at", json!(at)),
                ("project_id", json!(project)),
                ("process_id", json!(process)),
                ("item_id", json!(item)),
            ] {
                if says(field) != column {
                    disagree.push(field);
                }
            }
            if !subject.is_empty() && says("subject") != json!(subject) {
                disagree.push("subject");
            }
            if kind == "op" {
                for (field, column) in [("op", op), ("source", source), ("actor", actor)] {
                    if says(field) != json!(column) {
                        disagree.push(field);
                    }
                }
                let d: Value = serde_json::from_str(detail).unwrap_or(Value::String(detail.clone()));
                if says("detail") != d {
                    disagree.push("detail");
                }
            }
            if !disagree.is_empty() {
                report.problems.push(format!(
                    "{}: entry {n} ({label}): its {} column{} otherwise than its content",
                    chain_name(project),
                    disagree.join(", "),
                    if disagree.len() == 1 { " says" } else { "s say" }
                ));
            }
            if !subject.is_empty() {
                let row = if kind.ends_with(".delete") { Value::Null } else { says("row") };
                last_seen.insert(subject.clone(), (*seq, row));
            }
        }
        let hashes = check_chain(
            &mut report,
            project,
            rows.iter().map(|((seq, n, _, kind, subject, _, item, ..), (body, body_hash, prev, hash))| Link {
                n: *n,
                prev: Some(prev.clone()),
                body: Some(body.clone()),
                tag: tag(item.as_deref()),
                body_hash: body_hash.clone(),
                hash: hash.clone(),
                label: format!("seq {seq}, {kind} {subject}"),
            }),
        );
        check_heads(&mut report, project, &hashes, heads);
    }
    for head in heads.iter().filter(|h| !projects.contains(&h.project_id)) {
        check_heads(&mut report, &head.project_id, &BTreeMap::new(), std::slice::from_ref(head));
    }
    // The long texts kept in full: each must be the text its digest names.
    let has_texts: bool =
        conn.query_row("SELECT COUNT(*) > 0 FROM sqlite_master WHERE type = 'table' AND name = 'journal_texts'", [], |r| {
            r.get(0)
        })?;
    if has_texts {
        let mut stmt = conn.prepare("SELECT sha256, text FROM journal_texts ORDER BY sha256")?;
        let texts: Vec<(String, String)> =
            stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<rusqlite::Result<_>>()?;
        for (digest, text) in texts {
            if sha256_hex(text.as_bytes()) != digest {
                report.problems.push(format!("the long text kept as {digest} is not that text: it was changed"));
            }
        }
    }
    // The state tables against the journal, over what it recorded of each row: a column added
    // since is not in older entries.
    for (table, ignored) in TABLES {
        let kept = kept_columns(&conn, table, ignored)?;
        if kept.is_empty() {
            continue;
        }
        let mut stmt = conn.prepare(&format!("SELECT {} FROM {table}", row_json(&kept, "")))?;
        let rows: Vec<String> = stmt.query_map([], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
        let mut present = BTreeSet::new();
        for row in rows {
            report.rows += 1;
            let row = kept_row(serde_json::from_str(&row).unwrap_or(Value::Null));
            let map = row.as_object().cloned().unwrap_or_default();
            let subject = format!("{table}:{}", key_of(table, &map));
            present.insert(subject.clone());
            match last_seen.get(&subject) {
                None => report
                    .problems
                    .push(format!("{subject}: the row has no entry in the journal: it was written outside Tracegate")),
                Some((seq, Value::Null)) => {
                    report.problems.push(format!("{subject}: the journal records it deleted (seq {seq}), but the row is there"))
                }
                Some((seq, Value::Object(recorded))) => {
                    let changed: Vec<&String> =
                        recorded.iter().filter(|(k, v)| map.get(*k) != Some(*v)).map(|(k, _)| k).collect();
                    if !changed.is_empty() {
                        report.problems.push(format!(
                            "{subject}: the row differs from what the journal last recorded of it (seq {seq}) in {}: it was changed outside Tracegate",
                            changed.iter().map(|k| k.as_str()).collect::<Vec<_>>().join(", ")
                        ));
                    }
                }
                Some((seq, _)) => report.problems.push(format!("{subject}: the journal's entry for it (seq {seq}) holds no row")),
            }
        }
        let prefix = format!("{table}:");
        let mut gone: Vec<(&String, i64)> = last_seen
            .iter()
            .filter(|(s, (_, row))| s.starts_with(&prefix) && !row.is_null() && !present.contains(*s))
            .map(|(s, (seq, _))| (s, *seq))
            .collect();
        gone.sort_by_key(|(_, seq)| *seq);
        for (subject, seq) in gone {
            report.problems.push(format!(
                "{subject}: the row is gone, but the journal does not record its deletion (last recorded at seq {seq}): it was deleted outside Tracegate"
            ));
        }
    }
    // The touches of people's keys, as a proof's are checked: each signature, each key back to one
    // that came in without a touch, and each bypass against the touches it names.
    if has_table(&conn, "step_ups")? && has_table(&conn, "person_keys")? {
        let touches = all_rows(&conn, &format!("SELECT {TOUCH_COLUMNS} FROM step_ups ORDER BY at, id"))?;
        let workspace = json!({
            "touches": touches,
            "endorsements": touches,
            "keys": all_rows(
                &conn,
                "SELECT id, person_id, person_name, fingerprint, alg, public_key, endorsed_by, recovered_with, created_at,
                        removed_at, removed_by FROM person_keys ORDER BY created_at, id",
            )?,
            "bypasses": all_rows(
                &conn,
                "SELECT id, state, approval, confirmed_by, decided_by, confirmed_touch, decided_touch, key_policy
                   FROM bypasses ORDER BY requested_at, id",
            )?,
        });
        check_touches(&mut report, &workspace);
    }
    Ok(report)
}

fn has_table(conn: &Connection, name: &str) -> Result<bool> {
    Ok(conn.query_row("SELECT COUNT(*) > 0 FROM sqlite_master WHERE type = 'table' AND name = ?1", [name], |r| r.get(0))?)
}

/// Every row `sql` gives, as JSON objects (text and integers; anything else as null).
fn all_rows(conn: &Connection, sql: &str) -> Result<Vec<Value>> {
    let mut stmt = conn.prepare(sql)?;
    let names: Vec<String> = stmt.column_names().map(str::to_string).collect();
    let rows = stmt
        .query_map([], |r| {
            let mut m = Map::new();
            for (i, c) in names.iter().enumerate() {
                let v: rusqlite::types::Value = r.get(i)?;
                m.insert(
                    c.clone(),
                    match v {
                        rusqlite::types::Value::Integer(i) => json!(i),
                        rusqlite::types::Value::Text(t) => json!(t),
                        _ => Value::Null,
                    },
                );
            }
            Ok(Value::Object(m))
        })?
        .collect::<rusqlite::Result<_>>()?;
    Ok(rows)
}

/// Checks a run's proof bundle (`bundle`), and the heads given.
pub fn verify_bundle(bundle: &Value, heads: &[Head]) -> Report {
    let mut report = Report::default();
    if bundle["format"] != "tracegate-proof" {
        report.problems.push("this is not a Tracegate proof bundle".into());
        return report;
    }
    let project = bundle["project_id"].as_str().unwrap_or("").to_string();
    let chain = bundle["chain"].as_array().cloned().unwrap_or_default();
    let label = |i: usize| format!("the bundle's entry #{}", i + 1);
    let hashes = check_chain(
        &mut report,
        &project,
        chain.iter().enumerate().map(|(i, e)| Link {
            n: e["n"].as_i64().unwrap_or(-1),
            prev: None,
            body: e["body"].as_str().map(str::to_string),
            tag: e["tag"].as_str().unwrap_or("").to_string(),
            body_hash: e["body_hash"].as_str().unwrap_or("").to_string(),
            hash: e["hash"].as_str().unwrap_or("").to_string(),
            label: label(i),
        }),
    );
    // Its head is the end of its chain.
    if let Some(h) = bundle.get("head").filter(|h| !h.is_null()) {
        let n = h["n"].as_u64().unwrap_or(u64::MAX);
        if hashes.keys().next_back() != Some(&n) || hashes.get(&n).map(String::as_str) != h["hash"].as_str() {
            report.problems.push(format!("{}: the bundle's head is not the end of its chain", chain_name(&project)));
        }
    }
    check_heads(&mut report, &project, &hashes, heads);
    // Every entry about the runs it is the proof of has its content, or says why not.
    let items: BTreeSet<String> =
        bundle["items"].as_array().into_iter().flatten().filter_map(Value::as_str).map(str::to_string).collect();
    let tags: BTreeSet<String> = items.iter().map(|i| tag(Some(i))).collect();
    let mut withheld = 0;
    let mut withheld_subjects_of: BTreeSet<String> = BTreeSet::new();
    for (i, e) in chain.iter().enumerate() {
        if e["body"].is_string() || !e["tag"].as_str().is_some_and(|t| tags.contains(t)) {
            continue;
        }
        if e["withheld"].is_string() {
            withheld += 1;
            withheld_subjects_of.insert(e["tag"].as_str().unwrap_or("").to_string());
        } else {
            report.problems.push(format!(
                "{}: entry {} ({}) is about this run, but its content is not in the bundle",
                chain_name(&project),
                e["n"],
                label(i)
            ));
        }
    }
    if withheld > 0 {
        report.notes.push(format!(
            "{withheld} entr{} about this run {} given by hash only: {WITHHELD}",
            if withheld == 1 { "y" } else { "ies" },
            if withheld == 1 { "is" } else { "are" }
        ));
    }
    // What it lists is what its journal says: the last content recorded of each row.
    let mut rows: HashMap<String, Value> = HashMap::new();
    for b in chain.iter().filter_map(|e| e["body"].as_str()).filter_map(|b| serde_json::from_str::<Value>(b).ok()) {
        if let Some(subject) = b["subject"].as_str() {
            rows.insert(subject.to_string(), b["row"].clone());
        }
    }
    // A run whose own record is withheld (its variables hold what looks like a credential) cannot be
    // checked against what it says it ran on; said so, not taken as a fault.
    let own_record_withheld =
        |item: &str| !rows.contains_key(&format!("items:{item}")) && withheld_subjects_of.contains(&tag(Some(item)));
    for item in &items {
        if own_record_withheld(item) {
            report.notes.push(format!(
                "run {item}: its own record is given by hash only, so the definitions it names are not checked against it"
            ));
        } else if !rows.contains_key(&format!("items:{item}")) {
            report.problems.push(format!("run {item} is listed, but its journal is not in the bundle"));
        }
    }
    for (list, table, fields) in [
        ("evidence", "evidence", &["sha256", "size", "role", "item_id"][..]),
        ("receipts", "receipts", &["outcome", "accepted", "fingerprint", "item_id"][..]),
        (
            "bypasses",
            "bypasses",
            &[
                "state",
                "node_id",
                "reason",
                "item_id",
                "approval",
                "confirmed_by",
                "decided_by",
                "confirmed_touch",
                "decided_touch",
                "key_policy",
            ][..],
        ),
        (
            "touches",
            "step_ups",
            &[
                "op",
                "statement",
                "key_id",
                "person_id",
                "alg",
                "public_key",
                "authenticator_data",
                "client_data",
                "signature",
                "item_id",
            ][..],
        ),
    ] {
        // Nothing its journal recorded about these runs is left out of the list.
        let listed: BTreeSet<&str> = bundle[list].as_array().into_iter().flatten().filter_map(|e| e["id"].as_str()).collect();
        let prefix = format!("{table}:");
        let mut left_out: Vec<&str> = rows
            .iter()
            .filter(|(subject, row)| row["item_id"].as_str().is_some_and(|i| items.contains(i)) && subject.starts_with(&prefix))
            .map(|(subject, _)| &subject[prefix.len()..])
            .filter(|id| !listed.contains(id))
            .collect();
        left_out.sort();
        for id in left_out {
            report.problems.push(format!("{table}:{id}: its journal recorded it for this run, but the bundle does not list it"));
        }
        for e in bundle[list].as_array().into_iter().flatten() {
            let id = e["id"].as_str().unwrap_or("");
            match rows.get(&format!("{table}:{id}")) {
                // Its journal entries are given by hash only: it cannot be compared, which is said.
                None if e["item_id"].as_str().is_some_and(|i| withheld_subjects_of.contains(&tag(Some(i)))) => {
                    report.notes.push(format!(
                        "{table}:{id}: its journal entries are given by hash only, so it is not checked against them{}",
                        if table == "bypasses" {
                            ", nor who confirmed and decided it, nor with which touches of people's keys: verify the workspace itself to check that"
                        } else {
                            ""
                        }
                    ))
                }
                None => report.problems.push(format!("{table}:{id}: listed in the bundle but not in its journal")),
                Some(row) => {
                    for f in fields {
                        if *f == "reason" && e["reason_withheld"].is_string() {
                            continue;
                        }
                        if row[f] != e[f] {
                            report.problems.push(format!("{table}:{id}: its {f} differs from what its journal recorded"));
                        }
                    }
                }
            }
        }
    }
    for d in bundle["definitions"].as_array().into_iter().flatten() {
        let item = d["item_id"].as_str().unwrap_or("");
        let recorded = rows.get(&format!("items:{item}")).map(|r| r["snapshot_id"].clone()).unwrap_or(Value::Null);
        if recorded != d["snapshot_id"] && !own_record_withheld(item) {
            report.problems.push(format!("run {item}: the definitions it is said to run on are not those its journal recorded"));
            continue;
        }
        if let Some(snapshot) = d["snapshot_id"].as_str() {
            match rows.get(&format!("snapshots:{snapshot}")) {
                Some(row) if row["digest"] == d["digest"] => {}
                Some(_) => report
                    .problems
                    .push(format!("run {item}: the digest of its definitions differs from what its journal recorded")),
                None => report.problems.push(format!("run {item}: the definitions it ran on are not in its journal")),
            }
        }
    }
    check_touches(&mut report, bundle);
    report
}

/// A statement a key signed, read back: its operation and what it names (`on: k="v" key=<fp>`).
struct Statement {
    op: String,
    on: BTreeMap<String, String>,
}

fn read_statement(text: &str) -> Option<Statement> {
    let mut lines = text.strip_suffix('\n')?.split('\n');
    if lines.next()? != crate::webauthn::STATEMENT_HEAD {
        return None;
    }
    let op = lines.next()?.strip_prefix("op: ")?.to_string();
    let mut rest = lines.next()?.strip_prefix("on:")?.trim_start();
    let mut on = BTreeMap::new();
    while !rest.is_empty() {
        let (k, after) = rest.split_once('=')?;
        if after.starts_with('"') {
            // A value as JSON: it may hold spaces and quotes.
            let mut values = serde_json::Deserializer::from_str(after).into_iter::<String>();
            let v = values.next()?.ok()?;
            let used = values.byte_offset();
            on.insert(k.to_string(), v);
            rest = after[used..].strip_prefix(' ').unwrap_or(&after[used..]);
        } else {
            let (v, more) = after.split_once(' ').unwrap_or((after, ""));
            on.insert(k.to_string(), v.to_string());
            rest = more;
        }
    }
    lines.next()?.strip_prefix("input: ")?;
    lines.next()?.strip_prefix("nonce: ")?;
    lines.next().is_none().then_some(Statement { op, on })
}

/// A touch's signature checked as the desktop checked it, offline: over the statement it gives,
/// by the key it gives, at http://localhost, with the person present.
fn check_signature(t: &Value) -> std::result::Result<Statement, String> {
    use crate::webauthn::{challenge_of, check_assertion, fingerprint, is_localhost_origin, unhex};
    let text = t["statement"].as_str().ok_or("it gives no statement")?;
    let statement = read_statement(text).ok_or("its statement is not one Tracegate asks a key to sign")?;
    if Some(statement.op.as_str()) != t["op"].as_str() {
        return Err(format!("its statement is for {}, not {}", statement.op, t["op"]));
    }
    let field = |k: &str| unhex(t[k].as_str().unwrap_or(""), k);
    let spki = field("public_key")?;
    if Some(fingerprint(&spki).as_str()) != t["fingerprint"].as_str() {
        return Err("the fingerprint it gives is not its key's".into());
    }
    check_assertion(
        t["alg"].as_i64().unwrap_or(0),
        &spki,
        &challenge_of(text),
        &is_localhost_origin,
        &field("authenticator_data")?,
        &field("client_data")?,
        &field("signature")?,
    )
    .map_err(|e| format!("its signature does not hold: {e}"))?;
    Ok(statement)
}

/// The touches of people's keys in a proof: each signature, the key that made it and how that key
/// came in, back to a key that came in without a touch (whose fingerprint is printed, to compare
/// with the one its holder keeps); and each bypass against the touches it names.
fn check_touches(report: &mut Report, bundle: &Value) {
    use crate::bypass::person;
    use crate::webauthn::{fingerprint, unhex};
    let list = |k: &str| bundle[k].as_array().cloned().unwrap_or_default();
    let (touches, keys, endorsements) = (list("touches"), list("keys"), list("endorsements"));
    let by_id = |l: &[Value]| -> HashMap<String, Value> {
        l.iter().filter_map(|v| Some((v["id"].as_str()?.to_string(), v.clone()))).collect()
    };
    let (keys_by_id, endorsed_by_id) = (by_id(&keys), by_id(&endorsements));
    let short = |fp: &str| fp.chars().take(16).collect::<String>();
    // Whose each key is: as the touch that let it in names them (signed), or for a key that came
    // in without one, as the desktop recorded it.
    let mut holder: HashMap<String, String> = HashMap::new();
    let mut roots = Vec::new();
    for k in &keys {
        let id = k["id"].as_str().unwrap_or("");
        let fp = k["fingerprint"].as_str().unwrap_or("");
        let name = k["person_name"].as_str().unwrap_or("");
        let what = format!("key {} of {name}", short(fp));
        if unhex(k["public_key"].as_str().unwrap_or(""), "key").map(|spki| fingerprint(&spki)).ok().as_deref() != Some(fp) {
            report.problems.push(format!("{what}: its fingerprint is not that of the public key given"));
            continue;
        }
        let Some(by) = k["endorsed_by"].as_str() else {
            let how = if k["recovered_with"].is_string() {
                "added with a recovery code"
            } else {
                "added on the desktop's session, when no key was in use"
            };
            roots.push(format!("{name}: {fp} ({how})"));
            holder.insert(id.to_string(), name.to_string());
            continue;
        };
        let Some(e) = endorsed_by_id.get(by) else {
            report.problems.push(format!("{what}: it came in with touch {by}, which the proof does not give"));
            continue;
        };
        let signer = keys_by_id.get(e["key_id"].as_str().unwrap_or(""));
        let problem = match (check_signature(e), signer) {
            (Err(why), _) => Some(format!("the touch it came in with: {why}")),
            (_, None) => Some("the key that let it in is not in the proof".into()),
            (Ok(st), Some(signer)) => {
                if st.op != "person_key_add" {
                    Some(format!("the touch it came in with is for {}", st.op))
                } else if st.on.get("key").map(String::as_str) != Some(fp) {
                    Some("the touch it came in with is for another key".into())
                } else if st.on.get("person").map(|p| person(p)) != Some(person(name)) {
                    Some("the touch it came in with names another person".into())
                } else if signer["public_key"] != e["public_key"] || signer["id"] == k["id"] {
                    Some("the touch it came in with was not made by the key it names".into())
                } else if signer["created_at"].as_str() > k["created_at"].as_str() {
                    Some("the key that let it in came after it".into())
                } else {
                    holder.insert(id.to_string(), st.on.get("person").cloned().unwrap_or_default());
                    None
                }
            }
        };
        if let Some(p) = problem {
            report.problems.push(format!("{what}: {p}"));
        }
    }
    // Every key that signed goes back to one that came in without a touch.
    for k in &keys {
        let mut seen = BTreeSet::new();
        let mut at = k.clone();
        while let Some(by) = at["endorsed_by"].as_str() {
            let next = endorsed_by_id.get(by).and_then(|e| keys_by_id.get(e["key_id"].as_str().unwrap_or("")));
            match next {
                Some(n) if seen.insert(n["id"].as_str().unwrap_or("").to_string()) => at = n.clone(),
                Some(_) => {
                    report.problems.push(format!(
                        "key {} of {}: the keys that let it in go round in a circle",
                        short(k["fingerprint"].as_str().unwrap_or("")),
                        k["person_name"].as_str().unwrap_or("")
                    ));
                    break;
                }
                None => break,
            }
        }
    }
    // Each touch: its signature, by a key of the person it names, in use then.
    let mut signed: HashMap<String, (Statement, String)> = HashMap::new();
    for t in &touches {
        let id = t["id"].as_str().unwrap_or("");
        let what = format!("touch {id} ({})", t["op"].as_str().unwrap_or(""));
        let key = keys_by_id.get(t["key_id"].as_str().unwrap_or(""));
        let problem = match (check_signature(t), key) {
            (Err(why), _) => Some(why),
            (_, None) => Some("the key that made it is not in the proof".into()),
            (Ok(st), Some(key)) => {
                let at = t["at"].as_str();
                if key["public_key"] != t["public_key"] {
                    Some("it was made by another key than the one it names".into())
                } else if key["person_id"] != t["person_id"] {
                    Some("the key that made it is not of the person it names".into())
                } else if key["created_at"].as_str() > at || key["removed_at"].as_str().is_some_and(|r| Some(r) < at) {
                    Some("the key that made it was not in use then".into())
                } else {
                    let who = holder.get(key["id"].as_str().unwrap_or("")).cloned().unwrap_or_default();
                    signed.insert(id.to_string(), (st, who));
                    None
                }
            }
        };
        if let Some(p) = problem {
            report.problems.push(format!("{what}: {p}"));
        }
    }
    // Each bypass: who confirmed and decided it are whose keys made the touches it names.
    let mut keys_off = 0;
    for b in list("bypasses") {
        let id = b["id"].as_str().unwrap_or("");
        let state = b["state"].as_str().unwrap_or("");
        let asked = matches!(b["key_policy"].as_str(), Some("bypass" | "all"));
        let decided_op = match state {
            "approved" => "bypass_approve",
            "refused" => "bypass_refuse",
            "withdrawn" => "bypass_withdraw",
            _ => "",
        };
        let mut signers = Vec::new();
        for (field, who, op, what) in [
            ("confirmed_touch", "confirmed_by", "bypass_confirm", "confirmed"),
            ("decided_touch", "decided_by", decided_op, state),
        ] {
            let Some(touch) = b[field].as_str() else {
                if field == "decided_touch" && asked && matches!(state, "approved" | "refused") {
                    report.problems.push(format!("bypass {id}: {state} while touches were asked for, but with none"));
                }
                continue;
            };
            let Some((st, signer)) = signed.get(touch) else {
                if !touches.iter().any(|t| t["id"] == touch) {
                    report.problems.push(format!("bypass {id}: the touch it was {what} with ({touch}) is not in the proof"));
                }
                continue;
            };
            let named = b[who].as_str().unwrap_or("");
            if st.op != op {
                report.problems.push(format!("bypass {id}: the touch it was {what} with is for {}", st.op));
            } else if st.on.get("bypass_id").map(String::as_str) != Some(id) {
                report.problems.push(format!("bypass {id}: the touch it was {what} with is for another bypass"));
            } else if person(signer) != person(named) {
                report.problems.push(format!("bypass {id}: {what} by {named}, but the key that signed is {signer}'s"));
            } else {
                signers.push(person(signer));
            }
        }
        if b["approval"] == "another_person" && state == "approved" && signers.len() == 2 && signers[0] == signers[1] {
            report.problems.push(format!("bypass {id}: approved by the person who confirmed it, though another person approves"));
        }
        if state == "approved" && !asked {
            keys_off += 1;
        }
    }
    if keys_off > 0 {
        report.notes.push(format!(
            "{keys_off} bypass{} approved while touches of people's keys were not asked for: who confirmed and approved {} names typed, not keys",
            if keys_off == 1 { "" } else { "es" },
            if keys_off == 1 { "is" } else { "are" }
        ));
    }
    if !touches.is_empty() {
        report.notes.push(format!(
            "{} touch{} of people's keys checked; the keys go back to {}, which came in without a touch: compare with the fingerprints their holders keep: {}",
            touches.len(),
            if touches.len() == 1 { "" } else { "es" },
            if roots.len() == 1 { "this key" } else { "these keys" },
            roots.join("; ")
        ));
    }
}

/// Reads heads given as a JSON list (as the viewer offers them) or as `{ "heads": [...] }`.
pub fn parse_heads(text: &str) -> std::result::Result<Vec<Head>, String> {
    let v: Value = serde_json::from_str(text).map_err(|e| format!("not JSON: {e}"))?;
    let list = v.get("heads").cloned().unwrap_or(v);
    serde_json::from_value(list).map_err(|e| format!("not a list of heads: {e}"))
}
