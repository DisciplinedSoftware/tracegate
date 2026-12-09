//! Messages and signals: what the outside world, or another item, tells a waiting state.

use rusqlite::params;
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{Map, Value, json};

use super::{Ctx, Op, op};
use crate::db::{self, Subscription};
use crate::engine;
use crate::error::{AppError, Result};

pub fn ops() -> Vec<Op> {
    vec![
        op(
            "message_publish",
            "POST",
            "/messages",
            "Send a message to the one state that waits for it (a message event, a receive task, a message boundary event, an event-based gate), or start the process whose start event waits for it. `key` picks the receiver among several by its correlation key; `item_id` names the item outright. A start that needs several events remembers the message (`remembered`) and creates its item when the last has come. When nobody waits, `delivered` is false; with `ttl` the message is then kept that long for the first state that comes to wait for it.",
            message_publish,
        ),
        op(
            "signal_publish",
            "POST",
            "/signals",
            "Broadcast a signal: every state waiting for it receives it, and every process whose start event waits for it starts a new item.",
            signal_publish,
        ),
        op(
            "condition_publish",
            "POST",
            "/conditions",
            "Offer variables to the processes whose start event waits for a condition (`data.event_type: conditional`): each one whose condition holds for these variables starts a new item with them. A conditional start with `data.check_every` is also looked at by the engine itself, with no variables: it can go by the clock (FEEL `now()`, `today()`).",
            condition_publish,
        ),
        op(
            "subscription_list",
            "GET",
            "/subscriptions",
            "List what states are waiting to hear: messages (with the correlation key they expect) and signals. Open ones by default. `starts` lists the events that starts needing several of them (a parallel multiple start event, a parallel event-based gate that creates the item) have had so far; their item is created when the last one comes.",
            subscription_list,
        ),
    ]
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct MessageInput {
    /// The message name the waiting state names in `data.message`.
    name: String,
    /// The correlation key. A state that expects a key only takes a message with that key.
    key: Option<String>,
    /// Deliver to this item, whatever its key.
    item_id: Option<String>,
    /// Variables the message carries; they are set on the receiving item.
    variables: Option<Map<String, Value>>,
    /// When the message starts a new item: its name.
    item_name: Option<String>,
    /// How long to keep the message when nobody waits for it yet: `30s`, `10m`, `PT1H`. Default: what the
    /// server was started with (`--message-ttl`), which is not kept unless set.
    ttl: Option<String>,
    /// Who sends it, for the audit log.
    #[allow(dead_code)] // recorded by the audit log from the raw input
    actor: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct ConditionInput {
    /// The variables the conditions are looked at with; a started item begins with them.
    variables: Map<String, Value>,
    /// The name of the items this starts. Default: the process name and the time.
    item_name: Option<String>,
    /// Who offers them, for the audit log.
    #[allow(dead_code)] // recorded by the audit log from the raw input
    actor: Option<String>,
}

fn condition_publish(ctx: &Ctx, input: ConditionInput) -> Result<Value> {
    let report =
        engine::publish_condition(ctx, &input.variables, input.item_name.as_deref().map(str::trim).filter(|n| !n.is_empty()))?;
    for started in report["started"].as_array().into_iter().flatten() {
        ctx.touch(started["process_id"].as_str(), started["item_id"].as_str());
    }
    Ok(report)
}

fn message_publish(ctx: &Ctx, input: MessageInput) -> Result<Value> {
    let name = input.name.trim();
    if name.is_empty() {
        return Err(AppError::invalid("name is required"));
    }
    let ttl = match input.ttl.as_deref().map(str::trim).filter(|t| !t.is_empty()) {
        Some(text) => crate::model::parse_duration_seconds(&Value::String(text.to_string()))
            .filter(|s| *s >= 0.0)
            .ok_or_else(|| AppError::invalid(format!("ttl '{text}' is not a duration such as 30s, 10m or PT1H")))?,
        None => ctx.app.message_ttl,
    };
    let report = engine::publish_message(
        ctx,
        name,
        input.key.as_deref().map(str::trim).filter(|k| !k.is_empty()),
        input.item_id.as_deref(),
        &input.variables.unwrap_or_default(),
        input.item_name.as_deref(),
        ttl,
    )?;
    if let Some(item_id) = report["received_by"]["item_id"].as_str().or(report["started"][0]["item_id"].as_str()) {
        ctx.touch(None, Some(item_id));
    }
    Ok(report)
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct SignalInput {
    /// The signal name the waiting states name in `data.signal`.
    name: String,
    /// Variables the signal carries; they are set on every receiving item.
    variables: Option<Map<String, Value>>,
    /// Who sends it, for the audit log.
    #[allow(dead_code)] // recorded by the audit log from the raw input
    actor: Option<String>,
}

fn signal_publish(ctx: &Ctx, input: SignalInput) -> Result<Value> {
    let name = input.name.trim();
    if name.is_empty() {
        return Err(AppError::invalid("name is required"));
    }
    engine::publish_signal(ctx, name, &input.variables.unwrap_or_default())
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct ListInput {
    item_id: Option<String>,
    process_id: Option<String>,
    /// Only subscriptions for this message or signal name.
    name: Option<String>,
    /// open (default), fired, cancelled or all.
    status: Option<String>,
}

fn subscription_list(ctx: &Ctx, input: ListInput) -> Result<Value> {
    let status = input.status.as_deref().unwrap_or("open");
    let mut stmt = ctx.tx.prepare(&format!(
        "SELECT {} FROM subscriptions WHERE (?1 IS NULL OR item_id = ?1) AND (?2 IS NULL OR process_id = ?2)
           AND (?3 IS NULL OR name = ?3) AND (?4 = 'all' OR status = ?4) AND kind != 'condition'
           ORDER BY created_at DESC, rowid DESC LIMIT 1000",
        db::SUBSCRIPTION_COLS
    ))?;
    let subscriptions = stmt
        .query_map(params![input.item_id, input.process_id, input.name, status], db::subscription_from_row)?
        .collect::<rusqlite::Result<Vec<Subscription>>>()?;
    // What starts that need several events have had so far: no item exists yet for these.
    let mut starts = Vec::new();
    if input.item_id.is_none() && matches!(status, "open" | "all") {
        let mut stmt = ctx.tx.prepare(
            "SELECT s.process_id, p.name, s.group_id, s.part, s.key, s.at FROM start_parts s JOIN processes p ON p.id = s.process_id
             WHERE (?1 IS NULL OR s.process_id = ?1) ORDER BY s.at, s.rowid LIMIT 1000",
        )?;
        let rows = stmt.query_map(params![input.process_id], |r| {
            Ok(json!({
                "process_id": r.get::<_, String>(0)?, "process_name": r.get::<_, String>(1)?, "node_id": r.get::<_, String>(2)?,
                "part": r.get::<_, String>(3)?, "key": r.get::<_, String>(4)?, "at": r.get::<_, String>(5)?,
            }))
        })?;
        starts = rows.collect::<rusqlite::Result<Vec<Value>>>()?;
    }
    Ok(json!({ "subscriptions": subscriptions, "starts": starts }))
}
