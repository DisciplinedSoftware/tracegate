//! Pinned executions: the definitions an item runs on, frozen when the item is created.
//!
//! An item is pinned when it is created with `pin: true` (or by a process with `pin_items`), or
//! when an item that is pinned calls it. Pinning captures, in one transaction, the item's process,
//! every process its call activities reach (and theirs, once each), and every DMN decision its
//! business-rule tasks name, linked with the files those import. Each reference is resolved once,
//! the way the engine would resolve it at that moment, and stored as a binding: a call activity
//! names a process id, a business-rule task a stored model. What cannot be resolved without doubt
//! (a name two processes share, a decision nobody imported, an import whose file is missing, a
//! reference written as an expression) is refused: the item is not created, rather than run on
//! live definitions it did not ask for.
//!
//! Each definition is stored once, under the SHA-256 of its canonical JSON (keys sorted, no
//! spaces), and the manifest that lists them is hashed the same way. Both hashes are checked every
//! time a pinned definition is read; a definition that is missing or does not match its hash stops
//! the item with an error instead of falling back to the live definition.
//!
//! What is pinned is definitions only. The item's variables still change as it runs, and the
//! programs its commands start are whatever is installed on the worker.

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use rusqlite::{OptionalExtension, Transaction, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::db::{self, new_id, now};
use crate::error::{AppError, Result};
use crate::model::Graph;

/// The version of the manifest format.
pub const MANIFEST_VERSION: u32 = 1;
/// More processes than this reached through call activities is taken for a mistake.
const MAX_PROCESSES: usize = 200;

/// JSON with object keys sorted and no insignificant white space: the same value always gives the
/// same text, whatever order its keys were built in.
pub fn canonical(value: &Value) -> String {
    let mut out = String::new();
    write_canonical(value, &mut out);
    out
}

fn write_canonical(value: &Value, out: &mut String) {
    match value {
        Value::Object(map) => {
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort();
            out.push('{');
            for (i, k) in keys.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                out.push_str(&Value::String((*k).clone()).to_string());
                out.push(':');
                write_canonical(&map[*k], out);
            }
            out.push('}');
        }
        Value::Array(items) => {
            out.push('[');
            for (i, v) in items.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                write_canonical(v, out);
            }
            out.push(']');
        }
        other => out.push_str(&other.to_string()),
    }
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes).iter().map(|b| format!("{b:02x}")).collect()
}

/// A process in a manifest.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct PinnedProcess {
    pub digest: String,
    pub version: i64,
    pub name: String,
}

/// A DMN file in a manifest: the stored model a business-rule task names, linked with what it imports.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct PinnedDecision {
    pub digest: String,
    pub version: i64,
    pub name: String,
    /// The namespaces of the files it imports, and the stored files they were taken from.
    #[serde(default)]
    pub imports: BTreeMap<String, String>,
}

/// What a snapshot holds. Keys of `calls` and `decision_refs` are `<process id>/<node id>`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Manifest {
    pub version: u32,
    /// The process the item that was pinned runs through.
    pub root: String,
    pub processes: BTreeMap<String, PinnedProcess>,
    #[serde(default)]
    pub decisions: BTreeMap<String, PinnedDecision>,
    /// Call activity → the process it calls.
    #[serde(default)]
    pub calls: BTreeMap<String, String>,
    /// Business-rule task → the stored DMN model (`decisions` key) that holds its decision.
    #[serde(default)]
    pub decision_refs: BTreeMap<String, String>,
}

fn binding_key(process_id: &str, node_id: &str) -> String {
    format!("{process_id}/{node_id}")
}

/// Whether a reference is written as an expression rather than as a fixed name.
fn is_dynamic(reference: &str) -> bool {
    let r = reference.trim();
    r.starts_with('=') || r.contains("${") || r.contains("#{")
}

/// What a call activity's `called_process` names.
pub enum Called {
    Found(String),
    Missing,
    /// So many processes have that name.
    Ambiguous(usize),
}

/// The process a call activity names: by id, else by its name if exactly one process has it.
/// The engine and pinning share this rule.
/// The process `caller` calls by `target` (an id or a name). A process calls processes of its
/// own project only: those of other projects are not found, by id or by name.
pub fn resolve_called(tx: &Transaction, caller: &str, target: &str) -> Result<Called> {
    // An archived process is not called any more.
    const SAME_PROJECT: &str =
        "kind = 'process' AND archived_at IS NULL AND project_id IS (SELECT project_id FROM processes WHERE id = ?1)";
    let by_id: Option<String> = tx
        .query_row(&format!("SELECT id FROM processes WHERE id = ?2 AND {SAME_PROJECT}"), [caller, target], |r| r.get(0))
        .optional()?;
    if let Some(id) = by_id {
        return Ok(Called::Found(id));
    }
    let mut stmt = tx.prepare(&format!("SELECT id FROM processes WHERE name = ?2 COLLATE NOCASE AND {SAME_PROJECT}"))?;
    let named: Vec<String> = stmt.query_map([caller, target], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
    Ok(match named.as_slice() {
        [one] => Called::Found(one.clone()),
        [] => Called::Missing,
        many => Called::Ambiguous(many.len()),
    })
}

fn store_definition(tx: &Transaction, kind: &str, source_id: &str, version: i64, name: &str, body: &Value) -> Result<String> {
    let text = canonical(body);
    let digest = sha256_hex(text.as_bytes());
    tx.execute(
        "INSERT INTO snapshot_definitions (digest, kind, source_id, source_version, name, body, created_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7) ON CONFLICT(digest) DO NOTHING",
        params![digest, kind, source_id, version, name, text, now()],
    )?;
    Ok(digest)
}

/// Pins the definitions an item of `root` would run on now. Returns the snapshot id.
pub fn pin(tx: &Transaction, root: &str) -> Result<String> {
    let refuse = |why: String| AppError::conflict(format!("the item cannot be pinned: {why}"));
    let mut manifest = Manifest {
        version: MANIFEST_VERSION,
        root: root.to_string(),
        processes: BTreeMap::new(),
        decisions: BTreeMap::new(),
        calls: BTreeMap::new(),
        decision_refs: BTreeMap::new(),
    };
    let mut queue: VecDeque<String> = VecDeque::from([root.to_string()]);
    let mut seen: BTreeSet<String> = BTreeSet::new();
    while let Some(process_id) = queue.pop_front() {
        if !seen.insert(process_id.clone()) {
            continue; // a process reached twice, or a circle of calls: captured once
        }
        if seen.len() > MAX_PROCESSES {
            return Err(refuse(format!("its call activities reach more than {MAX_PROCESSES} processes")));
        }
        let process = db::load_process(tx, &process_id)?;
        if process.kind != "process" {
            return Err(refuse(format!("'{}' is a template", process.name)));
        }
        let body = serde_json::to_value(&process.graph)?;
        let digest = store_definition(tx, "process", &process.id, process.version, &process.name, &body)?;
        manifest
            .processes
            .insert(process.id.clone(), PinnedProcess { digest, version: process.version, name: process.name.clone() });
        for node in &process.graph.nodes {
            if let Some(target) = node.called_process() {
                if is_dynamic(target) {
                    return Err(refuse(format!(
                        "'{}' in '{}' names the process it calls with an expression ('{target}'); a pinned item needs a fixed process",
                        node.label(),
                        process.name
                    )));
                }
                let why = match resolve_called(tx, &process.id, target)? {
                    Called::Found(called) => {
                        manifest.calls.insert(binding_key(&process.id, &node.id), called.clone());
                        queue.push_back(called);
                        None
                    }
                    Called::Missing => Some(format!("the process '{target}' does not exist in this project")),
                    Called::Ambiguous(n) => Some(format!("{n} processes have the name '{target}'; use the id")),
                };
                if let Some(why) = why {
                    return Err(refuse(format!(
                        "'{}' in '{}' calls a process that cannot be resolved: {why}",
                        node.label(),
                        process.name
                    )));
                }
            }
            if let Some(reference) = node.decision_ref() {
                if is_dynamic(reference) {
                    return Err(refuse(format!(
                        "'{}' in '{}' names its decision with an expression ('{reference}'); a pinned item needs a fixed decision",
                        node.label(),
                        process.name
                    )));
                }
                let Some((model_id, linked)) = db::find_decision(tx, reference)? else {
                    return Err(refuse(format!(
                        "'{}' in '{}' names the decision '{reference}', which no imported DMN file holds",
                        node.label(),
                        process.name
                    )));
                };
                let missing = crate::dmn::missing_imports(&linked);
                if !missing.is_empty() {
                    let names: Vec<String> = missing.iter().map(|(name, ns)| format!("'{name}' ({ns})")).collect();
                    return Err(refuse(format!(
                        "the DMN file of decision '{reference}' imports {} that are not imported here",
                        names.join(", ")
                    )));
                }
                if !manifest.decisions.contains_key(&model_id) {
                    let (version, name): (i64, String) =
                        tx.query_row("SELECT version, name FROM decisions WHERE id = ?1", [&model_id], |r| {
                            Ok((r.get(0)?, r.get(1)?))
                        })?;
                    let mut imports = BTreeMap::new();
                    if let Some(imported) = linked.get("imported").and_then(Value::as_object) {
                        for namespace in imported.keys() {
                            let from: Option<String> = tx
                                .query_row(
                                    "SELECT id FROM decisions WHERE json_extract(model, '$.namespace') = ?1
                                     ORDER BY updated_at DESC, rowid DESC LIMIT 1",
                                    [namespace],
                                    |r| r.get(0),
                                )
                                .optional()?;
                            imports.insert(namespace.clone(), from.unwrap_or_default());
                        }
                    }
                    let digest = store_definition(tx, "decision", &model_id, version, &name, &linked)?;
                    manifest.decisions.insert(model_id.clone(), PinnedDecision { digest, version, name, imports });
                }
                manifest.decision_refs.insert(binding_key(&process.id, &node.id), model_id);
            }
        }
    }
    let manifest_value = serde_json::to_value(&manifest)?;
    let text = canonical(&manifest_value);
    let digest = sha256_hex(text.as_bytes());
    let id = new_id("snp");
    tx.execute(
        "INSERT INTO snapshots (id, digest, manifest, created_at) VALUES (?1, ?2, ?3, ?4)",
        params![id, digest, text, now()],
    )?;
    Ok(id)
}

fn broken(snapshot_id: &str, why: impl std::fmt::Display) -> AppError {
    AppError::Internal(format!(
        "the pinned definitions of snapshot '{snapshot_id}' cannot be used: {why}. The item is stopped rather than run on other definitions; restore the database from a backup"
    ))
}

/// The manifest of a snapshot, checked against its hash.
pub fn manifest(tx: &Transaction, snapshot_id: &str) -> Result<(String, Manifest)> {
    let row: Option<(String, String)> = tx
        .query_row("SELECT digest, manifest FROM snapshots WHERE id = ?1", [snapshot_id], |r| Ok((r.get(0)?, r.get(1)?)))
        .optional()?;
    let Some((digest, text)) = row else { return Err(broken(snapshot_id, "the snapshot is missing")) };
    if sha256_hex(text.as_bytes()) != digest {
        return Err(broken(snapshot_id, "its manifest does not match its SHA-256"));
    }
    let manifest: Manifest =
        serde_json::from_str(&text).map_err(|e| broken(snapshot_id, format!("its manifest cannot be read ({e})")))?;
    if manifest.version != MANIFEST_VERSION {
        return Err(broken(
            snapshot_id,
            format!("its manifest has version {}, which this server does not read", manifest.version),
        ));
    }
    Ok((digest, manifest))
}

fn definition(tx: &Transaction, snapshot_id: &str, digest: &str) -> Result<Value> {
    let body: Option<String> =
        tx.query_row("SELECT body FROM snapshot_definitions WHERE digest = ?1", [digest], |r| r.get(0)).optional()?;
    let Some(body) = body else { return Err(broken(snapshot_id, format!("the definition {digest} is missing"))) };
    if sha256_hex(body.as_bytes()) != digest {
        return Err(broken(snapshot_id, format!("the definition {digest} does not match its SHA-256")));
    }
    serde_json::from_str(&body).map_err(|e| broken(snapshot_id, format!("the definition {digest} cannot be read ({e})")))
}

/// The pinned graph of `process_id` in a snapshot.
pub fn graph(tx: &Transaction, snapshot_id: &str, process_id: &str) -> Result<Graph> {
    let (_, manifest) = manifest(tx, snapshot_id)?;
    let Some(pinned) = manifest.processes.get(process_id) else {
        return Err(broken(snapshot_id, format!("it holds no definition of process '{process_id}'")));
    };
    serde_json::from_value(definition(tx, snapshot_id, &pinned.digest)?)
        .map_err(|e| broken(snapshot_id, format!("the process '{process_id}' cannot be read ({e})")))
}

/// The process a call activity of a pinned item calls.
pub fn called(tx: &Transaction, snapshot_id: &str, process_id: &str, node_id: &str) -> Result<String> {
    let (_, manifest) = manifest(tx, snapshot_id)?;
    manifest
        .calls
        .get(&binding_key(process_id, node_id))
        .cloned()
        .ok_or_else(|| broken(snapshot_id, format!("it holds no binding for the call activity '{node_id}' of '{process_id}'")))
}

/// The linked DMN model a business-rule task of a pinned item evaluates.
pub fn decision(tx: &Transaction, snapshot_id: &str, process_id: &str, node_id: &str) -> Result<Value> {
    let (_, manifest) = manifest(tx, snapshot_id)?;
    let model = manifest
        .decision_refs
        .get(&binding_key(process_id, node_id))
        .and_then(|id| manifest.decisions.get(id))
        .ok_or_else(|| broken(snapshot_id, format!("it holds no decision for '{node_id}' of '{process_id}'")))?;
    definition(tx, snapshot_id, &model.digest)
}

/// What the UI and the API show about the snapshot of an item: its digest, and per pinned
/// definition the version pinned next to the current one.
pub fn summary(tx: &Transaction, snapshot_id: &str) -> Result<Value> {
    let (digest, manifest) = manifest(tx, snapshot_id)?;
    let created_at: String = tx.query_row("SELECT created_at FROM snapshots WHERE id = ?1", [snapshot_id], |r| r.get(0))?;
    let mut processes = Vec::new();
    for (id, p) in &manifest.processes {
        let current: Option<i64> = tx.query_row("SELECT version FROM processes WHERE id = ?1", [id], |r| r.get(0)).optional()?;
        processes.push(json!({
            "process_id": id, "name": p.name, "version": p.version, "current_version": current, "digest": p.digest,
            "changed_since": current != Some(p.version),
        }));
    }
    let mut decisions = Vec::new();
    for (id, d) in &manifest.decisions {
        let current: Option<i64> = tx.query_row("SELECT version FROM decisions WHERE id = ?1", [id], |r| r.get(0)).optional()?;
        decisions.push(json!({
            "decision_id": id, "name": d.name, "version": d.version, "current_version": current, "digest": d.digest,
            "imports": d.imports, "changed_since": current != Some(d.version),
        }));
    }
    let root = manifest.processes.get(&manifest.root);
    Ok(json!({
        "id": snapshot_id,
        "digest": digest,
        "created_at": created_at,
        "root": manifest.root,
        "version": root.map(|p| p.version),
        "processes": processes,
        "decisions": decisions,
        "calls": manifest.calls,
        "decision_refs": manifest.decision_refs,
    }))
}

/// Processes that items still open depend on through their snapshot, other than as their own
/// process: what a call activity of theirs may still call. Deleting such a process would delete
/// the items it called (or leave a pinned call with no process to send its item through).
pub fn processes_needed_by_open_items(tx: &Transaction) -> Result<BTreeMap<String, Vec<String>>> {
    let mut stmt = tx.prepare(
        "SELECT DISTINCT s.id, i.process_id FROM items i JOIN snapshots s ON s.id = i.snapshot_id WHERE i.status != 'completed'",
    )?;
    let rows: Vec<(String, String)> = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<rusqlite::Result<_>>()?;
    drop(stmt);
    let mut needed: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for (snapshot_id, own) in rows {
        let (_, manifest) = manifest(tx, &snapshot_id)?;
        for target in manifest.calls.values() {
            if *target != own {
                needed.entry(target.clone()).or_default().push(snapshot_id.clone());
            }
        }
    }
    Ok(needed)
}

/// The graph an item runs on: its snapshot's when it is pinned, else its process's current one.
pub fn graph_of_item(tx: &Transaction, item: &db::Item) -> Result<Graph> {
    match &item.snapshot_id {
        Some(snapshot_id) => graph(tx, snapshot_id, &item.process_id),
        None => Ok(db::load_process(tx, &item.process_id)?.graph),
    }
}

/// The item's process as stored (name, version...), with the graph the item runs on.
pub fn process_of_item(tx: &Transaction, item: &db::Item) -> Result<db::Process> {
    let mut process = db::load_process(tx, &item.process_id)?;
    if let Some(snapshot_id) = &item.snapshot_id {
        process.graph = graph(tx, snapshot_id, &item.process_id)?;
    }
    Ok(process)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn canonical_json_sorts_keys_at_every_depth() {
        let a = json!({ "b": 1, "a": { "z": [ { "y": 1, "x": 2 } ], "c": "é" } });
        assert_eq!(canonical(&a), r#"{"a":{"c":"é","z":[{"x":2,"y":1}]},"b":1}"#);
        let b: Value = serde_json::from_str(r#"{ "a": { "z": [ { "x": 2, "y": 1 } ], "c": "é" }, "b": 1 }"#).unwrap();
        assert_eq!(canonical(&a), canonical(&b));
    }

    #[test]
    fn dynamic_references_are_recognised() {
        for dynamic in ["=target", "${proc}", "#{x}", " = a"] {
            assert!(is_dynamic(dynamic), "{dynamic}");
        }
        for fixed in ["Child flow", "prc_123", "a-b"] {
            assert!(!is_dynamic(fixed), "{fixed}");
        }
    }
}
