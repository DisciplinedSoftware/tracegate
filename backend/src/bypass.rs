//! Bypass: a person lets a run past one mandatory step it does not meet.
//!
//! Whether a step may be bypassed is a setting: on the step, on its process, or on its project,
//! the nearest one set wins, and none set means no. The project can also forbid it outright,
//! whatever the process or step says. A bypass is asked for with a reason (an agent may ask),
//! then confirmed by a person who types the step's name, then approved: by that same person in a
//! separate step, or, when the project says so, by another person who holds the owner or approver
//! role. Until then the request is pending and the run waits where it is.
//!
//! An approved bypass never makes a result accepted. It names what it waives (the run and result
//! the step stood on, or the latest mark of its loop) and holds only while that is still so: a step
//! that runs again, a result that goes stale, or a loop that goes round needs a bypass of its own.
//! The step is reported as bypassed, apart from accepted ones, and every change is journaled.
//!
//! Names are what each caller says it is (`actor`): roles name who may approve, they do not
//! authenticate anyone. Unless touches are asked for (see `person_keys`): then who touched their
//! key is who acts, and "another person" is another key holder.

use rusqlite::{OptionalExtension, params};
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::db::{self, Item, new_id, now};
use crate::engine;
use crate::error::{AppError, Result};
use crate::model::Graph;
use crate::ops::{Ctx, Op, op};

/// The approved bypass that lets an item past a step now, if one does. A step can hold a run back
/// in two ways (`action`: its proof; `progress`: its loop's check), and a bypass waives one of them.
pub fn holds(ctx: &Ctx, item: &Item, graph: &Graph, node_id: &str, kind: &str) -> Result<Option<String>> {
    let found: Option<(String, String)> = ctx
        .tx
        .query_row(
            "SELECT id, waives FROM bypasses WHERE item_id = ?1 AND node_id = ?2 AND kind = ?3 AND state = 'approved'
             ORDER BY decided_at DESC, rowid DESC LIMIT 1",
            params![item.id, node_id, kind],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    let Some((id, waives)) = found else { return Ok(None) };
    let waived: Value = serde_json::from_str(&waives).unwrap_or(Value::Null);
    Ok((engine::standing(ctx, item, graph, node_id, kind)? == waived).then_some(id))
}

/// [`holds`], for an item whose definitions are not at hand.
pub fn holds_for_item(ctx: &Ctx, item: &Item, node_id: &str, kind: &str) -> Result<Option<String>> {
    let any: bool = ctx.tx.query_row(
        "SELECT COUNT(*) > 0 FROM bypasses WHERE item_id = ?1 AND node_id = ?2 AND kind = ?3 AND state = 'approved'",
        params![item.id, node_id, kind],
        |r| r.get(0),
    )?;
    if !any {
        return Ok(None);
    }
    let graph = crate::snapshot::graph_of_item(ctx.tx, item)?;
    holds(ctx, item, &graph, node_id, kind)
}

/// A name as compared: trimmed, case and inner spaces ignored.
pub(crate) fn person(name: &str) -> String {
    name.split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase()
}

/// The project's two settings: `bypass` (unset, allowed, not_allowed or forbidden) and who approves.
fn project_settings(ctx: &Ctx, project_id: &str) -> Result<(Option<String>, String)> {
    ctx.tx
        .query_row("SELECT bypass, bypass_approval FROM projects WHERE id = ?1", [project_id], |r| Ok((r.get(0)?, r.get(1)?)))
        .optional()?
        .ok_or_else(|| AppError::not_found("project", project_id))
}

fn project_of(ctx: &Ctx, process_id: &str) -> Result<String> {
    ctx.tx
        .query_row("SELECT project_id FROM processes WHERE id = ?1", [process_id], |r| r.get::<_, Option<String>>(0))
        .optional()?
        .flatten()
        .ok_or_else(|| AppError::invalid("this run belongs to no project: its steps cannot be bypassed"))
}

/// Whether a step of a process may be bypassed, and which setting says so.
pub fn allowed(ctx: &Ctx, process_id: &str, node_id: &str) -> Result<(bool, String)> {
    let project = project_of(ctx, process_id)?;
    let (setting, _) = project_settings(ctx, &project)?;
    if setting.as_deref() == Some("forbidden") {
        return Ok((false, "the project forbids bypass".into()));
    }
    let rule = |node: Option<&str>| -> Result<Option<bool>> {
        Ok(ctx
            .tx
            .query_row(
                "SELECT allowed FROM bypass_rules WHERE process_id = ?1 AND node_id IS ?2",
                params![process_id, node],
                |r| r.get::<_, i64>(0),
            )
            .optional()?
            .map(|a| a != 0))
    };
    if let Some(a) = rule(Some(node_id))? {
        return Ok((a, format!("the step {} it", if a { "allows" } else { "does not allow" })));
    }
    if let Some(a) = rule(None)? {
        return Ok((a, format!("the process {} it", if a { "allows" } else { "does not allow" })));
    }
    Ok(match setting.as_deref() {
        Some("allowed") => (true, "the project allows it".into()),
        Some("not_allowed") => (false, "the project does not allow it".into()),
        _ => (false, "bypass is not allowed unless the step, its process or its project allows it".into()),
    })
}

/// The people who may approve another person's request (owner or approver role).
fn approvers(ctx: &Ctx) -> Result<Vec<String>> {
    let mut stmt = ctx.tx.prepare("SELECT name FROM people WHERE role IN ('owner', 'approver') ORDER BY name")?;
    let names = stmt.query_map([], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
    Ok(names)
}

/// Why no one could approve a request that `requester` makes under the rule `another_person`.
fn no_approver(ctx: &Ctx, requester: &str) -> Result<Option<String>> {
    let others: Vec<String> = approvers(ctx)?.into_iter().filter(|a| person(a) != person(requester)).collect();
    Ok(others.is_empty().then(|| {
        "this project wants another person to approve a bypass, and this desktop names no one else with the owner or approver role: it cannot be approved here. Name the people who approve (bypass people) first.".to_string()
    }))
}

/// One request, as returned.
fn load(ctx: &Ctx, id: &str) -> Result<Value> {
    ctx.tx
        .query_row(
            "SELECT id, item_id, node_id, node_name, kind, waives, unmet, reason, approval, state, requested_by, requested_via,
                    requested_at, confirmed_by, confirmed_at, decided_by, decided_at, note, confirmed_touch, decided_touch,
                    key_policy
               FROM bypasses WHERE id = ?1",
            [id],
            |r| {
                Ok(json!({
                    "id": r.get::<_, String>(0)?, "item_id": r.get::<_, String>(1)?, "node_id": r.get::<_, String>(2)?,
                    "node_name": r.get::<_, String>(3)?, "kind": r.get::<_, String>(4)?,
                    "waives": serde_json::from_str::<Value>(&r.get::<_, String>(5)?).unwrap_or(Value::Null),
                    "unmet": r.get::<_, String>(6)?, "reason": r.get::<_, String>(7)?, "approval": r.get::<_, String>(8)?,
                    "state": r.get::<_, String>(9)?, "requested_by": r.get::<_, String>(10)?,
                    "requested_via": r.get::<_, String>(11)?, "requested_at": r.get::<_, String>(12)?,
                    "confirmed_by": r.get::<_, Option<String>>(13)?, "confirmed_at": r.get::<_, Option<String>>(14)?,
                    "decided_by": r.get::<_, Option<String>>(15)?, "decided_at": r.get::<_, Option<String>>(16)?,
                    "note": r.get::<_, String>(17)?,
                    "confirmed_touch": r.get::<_, Option<String>>(18)?, "decided_touch": r.get::<_, Option<String>>(19)?,
                    "key_policy": r.get::<_, Option<String>>(20)?,
                }))
            },
        )
        .optional()?
        .ok_or_else(|| AppError::not_found("bypass", id))
}

/// Every request made for an item, oldest first.
pub fn of_item(ctx: &Ctx, item_id: &str) -> Result<Vec<Value>> {
    let ids: Vec<String> = {
        let mut stmt = ctx.tx.prepare("SELECT id FROM bypasses WHERE item_id = ?1 ORDER BY requested_at, rowid")?;
        stmt.query_map([item_id], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?
    };
    ids.iter().map(|id| load(ctx, id)).collect()
}

fn item_and_graph(ctx: &Ctx, item_id: &str) -> Result<(Item, Graph)> {
    let item = db::load_item(ctx.tx, item_id)?;
    let graph = crate::snapshot::graph_of_item(ctx.tx, &item)?;
    Ok((item, graph))
}

/// The longest reason or note kept: well under what the journal keeps in full (longer texts are
/// kept there by their digest, and a run's proof compares the reason itself).
const MAX_TEXT: usize = 2000;

fn short(what: &str, text: &str) -> Result<String> {
    let text = text.trim();
    if text.chars().count() > MAX_TEXT {
        return Err(AppError::invalid(format!("the {what} is longer than {MAX_TEXT} characters: say it in fewer")));
    }
    Ok(text.to_string())
}

/// The touch of a person's key this call was made with, if it needed one.
fn touch_of(ctx: &Ctx) -> Option<String> {
    ctx.signer.as_ref().map(|s| s.touch_id.clone())
}

/// The person acting: agents never do the steps that are a person's.
fn as_person<'a>(ctx: &Ctx, actor: &'a Option<String>, what: &str) -> Result<&'a str> {
    if matches!(ctx.source, "mcp" | "chat") {
        return Err(AppError::Forbidden(format!("only a person {what} a bypass, through the desktop: not an agent")));
    }
    match actor.as_deref().map(str::trim) {
        Some(a) if !a.is_empty() => Ok(a),
        _ => Err(AppError::invalid(format!("say who {what} the bypass (actor)"))),
    }
}

/// A request goes on only while its step may still be bypassed: a setting changed since it was
/// asked for (the project forbidding it, say) stops it.
fn still_allowed(ctx: &Ctx, b: &Value) -> Result<()> {
    let item = db::load_item(ctx.tx, b["item_id"].as_str().unwrap_or_default())?;
    let node = b["node_id"].as_str().unwrap_or_default();
    let (ok, why) = allowed(ctx, &item.process_id, node)?;
    if !ok {
        return Err(AppError::Forbidden(format!(
            "'{}' can no longer be bypassed: {why}. Refuse or withdraw this request",
            b["node_name"].as_str().unwrap_or_default()
        )));
    }
    Ok(())
}

fn pending(ctx: &Ctx, id: &str, want: &[&str]) -> Result<Value> {
    let b = load(ctx, id)?;
    let state = b["state"].as_str().unwrap_or_default();
    if !want.contains(&state) {
        return Err(AppError::conflict(format!("this bypass is {state}: it cannot be done now")));
    }
    Ok(b)
}

// ----- operations -----

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct ItemInput {
    item_id: String,
}

/// What holds a run back now, whether each step may be bypassed and how, and its requests.
fn bypass_options(ctx: &Ctx, input: ItemInput) -> Result<Value> {
    let (item, graph) = item_and_graph(ctx, &input.item_id)?;
    let project = project_of(ctx, &item.process_id)?;
    let (_, approval) = project_settings(ctx, &project)?;
    let mut steps = Vec::new();
    for u in engine::holding(ctx, &item, &graph)? {
        let (ok, why) = allowed(ctx, &item.process_id, &u.step)?;
        let open: Option<String> = ctx
            .tx
            .query_row(
                "SELECT id FROM bypasses WHERE item_id = ?1 AND node_id = ?2 AND kind = ?3 AND state IN ('requested', 'confirmed')",
                params![item.id, u.step, u.kind],
                |r| r.get(0),
            )
            .optional()?;
        steps.push(json!({
            "node_id": u.step, "node_name": graph.node(&u.step).map(|n| n.label()).unwrap_or_else(|| u.step.clone()),
            "kind": u.kind, "why": u.why, "allowed": ok, "setting": why, "open_request": open,
        }));
    }
    let can_approve = match approval.as_str() {
        "another_person" => json!({ "rule": approval, "approvers": approvers(ctx)? }),
        _ => json!({ "rule": approval }),
    };
    Ok(
        json!({ "item_id": item.id, "status": item.status, "holding": steps, "approval": can_approve, "requests": of_item(ctx, &item.id)? }),
    )
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct RequestInput {
    item_id: String,
    /// The step to let the run past: one that holds it back now (see bypass_options).
    node_id: String,
    /// Why the run should go on without this step's proof. Kept with the request and published.
    reason: String,
    /// What of the step to let the run past, when it holds it back in two ways: `action` (its
    /// proof) or `progress` (its loop's check). Left out: the only way it holds it back.
    kind: Option<String>,
    /// Who asks, kept with the request.
    actor: Option<String>,
}

fn bypass_request(ctx: &Ctx, input: RequestInput) -> Result<Value> {
    let (item, graph) = item_and_graph(ctx, &input.item_id)?;
    ctx.touch(Some(&item.process_id), Some(&item.id));
    let node = graph.node(&input.node_id).ok_or_else(|| AppError::not_found("node", &input.node_id))?;
    let (ok, why) = allowed(ctx, &item.process_id, &node.id)?;
    if !ok {
        return Err(AppError::Forbidden(format!("'{}' cannot be bypassed: {why}", node.label())));
    }
    let project = project_of(ctx, &item.process_id)?;
    let (_, approval) = project_settings(ctx, &project)?;
    let requester = input.actor.as_deref().map(str::trim).unwrap_or_default().to_string();
    if approval == "another_person"
        && let Some(cannot) = no_approver(ctx, &requester)?
    {
        return Err(AppError::conflict(cannot));
    }
    if input.reason.trim().is_empty() {
        return Err(AppError::invalid("say why the run should go on without this step's proof (reason)"));
    }
    let reason = short("reason", &input.reason)?;
    let holding = engine::holding(ctx, &item, &graph)?;
    let ways: Vec<_> = holding.iter().filter(|u| u.step == node.id).collect();
    let unmet = match (input.kind.as_deref(), ways.as_slice()) {
        (_, []) => {
            let open: bool = ctx.tx.query_row(
                "SELECT COUNT(*) > 0 FROM visits WHERE item_id = ?1 AND node_id = ?2 AND status = 'active'",
                params![item.id, node.id],
                |r| r.get(0),
            )?;
            return Err(AppError::conflict(if open {
                format!(
                    "'{}' is still under way (running, failing or waiting outside), so it holds nothing back yet: close it by hand first (which proves nothing), then bypass what that leaves unproven",
                    node.label()
                )
            } else {
                format!("'{}' does not hold this run back now: there is nothing to bypass", node.label())
            }));
        }
        (None, [one]) => *one,
        (None, _) => {
            return Err(AppError::invalid(format!(
                "'{}' holds this run back in two ways: say which to bypass (kind: action or progress)",
                node.label()
            )));
        }
        (Some(k), _) => *ways.iter().find(|u| u.kind == k).ok_or_else(|| {
            AppError::conflict(format!(
                "'{}' does not hold this run back by its {k} now: there is nothing to bypass",
                node.label()
            ))
        })?,
    };
    let open: Option<String> = ctx
        .tx
        .query_row(
            "SELECT id FROM bypasses WHERE item_id = ?1 AND node_id = ?2 AND kind = ?3 AND state IN ('requested', 'confirmed')",
            params![item.id, node.id, unmet.kind],
            |r| r.get(0),
        )
        .optional()?;
    if let Some(open) = open {
        return Err(AppError::conflict(format!("a bypass of '{}' is already pending ({open})", node.label())));
    }
    let waives = engine::standing(ctx, &item, &graph, &node.id, unmet.kind)?;
    let id = new_id("byp");
    ctx.tx.execute(
        "INSERT INTO bypasses (id, item_id, node_id, node_name, kind, waives, unmet, reason, approval, state, requested_by, requested_via, requested_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, 'requested', ?10, ?11, ?12)",
        params![
            id,
            item.id,
            node.id,
            node.label(),
            unmet.kind,
            waives.to_string(),
            unmet.why,
            reason,
            approval,
            requester,
            ctx.source,
            now()
        ],
    )?;
    load(ctx, &id)
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct ConfirmInput {
    bypass_id: String,
    /// The name of the step, typed out in full, as it is shown.
    typed: String,
    /// The person who confirms.
    actor: Option<String>,
}

fn bypass_confirm(ctx: &Ctx, input: ConfirmInput) -> Result<Value> {
    let who = as_person(ctx, &input.actor, "confirms")?;
    let b = pending(ctx, &input.bypass_id, &["requested"])?;
    still_allowed(ctx, &b)?;
    let name = b["node_name"].as_str().unwrap_or_default();
    if input.typed.trim() != name.trim() {
        return Err(AppError::invalid(format!("type the step's name exactly, '{name}', to confirm")));
    }
    if b["approval"] == "another_person"
        && let Some(cannot) = no_approver(ctx, who)?
    {
        return Err(AppError::conflict(cannot));
    }
    ctx.touch(None, b["item_id"].as_str());
    ctx.tx.execute(
        "UPDATE bypasses SET state = 'confirmed', confirmed_by = ?2, confirmed_at = ?3, confirmed_touch = ?4 WHERE id = ?1",
        params![input.bypass_id, who, now(), touch_of(ctx)],
    )?;
    load(ctx, &input.bypass_id)
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct DecideInput {
    bypass_id: String,
    /// The person who decides.
    actor: Option<String>,
    /// What they say about it, kept with the request.
    note: Option<String>,
}

fn bypass_approve(ctx: &Ctx, input: DecideInput) -> Result<Value> {
    let who = as_person(ctx, &input.actor, "approves")?;
    let b = pending(ctx, &input.bypass_id, &["confirmed"])?;
    still_allowed(ctx, &b)?;
    let confirmer = b["confirmed_by"].as_str().unwrap_or_default();
    let requester = b["requested_by"].as_str().unwrap_or_default();
    // With touches, the people are those whose keys were touched, compared by who they are; a
    // name declared without a touch is compared as a name.
    let confirmed_by_key = match b["confirmed_touch"].as_str() {
        Some(t) => crate::person_keys::toucher(ctx.tx, t)?,
        None => None,
    };
    let same_as_confirmer = match (&ctx.signer, &confirmed_by_key) {
        (Some(signer), Some(confirmer_id)) => signer.person_id == *confirmer_id,
        _ => person(who) == person(confirmer),
    };
    match b["approval"].as_str() {
        Some("another_person") => {
            if same_as_confirmer || person(who) == person(requester) {
                return Err(AppError::Forbidden(
                    "another person must approve this bypass: not the one who asked or confirmed it".into(),
                ));
            }
            let holds_role = match &ctx.signer {
                Some(signer) => matches!(signer.role.as_str(), "owner" | "approver"),
                None => approvers(ctx)?.iter().any(|a| person(a) == person(who)),
            };
            if !holds_role {
                return Err(AppError::Forbidden(format!(
                    "'{who}' does not hold the owner or approver role: they cannot approve a bypass"
                )));
            }
        }
        _ => {
            if !same_as_confirmer {
                return Err(AppError::Forbidden(format!("the person who confirmed this bypass ('{confirmer}') approves it")));
            }
        }
    }
    let item_id = b["item_id"].as_str().unwrap_or_default().to_string();
    let node_id = b["node_id"].as_str().unwrap_or_default().to_string();
    let (mut item, graph) = item_and_graph(ctx, &item_id)?;
    // Approving lets the run go on: not while a person holds it.
    crate::pause::refuse_if_paused(ctx, &item)?;
    ctx.touch(Some(&item.process_id), Some(&item.id));
    // Still blocked, for the same thing: what it was asked for has not moved on meanwhile.
    let kind = b["kind"].as_str().unwrap_or("action");
    let still = engine::holding(ctx, &item, &graph)?.iter().any(|u| u.step == node_id && u.kind == kind);
    if !still || engine::standing(ctx, &item, &graph, &node_id, kind)? != b["waives"] {
        return Err(AppError::conflict(format!(
            "'{}' no longer holds the run back for what this bypass was asked for: withdraw it, and ask again if it still must be bypassed",
            b["node_name"].as_str().unwrap_or_default()
        )));
    }
    ctx.tx.execute(
        "UPDATE bypasses SET state = 'approved', decided_by = ?2, decided_at = ?3, note = ?4, decided_touch = ?5, key_policy = ?6 WHERE id = ?1",
        params![
            input.bypass_id,
            who,
            now(),
            short("note", input.note.as_deref().unwrap_or(""))?,
            touch_of(ctx),
            crate::person_keys::policy(ctx.tx)?
        ],
    )?;
    engine::advance(ctx, &mut item, &graph)?;
    let mut out = load(ctx, &input.bypass_id)?;
    out["item_status"] = json!(item.status);
    Ok(out)
}

fn bypass_refuse(ctx: &Ctx, input: DecideInput) -> Result<Value> {
    let who = as_person(ctx, &input.actor, "refuses")?;
    let b = pending(ctx, &input.bypass_id, &["requested", "confirmed"])?;
    ctx.touch(None, b["item_id"].as_str());
    ctx.tx.execute(
        "UPDATE bypasses SET state = 'refused', decided_by = ?2, decided_at = ?3, note = ?4, decided_touch = ?5, key_policy = ?6 WHERE id = ?1",
        params![
            input.bypass_id,
            who,
            now(),
            short("note", input.note.as_deref().unwrap_or(""))?,
            touch_of(ctx),
            crate::person_keys::policy(ctx.tx)?
        ],
    )?;
    load(ctx, &input.bypass_id)
}

fn bypass_withdraw(ctx: &Ctx, input: DecideInput) -> Result<Value> {
    let who = as_person(ctx, &input.actor, "withdraws")?;
    let b = pending(ctx, &input.bypass_id, &["requested", "confirmed"])?;
    ctx.touch(None, b["item_id"].as_str());
    ctx.tx.execute(
        "UPDATE bypasses SET state = 'withdrawn', decided_by = ?2, decided_at = ?3, note = ?4, decided_touch = ?5, key_policy = ?6 WHERE id = ?1",
        params![
            input.bypass_id,
            who,
            now(),
            short("note", input.note.as_deref().unwrap_or(""))?,
            touch_of(ctx),
            crate::person_keys::policy(ctx.tx)?
        ],
    )?;
    load(ctx, &input.bypass_id)
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct ProjectInput {
    project_id: String,
}

fn settings_view(ctx: &Ctx, project_id: &str) -> Result<Value> {
    let (bypass, approval) = project_settings(ctx, project_id)?;
    let mut stmt = ctx.tx.prepare(
        "SELECT r.process_id, p.name, r.node_id, r.allowed, r.actor, r.at FROM bypass_rules r JOIN processes p ON p.id = r.process_id
          WHERE p.project_id = ?1 ORDER BY p.name, r.node_id",
    )?;
    let rules: Vec<Value> = stmt
        .query_map([project_id], |r| {
            Ok(json!({
                "process_id": r.get::<_, String>(0)?, "process_name": r.get::<_, String>(1)?,
                "node_id": r.get::<_, Option<String>>(2)?, "allowed": r.get::<_, i64>(3)? != 0,
                "actor": r.get::<_, String>(4)?, "at": r.get::<_, String>(5)?,
            }))
        })?
        .collect::<rusqlite::Result<_>>()?;
    Ok(json!({ "project_id": project_id, "bypass": bypass, "approval": approval, "rules": rules, "people": people(ctx)? }))
}

fn bypass_settings(ctx: &Ctx, input: ProjectInput) -> Result<Value> {
    settings_view(ctx, &input.project_id)
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct SettingsInput {
    project_id: String,
    /// `allowed`, `not_allowed` (a process or step may say otherwise), `forbidden` (whatever they
    /// say), or `unset`. Left out: unchanged.
    bypass: Option<String>,
    /// Who approves a bypass: `same_person` (who confirmed it, in a separate step) or
    /// `another_person` (someone else with the owner or approver role). Left out: unchanged.
    approval: Option<String>,
    actor: Option<String>,
}

fn bypass_configure(ctx: &Ctx, input: SettingsInput) -> Result<Value> {
    as_person(ctx, &input.actor, "sets who may")?;
    project_settings(ctx, &input.project_id)?;
    if let Some(b) = &input.bypass {
        let value = match b.as_str() {
            "allowed" | "not_allowed" | "forbidden" => Some(b.as_str()),
            "unset" => None,
            other => return Err(AppError::invalid(format!("bypass is allowed, not_allowed, forbidden or unset, not '{other}'"))),
        };
        ctx.tx.execute("UPDATE projects SET bypass = ?2 WHERE id = ?1", params![input.project_id, value])?;
    }
    if let Some(a) = &input.approval {
        if !matches!(a.as_str(), "same_person" | "another_person") {
            return Err(AppError::invalid(format!("approval is same_person or another_person, not '{a}'")));
        }
        ctx.tx.execute("UPDATE projects SET bypass_approval = ?2 WHERE id = ?1", params![input.project_id, a])?;
    }
    settings_view(ctx, &input.project_id)
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct RuleInput {
    process_id: String,
    /// One step of the process; left out, the process as a whole.
    node_id: Option<String>,
    /// `true` or `false`; null removes the setting, so the next level decides.
    allowed: Option<bool>,
    actor: Option<String>,
}

fn bypass_rule(ctx: &Ctx, input: RuleInput) -> Result<Value> {
    let who = as_person(ctx, &input.actor, "sets who may")?;
    let process = db::load_process(ctx.tx, &input.process_id)?;
    let project = process.project_id.clone().ok_or_else(|| AppError::invalid("a template has no bypass setting"))?;
    if let Some(node) = &input.node_id
        && process.graph.node(node).is_none()
    {
        return Err(AppError::not_found("node", node));
    }
    ctx.touch(Some(&process.id), None);
    let id = format!("{}/{}", process.id, input.node_id.as_deref().unwrap_or("*"));
    match input.allowed {
        None => {
            ctx.tx.execute("DELETE FROM bypass_rules WHERE id = ?1", [&id])?;
        }
        Some(a) => {
            ctx.tx.execute(
                "INSERT INTO bypass_rules (id, process_id, node_id, allowed, actor, at) VALUES (?1, ?2, ?3, ?4, ?5, ?6)
                 ON CONFLICT(id) DO UPDATE SET allowed = excluded.allowed, actor = excluded.actor, at = excluded.at",
                params![id, process.id, input.node_id, a as i64, who, now()],
            )?;
        }
    }
    settings_view(ctx, &project)
}

fn people(ctx: &Ctx) -> Result<Vec<Value>> {
    let mut stmt = ctx.tx.prepare("SELECT name, role FROM people ORDER BY name")?;
    let out = stmt
        .query_map([], |r| Ok(json!({ "name": r.get::<_, String>(0)?, "role": r.get::<_, String>(1)? })))?
        .collect::<rusqlite::Result<_>>()?;
    Ok(out)
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct PersonInput {
    /// The name the person acts under (`actor`).
    name: String,
    /// `owner`, `approver` or `member`; null removes the person.
    role: Option<String>,
    actor: Option<String>,
}

fn bypass_people(ctx: &Ctx, input: PersonInput) -> Result<Value> {
    as_person(ctx, &input.actor, "names who approves")?;
    let name = input.name.split_whitespace().collect::<Vec<_>>().join(" ");
    if name.is_empty() {
        return Err(AppError::invalid("give the person's name"));
    }
    let existing: Option<String> = {
        let mut stmt = ctx.tx.prepare("SELECT id, name FROM people")?;
        let all: Vec<(String, String)> = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<rusqlite::Result<_>>()?;
        all.into_iter().find(|(_, n)| person(n) == person(&name)).map(|(id, _)| id)
    };
    match (input.role.as_deref(), existing) {
        (None, Some(id)) => {
            ctx.tx.execute("DELETE FROM people WHERE id = ?1", [&id])?;
            // Their keys show nothing any more: someone named so again starts with none.
            crate::person_keys::remove_all_of(ctx, &id, input.actor.as_deref().unwrap_or(""))?;
        }
        (None, None) => return Err(AppError::not_found("person", &name)),
        (Some(role), _) if !matches!(role, "owner" | "approver" | "member") => {
            return Err(AppError::invalid(format!("a role is owner, approver or member, not '{role}'")));
        }
        (Some(role), Some(id)) => {
            ctx.tx.execute("UPDATE people SET role = ?2, name = ?3 WHERE id = ?1", params![id, role, name])?;
        }
        (Some(role), None) => {
            ctx.tx.execute(
                "INSERT INTO people (id, name, role, created_at) VALUES (?1, ?2, ?3, ?4)",
                params![new_id("per"), name, role, now()],
            )?;
        }
    }
    Ok(json!({ "people": people(ctx)? }))
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct NoInput {}

fn bypass_people_list(ctx: &Ctx, _: NoInput) -> Result<Value> {
    Ok(json!({ "people": people(ctx)? }))
}

pub fn ops() -> Vec<Op> {
    vec![
        op(
            "bypass_options",
            "GET",
            "/items/{item_id}/bypass",
            "What holds a run back now (each step, and why), whether each may be bypassed and which setting says so, who approves, and every bypass asked for this run. Read only.",
            bypass_options,
        ),
        op(
            "bypass_request",
            "POST",
            "/items/{item_id}/bypass",
            "Ask to let a run past one mandatory step that holds it back now, with a reason. Nothing moves yet: a person confirms the request by typing the step's name, then it is approved (by that person in a separate step, or by another person with the owner or approver role, as the project says). An approved bypass never makes the step accepted: it is reported as bypassed.",
            bypass_request,
        ),
        op(
            "bypass_confirm",
            "POST",
            "/bypasses/{bypass_id}/confirm",
            "Confirm a bypass request by typing the step's name exactly. A person only.",
            bypass_confirm,
        )
        .person_only(),
        op(
            "bypass_approve",
            "POST",
            "/bypasses/{bypass_id}/approve",
            "Approve a confirmed bypass: the run goes on past the step. Checked again first: the step must still hold the run back for what the request named. A person only.",
            bypass_approve,
        )
        .person_only(),
        op("bypass_refuse", "POST", "/bypasses/{bypass_id}/refuse", "Refuse a pending bypass. A person only.", bypass_refuse)
            .person_only(),
        op("bypass_withdraw", "POST", "/bypasses/{bypass_id}/withdraw", "Withdraw a pending bypass. A person only.", bypass_withdraw)
            .person_only(),
        op(
            "bypass_settings",
            "GET",
            "/projects/{project_id}/bypass",
            "Whether the project's mandatory steps may be bypassed, who approves, the settings of its processes and steps, and the people named on this desktop. Read only.",
            bypass_settings,
        ),
        op(
            "bypass_configure",
            "PUT",
            "/projects/{project_id}/bypass",
            "Set whether the project's mandatory steps may be bypassed (allowed, not_allowed, forbidden, unset) and who approves (same_person, another_person). A person only.",
            bypass_configure,
        )
        .person_only(),
        op(
            "bypass_rule",
            "PUT",
            "/processes/{process_id}/bypass",
            "Set whether a process, or one step of it, may be bypassed (true, false, or null to leave it to the next level). The project's 'forbidden' wins over it. A person only.",
            bypass_rule,
        )
        .person_only(),
        op("bypass_people_list", "GET", "/people", "The people named on this desktop and their roles. Read only.", bypass_people_list),
        op(
            "bypass_people",
            "PUT",
            "/people",
            "Name a person and their role (owner, approver, member), or remove them (role null). Names are declared, not authenticated. A person only.",
            bypass_people,
        )
        .person_only(),
    ]
}
