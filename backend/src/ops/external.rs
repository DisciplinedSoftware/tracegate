//! External actions: work done outside Tracegate, by a system that answers when it is done.
//!
//! A state with `data.external` makes one request when it is entered, in the same transaction. No
//! worker waits for it and it has no time limit (put a timer boundary event on the state for one).
//! A responder (any program that calls these operations) takes it:
//!
//! ```text
//! pending ──claim──▶ claimed ──acknowledge(run id)──▶ running ──submit(result)──▶ completed
//!    │                  │  ╰──submit (a result before the acknowledgement)──────────▶ completed
//!    │                  ╰──release (nothing was started outside)──▶ pending
//!    ╰─ the state ends ─▶ withdrawn                  (never handed out: nothing to stop)
//! claimed / running ── the state ends, or external_cancel ──▶ cancel_requested
//!                       ──external_cancelled (the responder stopped the run outside)──▶ cancelled
//! ```
//!
//! The request's `operation_id` is its idempotency key: a responder sends it with whatever it
//! starts outside, and after a crash looks the operation up there before starting anything again.
//! A request taken but never acknowledged may or may not have started something outside: only a
//! person settles that (`external_reconcile`), with the rules of protected commands.

use rusqlite::{OptionalExtension, params};
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{Map, Value, json};

use super::{Ctx, Op, op};
use crate::db::{self, new_id, now};
use crate::engine;
use crate::error::{AppError, Result};
use crate::model::{DEFAULT_POOL, ResultContract};

pub fn ops() -> Vec<Op> {
    vec![
        op(
            "external_list",
            "GET",
            "/external-requests",
            "List the requests of external actions: work done outside Tracegate that a state waits for. Filter by status (pending, claimed, running, completed, withdrawn, cancel_requested, cancelled), type, pool, owner, item or operation_id (to find the request of an operation after a crash).",
            external_list,
        ),
        op(
            "external_get",
            "GET",
            "/external-requests/{request_id}",
            "Get one external request: its frozen input, result contract, status, run id outside, result, cancellation and the decisions people took about it.",
            external_get,
        ),
        op(
            "external_claim",
            "POST",
            "/external-requests/claim",
            "For responders: take the oldest pending request of the given types and pools. Returns the request with its input, result contract, `operation_id` (send it with what you start outside, as its idempotency key) and a `token` for the calls that follow, or request=null. A request this owner took and did not acknowledge yet is given back first: look its operation up outside before starting anything.",
            external_claim,
        )
        .quiet(),
        op(
            "external_acknowledge",
            "POST",
            "/external-requests/{request_id}/acknowledge",
            "For responders: say which run was started outside for the request (`external_run_id`). Sending the same again is harmless; a different run id is refused. `cancel` in the answer is true when the request was cancelled meanwhile: stop that run and confirm with external_cancelled.",
            external_acknowledge,
        ),
        op(
            "external_submit",
            "POST",
            "/external-requests/{request_id}/submit",
            "For responders: send the result of a request, a result envelope checked against its contract. When it meets it, the result is kept under the node's id and the state ends, once. `accepted: false` says why it was not used (it does not meet the contract: send a corrected one; or the state no longer waits for it: it is kept on record). An identical result sent again gets the same answer; a different one after it was accepted is refused.",
            external_submit,
        ),
        op(
            "external_release",
            "POST",
            "/external-requests/{request_id}/release",
            "For responders: give back a request you took when nothing was started outside for it. It is pending again, with the same operation id.",
            external_release,
        ),
        op(
            "external_cancel",
            "POST",
            "/external-requests/{request_id}/cancel",
            "For people: stop waiting for a request. One nobody took is withdrawn; one a responder holds is marked cancel_requested until the responder confirms the run outside was stopped (external_cancelled). The state stays open, for a person to close.",
            external_cancel,
        ),
        op(
            "external_cancelled",
            "POST",
            "/external-requests/{request_id}/cancelled",
            "For responders: confirm that the run outside was stopped (or never started) after a cancellation request.",
            external_cancelled,
        ),
        op(
            "external_reconcile",
            "POST",
            "/external-requests/{request_id}/reconcile",
            "For people: settle a request whose responder is gone (claimed or running). Give `actor`, `reason`, the request's `operation_id` and `evidence` of what you found outside. `confirm` records the result the work outside did produce (a result envelope in `result`, citing documents of the item or locators) and ends the state. `retry` makes it pending again under the same operation id, for another responder; it needs `prior_finished: true`, saying nothing runs outside for it any more (or it is fenced off). `block` records that it stays as it is.",
            external_reconcile,
        ),
    ]
}

const VIEW_COLS: &str = "id, operation_id, item_id, process_id, visit_id, node_id, node_name, type, pool, input, contract,
     snapshot_id, definition_digest, status, owner, claimed_at, external_run_id, acknowledged_at, outcome, result,
     diagnostic, late_result, cancel_reason, cancel_requested_at, cancelled_at, recovery, recovery_reason, created_at,
     updated_at, finished_at, token, result_digest, receipt";

/// A request as stored. `token` and the receipt are not shown in views.
pub(crate) struct Request {
    view: Map<String, Value>,
    token: Option<String>,
    result_digest: Option<String>,
    receipt: Option<String>,
}

impl Request {
    pub(crate) fn s(&self, key: &str) -> &str {
        self.view.get(key).and_then(Value::as_str).unwrap_or_default()
    }
    pub(crate) fn id(&self) -> &str {
        self.s("id")
    }
    fn status(&self) -> &str {
        self.s("status")
    }
    fn contract(&self) -> Result<ResultContract> {
        Ok(serde_json::from_value(self.view["contract"].clone())?)
    }
}

fn from_row(r: &rusqlite::Row) -> rusqlite::Result<Request> {
    let mut view = Map::new();
    let names = [
        "id",
        "operation_id",
        "item_id",
        "process_id",
        "visit_id",
        "node_id",
        "node_name",
        "type",
        "pool",
        "input",
        "contract",
        "snapshot_id",
        "definition_digest",
        "status",
        "owner",
        "claimed_at",
        "external_run_id",
        "acknowledged_at",
        "outcome",
        "result",
        "diagnostic",
        "late_result",
        "cancel_reason",
        "cancel_requested_at",
        "cancelled_at",
        "recovery",
        "recovery_reason",
        "created_at",
        "updated_at",
        "finished_at",
    ];
    for (i, name) in names.iter().enumerate() {
        let text: Option<String> = r.get(i)?;
        let value = match (*name, text) {
            (_, None) => Value::Null,
            ("input" | "contract" | "result" | "late_result", Some(t)) => serde_json::from_str(&t).unwrap_or(Value::String(t)),
            (_, Some(t)) => Value::String(t),
        };
        view.insert(name.to_string(), value);
    }
    Ok(Request { view, token: r.get(names.len())?, result_digest: r.get(names.len() + 1)?, receipt: r.get(names.len() + 2)? })
}

fn load(ctx: &Ctx, id: &str) -> Result<Request> {
    ctx.tx
        .query_row(&format!("SELECT {VIEW_COLS} FROM external_requests WHERE id = ?1"), [id], from_row)
        .optional()?
        .ok_or_else(|| AppError::not_found("external request", id))
}

/// The operations a person may take on a request now.
fn recovery_actions(r: &Request) -> Vec<&'static str> {
    match (r.status(), r.s("recovery")) {
        ("claimed" | "running", "blocked") => vec!["confirm", "retry"],
        ("claimed" | "running", _) => vec!["confirm", "retry", "block"],
        _ => vec![],
    }
}

fn full_view(ctx: &Ctx, r: &Request) -> Result<Value> {
    let mut out = Value::Object(r.view.clone());
    let mut stmt = ctx.tx.prepare(
        "SELECT action, actor, reason, evidence, result, at FROM external_recoveries WHERE request_id = ?1 ORDER BY at, rowid",
    )?;
    let recoveries = stmt
        .query_map([r.id()], |row| {
            Ok(json!({
                "action": row.get::<_, String>(0)?,
                "actor": row.get::<_, String>(1)?,
                "reason": row.get::<_, String>(2)?,
                "evidence": serde_json::from_str::<Value>(&row.get::<_, String>(3)?).unwrap_or(json!([])),
                "result": row.get::<_, Option<String>>(4)?.and_then(|t| serde_json::from_str::<Value>(&t).ok()),
                "at": row.get::<_, String>(5)?,
            }))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    out["recoveries"] = json!(recoveries);
    out["recovery_actions"] = json!(recovery_actions(r));
    Ok(out)
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct ListInput {
    status: Option<String>,
    #[serde(rename = "type")]
    kind: Option<String>,
    pool: Option<String>,
    owner: Option<String>,
    item_id: Option<String>,
    operation_id: Option<String>,
    /// Maximum number of requests, newest first. Default 100, at most 1000.
    limit: Option<i64>,
}

fn external_list(ctx: &Ctx, input: ListInput) -> Result<Value> {
    let mut stmt = ctx.tx.prepare(&format!(
        "SELECT {VIEW_COLS} FROM external_requests
          WHERE (?1 IS NULL OR status = ?1) AND (?2 IS NULL OR type = ?2) AND (?3 IS NULL OR pool = ?3)
            AND (?4 IS NULL OR owner = ?4) AND (?5 IS NULL OR item_id = ?5) AND (?6 IS NULL OR operation_id = ?6)
          ORDER BY created_at DESC, rowid DESC LIMIT ?7"
    ))?;
    let requests = stmt
        .query_map(
            params![
                input.status,
                input.kind,
                input.pool,
                input.owner,
                input.item_id,
                input.operation_id,
                input.limit.unwrap_or(100).clamp(1, 1000)
            ],
            from_row,
        )?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(json!({ "requests": requests.into_iter().map(|r| Value::Object(r.view)).collect::<Vec<_>>() }))
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct IdInput {
    request_id: String,
}

fn external_get(ctx: &Ctx, input: IdInput) -> Result<Value> {
    full_view(ctx, &load(ctx, &input.request_id)?)
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct ClaimInput {
    /// Who takes it: the responder's name. Required.
    owner: String,
    /// The pools to take from. Default: `default`.
    #[serde(default)]
    pools: Vec<String>,
    /// The types of request it handles. Default: any.
    #[serde(default)]
    types: Vec<String>,
}

fn external_claim(ctx: &Ctx, input: ClaimInput) -> Result<Value> {
    let owner = input.owner.trim();
    if owner.is_empty() {
        return Err(AppError::invalid("owner is required: a request is held by the responder that took it"));
    }
    let pools = if input.pools.is_empty() { vec![DEFAULT_POOL.to_string()] } else { input.pools.clone() };
    let pools_json = json!(pools).to_string();
    let types_json = json!(input.types).to_string();
    let filter =
        "pool IN (SELECT value FROM json_each(?1)) AND (json_array_length(?2) = 0 OR type IN (SELECT value FROM json_each(?2)))";
    // What this owner took and did not acknowledge comes back first: it may have started something.
    let again: Option<String> = ctx
        .tx
        .query_row(
            &format!(
                "SELECT id FROM external_requests WHERE status = 'claimed' AND owner = ?3 AND recovery = '' AND {filter}
                 ORDER BY claimed_at, rowid LIMIT 1"
            ),
            params![pools_json, types_json, owner],
            |r| r.get(0),
        )
        .optional()?;
    let (id, again) = match again {
        Some(id) => (id, true),
        None => {
            // The same scheduler as the workers': the request is taken with what it needs, held
            // until it ends, without a worker.
            let Some(id) = crate::locks::pick(ctx, |c| {
                c.kind == "request"
                    && pools.contains(&c.pool)
                    && (input.types.is_empty() || c.needs.first().is_some_and(|t| input.types.contains(t)))
            })?
            else {
                return Ok(json!({ "request": null }));
            };
            let at = now();
            ctx.tx.execute(
                "UPDATE external_requests SET status = 'claimed', owner = ?2, token = ?3, claimed_at = ?4, updated_at = ?4
                 WHERE id = ?1",
                params![id, owner, new_id("ext_tok"), at],
            )?;
            (id, false)
        }
    };
    let r = load(ctx, &id)?;
    ctx.touch(Some(r.s("process_id")), Some(r.s("item_id")));
    let mut out = Value::Object(r.view.clone());
    out["token"] = json!(r.token);
    out["claimed_again"] = json!(again);
    Ok(json!({ "request": out }))
}

/// The request, held with this token.
pub(crate) fn held(ctx: &Ctx, id: &str, token: &str) -> Result<Request> {
    let r = load(ctx, id)?;
    if r.token.as_deref() != Some(token) || token.is_empty() {
        return Err(AppError::conflict(format!(
            "external request '{id}' is not held with this token (it is {}); stop working on it",
            r.status()
        )));
    }
    ctx.touch(Some(r.s("process_id")), Some(r.s("item_id")));
    Ok(r)
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct AckInput {
    request_id: String,
    token: String,
    /// The id of the run outside, e.g. a batch job number.
    external_run_id: String,
}

fn external_acknowledge(ctx: &Ctx, input: AckInput) -> Result<Value> {
    let r = held(ctx, &input.request_id, &input.token)?;
    let run_id = input.external_run_id.trim();
    if run_id.is_empty() {
        return Err(AppError::invalid("external_run_id is required"));
    }
    match r.view.get("external_run_id").and_then(Value::as_str) {
        Some(known) if known == run_id => {}
        Some(known) => {
            return Err(AppError::conflict(format!(
                "external request '{}' was acknowledged with run '{known}', not '{run_id}'",
                r.id()
            )));
        }
        None => {
            let at = now();
            ctx.tx.execute(
                "UPDATE external_requests SET external_run_id = ?2, acknowledged_at = ?3, updated_at = ?3,
                        status = CASE WHEN status = 'claimed' THEN 'running' ELSE status END
                  WHERE id = ?1",
                params![r.id(), run_id, at],
            )?;
        }
    }
    let r = load(ctx, r.id())?;
    let cancel = matches!(r.status(), "cancel_requested" | "cancelled" | "withdrawn");
    Ok(json!({ "request": Value::Object(r.view), "cancel": cancel }))
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct SubmitInput {
    request_id: String,
    token: String,
    /// The request's operation_id: a result for another operation is refused.
    operation_id: String,
    /// The run outside that produced it, when not acknowledged before.
    external_run_id: Option<String>,
    /// The result envelope: { tracegate_result: 1, operation_id, outcome, data, evidence }.
    result: Value,
}

fn external_submit(ctx: &Ctx, input: SubmitInput) -> Result<Value> {
    let r = load(ctx, &input.request_id)?;
    ctx.touch(Some(r.s("process_id")), Some(r.s("item_id")));
    if input.operation_id != r.s("operation_id") {
        return Err(AppError::conflict(format!(
            "external request '{}' is operation '{}', not '{}'; this result belongs elsewhere",
            r.id(),
            r.s("operation_id"),
            input.operation_id
        )));
    }
    let digest = crate::snapshot::sha256_hex(
        crate::snapshot::canonical(&json!({ "result": input.result, "external_run_id": input.external_run_id })).as_bytes(),
    );
    if r.status() == "completed" {
        if r.result_digest.as_deref() == Some(digest.as_str()) {
            let mut receipt: Value = r.receipt.as_deref().and_then(|t| serde_json::from_str(t).ok()).unwrap_or(json!({}));
            receipt["duplicate"] = json!(true);
            return Ok(receipt);
        }
        return Err(AppError::conflict(format!(
            "external request '{}' already has a different result; this one is refused",
            r.id()
        )));
    }
    let held = r.token.as_deref() == Some(input.token.as_str()) && !input.token.is_empty();
    let visit_open = db::load_visit(ctx.tx, r.s("visit_id")).is_ok_and(|v| v.status == "active");
    if !held || !matches!(r.status(), "claimed" | "running") || !visit_open {
        // Too late, or from a responder that no longer holds it: kept on record, not used.
        ctx.tx.execute(
            "UPDATE external_requests SET late_result = ?2, updated_at = ?3 WHERE id = ?1",
            params![
                r.id(),
                json!({ "result": input.result, "external_run_id": input.external_run_id, "at": now() }).to_string(),
                now()
            ],
        )?;
        return Ok(json!({
            "accepted": false,
            "recorded": true,
            "request": Value::Object(load(ctx, r.id())?.view),
            "message": format!(
                "The request is {}{}: the result was kept on record and not used.",
                r.status(),
                if held { "" } else { " and not held with this token" }
            ),
        }));
    }
    let run_id = match (r.view.get("external_run_id").and_then(Value::as_str), input.external_run_id.as_deref()) {
        (Some(known), Some(given)) if known != given => {
            return Err(AppError::conflict(format!("external request '{}' runs as '{known}' outside, not '{given}'", r.id())));
        }
        (Some(known), _) => Some(known.to_string()),
        (None, given) => given.map(str::to_string),
    };
    let contract = r.contract()?;
    let definition_digest = r.view.get("definition_digest").and_then(Value::as_str).map(str::to_string);
    let checked = crate::contract::validate(
        ctx.tx,
        ctx.app,
        &input.result,
        &crate::contract::Expect {
            contract: &contract,
            operation_id: r.s("operation_id"),
            item_id: r.s("item_id"),
            attempt: Some((r.id(), r.id())),
            exit_code: None,
            definition_digest: definition_digest.as_deref(),
        },
    );
    let accepted = match checked {
        Ok(a) => a,
        Err(problem) => {
            let problem = format!("The result does not meet its contract: {problem}");
            ctx.tx.execute(
                "UPDATE external_requests SET diagnostic = ?2, updated_at = ?3 WHERE id = ?1",
                params![r.id(), problem, now()],
            )?;
            return Ok(json!({ "accepted": false, "problem": problem, "request": Value::Object(load(ctx, r.id())?.view) }));
        }
    };
    let at = now();
    let mut result = Map::new();
    result.insert("ok".into(), json!(true));
    result.insert("outcome".into(), json!(accepted.outcome));
    result.insert("data".into(), Value::Object(accepted.data));
    result.insert("evidence".into(), json!(accepted.evidence));
    result.insert("operation_id".into(), json!(r.s("operation_id")));
    result.insert("request_id".into(), json!(r.id()));
    result.insert("external_run_id".into(), json!(run_id));
    ctx.tx.execute(
        "UPDATE external_requests SET status = 'completed', outcome = ?2, result = ?3, result_digest = ?4, external_run_id = ?5,
                acknowledged_at = COALESCE(acknowledged_at, ?6), diagnostic = '', finished_at = ?6, updated_at = ?6
          WHERE id = ?1",
        params![r.id(), accepted.outcome, input.result.to_string(), digest, run_id, at],
    )?;
    super::storage::record_evidence(ctx, &cited(&r, "external_result", Some(&accepted.outcome), ""), &accepted.evidence)?;
    if let Err(problem) = engine::external_answered(ctx, r.s("item_id"), r.s("visit_id"), Value::Object(result))? {
        ctx.tx.execute(
            "UPDATE external_requests SET diagnostic = ?2 WHERE id = ?1",
            params![
                r.id(),
                format!("The result was accepted, but the item could not move on: {problem}. Correct the diagram, then let the engine check again.")
            ],
        )?;
    }
    let receipt = json!({ "accepted": true, "request": Value::Object(load(ctx, r.id())?.view) });
    ctx.tx.execute("UPDATE external_requests SET receipt = ?2 WHERE id = ?1", params![r.id(), receipt.to_string()])?;
    Ok(receipt)
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct ReleaseInput {
    request_id: String,
    token: String,
    /// Why it is given back.
    reason: Option<String>,
}

fn external_release(ctx: &Ctx, input: ReleaseInput) -> Result<Value> {
    let r = held(ctx, &input.request_id, &input.token)?;
    if r.status() != "claimed" {
        return Err(AppError::conflict(format!(
            "external request '{}' is {}; only a request nothing was started for can be given back",
            r.id(),
            r.status()
        )));
    }
    ctx.tx.execute(
        "UPDATE external_requests SET status = 'pending', owner = NULL, token = NULL, claimed_at = NULL, diagnostic = ?2,
                updated_at = ?3 WHERE id = ?1",
        params![r.id(), input.reason.map(|w| format!("Given back: {w}")).unwrap_or_default(), now()],
    )?;
    Ok(json!({ "request": Value::Object(load(ctx, r.id())?.view) }))
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct CancelInput {
    request_id: String,
    /// Who cancels it. Required.
    actor: String,
    /// Why. Required.
    reason: String,
}

fn external_cancel(ctx: &Ctx, input: CancelInput) -> Result<Value> {
    let r = load(ctx, &input.request_id)?;
    ctx.touch(Some(r.s("process_id")), Some(r.s("item_id")));
    let (actor, reason) = (input.actor.trim(), input.reason.trim());
    if actor.is_empty() || reason.is_empty() {
        return Err(AppError::invalid("actor and reason are required"));
    }
    if !matches!(r.status(), "pending" | "claimed" | "running") {
        return Err(AppError::conflict(format!("external request '{}' is {}; there is nothing to cancel", r.id(), r.status())));
    }
    let why = format!("Cancelled by {actor}: {reason}");
    engine::withdraw_requests(ctx, "id", r.id(), &why)?;
    // The state stays open, with a note for whoever closes it.
    let visit_id = r.s("visit_id").to_string();
    if db::load_visit(ctx.tx, &visit_id).is_ok_and(|v| v.status == "active") {
        engine::set_meta(ctx, &visit_id, |m| {
            m.insert(
                "problem".into(),
                json!(format!("The external request was cancelled ({why}). Close the state by hand to go on.")),
            );
        })?;
    }
    full_view(ctx, &load(ctx, r.id())?)
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct CancelledInput {
    request_id: String,
    token: String,
    /// What was done outside, for the record.
    note: Option<String>,
}

fn external_cancelled(ctx: &Ctx, input: CancelledInput) -> Result<Value> {
    let r = held(ctx, &input.request_id, &input.token)?;
    match r.status() {
        "cancelled" => {}
        "cancel_requested" => {
            let at = now();
            ctx.tx.execute(
                "UPDATE external_requests SET status = 'cancelled', cancelled_at = ?2, finished_at = ?2, updated_at = ?2, token = NULL,
                        diagnostic = ?3 WHERE id = ?1",
                params![r.id(), at, input.note.unwrap_or_default()],
            )?;
        }
        other => {
            return Err(AppError::conflict(format!(
                "external request '{}' is {other}; it was not asked to be cancelled",
                r.id()
            )));
        }
    }
    Ok(json!({ "request": Value::Object(load(ctx, r.id())?.view) }))
}

#[derive(Deserialize, JsonSchema, Clone, Copy, PartialEq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
enum ReconcileAction {
    Confirm,
    Retry,
    Block,
}

#[derive(Deserialize, JsonSchema, serde::Serialize)]
#[serde(deny_unknown_fields)]
struct EvidenceInput {
    role: String,
    document_id: Option<String>,
    locator: Option<String>,
    sha256: Option<String>,
    description: Option<String>,
    /// Set by Tracegate on a `file://` locator it read (see `storage::resolve_locators`).
    #[schemars(skip)]
    #[serde(rename = "tracegate_read_sha256", skip_serializing_if = "Option::is_none")]
    read: Option<String>,
    #[schemars(skip)]
    #[serde(rename = "tracegate_unread", skip_serializing_if = "Option::is_none")]
    unread: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct ReconcileInput {
    request_id: String,
    operation_id: String,
    action: ReconcileAction,
    actor: String,
    reason: String,
    #[serde(default)]
    evidence: Vec<EvidenceInput>,
    /// confirm: the result envelope of what the work outside produced.
    result: Option<Value>,
    /// confirm: the run outside, when known.
    external_run_id: Option<String>,
    /// retry: nothing runs outside for this operation any more (or it is fenced off). Required to be true.
    prior_finished: Option<bool>,
}

fn external_reconcile(ctx: &Ctx, input: ReconcileInput) -> Result<Value> {
    let r = load(ctx, &input.request_id)?;
    ctx.touch(Some(r.s("process_id")), Some(r.s("item_id")));
    if input.operation_id != r.s("operation_id") {
        return Err(AppError::conflict(format!(
            "external request '{}' is operation '{}', not '{}'",
            r.id(),
            r.s("operation_id"),
            input.operation_id
        )));
    }
    let action = serde_json::to_value(input.action)?.as_str().unwrap_or_default().to_string();
    if !recovery_actions(&r).contains(&action.as_str()) {
        return Err(AppError::conflict(format!(
            "external request '{}' is {}; it cannot be reconciled with '{action}' now",
            r.id(),
            r.status()
        )));
    }
    let (actor, reason) = (input.actor.trim(), input.reason.trim());
    if actor.is_empty() || reason.is_empty() {
        return Err(AppError::invalid("actor and reason are required: a reconciliation is kept on record with both"));
    }
    let mut checked = Vec::new();
    for (i, e) in input.evidence.iter().enumerate() {
        checked.push(
            crate::contract::check_evidence_for(ctx.tx, ctx.app, &serde_json::to_value(e)?, r.s("item_id"), None)
                .map_err(|why| AppError::invalid(format!("evidence {}: {why}", i + 1)))?,
        );
    }
    if input.action != ReconcileAction::Block && checked.is_empty() {
        return Err(AppError::invalid(format!("{action} needs evidence of what was found")));
    }
    super::storage::record_evidence(ctx, &cited(&r, "reconciliation", None, actor), &checked)?;
    let at = now();
    let mut kept_result = None;
    match input.action {
        ReconcileAction::Confirm => {
            let envelope =
                input.result.clone().ok_or_else(|| AppError::invalid("confirm needs the result envelope (`result`)"))?;
            let contract = r.contract()?;
            let definition_digest = r.view.get("definition_digest").and_then(Value::as_str).map(str::to_string);
            let accepted = crate::contract::validate(
                ctx.tx,
                ctx.app,
                &envelope,
                &crate::contract::Expect {
                    contract: &contract,
                    operation_id: r.s("operation_id"),
                    item_id: r.s("item_id"),
                    attempt: None,
                    exit_code: None,
                    definition_digest: definition_digest.as_deref(),
                },
            )
            .map_err(|why| AppError::invalid(format!("the result does not meet its contract: {why}")))?;
            let run_id = input
                .external_run_id
                .clone()
                .or_else(|| r.view.get("external_run_id").and_then(Value::as_str).map(str::to_string));
            ctx.tx.execute(
                "UPDATE external_requests SET status = 'completed', outcome = ?2, result = ?3, external_run_id = ?4, token = NULL,
                        recovery = 'confirmed', recovery_reason = ?5, finished_at = ?6, updated_at = ?6 WHERE id = ?1",
                params![r.id(), accepted.outcome, envelope.to_string(), run_id, format!("Confirmed by {actor}: {reason}"), at],
            )?;
            let mut result = Map::new();
            result.insert("ok".into(), json!(true));
            result.insert("outcome".into(), json!(accepted.outcome));
            result.insert("data".into(), Value::Object(accepted.data));
            result.insert("evidence".into(), json!(accepted.evidence));
            result.insert("operation_id".into(), json!(r.s("operation_id")));
            result.insert("request_id".into(), json!(r.id()));
            result.insert("external_run_id".into(), json!(run_id));
            result.insert("confirmed_by".into(), json!(actor));
            super::storage::record_evidence(
                ctx,
                &cited(&r, "reconciliation", Some(&accepted.outcome), actor),
                &accepted.evidence,
            )?;
            if let Err(problem) = engine::external_answered(ctx, r.s("item_id"), r.s("visit_id"), Value::Object(result))? {
                ctx.tx.execute(
                    "UPDATE external_requests SET diagnostic = ?2 WHERE id = ?1",
                    params![r.id(), format!("The result was confirmed, but the item could not move on: {problem}.")],
                )?;
            }
            kept_result = Some(envelope);
        }
        ReconcileAction::Retry => {
            if input.prior_finished != Some(true) {
                return Err(AppError::invalid(
                    "retry needs prior_finished: true: nothing may run outside for this operation any more before another responder takes it",
                ));
            }
            ctx.tx.execute(
                "UPDATE external_requests SET status = 'pending', owner = NULL, token = NULL, claimed_at = NULL, external_run_id = NULL,
                        acknowledged_at = NULL, recovery = 'retry_authorized', recovery_reason = ?2, updated_at = ?3 WHERE id = ?1",
                params![r.id(), format!("Handed out again by {actor}: {reason}"), at],
            )?;
        }
        ReconcileAction::Block => {
            ctx.tx.execute(
                "UPDATE external_requests SET recovery = 'blocked', recovery_reason = ?2, updated_at = ?3 WHERE id = ?1",
                params![r.id(), format!("Blocked by {actor}: {reason}"), at],
            )?;
        }
    }
    ctx.tx.execute(
        "INSERT INTO external_recoveries (id, request_id, operation_id, action, actor, reason, evidence, result, at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
        params![
            new_id("rec"),
            r.id(),
            r.s("operation_id"),
            action,
            actor,
            reason,
            json!(checked).to_string(),
            kept_result.map(|v| v.to_string()),
            at
        ],
    )?;
    full_view(ctx, &load(ctx, r.id())?)
}

/// What an item still has going on outside, for the views of the item.
pub fn requests_of_item(tx: &rusqlite::Transaction, item_id: &str) -> Result<Vec<Value>> {
    let mut stmt =
        tx.prepare(&format!("SELECT {VIEW_COLS} FROM external_requests WHERE item_id = ?1 ORDER BY created_at, rowid"))?;
    let rows = stmt.query_map([item_id], from_row)?.collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows.into_iter().map(|r| Value::Object(r.view)).collect())
}

/// Where evidence about an external request was cited.
fn cited<'a>(r: &'a Request, kind: &'a str, outcome: Option<&'a str>, actor: &'a str) -> super::storage::Cited<'a> {
    super::storage::Cited {
        kind,
        item_id: r.s("item_id"),
        visit_id: Some(r.s("visit_id")),
        node_id: Some(r.s("node_id")),
        operation_id: Some(r.s("operation_id")),
        job_id: None,
        attempt_id: None,
        request_id: Some(r.id()),
        outcome,
        actor: if actor.is_empty() { r.s("owner") } else { actor },
    }
}
