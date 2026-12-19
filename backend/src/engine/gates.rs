//! Strict processes: receipts, input versions, staleness, and the obligations that hold an item
//! back until they are met.
//!
//! A process is strict when it has mandatory actions (`data.mandatory: { accept, inputs }`). Each
//! result of a mandatory action, or of an action that `requires` one, is kept as a receipt with a
//! manifest of what it was worked out from: the versions of its declared inputs, the receipts it
//! depended on (through calls too) and the digest of the definitions it ran under. When an input
//! is replaced, every receipt worked out from an earlier version becomes stale, and so does every
//! receipt that depended on a stale one, in this item and in the items it called. Nothing is run
//! again by itself: a person revalidates (`item_revalidate`), which runs the action once more on
//! the current inputs and keeps the earlier receipts as history.
//!
//! The obligations are checked here, in the transaction that would move the item on:
//! - a node that `requires` mandatory actions is not entered (it waits, blocked) unless each has a
//!   current receipt with an accepted outcome, from its latest run;
//! - an end event is not reached unless every mandatory action on the route taken has one;
//! - a result worked out from inputs that changed in flight is kept, and does not move the item;
//! - a person can neither start nor close a blocked state; closing a mandatory action by hand
//!   leaves no receipt, so it satisfies nothing.

use std::collections::BTreeSet;

use rusqlite::{OptionalExtension, params};
use serde_json::{Value, json};

use super::{ENGINE, Run, set_meta};
use crate::db::{self, Item, Visit, new_id, now};
use crate::error::{AppError, Result};
use crate::model::{Graph, Node, Role, Trigger};
use crate::ops::Ctx;

/// A node a strict process holds to account when it is entered.
pub(super) fn guarded_entry(graph: &Graph, node: &Node) -> bool {
    (graph.is_strict() && (!node.requires().is_empty() || node.role() == Role::End))
        || (node.role() == Role::End && graph.has_termination())
}

/// A node whose results are kept as receipts.
pub(super) fn keeps_receipts(graph: &Graph, node: &Node) -> bool {
    graph.is_strict() && (node.mandatory().is_some() || !node.requires().is_empty())
}

fn digest(value: &Value) -> String {
    crate::snapshot::sha256_hex(crate::snapshot::canonical(value).as_bytes())
}

/// One receipt, as stored.
#[derive(Debug, Clone)]
pub struct Receipt {
    pub id: String,
    pub node_id: String,
    pub visit_id: String,
    pub outcome: String,
    pub accepted: bool,
    pub status: String,
    pub cause: String,
}

fn latest_receipt(ctx: &Ctx, item_id: &str, node_id: &str) -> Result<Option<Receipt>> {
    Ok(ctx
        .tx
        .query_row(
            "SELECT id, node_id, visit_id, outcome, accepted, status, cause FROM receipts
             WHERE item_id = ?1 AND node_id = ?2 ORDER BY created_at DESC, rowid DESC LIMIT 1",
            params![item_id, node_id],
            |r| {
                Ok(Receipt {
                    id: r.get(0)?,
                    node_id: r.get(1)?,
                    visit_id: r.get(2)?,
                    outcome: r.get(3)?,
                    accepted: r.get::<_, i64>(4)? != 0,
                    status: r.get(5)?,
                    cause: r.get(6)?,
                })
            },
        )
        .optional()?)
}

fn latest_visit(ctx: &Ctx, item_id: &str, node_id: &str) -> Result<Option<Visit>> {
    let id: Option<String> = ctx
        .tx
        .query_row(
            "SELECT id FROM visits WHERE item_id = ?1 AND node_id = ?2 ORDER BY seq DESC LIMIT 1",
            params![item_id, node_id],
            |r| r.get(0),
        )
        .optional()?;
    id.map(|id| db::load_visit(ctx.tx, &id)).transpose()
}

/// The version of an input of an item, recorded now if it never was.
fn input_version(ctx: &Ctx, item: &Item, name: &str) -> Result<i64> {
    let latest: Option<i64> = ctx
        .tx
        .query_row("SELECT MAX(version) FROM input_versions WHERE item_id = ?1 AND name = ?2", params![item.id, name], |r| {
            r.get(0)
        })
        .optional()?
        .flatten();
    if let Some(v) = latest {
        return Ok(v);
    }
    let value = item.variables.get(name).cloned().unwrap_or(Value::Null);
    ctx.tx.execute(
        "INSERT INTO input_versions (item_id, name, version, digest, set_at) VALUES (?1, ?2, 1, ?3, ?4)",
        params![item.id, name, digest(&value), now()],
    )?;
    Ok(1)
}

/// The item's variables were written: each declared input whose value changed gets a new version,
/// and what was worked out from an earlier one becomes stale.
pub fn inputs_changed(ctx: &Ctx, item: &Item, graph: &Graph) -> Result<()> {
    if !graph.is_strict() {
        return Ok(());
    }
    let names: BTreeSet<String> = graph.nodes.iter().filter_map(Node::mandatory).flat_map(|m| m.inputs).collect();
    for name in names {
        let value = item.variables.get(&name).cloned().unwrap_or(Value::Null);
        let now_digest = digest(&value);
        let latest: Option<(i64, String)> = ctx
            .tx
            .query_row(
                "SELECT version, digest FROM input_versions WHERE item_id = ?1 AND name = ?2 ORDER BY version DESC LIMIT 1",
                params![item.id, name],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        let version = match latest {
            Some((_, old)) if old == now_digest => continue,
            Some((v, _)) => v + 1,
            None => 1,
        };
        ctx.tx.execute(
            "INSERT INTO input_versions (item_id, name, version, digest, set_at) VALUES (?1, ?2, ?3, ?4, ?5)",
            params![item.id, name, version, now_digest, now()],
        )?;
        if version == 1 {
            continue;
        }
        let mut stmt = ctx.tx.prepare(
            "SELECT DISTINCT r.id FROM receipts r, json_each(r.manifest, '$.inputs') i
             WHERE r.status = 'current' AND json_extract(i.value, '$.item_id') = ?1
               AND json_extract(i.value, '$.name') = ?2 AND json_extract(i.value, '$.version') < ?3",
        )?;
        let hit: Vec<String> = stmt.query_map(params![item.id, name, version], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
        drop(stmt);
        let cause = format!("the input '{name}' of '{}' was replaced (now version {version})", item.name);
        mark_stale(ctx, hit.into_iter().map(|id| (id, cause.clone())).collect())?;
        hold_outdated(ctx)?;
    }
    Ok(())
}

/// Work not yet started on what is no longer current is not handed out: queued commands are
/// cancelled and pending external requests withdrawn, and their state is held until a person
/// revalidates it. Work already running goes on; its result is held when it comes.
fn hold_outdated(ctx: &Ctx) -> Result<()> {
    let mut stmt = ctx.tx.prepare(
        "SELECT v.id, json_extract(v.meta, '$.manifest') FROM visits v JOIN items i ON i.id = v.item_id
          WHERE v.status = 'active' AND i.status != 'completed' AND i.archived_at IS NULL
            AND json_extract(v.meta, '$.manifest') IS NOT NULL AND json_extract(v.meta, '$.blocked') IS NULL",
    )?;
    let open: Vec<(String, String)> = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<rusqlite::Result<_>>()?;
    drop(stmt);
    for (visit_id, manifest) in open {
        let Some(why) = outdated(ctx, &serde_json::from_str(&manifest).unwrap_or(Value::Null))? else { continue };
        let at = now();
        let why = format!("Not started: {why}. Revalidate the action (item_revalidate) to run it on the current inputs.");
        let jobs = ctx.tx.execute(
            "UPDATE jobs SET status = 'cancelled', finished_at = ?2, error = ?3 WHERE visit_id = ?1 AND status = 'queued'",
            params![visit_id, at, why],
        )?;
        let requests = ctx.tx.execute(
            "UPDATE external_requests SET status = 'withdrawn', finished_at = ?2, cancel_reason = ?3, cancel_requested_at = ?2,
                    updated_at = ?2
              WHERE visit_id = ?1 AND status = 'pending'",
            params![visit_id, at, why],
        )?;
        if jobs + requests > 0 {
            set_meta(ctx, &visit_id, |m| {
                m.insert("blocked".into(), json!([why]));
            })?;
        }
    }
    Ok(())
}

/// Marks receipts stale, and with them every current receipt that depended on one of them,
/// whatever item it belongs to.
fn mark_stale(ctx: &Ctx, seeds: Vec<(String, String)>) -> Result<()> {
    let mut todo = seeds;
    while let Some((id, cause)) = todo.pop() {
        let changed = ctx.tx.execute(
            "UPDATE receipts SET status = 'stale', cause = ?2, changed_at = ?3 WHERE id = ?1 AND status = 'current'",
            params![id, cause, now()],
        )?;
        if changed == 0 {
            continue;
        }
        let node: String = ctx.tx.query_row("SELECT node_id FROM receipts WHERE id = ?1", [&id], |r| r.get(0))?;
        // What rested on it, and what was let past it by a bypass that waived it.
        let mut stmt = ctx.tx.prepare(
            "SELECT DISTINCT r.id FROM receipts r, json_each(r.manifest, '$.upstream') u
             WHERE r.status = 'current' AND u.value = ?1
             UNION
             SELECT DISTINCT r.id FROM receipts r, json_each(r.manifest, '$.bypassed') b
             WHERE r.status = 'current' AND json_extract(b.value, '$.receipt_id') = ?1",
        )?;
        let dependents: Vec<String> = stmt.query_map([&id], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
        drop(stmt);
        for d in dependents {
            todo.push((d, format!("it depends on the result {id} of '{node}', which is stale: {cause}")));
        }
    }
    Ok(())
}

/// What a node's result is worked out from, as of now.
pub(super) fn manifest(ctx: &Ctx, item: &Item, node: &Node) -> Result<Value> {
    let mut inputs = Vec::new();
    if let Some(m) = node.mandatory() {
        for name in m.inputs {
            let version = input_version(ctx, item, &name)?;
            inputs.push(json!({ "item_id": item.id, "name": name, "version": version }));
        }
    }
    // The latest result of each required action, current or not: one that is not current makes
    // this one stale from the start, rather than quietly depend on nothing.
    let mut upstream = Vec::new();
    let mut missing = Vec::new();
    // A required action a person let the run past is named as such: this result rests on no proof
    // of it.
    let mut bypassed = Vec::new();
    for wanted in node.requires() {
        if let Some(b) = crate::bypass::holds_for_item(ctx, item, &wanted, "action")? {
            // The result it waived, if there was one: when that goes stale, so does this.
            let waived = latest_receipt(ctx, &item.id, &wanted)?.map(|r| r.id);
            bypassed.push(json!({ "node_id": wanted, "bypass_id": b, "receipt_id": waived }));
            continue;
        }
        match latest_receipt(ctx, &item.id, &wanted)? {
            Some(r) => upstream.push(json!(r.id)),
            None => missing.push(json!(wanted)),
        }
    }
    // Called by another item: what the calling state rests on counts too, as it stands now (a
    // revalidated caller gives a revalidated callee something current to rest on).
    if let Some(parent_visit) = &item.parent_visit_id
        && let Ok(visit) = db::load_visit(ctx.tx, parent_visit)
        && let Ok(parent) = db::load_item(ctx.tx, &visit.item_id)
    {
        let graph = crate::snapshot::graph_of_item(ctx.tx, &parent)?;
        if graph.is_strict()
            && let Some(call) = graph.node(&visit.node_id)
        {
            let called_with = manifest(ctx, &parent, call)?;
            for key in ["inputs", "upstream", "missing", "bypassed"] {
                let list = called_with[key].as_array().cloned().unwrap_or_default();
                match key {
                    "inputs" => inputs.extend(list),
                    "upstream" => upstream.extend(list),
                    "bypassed" => bypassed.extend(list),
                    _ => missing.extend(list),
                }
            }
        }
    }
    let snapshot = match &item.snapshot_id {
        Some(id) => Some(crate::snapshot::manifest(ctx.tx, id)?.0),
        None => None,
    };
    let mut out = json!({ "inputs": inputs, "upstream": upstream, "missing": missing, "snapshot": snapshot });
    if !bypassed.is_empty() {
        out["bypassed"] = json!(bypassed);
    }
    Ok(out)
}

/// The fingerprint of a manifest, from content only: the digest of each input's value, the
/// fingerprints of the results it rests on, the digest of the definitions. The same inputs give
/// the same fingerprint, whatever item or run they belong to.
fn fingerprint(ctx: &Ctx, manifest: &Value) -> Result<String> {
    let mut inputs = Vec::new();
    for input in manifest["inputs"].as_array().into_iter().flatten() {
        let value: Option<String> = ctx
            .tx
            .query_row(
                "SELECT digest FROM input_versions WHERE item_id = ?1 AND name = ?2 AND version = ?3",
                params![input["item_id"].as_str(), input["name"].as_str(), input["version"].as_i64()],
                |r| r.get(0),
            )
            .optional()?;
        inputs.push(json!([input["name"], value]));
    }
    inputs.sort_by_key(|i| i.to_string());
    let mut upstream = Vec::new();
    for id in manifest["upstream"].as_array().into_iter().flatten().filter_map(Value::as_str) {
        let f: Option<String> =
            ctx.tx.query_row("SELECT fingerprint FROM receipts WHERE id = ?1", [id], |r| r.get(0)).optional()?;
        upstream.push(json!(f));
    }
    upstream.sort_by_key(|u| u.to_string());
    let mut content =
        json!({ "inputs": inputs, "upstream": upstream, "missing": manifest["missing"], "snapshot": manifest["snapshot"] });
    // A result resting on a bypass is not the result resting on proof (and without one, the
    // fingerprint is what it always was).
    if let Some(b) = manifest.get("bypassed") {
        content["bypassed"] = b.clone();
    }
    Ok(digest(&content))
}

/// Why a manifest no longer holds, if it does not.
fn outdated(ctx: &Ctx, manifest: &Value) -> Result<Option<String>> {
    for input in manifest["inputs"].as_array().into_iter().flatten() {
        let (item_id, name) = (input["item_id"].as_str().unwrap_or_default(), input["name"].as_str().unwrap_or_default());
        let latest: i64 = ctx.tx.query_row(
            "SELECT COALESCE(MAX(version), 0) FROM input_versions WHERE item_id = ?1 AND name = ?2",
            params![item_id, name],
            |r| r.get(0),
        )?;
        let used = input["version"].as_i64().unwrap_or(0);
        if latest > used {
            return Ok(Some(format!("the input '{name}' was replaced while it ran (version {used} → {latest})")));
        }
    }
    if let Some(node) = manifest["missing"].as_array().and_then(|m| m.first()).and_then(Value::as_str) {
        return Ok(Some(format!("'{node}', which it requires, has no result")));
    }
    // A requirement a person let it past holds only as long as the bypass does.
    for b in manifest["bypassed"].as_array().into_iter().flatten() {
        let (id, node) = (b["bypass_id"].as_str().unwrap_or_default(), b["node_id"].as_str().unwrap_or_default());
        let item: Option<(String, String)> = ctx
            .tx
            .query_row("SELECT item_id, kind FROM bypasses WHERE id = ?1", [id], |r| Ok((r.get(0)?, r.get(1)?)))
            .optional()?;
        let still = match item {
            Some((item, kind)) => {
                crate::bypass::holds_for_item(ctx, &db::load_item(ctx.tx, &item)?, node, &kind)?.as_deref() == Some(id)
            }
            None => false,
        };
        if !still {
            return Ok(Some(format!("the bypass {id} of '{node}' it was let past on no longer holds")));
        }
    }
    for id in manifest["upstream"].as_array().into_iter().flatten().filter_map(Value::as_str) {
        let row: Option<(String, String, String)> = ctx
            .tx
            .query_row("SELECT status, cause, node_id FROM receipts WHERE id = ?1", [id], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?))
            })
            .optional()?;
        match row {
            Some((status, _, _)) if status == "current" => {}
            Some((status, cause, node)) => {
                return Ok(Some(format!(
                    "the result {id} of '{node}' it was worked out from is {status}{}",
                    if cause.is_empty() { String::new() } else { format!(" ({cause})") }
                )));
            }
            None => return Ok(Some(format!("the result {id} it was worked out from does not exist"))),
        }
    }
    Ok(None)
}

/// Keeps the result of a run as a receipt. Returns why the run may not move the item on, when
/// what it was worked out from changed while it ran.
pub(super) fn record_receipt(ctx: &Ctx, item: &Item, visit_id: &str, node: &Node, result: &Value) -> Result<Option<String>> {
    let visit = db::load_visit(ctx.tx, visit_id)?;
    // A call's work is the called item's, proven there on its own; what the call itself rests on
    // is judged as it stands when the called item returns.
    let manifest = match visit.meta.get("manifest") {
        Some(m) if node.called_process().is_none() => m.clone(),
        _ => manifest(ctx, item, node)?,
    };
    // Receipts depend only on receipts that exist already: there is no cycle between them.
    for id in manifest["upstream"].as_array().into_iter().flatten().filter_map(Value::as_str) {
        let exists: bool = ctx.tx.query_row("SELECT COUNT(*) > 0 FROM receipts WHERE id = ?1", [id], |r| r.get(0))?;
        if !exists {
            return Err(AppError::Internal(format!("a manifest names the receipt {id}, which does not exist")));
        }
    }
    let outcome = result
        .get("outcome")
        .and_then(Value::as_str)
        .map(str::to_string)
        .unwrap_or_else(|| if result.get("ok") == Some(&json!(true)) { "ok".into() } else { String::new() });
    let accepted = node.mandatory().is_none_or(|m| m.accept.contains(&outcome));
    let stale = outdated(ctx, &manifest)?;
    // The fingerprint covers what the result was worked out from; the result itself, and the
    // evidence it cites, are kept by digest.
    let fingerprint = fingerprint(ctx, &manifest)?;
    let evidence: Vec<Value> = result["evidence"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|e| json!({ "role": e["role"], "sha256": e["sha256"], "locator": e.get("locator").or(e.get("document_id")) }))
        .collect();
    let mut manifest = manifest;
    if let Some(m) = manifest.as_object_mut() {
        m.insert("result".into(), json!(digest(result)));
        m.insert("evidence".into(), json!(evidence));
    }
    if stale.is_none() {
        ctx.tx.execute(
            "UPDATE receipts SET status = 'superseded', cause = 'a later run', changed_at = ?3
             WHERE item_id = ?1 AND node_id = ?2 AND status = 'current'",
            params![item.id, node.id, now()],
        )?;
    }
    ctx.tx.execute(
        "INSERT INTO receipts (id, item_id, node_id, visit_id, job_id, operation_id, outcome, accepted, manifest, fingerprint,
                               status, cause, changed_at, created_at)
         VALUES (?1, ?2, ?3, ?4,
                 (SELECT id FROM jobs WHERE visit_id = ?4 AND node_id = ?3 AND kind = 'command' ORDER BY created_at DESC LIMIT 1),
                 ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?12)",
        params![
            new_id("rcp"),
            item.id,
            node.id,
            visit.id,
            result.get("operation_id").and_then(Value::as_str),
            outcome,
            accepted,
            manifest.to_string(),
            fingerprint,
            if stale.is_some() { "stale" } else { "current" },
            stale.clone().unwrap_or_default(),
            now()
        ],
    )?;
    Ok(stale.map(|why| {
        format!(
            "The result of '{}' was kept as history but not used: {why}. Revalidate the action (item_revalidate) to run it on the current inputs.",
            node.label()
        )
    }))
}

/// One thing that holds a run back: the step it is about (what a bypass names), the kind of proof
/// that step lacks (`action`: a result; `progress`: units its loop left unresolved), and why.
#[derive(Debug, Clone)]
pub struct Unmet {
    pub step: String,
    pub kind: &'static str,
    pub why: String,
}

impl Unmet {
    pub(super) fn action(step: &str, why: String) -> Unmet {
        Unmet { step: step.to_string(), kind: "action", why }
    }
    pub(super) fn progress(step: &str, why: String) -> Unmet {
        Unmet { step: step.to_string(), kind: "progress", why }
    }
}

fn texts(unmet: Vec<Unmet>) -> Vec<String> {
    unmet.into_iter().map(|u| u.why).collect()
}

/// Why a node may not be entered (or a state of it started or closed) now; empty when it may.
pub fn unmet(ctx: &Ctx, item: &Item, graph: &Graph, node: &Node) -> Result<Vec<String>> {
    Ok(texts(unmet_steps(ctx, item, graph, node)?))
}

/// What a step stands on now: its latest run and latest result. An approved bypass waives exactly
/// this, and no longer holds once it changes (the step ran again, or its result moved on).
pub(crate) fn standing(ctx: &Ctx, item_id: &str, node_id: &str) -> Result<Value> {
    let visit = latest_visit(ctx, item_id, node_id)?.map(|v| v.id);
    let receipt = latest_receipt(ctx, item_id, node_id)?;
    Ok(json!({
        "visit_id": visit,
        "receipt_id": receipt.as_ref().map(|r| r.id.clone()),
        "receipt_status": receipt.as_ref().map(|r| r.status.clone()),
    }))
}

/// Everything that holds a run back now, each with the step it is about: states waiting on what
/// they require, results held back, loops their progress check stopped, an end its obligations
/// keep from being reached, and a run whose last state closed without the proof it owes.
pub fn holding(ctx: &Ctx, item: &Item, graph: &Graph) -> Result<Vec<Unmet>> {
    let mut out: Vec<Unmet> = Vec::new();
    if item.status != "in_progress" {
        return Ok(out);
    }
    let add = |u: Unmet, out: &mut Vec<Unmet>| {
        if !out.iter().any(|o| o.step == u.step && o.kind == u.kind) {
            out.push(u);
        }
    };
    for v in db::open_visits(ctx.tx, &item.id)? {
        let Some(node) = graph.node(&v.node_id) else { continue };
        if v.meta.get("progress_paused").is_some() {
            let detail = v.meta["progress_paused"]["detail"].as_str().unwrap_or("its progress check stopped it");
            add(Unmet::progress(&node.id, format!("the loop of '{}' is paused: {detail}", node.label())), &mut out);
        }
        let Some(blocked) = v.meta.get("blocked") else { continue };
        if v.meta.get("work_done").is_some() {
            let why: Vec<&str> = blocked.as_array().into_iter().flatten().filter_map(Value::as_str).collect();
            add(Unmet::action(&node.id, format!("the result of '{}' is held back: {}", node.label(), why.join("; "))), &mut out);
        } else {
            for u in unmet_steps(ctx, item, graph, node)? {
                add(u, &mut out);
            }
        }
    }
    if item.metadata.get("unfinished").is_some() {
        for u in completion_steps(ctx, item, graph)? {
            add(u, &mut out);
        }
    }
    Ok(out)
}

/// [`unmet`], each reason with the step it is about. A step an approved bypass lets the run past
/// holds nothing back.
pub fn unmet_steps(ctx: &Ctx, item: &Item, graph: &Graph, node: &Node) -> Result<Vec<Unmet>> {
    let mut reasons = Vec::new();
    // A loop that still counts unresolved units does not end, strict process or not.
    if node.role() == Role::End && graph.has_termination() {
        reasons.extend(super::progress::unfinished(ctx, item, graph, Some(node))?);
    }
    if !graph.is_strict() {
        return Ok(reasons);
    }
    let wanted = node.requires();
    if node.role() == Role::End {
        reasons.extend(route_unproven(ctx, item, graph, node.event_type() == "terminate", &wanted)?);
    }
    for id in wanted {
        if crate::bypass::holds(ctx, item, graph, &id, "action")?.is_some() {
            continue;
        }
        let label = graph.node(&id).map(Node::label).unwrap_or_else(|| id.clone());
        let last_run = latest_visit(ctx, &item.id, &id)?;
        let Some(last_run) = last_run else {
            reasons.push(Unmet::action(&id, format!("'{label}' has not run")));
            continue;
        };
        let why = match latest_receipt(ctx, &item.id, &id)? {
            None => Some(format!("'{label}' has no accepted result (closed by hand, cancelled or still running)")),
            Some(r) if r.visit_id != last_run.id => {
                Some(format!("the last run of '{label}' left no accepted result (closed by hand, cancelled or still running)"))
            }
            Some(r) if r.status != "current" => Some(format!("the result of '{label}' is {}: {}", r.status, r.cause)),
            Some(r) if !r.accepted => Some(format!("'{label}' ended '{}', which is not one of its accepted outcomes", r.outcome)),
            Some(_) => None,
        };
        reasons.extend(why.map(|w| Unmet::action(&id, w)));
    }
    Ok(reasons)
}

/// What an end event finds unproven on the route the item took. Each mandatory action it went
/// through ended with a result of its own, current (an outcome its contract routes elsewhere is a
/// result too); not closed by hand, cut off by an event, a sub-process or a person, nor stale. Each
/// strict process it called completed by its own end, with nothing stale. A terminate end, which
/// cuts off what is still open, also finds open mandatory actions.
/// What keeps an item that has nothing left open from completing: the same as an end event, for
/// a path that ended where no end event looks (a condition that held for no flow, for instance).
pub(super) fn completion_unproven(ctx: &Ctx, item: &Item, graph: &Graph) -> Result<Vec<String>> {
    Ok(texts(completion_steps(ctx, item, graph)?))
}

/// [`completion_unproven`], each reason with the step it is about.
pub fn completion_steps(ctx: &Ctx, item: &Item, graph: &Graph) -> Result<Vec<Unmet>> {
    let mut reasons = Vec::new();
    if graph.has_termination() {
        reasons.extend(super::progress::unfinished(ctx, item, graph, None)?);
    }
    if graph.is_strict() {
        reasons.extend(route_unproven(ctx, item, graph, false, &[])?);
    }
    Ok(reasons)
}

fn route_unproven(ctx: &Ctx, item: &Item, graph: &Graph, terminates: bool, skip: &[String]) -> Result<Vec<Unmet>> {
    let mut reasons = Vec::new();
    for m in graph.nodes.iter().filter(|n| n.mandatory().is_some() && !skip.contains(&n.id)) {
        let Some(last) = latest_visit(ctx, &item.id, &m.id)? else { continue };
        if crate::bypass::holds(ctx, item, graph, &m.id, "action")?.is_some() {
            continue;
        }
        if last.status != "closed" {
            if last.meta.get("revalidation").is_some() {
                // Its last real run is being proven again: nothing to go on until that result is in.
                reasons.push(Unmet::action(&m.id, format!("'{}' is being run again; its result is not in yet", m.label())));
            } else if terminates {
                reasons.push(Unmet::action(&m.id, format!("'{}' is still open, and the end would cut it off", m.label())));
            }
            continue;
        }
        let why = match latest_receipt(ctx, &item.id, &m.id)?.filter(|r| r.visit_id == last.id) {
            Some(r) if r.status == "stale" => Some(format!("the result of '{}' is stale: {}", m.label(), r.cause)),
            Some(_) => None,
            None if last.meta.get("by_hand").is_some() => {
                Some(format!("'{}' was closed by hand, which proves nothing", m.label()))
            }
            None => Some(format!("the last run of '{}' ended without a result (it was interrupted)", m.label())),
        };
        reasons.extend(why.map(|w| Unmet::action(&m.id, w)));
    }
    for call in graph.nodes.iter().filter(|n| n.called_process().is_some()) {
        let Some(last) = latest_visit(ctx, &item.id, &call.id)? else { continue };
        if crate::bypass::holds(ctx, item, graph, &call.id, "action")?.is_some() {
            continue;
        }
        if last.status != "closed" {
            continue;
        }
        // The run it called: still linked to it, or cut off from it when the call was closed by
        // hand or interrupted (the call keeps its id).
        let mut stmt = ctx.tx.prepare("SELECT id FROM items WHERE parent_visit_id = ?1")?;
        let mut children: Vec<String> = stmt.query_map([&last.id], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
        drop(stmt);
        let called = last.meta_str("child_item");
        if !called.is_empty() && !children.iter().any(|c| c == called) {
            children.push(called.to_string());
        }
        for child_id in children {
            let child = db::load_item(ctx.tx, &child_id)?;
            let child_graph = crate::snapshot::graph_of_item(ctx.tx, &child)?;
            if !child_graph.is_strict() {
                continue;
            }
            if child.status != "completed" || !child.outcome.is_empty() {
                reasons.push(Unmet::action(
                    &call.id,
                    format!("'{}', called by '{}', did not reach its end with its mandatory checks", child.name, call.label()),
                ));
                continue;
            }
            let stale: Option<String> = ctx
                .tx
                .query_row(
                    "SELECT node_id FROM receipts r WHERE item_id = ?1 AND status = 'stale'
                       AND NOT EXISTS (SELECT 1 FROM receipts l WHERE l.item_id = r.item_id AND l.node_id = r.node_id
                                         AND (l.created_at > r.created_at OR (l.created_at = r.created_at AND l.rowid > r.rowid)))
                     LIMIT 1",
                    [&child.id],
                    |r| r.get(0),
                )
                .optional()?;
            if let Some(node) = stale {
                reasons.push(Unmet::action(
                    &call.id,
                    format!("the result of '{node}' in '{}', called by '{}', is stale", child.name, call.label()),
                ));
            }
        }
    }
    Ok(reasons)
}

fn blocked_text(reasons: &[String]) -> String {
    format!("Blocked by mandatory checks: {}.", reasons.join("; "))
}

impl Run<'_> {
    /// Where a strict process would enter a node: whether it waits, blocked, and why.
    pub(super) fn gate_entry(&mut self, node: &Node, meta: &mut Value) -> Result<bool> {
        if !guarded_entry(self.graph, node) {
            return Ok(false);
        }
        let reasons = unmet(self.ctx, self.item, self.graph, node)?;
        if reasons.is_empty() {
            return Ok(false);
        }
        if let Some(m) = meta.as_object_mut() {
            m.insert("blocked".into(), json!(reasons));
        }
        Ok(true)
    }

    /// When a state starts its work: what its result will be worked out from.
    pub(super) fn gate_manifest(&mut self, visit_id: &str, node: &Node) -> Result<()> {
        if !keeps_receipts(self.graph, node) {
            return Ok(());
        }
        let manifest = manifest(self.ctx, self.item, node)?;
        set_meta(self.ctx, visit_id, |m| {
            m.insert("manifest".into(), manifest);
        })
    }

    /// After a result is stored: kept as a receipt; held back when it was worked out from what
    /// changed meanwhile.
    pub(super) fn gate_result(&mut self, visit: &Visit, node: &Node, result: &Value) -> Result<()> {
        if !keeps_receipts(self.graph, node) {
            return Ok(());
        }
        // What a person enters when closing a state by hand is no result of a run: no receipt.
        if result.get("manual") == Some(&json!(true)) || self.visit(&visit.id)?.meta.get("by_hand").is_some() {
            return Ok(());
        }
        if let Some(why) = record_receipt(self.ctx, self.item, &visit.id, node, result)? {
            set_meta(self.ctx, &visit.id, |m| {
                m.insert("blocked".into(), json!([why]));
                m.insert("work_done".into(), json!(true));
            })?;
        }
        Ok(())
    }

    /// Whether a state holds the item back: its result was not used, or it is a revalidation
    /// run, which closes without moving the item.
    pub(super) fn gate_finish(&mut self, visit_id: &str) -> Result<bool> {
        if !self.graph.is_strict() {
            return Ok(false);
        }
        let visit = self.visit(visit_id)?;
        if visit.meta.get("revalidation").is_some() {
            self.close(&visit.id, &[], ENGINE)?;
            return Ok(true);
        }
        // A result held back (worked out from what changed meanwhile) that a person let past.
        if visit.meta.get("blocked").is_some()
            && visit.meta.get("work_done").is_some()
            && let Some(bypass) = crate::bypass::holds(self.ctx, self.item, self.graph, &visit.node_id, "action")?
        {
            set_meta(self.ctx, &visit.id, |m| {
                m.remove("blocked");
                m.insert("bypassed".into(), json!(bypass));
            })?;
            return Ok(false);
        }
        Ok(visit.meta.get("blocked").is_some())
    }

    /// States that waited, blocked, start when what held them back is met.
    pub(super) fn release(&mut self) -> Result<()> {
        if !self.graph.is_strict() && !self.graph.has_termination() {
            return Ok(());
        }
        let blocked: Vec<Visit> = db::open_visits(self.ctx.tx, &self.item.id)?
            .into_iter()
            .filter(|v| v.status == "pending" && v.meta.get("blocked").is_some())
            .collect();
        for visit in blocked {
            let Some(node) = self.graph.node(&visit.node_id) else { continue };
            let reasons = unmet(self.ctx, self.item, self.graph, node)?;
            if !reasons.is_empty() {
                set_meta(self.ctx, &visit.id, |m| {
                    m.insert("blocked".into(), json!(reasons));
                })?;
                continue;
            }
            set_meta(self.ctx, &visit.id, |m| {
                m.remove("blocked");
            })?;
            if node.trigger() != Trigger::Manual {
                self.ctx.tx.execute(
                    "UPDATE visits SET status = 'active', started_at = ?2, started_by = 'automatic' WHERE id = ?1",
                    params![visit.id, now()],
                )?;
                self.activate(&visit.id, node)?;
            }
        }
        Ok(())
    }

    /// Runs a mandatory action once more on the current inputs, at a person's request.
    fn revalidate(&mut self, node: &Node, actor: &str, reason: &str) -> Result<()> {
        let last = latest_visit(self.ctx, &self.item.id, &node.id)?.ok_or_else(|| {
            AppError::conflict(format!("'{}' has not run for this item: there is nothing to revalidate", node.label()))
        })?;
        let first = unmet(self.ctx, self.item, self.graph, node)?;
        if !first.is_empty() {
            return Err(AppError::conflict(format!(
                "'{}' rests on what is not proven: {}. Revalidate that first.",
                node.label(),
                first.join("; ")
            )));
        }
        let request = json!({ "actor": actor, "reason": reason, "at": now() });
        let busy: i64 = self.ctx.tx.query_row(
            "SELECT (SELECT COUNT(*) FROM jobs WHERE visit_id = ?1 AND status IN ('queued', 'running'))
                  + (SELECT COUNT(*) FROM external_requests WHERE visit_id = ?1 AND status IN ('pending', 'claimed', 'running', 'cancel_requested'))",
            [&last.id],
            |r| r.get(0),
        )?;
        match last.status.as_str() {
            "active" if busy > 0 => {
                Err(AppError::conflict(format!("'{}' is still running; its result is checked when it comes", node.label())))
            }
            "active" if last.meta.get("blocked").is_some() => {
                // Its result came from what changed meanwhile: the same state runs again.
                set_meta(self.ctx, &last.id, |m| {
                    m.remove("blocked");
                    m.remove("work_done");
                    m.remove("handed_on");
                    m.insert("revalidated".into(), request);
                })?;
                self.gate_manifest(&last.id, node)?;
                let fresh = self.visit(&last.id)?;
                self.begin_work(&fresh, node)
            }
            "active" | "waiting" => {
                Err(AppError::conflict(format!("'{}' is still running; its result is checked when it comes", node.label())))
            }
            "pending" => Err(AppError::conflict(format!("'{}' has not started yet", node.label()))),
            _ => {
                if latest_receipt(self.ctx, &self.item.id, &node.id)?
                    .is_some_and(|r| r.status == "current" && r.accepted && r.visit_id == last.id)
                {
                    return Err(AppError::conflict(format!(
                        "the result of '{}' is current and accepted: there is nothing to revalidate",
                        node.label()
                    )));
                }
                // The item has moved on: a run of its own, outside the flow, whose receipt replaces
                // the stale one. Nothing that already happened is undone or run again by itself.
                let id = self.insert_visit(
                    node,
                    None,
                    Some(&last.id),
                    "active",
                    last.scope_id.as_deref(),
                    json!({ "revalidation": request }),
                )?;
                self.gate_manifest(&id, node)?;
                let visit = self.visit(&id)?;
                self.begin_work(&visit, node)
            }
        }
    }
}

/// A person asks for a mandatory action to be run again on the current inputs.
pub fn revalidate(ctx: &Ctx, item: &mut Item, graph: &Graph, node_id: &str, actor: &str, reason: &str) -> Result<()> {
    if item.status == "completed" {
        return Err(AppError::conflict(format!(
            "'{}' is complete: a completed run is not rewritten (its stale results stay marked as such)",
            item.name
        )));
    }
    let node = graph.node(node_id).ok_or_else(|| AppError::not_found("node", node_id))?;
    if node.mandatory().is_none() {
        return Err(AppError::invalid(format!("'{}' is not a mandatory action: only those are revalidated", node.label())));
    }
    super::on_item(ctx, item, graph, |run| run.revalidate(node, actor, reason))
}

/// Refuses to start or close a state that its obligations hold back.
pub fn check_manual(ctx: &Ctx, item: &Item, graph: &Graph, visit: &Visit, closing: bool) -> Result<()> {
    if !graph.is_strict() && !graph.has_progress() {
        return Ok(());
    }
    // The run a progress check stopped holds its result back: closed by hand, it would hand that
    // result on to what follows the loop.
    if closing && let Some(paused) = visit.meta.get("progress_paused") {
        return Err(AppError::conflict(format!(
            "'{}' cannot be closed by hand: its progress check stopped the loop ({}). Record a correction with a reason (progress_resume) to let it go on.",
            visit.node_name,
            paused["detail"].as_str().unwrap_or_default()
        )));
    }
    if closing && let Some(blocked) = visit.meta.get("blocked") {
        let why: Vec<String> = blocked.as_array().into_iter().flatten().filter_map(Value::as_str).map(str::to_string).collect();
        return Err(AppError::conflict(format!("'{}' cannot be closed by hand: {}", visit.node_name, blocked_text(&why))));
    }
    let Some(node) = graph.node(&visit.node_id) else { return Ok(()) };
    let reasons = unmet(ctx, item, graph, node)?;
    if reasons.is_empty() {
        return Ok(());
    }
    Err(AppError::conflict(format!(
        "'{}' cannot be {} by hand: {}",
        visit.node_name,
        if closing { "closed" } else { "started" },
        blocked_text(&reasons)
    )))
}

/// A person closes a state. A mandatory action closed this way leaves no receipt: it is marked, so
/// that the end of the item can tell it from one an event interrupted.
pub fn closing_by_hand(ctx: &Ctx, graph: &Graph, visit: &Visit) -> Result<()> {
    if graph.is_strict() && graph.node(&visit.node_id).is_some_and(|n| n.mandatory().is_some()) {
        set_meta(ctx, &visit.id, |m| {
            m.insert("by_hand".into(), json!(true));
        })?;
    }
    Ok(())
}

/// Where each obligation of an item stands, and every receipt it has, for reports.
pub fn report(ctx: &Ctx, item: &Item, graph: &Graph) -> Result<Value> {
    let mut gates = Vec::new();
    for node in graph.nodes.iter().filter(|n| keeps_receipts(graph, n)) {
        let last = latest_visit(ctx, &item.id, &node.id)?;
        let receipt = latest_receipt(ctx, &item.id, &node.id)?;
        // Let past by a person: never accepted, whatever its result says.
        let bypass = crate::bypass::holds(ctx, item, graph, &node.id, "action")?;
        let state = match (&last, &receipt) {
            _ if bypass.is_some() => "bypassed",
            (None, _) => "not_reached",
            (Some(v), _) if v.meta.get("blocked").is_some() => "blocked",
            (Some(v), _) if v.status == "pending" => "waiting",
            (Some(v), _) if v.status == "active" => "running",
            (Some(v), Some(r)) if r.visit_id == v.id => match (r.status.as_str(), r.accepted) {
                ("stale", _) => "stale",
                ("current", true) => "accepted",
                ("current", false) => "rejected",
                _ => "superseded",
            },
            (Some(v), _) if v.meta.get("ended").is_some() => "cancelled",
            (Some(_), _) => "closed_without_result",
        };
        let mut gate = json!({
            "node_id": node.id, "node_name": node.label(), "mandatory": node.mandatory().is_some(),
            "requires": node.requires(), "state": state,
            "receipt_id": receipt.as_ref().map(|r| r.id.clone()),
            "outcome": receipt.as_ref().map(|r| r.outcome.clone()),
            "cause": receipt.as_ref().filter(|r| r.status != "current").map(|r| r.cause.clone()),
            "blocked": last.as_ref().and_then(|v| v.meta.get("blocked").cloned()),
        });
        // Only when there is one: a record without a bypass is what it always was.
        if let Some(b) = bypass {
            gate["bypass_id"] = json!(b);
        }
        gates.push(gate);
    }
    let mut stmt = ctx.tx.prepare(
        "SELECT id, node_id, visit_id, job_id, operation_id, outcome, accepted, manifest, fingerprint, status, cause,
                changed_at, created_at
         FROM receipts WHERE item_id = ?1 ORDER BY created_at, rowid",
    )?;
    let receipts: Vec<Value> = stmt
        .query_map([&item.id], |r| {
            Ok(json!({
                "id": r.get::<_, String>(0)?, "node_id": r.get::<_, String>(1)?, "visit_id": r.get::<_, String>(2)?,
                "job_id": r.get::<_, Option<String>>(3)?, "operation_id": r.get::<_, Option<String>>(4)?,
                "outcome": r.get::<_, String>(5)?, "accepted": r.get::<_, i64>(6)? != 0,
                "manifest": serde_json::from_str::<Value>(&r.get::<_, String>(7)?).unwrap_or(Value::Null),
                "fingerprint": r.get::<_, String>(8)?, "status": r.get::<_, String>(9)?, "cause": r.get::<_, String>(10)?,
                "changed_at": r.get::<_, Option<String>>(11)?, "created_at": r.get::<_, String>(12)?,
            }))
        })?
        .collect::<rusqlite::Result<_>>()?;
    // Every state held back now, whatever its node: an end event too.
    let held: Vec<Value> = db::open_visits(ctx.tx, &item.id)?
        .into_iter()
        .filter_map(|v| {
            let why = v.meta.get("blocked")?.clone();
            Some(json!({ "visit_id": v.id, "node_id": v.node_id, "node_name": v.node_name, "status": v.status, "why": why }))
        })
        .collect();
    let unfinished = item.metadata.get("unfinished").cloned().unwrap_or(json!([]));
    let mut out =
        json!({ "strict": graph.is_strict(), "gates": gates, "held": held, "receipts": receipts, "unfinished": unfinished });
    let mut bypasses = crate::bypass::of_item(ctx, &item.id)?;
    for b in &mut bypasses {
        // Whether it still lets the run past its step (an approved one lapses when what it waived changes).
        let node = b["node_id"].as_str().unwrap_or_default().to_string();
        let kind = b["kind"].as_str().unwrap_or("action").to_string();
        let holds =
            b["state"] == "approved" && crate::bypass::holds(ctx, item, graph, &node, &kind)?.as_deref() == b["id"].as_str();
        b["holds"] = json!(holds);
    }
    if !bypasses.is_empty() {
        out["bypasses"] = json!(bypasses);
    }
    Ok(out)
}
