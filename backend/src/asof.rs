//! Reports as of an earlier moment. The store is rebuilt as it stood then, from the journal: every
//! journaled row as its last entry up to that moment left it (a row made later is not there, one
//! deleted later is), long texts from the ones the journal keeps in full. The report is then made on
//! that store by the same code as a report of now, with the clock stopped at the moment. What the
//! journal does not keep is taken as it is now: definitions by digest (never changed), files'
//! records, the workspace's own settings and the workers.

use std::collections::HashMap;

use rusqlite::{Connection, OptionalExtension, types::Value as Sql};
use serde_json::{Map, Value};

use crate::error::{AppError, Result};

/// Tables the journal does not keep that a report may read: copied as they are now. Publication
/// records are left out (nothing a report reads, and large).
const AS_NOW: &[&str] =
    &["workspace", "workers", "snapshot_definitions", "blobs", "subscriptions", "schedules", "start_parts", "start_conditions"];

/// The rows of one table as replayed: each with when its last entry was written (`None` once
/// deleted), in the order they were made, and where each key is in that list.
type Replayed = (Vec<Option<(Map<String, Value>, String)>>, HashMap<String, usize>);

/// A moment given as `as_of`, as the journal writes times.
pub fn parse(text: &str) -> Result<chrono::DateTime<chrono::Utc>> {
    chrono::DateTime::parse_from_rfc3339(text)
        .map(|t| t.with_timezone(&chrono::Utc))
        .map_err(|_| AppError::invalid(format!("as_of '{text}' is not a time in RFC 3339 (such as 2026-12-19T08:00:00Z)")))
}

fn stamp(t: chrono::DateTime<chrono::Utc>) -> String {
    t.to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

/// The earliest moment a report can be rebuilt at: from when the journal keeps every row and every
/// long text in full. Refuses an earlier one, saying why.
pub fn check(conn: &Connection, moment: chrono::DateTime<chrono::Utc>, given: &str) -> Result<()> {
    let created: Option<String> = conn.query_row("SELECT created_at FROM workspace", [], |r| r.get(0)).optional()?;
    let kept: Option<String> = conn
        .query_row("SELECT at FROM journal WHERE kind = 'journal.texts_started' ORDER BY seq LIMIT 1", [], |r| r.get(0))
        .optional()?;
    let at = stamp(moment);
    if let Some(created) = created.filter(|c| at < *c) {
        return Err(AppError::invalid(format!("as_of {given} is before this workspace was made ({created})")));
    }
    match kept {
        Some(kept) if at >= kept => Ok(()),
        Some(kept) => Err(AppError::invalid(format!(
            "as_of {given} is before {kept}: this workspace keeps what a report is rebuilt from since then (it was made by an earlier version of Tracegate)"
        ))),
        None => Err(AppError::invalid("this workspace keeps no history a report can be rebuilt from")),
    }
}

/// The store as it stood at `moment`, in memory.
pub fn rebuild(live: &Connection, moment: chrono::DateTime<chrono::Utc>) -> Result<Connection> {
    let at = stamp(moment);
    let mem = Connection::open_in_memory()?;
    mem.pragma_update(None, "foreign_keys", "OFF")?;
    crate::db::create_schema(&mem)?;
    let tx = mem.unchecked_transaction()?;
    for table in AS_NOW {
        copy(live, &tx, table)?;
    }

    // Each journaled table: its rows by key, in the order they were made, as their last entry left them.
    let journaled: Vec<&str> = crate::journal::TABLES.iter().map(|(t, _)| *t).collect();
    let mut tables: HashMap<String, Replayed> = HashMap::new();
    // Up to the first entry written after the moment, in the order written (should the clock have
    // gone back, a later entry dated earlier is not taken).
    let mut stmt = live.prepare(
        "SELECT kind, at, body FROM journal
          WHERE seq < COALESCE((SELECT MIN(seq) FROM journal WHERE at > ?1), 9223372036854775807) AND kind LIKE '%.%'
          ORDER BY seq",
    )?;
    let mut rows = stmt.query([&at])?;
    while let Some(r) = rows.next()? {
        let kind: String = r.get(0)?;
        let Some((table, action)) = kind.split_once('.') else { continue };
        if !journaled.contains(&table) {
            continue;
        }
        let when: String = r.get(1)?;
        let body: String = r.get(2)?;
        let body: Value =
            serde_json::from_str(&body).map_err(|e| AppError::Internal(format!("a journal entry is not JSON: {e}")))?;
        let Some(row) = body.get("row").and_then(Value::as_object) else { continue };
        let key = crate::journal::key_of(table, row);
        let (list, index) = tables.entry(table.to_string()).or_default();
        if action == "delete" {
            if let Some(i) = index.remove(&key) {
                list[i] = None;
            }
            continue;
        }
        // Long texts are looked up once the row as it stood at the moment is known: an earlier
        // version's may not be kept.
        let row = row.clone();
        match index.get(&key) {
            Some(&i) => list[i] = Some((row, when)),
            None => {
                index.insert(key, list.len());
                list.push(Some((row, when)));
            }
        }
    }
    for (table, (list, _)) in tables {
        let columns: Vec<(String, bool, bool)> = {
            let mut stmt =
                tx.prepare("SELECT name, \"notnull\", dflt_value IS NOT NULL FROM pragma_table_info(?1) ORDER BY cid")?;
            stmt.query_map([&table], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?.collect::<rusqlite::Result<_>>()?
        };
        for (row, when) in list.into_iter().flatten() {
            let row = full_texts(live, &table, &row)?;
            let mut names = Vec::new();
            let mut values: Vec<Sql> = Vec::new();
            for (name, not_null, has_default) in &columns {
                let value = match row.get(name) {
                    Some(v) => sql(v),
                    // Not journaled: when it was last changed is when its entry was written; a
                    // worker's key is no one's business here.
                    None if name == "updated_at" => Sql::Text(when.clone()),
                    None if *not_null && !*has_default => Sql::Text(String::new()),
                    None => continue,
                };
                names.push(format!("\"{name}\""));
                values.push(value);
            }
            let marks = vec!["?"; names.len()].join(", ");
            tx.execute(
                &format!("INSERT INTO {table} ({}) VALUES ({marks})", names.join(", ")),
                rusqlite::params_from_iter(values),
            )?;
        }
    }
    tx.commit()?;
    Ok(mem)
}

/// A row with each long text the journal kept by its digest put back in full.
fn full_texts(live: &Connection, table: &str, row: &Map<String, Value>) -> Result<Map<String, Value>> {
    let mut out = Map::new();
    for (k, v) in row {
        let v = match v.get("sha256").and_then(Value::as_str) {
            Some(digest) if v.get("length").is_some() => match crate::journal::kept_text(live, digest)? {
                Some(text) => Value::String(text),
                None => {
                    return Err(AppError::invalid(format!(
                        "the text of {table}.{k} as it was then is not kept (sha256 {digest}): the report cannot be rebuilt at that moment"
                    )));
                }
            },
            _ => v.clone(),
        };
        out.insert(k.clone(), v);
    }
    Ok(out)
}

fn sql(v: &Value) -> Sql {
    match v {
        Value::Null => Sql::Null,
        Value::Bool(b) => Sql::Integer(i64::from(*b)),
        Value::Number(n) => n.as_i64().map(Sql::Integer).unwrap_or_else(|| Sql::Real(n.as_f64().unwrap_or(0.0))),
        Value::String(s) => Sql::Text(s.clone()),
        other => Sql::Text(other.to_string()),
    }
}

/// Copies a table of the live store as it is now, by column name.
fn copy(live: &Connection, mem: &Connection, table: &str) -> Result<()> {
    let names: Vec<String> = {
        let mut stmt = mem.prepare("SELECT name FROM pragma_table_info(?1) ORDER BY cid")?;
        let in_mem: Vec<String> = stmt.query_map([table], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
        let mut stmt = live.prepare("SELECT name FROM pragma_table_info(?1) ORDER BY cid")?;
        let in_live: Vec<String> = stmt.query_map([table], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
        in_mem.into_iter().filter(|c| in_live.contains(c)).collect()
    };
    if names.is_empty() {
        return Ok(());
    }
    let list = names.iter().map(|c| format!("\"{c}\"")).collect::<Vec<_>>().join(", ");
    let marks = vec!["?"; names.len()].join(", ");
    let mut read = live.prepare(&format!("SELECT {list} FROM {table}"))?;
    let mut write = mem.prepare(&format!("INSERT INTO {table} ({list}) VALUES ({marks})"))?;
    let mut rows = read.query([])?;
    while let Some(r) = rows.next()? {
        let values: Vec<Sql> = (0..names.len()).map(|i| r.get::<_, Sql>(i)).collect::<rusqlite::Result<_>>()?;
        write.execute(rusqlite::params_from_iter(values))?;
    }
    Ok(())
}
