//! Reading: where an item is, what it waits for and what it went through, all
//! derived from the visit log and what the engine handed out.

use std::collections::BTreeMap;

use serde::Serialize;
use serde_json::{Value, json};

use super::decide;
use crate::db::{self, Item, Job, Subscription, Visit, item_visits, now};
use crate::error::Result;
use crate::model::{Graph, Role};
use crate::ops::Ctx;

#[derive(Debug, Clone, Serialize)]
pub struct NodeTrack {
    /// How many times the item entered this state. More than one means rework, or several runs of
    /// a multi-instance action.
    pub visits: i64,
    /// `active`, `pending`, `waiting` or `visited`.
    pub status: String,
    pub first_entered_at: String,
    pub last_closed_at: Option<String>,
    /// Time spent in this state over all visits (open visits count up to now).
    pub total_seconds: f64,
    /// True while the state is open only because states inside it are (a sub-process, a
    /// multi-instance action).
    pub holds_inner: bool,
    /// How many of the visits were interrupted (by a boundary event, a terminate end, a cancellation).
    pub interrupted: i64,
}

#[derive(Debug, Clone, Serialize)]
pub struct OutcomeOption {
    pub edge_id: String,
    pub name: String,
    pub target_node_id: String,
    /// The state the item comes to rest in, past any pass-through merge gate.
    pub target_name: String,
}

/// A boundary event on an open state. Naming it as the `outcome` of state_close fires it by hand.
#[derive(Debug, Clone, Serialize)]
pub struct BoundaryOption {
    pub node_id: String,
    pub name: String,
    /// timer, message, signal, error or escalation.
    pub event_type: String,
    /// True when firing ends the state it sits on.
    pub interrupting: bool,
    /// Timers: when it fires.
    pub due_at: Option<String>,
    /// Messages and signals: the name it listens for.
    pub listens_for: Option<String>,
}

/// An inner step of an open ad-hoc sub-process. `step_start` starts it.
#[derive(Debug, Clone, Serialize)]
pub struct StepOption {
    pub node_id: String,
    pub name: String,
    /// How many times it was started so far in this sub-process.
    pub started: usize,
}

/// An event sub-process that can start while the item is where it is.
#[derive(Debug, Clone, Serialize)]
pub struct EventSubOption {
    /// The event sub-process and its start event.
    pub node_id: String,
    pub name: String,
    pub start_node_id: String,
    /// timer, message, signal, error, escalation or conditional; `multiple` when its start event
    /// has several definitions.
    pub event_type: String,
    /// It can also be started by hand (`event_sub_start`).
    pub can_start: bool,
    /// True when starting it ends everything else in its scope.
    pub interrupting: bool,
    /// The sub-process state it belongs to; absent for the top level of the process.
    pub scope_visit_id: Option<String>,
    /// Timers: when it starts.
    pub due_at: Option<String>,
    /// Messages and signals: the name it listens for; errors and escalations: the code it catches.
    pub listens_for: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ChildItem {
    pub item_id: String,
    pub name: String,
    pub status: String,
    pub outcome: String,
    pub process_id: String,
    /// The call activity state that sent it out.
    pub visit_id: Option<String>,
    pub node_id: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct AvailableAction {
    pub visit_id: String,
    pub node_id: String,
    pub node_name: String,
    /// `start` (the state is pending) or `close` (the state is active).
    pub action: String,
    /// For an open ad-hoc sub-process: the inner steps that can be started (step_start).
    pub steps: Vec<StepOption>,
    /// How many outcomes closing needs: `none`, `one` or `many`.
    pub choose: String,
    pub outcomes: Vec<OutcomeOption>,
    /// Who the state is waiting for: `person`, `worker`, `timer`, `event` (a message, a signal or a
    /// condition), `process` (a called item) or `engine`.
    pub performer: String,
    /// The work handed out for this state, if any.
    pub job: Option<Job>,
    /// Why the state is stuck and needs a person: a failed job, a gate whose conditions cannot be
    /// decided, a call that could not be made...
    pub problem: Option<String>,
    /// What the state listens for: its own message or signal, and those of the events after an event-based gate.
    pub listens: Vec<Subscription>,
    /// Boundary events that can take the item away from this state.
    pub boundaries: Vec<BoundaryOption>,
    /// The item a call activity sent out and waits for.
    pub child: Option<ChildItem>,
    /// For one run of a multi-instance or loop action: `{ of, index, total, element }`.
    pub instance: Option<Value>,
    /// For an external action: its request (status, who holds it, the run id outside, a
    /// cancellation or a recovery), without its token.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub request: Option<Value>,
    /// What the step tells the person to do: its description.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub description: String,
    /// The artifacts the step asks for before a person closes it (`data.asks`): each with its
    /// `name`, `description`, whether it is `required`, and the `documents` handed in for it during
    /// this stay (document_add with `ask`).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub asks: Vec<Value>,
    /// The artifacts handed in earlier that the step uses (`data.uses`): per `name`, the latest
    /// `document` with the step it came from, or null when none was handed in on the way here.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub uses: Vec<Value>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Progress {
    pub visited: usize,
    pub total: usize,
    pub percent: u32,
}

/// Everything the diagram overlay needs, derived from the visit log.
#[derive(Debug, Clone, Serialize)]
pub struct Tracking {
    /// States the item is in right now. A sub-process the item is inside is not listed here but
    /// under `inside`; its inner state is.
    pub current: Vec<Visit>,
    /// States reached but waiting for a manual start.
    pub pending: Vec<Visit>,
    /// Arrivals held at a parallel or inclusive join.
    pub waiting: Vec<Visit>,
    /// Open states that hold the current ones: sub-processes, multi-instance and loop actions,
    /// compensations in progress.
    pub inside: Vec<Visit>,
    /// Per node: how often and how long the item was there. Nodes never entered are absent.
    pub nodes: BTreeMap<String, NodeTrack>,
    /// Per edge: how many times the item travelled it. This is the traversed path.
    pub edges: BTreeMap<String, i64>,
    /// What can be done next, with the outcomes each gate offers.
    pub actions: Vec<AvailableAction>,
    /// How many times the item went back along a rework loop.
    pub rework_count: i64,
    pub progress: Progress,
    pub last_activity_at: Option<String>,
    /// Per node: the latest job (command or timer) the engine handed out there.
    pub jobs: BTreeMap<String, Job>,
    /// What needs a person's attention, one line each. Empty when the item is moving or done.
    pub problems: Vec<String>,
    /// Items that call activities of this item sent through other processes.
    pub children: Vec<ChildItem>,
    /// Event sub-processes that can start now: of the process itself and of the sub-processes the item is inside.
    pub event_subs: Vec<EventSubOption>,
    /// Whether something other than a person has work open in the run: a command queued or
    /// running, a timer, an event, an answer from outside, the engine, or a run it called that
    /// has. False when every open step waits for a person: there is then nothing to pause.
    pub automated: bool,
}

/// What an event with several definitions waits for, in words: `signal ping, message poke`, or
/// joined by `and` when it needs them all. `None` for an event with one definition.
fn several(event: &crate::model::Node) -> Option<String> {
    if !event.is_multiple() {
        return None;
    }
    let parts: Vec<String> = event
        .definitions()
        .iter()
        .map(|d| match d.event_type() {
            "conditional" => format!("condition {}", d.data_str("condition")),
            "timer" => ["cycle", "date", "duration"]
                .iter()
                .find_map(|key| d.data.get(*key))
                .map(|v| format!("timer {}", v.as_str().map(str::to_string).unwrap_or_else(|| v.to_string())))
                .unwrap_or_else(|| "timer".into()),
            other => format!("{other} {}", d.event_ref()).trim().to_string(),
        })
        .collect();
    Some(parts.join(if event.needs_all() { " and " } else { ", " }))
}

pub fn children_of(ctx: &Ctx, item_id: &str) -> Result<Vec<ChildItem>> {
    let mut stmt = ctx.tx.prepare(
        "SELECT c.id, c.name, c.status, c.outcome, c.process_id, v.id, v.node_id
         FROM items c LEFT JOIN visits v ON v.item_id = ?1 AND json_extract(v.meta, '$.child_item') = c.id
         WHERE c.parent_item_id = ?1 ORDER BY c.created_at, c.rowid",
    )?;
    let rows = stmt
        .query_map([item_id], |r| {
            Ok(ChildItem {
                item_id: r.get(0)?,
                name: r.get(1)?,
                status: r.get(2)?,
                outcome: r.get(3)?,
                process_id: r.get(4)?,
                visit_id: r.get(5)?,
                node_id: r.get(6)?,
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows)
}

/// The external requests of an item, by the state they were made for.
fn requests_of(ctx: &Ctx, item_id: &str) -> Result<std::collections::HashMap<String, Value>> {
    let mut stmt = ctx.tx.prepare(
        "SELECT visit_id, id, operation_id, type, pool, status, owner, claimed_at, external_run_id, acknowledged_at, outcome,
                cancel_reason, cancel_requested_at, cancelled_at, recovery, recovery_reason, diagnostic, created_at
         FROM external_requests WHERE item_id = ?1",
    )?;
    let names = [
        "id",
        "operation_id",
        "type",
        "pool",
        "status",
        "owner",
        "claimed_at",
        "external_run_id",
        "acknowledged_at",
        "outcome",
        "cancel_reason",
        "cancel_requested_at",
        "cancelled_at",
        "recovery",
        "recovery_reason",
        "diagnostic",
        "created_at",
    ];
    let rows = stmt
        .query_map([item_id], |r| {
            let mut m = serde_json::Map::new();
            for (i, name) in names.iter().enumerate() {
                m.insert(name.to_string(), r.get::<_, Option<String>>(i + 1)?.map(Value::String).unwrap_or(Value::Null));
            }
            Ok((r.get::<_, String>(0)?, Value::Object(m)))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows.into_iter().collect())
}

pub fn tracking(ctx: &Ctx, item: &Item, graph: &Graph) -> Result<Tracking> {
    let visits = item_visits(ctx.tx, &item.id)?;
    let jobs = db::jobs_where(ctx.tx, "item_id = ?1", &item.id)?;
    let requests = requests_of(ctx, &item.id)?;
    let listening = db::subscriptions_where(ctx.tx, "item_id = ?1 AND status = 'open'", &[&item.id])?;
    let children = children_of(ctx, &item.id)?;
    let mut tracking = derive(item, graph, &visits, &jobs, &listening, &children, &requests);
    // A queued command nobody can take is something a person has to know about.
    let mut served: Option<Vec<Vec<String>>> = None;
    for action in tracking.actions.iter_mut() {
        let Some(job) = action.job.as_ref().filter(|j| j.status == "queued" && j.kind == "command") else { continue };
        if served.is_none() {
            served = Some(db::online_worker_pools(ctx.tx)?);
        }
        let taken = served.iter().flatten().any(|pools| pools.iter().any(|p| p == "*" || *p == job.pool));
        if !taken {
            // The desktop's own workers are the only ones: either it runs none, or it was told
            // to serve other pools only.
            let problem = if served.iter().flatten().next().is_none() {
                format!(
                    "No worker of this desktop is running, so the pool '{}' is not served: Tracegate was started with --workers 0. Start it again without that option, or close the state by hand.",
                    job.pool
                )
            } else {
                format!(
                    "No worker of this desktop serves the pool '{}': Tracegate was started with --pool for other pools only. Start it again without --pool (it then serves every pool) or with --pool {} too, or close the state by hand.",
                    job.pool, job.pool
                )
            };
            tracking.problems.push(format!("{}: {problem}", action.node_name));
            action.problem = Some(problem);
        }
    }
    // What each open step asks the person for and uses of what was handed in before.
    for action in tracking.actions.iter_mut() {
        let Some(node) = graph.node(&action.node_id).filter(|n| n.data.contains_key("asks") || n.data.contains_key("uses"))
        else {
            continue;
        };
        if let Some(visit) = visits.iter().find(|v| v.id == action.visit_id) {
            action.asks = crate::asks::asked(ctx.tx, node, visit)?;
        }
        action.uses = crate::asks::used(ctx.tx, &item.id, node)?;
    }
    tracking.automated = automated(ctx, &tracking.actions)?;
    Ok(tracking)
}

/// Whether any open step is someone's other than a person's to move on (see `Tracking::automated`).
/// A step that waits to be started waits for a person, whoever does it afterwards; one that holds
/// inner steps is judged by them; a call by the run it called; a command only while it is queued
/// or running: one that failed waits for a person to step in.
fn automated(ctx: &Ctx, actions: &[AvailableAction]) -> Result<bool> {
    for a in actions.iter().filter(|a| a.action == "close") {
        match a.performer.as_str() {
            "person" | "steps" => {}
            "worker" => {
                if a.job.as_ref().is_some_and(|j| matches!(j.status.as_str(), "queued" | "claimed" | "running")) {
                    return Ok(true);
                }
            }
            "process" => {
                let Some(child) = a.child.as_ref().filter(|c| c.status != "completed") else { return Ok(true) };
                let Ok(item) = db::load_item(ctx.tx, &child.item_id) else { return Ok(true) };
                let p = crate::snapshot::process_of_item(ctx.tx, &item)?;
                if tracking(ctx, &item, &p.graph)?.automated {
                    return Ok(true);
                }
            }
            _ => return Ok(true),
        }
    }
    Ok(false)
}

/// What to say about a condition of a state that a worker was asked for and did not answer.
fn unanswered(job: &Job) -> String {
    let asks = job.spec["asks"].as_str().unwrap_or_default();
    let (what, then) = match asks {
        "loop" => ("The loop condition", "Retry the job, or close the state by hand."),
        "completion" => ("The completion condition", "Retry the job, or close the state by hand."),
        _ => ("The condition", "It is asked again when the variables change; the job can also be retried."),
    };
    let how = if job.status == "cancelled" {
        "was not evaluated: the job was cancelled."
    } else {
        "could not be evaluated by a worker:"
    };
    format!("{what} {how} {} {then}", if job.status == "cancelled" { "" } else { job.error.trim() }).replace("  ", " ")
}

pub fn derive(
    item: &Item,
    graph: &Graph,
    visits: &[Visit],
    jobs: &[Job],
    listening: &[Subscription],
    children: &[ChildItem],
    requests: &std::collections::HashMap<String, Value>,
) -> Tracking {
    let at = now();
    let mut nodes: BTreeMap<String, NodeTrack> = BTreeMap::new();
    let mut edges: BTreeMap<String, i64> = BTreeMap::new();
    let mut last_activity: Option<String> = None;
    for v in visits {
        let t = nodes.entry(v.node_id.clone()).or_insert_with(|| NodeTrack {
            visits: 0,
            status: "visited".into(),
            first_entered_at: v.entered_at.clone(),
            last_closed_at: None,
            total_seconds: 0.0,
            holds_inner: false,
            interrupted: 0,
        });
        // The runs of a multi-instance or loop action are one visit of the action.
        if !v.is_instance() {
            t.visits += 1;
        }
        if v.status != "closed" {
            // active wins over pending, pending over waiting
            let rank = |s: &str| match s {
                "active" => 3,
                "pending" => 2,
                "waiting" => 1,
                _ => 0,
            };
            if rank(&v.status) > rank(&t.status) {
                t.status = v.status.clone();
                t.holds_inner = v.holds_inner();
            } else if rank(&v.status) == rank(&t.status) && !v.holds_inner() {
                t.holds_inner = false;
            }
        }
        // An arrival a complex gate absorbed was not interrupted: the gate had simply fired already.
        if !matches!(v.meta_str("ended"), "" | "absorbed") && !v.is_instance() {
            t.interrupted += 1;
        }
        if let Some(c) = &v.closed_at {
            t.last_closed_at = Some(c.clone());
        }
        if let Some(s) = &v.started_at
            && !v.is_instance()
        {
            let end = v.closed_at.as_deref().unwrap_or(&at);
            t.total_seconds += crate::db::seconds_between(s, end).unwrap_or(0.0).max(0.0);
        }
        if let Some(e) = &v.via_edge_id {
            *edges.entry(e.clone()).or_default() += 1;
        }
        for stamp in [Some(&v.entered_at), v.started_at.as_ref(), v.closed_at.as_ref()].into_iter().flatten() {
            if last_activity.as_ref().is_none_or(|l| stamp > l) {
                last_activity = Some(stamp.clone());
            }
        }
    }

    let by = |keep: &dyn Fn(&Visit) -> bool| visits.iter().filter(|v| keep(v)).cloned().collect::<Vec<_>>();
    let current = by(&|v| v.status == "active" && !v.holds_inner());
    let inside = by(&|v| v.status == "active" && v.holds_inner());
    let (pending, waiting) = (by(&|v| v.status == "pending"), by(&|v| v.status == "waiting"));

    let mut actions = Vec::new();
    let mut problems = Vec::new();
    for v in inside.iter() {
        // A warning on a state that only holds others (e.g. a boundary event that could not listen).
        let warning = v.meta_str("warning");
        if !warning.is_empty() {
            problems.push(format!("{}: {warning}", v.node_name));
        }
    }
    // An open ad-hoc sub-process is something to act on too: its steps are started from outside.
    let ad_hoc: Vec<&Visit> = inside.iter().filter(|v| v.meta_str("scope") == "adhoc").collect();
    // So is a state that holds others and waits for a worker's answer to a condition of its own
    // (a loop, a completion condition), or did not get one.
    let asking: Vec<&Visit> = inside
        .iter()
        .filter(|v| v.meta_str("scope") != "adhoc")
        .filter(|v| {
            jobs.iter()
                .rev()
                .find(|j| j.visit_id == v.id && j.node_id == v.node_id)
                .is_some_and(|j| j.spec.get("asks").is_some() && j.status != "succeeded")
        })
        .collect();
    for v in pending.iter().chain(current.iter()).chain(ad_hoc).chain(asking) {
        let outs = graph.flow_out(&v.node_id);
        let node = graph.node(&v.node_id);
        let role = node.map(|n| n.role()).unwrap_or(Role::Action);
        let closing = v.status == "active";
        let job = jobs.iter().rev().find(|j| j.visit_id == v.id && j.node_id == v.node_id).cloned();
        let mut performer = node.map(|n| n.performer(graph)).unwrap_or("person");
        // An ad-hoc sub-process with nothing going on inside waits for someone to start a step or close it.
        if v.meta_str("scope") == "adhoc"
            && !visits.iter().any(|x| x.status != "closed" && x.scope_id.as_deref() == Some(v.id.as_str()))
        {
            performer = "person";
        }
        let mut problem = None;
        let work_done = v.meta.get("work_done") == Some(&json!(true));
        match &job {
            // A condition of the state itself that a worker was asked for.
            Some(j) if j.spec.get("asks").is_some() => match j.status.as_str() {
                "queued" | "running" => performer = "worker",
                "failed" | "cancelled" => {
                    // An event goes on waiting for its condition; a loop or a completion needs a person.
                    if !j.spec["asks"].as_str().is_some_and(|a| a.starts_with("event")) {
                        performer = "person";
                    }
                    problem = Some(unanswered(j));
                }
                _ => {}
            },
            Some(j) if j.status == "failed" => problem = Some(j.error.clone()),
            Some(j) if j.status == "succeeded" && closing && !j.error.is_empty() => problem = Some(j.error.clone()),
            Some(j) if j.status == "cancelled" => performer = "person",
            Some(j) if j.status == "succeeded" && closing && outs.len() > 1 && !node.is_some_and(|n| graph.decides(n)) => {
                performer = "person" // the work is done; someone picks the way out
            }
            _ => {}
        }
        if work_done && closing && !node.is_some_and(|n| graph.decides(n)) {
            performer = "person"; // everything inside is done; someone picks the way out
        }
        let request = requests.get(&v.id).cloned();
        if let Some(r) = &request {
            match r["status"].as_str().unwrap_or_default() {
                // Cancelled or withdrawn while the state stays open: a person closes it.
                "cancel_requested" | "cancelled" | "withdrawn" if closing => performer = "person",
                _ => {}
            }
            if r["recovery"] == "blocked" {
                problem = Some(r["recovery_reason"].as_str().unwrap_or_default().to_string());
            } else if let Some(d) = r["diagnostic"].as_str().filter(|d| !d.is_empty()) {
                problem = Some(d.to_string());
            }
        }
        let stuck = v.meta_str("problem");
        if !stuck.is_empty() {
            problem = Some(stuck.to_string());
        }
        // The engine's own decisions: a gate once reached, an action once its work has finished.
        let engine_decides = closing
            && match &job {
                Some(j) => j.status == "succeeded",
                None => {
                    work_done
                        || node.is_some_and(|n| (n.role().is_gate() && n.role() != Role::GateEvent) || graph.auto_completes(n))
                }
            };
        if engine_decides
            && problem.is_none()
            && let Some(n) = node.filter(|n| graph.decides(n) && n.role() != Role::GateParallel && outs.len() > 1)
        {
            let mut vars = item.vars().clone();
            if let Some(Value::Object(locals)) = v.meta.get("locals") {
                vars.extend(locals.clone());
            }
            problem = Some(match decide(n.role(), &outs, &vars, v.meta.get("verdicts").and_then(Value::as_object)) {
                Err(why) => format!("The engine cannot decide '{}': {why}.", n.label()),
                Ok(_) => format!("'{}' can be decided now; let the engine check again.", n.label()),
            });
        }
        let warning = v.meta_str("warning");
        if problem.is_none() && !warning.is_empty() {
            problem = Some(warning.to_string());
        }
        if let Some(p) = &problem {
            problems.push(format!("{}: {p}", v.node_name));
        }
        let choose = if !closing || role == Role::GateParallel || outs.len() <= 1 || v.is_instance() {
            "none"
        } else if matches!(role, Role::GateInclusive | Role::GateComplex) || node.is_some_and(|n| n.splits_all()) {
            "many"
        } else {
            "one"
        };
        let steps: Vec<StepOption> = if v.meta_str("scope") == "adhoc" {
            graph
                .ad_hoc_steps(&v.node_id)
                .into_iter()
                .map(|n| StepOption {
                    node_id: n.id.clone(),
                    name: n.label(),
                    started: visits.iter().filter(|x| x.scope_id.as_deref() == Some(v.id.as_str()) && x.node_id == n.id).count(),
                })
                .collect()
        } else {
            Vec::new()
        };
        let boundaries = if closing && !v.is_instance() {
            graph
                .boundary_events(&v.node_id)
                .into_iter()
                .filter(|b| b.event_type() != "compensation")
                .map(|b| BoundaryOption {
                    node_id: b.id.clone(),
                    name: b.label(),
                    event_type: b.event_type().to_string(),
                    interrupting: b.interrupting(),
                    due_at: jobs
                        .iter()
                        .rev()
                        .find(|j| j.visit_id == v.id && j.node_id == b.id && j.status == "queued")
                        .and_then(|j| j.due_at.clone()),
                    listens_for: match (several(b), b.waits_for_condition()) {
                        (Some(all), _) => Some(all),
                        (None, Some(condition)) => Some(condition.to_string()),
                        (None, None) => {
                            listening.iter().find(|s| s.visit_id == v.id && s.node_id == b.id).map(|s| s.name.clone())
                        }
                    },
                })
                .collect()
        } else {
            Vec::new()
        };
        actions.push(AvailableAction {
            visit_id: v.id.clone(),
            node_id: v.node_id.clone(),
            node_name: v.node_name.clone(),
            action: if closing { "close" } else { "start" }.into(),
            steps,
            choose: choose.into(),
            outcomes: outs
                .iter()
                .map(|e| OutcomeOption {
                    edge_id: e.id.clone(),
                    name: e.name.clone(),
                    target_node_id: e.target.clone(),
                    target_name: graph.landing(&e.target).map(|n| n.label()).unwrap_or_default(),
                })
                .collect(),
            performer: performer.into(),
            job,
            problem,
            listens: listening
                .iter()
                .filter(|s| s.visit_id == v.id && s.kind != "condition")
                .filter(|s| !graph.node(&s.node_id).is_some_and(|n| n.role() == Role::Boundary || graph.starts_event_sub(n)))
                .cloned()
                .collect(),
            boundaries,
            child: children.iter().find(|c| c.visit_id.as_deref() == Some(v.id.as_str())).cloned(),
            instance: v.meta.get("instance").cloned(),
            description: node.map(|n| n.description.clone()).unwrap_or_default(),
            // Filled in by `tracking`, which has the store at hand.
            asks: Vec::new(),
            uses: Vec::new(),
            request,
        });
    }
    let mut latest: BTreeMap<String, Job> = BTreeMap::new();
    for j in jobs {
        latest.insert(j.node_id.clone(), j.clone());
    }
    // A condition a worker could not evaluate, of something that is no state to act on: a
    // boundary event, the start of an event sub-process.
    let mut asked: BTreeMap<(String, String, String), &Job> = BTreeMap::new();
    for j in jobs.iter().filter(|j| j.spec.get("asks").is_some()) {
        asked.insert((j.visit_id.clone(), j.node_id.clone(), j.spec["asks"].to_string()), j);
    }
    for j in asked.values().filter(|j| j.status == "failed") {
        let shown = actions.iter().any(|a: &AvailableAction| a.job.as_ref().is_some_and(|x| x.id == j.id));
        let open = j.visit_id.is_empty() || visits.iter().any(|v| v.id == j.visit_id && v.status == "active");
        if !shown && open && item.status != "completed" {
            let name = graph.node(&j.node_id).map(|n| n.label()).unwrap_or_else(|| j.node_id.clone());
            problems.push(format!("{name}: {}", unanswered(j)));
        }
    }

    // One rework loop = one trip along an edge that leads back to an earlier state.
    let back = graph.back_edges();
    let rework_count: i64 = edges.iter().filter(|(id, _)| back.contains(*id)).map(|(_, n)| *n).sum();

    // What only happens when something goes wrong does not count towards progress: boundary events,
    // compensation actions, event sub-processes and their inner steps.
    let in_event_sub = |n: &crate::model::Node| {
        n.is_event_sub() || n.parent.as_deref().and_then(|p| graph.node(p)).is_some_and(|p| p.is_event_sub())
    };
    let flow: Vec<_> = graph
        .flow_nodes()
        .into_iter()
        .filter(|n| n.role() != Role::Boundary && !n.for_compensation() && !in_event_sub(n))
        .collect();
    let total = flow.len();
    let visited = flow.iter().filter(|n| nodes.get(&n.id).is_some_and(|t| t.last_closed_at.is_some())).count();
    let percent = if item.status == "completed" {
        100
    } else if total == 0 {
        0
    } else {
        ((visited as f64 / total as f64) * 100.0).round().min(99.0) as u32
    };

    // Event sub-processes that can start: at the top level while the item is under way, and in
    // every sub-process the item is inside.
    let mut event_subs = Vec::new();
    let scopes: Vec<Option<&Visit>> = std::iter::once(None)
        .filter(|_| item.status == "in_progress")
        .chain(inside.iter().filter(|v| matches!(v.meta_str("scope"), "sub" | "adhoc")).map(Some))
        .collect();
    for scope in scopes {
        let holder = scope.map(|v| v.id.as_str()).unwrap_or_default();
        for (sub, start) in graph.event_subs(scope.map(|v| v.node_id.as_str())) {
            let event_type = start.event_type().to_string();
            let job = jobs.iter().rev().find(|j| j.visit_id == holder && j.node_id == start.id && j.status == "queued");
            let listens = listening.iter().find(|s| s.visit_id == holder && s.node_id == start.id);
            let thrown_at = start.definitions().iter().any(|d| matches!(d.event_type(), "error" | "escalation"));
            let armed = match event_type.as_str() {
                "error" | "escalation" => true,
                "timer" => job.is_some(),
                "message" | "signal" | "conditional" => listens.is_some(),
                "multiple" => thrown_at || job.is_some() || listens.is_some(),
                _ => false,
            };
            if !armed {
                continue;
            }
            event_subs.push(EventSubOption {
                node_id: sub.id.clone(),
                name: sub.label(),
                start_node_id: start.id.clone(),
                can_start: true,
                interrupting: start.definitions().iter().any(|d| d.event_type() == "error") || start.interrupting(),
                scope_visit_id: scope.map(|v| v.id.clone()),
                due_at: job.and_then(|j| j.due_at.clone()),
                listens_for: match event_type.as_str() {
                    "multiple" => several(start),
                    "conditional" => start.waits_for_condition().map(str::to_string),
                    "error" | "escalation" => Some(start.event_ref().to_string()).filter(|c| !c.is_empty()),
                    _ => listens.map(|s| s.name.clone()),
                },
                event_type,
            });
        }
    }

    // The runs of a multi-instance action can all have the same problem: say it once.
    let mut seen = std::collections::HashSet::new();
    problems.retain(|p| seen.insert(p.clone()));

    Tracking {
        current,
        pending,
        waiting,
        inside,
        nodes,
        edges,
        actions,
        rework_count,
        progress: Progress { visited, total, percent },
        last_activity_at: last_activity,
        jobs: latest,
        problems,
        children: children.to_vec(),
        event_subs,
        automated: false,
    }
}
