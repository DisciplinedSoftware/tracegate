//! Tracking: items and the states they move through.

use std::collections::BTreeMap;

use rusqlite::OptionalExtension;
use rusqlite::params;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use super::{Ctx, Op, op};
use crate::db::{self, AttachmentCount, Item, Visit, attachment_counts, new_id, now};
use crate::engine::{self, Tracking};
use crate::error::{AppError, Result};

pub fn ops() -> Vec<Op> {
    vec![
        op(
            "item_list",
            "GET",
            "/items",
            "List tracked items with their current state, optionally for one process or one status.",
            item_list,
        ),
        op(
            "item_create",
            "POST",
            "/items",
            "Register an item (e.g. a codebase) in a process. It is placed on the start of the process unless start=false.",
            item_create,
        ),
        op(
            "item_get",
            "GET",
            "/items/{item_id}",
            "Get an item with its tracking: current states, traversed path, rework count, attachment counts and the actions available next.",
            item_get,
        ),
        op(
            "item_update",
            "PATCH",
            "/items/{item_id}",
            "Change an item's name, description, external reference or metadata, or set variables (gates waiting on them are decided right away).",
            item_update,
        ),
        op("item_delete", "DELETE", "/items/{item_id}", "Delete an item with its history, notes and documents.", item_delete),
        op("item_start", "POST", "/items/{item_id}/start", "Put a not-yet-started item on the start of its process.", item_start),
        op(
            "state_start",
            "POST",
            "/items/{item_id}/states/start",
            "Start a pending state: a manual gate or action the item has reached. Identify it by visit_id or node_id; neither is needed when only one state is pending.",
            state_start,
        ),
        op(
            "step_start",
            "POST",
            "/items/{item_id}/steps/start",
            "Start one inner step of an open ad-hoc sub-process: its steps have no fixed order and are started one by one, any number of times. `step` is the step's node id or name (tracking.actions lists them as `steps`); `node_id` or `visit_id` names the sub-process when the item is inside several.",
            step_start,
        ),
        op(
            "event_sub_start",
            "POST",
            "/items/{item_id}/event-subs/start",
            "Start an event sub-process by hand, as if its start event had happened: an interrupting one takes over its scope, another runs beside it. `event_sub` is its node id or name (tracking.event_subs lists those that can start); `visit_id` names the open sub-process it belongs to when it is not one of the top level. Not for compensation event sub-processes.",
            event_sub_start,
        ),
        op(
            "state_close",
            "POST",
            "/items/{item_id}/states/close",
            "Close an active state by hand and move the item on: a manual action is done, a gate is decided, an event happened. On a gate, `outcome` picks the path: an edge name such as 'yes' or 'no', an edge id, or the next node's id or name. `variables` records results that later conditions read. A job still queued or running for the state is cancelled.",
            state_close,
        ),
        op(
            "item_advance",
            "POST",
            "/items/{item_id}/advance",
            "Let the engine look at an item again: gates whose conditions could not be decided are evaluated anew, e.g. after the diagram was corrected.",
            item_advance,
        ),
        op(
            "item_gates",
            "GET",
            "/items/{item_id}/gates",
            "In a strict process (one with mandatory actions): where each obligation of the item stands (accepted, rejected, stale, blocked, running, cancelled, closed without result), why, and every receipt with the manifest it was worked out from. Receipts are never deleted. With `as_of`, where they stood at that moment.",
            item_gates,
        )
        .dated(),
        op(
            "item_progress",
            "GET",
            "/items/{item_id}/progress",
            "The progress checks of the item's loops (data.progress): for each, its scope and input epoch, how many runs it took against its ceiling, why it is paused if it is, and what each run measured (newest first; kept per scope across items, restarts and epochs, never deleted).",
            item_progress,
        ),
        op(
            "progress_resume",
            "POST",
            "/items/{item_id}/progress/resume",
            "Let a loop that its progress check paused go on, after a correction: `reason` says what was corrected and is kept with the loop's history; runs without progress are counted anew from here, and repeated states are looked for from here (the measure is still judged against the best of its epoch). A loop that reached its ceiling needs a higher `ceiling`. Checking again, retrying or starting the state by hand does not lift such a pause; this, or a change of the loop's declared inputs from outside it, does.",
            progress_resume,
        ),
        op(
            "item_revalidate",
            "POST",
            "/items/{item_id}/revalidate",
            "Run a mandatory action again on the item's current inputs, because its result is stale or was held back. Nothing is re-run by itself: this is the explicit way. The earlier receipts stay as history; when the new result is accepted, the states it held back move on. `reason` is kept with the run.",
            item_revalidate,
        ),
        op(
            "item_history",
            "GET",
            "/items/{item_id}/history",
            "The full trace of an item: every state entered, started and closed, with outcomes, actors, notes and documents in time order.",
            item_history,
        ),
        op(
            "item_trace",
            "GET",
            "/items/{item_id}/trace",
            "An item's states one scope at a time, for long or deeply nested histories: the states directly inside `scope_id` (a visit id; omitted: the top level), in order, `limit` at a time (default 200, at most 1000) after `after_seq`. Each says how many states it holds (`inside`: open it with its id as `scope_id`) and, for a call, the child item it started (`child_item`). `next_after_seq` continues the list; null at its end. `at_visit` (a state's id) gives the page that holds it, wherever it is in the list; `has_previous` and `previous_after_seq` (null: from the start) read back toward the start; `first_index` is where the page starts in the list.",
            item_trace,
        ),
        op(
            "item_timeline",
            "GET",
            "/items/{item_id}/timeline",
            "A run on one time line: its states (entered, started, closed), the attempts of its commands, and what it waited for and from when to when (`waits`: a lock or a slot held by other work, an outside answer, a mandatory check it rests on, a timer), as far as it went. With `with_children`, the runs it called too, at any depth, each with its depth and the step that called it. Open intervals have no end: they last until now.",
            item_timeline,
        ),
        op(
            "item_proof",
            "GET",
            "/items/{item_id}/proof",
            "The proof of what was done in a run, to keep or hand over: its project's journal chain (every change, each entry bound to the one before by a hash), with the content of the entries about this run and the runs it called and only the hashes of the others; its evidence and receipts; the definitions it ran on; the chain's head. `tracegate verify <file>` checks it without the workspace; given the journal heads the publication service kept, it also shows that the history was not rewritten since.",
            item_proof,
        ),
    ]
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct TimelineInput {
    item_id: String,
    /// The runs it called too (default false).
    #[serde(default)]
    with_children: bool,
}

fn item_timeline(ctx: &Ctx, input: TimelineInput) -> Result<Value> {
    db::load_item(ctx.tx, &input.item_id)?;
    let mut out = crate::waits::timeline(ctx, &input.item_id, input.with_children, None)?;
    out["now"] = json!(crate::db::now());
    Ok(out)
}

fn item_proof(ctx: &Ctx, input: ItemRef) -> Result<Value> {
    db::load_item(ctx.tx, &input.item_id)?;
    crate::journal::bundle(ctx.tx, &input.item_id)
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct TraceInput {
    item_id: String,
    /// A visit holding others (a sub-process, the runs of a multi-instance or loop action); omitted: the top level.
    scope_id: Option<String>,
    /// Continue after this `seq` (`next_after_seq` of the page before, or `previous_after_seq` of
    /// the page after).
    after_seq: Option<i64>,
    limit: Option<u32>,
    /// Instead of `after_seq`: the page that holds this state (a visit directly in `scope_id`), as
    /// a link to one state needs it, however far down the list it is.
    at_visit: Option<String>,
}

fn item_trace(ctx: &Ctx, input: TraceInput) -> Result<Value> {
    let item = db::load_item(ctx.tx, &input.item_id)?;
    if let Some(scope) = &input.scope_id {
        let v = db::load_visit(ctx.tx, scope)?;
        if v.item_id != item.id {
            return Err(AppError::not_found("visit", scope));
        }
    }
    let limit = input.limit.unwrap_or(200).clamp(1, 1000) as usize;
    let scope = input.scope_id.as_deref();
    // The seq of the state at `offset` in the scope's list (counted from 0).
    let seq_at = |offset: usize| -> Result<i64> {
        Ok(ctx.tx.query_row(
            "SELECT seq FROM visits WHERE item_id = ?1 AND scope_id IS ?2 ORDER BY seq LIMIT 1 OFFSET ?3",
            rusqlite::params![item.id, scope, offset as i64],
            |r| r.get(0),
        )?)
    };
    let after = match &input.at_visit {
        Some(target) => {
            let v = db::load_visit(ctx.tx, target)?;
            if v.item_id != item.id || v.scope_id.as_deref() != scope {
                return Err(AppError::not_found("state (visit) in this scope", target));
            }
            let before: i64 = ctx.tx.query_row(
                "SELECT COUNT(*) FROM visits WHERE item_id = ?1 AND scope_id IS ?2 AND seq < ?3",
                rusqlite::params![item.id, scope, v.seq],
                |r| r.get(0),
            )?;
            // Pages are counted from the start of the list, `limit` states each.
            let start = before as usize / limit * limit;
            if start == 0 { -1 } else { seq_at(start - 1)? }
        }
        None => input.after_seq.unwrap_or(-1),
    };
    // Where this page starts in the list, and where the one before it starts.
    let start: i64 = ctx.tx.query_row(
        "SELECT COUNT(*) FROM visits WHERE item_id = ?1 AND scope_id IS ?2 AND seq <= ?3",
        rusqlite::params![item.id, scope, after],
        |r| r.get(0),
    )?;
    let start = start as usize;
    let previous = if start == 0 {
        None
    } else {
        let from = start.saturating_sub(limit);
        Some(if from == 0 { Value::Null } else { json!(seq_at(from - 1)?) })
    };
    let mut rows = db::item_visits_in(ctx.tx, &item.id, scope, after, limit + 1)?;
    let more = rows.len() > limit;
    rows.truncate(limit);
    let next = if more { rows.last().map(|(v, _)| v.seq) } else { None };
    let visits: Vec<Value> = rows
        .into_iter()
        .map(|(v, inside)| {
            let child = v.meta.get("child_item").cloned().unwrap_or(Value::Null);
            let mut out = serde_json::to_value(&v).unwrap_or(Value::Null);
            out["inside"] = json!(inside);
            out["child_item"] = child;
            out
        })
        .collect();
    Ok(json!({
        "item_id": item.id, "scope_id": input.scope_id, "visits": visits, "next_after_seq": next,
        "first_index": start, "has_previous": previous.is_some(), "previous_after_seq": previous.unwrap_or(Value::Null),
    }))
}

#[derive(Serialize)]
struct ProcessRef {
    id: String,
    name: String,
    version: i64,
}

#[derive(Serialize)]
struct ParentRef {
    item_id: String,
    name: String,
    /// The call activity that sent this item out.
    node_name: Option<String>,
}

#[derive(Serialize)]
pub struct ItemView {
    #[serde(flatten)]
    item: Item,
    process: ProcessRef,
    /// The item whose call activity sent this one through its process.
    parent: Option<ParentRef>,
    tracking: Tracking,
    /// Notes and documents per node id ("" = on the item itself), split into
    /// definition-level (process_*) and this item's own (item_*).
    attachments: BTreeMap<String, AttachmentCount>,
    /// For a pinned item: the snapshot it runs on, its digest, and per pinned definition the
    /// version pinned next to the current one. `graph` is the diagram the item runs on.
    #[serde(skip_serializing_if = "Option::is_none")]
    snapshot: Option<Value>,
    /// The requests of its external actions, oldest first (without their tokens).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    external_requests: Vec<Value>,
    /// In a strict process: where each obligation stands (accepted, rejected, stale, blocked,
    /// running, cancelled, closed without result) and every receipt, current or not.
    #[serde(skip_serializing_if = "Option::is_none")]
    gates: Option<Value>,
    /// The pause in force for it, if a person paused it or the run that called it (`inherited`):
    /// nothing of it is handed out and no one moves it until `item_resume`.
    #[serde(skip_serializing_if = "Option::is_none")]
    paused: Option<crate::pause::Pause>,
    /// The pauses it had, oldest first, the one in force last.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pauses: Vec<Value>,
    /// The artifacts people handed in at the steps that asked for them, newest first: each with
    /// the name it was asked under (`ask`) and its step.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    artifacts: Vec<Value>,
}

pub(crate) fn view(ctx: &Ctx, item: Item) -> Result<ItemView> {
    let p = crate::snapshot::process_of_item(ctx.tx, &item)?;
    let parent = match &item.parent_item_id {
        Some(id) => db::load_item(ctx.tx, id).ok().map(|parent| ParentRef {
            node_name: item.parent_visit_id.as_deref().and_then(|v| db::load_visit(ctx.tx, v).ok()).map(|v| v.node_name),
            item_id: parent.id,
            name: parent.name,
        }),
        None => None,
    };
    let item_id_for_requests = item.id.clone();
    let snapshot = match &item.snapshot_id {
        Some(id) => {
            let mut summary = crate::snapshot::summary(ctx.tx, id)?;
            summary["graph"] = serde_json::to_value(&p.graph)?;
            Some(summary)
        }
        None => None,
    };
    Ok(ItemView {
        paused: crate::pause::of(ctx.tx, &item.id)?,
        pauses: crate::pause::history(ctx.tx, &item.id)?,
        artifacts: crate::asks::of_item(ctx.tx, &item.id)?,
        gates: if p.graph.is_strict() || has_bypasses(ctx, &item.id)? {
            Some(engine::gate_report(ctx, &item, &p.graph)?)
        } else {
            None
        },
        parent,
        snapshot,
        external_requests: super::external::requests_of_item(ctx.tx, &item_id_for_requests)?,
        tracking: engine::tracking(ctx, &item, &p.graph)?,
        attachments: attachment_counts(ctx.tx, &p.id, Some(&item.id))?,
        process: ProcessRef { id: p.id, name: p.name, version: p.version },
        item,
    })
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct ListInput {
    process_id: Option<String>,
    /// not_started, in_progress or completed.
    status: Option<String>,
    /// Also the items archived instead of deleted, because evidence refers to them.
    include_archived: Option<bool>,
}

fn item_list(ctx: &Ctx, input: ListInput) -> Result<Value> {
    let mut rows = Vec::new();
    let archived = input.include_archived.unwrap_or(false);
    for item in db::list_items_archived(ctx.tx, input.process_id.as_deref(), input.status.as_deref(), archived)? {
        let p = crate::snapshot::process_of_item(ctx.tx, &item)?;
        let t = engine::tracking(ctx, &item, &p.graph)?;
        let names = |v: &[Visit]| v.iter().map(|v| v.node_name.clone()).collect::<Vec<_>>();
        let mut row = serde_json::to_value(&item)?;
        row["process_name"] = json!(p.name);
        row["current"] = json!(names(&t.current));
        row["pending"] = json!(names(&t.pending));
        row["progress_percent"] = json!(t.progress.percent);
        row["rework_count"] = json!(t.rework_count);
        row["problems"] = json!(t.problems);
        row["paused"] = json!(crate::pause::of(ctx.tx, &item.id)?);
        row["automated"] = json!(t.automated);
        row["parent_name"] = json!(item.parent_item_id.as_deref().and_then(|id| db::load_item(ctx.tx, id).ok()).map(|p| p.name));
        rows.push(row);
    }
    Ok(json!({ "items": rows }))
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct CreateInput {
    process_id: String,
    name: String,
    description: Option<String>,
    /// Pointer to the tracked thing, e.g. a repository URL.
    external_ref: Option<String>,
    /// Any extra fields worth keeping with the item.
    metadata: Option<Map<String, Value>>,
    /// Inputs for the process: what its commands and conditions read, e.g. `{"port_dir": "/srv/port"}`.
    variables: Option<Map<String, Value>>,
    /// Place the item on the start of the process right away. Default true.
    start: Option<bool>,
    /// Run the item on a snapshot of the definitions as they are now: its process, the processes
    /// its call activities reach and the DMN decisions it names, resolved once and kept with their
    /// SHA-256. Later edits then change only items created after them. Refused when a reference
    /// cannot be resolved without doubt. Default: the process's `pin_items` setting (false).
    pin: Option<bool>,
    /// The campaign this run is part of: a campaign of the process's project.
    campaign_id: Option<String>,
    /// Who registers the item, for the audit log.
    #[allow(dead_code)] // recorded by the audit log from the raw input
    actor: Option<String>,
}

fn item_create(ctx: &Ctx, input: CreateInput) -> Result<ItemView> {
    let p = db::load_process(ctx.tx, &input.process_id)?;
    if p.kind != "process" {
        return Err(AppError::invalid(format!(
            "'{}' is a template and cannot hold items; create a process from it first (process_create_from_template)",
            p.name
        )));
    }
    if input.name.trim().is_empty() {
        return Err(AppError::invalid("name is required"));
    }
    if let Some(campaign_id) = &input.campaign_id {
        let project: Option<String> =
            ctx.tx.query_row("SELECT project_id FROM campaigns WHERE id = ?1", [campaign_id], |r| r.get(0)).optional()?;
        match project {
            None => return Err(AppError::not_found("campaign", campaign_id)),
            Some(project) if Some(&project) != p.project_id.as_ref() => {
                return Err(AppError::invalid(format!(
                    "campaign '{campaign_id}' belongs to another project than the process '{}'",
                    p.name
                )));
            }
            Some(_) => {}
        }
    }
    // A strict process always runs its items on a snapshot of its definitions: a receipt says
    // which definitions it was worked out under.
    let strict = p.graph.is_strict();
    if strict && input.pin == Some(false) {
        return Err(AppError::invalid(format!(
            "'{}' is a strict process (it has mandatory actions): its items always run on pinned definitions",
            p.name
        )));
    }
    let pin = strict || input.pin.unwrap_or(p.pin_items);
    let at = now();
    let mut item = Item {
        id: new_id("itm"),
        process_id: p.id.clone(),
        name: input.name,
        description: input.description.unwrap_or_default(),
        external_ref: input.external_ref.unwrap_or_default(),
        metadata: Value::Object(input.metadata.unwrap_or_default()),
        variables: Value::Object(input.variables.unwrap_or_default().into_iter().filter(|(_, v)| !v.is_null()).collect()),
        status: "not_started".into(),
        created_at: at.clone(),
        started_at: None,
        completed_at: None,
        updated_at: at,
        parent_item_id: None,
        parent_visit_id: None,
        outcome: String::new(),
        snapshot_id: if pin { Some(crate::snapshot::pin(ctx.tx, &p.id)?) } else { None },
        campaign_id: input.campaign_id,
        archived_at: None,
    };
    ctx.tx.execute(
        "INSERT INTO items (id, process_id, name, description, external_ref, metadata, status, created_at, updated_at, variables, snapshot_id, campaign_id)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
        params![
            item.id,
            item.process_id,
            item.name,
            item.description,
            item.external_ref,
            item.metadata.to_string(),
            item.status,
            item.created_at,
            item.updated_at,
            item.variables.to_string(),
            item.snapshot_id,
            item.campaign_id
        ],
    )?;
    ctx.touch(Some(&p.id), Some(&item.id));
    if input.start.unwrap_or(true) {
        let graph = crate::snapshot::graph_of_item(ctx.tx, &item)?;
        engine::start_item(ctx, &mut item, &graph)?;
    }
    view(ctx, item)
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct IdInput {
    item_id: String,
}

fn item_get(ctx: &Ctx, input: IdInput) -> Result<ItemView> {
    view(ctx, db::load_item(ctx.tx, &input.item_id)?)
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct UpdateInput {
    item_id: String,
    name: Option<String>,
    description: Option<String>,
    external_ref: Option<String>,
    /// Replaces the item's metadata.
    metadata: Option<Map<String, Value>>,
    /// Variables to set. Others are kept; a `null` value removes a variable.
    variables: Option<Map<String, Value>>,
    /// Who makes the change, for the audit log.
    #[allow(dead_code)] // recorded by the audit log from the raw input
    actor: Option<String>,
}

fn item_update(ctx: &Ctx, input: UpdateInput) -> Result<ItemView> {
    let mut item = db::load_item(ctx.tx, &input.item_id)?;
    if let Some(v) = input.name {
        if v.trim().is_empty() {
            return Err(AppError::invalid("name cannot be empty"));
        }
        item.name = v;
    }
    if let Some(v) = input.description {
        item.description = v;
    }
    if let Some(v) = input.external_ref {
        item.external_ref = v;
    }
    if let Some(v) = input.metadata {
        item.metadata = Value::Object(v);
    }
    item.updated_at = now();
    ctx.tx.execute(
        "UPDATE items SET name = ?2, description = ?3, external_ref = ?4, metadata = ?5, updated_at = ?6 WHERE id = ?1",
        params![item.id, item.name, item.description, item.external_ref, item.metadata.to_string(), item.updated_at],
    )?;
    ctx.touch(Some(&item.process_id), None);
    if let Some(v) = input.variables {
        engine::merge_variables(ctx, &mut item, &v)?;
        let p = crate::snapshot::process_of_item(ctx.tx, &item)?;
        engine::advance(ctx, &mut item, &p.graph)?;
    }
    view(ctx, item)
}

fn item_advance(ctx: &Ctx, input: StartItemInput) -> Result<ItemView> {
    let mut item = db::load_item(ctx.tx, &input.item_id)?;
    crate::pause::refuse_if_paused(ctx, &item)?;
    let p = crate::snapshot::process_of_item(ctx.tx, &item)?;
    ctx.touch(Some(&p.id), None);
    engine::advance(ctx, &mut item, &p.graph)?;
    view(ctx, item)
}

fn item_delete(ctx: &Ctx, input: IdInput) -> Result<Value> {
    let item = db::load_item(ctx.tx, &input.item_id)?;
    // Deleting would erase the only record of work that may have had an effect outside.
    let outside: i64 = ctx.tx.query_row(
        "SELECT COUNT(*) FROM external_requests WHERE item_id = ?1 AND status IN ('claimed', 'running', 'cancel_requested')
           AND recovery != 'blocked'",
        [&item.id],
        |r| r.get(0),
    )?;
    if outside > 0 {
        return Err(AppError::conflict(format!(
            "'{}' has external requests that a responder still holds; cancel them and wait for the responder to confirm (external_cancelled), or block them with external_reconcile, before deleting it",
            item.name
        )));
    }
    let in_doubt: i64 = ctx.tx.query_row(
        "SELECT COUNT(*) FROM jobs WHERE item_id = ?1 AND (recovery = 'unresolved'
            OR (status = 'running' AND json_extract(spec, '$.protected') = 1))",
        [&item.id],
        |r| r.get(0),
    )?;
    if in_doubt > 0 {
        return Err(AppError::conflict(format!(
            "'{}' has protected commands that are running or in doubt; reconcile them (job_reconcile) before deleting it",
            item.name
        )));
    }
    // Evidence is kept with what it is evidence of: such an item is archived, not deleted.
    if super::storage::kept_count(ctx, "item_id", &item.id)? > 0 {
        engine::archive_item(ctx, &item, "Archived instead of deleted: evidence refers to it.")?;
        ctx.touch(Some(&item.process_id), Some(&item.id));
        return Ok(json!({ "archived": item.id, "why": "evidence or receipts refer to it; it is kept, left out of lists" }));
    }
    engine::item_removed(ctx, &item)?;
    ctx.tx.execute("DELETE FROM items WHERE id = ?1", [&item.id])?;
    ctx.touch(Some(&item.process_id), None);
    Ok(json!({ "deleted": item.id }))
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct StartItemInput {
    item_id: String,
    /// Who makes the change, for the audit log.
    #[allow(dead_code)] // recorded by the audit log from the raw input
    actor: Option<String>,
}

fn item_start(ctx: &Ctx, input: StartItemInput) -> Result<ItemView> {
    let mut item = db::load_item(ctx.tx, &input.item_id)?;
    let p = crate::snapshot::process_of_item(ctx.tx, &item)?;
    ctx.touch(Some(&p.id), None);
    engine::start_item(ctx, &mut item, &p.graph)?;
    view(ctx, item)
}

/// Finds the state a call is about: by visit id, by node (id or name), or the only candidate.
fn pick_visit(ctx: &Ctx, item: &Item, visit_id: Option<&str>, node: Option<&str>, wanted: &str) -> Result<Visit> {
    if let Some(id) = visit_id {
        let v = db::load_visit(ctx.tx, id)?;
        if v.item_id != item.id {
            return Err(AppError::invalid(format!("state '{id}' belongs to another item")));
        }
        return Ok(v);
    }
    // A sub-process or multi-instance action the item is inside is not what a bare call means:
    // the state inside it is. It can still be named outright.
    let all: Vec<Visit> = db::item_visits(ctx.tx, &item.id)?.into_iter().filter(|v| v.status != "closed").collect();
    let named = |v: &Visit| node.is_some_and(|n| v.node_id == n || v.node_name.eq_ignore_ascii_case(n));
    let only_holders = node.is_some() && all.iter().filter(|v| named(v)).all(|v| v.holds_inner());
    let open: Vec<Visit> = all.into_iter().filter(|v| !v.holds_inner() || only_holders).collect();
    let verb = if wanted == "pending" { "start" } else { "close" };
    if let Some(node) = node {
        let matches: Vec<&Visit> = open.iter().filter(|v| v.node_id == node || v.node_name.eq_ignore_ascii_case(node)).collect();
        return matches
            .iter()
            .find(|v| v.status == wanted)
            .or(matches.first())
            .map(|v| (*v).clone())
            .ok_or_else(|| AppError::conflict(format!("item '{}' is not in state '{node}'", item.name)));
    }
    let candidates: Vec<&Visit> = open.iter().filter(|v| v.status == wanted).collect();
    match candidates.as_slice() {
        [one] => Ok((*one).clone()),
        [] => Err(AppError::conflict(format!(
            "item '{}' has no {wanted} state to {verb}{}",
            item.name,
            if item.status == "not_started" { "; it has not been started (item_start)" } else { "" }
        ))),
        many => Err(AppError::invalid(format!(
            "item '{}' has several {wanted} states; say which with node_id or visit_id: {}",
            item.name,
            many.iter().map(|v| format!("'{}'", v.node_name)).collect::<Vec<_>>().join(", ")
        ))),
    }
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct ItemRef {
    item_id: String,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct GatesInput {
    item_id: String,
    /// Where each obligation stood at this moment (RFC 3339), on the definitions of then; a moment
    /// still to come is now. Default: now.
    #[allow(dead_code)]
    as_of: Option<String>,
}

fn item_gates(ctx: &Ctx, input: GatesInput) -> Result<Value> {
    let item = db::load_item(ctx.tx, &input.item_id)?;
    let p = crate::snapshot::process_of_item(ctx.tx, &item)?;
    engine::gate_report(ctx, &item, &p.graph)
}

fn item_progress(ctx: &Ctx, input: ItemRef) -> Result<Value> {
    let item = db::load_item(ctx.tx, &input.item_id)?;
    let p = crate::snapshot::process_of_item(ctx.tx, &item)?;
    engine::progress_report(ctx, &item, &p.graph)
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct ResumeInput {
    item_id: String,
    /// The action whose loop is paused: its node id.
    node_id: String,
    /// What was corrected, kept with the loop's history.
    reason: String,
    /// Who corrects it, kept with the history.
    actor: Option<String>,
    /// A new ceiling for a loop that reached its own: the most runs its scope may take in all.
    ceiling: Option<u32>,
}

fn progress_resume(ctx: &Ctx, input: ResumeInput) -> Result<Value> {
    let mut item = db::load_item(ctx.tx, &input.item_id)?;
    crate::pause::refuse_if_paused(ctx, &item)?;
    let p = crate::snapshot::process_of_item(ctx.tx, &item)?;
    ctx.touch(Some(&p.id), Some(&item.id));
    engine::progress_resume(
        ctx,
        &mut item,
        &p.graph,
        &input.node_id,
        input.reason.trim(),
        input.actor.as_deref().unwrap_or(""),
        input.ceiling,
    )
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct RevalidateInput {
    item_id: String,
    /// The mandatory action to run again: its node id.
    node_id: String,
    /// Why it is run again, kept with the run.
    reason: String,
    /// Who asks, kept with the run.
    actor: Option<String>,
}

fn item_revalidate(ctx: &Ctx, input: RevalidateInput) -> Result<ItemView> {
    if input.reason.trim().is_empty() {
        return Err(AppError::invalid("say why the action is run again (reason)"));
    }
    let mut item = db::load_item(ctx.tx, &input.item_id)?;
    crate::pause::refuse_if_paused(ctx, &item)?;
    let p = crate::snapshot::process_of_item(ctx.tx, &item)?;
    ctx.touch(Some(&p.id), None);
    engine::revalidate(ctx, &mut item, &p.graph, &input.node_id, input.actor.as_deref().unwrap_or(""), input.reason.trim())?;
    view(ctx, item)
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct StateStartInput {
    item_id: String,
    /// The state to start, as returned in tracking.pending or tracking.actions.
    visit_id: Option<String>,
    /// Alternative to visit_id: the node's id or name.
    node_id: Option<String>,
    /// Who starts it, kept in the history.
    actor: Option<String>,
}

fn state_start(ctx: &Ctx, input: StateStartInput) -> Result<ItemView> {
    let mut item = db::load_item(ctx.tx, &input.item_id)?;
    crate::pause::refuse_if_paused(ctx, &item)?;
    let p = crate::snapshot::process_of_item(ctx.tx, &item)?;
    ctx.touch(Some(&p.id), None);
    let visit = pick_visit(ctx, &item, input.visit_id.as_deref(), input.node_id.as_deref(), "pending")?;
    engine::start_state(ctx, &mut item, &p.graph, &visit, input.actor.as_deref().unwrap_or(""))?;
    view(ctx, item)
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct StepStartInput {
    item_id: String,
    /// The inner step to start: its node id or name.
    step: String,
    /// The state of the ad-hoc sub-process, as returned in tracking.actions.
    visit_id: Option<String>,
    /// Alternative to visit_id: the id or name of the ad-hoc sub-process.
    node_id: Option<String>,
    /// Who starts it, kept in the history.
    actor: Option<String>,
}

fn step_start(ctx: &Ctx, input: StepStartInput) -> Result<ItemView> {
    let mut item = db::load_item(ctx.tx, &input.item_id)?;
    crate::pause::refuse_if_paused(ctx, &item)?;
    let p = crate::snapshot::process_of_item(ctx.tx, &item)?;
    ctx.touch(Some(&p.id), None);
    let scope = match input.visit_id.as_deref() {
        Some(id) => db::load_visit(ctx.tx, id)
            .ok()
            .filter(|v| v.item_id == item.id)
            .ok_or_else(|| AppError::invalid(format!("state '{id}' is not a state of this item")))?,
        None => {
            let node = input.node_id.as_deref();
            let open: Vec<Visit> = db::open_visits(ctx.tx, &item.id)?
                .into_iter()
                .filter(|v| v.status == "active" && v.meta_str("scope") == "adhoc")
                .filter(|v| node.is_none_or(|n| v.node_id == n || v.node_name.eq_ignore_ascii_case(n)))
                .collect();
            match open.as_slice() {
                [one] => one.clone(),
                [] => return Err(AppError::conflict(format!("item '{}' is not inside an ad-hoc sub-process", item.name))),
                many => {
                    return Err(AppError::invalid(format!(
                        "item '{}' is inside several ad-hoc sub-processes; say which with node_id or visit_id: {}",
                        item.name,
                        many.iter().map(|v| format!("'{}'", v.node_name)).collect::<Vec<_>>().join(", ")
                    )));
                }
            }
        }
    };
    engine::start_step(ctx, &mut item, &p.graph, &scope, &input.step, input.actor.as_deref().unwrap_or(""))?;
    view(ctx, item)
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct EventSubStartInput {
    item_id: String,
    /// The event sub-process: its node id or name.
    event_sub: String,
    /// The open sub-process it belongs to (`scope_visit_id` in tracking.event_subs). Leave out
    /// for an event sub-process of the top level, or when only one open sub-process has it.
    visit_id: Option<String>,
    /// Variables that come with the event.
    #[serde(default)]
    variables: Map<String, Value>,
    /// Who starts it, kept in the history.
    actor: Option<String>,
}

fn event_sub_start(ctx: &Ctx, input: EventSubStartInput) -> Result<ItemView> {
    let mut item = db::load_item(ctx.tx, &input.item_id)?;
    crate::pause::refuse_if_paused(ctx, &item)?;
    let p = crate::snapshot::process_of_item(ctx.tx, &item)?;
    ctx.touch(Some(&p.id), None);
    let wanted = input.event_sub.trim();
    let named = |n: &crate::model::Node| n.id == wanted || n.name.eq_ignore_ascii_case(wanted);
    let scope = match input.visit_id.as_deref() {
        Some(id) => Some(
            db::load_visit(ctx.tx, id)
                .ok()
                .filter(|v| v.item_id == item.id)
                .ok_or_else(|| AppError::invalid(format!("state '{id}' is not a state of this item")))?,
        ),
        // Not of the top level: the one open sub-process that has an event sub-process of this name.
        None if !p.graph.event_subs(None).iter().any(|(sub, start)| named(sub) || named(start)) => {
            let open: Vec<Visit> = db::open_visits(ctx.tx, &item.id)?
                .into_iter()
                .filter(|v| v.status == "active" && matches!(v.meta_str("scope"), "sub" | "adhoc"))
                .filter(|v| p.graph.event_subs(Some(&v.node_id)).iter().any(|(sub, start)| named(sub) || named(start)))
                .collect();
            match open.as_slice() {
                [one] => Some(one.clone()),
                [] => None,
                many => {
                    return Err(AppError::invalid(format!(
                        "'{wanted}' can start in {} open states; say which with visit_id: {}",
                        many.len(),
                        many.iter().map(|v| v.id.as_str()).collect::<Vec<_>>().join(", ")
                    )));
                }
            }
        }
        None => None,
    };
    engine::start_event_sub(
        ctx,
        &mut item,
        &p.graph,
        wanted,
        scope.as_ref(),
        &input.variables,
        input.actor.as_deref().unwrap_or(""),
    )?;
    view(ctx, item)
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct StateCloseInput {
    item_id: String,
    /// The state to close, as returned in tracking.current or tracking.actions.
    visit_id: Option<String>,
    /// Alternative to visit_id: the node's id or name.
    node_id: Option<String>,
    /// The path to take when the state has several outgoing flows: an edge
    /// name (`yes`), an edge id, or the next node's id or name.
    outcome: Option<String>,
    /// For inclusive gates: several outcomes.
    outcomes: Option<Vec<String>>,
    /// Who closes it, kept in the history.
    actor: Option<String>,
    /// A note recorded on this state together with the close, e.g. the reason for a rework decision.
    note: Option<String>,
    /// Results to record as item variables, for the conditions of later gates. When the state has a
    /// command that did not finish, `{"<node id>": {"ok": false}}` records that it did not pass
    /// (the default is `ok: true`).
    variables: Option<Map<String, Value>>,
    /// What the step asks the person to confirm or answer (`data.asks` of type confirm or text), by
    /// name: `true` for a statement confirmed, a text for an answer. Kept as `<node id>.answers`.
    answers: Option<Map<String, Value>>,
}

fn state_close(ctx: &Ctx, input: StateCloseInput) -> Result<ItemView> {
    let mut item = db::load_item(ctx.tx, &input.item_id)?;
    crate::pause::refuse_if_paused(ctx, &item)?;
    let p = crate::snapshot::process_of_item(ctx.tx, &item)?;
    ctx.touch(Some(&p.id), None);
    let visit = pick_visit(ctx, &item, input.visit_id.as_deref(), input.node_id.as_deref(), "active")?;
    let mut outcomes = input.outcomes.unwrap_or_default();
    outcomes.extend(input.outcome);
    let actor = input.actor.as_deref().unwrap_or("");
    let variables = input.variables.unwrap_or_default();
    // Protected work that may be under way, or whose outcome is in doubt, is settled with
    // job_reconcile: closing the state by hand would let the item move on as if it were done.
    let doubtful: Option<(String, String)> = ctx
        .tx
        .query_row(
            "SELECT id, CASE WHEN status = 'running' THEN 'running' ELSE recovery END FROM jobs
             WHERE visit_id = ?1 AND json_extract(spec, '$.protected') = 1 AND (status = 'running' OR recovery = 'unresolved')
             LIMIT 1",
            [&visit.id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    if let Some((job_id, why)) = doubtful {
        return Err(AppError::conflict(format!(
            "'{}' has a protected command that is {} (job '{job_id}'); it may have had its effect. Reconcile the job (job_reconcile) instead of closing the state by hand",
            visit.node_name,
            if why == "running" { "running" } else { "unresolved" }
        )));
    }
    // The result of work with a result contract comes from the work: a person closing the state
    // cannot write one.
    if let Some(node) = p.graph.node(&visit.node_id)
        && (node.run.as_ref().is_some_and(|r| r.result.is_some()) || node.external().is_some())
        && variables.contains_key(&node.id)
    {
        return Err(AppError::invalid(format!(
            "'{}' reports its result under its contract; closing it by hand cannot set `{}`",
            visit.node_name, node.id
        )));
    }
    engine::close_state(ctx, &mut item, &p.graph, &visit, &outcomes, actor, &variables, &input.answers.unwrap_or_default())?;
    if let Some(body) = input.note.filter(|n| !n.trim().is_empty()) {
        let at = now();
        ctx.tx.execute(
            "INSERT INTO notes (id, scope, process_id, item_id, node_id, visit_id, body, author, created_at, updated_at)
             VALUES (?1, 'item', ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?8)",
            params![new_id("not"), p.id, item.id, visit.node_id, visit.id, body, actor, at],
        )?;
    }
    view(ctx, item)
}

#[derive(Serialize)]
struct Event {
    at: String,
    /// entered, started, closed, note, document, job, event (a message or signal) or child (a called item)
    kind: &'static str,
    node_id: Option<String>,
    node_name: Option<String>,
    visit_id: Option<String>,
    actor: String,
    text: String,
}

fn item_history(ctx: &Ctx, input: IdInput) -> Result<Value> {
    let item = db::load_item(ctx.tx, &input.item_id)?;
    let p = crate::snapshot::process_of_item(ctx.tx, &item)?;
    let visits = db::item_visits(ctx.tx, &item.id)?;
    let mut events: Vec<Event> = Vec::new();
    for v in &visits {
        let base = |at: &str, kind: &'static str, actor: &str, text: String| Event {
            at: at.to_string(),
            kind,
            node_id: Some(v.node_id.clone()),
            node_name: Some(v.node_name.clone()),
            visit_id: Some(v.id.clone()),
            actor: actor.to_string(),
            text,
        };
        let manual = v.started_by.as_deref() == Some("manual");
        // One run of a multi-instance or loop action says which.
        let run = match (v.meta["instance"]["index"].as_u64(), v.meta["instance"]["total"].as_u64()) {
            (Some(i), Some(total)) => format!(" (run {} of {total})", i + 1),
            (Some(i), None) => format!(" (run {})", i + 1),
            _ => String::new(),
        };
        if manual || v.started_at.is_none() {
            let why = if v.status == "waiting" || (v.started_at.is_none() && v.node_kind.ends_with("Gateway")) {
                "waiting for the other paths"
            } else {
                "waiting for a manual start"
            };
            events.push(base(&v.entered_at, "entered", "", format!("Reached '{}', {why}", v.node_name)));
        }
        if let Some(s) = &v.started_at {
            let how = if manual { "manually" } else { "automatically" };
            events.push(base(s, "started", &v.start_actor, format!("Started '{}'{run} {how}", v.node_name)));
        }
        if let Some(c) = &v.closed_at {
            let text = match v.meta_str("ended") {
                "" if v.outcome_label.is_empty() => format!("Closed '{}'{run}", v.node_name),
                "" => format!("Closed '{}'{run} with outcome '{}'", v.node_name, v.outcome_label),
                ended => format!("'{}'{run} was {ended}: {}", v.node_name, v.meta_str("why")),
            };
            // What the person confirmed and answered when closing it.
            let said: Vec<String> = v
                .meta
                .get("answers")
                .and_then(Value::as_object)
                .into_iter()
                .flatten()
                .map(|(name, value)| match value {
                    Value::Bool(true) => format!("confirmed '{name}'"),
                    other => format!("'{name}' = {other}"),
                })
                .collect();
            let text = if said.is_empty() { text } else { format!("{text}; {}", said.join(", ")) };
            events.push(base(c, "closed", &v.close_actor, text));
        }
        if v.meta.get("compensated") == Some(&json!(true)) {
            let at = v.closed_at.as_deref().unwrap_or(&v.entered_at);
            events.push(base(at, "closed", "", format!("'{}' is being compensated", v.node_name)));
        }
    }
    let node_name = |id: &Option<String>| id.as_ref().and_then(|id| p.graph.node(id)).map(|n| n.label());
    let mut stmt = ctx.tx.prepare(&format!("SELECT {} FROM notes WHERE item_id = ?1 ORDER BY created_at", db::NOTE_COLS))?;
    let notes = stmt.query_map([&item.id], db::note_from_row)?.collect::<rusqlite::Result<Vec<_>>>()?;
    drop(stmt);
    for n in &notes {
        events.push(Event {
            at: n.created_at.clone(),
            kind: "note",
            node_name: node_name(&n.node_id),
            node_id: n.node_id.clone(),
            visit_id: n.visit_id.clone(),
            actor: n.author.clone(),
            text: n.body.clone(),
        });
    }
    let mut stmt =
        ctx.tx.prepare(&format!("SELECT {} FROM documents WHERE item_id = ?1 ORDER BY created_at", db::DOCUMENT_COLS))?;
    let documents = stmt.query_map([&item.id], db::document_from_row)?.collect::<rusqlite::Result<Vec<_>>>()?;
    drop(stmt);
    for d in &documents {
        events.push(Event {
            at: d.created_at.clone(),
            kind: "document",
            node_name: node_name(&d.node_id),
            node_id: d.node_id.clone(),
            visit_id: d.visit_id.clone(),
            actor: d.author.clone(),
            text: format!("Attached '{}'", d.name),
        });
    }
    let jobs = db::jobs_where(ctx.tx, "item_id = ?1", &item.id)?;
    for j in &jobs {
        let event = |at: &str, text: String| Event {
            at: at.to_string(),
            kind: "job",
            node_id: Some(j.node_id.clone()),
            node_name: Some(j.node_name.clone()),
            visit_id: Some(j.visit_id.clone()),
            actor: j.worker.clone().unwrap_or_default(),
            text,
        };
        if j.kind == "timer" {
            let due = j.due_at.as_deref().unwrap_or_default();
            events.push(Event {
                actor: String::new(),
                ..event(&j.created_at, format!("Timer set on '{}', due at {due}", j.node_name))
            });
            continue;
        }
        let command = j.spec["command"].as_str().unwrap_or_default();
        events.push(Event { actor: String::new(), ..event(&j.created_at, format!("Queued for pool '{}': {command}", j.pool)) });
        if let Some(s) = &j.started_at {
            events.push(event(s, format!("Attempt {} of '{}' started", j.attempt, j.node_name)));
        }
        if let Some(f) = &j.finished_at {
            let how = match (j.status.as_str(), j.exit_code) {
                ("succeeded", Some(code)) => format!("finished with exit code {code}"),
                ("failed", _) => format!("failed: {}", j.error),
                ("cancelled", _) => format!("was cancelled: {}", j.error),
                (other, _) => other.to_string(),
            };
            events.push(event(f, format!("Command of '{}' {how}", j.node_name)));
        }
    }
    // Within one millisecond, keep cause before effect: a command's files and its end come before
    // the state closes, and the next command is queued after the next state started.
    let rank = |e: &Event| match (e.kind, e.text.as_str()) {
        ("note" | "document", _) => 1,
        ("job", t) if t.starts_with("Command of") => 2,
        ("job", t) if t.starts_with("Attempt") => 5,
        ("job", _) => 4,
        _ => 3,
    };
    let subscriptions = db::subscriptions_where(ctx.tx, "item_id = ?1", &[&item.id])?;
    for s in &subscriptions {
        let event = |at: &str, text: String| Event {
            at: at.to_string(),
            kind: "event",
            node_id: Some(s.node_id.clone()),
            node_name: Some(s.node_name.clone()),
            visit_id: Some(s.visit_id.clone()),
            actor: String::new(),
            text,
        };
        if s.kind == "condition" {
            let condition = p.graph.node(&s.node_id).and_then(|n| n.waits_for_condition()).unwrap_or_default();
            events.push(event(&s.created_at, format!("'{}' watches the condition '{condition}'", s.node_name)));
            if let (Some(at), "fired") = (&s.closed_at, s.status.as_str()) {
                events.push(event(at, format!("The condition of '{}' became true", s.node_name)));
            }
            continue;
        }
        let key = if s.key.is_empty() { String::new() } else { format!(" with key '{}'", s.key) };
        events.push(event(&s.created_at, format!("'{}' listens for {} '{}'{key}", s.node_name, s.kind, s.name)));
        if let (Some(at), "fired") = (&s.closed_at, s.status.as_str()) {
            events.push(event(
                at,
                format!("{} '{}' received at '{}'", if s.kind == "signal" { "Signal" } else { "Message" }, s.name, s.node_name),
            ));
        }
    }
    let children = engine::children_of(ctx, &item.id)?;
    for c in &children {
        if let Ok(child) = db::load_item(ctx.tx, &c.item_id) {
            let event = |at: &str, text: String| Event {
                at: at.to_string(),
                kind: "child",
                node_id: c.node_id.clone(),
                node_name: node_name(&c.node_id),
                visit_id: c.visit_id.clone(),
                actor: String::new(),
                text,
            };
            events.push(event(&child.created_at, format!("Called item '{}' was sent out", child.name)));
            if let Some(at) = &child.completed_at {
                let how = if child.outcome.is_empty() { "finished".to_string() } else { format!("ended: {}", child.outcome) };
                events.push(event(at, format!("Called item '{}' {how}", child.name)));
            }
        }
    }
    events.sort_by(|a, b| a.at.cmp(&b.at).then(rank(a).cmp(&rank(b))));
    Ok(json!({
        "item": item, "visits": visits, "notes": notes, "documents": documents, "jobs": jobs,
        "subscriptions": subscriptions, "children": children, "events": events
    }))
}

/// Whether anyone asked to let the item past a step: its gates are then shown, strict or not.
fn has_bypasses(ctx: &Ctx, item_id: &str) -> Result<bool> {
    Ok(ctx.tx.query_row("SELECT COUNT(*) > 0 FROM bypasses WHERE item_id = ?1", [item_id], |r| r.get(0))?)
}
