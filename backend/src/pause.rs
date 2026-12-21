//! Pause, resume and stop: a person's hand on a whole run.
//!
//! **Pause.** While a run is paused nothing of it is handed out: no worker takes one of its
//! commands, no outside responder one of its requests, none of its timers fires, and no person
//! starts or closes one of its states. What already happened outside is still taken when it comes
//! in (the result of a command that was running, a message, the answer to an outside request): it
//! is a fact, and dropping it would lose it. The run then moves to whatever follows and rests
//! there, since that is not handed out either. The runs a paused run called are paused with it.
//! A pause is a dated row, from when to when and by whom, so that a report as of an earlier
//! moment sees it.
//!
//! **Stop.** Ends a run for good, wherever it is: its open states are closed as cancelled, its
//! commands are stopped on their workers, the runs it called are cancelled, and it is completed
//! with the outcome `stopped`. It is not a result: nothing it left open counts as done.

use std::collections::BTreeSet;

use rusqlite::{OptionalExtension, Transaction, params};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::db::{self, Item, new_id, now};
use crate::engine;
use crate::error::{AppError, Result};
use crate::ops::{Ctx, Op, op};

/// The outcome of a run a person stopped.
pub const STOPPED: &str = "stopped";

/// The steps a stopped run had open when a person stopped it, by node id: `None` for a run that
/// was not stopped. What these steps lead to was cut off, not left out by a choice.
pub fn cut_off(item: &crate::db::Item) -> Option<Vec<String>> {
    (item.status == "completed" && item.outcome == STOPPED).then(|| {
        item.metadata["stopped_at"].as_array().into_iter().flatten().filter_map(|n| n.as_str().map(str::to_string)).collect()
    })
}

/// A pause in force for a run.
#[derive(Debug, Clone, Serialize)]
pub struct Pause {
    pub id: String,
    /// The run that was paused: this one, or the one that called it (or called that one, …).
    pub item_id: String,
    pub item_name: String,
    /// Whether the pause is of a run that called this one, not of this one itself.
    pub inherited: bool,
    pub paused_at: String,
    pub paused_by: String,
    pub reason: String,
}

/// The pause in force for an item: its own, or the nearest one of the runs that called it.
pub fn of(tx: &Transaction, item_id: &str) -> Result<Option<Pause>> {
    let found = tx
        .query_row(
            "WITH RECURSIVE up(id, depth) AS (
                 SELECT ?1, 0
                 UNION ALL
                 SELECT i.parent_item_id, up.depth + 1 FROM items i JOIN up ON i.id = up.id
                  WHERE i.parent_item_id IS NOT NULL AND up.depth < 64)
             SELECT p.id, p.item_id, i.name, up.depth, p.paused_at, p.paused_by, p.reason
               FROM pauses p JOIN up ON up.id = p.item_id JOIN items i ON i.id = p.item_id
              WHERE p.resumed_at IS NULL ORDER BY up.depth LIMIT 1",
            [item_id],
            |r| {
                Ok(Pause {
                    id: r.get(0)?,
                    item_id: r.get(1)?,
                    item_name: r.get(2)?,
                    inherited: r.get::<_, i64>(3)? > 0,
                    paused_at: r.get(4)?,
                    paused_by: r.get(5)?,
                    reason: r.get(6)?,
                })
            },
        )
        .optional()?;
    Ok(found)
}

/// Every item that is paused now: the paused runs and the runs they called.
pub fn paused_items(tx: &Transaction) -> Result<BTreeSet<String>> {
    let mut stmt = tx.prepare(
        "WITH RECURSIVE down(id, depth) AS (
             SELECT item_id, 0 FROM pauses WHERE resumed_at IS NULL
             UNION
             SELECT i.id, down.depth + 1 FROM items i JOIN down ON i.parent_item_id = down.id WHERE down.depth < 64)
         SELECT DISTINCT id FROM down",
    )?;
    let ids = stmt.query_map([], |r| r.get(0))?.collect::<rusqlite::Result<BTreeSet<String>>>()?;
    Ok(ids)
}

/// Refuses what a person (or a caller in their place) would do to move a paused run.
pub fn refuse_if_paused(ctx: &Ctx, item: &Item) -> Result<()> {
    match of(ctx.tx, &item.id)? {
        None => Ok(()),
        Some(p) if p.inherited => Err(AppError::conflict(format!(
            "'{}' is paused with the run that called it, '{}'; resume that one first (item_resume)",
            item.name, p.item_name
        ))),
        Some(_) => Err(AppError::conflict(format!("'{}' is paused; resume it first (item_resume)", item.name))),
    }
}

/// A run ended: a pause it still had ends with it.
pub fn run_ended(tx: &Transaction, item_id: &str) -> Result<()> {
    tx.execute(
        "UPDATE pauses SET resumed_at = ?2, ended = 'run ended' WHERE item_id = ?1 AND resumed_at IS NULL",
        params![item_id, now()],
    )?;
    Ok(())
}

/// The pauses a run had, oldest first: for its history.
pub fn history(tx: &Transaction, item_id: &str) -> Result<Vec<Value>> {
    let mut stmt = tx.prepare(
        "SELECT id, paused_at, paused_by, reason, resumed_at, resumed_by, ended FROM pauses WHERE item_id = ?1 ORDER BY paused_at, rowid",
    )?;
    let rows = stmt
        .query_map([item_id], |r| {
            Ok(json!({
                "id": r.get::<_, String>(0)?, "paused_at": r.get::<_, String>(1)?, "paused_by": r.get::<_, String>(2)?,
                "reason": r.get::<_, String>(3)?, "resumed_at": r.get::<_, Option<String>>(4)?,
                "resumed_by": r.get::<_, String>(5)?, "ended": r.get::<_, String>(6)?,
            }))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows)
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct PauseInput {
    item_id: String,
    /// Who pauses it, kept with the pause.
    actor: Option<String>,
    /// Why, kept with the pause.
    reason: Option<String>,
}

fn item_pause(ctx: &Ctx, input: PauseInput) -> Result<crate::ops::item::ItemView> {
    let item = db::load_item(ctx.tx, &input.item_id)?;
    ctx.touch(Some(&item.process_id), Some(&item.id));
    match item.status.as_str() {
        "in_progress" => {}
        "not_started" => return Err(AppError::conflict(format!("'{}' has not started: there is nothing to pause", item.name))),
        _ => return Err(AppError::conflict(format!("'{}' has ended: there is nothing to pause", item.name))),
    }
    match of(ctx.tx, &item.id)? {
        Some(p) if !p.inherited => return Err(AppError::conflict(format!("'{}' is already paused", item.name))),
        // Paused with its caller already: a pause of its own keeps it paused when that one goes on.
        _ => {}
    }
    ctx.tx.execute(
        "INSERT INTO pauses (id, item_id, paused_at, paused_by, reason) VALUES (?1, ?2, ?3, ?4, ?5)",
        params![
            new_id("pau"),
            item.id,
            now(),
            input.actor.as_deref().unwrap_or("").trim(),
            input.reason.as_deref().unwrap_or("").trim()
        ],
    )?;
    crate::ops::item::view(ctx, item)
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct ResumeInput {
    item_id: String,
    /// Who lets it go on, kept with the pause.
    actor: Option<String>,
}

fn item_resume(ctx: &Ctx, input: ResumeInput) -> Result<crate::ops::item::ItemView> {
    let item = db::load_item(ctx.tx, &input.item_id)?;
    ctx.touch(Some(&item.process_id), Some(&item.id));
    let own: i64 =
        ctx.tx.query_row("SELECT COUNT(*) FROM pauses WHERE item_id = ?1 AND resumed_at IS NULL", [&item.id], |r| r.get(0))?;
    if own == 0 {
        return Err(match of(ctx.tx, &item.id)? {
            Some(p) => AppError::conflict(format!(
                "'{}' is paused with the run that called it, '{}'; resume that one (item_resume)",
                item.name, p.item_name
            )),
            None => AppError::conflict(format!("'{}' is not paused", item.name)),
        });
    }
    ctx.tx.execute(
        "UPDATE pauses SET resumed_at = ?2, resumed_by = ?3, ended = 'resumed' WHERE item_id = ?1 AND resumed_at IS NULL",
        params![item.id, now(), input.actor.as_deref().unwrap_or("").trim()],
    )?;
    crate::ops::item::view(ctx, item)
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct StopInput {
    item_id: String,
    /// Who stops it, kept in the history.
    actor: Option<String>,
    /// Why, kept in the history.
    reason: Option<String>,
}

fn item_stop(ctx: &Ctx, input: StopInput) -> Result<crate::ops::item::ItemView> {
    let mut item = db::load_item(ctx.tx, &input.item_id)?;
    ctx.touch(Some(&item.process_id), Some(&item.id));
    if item.status == "completed" {
        return Err(AppError::conflict(format!("'{}' has already ended", item.name)));
    }
    let actor = input.actor.as_deref().unwrap_or("").trim();
    let reason = input.reason.as_deref().unwrap_or("").trim();
    let why = format!(
        "The run was stopped{}{}.",
        if actor.is_empty() { String::new() } else { format!(" by {actor}") },
        if reason.is_empty() { String::new() } else { format!(": {}", reason.trim_end_matches('.')) }
    );
    let graph = crate::snapshot::graph_of_item(ctx.tx, &item)?;
    engine::stop_item(ctx, &mut item, &graph, &why)?;
    crate::ops::item::view(ctx, item)
}

pub fn ops() -> Vec<Op> {
    vec![
        op(
            "item_pause",
            "POST",
            "/items/{item_id}/pause",
            "Pause a run (an item in progress): until it is resumed nothing of it is handed out (no worker takes its commands, no responder its outside requests, its timers do not fire) and its states cannot be started or closed by hand; the runs it called are paused with it. A command already running is left to finish and its result is kept; so is a message or an outside answer that arrives: the run then moves to what follows and rests there.",
            item_pause,
        ),
        op(
            "item_resume",
            "POST",
            "/items/{item_id}/resume",
            "Let a paused run go on from where it rests: its queued commands and due timers are taken up again.",
            item_resume,
        ),
        op(
            "item_stop",
            "POST",
            "/items/{item_id}/stop",
            "Stop a run for good, wherever it is: its open states are closed as cancelled, commands that run are stopped on their workers (a protected one is left in doubt, to reconcile), the runs it called are cancelled, and it ends with the outcome `stopped`. Nothing it left open counts as done, and it cannot be resumed; its history is kept.",
            item_stop,
        ),
    ]
}
