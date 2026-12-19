//! What runs waited for, and from when to when: the wait history, and the timelines built on it.
//!
//! A state waits for one of four things: a lock or a slot another run holds (`lock`), the answer of
//! an outside system (`external`), a mandatory check it rests on (`gate`), or its time (`timer`).
//! Locks and gates are worked out on the spot and were not kept; [`sync`], run at the end of each
//! change and of each engine tick that did something, compares what waits now with the waits still
//! open, opens a wait for what began and closes the ones that ended. A wait's reason names no work
//! of another project. An external or timer wait starts when its request or timer was made; a lock
//! or gate wait when the change that made it wait was done.
//!
//! [`timeline`] gives a run's steps, attempts and waits on one time line, with the runs it called
//! when asked: what the item page and the viewer draw.

use std::collections::{BTreeMap, BTreeSet};

use rusqlite::{OptionalExtension, params};
use serde_json::{Value, json};

use crate::db::{new_id, now};
use crate::error::Result;
use crate::ops::Ctx;

struct Wait {
    item_id: String,
    visit_id: Option<String>,
    node_id: String,
    reason: String,
    /// When it began, when that is known (a request or a timer made); otherwise now.
    since: Option<String>,
}

/// Brings the wait history up to date with what waits now.
pub fn sync(ctx: &Ctx) -> Result<()> {
    let tx = ctx.tx;
    let mut current: BTreeMap<(&'static str, String), Wait> = BTreeMap::new();
    for (c, why) in crate::locks::blocked_now(ctx, true)? {
        let table = if c.kind == "job" { "jobs" } else { "external_requests" };
        let visit_id: Option<String> =
            tx.query_row(&format!("SELECT visit_id FROM {table} WHERE id = ?1"), [&c.id], |r| r.get(0)).optional()?;
        current.insert(
            ("lock", c.id.clone()),
            Wait { item_id: c.item_id, visit_id, node_id: c.node_id, reason: why.join("; "), since: None },
        );
    }
    {
        let mut stmt = tx.prepare(
            "SELECT id, item_id, visit_id, node_id, type, status, created_at FROM external_requests
              WHERE status IN ('pending', 'claimed', 'running', 'cancel_requested')",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, String>(4)?,
                r.get::<_, String>(5)?,
                r.get::<_, String>(6)?,
            ))
        })?;
        for row in rows {
            let (id, item_id, visit_id, node_id, kind, status, created_at) = row?;
            let reason = match status.as_str() {
                "pending" => format!("an answer of {kind}, not taken yet"),
                "cancel_requested" => format!("{kind} to stop"),
                _ => format!("an answer of {kind}, {status}"),
            };
            current
                .insert(("external", id), Wait { item_id, visit_id: Some(visit_id), node_id, reason, since: Some(created_at) });
        }
    }
    {
        let mut stmt = tx.prepare(
            "SELECT id, item_id, visit_id, node_id, COALESCE(due_at, ''), created_at FROM jobs WHERE kind = 'timer' AND status = 'queued'",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, String>(4)?,
                r.get::<_, String>(5)?,
            ))
        })?;
        for row in rows {
            let (id, item_id, visit_id, node_id, due, created_at) = row?;
            let reason = if due.is_empty() { "its time".to_string() } else { format!("until {due}") };
            current.insert(("timer", id), Wait { item_id, visit_id: Some(visit_id), node_id, reason, since: Some(created_at) });
        }
    }
    {
        let mut stmt = tx.prepare(
            "SELECT id, item_id, node_id, json_extract(meta, '$.blocked') FROM visits
              WHERE status != 'closed' AND json_extract(meta, '$.blocked') IS NOT NULL",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?, r.get::<_, String>(3)?))
        })?;
        for row in rows {
            let (id, item_id, node_id, blocked) = row?;
            let reasons: Vec<String> = serde_json::from_str(&blocked).unwrap_or_default();
            current.insert(
                ("gate", id.clone()),
                Wait { item_id, visit_id: Some(id), node_id, reason: reasons.join("; "), since: None },
            );
        }
    }
    let open: Vec<(String, String, String, String)> = {
        let mut stmt = tx.prepare("SELECT id, kind, subject, reason FROM waits WHERE ended_at IS NULL")?;
        stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?.collect::<rusqlite::Result<_>>()?
    };
    let at = now();
    let mut still: BTreeSet<(String, String)> = BTreeSet::new();
    for (id, kind, subject, reason) in open {
        match current.get(&(kind_of(&kind), subject.clone())) {
            Some(w) => {
                if w.reason != reason {
                    tx.execute("UPDATE waits SET reason = ?2 WHERE id = ?1", params![id, w.reason])?;
                }
                still.insert((kind, subject));
            }
            None => {
                // A lock wait ends when the work took what it waited for, which may be a moment
                // before this change ends.
                let taken: Option<String> = if kind == "lock" {
                    tx.query_row(
                        "SELECT MIN(acquired_at) FROM holds WHERE holder = ?1 AND acquired_at >= (SELECT started_at FROM waits WHERE id = ?2)",
                        params![subject, id],
                        |r| r.get(0),
                    )?
                } else {
                    None
                };
                tx.execute("UPDATE waits SET ended_at = ?2 WHERE id = ?1", params![id, taken.unwrap_or_else(|| at.clone())])?;
            }
        }
    }
    for ((kind, subject), w) in current {
        if still.contains(&(kind.to_string(), subject.clone())) {
            continue;
        }
        tx.execute(
            "INSERT INTO waits (id, item_id, visit_id, node_id, kind, subject, reason, started_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![new_id("wait"), w.item_id, w.visit_id, w.node_id, kind, subject, w.reason, w.since.unwrap_or_else(|| at.clone())],
        )?;
    }
    Ok(())
}

fn kind_of(kind: &str) -> &'static str {
    match kind {
        "lock" => "lock",
        "external" => "external",
        "gate" => "gate",
        _ => "timer",
    }
}

/// The most states, attempts or waits of one run a timeline gives (a long loop is cut, and says so).
const MAX_STEPS: usize = 2000;
/// The most rows (states, attempts and waits) a timeline gives across the runs a run called: the
/// runs past it are counted, not drawn, so that a run that calls many stays a size one can publish.
pub const MAX_ROWS: usize = 5000;

/// One run's steps, attempts and waits, and with `with_children` those of the runs it called, at
/// any depth, each with its depth and the step that called it. A run of another project than
/// `project_only` (when given) is named as such, without what it did.
pub fn timeline(ctx: &Ctx, item_id: &str, with_children: bool, project_only: Option<&str>) -> Result<Value> {
    let tx = ctx.tx;
    let mut runs = Vec::new();
    // Depth first, so that a called run comes after the run that called it.
    let mut todo: Vec<(String, usize)> = vec![(item_id.to_string(), 0)];
    let mut rows = 0usize;
    let mut left_out = 0usize;
    let children_of = |id: &str| -> Result<Vec<String>> {
        let mut stmt = tx.prepare("SELECT id FROM items WHERE parent_item_id = ?1 ORDER BY created_at DESC, id DESC")?;
        Ok(stmt.query_map([id], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?)
    };
    while let Some((id, depth)) = todo.pop() {
        if depth > 0 && rows >= MAX_ROWS {
            left_out += 1;
            todo.extend(children_of(&id)?.into_iter().map(|c| (c, depth + 1)));
            continue;
        }
        let row = tx
            .query_row(
                "SELECT i.name, i.process_id, i.status, i.outcome, i.created_at, i.started_at, i.completed_at, i.parent_item_id,
                        v.node_id, v.node_name, COALESCE(p.project_id, '')
                   FROM items i LEFT JOIN visits v ON v.id = i.parent_visit_id LEFT JOIN processes p ON p.id = i.process_id
                  WHERE i.id = ?1",
                [&id],
                |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, String>(3)?,
                        r.get::<_, String>(4)?,
                        r.get::<_, Option<String>>(5)?,
                        r.get::<_, Option<String>>(6)?,
                        r.get::<_, Option<String>>(7)?,
                        r.get::<_, Option<String>>(8)?,
                        r.get::<_, Option<String>>(9)?,
                        r.get::<_, String>(10)?,
                    ))
                },
            )
            .optional()?;
        let Some((
            name,
            process_id,
            status,
            outcome,
            created_at,
            started_at,
            completed_at,
            parent,
            call_node,
            call_name,
            project,
        )) = row
        else {
            continue;
        };
        let elsewhere = project_only.is_some_and(|p| p != project);
        let mut run = json!({
            "item_id": id, "depth": depth, "parent_item_id": parent,
            "called_by": call_node.map(|n| json!({ "node_id": n, "node_name": call_name })),
        });
        if elsewhere {
            run["other_project"] = json!(true);
            run["name"] = json!("a run of another project");
            runs.push(run);
            continue;
        }
        run["name"] = json!(name);
        run["process_id"] = json!(process_id);
        run["status"] = json!(status);
        run["outcome"] = json!(outcome);
        run["started_at"] = json!(started_at.unwrap_or(created_at));
        run["ended_at"] = json!(completed_at);
        let mut steps: Vec<Value> = {
            let mut stmt = tx.prepare(
                "SELECT id, node_id, node_name, node_kind, status, entered_at, started_at, closed_at, scope_id
                   FROM visits WHERE item_id = ?1 ORDER BY seq LIMIT ?2",
            )?;
            stmt.query_map(params![id, MAX_STEPS as i64 + 1], |r| {
                Ok(json!({
                    "visit_id": r.get::<_, String>(0)?, "node_id": r.get::<_, String>(1)?, "name": r.get::<_, String>(2)?,
                    "kind": r.get::<_, String>(3)?, "status": r.get::<_, String>(4)?, "entered_at": r.get::<_, String>(5)?,
                    "started_at": r.get::<_, Option<String>>(6)?, "closed_at": r.get::<_, Option<String>>(7)?,
                    "scope_id": r.get::<_, Option<String>>(8)?,
                }))
            })?
            .collect::<rusqlite::Result<_>>()?
        };
        if steps.len() > MAX_STEPS {
            steps.truncate(MAX_STEPS);
            run["truncated"] = json!(true);
        }
        rows += steps.len();
        run["steps"] = Value::Array(steps);
        let mut attempts: Vec<Value> = {
            let mut stmt = tx.prepare(
                "SELECT a.attempt_id, a.job_id, j.node_id, j.visit_id, a.attempt, a.status, a.started_at, a.finished_at, a.outcome, a.exit_code
                   FROM job_attempts a JOIN jobs j ON j.id = a.job_id WHERE j.item_id = ?1 ORDER BY a.started_at, a.attempt LIMIT ?2",
            )?;
            stmt.query_map(params![id, MAX_STEPS as i64 + 1], |r| {
                Ok(json!({
                        "attempt_id": r.get::<_, String>(0)?, "job_id": r.get::<_, String>(1)?, "node_id": r.get::<_, String>(2)?,
                        "visit_id": r.get::<_, String>(3)?, "attempt": r.get::<_, i64>(4)?, "status": r.get::<_, String>(5)?,
                        "started_at": r.get::<_, String>(6)?, "finished_at": r.get::<_, Option<String>>(7)?,
                        "outcome": r.get::<_, String>(8)?, "exit_code": r.get::<_, Option<i64>>(9)?,
                }))
            })?
            .collect::<rusqlite::Result<_>>()?
        };
        let mut waits: Vec<Value> = {
            let mut stmt = tx.prepare(
                "SELECT id, kind, node_id, visit_id, reason, started_at, ended_at FROM waits WHERE item_id = ?1 ORDER BY started_at, id LIMIT ?2",
            )?;
            stmt.query_map(params![id, MAX_STEPS as i64 + 1], |r| {
                Ok(json!({
                    "id": r.get::<_, String>(0)?, "kind": r.get::<_, String>(1)?, "node_id": r.get::<_, String>(2)?,
                    "visit_id": r.get::<_, Option<String>>(3)?, "reason": r.get::<_, String>(4)?,
                    "started_at": r.get::<_, String>(5)?, "ended_at": r.get::<_, Option<String>>(6)?,
                }))
            })?
            .collect::<rusqlite::Result<_>>()?
        };
        for list in [&mut attempts, &mut waits] {
            if list.len() > MAX_STEPS {
                list.truncate(MAX_STEPS);
                run["truncated"] = json!(true);
            }
        }
        rows += attempts.len() + waits.len();
        run["attempts"] = Value::Array(attempts);
        run["waits"] = Value::Array(waits);
        runs.push(run);
        if with_children {
            todo.extend(children_of(&id)?.into_iter().map(|c| (c, depth + 1)));
        }
    }
    Ok(json!({ "item_id": item_id, "with_children": with_children, "runs": runs, "runs_left_out": left_out }))
}
