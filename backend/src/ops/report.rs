//! Reporting: the status of every item, per-process statistics and the audit log.

use std::collections::{BTreeMap, HashMap};

use rusqlite::params;
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{Value, json};

use super::{Ctx, Op, op};
use crate::db::{self, now, seconds_between};
use crate::engine;
use crate::error::Result;
use crate::model::parse_duration_seconds;

pub fn ops() -> Vec<Op> {
    vec![
        op(
            "report_overview",
            "GET",
            "/reports/overview",
            "Status report across all items (or one project, or one process): where each item is, since when, progress, rework loops taken, and counts per status.",
            report_overview,
        ),
        op(
            "report_process",
            "GET",
            "/reports/processes/{process_id}",
            "Statistics for one process: per state the items currently there, entries, rework entries and average time spent; planned value-stream times; actual lead time. With `as_of`, as it was at that moment.",
            report_process,
        )
        .dated(),
        op(
            "report_dependencies",
            "GET",
            "/reports/dependencies",
            "What the processes need from this machine, and whether it is there: the interpreters of scripts and scripted conditions (looked up on the PATH of the desktop's workers), the directories commands run in when they are written out, and the pools their actions use (served by a worker of this desktop, or not). Templates and archived projects are left out.",
            report_dependencies,
        ),
        op(
            "audit_list",
            "GET",
            "/audit",
            "The audit log: every change made through the API, MCP or GUI, newest first, a page at a time (`before_id` = the `next_before_id` of the page before; `total` counts every entry that matches).",
            audit_list,
        ),
    ]
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct OverviewInput {
    /// Limit the report to one process.
    process_id: Option<String>,
    /// Limit the report to the processes of one project.
    project_id: Option<String>,
}

fn report_overview(ctx: &Ctx, input: OverviewInput) -> Result<Value> {
    let at = now();
    let processes: HashMap<String, db::Process> = db::list_processes(ctx.tx, Some("process"), input.project_id.as_deref())?
        .into_iter()
        .map(|p| (p.id.clone(), p))
        .collect();
    let mut rows = Vec::new();
    let mut by_status: BTreeMap<String, i64> =
        [("not_started", 0), ("in_progress", 0), ("completed", 0)].into_iter().map(|(k, v)| (k.to_string(), v)).collect();
    let mut total_rework = 0;
    let mut needs_attention = 0;
    // Protected work whose outcome is in doubt, and requests that wait on the outside.
    let mut in_doubt = 0;
    let mut external_waiting = 0;
    for item in db::list_items(ctx.tx, input.process_id.as_deref(), None)? {
        let Some(p) = processes.get(&item.process_id) else { continue };
        let pinned;
        let graph = match &item.snapshot_id {
            Some(snapshot_id) => {
                pinned = crate::snapshot::graph(ctx.tx, snapshot_id, &item.process_id)?;
                &pinned
            }
            None => &p.graph,
        };
        let t = engine::tracking(ctx, &item, graph)?;
        *by_status.entry(item.status.clone()).or_default() += 1;
        total_rework += t.rework_count;
        if !t.problems.is_empty() {
            needs_attention += 1;
        }
        for a in &t.actions {
            if a.job.as_ref().is_some_and(|j| matches!(j.recovery.as_str(), "unresolved" | "blocked")) {
                in_doubt += 1;
            }
            if let Some(r) = &a.request {
                if matches!(r["status"].as_str(), Some("pending" | "claimed" | "running")) {
                    external_waiting += 1;
                }
                if r["recovery"] == "blocked" {
                    in_doubt += 1;
                }
            }
        }
        let states = |visits: &[db::Visit]| -> Vec<Value> {
            visits
                .iter()
                .map(|v| {
                    let since = v.started_at.as_deref().unwrap_or(&v.entered_at);
                    let action = t.actions.iter().find(|a| a.visit_id == v.id);
                    json!({
                        "visit_id": v.id, "node_id": v.node_id, "node_name": v.node_name, "status": v.status,
                        "since": since, "seconds_in_state": seconds_between(since, &at),
                        "performer": action.map(|a| a.performer.as_str()),
                        "job_status": action.and_then(|a| a.job.as_ref()).map(|j| j.status.as_str()),
                        // What an `event` state listens for, and the item a `process` state waits for.
                        "listens_for": action.map(|a| a.listens.iter().map(|s| s.name.clone()).collect::<Vec<_>>()).unwrap_or_default(),
                        "child": action.and_then(|a| a.child.as_ref()).map(|c| json!({ "item_id": c.item_id, "name": c.name })),
                        "instance": action.and_then(|a| a.instance.clone()),
                        // A protected command in doubt, and the request of an external action.
                        "recovery": action.and_then(|a| a.job.as_ref()).map(|j| j.recovery.as_str()).filter(|r| !r.is_empty()),
                        "request": action.and_then(|a| a.request.as_ref()).map(|r| json!({
                            "status": r["status"], "type": r["type"], "external_run_id": r["external_run_id"], "owner": r["owner"],
                            "recovery": r["recovery"],
                        })),
                    })
                })
                .collect()
        };
        let counts = db::attachment_counts(ctx.tx, &p.id, Some(&item.id))?;
        let lead = match (&item.started_at, &item.completed_at) {
            (Some(s), Some(c)) => seconds_between(s, c),
            (Some(s), None) => seconds_between(s, &at),
            _ => None,
        };
        // An ad-hoc sub-process with nothing started inside is where the item is, waiting for a person.
        let idle: Vec<db::Visit> = t
            .inside
            .iter()
            .filter(|v| t.actions.iter().any(|a| a.visit_id == v.id && !a.steps.is_empty() && a.performer == "person"))
            .cloned()
            .collect();
        let mut current = states(&t.current);
        current.extend(states(&idle));
        rows.push(json!({
            "item_id": item.id,
            "name": item.name,
            "description": item.description,
            "external_ref": item.external_ref,
            "process_id": p.id,
            "process_name": p.name,
            "status": item.status,
            "outcome": item.outcome,
            "paused": crate::pause::of(ctx.tx, &item.id)?,
            "pinned": item.snapshot_id.is_some(),
            "parent_item_id": item.parent_item_id,
            "parent_name": item.parent_item_id.as_deref().and_then(|id| db::load_item(ctx.tx, id).ok()).map(|p| p.name),
            "inside": t.inside.iter().map(|v| v.node_name.clone()).collect::<Vec<_>>(),
            "current": current,
            "pending": states(&t.pending),
            "waiting": states(&t.waiting),
            "progress": t.progress,
            "rework_count": t.rework_count,
            "problems": t.problems,
            "created_at": item.created_at,
            "started_at": item.started_at,
            "completed_at": item.completed_at,
            "last_activity_at": t.last_activity_at,
            "elapsed_seconds": lead,
            "notes": counts.values().map(|c| c.item_notes).sum::<i64>(),
            "documents": counts.values().map(|c| c.item_documents).sum::<i64>(),
        }));
    }
    Ok(json!({
        "generated_at": at,
        "summary": {
            "items": rows.len(),
            "by_status": by_status,
            "processes": if input.process_id.is_some() { 1 } else { processes.len() },
            "rework_loops": total_rework,
            "needs_attention": needs_attention,
            "in_doubt": in_doubt,
            "external_waiting": external_waiting,
        },
        "items": rows,
    }))
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct ProcessInput {
    process_id: String,
    /// The report as it was at this moment (RFC 3339), on the definitions and runs of then; a
    /// moment still to come is now. Default: now.
    #[allow(dead_code)]
    as_of: Option<String>,
}

fn report_process(ctx: &Ctx, input: ProcessInput) -> Result<Value> {
    let p = db::load_process(ctx.tx, &input.process_id)?;
    let items = db::list_items(ctx.tx, Some(&p.id), None)?;
    let names: HashMap<&str, &str> = items.iter().map(|i| (i.id.as_str(), i.name.as_str())).collect();

    #[derive(Default)]
    struct Stat {
        here: Vec<Value>,
        entries: i64,
        per_item: HashMap<String, i64>,
        closed: i64,
        seconds: f64,
    }
    let mut stats: HashMap<String, Stat> = HashMap::new();
    for item in &items {
        for v in db::item_visits(ctx.tx, &item.id)? {
            // The runs of a multi-instance or loop action are one entry of the action, not rework.
            if v.is_instance() {
                continue;
            }
            let s = stats.entry(v.node_id.clone()).or_default();
            s.entries += 1;
            *s.per_item.entry(item.id.clone()).or_default() += 1;
            if v.status != "closed" && !v.holds_inner() {
                s.here.push(json!({ "item_id": item.id, "item_name": names[item.id.as_str()], "status": v.status }));
            }
            if let Some(d) = v.duration_seconds {
                s.closed += 1;
                s.seconds += d;
            }
        }
    }

    let (mut value_added, mut waiting) = (0.0, 0.0);
    let mut nodes = Vec::new();
    for n in p.graph.flow_nodes() {
        let planned_cycle = n.data.get("cycle_time").and_then(parse_duration_seconds);
        let planned_wait = n.data.get("wait_time").and_then(parse_duration_seconds);
        value_added += planned_cycle.unwrap_or(0.0);
        waiting += planned_wait.unwrap_or(0.0);
        let s = stats.remove(&n.id).unwrap_or_default();
        let rework: i64 =
            if entered_once_per_branch(&p.graph, n) { 0 } else { s.per_item.values().map(|c| (c - 1).max(0)).sum() };
        nodes.push(json!({
            "node_id": n.id,
            "name": n.label(),
            "kind": n.kind,
            "category": n.role().category(),
            "items_here": s.here,
            "entries": s.entries,
            "rework_entries": rework,
            "average_seconds": if s.closed > 0 { Some(s.seconds / s.closed as f64) } else { None },
            "planned_cycle_seconds": planned_cycle,
            "planned_wait_seconds": planned_wait,
        }));
    }

    let at = now();
    let completed: Vec<f64> =
        items.iter().filter_map(|i| seconds_between(i.started_at.as_deref()?, i.completed_at.as_deref()?)).collect();
    let count = |status: &str| items.iter().filter(|i| i.status == status).count();
    let lead = value_added + waiting;
    Ok(json!({
        "generated_at": at,
        "process": { "id": p.id, "name": p.name, "kind": p.kind, "version": p.version },
        "items": {
            "total": items.len(),
            "not_started": count("not_started"),
            "in_progress": count("in_progress"),
            "completed": count("completed"),
        },
        "nodes": nodes,
        // From the VSM data on the nodes (cycle_time = value added, wait_time = waiting).
        "value_stream": {
            "value_added_seconds": value_added,
            "waiting_seconds": waiting,
            "lead_time_seconds": lead,
            "efficiency_percent": if lead > 0.0 { Some((value_added / lead * 1000.0).round() / 10.0) } else { None },
        },
        // Measured from the visit log.
        "actual": {
            "completed_items": completed.len(),
            "average_lead_time_seconds": if completed.is_empty() { None } else { Some(completed.iter().sum::<f64>() / completed.len() as f64) },
        },
    }))
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct AuditInput {
    process_id: Option<String>,
    item_id: Option<String>,
    /// Maximum number of entries, newest first. Default 100, at most 1000.
    limit: Option<i64>,
    /// Only entries older than this one: the `next_before_id` of the page before, to read on.
    before_id: Option<i64>,
}

fn audit_list(ctx: &Ctx, input: AuditInput) -> Result<Value> {
    let limit = input.limit.unwrap_or(100).clamp(1, 1000);
    let mut stmt = ctx.tx.prepare(
        "SELECT id, at, op, source, actor, process_id, item_id, detail FROM audit_log
         WHERE (?1 IS NULL OR process_id = ?1) AND (?2 IS NULL OR item_id = ?2) AND (?4 IS NULL OR id < ?4)
         ORDER BY id DESC LIMIT ?3",
    )?;
    let entries = stmt
        .query_map(params![input.process_id, input.item_id, limit + 1, input.before_id], |r| {
            let detail: String = r.get(7)?;
            Ok(json!({
                "id": r.get::<_, i64>(0)?,
                "at": r.get::<_, String>(1)?,
                "op": r.get::<_, String>(2)?,
                "source": r.get::<_, String>(3)?,
                "actor": r.get::<_, String>(4)?,
                "process_id": r.get::<_, Option<String>>(5)?,
                "item_id": r.get::<_, Option<String>>(6)?,
                "detail": serde_json::from_str::<Value>(&detail).unwrap_or(Value::Null),
            }))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let mut entries = entries;
    // One more than asked says whether there is more: then the page names where to read on.
    let more = entries.len() as i64 > limit;
    entries.truncate(limit as usize);
    let next = if more { entries.last().map(|e| e["id"].clone()) } else { None };
    let total: i64 = ctx.tx.query_row(
        "SELECT COUNT(*) FROM audit_log WHERE (?1 IS NULL OR process_id = ?1) AND (?2 IS NULL OR item_id = ?2)",
        params![input.process_id, input.item_id],
        |r| r.get(0),
    )?;
    Ok(json!({ "entries": entries, "next_before_id": next, "total": total }))
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct DependenciesInput {
    /// Limit the report to the processes of one project.
    project_id: Option<String>,
}

/// One thing the processes need from this machine.
#[derive(Default)]
struct Dependency {
    available: bool,
    detail: String,
    needed_by: Vec<Value>,
}

fn report_dependencies(ctx: &Ctx, input: DependenciesInput) -> Result<Value> {
    let at = now();
    let archived: Vec<String> = {
        let mut stmt = ctx.tx.prepare("SELECT id FROM projects WHERE archived_at IS NOT NULL")?;
        stmt.query_map([], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?
    };
    // The pools served right now: those of the workers that asked for work lately.
    let served: Vec<String> = {
        let mut stmt = ctx.tx.prepare("SELECT pools, last_seen_at FROM workers")?;
        let rows = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
        let mut served = Vec::new();
        for row in rows {
            let (pools, seen) = row?;
            if seconds_between(&seen, &at).is_some_and(|s| s <= db::WORKER_ONLINE_SECONDS) {
                served.extend(serde_json::from_str::<Vec<String>>(&pools).unwrap_or_default());
            }
        }
        served
    };
    let serves = |pool: &str| served.iter().any(|p| p == "*" || p == pool);
    let mut found: BTreeMap<(&'static str, String), Dependency> = BTreeMap::new();
    let mut need = |kind: &'static str, name: String, check: &dyn Fn(&str) -> (bool, String), by: Value| {
        let entry = found.entry((kind, name.clone())).or_insert_with(|| {
            let (available, detail) = check(&name);
            Dependency { available, detail, ..Default::default() }
        });
        if !entry.needed_by.contains(&by) {
            entry.needed_by.push(by);
        }
    };
    let program = |name: &str| match find_program(name) {
        Some(path) => (true, path.display().to_string()),
        None => (false, format!("'{name}' is not on the PATH of this desktop's workers")),
    };
    let directory = |name: &str| {
        if std::path::Path::new(name).is_dir() {
            (true, String::new())
        } else {
            (false, "no such directory on this machine".to_string())
        }
    };
    let pool = |name: &str| {
        if serves(name) {
            (true, String::new())
        } else {
            (false, "no worker of this desktop serves it: Tracegate was started with --pool for other pools only, or with --workers 0 (start it again without them: it then serves every pool)".to_string())
        }
    };
    for process in db::list_processes(ctx.tx, Some("process"), input.project_id.as_deref())? {
        if process.project_id.as_ref().is_some_and(|p| archived.contains(p)) {
            continue;
        }
        let by = |node_id: &str, node_name: &str, what: &str| json!({ "process_id": process.id, "process_name": process.name, "node_id": node_id, "node_name": node_name, "what": what });
        for node in &process.graph.nodes {
            if let Some(run) = node.run() {
                need("pool", run.pool().to_string(), &pool, by(&node.id, &node.label(), "runs a command"));
                if let Some((format, _)) = node.script().filter(|_| node.run.as_ref().is_none_or(|r| r.command.trim().is_empty()))
                {
                    let interpreter = match node.data_str("interpreter") {
                        "" => crate::model::script_interpreter(format).to_string(),
                        given => given.to_string(),
                    };
                    need("program", interpreter, &program, by(&node.id, &node.label(), "runs a script"));
                }
                let dir = run.dir.trim();
                // From a root: on Windows, `/x` (the current drive's root) is not "absolute" but is still a place here.
                if !dir.is_empty() && !dir.contains("${") && std::path::Path::new(dir).has_root() {
                    need("directory", dir.to_string(), &directory, by(&node.id, &node.label(), "runs its command there"));
                }
            }
            for (what, _, language) in node.own_conditions() {
                if crate::model::scripted_language(&language) {
                    need("program", condition_program(&language), &program, by(&node.id, &node.label(), what));
                }
            }
        }
        for edge in process.graph.edges.iter().filter(|e| e.scripted()) {
            let gate = process.graph.nodes.iter().find(|n| n.id == edge.source);
            let (id, name) =
                gate.map(|n| (n.id.clone(), n.label())).unwrap_or_else(|| (edge.source.clone(), edge.source.clone()));
            need("program", condition_program(&edge.language()), &program, by(&id, &name, "the condition of a flow"));
        }
    }
    let dependencies: Vec<Value> = found
        .into_iter()
        .map(|((kind, name), d)| json!({ "kind": kind, "name": name, "available": d.available, "detail": d.detail, "needed_by": d.needed_by }))
        .collect();
    let unavailable = dependencies.iter().filter(|d| d["available"] == false).count();
    Ok(json!({ "checked_at": at, "unavailable": unavailable, "dependencies": dependencies }))
}

/// The program that evaluates conditions of a scripting language.
fn condition_program(language: &str) -> String {
    crate::model::script_interpreter(language).to_string()
}

/// Where a program is found the way a command's shell would find it: a path as given, or the first
/// directory of the PATH that has it (on Windows also with the endings of PATHEXT).
pub fn find_program(name: &str) -> Option<std::path::PathBuf> {
    use std::path::{Path, PathBuf};
    let name = name.split_whitespace().next()?;
    let endings: Vec<String> = if cfg!(windows) {
        std::iter::once(String::new())
            .chain(
                std::env::var("PATHEXT").unwrap_or_else(|_| ".EXE;.CMD;.BAT;.COM".into()).split(';').map(str::to_ascii_lowercase),
            )
            .collect()
    } else {
        vec![String::new()]
    };
    let runnable = |path: &Path| {
        endings.iter().map(|e| PathBuf::from(format!("{}{e}", path.display()))).find(|p| {
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                p.is_file() && p.metadata().is_ok_and(|m| m.permissions().mode() & 0o111 != 0)
            }
            #[cfg(not(unix))]
            {
                p.is_file()
            }
        })
    };
    if name.contains('/') || name.contains(std::path::MAIN_SEPARATOR) {
        return runnable(Path::new(name));
    }
    std::env::split_paths(&std::env::var_os("PATH")?).find_map(|dir| runnable(&dir.join(name)))
}

/// A gate that is entered once per arriving branch: entering it again is not rework. A parallel
/// gate always (its split is passed once per run of the flow before it, its join once per branch),
/// an inclusive or complex one where it joins.
pub(crate) fn entered_once_per_branch(graph: &crate::model::Graph, node: &crate::model::Node) -> bool {
    use crate::model::Role;
    match node.role() {
        Role::GateParallel => true,
        Role::GateInclusive | Role::GateComplex => graph.edges.iter().filter(|e| e.is_flow() && e.target == node.id).count() > 1,
        _ => false,
    }
}
