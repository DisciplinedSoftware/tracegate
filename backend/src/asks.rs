//! What a step asks a person for, and what later steps use of it.
//!
//! A manual action or a manual gate can ask for artifacts (`data.asks`): named files or links the
//! person who closes it hands in first. Each is a document of the item, attached to that stay in
//! the step and marked with the name it was asked under (`documents.ask`). The step cannot be
//! closed by hand until every required one is there; this is checked where states are closed, so
//! it holds for the desktop's pages, the API, MCP and the chat alike. A stay asks anew: after
//! rework, the step wants its artifacts again.
//!
//! When the step closes, what was handed in is recorded in the item's variables as
//! `<node id>.evidence`, one entry per artifact with its `role` (the name), `document_id`,
//! `sha256` and `verified: bytes` for a file, or its `locator` and `verified: citation` for a link.
//! That is the shape a command's result contract leaves, so a condition written against a step
//! done by hand still reads when the step is given a command whose contract names the same roles.
//!
//! A step can also ask the person to confirm a statement (`type: confirm`) or to type a short
//! answer (`type: text`). These come with the close itself (`answers` of state_close), are checked
//! in the same place, and are kept as `<node id>.answers.<name>`: `true`, or the text.
//!
//! A step whose command waits to be started by hand (`run` with `trigger: manual`) can ask for
//! artifacts too: the person hands them in while it waits, starting it is refused until they are
//! there, and the command is given them as files and decides. What it was given is kept as
//! `<node id>.handed`. While the command is queued or running nothing is handed in or taken back;
//! once it has failed, another file can be, and running it again gives it that one.
//!
//! A later step that names an artifact in `data.uses` is shown the latest one of that name: handed
//! in by a person, or left as evidence of that role by an accepted result. When that step runs a
//! command, the command is given those artifacts as files (`given`, and the worker's `$TG_GIVEN`).

use rusqlite::{OptionalExtension, Transaction, params};
use serde_json::{Map, Value, json};

use crate::db::{self, Document, Item, Visit};
use crate::error::{AppError, Result};
use crate::model::{Ask, AskType, Graph, Node};

/// The documents handed in during one stay in a step, oldest first.
pub fn handed_in(tx: &Transaction, visit_id: &str) -> Result<Vec<Document>> {
    let mut stmt = tx.prepare(&format!(
        "SELECT {} FROM documents WHERE visit_id = ?1 AND ask IS NOT NULL ORDER BY created_at, rowid",
        db::DOCUMENT_COLS
    ))?;
    let rows = stmt.query_map([visit_id], db::document_from_row)?.collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows)
}

/// How a hand-in reads in the item's variables: an evidence entry, as a result contract leaves.
fn entry(doc: &Document) -> Value {
    let role = doc.ask.clone().unwrap_or_default();
    if doc.kind == "file" {
        json!({ "role": role, "document_id": doc.id, "sha256": doc.sha256, "name": doc.name, "verified": "bytes" })
    } else {
        json!({ "role": role, "document_id": doc.id, "locator": doc.url, "name": doc.name, "verified": "citation" })
    }
}

/// What a person closing a step leaves under the step's name.
#[derive(Default)]
pub struct Closing {
    /// What was handed in, as evidence entries in the order the step asks (several of one name
    /// in the order they came).
    pub evidence: Vec<Value>,
    /// What was confirmed and answered, by name.
    pub answers: Map<String, Value>,
}

fn named(a: &Ask) -> String {
    if a.description.is_empty() { format!("'{}'", a.name) } else { format!("'{}' ({})", a.name, a.description) }
}

/// A person is closing `visit`: every artifact its step requires must have been handed in during
/// this stay, and every statement and question it requires confirmed or answered in `answers`.
pub fn closing(tx: &Transaction, node: &Node, visit: &Visit, answers: &Map<String, Value>) -> Result<Closing> {
    let asks = node.asks();
    if let Some(unknown) = answers.keys().find(|k| !asks.iter().any(|a| !a.kind.is_artifact() && a.name == **k)) {
        return Err(AppError::invalid(format!(
            "'{}' does not ask to confirm or answer '{unknown}'{}",
            visit.node_name,
            if asks.iter().any(|a| a.name == *unknown) { ": it is an artifact, handed in with document_add (ask)" } else { "" }
        )));
    }
    if asks.is_empty() {
        return Ok(Closing::default());
    }
    let docs = handed_in(tx, &visit.id)?;
    let missing: Vec<String> = asks
        .iter()
        .filter(|a| a.kind.is_artifact() && a.required && !docs.iter().any(|d| d.ask.as_deref() == Some(a.name.as_str())))
        .map(named)
        .collect();
    if !missing.is_empty() {
        return Err(AppError::conflict(format!(
            "'{}' asks for {} before it is closed: hand {} in first (document_add with item_id and ask)",
            visit.node_name,
            missing.join(", "),
            if missing.len() == 1 { "it" } else { "them" }
        )));
    }
    let mut out = Closing::default();
    for ask in &asks {
        let given = answers.get(&ask.name);
        match ask.kind {
            AskType::Artifact => {
                out.evidence.extend(docs.iter().filter(|d| d.ask.as_deref() == Some(ask.name.as_str())).map(entry));
            }
            AskType::Confirm => match given {
                Some(Value::Bool(true)) => {
                    out.answers.insert(ask.name.clone(), json!(true));
                }
                Some(Value::Bool(false)) | None if !ask.required => {}
                Some(Value::Bool(false)) | None => {
                    return Err(AppError::conflict(format!(
                        "'{}' asks to confirm {} before it is closed: close it with answers {{ \"{}\": true }} once that is so",
                        visit.node_name,
                        named(ask),
                        ask.name
                    )));
                }
                Some(other) => {
                    return Err(AppError::invalid(format!("'{}' is confirmed with true, not with {other}", ask.name)));
                }
            },
            AskType::Text => match given {
                Some(Value::String(text)) if !text.trim().is_empty() => {
                    if text.len() > 4000 {
                        return Err(AppError::invalid(format!("the answer to '{}' is longer than 4,000 bytes", ask.name)));
                    }
                    out.answers.insert(ask.name.clone(), json!(text.trim()));
                }
                Some(Value::String(_)) | None if !ask.required => {}
                Some(Value::String(_)) | None => {
                    return Err(AppError::conflict(format!(
                        "'{}' asks for {} before it is closed: close it with answers {{ \"{}\": \"...\" }}",
                        visit.node_name,
                        named(ask),
                        ask.name
                    )));
                }
                Some(other) => {
                    return Err(AppError::invalid(format!("the answer to '{}' is a text, not {other}", ask.name)));
                }
            },
        }
    }
    Ok(out)
}

/// Where a document handed in as `ask` goes: the open stay of this item in a step that asks for it.
/// `node` narrows it to one step (id or name) when several open ones ask for the same name.
pub fn target(
    tx: &Transaction,
    item: &Item,
    graph: &Graph,
    ask: &str,
    node: Option<&str>,
    visit_id: Option<&str>,
) -> Result<Visit> {
    let asking =
        |v: &Visit| graph.node(&v.node_id).is_some_and(|n| n.asks().iter().any(|a| a.kind.is_artifact() && a.name == ask));
    let open: Vec<Visit> = db::open_visits(tx, &item.id)?
        .into_iter()
        .filter(|v| v.status == "active" || v.status == "pending")
        .filter(|v| visit_id.is_none_or(|id| v.id == id))
        .filter(|v| node.is_none_or(|n| v.node_id == n || v.node_name.eq_ignore_ascii_case(n)))
        .filter(asking)
        .collect();
    match open.as_slice() {
        [one] => {
            if let Some(node) = graph.node(&one.node_id)
                && let Some(why) = open_for_hand_in(tx, node, one)?
            {
                return Err(AppError::conflict(why));
            }
            Ok(one.clone())
        }
        [] => Err(AppError::conflict(format!(
            "no open step of '{}' asks for '{ask}'{}: an artifact is handed in while the step that asks for it is open",
            item.name,
            match (node, visit_id) {
                (Some(n), _) => format!(" at '{n}'"),
                (None, Some(v)) => format!(" in the state '{v}'"),
                (None, None) => String::new(),
            }
        ))),
        many => Err(AppError::invalid(format!(
            "several open steps of '{}' ask for '{ask}' ({}): name one with node_id or visit_id",
            item.name,
            many.iter().map(|v| v.node_name.as_str()).collect::<Vec<_>>().join(", ")
        ))),
    }
}

/// A document as the pages show it beside a step.
fn shown(doc: &Document) -> Value {
    json!({
        "id": doc.id, "name": doc.name, "kind": doc.kind, "url": doc.url, "size": doc.size, "sha256": doc.sha256,
        "media_type": doc.media_type, "author": doc.author, "created_at": doc.created_at,
    })
}

/// What an open step asks for, each with what was handed in for it during this stay.
pub fn asked(tx: &Transaction, node: &Node, visit: &Visit) -> Result<Vec<Value>> {
    let asks = node.asks();
    if asks.is_empty() {
        return Ok(Vec::new());
    }
    let docs = handed_in(tx, &visit.id)?;
    Ok(asks
        .iter()
        .map(|a| {
            let mine: Vec<Value> = docs.iter().filter(|d| d.ask.as_deref() == Some(a.name.as_str())).map(shown).collect();
            json!({ "name": a.name, "type": a.kind.as_str(), "description": a.description, "required": a.required, "documents": mine })
        })
        .collect())
}

/// The latest artifact of an item under `name`: handed in by a person at a step that asked for it,
/// or left as evidence of that role by an accepted result. With the step it came from.
pub fn latest(tx: &Transaction, item_id: &str, name: &str) -> Result<Option<Value>> {
    let found: Option<(String, Option<String>, String)> = tx
        .query_row(
            "SELECT id, node_id, created_at FROM (
                 SELECT d.id AS id, d.node_id AS node_id, d.created_at AS created_at, d.rowid AS n
                   FROM documents d WHERE d.item_id = ?1 AND d.ask = ?2
                 UNION ALL
                 SELECT e.document_id, e.node_id, e.created_at, 0
                   FROM evidence e
                  WHERE e.item_id = ?1 AND e.role = ?2 AND e.document_id IS NOT NULL AND e.kind IN ('result', 'external_result'))
              ORDER BY created_at DESC, n DESC LIMIT 1",
            params![item_id, name],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()?;
    let Some((document_id, node_id, at)) = found else { return Ok(None) };
    let doc = db::load_document(tx, &document_id)?;
    let node_name: Option<String> = match &doc.visit_id {
        Some(v) => tx.query_row("SELECT node_name FROM visits WHERE id = ?1", [v], |r| r.get(0)).optional()?,
        None => None,
    };
    let mut out = shown(&doc);
    out["node_id"] = json!(node_id);
    out["node_name"] = json!(node_name);
    out["at"] = json!(at);
    Ok(Some(out))
}

/// What a command is given as files when its job is queued: the latest artifact of each name its
/// step `uses`. The list is frozen in the job (`spec.given`) with each document and its SHA-256,
/// so every attempt of the job gets the same bytes and the job says which ones. A file has
/// `file` (its name), `sha256` and `size`; a link has `locator` and is given as its address only.
pub fn given(tx: &Transaction, item_id: &str, node: &Node, visit: &Visit) -> Result<Vec<Value>> {
    let mut out = Vec::new();
    for name in node.uses() {
        let Some(doc) = latest(tx, item_id, &name)? else { continue };
        let mut one = json!({ "name": name, "document_id": doc["id"], "from": doc["node_id"] });
        if doc["kind"] == "file" {
            one["file"] = doc["name"].clone();
            one["sha256"] = doc["sha256"].clone();
            one["size"] = doc["size"].clone();
        } else {
            one["locator"] = doc["url"].clone();
        }
        out.push(one);
    }
    // What was handed in to this stay for the command to check, oldest first: the latest of a
    // name is the one `$TG_GIVEN_<NAME>` names.
    if node.checks_hand_ins() {
        for doc in handed_in(tx, &visit.id)?.into_iter().filter(|d| d.kind == "file") {
            out.push(json!({
                "name": doc.ask, "document_id": doc.id, "from": node.id, "handed": true,
                "file": doc.name, "sha256": doc.sha256, "size": doc.size,
            }));
        }
    }
    Ok(out)
}

/// A person is starting `visit`, whose step has a command that checks what is handed in: every
/// artifact it requires must be there.
pub fn starting(tx: &Transaction, node: &Node, visit: &Visit) -> Result<()> {
    if !node.checks_hand_ins() {
        return Ok(());
    }
    let docs = handed_in(tx, &visit.id)?;
    let missing: Vec<String> = node
        .asks()
        .iter()
        .filter(|a| a.required && !docs.iter().any(|d| d.ask.as_deref() == Some(a.name.as_str())))
        .map(named)
        .collect();
    if missing.is_empty() {
        return Ok(());
    }
    Err(AppError::conflict(format!(
        "'{}' asks for {} before its command runs: hand {} in first (document_add with item_id and ask)",
        visit.node_name,
        missing.join(", "),
        if missing.len() == 1 { "it" } else { "them" }
    )))
}

/// Whether what `visit` asks for can be handed in or taken back now. A step a person closes takes
/// it while it is open. A step whose command checks it takes it while it waits to be started, and
/// again once its command has failed, to be run again on what is handed in then: never while the
/// command is queued or running, which was given the files as they were.
pub fn open_for_hand_in(tx: &Transaction, node: &Node, visit: &Visit) -> Result<Option<String>> {
    if !node.checks_hand_ins() || visit.status == "pending" {
        return Ok(None);
    }
    let busy: i64 = tx.query_row(
        "SELECT COUNT(*) FROM jobs WHERE visit_id = ?1 AND kind = 'command' AND status IN ('queued', 'claimed', 'running')",
        [&visit.id],
        |r| r.get(0),
    )?;
    Ok((busy > 0).then(|| {
        format!(
            "'{}' is being checked by its command, which was given what was handed in: it takes another file once that has ended",
            visit.node_name
        )
    }))
}

/// What an open step uses of what was handed in before it: per name, the latest one, or nothing yet.
pub fn used(tx: &Transaction, item_id: &str, node: &Node) -> Result<Vec<Value>> {
    node.uses().iter().map(|name| Ok(json!({ "name": name, "document": latest(tx, item_id, name)? }))).collect()
}

/// Every artifact of an item, newest first: what people handed in, with the step and the name.
pub fn of_item(tx: &Transaction, item_id: &str) -> Result<Vec<Value>> {
    let mut stmt = tx.prepare(&format!(
        "SELECT {} FROM documents WHERE item_id = ?1 AND ask IS NOT NULL ORDER BY created_at DESC, rowid DESC",
        db::DOCUMENT_COLS
    ))?;
    let docs = stmt.query_map([item_id], db::document_from_row)?.collect::<rusqlite::Result<Vec<_>>>()?;
    let mut out = Vec::new();
    for doc in docs {
        let node_name: Option<String> = match &doc.visit_id {
            Some(v) => tx.query_row("SELECT node_name FROM visits WHERE id = ?1", [v], |r| r.get(0)).optional()?,
            None => None,
        };
        let mut one = shown(&doc);
        one["ask"] = json!(doc.ask);
        one["node_id"] = json!(doc.node_id);
        one["node_name"] = json!(node_name);
        one["visit_id"] = json!(doc.visit_id);
        out.push(one);
    }
    Ok(out)
}
