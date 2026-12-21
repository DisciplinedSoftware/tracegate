//! The engine: moves an item through the states of its process.
//!
//! Every state has a performer. A **person** closes a manual action or decides
//! a gate. A **worker** runs the command of an executable action. A **timer**
//! closes when its time has passed. An **event** state waits for a message, a
//! signal or a condition. A **process** state (call activity) waits for another
//! item to go through another process. A **steps** state (sub-process) waits
//! for the states inside it. The **engine** itself passes through events and
//! merges, splits and joins paths, and decides gates from conditions.
//!
//! States nest: a state inside a sub-process, or one run of a multi-instance
//! action, has that state as its *scope*. Three mechanisms carry most of BPMN:
//!
//! * `fire`: something a state was waiting for happened (its own event, a
//!   boundary event on it, or one of the events after an event-based gate);
//! * `cancel_visit`: a state is interrupted, with everything inside it;
//! * `settle`: after every move, scopes with nothing left inside complete,
//!   inclusive joins that can no longer receive anything fire, and an item
//!   with nothing open is completed.
//!
//! The engine never runs anything itself: it records what is to be done (a
//! job, a subscription, a child item) and what happened. Every move is
//! appended to the visit log.

mod gates;
pub use gates::{Unmet, holding};
mod progress;
mod track;
pub use gates::{Receipt, check_manual, inputs_changed, report as gate_report, revalidate, unmet};
pub use progress::{report as progress_report, resume as progress_resume};
pub use track::*;

use std::collections::{HashSet, VecDeque};

use rusqlite::{OptionalExtension, params};
use serde_json::{Map, Value, json};

use crate::calendar::Every;
use crate::db::{self, Item, Job, Visit, new_id, now};
use crate::error::{AppError, Result};
use crate::model::{Edge, Graph, LoopSpec, MultiInstance, Node, Role, RunSpec, TimerSpec, Trigger};
use crate::ops::Ctx;

const MAX_AUTOMATIC_STEPS: usize = 500;
/// How often a job is handed to another worker, without using up a retry, when its worker disappears.
const MAX_LOST_WORKERS: i64 = 3;
/// How deep call activities may nest items before the engine suspects a process calling itself.
const MAX_CALL_DEPTH: usize = 10;
const DEFAULT_LOOP_MAX: u32 = 100;
const MAX_INSTANCES: usize = 1000;
const MAX_FOLLOW_UPS: usize = 2000;
/// Recorded as the actor of every state the engine closed by itself.
pub const ENGINE: &str = "engine";

type Vars = Map<String, Value>;

/// Picks the outgoing flows of a gate from its conditions. The flow without a
/// condition is the default. `Err` says why the gate cannot be decided.
///
/// `verdicts`: what a worker found for the conditions written in a scripting language, by flow id.
pub fn decide<'g>(
    role: Role,
    outs: &[&'g Edge],
    vars: &Vars,
    verdicts: Option<&Vars>,
) -> std::result::Result<Vec<&'g Edge>, String> {
    let mut taken = Vec::new();
    for e in outs.iter().filter(|e| !e.condition.is_empty()) {
        match holds(e, vars, verdicts) {
            Ok(true) if matches!(role, Role::GateInclusive | Role::GateComplex) => taken.push(*e),
            Ok(true) => return Ok(vec![*e]),
            Ok(false) => {}
            Err(problem) => return Err(format!("the condition '{}' cannot be decided: {problem}", e.condition)),
        }
    }
    if !taken.is_empty() {
        return Ok(taken);
    }
    let unconditional: Vec<&Edge> = outs.iter().copied().filter(|e| e.condition.is_empty()).collect();
    match unconditional.as_slice() {
        [default] => Ok(vec![*default]),
        [] => Err("no condition is true, and no flow is without a condition to serve as the default".into()),
        _ => Err("no condition is true, and several flows have no condition, so there is no single default".into()),
    }
}

/// Whether the condition of a flow holds. One in a scripting language is not evaluated here: a
/// worker did, and its verdict is looked up.
fn holds(e: &Edge, vars: &Vars, verdicts: Option<&Vars>) -> std::result::Result<bool, String> {
    let language = e.language();
    match language.as_str() {
        "" => crate::expr::test(&e.condition, vars),
        "feel" => crate::expr::test(&format!("={}", e.condition.trim().trim_start_matches('=')), vars),
        _ => match verdicts.and_then(|v| v.get(&e.id)) {
            Some(Value::Bool(verdict)) => Ok(*verdict),
            Some(other) => Err(format!("a worker evaluated it and reported {other}, not true or false")),
            None if crate::model::conditions_script(&language).is_some() => {
                Err(format!("no worker has evaluated this {language} condition yet"))
            }
            None => Err(format!("conditions written in '{language}' are not evaluated (javascript, python and groovy are)")),
        },
    }
}

/// What a condition of a state itself says: of its loop, of the completion of its runs, of a
/// conditional event. `Awaited`: it is in a scripting language and a worker has been asked.
enum Answer {
    Is(std::result::Result<bool, String>),
    Awaited,
}

/// A mark of the variables a condition was put to a worker with: an answer for other values is stale.
fn fingerprint(vars: &Vars) -> String {
    use sha2::{Digest, Sha256};
    // Canonical: the same variables give the same mark however their keys were built.
    let digest = Sha256::digest(crate::snapshot::canonical(&Value::Object(vars.clone())).as_bytes());
    digest.iter().take(8).map(|b| format!("{b:02x}")).collect()
}

/// The command of an action as a worker receives it, with `${...}` filled in from what the state sees.
/// The result of a command with what was handed in for it to check: the documents and their
/// SHA-256 as the job was queued with them, the server's own record (whatever the command wrote
/// under that name).
fn with_handed(mut result: Value, spec: &Value) -> Value {
    let handed: Vec<Value> = spec["given"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default()
        .iter()
        .filter(|g| g["handed"] == json!(true))
        .map(|g| json!({ "role": g["name"], "document_id": g["document_id"], "sha256": g["sha256"], "name": g["file"], "verified": "bytes" }))
        .collect();
    if let Some(object) = result.as_object_mut() {
        if handed.is_empty() {
            object.remove("handed");
        } else {
            object.insert("handed".into(), json!(handed));
        }
    }
    result
}

/// The artifacts the command is given as files, frozen in its job as it is queued (`spec.given`):
/// every attempt gets these bytes, and a protected command's fingerprint covers them.
fn add_given(tx: &rusqlite::Transaction, item_id: &str, node: &Node, visit: &Visit, rendered: &mut Value) -> Result<()> {
    let given = crate::asks::given(tx, item_id, node, visit)?;
    if !given.is_empty() && rendered.is_object() {
        rendered["given"] = json!(given);
    }
    Ok(())
}

fn render_spec(spec: &RunSpec, item: &Item, vars: &Vars) -> std::result::Result<Value, String> {
    let mut vars = vars.clone();
    vars.insert("item".into(), json!({ "id": item.id, "name": item.name, "ref": item.external_ref }));
    let dir = crate::expr::render(spec.dir.trim(), &vars)?;
    let mut env = Map::new();
    for (k, v) in &spec.env {
        env.insert(k.clone(), json!(crate::expr::render(v, &vars)?));
    }
    Ok(json!({
        "command": spec.command,
        "dir": if dir.is_empty() { Value::Null } else { json!(dir) },
        "env": env,
        "timeout_seconds": spec.timeout_seconds(),
        "allow_failure": spec.allow_failure,
    }))
    .map(|mut rendered: Value| {
        if let Some(contract) = &spec.result {
            rendered["result"] = json!(contract);
        }
        if spec.protected {
            rendered["protected"] = json!(true);
        }
        rendered
    })
    .and_then(|mut rendered| {
        let claims = crate::locks::resolve(&spec.resources, &spec.capacity, &vars)?;
        if crate::locks::claims_anything(&claims) {
            rendered["claims"] = claims;
        }
        Ok(rendered)
    })
}

/// What a worker must support to run a job with this spec.
fn requirements(rendered: &Value) -> Vec<&'static str> {
    let mut out = Vec::new();
    if rendered.get("result").is_some_and(Value::is_object) {
        out.push("result_contract");
    }
    if rendered["protected"] == json!(true) {
        out.push("protected");
    }
    out
}

/// What one item causes in other items. Carried out after the item has settled, each in its own
/// savepoint, so that a problem over there does not undo what happened here.
enum Deferred {
    StartChild {
        item_id: String,
    },
    /// `variables`: what the child added or changed; `all`: everything it ended with.
    ChildEnded {
        parent_item: String,
        parent_visit: String,
        child_item: String,
        outcome: String,
        variables: Vars,
        all: Vars,
    },
    /// `outcome`: what the item ends as, `cancelled` or, with a run a person stopped, `stopped`.
    CancelItem {
        item_id: String,
        why: String,
        outcome: &'static str,
    },
    Message {
        name: String,
        key: String,
        variables: Vars,
        from_visit: String,
        ttl: f64,
    },
    Signal {
        name: String,
        variables: Vars,
    },
    /// A state began to wait for a message: one that was kept for it may already be there.
    Buffered {
        subscription: String,
    },
    /// An escalation nothing caught inside a called item goes to the state that called it.
    Escalated {
        parent_item: String,
        parent_visit: String,
        code: String,
    },
}

/// Who takes an error or an escalation: a boundary event on an open state, or an event
/// sub-process of an open scope (`None`: of the top level) with its start event.
enum Catch<'g> {
    Boundary(Visit, &'g Node),
    EventSub(Option<Visit>, &'g Node),
}

/// The script of a script task travels with its job: the worker writes it to `$TG_SCRIPT`.
fn add_script(rendered: &mut Value, node: Option<&Node>) {
    if let Some((format, text)) = node.and_then(|n| n.script()) {
        rendered["script"] = json!(text);
        rendered["script_file"] = json!(format!("script.{}", crate::model::script_extension(format)));
    }
}

fn savepoint<T>(ctx: &Ctx, name: &str, work: impl FnOnce() -> Result<T>) -> Result<std::result::Result<T, AppError>> {
    ctx.tx.execute_batch(&format!("SAVEPOINT {name}"))?;
    match work() {
        Ok(v) => {
            ctx.tx.execute_batch(&format!("RELEASE {name}"))?;
            Ok(Ok(v))
        }
        Err(e) => {
            ctx.tx.execute_batch(&format!("ROLLBACK TO {name}; RELEASE {name}"))?;
            Ok(Err(e))
        }
    }
}

pub fn set_meta(ctx: &Ctx, visit_id: &str, change: impl FnOnce(&mut Vars)) -> Result<()> {
    let mut visit = db::load_visit(ctx.tx, visit_id)?;
    if let Some(meta) = visit.meta.as_object_mut() {
        change(meta);
    }
    db::save_meta(ctx.tx, &visit)
}

/// Set clauses for an UPDATE that cancels jobs: a protected command that is running when it is
/// cancelled may have had its effect, so the job keeps an unresolved record for a person instead of
/// being forgotten. `{why}` is replaced by the parameter that says why.
pub const PROTECTED_IN_DOUBT: &str =
    "recovery = CASE WHEN status = 'running' AND json_extract(spec, '$.protected') = 1 THEN 'unresolved' ELSE recovery END,
     recovery_reason = CASE WHEN status = 'running' AND json_extract(spec, '$.protected') = 1
                            THEN 'Cancelled while running: ' || {why} ELSE recovery_reason END,";

/// Attempts whose job is no longer running them were taken away: they are closed as withdrawn.
pub fn close_stale_attempts(ctx: &Ctx) -> Result<()> {
    ctx.tx.execute(
        "UPDATE job_attempts SET status = 'withdrawn', finished_at = ?1
         WHERE finished_at IS NULL
           AND attempt_id NOT IN (SELECT attempt_id FROM jobs WHERE status = 'running' AND attempt_id IS NOT NULL)",
        [now()],
    )?;
    Ok(())
}

/// The states that waited for external requests are gone: a request nobody took is withdrawn; one
/// a responder holds keeps a cancellation request for it, which the responder confirms
/// (`external_cancelled`) once the run outside is stopped.
pub fn withdraw_requests(ctx: &Ctx, column: &str, id: &str, why: &str) -> Result<()> {
    debug_assert!(matches!(column, "visit_id" | "item_id" | "id"));
    let at = now();
    ctx.tx.execute(
        &format!(
            "UPDATE external_requests
                SET status = CASE WHEN status = 'pending' THEN 'withdrawn' ELSE 'cancel_requested' END,
                    finished_at = CASE WHEN status = 'pending' THEN ?2 ELSE finished_at END,
                    cancel_reason = ?3, cancel_requested_at = ?2, updated_at = ?2
              WHERE {column} = ?1 AND status IN ('pending', 'claimed', 'running')"
        ),
        params![id, at, why],
    )?;
    Ok(())
}

/// The result of an external request was accepted: the state it was made for ends with it.
pub fn external_answered(ctx: &Ctx, item_id: &str, visit_id: &str, result: Value) -> Result<std::result::Result<(), AppError>> {
    let mut item = db::load_item(ctx.tx, item_id)?;
    let graph = crate::snapshot::graph_of_item(ctx.tx, &item)?;
    savepoint(ctx, "external_answer", || on_item(ctx, &mut item, &graph, |run| run.external_answered(visit_id, result)))
}

/// A protected command may have had its effect, and nothing says how it ended: the job stops
/// with an unresolved record. Nothing runs it again until a person reconciles it (`job_reconcile`).
pub fn in_doubt(ctx: &Ctx, job: &Job, why: &str, attempt_status: &str) -> Result<()> {
    crate::locks::in_doubt(ctx, &job.id, why)?;
    let at = now();
    ctx.tx.execute(
        "UPDATE jobs SET status = 'failed', recovery = 'unresolved', recovery_reason = ?2, error = ?2, token = NULL,
                         lease_until = NULL, finished_at = ?3 WHERE id = ?1",
        params![job.id, why, at],
    )?;
    ctx.tx.execute(
        "UPDATE job_attempts SET status = ?2, finished_at = COALESCE(finished_at, ?3),
                diagnostic = CASE WHEN diagnostic = '' THEN ?4 ELSE diagnostic || ' ' || ?4 END
         WHERE attempt_id = ?1",
        params![job.attempt_id, attempt_status, at, why],
    )?;
    Ok(())
}

struct Run<'a> {
    ctx: &'a Ctx<'a>,
    graph: &'a Graph,
    item: &'a mut Item,
    seq: i64,
    steps: usize,
    deferred: &'a mut Vec<Deferred>,
    /// Arrivals still to be worked through. The outermost `arrive` works them off one by one, so a
    /// long chain of automatic states is a loop here, not a deep recursion.
    todo: VecDeque<Arrival>,
    pumping: bool,
}

struct Arrival {
    node_id: String,
    via: Option<String>,
    from: Option<String>,
    scope: Option<String>,
    /// The event has already happened: it is passed, not waited for.
    happened: bool,
    /// Variables of its own the state starts with.
    locals: Option<Vars>,
}

impl<'a> Run<'a> {
    fn new(ctx: &'a Ctx<'a>, graph: &'a Graph, item: &'a mut Item, deferred: &'a mut Vec<Deferred>) -> Result<Self> {
        let seq: i64 =
            ctx.tx.query_row("SELECT COALESCE(MAX(seq), 0) FROM visits WHERE item_id = ?1", [&item.id], |r| r.get(0))?;
        Ok(Run { ctx, graph, item, seq, steps: 0, deferred, todo: VecDeque::new(), pumping: false })
    }

    fn visit(&self, id: &str) -> Result<Visit> {
        db::load_visit(self.ctx.tx, id)
    }

    fn step(&mut self) -> Result<()> {
        self.steps += 1;
        if self.steps > MAX_AUTOMATIC_STEPS {
            return Err(AppError::invalid(
                "automatic states form an endless loop; make one state in the loop wait for a person or a worker",
            ));
        }
        Ok(())
    }

    /// What the runs of multi-instance and loop actions around a state add to the item's variables.
    fn locals_at(&self, visit: &Visit) -> Result<Vars> {
        let mut chain = vec![visit.meta.get("locals").cloned()];
        let mut scope = visit.scope_id.clone();
        while let Some(id) = scope {
            let v = self.visit(&id)?;
            chain.push(v.meta.get("locals").cloned());
            scope = v.scope_id;
        }
        let mut locals = Map::new();
        for layer in chain.into_iter().rev().flatten() {
            if let Value::Object(m) = layer {
                locals.extend(m);
            }
        }
        Ok(locals)
    }

    /// The variables a state sees.
    fn vars_at(&self, visit: &Visit) -> Result<Vars> {
        let mut vars = self.item.vars().clone();
        vars.extend(self.locals_at(visit)?);
        Ok(vars)
    }

    /// The same, with the item itself as `item.id`, `item.name` and `item.ref`: what `${...}` can name.
    fn names_at(&self, visit: &Visit) -> Result<Vars> {
        let mut vars = self.vars_at(visit)?;
        vars.insert("item".into(), json!({ "id": self.item.id, "name": self.item.name, "ref": self.item.external_ref }));
        Ok(vars)
    }

    /// Sets variables from where `visit` stands (`None`: at the top level). A variable that a
    /// state around it holds as its own (an input, an element, a data object of a sub-process) is
    /// changed there. Anything else set inside one run of a multi-instance action stays with that
    /// run, so that runs side by side do not overwrite each other; the action gathers it when the
    /// runs are in. Inside a sub-process that keeps its variables it stays with the sub-process.
    /// The rest belongs to the item.
    fn write_vars(&mut self, visit: Option<&str>, variables: &Vars) -> Result<()> {
        if variables.is_empty() {
            return Ok(());
        }
        let mut chain: Vec<Visit> = Vec::new();
        let mut at = visit.map(str::to_string);
        while let Some(id) = at {
            let v = self.visit(&id)?;
            at = v.scope_id.clone();
            chain.push(v);
        }
        let mut for_item = Map::new();
        let mut for_visits: Vec<(String, Vars)> = Vec::new();
        for (k, v) in variables {
            let owner = chain.iter().find(|c| c.meta["locals"].get(k).is_some()).or_else(|| {
                chain.iter().find(|c| c.meta["instance"]["of"] == json!("multi") || c.meta["own_variables"] == json!(true))
            });
            match owner {
                Some(owner) => match for_visits.iter_mut().find(|(id, _)| *id == owner.id) {
                    Some((_, set)) => {
                        set.insert(k.clone(), v.clone());
                    }
                    None => for_visits.push((owner.id.clone(), Map::from_iter([(k.clone(), v.clone())]))),
                },
                None => {
                    for_item.insert(k.clone(), v.clone());
                }
            }
        }
        for (id, set) in for_visits {
            set_meta(self.ctx, &id, |m| {
                let locals = m.entry("locals").or_insert_with(|| json!({}));
                if let Some(locals) = locals.as_object_mut() {
                    locals.extend(set);
                }
            })?;
        }
        merge_into(self.ctx, self.item, Some(self.graph), &for_item)
    }

    fn insert_visit(
        &mut self,
        node: &Node,
        via: Option<&str>,
        from: Option<&str>,
        status: &str,
        scope: Option<&str>,
        meta: Value,
    ) -> Result<String> {
        self.seq += 1;
        let id = new_id("vis");
        let at = now();
        let started = (status == "active").then(|| at.clone());
        self.ctx.tx.execute(
            "INSERT INTO visits (id, item_id, seq, node_id, node_name, node_kind, via_edge_id, from_visit_id, status,
                                 entered_at, started_at, started_by, scope_id, meta)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)",
            params![
                id,
                self.item.id,
                self.seq,
                node.id,
                node.label(),
                node.kind,
                via,
                from,
                status,
                at,
                started,
                (status == "active").then_some("automatic"),
                scope,
                meta.to_string()
            ],
        )?;
        Ok(id)
    }

    /// When someone last stepped in on this item: a person or an outside caller closed or started a
    /// state, or asked for another try. Runs "in a row" are counted from there.
    fn last_step_in(&self) -> Result<String> {
        let at: Option<String> = self.ctx.tx.query_row(
            "SELECT MAX(MAX(COALESCE(CASE WHEN status = 'closed' AND close_actor != ?2 THEN closed_at END, '')),
                        MAX(COALESCE(CASE WHEN started_by = 'manual' THEN started_at END, '')),
                        MAX(COALESCE(json_extract(meta, '$.stepped_in'), '')))
             FROM visits WHERE item_id = ?1",
            params![self.item.id, ENGINE],
            |r| r.get(0),
        )?;
        Ok(at.unwrap_or_default())
    }

    /// From when runs "in a row" of a node are counted: since someone last stepped in, or, in the loop
    /// of an action with a progress check, since that action last ran: the check watches the loop as a
    /// whole, and what repeats within one of its rounds is still held to the ordinary limit.
    fn guard_since(&self, node_id: &str) -> Result<String> {
        let since = self.last_step_in()?;
        let over: Vec<String> = self.graph.progress_over(node_id).into_iter().map(|p| p.id.clone()).collect();
        if over.is_empty() {
            return Ok(since);
        }
        let mut latest = since;
        for p in over {
            let entered: Option<String> = self.ctx.tx.query_row(
                "SELECT MAX(entered_at) FROM visits WHERE item_id = ?1 AND node_id = ?2",
                params![self.item.id, p],
                |r| r.get(0),
            )?;
            if let Some(entered) = entered
                && entered > latest
            {
                latest = entered;
            }
        }
        Ok(latest)
    }

    /// Marks a state as stuck: it stays open and tells a person why.
    fn problem(&mut self, visit: &Visit, text: String) -> Result<()> {
        set_meta(self.ctx, &visit.id, |m| {
            m.insert("problem".into(), json!(text));
            m.remove("scope");
        })
    }

    // ------------------------------------------------------------ arriving

    /// The item arrives at `node`, inside `scope`.
    fn enter(&mut self, node: &Node, via: Option<&str>, from: Option<&str>, scope: Option<&str>) -> Result<()> {
        self.arrive(node, via, from, scope, false)
    }

    /// Enters an event that has already happened (after an event-based gate, on a boundary, by a link).
    fn pass_event(&mut self, node: &Node, via: Option<&str>, from: Option<&str>, scope: Option<&str>) -> Result<()> {
        self.arrive(node, via, from, scope, true)
    }

    fn arrive(&mut self, node: &Node, via: Option<&str>, from: Option<&str>, scope: Option<&str>, happened: bool) -> Result<()> {
        self.arrive_with(node, via, from, scope, happened, None)
    }

    fn arrive_with(
        &mut self,
        node: &Node,
        via: Option<&str>,
        from: Option<&str>,
        scope: Option<&str>,
        happened: bool,
        locals: Option<Vars>,
    ) -> Result<()> {
        self.todo.push_back(Arrival {
            node_id: node.id.clone(),
            via: via.map(str::to_string),
            from: from.map(str::to_string),
            scope: scope.map(str::to_string),
            happened,
            locals,
        });
        if self.pumping {
            return Ok(());
        }
        self.pumping = true;
        let g = self.graph;
        let mut result = Ok(());
        while let Some(a) = self.todo.pop_front() {
            let Some(node) = g.node(&a.node_id) else { continue };
            let meta = match a.locals {
                Some(locals) if !locals.is_empty() => json!({ "locals": locals }),
                _ => json!({}),
            };
            result = if a.happened {
                self.pass_now(node, a.via.as_deref(), a.from.as_deref(), a.scope.as_deref(), meta)
            } else {
                self.enter_now(node, a.via.as_deref(), a.from.as_deref(), a.scope.as_deref(), meta)
            };
            if result.is_err() {
                self.todo.clear();
                break;
            }
        }
        self.pumping = false;
        result
    }

    fn enter_now(&mut self, node: &Node, via: Option<&str>, from: Option<&str>, scope: Option<&str>, meta: Value) -> Result<()> {
        self.step()?;
        let incoming = self.graph.flow_in(&node.id);
        if incoming.len() > 1 {
            match node.role() {
                Role::GateParallel => return self.arrive_at_join(node, via, from, &incoming, scope),
                Role::GateComplex => return self.arrive_at_complex(node, via, from, scope),
                // An inclusive join waits until nothing can arrive any more; `settle` finds that out.
                Role::GateInclusive => {
                    self.insert_visit(node, via, from, "waiting", scope, json!({}))?;
                    return Ok(());
                }
                _ => {}
            }
        }
        let mut meta = meta;
        if self.gate_entry(node, &mut meta)? {
            // Held back until its obligations are met (`release`), or a person revalidates.
            self.insert_visit(node, via, from, "pending", scope, meta)?;
            return Ok(());
        }
        let manual = node.trigger() == Trigger::Manual && node.role() != Role::Start;
        let id = self.insert_visit(node, via, from, if manual { "pending" } else { "active" }, scope, meta)?;
        if !manual {
            self.activate(&id, node)?;
        }
        Ok(())
    }

    fn pass_now(&mut self, node: &Node, via: Option<&str>, from: Option<&str>, scope: Option<&str>, meta: Value) -> Result<()> {
        self.step()?;
        let id = self.insert_visit(node, via, from, "active", scope, meta)?;
        let visit = self.visit(&id)?;
        self.finish_work(&visit, node)
    }

    /// A parallel join holds each arrival as `waiting` until every incoming flow has delivered one.
    fn arrive_at_join(
        &mut self,
        node: &Node,
        via: Option<&str>,
        from: Option<&str>,
        incoming: &[&Edge],
        scope: Option<&str>,
    ) -> Result<()> {
        let id = self.insert_visit(node, via, from, "waiting", scope, json!({}))?;
        let mut stmt = self.ctx.tx.prepare(
            "SELECT id, via_edge_id FROM visits
             WHERE item_id = ?1 AND node_id = ?2 AND status = 'waiting' AND scope_id IS ?3 ORDER BY seq",
        )?;
        let waiting: Vec<(String, Option<String>)> = stmt
            .query_map(params![self.item.id, node.id, scope], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?;
        drop(stmt);
        let arrived: HashSet<&str> = waiting.iter().filter_map(|(_, e)| e.as_deref()).collect();
        if !incoming.iter().all(|e| arrived.contains(e.id.as_str())) {
            return Ok(());
        }
        let outs = self.graph.flow_out(&node.id);
        let at = now();
        let outcome = serde_json::to_string(&outs.iter().map(|e| e.id.as_str()).collect::<Vec<_>>())?;
        for (vid, _) in &waiting {
            self.ctx.tx.execute(
                "UPDATE visits SET status = 'closed', started_at = ?2, closed_at = ?2, started_by = 'automatic',
                                   close_actor = ?4, outcome = ?3 WHERE id = ?1",
                params![vid, at, outcome, ENGINE],
            )?;
        }
        for e in outs {
            let target = self.graph.node(&e.target).expect("flow_out only returns existing targets");
            self.enter(target, Some(&e.id), Some(&id), scope)?;
        }
        Ok(())
    }

    /// A complex join fires as soon as enough of its incoming paths have arrived; the paths of the
    /// same round that arrive afterwards are absorbed.
    fn arrive_at_complex(&mut self, node: &Node, via: Option<&str>, from: Option<&str>, scope: Option<&str>) -> Result<()> {
        if let Some(via) = via {
            let fired: Option<String> = self
                .ctx
                .tx
                .query_row(
                    "SELECT id FROM visits WHERE item_id = ?1 AND node_id = ?2 AND scope_id IS ?3
                       AND json_extract(meta, '$.absorb') IS NOT NULL ORDER BY seq DESC LIMIT 1",
                    params![self.item.id, node.id, scope],
                    |r| r.get(0),
                )
                .optional()?;
            if let Some(fired) = fired {
                let mut left: Vec<String> =
                    serde_json::from_value(self.visit(&fired)?.meta["absorb"].clone()).unwrap_or_default();
                if let Some(at) = left.iter().position(|e| e == via) {
                    left.remove(at);
                    set_meta(self.ctx, &fired, |m| {
                        m.insert("absorb".into(), json!(left));
                    })?;
                    let id = self.insert_visit(
                        node,
                        Some(via),
                        from,
                        "waiting",
                        scope,
                        json!({ "ended": "absorbed", "why": "The gate had already fired for this round." }),
                    )?;
                    self.ctx.tx.execute(
                        "UPDATE visits SET status = 'closed', started_at = ?2, closed_at = ?2, started_by = 'automatic', close_actor = ?3 WHERE id = ?1",
                        params![id, now(), ENGINE],
                    )?;
                    return Ok(());
                }
            }
        }
        self.insert_visit(node, via, from, "waiting", scope, json!({}))?;
        self.complex_try(node, scope, false).map(|_| ())
    }

    /// Fires a complex join when its activation rule holds (`last_call`: nothing more can arrive).
    fn complex_try(&mut self, node: &Node, scope: Option<&str>, last_call: bool) -> Result<bool> {
        let g = self.graph;
        let mut stmt = self.ctx.tx.prepare(
            "SELECT id, via_edge_id FROM visits
             WHERE item_id = ?1 AND node_id = ?2 AND status = 'waiting' AND scope_id IS ?3 ORDER BY seq",
        )?;
        let waiting: Vec<(String, Option<String>)> = stmt
            .query_map(params![self.item.id, node.id, scope], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?;
        drop(stmt);
        let Some((first, _)) = waiting.first() else { return Ok(false) };
        let incoming = g.flow_in(&node.id);
        let arrived: HashSet<&str> = waiting.iter().filter_map(|(_, e)| e.as_deref()).collect();
        let first_visit = self.visit(first)?;
        let enough = match (node.data.get("activation_count").and_then(Value::as_u64), node.data_str("activation_condition")) {
            (Some(count), _) => arrived.len() as u64 >= count,
            (None, "") => false,
            (None, condition) => {
                let mut vars = self.vars_at(&first_visit)?;
                vars.insert("arrived".into(), json!(arrived.len()));
                vars.insert("incoming".into(), json!(incoming.len()));
                crate::expr::test(condition, &vars).unwrap_or(false)
            }
        };
        if !(last_call || enough || arrived.len() >= incoming.len()) {
            return Ok(false);
        }
        let at = now();
        for (extra, _) in &waiting[1..] {
            self.ctx.tx.execute(
                "UPDATE visits SET status = 'closed', started_at = ?2, closed_at = ?2, started_by = 'automatic', close_actor = ?3 WHERE id = ?1",
                params![extra, at, ENGINE],
            )?;
        }
        self.ctx.tx.execute(
            "UPDATE visits SET status = 'active', started_at = ?2, started_by = 'automatic' WHERE id = ?1",
            params![first, at],
        )?;
        let absorb: Vec<&str> = if last_call {
            Vec::new()
        } else {
            incoming.iter().map(|e| e.id.as_str()).filter(|e| !arrived.contains(e)).collect()
        };
        set_meta(self.ctx, first, |m| {
            m.insert("absorb".into(), json!(absorb));
        })?;
        let joined = self.visit(first)?;
        self.leave(&joined, node, false)?;
        Ok(true)
    }

    /// A state has started: its boundary events begin to listen and its work goes to whoever performs it.
    fn activate(&mut self, visit_id: &str, node: &Node) -> Result<()> {
        let visit = self.visit(visit_id)?;
        if node.role() == Role::Action && !visit.is_instance() {
            self.arm_boundaries(&visit, node)?;
            self.gate_manifest(&visit.id, node)?;
        }
        let visit = self.visit(visit_id)?;
        self.begin_work(&visit, node)
    }

    fn begin_work(&mut self, visit: &Visit, node: &Node) -> Result<()> {
        // Variables of its own (data.input), worked out from what the state sees around it.
        // Each run of a multi-instance action works them out for itself, with its element in view.
        let inputs = node.input_mapping();
        if !inputs.is_empty() && node.multi_instance().is_some() == visit.is_instance() {
            let around = self.vars_at(visit)?;
            let mut own = Map::new();
            for (name, expression) in inputs {
                match crate::expr::evaluate(&expression, &around) {
                    Ok(value) => {
                        own.insert(name, value);
                    }
                    Err(problem) => {
                        return self.problem(
                            visit,
                            format!(
                                "The input '{name} = {expression}' of '{}' could not be worked out: {problem}.",
                                node.label()
                            ),
                        );
                    }
                }
            }
            set_meta(self.ctx, &visit.id, |m| {
                let locals = m.entry("locals").or_insert_with(|| json!({}));
                if let Some(locals) = locals.as_object_mut() {
                    locals.extend(own);
                }
            })?;
            let fresh = self.visit(&visit.id)?;
            return self.begin_mapped(&fresh, node);
        }
        self.begin_mapped(visit, node)
    }

    fn begin_mapped(&mut self, visit: &Visit, node: &Node) -> Result<()> {
        // The action of a loop with a progress check does not run again while the check pauses it.
        if !visit.is_instance() && node.progress().is_some() && !self.progress_entry(visit, node)? {
            return Ok(());
        }
        // An action that runs many times at once, or sends out items, has no single job the limit on
        // runs in a row could count. Its entries are counted instead.
        let repeats = node.multi_instance().is_some() || node.loop_spec().is_some() || node.called_process().is_some();
        if repeats && !visit.is_instance() && visit.meta.get("waived") != Some(&json!(true)) {
            let limit = node.run.as_ref().map(|r| r.max_runs()).unwrap_or(crate::model::DEFAULT_MAX_RUNS) as i64;
            let before: i64 = self.ctx.tx.query_row(
                "SELECT COUNT(*) FROM visits WHERE item_id = ?1 AND node_id = ?2 AND id != ?3
                   AND json_extract(meta, '$.instance') IS NULL AND entered_at >= ?4",
                params![self.item.id, node.id, visit.id, self.guard_since(&node.id)?],
                |r| r.get(0),
            )?;
            if before >= limit {
                return self.problem(
                    visit,
                    format!(
                        "'{}' already ran {before} times in a row for this item without anyone stepping in. \
                         Let the engine check again to run it once more, or close the state by hand.",
                        node.label()
                    ),
                );
            }
        }
        if !visit.is_instance() {
            if let Some(multi) = node.multi_instance() {
                return self.start_multi(visit, node, &multi);
            }
            if let Some(looped) = node.loop_spec() {
                return self.start_loop(visit, node, &looped);
            }
        }
        self.perform(visit, node)
    }

    /// One run of the state's work.
    fn perform(&mut self, visit: &Visit, node: &Node) -> Result<()> {
        let g = self.graph;
        // A start event that an item passes through does not wait for what would otherwise start it.
        let waits = node.role() != Role::Start;
        if g.is_scope(node) {
            let ad_hoc = node.is_ad_hoc();
            let declared = g.declared_variables(&node.id);
            set_meta(self.ctx, &visit.id, |m| {
                m.insert("scope".into(), json!(if ad_hoc { "adhoc" } else { "sub" }));
                own_variables(m, node, &declared);
            })?;
            self.arm_event_subs(Some(visit))?;
            if ad_hoc {
                return self.start_ad_hoc(visit, node);
            }
            for start in g.start_nodes_in(Some(&node.id)) {
                self.enter(start, None, Some(&visit.id), Some(&visit.id))?;
            }
            Ok(())
        } else if let Some(target) = node.called_process() {
            self.call(visit, node, target)
        } else if let Some(spec) = node.external() {
            self.request_external(visit, node, &spec)
        } else if let Some(spec) = node.run() {
            self.queue_command(visit, node, &spec)
        } else if let Some(spec) = node.timer().filter(|_| waits) {
            self.queue_timer(&visit.id, node, &spec, 0)
        } else if waits
            && ((node.is_multiple() && !node.throws())
                || node.waits_for_message().is_some()
                || node.waits_for_signal().is_some()
                || node.waits_for_condition().is_some())
        {
            self.arm(&visit.id, Some(visit), node, true)
        } else if node.role() == Role::GateEvent {
            for e in g.flow_out(&node.id) {
                if let Some(target) = g.node(&e.target) {
                    self.arm(&visit.id, Some(visit), target, false)?;
                }
            }
            Ok(())
        } else if node.throws() {
            self.throw(visit, node)
        } else if let Some(table) = node.decision() {
            match crate::decision::evaluate(table, &self.vars_at(visit)?) {
                Ok(result) => {
                    self.write_vars(Some(&visit.id), &Map::from_iter([(node.result_variable(), result)]))?;
                    self.finish_work(visit, node)
                }
                Err(problem) => self.problem(visit, format!("The decision of '{}' could not be made: {problem}.", node.label())),
            }
        } else if let Some(reference) = node.decision_ref() {
            // A decision of an imported DMN file.
            // A pinned item evaluates the DMN file bound when it was pinned, with what it imported then.
            let found = match &self.item.snapshot_id {
                Some(snapshot_id) => Some(crate::snapshot::decision(self.ctx.tx, snapshot_id, &self.item.process_id, &node.id)?),
                None => db::find_decision(self.ctx.tx, reference)?.map(|(_, model)| model),
            };
            let made = match found {
                Some(model) => crate::dmn::evaluate(&model, reference, &self.vars_at(visit)?),
                None => Err(format!(
                    "no imported DMN file holds a decision '{reference}'; import it (decision_import) and let the engine check again"
                )),
            };
            match made {
                Ok(result) => {
                    let result = map_decision_result(result, node.data_str("map_decision_result"));
                    self.write_vars(Some(&visit.id), &Map::from_iter([(node.result_variable(), result)]))?;
                    self.finish_work(visit, node)
                }
                Err(problem) => self.problem(visit, format!("The decision of '{}' could not be made: {problem}.", node.label())),
            }
        } else if let Some(expression) = node.feel_script() {
            // A script task in FEEL: one expression, worked out here.
            match crate::expr::evaluate(&format!("={}", expression.trim_start_matches('=')), &self.vars_at(visit)?) {
                Ok(value) => {
                    self.write_vars(Some(&visit.id), &Map::from_iter([(node.result_variable(), value)]))?;
                    self.finish_work(visit, node)
                }
                Err(problem) => {
                    self.problem(visit, format!("The script of '{}' could not be worked out: {problem}.", node.label()))
                }
            }
        } else if let Some(name) = node.sends_message() {
            self.send(visit, node, name)
        } else if !node.assignments().is_empty() {
            self.assign(visit, node)
        } else {
            self.leave(visit, node, false)
        }
    }

    /// Sends the message of a throw event or a send task, once this item has settled.
    fn send(&mut self, visit: &Visit, node: &Node, name: &str) -> Result<()> {
        if self.post(visit, node, name)? { self.finish_work(visit, node) } else { Ok(()) }
    }

    /// Queues a message for sending. `false` when it could not be, and the state says why.
    fn post(&mut self, visit: &Visit, node: &Node, name: &str) -> Result<bool> {
        let key = match crate::expr::render(node.data_str("correlation_key"), &self.names_at(visit)?) {
            Ok(key) => key,
            // Sending it without its key could reach the wrong item: a person has to look.
            Err(problem) => {
                self.problem(visit, format!("The correlation key of '{}' could not be worked out: {problem}.", node.label()))?;
                return Ok(false);
            }
        };
        let ttl = node.data.get("ttl").and_then(crate::model::parse_duration_seconds).unwrap_or(self.ctx.app.message_ttl);
        let Some(variables) = self.payload(visit, node)? else { return Ok(false) };
        self.deferred.push(Deferred::Message { name: name.to_string(), key, variables, from_visit: visit.id.clone(), ttl });
        Ok(true)
    }

    /// The variables a thrown message or signal carries (`data.payload`): `all` for everything
    /// the state sees, or names with the expressions that give them. Without it, none. `None`
    /// when one could not be worked out, and the state says why.
    fn payload(&mut self, visit: &Visit, node: &Node) -> Result<Option<Vars>> {
        let around = self.vars_at(visit)?;
        let wanted = match node.data.get("payload") {
            Some(Value::String(all)) if all.trim() == "all" => return Ok(Some(around)),
            Some(Value::Object(wanted)) => wanted,
            _ => return Ok(Some(Map::new())),
        };
        let mut carried = Map::new();
        for (name, expression) in wanted {
            let text = expression.as_str().map(str::to_string).unwrap_or_else(|| expression.to_string());
            match crate::expr::evaluate(&text, &around) {
                Ok(value) => {
                    carried.insert(name.clone(), value);
                }
                Err(problem) => {
                    let said =
                        format!("What '{}' carries as '{name} = {text}' could not be worked out: {problem}.", node.label());
                    self.problem(visit, said)?;
                    return Ok(None);
                }
            }
        }
        Ok(Some(carried))
    }

    /// An ad-hoc sub-process starts with the steps its `data.activate` names, or with none: its
    /// steps are started one by one from outside.
    fn start_ad_hoc(&mut self, visit: &Visit, node: &Node) -> Result<()> {
        let g = self.graph;
        let wanted = node.data_str("activate");
        if wanted.is_empty() {
            return Ok(());
        }
        let ids: Vec<String> = match crate::expr::evaluate(wanted, &self.vars_at(visit)?) {
            Ok(Value::Array(list)) => list.iter().filter_map(|v| v.as_str().map(str::to_string)).collect(),
            Ok(Value::String(one)) => vec![one],
            Ok(other) => {
                return self.problem(
                    visit,
                    format!("'{wanted}' should name the steps to start in '{}', but gives {other}.", node.label()),
                );
            }
            Err(problem) => {
                return self
                    .problem(visit, format!("The steps to start in '{}' could not be worked out: {problem}.", node.label()));
            }
        };
        let steps = g.ad_hoc_steps(&node.id);
        for id in ids {
            match steps.iter().find(|n| n.id == id || n.name.eq_ignore_ascii_case(&id)) {
                Some(step) => self.enter(step, None, Some(&visit.id), Some(&visit.id))?,
                None => return self.problem(visit, format!("'{id}' is not a step of '{}' that can be started.", node.label())),
            }
        }
        Ok(())
    }

    // ------------------------------------------------------------- leaving

    /// The way forward when it needs no person: `None` means the state waits for one.
    fn way(&self, node: &Node, work_done: bool, vars: &Vars, verdicts: Option<&Vars>) -> Option<Vec<&'a Edge>> {
        let outs = self.graph.flow_out(&node.id);
        if node.role() == Role::GateParallel || outs.len() <= 1 {
            return (work_done || self.graph.auto_completes(node)).then_some(outs);
        }
        if node.splits_all() {
            // BPMN's implicit split: every flow without a condition, and every one whose condition holds.
            return (work_done || self.graph.auto_completes(node)).then(|| split_all(&outs, vars, verdicts)).flatten();
        }
        // Conditions pick the way out of a gate as soon as it is reached. Out of an action or an event
        // they pick it only once its work is done: a manual action still waits for its person.
        let ready = work_done || (node.role().is_gate() && node.role() != Role::GateEvent) || self.graph.auto_completes(node);
        if !ready || !self.graph.decides(node) {
            return None;
        }
        decide(node.role(), &outs, vars, verdicts).ok()
    }

    /// Conditions in a scripting language are evaluated by a worker before the way out can be
    /// picked. `true` when the state waits for that: a job was queued just now, or one is under
    /// way, or one failed and a person has to look.
    fn ask_worker(&mut self, visit: &Visit, node: &Node, work_done: bool) -> Result<bool> {
        let g = self.graph;
        let outs = g.flow_out(&node.id);
        let scripted: Vec<&Edge> = outs.iter().copied().filter(|e| e.scripted()).collect();
        let ready = work_done || (node.role().is_gate() && node.role() != Role::GateEvent) || g.auto_completes(node);
        let chooses = outs.len() > 1 && node.role() != Role::GateParallel && (g.decides(node) || node.splits_all());
        if scripted.is_empty() || !ready || !chooses || visit.meta.get("verdicts").is_some() {
            return Ok(false);
        }
        let asked: Vec<Job> = db::jobs_where(self.ctx.tx, "visit_id = ?1", &visit.id)?
            .into_iter()
            .filter(|j| j.spec["conditions"] == json!(true) && j.spec.get("asks").is_none())
            .filter(|j| matches!(j.status.as_str(), "queued" | "running" | "failed"))
            .collect();
        if !asked.is_empty() {
            return Ok(true);
        }
        let Some(spec) = self.conditions_spec(visit, &scripted, work_done) else {
            return Ok(false); // a language nobody evaluates: the state says so and waits for a person
        };
        // A loop that keeps coming back here with nobody stepping in is stopped like one of commands:
        // the next job is not started, and says why.
        let (asked_before, streak): (i64, i64) = self.ctx.tx.query_row(
            "SELECT COUNT(*), COALESCE(SUM(created_at >= ?3), 0) FROM jobs
             WHERE item_id = ?1 AND node_id = ?2 AND json_extract(spec, '$.conditions') IS NOT NULL
               AND json_extract(spec, '$.asks') IS NULL",
            params![self.item.id, node.id, self.guard_since(&node.id)?],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        let stopped = streak >= crate::model::DEFAULT_MAX_RUNS as i64;
        let error = if stopped {
            format!(
                "The conditions of '{}' were already evaluated {streak} times in a row for this item without anyone stepping in. \
                 Retry to evaluate them once more, or pick the outcome by hand.",
                node.label()
            )
        } else {
            String::new()
        };
        self.queue_conditions(&visit.id, node, &spec, asked_before + 1, stopped.then_some(error.as_str()))?;
        Ok(true)
    }

    /// Queues the job that evaluates conditions. `stopped`: it is not started, and says why.
    fn queue_conditions(&mut self, holder: &str, node: &Node, spec: &Value, run: i64, stopped: Option<&str>) -> Result<()> {
        let at = now();
        self.ctx.tx.execute(
            "INSERT INTO jobs (id, item_id, process_id, visit_id, node_id, node_name, kind, pool, spec, status, run,
                               max_attempts, created_at, finished_at, error)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, 'command', ?7, ?8, ?9, ?10, 1, ?11, ?12, ?13)",
            params![
                new_id("job"),
                self.item.id,
                self.item.process_id,
                holder,
                node.id,
                node.label(),
                crate::model::DEFAULT_POOL,
                spec.to_string(),
                if stopped.is_some() { "failed" } else { "queued" },
                run,
                at,
                stopped.map(|_| &at),
                stopped.unwrap_or_default()
            ],
        )?;
        Ok(())
    }

    /// The job that evaluates the scripted conditions of a state's outgoing flows. `None` when
    /// they are in a language nobody evaluates, or in more than one.
    fn conditions_spec(&self, visit: &Visit, scripted: &[&Edge], after_work: bool) -> Option<Value> {
        let language = scripted.first()?.language();
        if scripted.iter().any(|e| e.language() != language) {
            return None;
        }
        let conditions: Vars = scripted.iter().map(|e| (e.id.clone(), json!(e.condition))).collect();
        let mut spec = conditions_job(&language, conditions)?;
        spec["after_work"] = json!(after_work);
        if let Ok(locals) = self.locals_at(visit)
            && !locals.is_empty()
        {
            spec["locals"] = Value::Object(locals);
        }
        Some(spec)
    }

    /// Whether a condition of the state itself holds: `what` names it (`loop`, `completion`, or
    /// `event:<definition>`), and `moment` what it is asked about (which run, which values).
    /// One in Tracegate's language or FEEL is worked out here from `vars`. One in a scripting
    /// language is put to a worker, with `extra` on top of what the state sees; until the answer
    /// for this very moment is in, it is `Awaited`, and the answer brings the item back here.
    #[allow(clippy::too_many_arguments)]
    fn own_condition(
        &mut self,
        holder: Option<&Visit>,
        node: &Node,
        what: &str,
        moment: &str,
        text: &str,
        language: &str,
        vars: &Vars,
        extra: Option<&Vars>,
    ) -> Result<Answer> {
        match language {
            "" => return Ok(Answer::Is(crate::expr::test(text, vars))),
            "feel" => return Ok(Answer::Is(crate::expr::test(&format!("={}", text.trim().trim_start_matches('=')), vars))),
            _ => {}
        }
        let conditions = Map::from_iter([(what.to_string(), json!(text))]);
        let Some(mut spec) = conditions_job(language, conditions) else {
            return Ok(Answer::Is(Err(format!(
                "conditions written in '{language}' are not evaluated (javascript, python and groovy are)"
            ))));
        };
        let holder_id = holder.map(|v| v.id.as_str()).unwrap_or_default();
        let asked: Vec<Job> =
            db::jobs_where(self.ctx.tx, "item_id = ?1 AND json_extract(spec, '$.asks') IS NOT NULL", &self.item.id)?
                .into_iter()
                .filter(|j| j.visit_id == holder_id && j.node_id == node.id && j.spec["asks"] == json!(what))
                .collect();
        if let Some(last) = asked.last() {
            let current = last.spec["moment"] == json!(moment);
            match last.status.as_str() {
                // An answer under way is waited for, even one for an earlier moment: it is asked anew when it is in.
                "queued" | "running" => return Ok(Answer::Awaited),
                "succeeded" if current => {
                    return Ok(Answer::Is(match last.output.get(what) {
                        Some(Value::Bool(verdict)) => Ok(*verdict),
                        Some(other) => Err(format!("a worker evaluated it and reported {other}, not true or false")),
                        None => Err("a worker evaluated it and reported nothing".into()),
                    }));
                }
                // It could not be evaluated, or a person stopped it: they look at the job and retry
                // it. It is not asked again behind their back.
                "failed" | "cancelled" if current => return Ok(Answer::Awaited),
                _ => {}
            }
        }
        spec["asks"] = json!(what);
        spec["moment"] = json!(moment);
        let mut locals = match holder {
            Some(v) => self.locals_at(v)?,
            None => Map::new(),
        };
        if let Some(extra) = extra {
            locals.extend(extra.clone());
        }
        if !locals.is_empty() {
            spec["locals"] = Value::Object(locals);
        }
        self.queue_conditions(holder_id, node, &spec, asked.len() as i64 + 1, None)?;
        Ok(Answer::Awaited)
    }

    /// Whether a state that holds inner states waits for a worker's answer to a condition of its own.
    fn awaits_answer(&self, scope: &Visit) -> Result<bool> {
        if !self.graph.node(&scope.node_id).is_some_and(|n| n.asks_worker()) {
            return Ok(false);
        }
        // Its own question only: the condition of a boundary event on it is asked under the same
        // state, and one of those that cannot be evaluated is nothing the loop waits for.
        Ok(db::jobs_where(self.ctx.tx, "visit_id = ?1", &scope.id)?
            .iter()
            .rfind(|j| j.node_id == scope.node_id && matches!(j.spec["asks"].as_str(), Some("loop" | "completion")))
            .is_some_and(|j| matches!(j.status.as_str(), "queued" | "running" | "failed" | "cancelled")))
    }

    /// Closes the state when the engine knows where the item goes next.
    fn leave(&mut self, visit: &Visit, node: &Node, work_done: bool) -> Result<()> {
        if node.role() == Role::GateEvent && !work_done {
            return Ok(()); // it waits for one of its events
        }
        if self.ask_worker(visit, node, work_done)? {
            return Ok(());
        }
        let vars = self.vars_at(visit)?;
        match self.way(node, work_done, &vars, visit.meta.get("verdicts").and_then(Value::as_object)) {
            Some(chosen) => self.close(&visit.id, &chosen, ENGINE),
            None => Ok(()),
        }
    }

    /// The work of a state is done: it closes and the item moves on. One run of a multi-instance or
    /// loop action ends inside its action. A state with several ways out and nothing to choose
    /// between them stays open for a person.
    fn finish_work(&mut self, visit: &Visit, node: &Node) -> Result<()> {
        if !visit.is_instance() && self.gate_finish(&visit.id)? {
            return Ok(());
        }
        if let Err(problem) = self.hand_on(visit, node, None, true) {
            set_meta(self.ctx, &visit.id, |m| {
                m.insert("work_done".into(), json!(true));
            })?;
            return self.problem(visit, problem);
        }
        // One run of a loop's action that completed by itself: measured once, whatever retries it took.
        // A measurement that stops the loop holds the run here.
        if self.progress_mark(visit, node)? {
            return Ok(());
        }
        if visit.is_instance() {
            return self.close(&visit.id, &[], ENGINE);
        }
        if self.ask_worker(visit, node, true)? {
            return set_meta(self.ctx, &visit.id, |m| {
                m.insert("work_done".into(), json!(true));
            });
        }
        let vars = self.vars_at(visit)?;
        match self.way(node, true, &vars, visit.meta.get("verdicts").and_then(Value::as_object)) {
            Some(chosen) => self.close(&visit.id, &chosen, ENGINE),
            None => set_meta(self.ctx, &visit.id, |m| {
                m.remove("scope");
                m.insert("work_done".into(), json!(true));
            }),
        }
    }

    /// What a completed action hands on (data.output): worked out over what the action sees, or
    /// over `from` (the variables of the item a call activity sent out), and set where the action
    /// stands. Done once per state.
    ///
    /// Each run of a multi-instance action hands on by itself, into its own result; a loop hands
    /// on once, when it is over. `strict: false` (a person closes the state) leaves out what
    /// cannot be worked out instead of refusing.
    fn hand_on(&mut self, visit: &Visit, node: &Node, from: Option<&Vars>, strict: bool) -> std::result::Result<(), String> {
        let outputs = node.output_mapping();
        let per_run = node.multi_instance().is_some();
        if outputs.is_empty() || visit.meta.get("handed_on") == Some(&json!(true)) || per_run != visit.is_instance() {
            return Ok(());
        }
        // A call activity works its outputs out over what the called item ended with.
        let kept = visit.meta.get("child_variables").and_then(Value::as_object);
        let inside = match from.or(kept) {
            Some(vars) => vars.clone(),
            None => self.vars_at(visit).map_err(|e| e.to_string())?,
        };
        let mut set = Map::new();
        for (name, expression) in outputs {
            match crate::expr::evaluate(&expression, &inside) {
                Ok(value) => {
                    set.insert(name, value);
                }
                Err(_) if !strict => {}
                Err(problem) => {
                    return Err(format!(
                        "The output '{name} = {expression}' of '{}' could not be worked out: {problem}.",
                        node.label()
                    ));
                }
            }
        }
        if per_run {
            set_meta(self.ctx, &visit.id, |m| {
                let locals = m.entry("locals").or_insert_with(|| json!({}));
                if let Some(locals) = locals.as_object_mut() {
                    locals.extend(set);
                }
            })
            .map_err(|e| e.to_string())?;
        } else {
            self.write_vars(visit.scope_id.as_deref(), &set).map_err(|e| e.to_string())?;
        }
        set_meta(self.ctx, &visit.id, |m| {
            m.insert("handed_on".into(), json!(true));
        })
        .map_err(|e| e.to_string())
    }

    fn close(&mut self, visit_id: &str, chosen: &[&Edge], actor: &str) -> Result<()> {
        let ids: Vec<&str> = chosen.iter().map(|e| e.id.as_str()).collect();
        let label = chosen.iter().map(|e| e.name.as_str()).filter(|n| !n.is_empty()).collect::<Vec<_>>().join(", ");
        self.ctx.tx.execute(
            "UPDATE visits SET status = 'closed', closed_at = ?2, close_actor = ?3, outcome = ?4, outcome_label = ?5 WHERE id = ?1",
            params![visit_id, now(), actor, serde_json::to_string(&ids)?, label],
        )?;
        self.disarm(visit_id, "The state closed.")?;
        let (scope, node_id): (Option<String>, String) =
            self.ctx
                .tx
                .query_row("SELECT scope_id, node_id FROM visits WHERE id = ?1", [visit_id], |r| Ok((r.get(0)?, r.get(1)?)))?;
        // After an event-based gate the event has already happened: it is passed, not waited for again.
        let happened = self.graph.node(&node_id).is_some_and(|n| n.role() == Role::GateEvent);
        for e in chosen {
            let target = self.graph.node(&e.target).expect("flow_out only returns existing targets");
            if happened {
                self.pass_event(target, Some(&e.id), Some(visit_id), scope.as_deref())?;
            } else {
                self.enter(target, Some(&e.id), Some(visit_id), scope.as_deref())?;
            }
        }
        Ok(())
    }

    /// Stops whatever still listens or runs for a state: its jobs, timers and subscriptions.
    fn disarm(&mut self, visit_id: &str, why: &str) -> Result<()> {
        let at = now();
        self.ctx.tx.execute(
            &format!(
                "UPDATE jobs SET {}
                         status = 'cancelled', finished_at = ?2, token = NULL, lease_until = NULL, error = ?3
                 WHERE visit_id = ?1 AND status IN ('queued', 'running')",
                PROTECTED_IN_DOUBT.replace("{why}", "?3")
            ),
            params![visit_id, at, why],
        )?;
        close_stale_attempts(self.ctx)?;
        withdraw_requests(self.ctx, "visit_id", visit_id, why)?;
        self.ctx.tx.execute(
            "UPDATE subscriptions SET status = 'cancelled', closed_at = ?2 WHERE visit_id = ?1 AND status = 'open'",
            params![visit_id, at],
        )?;
        Ok(())
    }

    /// An external action: the request to the outside is made with the state, in the same
    /// transaction, once. Nothing here waits on it: no job, lease or time limit.
    fn request_external(&mut self, visit: &Visit, node: &Node, spec: &crate::model::ExternalSpec) -> Result<()> {
        let vars = self.vars_at(visit)?;
        let mut input = Map::new();
        for (name, expression) in &spec.input {
            match crate::expr::evaluate(expression, &vars) {
                Ok(value) => {
                    input.insert(name.clone(), value);
                }
                Err(problem) => {
                    return self.problem(
                        visit,
                        format!(
                            "The input '{name} = {expression}' of the request of '{}' could not be worked out: {problem}.",
                            node.label()
                        ),
                    );
                }
            }
        }
        let mut scope = vars.clone();
        scope.insert("item".into(), json!({ "id": self.item.id, "name": self.item.name, "ref": self.item.external_ref }));
        let claims = match crate::locks::resolve(&spec.resources, &spec.capacity, &scope) {
            Ok(claims) => claims,
            Err(problem) => {
                return self
                    .problem(visit, format!("What the request of '{}' needs cannot be worked out: {problem}.", node.label()));
            }
        };
        if let Some(problem) = crate::locks::impossible(self.ctx, &claims)? {
            return self.problem(visit, format!("The request of '{}' cannot be handed out: {problem}.", node.label()));
        }
        let definition_digest = match &self.item.snapshot_id {
            Some(id) => Some(crate::snapshot::manifest(self.ctx.tx, id)?.0),
            None => None,
        };
        let at = now();
        // One request per state: entering the same state again (after a restart, a retry of the
        // engine's own step) finds the one there is.
        self.ctx.tx.execute(
            "INSERT INTO external_requests (id, operation_id, item_id, process_id, visit_id, node_id, node_name, type, pool,
                                            input, contract, snapshot_id, definition_digest, created_at, updated_at, claims)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?14, ?15)
             ON CONFLICT(visit_id) DO NOTHING",
            params![
                new_id("ext"),
                new_id("op"),
                self.item.id,
                self.item.process_id,
                visit.id,
                node.id,
                node.label(),
                spec.kind.trim(),
                spec.pool(),
                Value::Object(input).to_string(),
                serde_json::to_string(&spec.result)?,
                self.item.snapshot_id,
                definition_digest,
                at,
                claims.to_string()
            ],
        )?;
        Ok(())
    }

    /// An external request was answered: its result is kept under the node's id and the state ends.
    fn external_answered(&mut self, visit_id: &str, result: Value) -> Result<()> {
        let visit = self.visit(visit_id)?;
        if visit.status != "active" {
            return Ok(());
        }
        if let Some(node) = self.graph.node(&visit.node_id) {
            self.store_result(&visit, node, result)?;
            self.finish_work(&visit, node)?;
        }
        self.reconsider()
    }

    /// Interrupts a state with everything inside it: inner states, jobs, subscriptions, called items.
    fn cancel_visit(&mut self, visit: &Visit, ended: &str, why: &str) -> Result<()> {
        let inner: Vec<Visit> = db::open_visits(self.ctx.tx, &self.item.id)?
            .into_iter()
            .filter(|v| v.scope_id.as_deref() == Some(visit.id.as_str()))
            .collect();
        for v in &inner {
            self.cancel_visit(v, ended, why)?;
        }
        self.disarm(&visit.id, why)?;
        let child = visit.meta_str("child_item");
        if !child.is_empty() {
            // The runs a stopped run called are stopped with it; otherwise they are cancelled.
            let outcome = if self.item.outcome == crate::pause::STOPPED { crate::pause::STOPPED } else { "cancelled" };
            self.deferred.push(Deferred::CancelItem { item_id: child.to_string(), why: why.to_string(), outcome });
        }
        let mut meta = db::load_visit(self.ctx.tx, &visit.id)?.meta;
        if let Some(m) = meta.as_object_mut() {
            m.insert("ended".into(), json!(ended));
            m.insert("why".into(), json!(why));
            m.remove("scope");
            m.remove("problem");
        }
        self.ctx.tx.execute(
            "UPDATE visits SET status = 'closed', closed_at = ?2, close_actor = ?3, meta = ?4 WHERE id = ?1 AND status != 'closed'",
            params![visit.id, now(), ENGINE, meta.to_string()],
        )?;
        Ok(())
    }

    // ------------------------------------------------- workers and timers

    fn queue_command(&mut self, visit: &Visit, node: &Node, spec: &RunSpec) -> Result<()> {
        let tx = self.ctx.tx;
        let runs: i64 = tx.query_row(
            "SELECT COUNT(*) FROM jobs WHERE item_id = ?1 AND node_id = ?2 AND kind = 'command'
               AND json_extract(spec, '$.conditions') IS NULL",
            params![self.item.id, node.id],
            |r| r.get(0),
        )?;
        // Runs of this action since a person (or an outside caller) last closed or started a state of
        // the item. The runs of a multi-instance or loop action are bounded by their list or their
        // own maximum, and do not count.
        let streak: i64 = if visit.is_instance() {
            0
        } else {
            tx.query_row(
                "SELECT COUNT(*) FROM jobs WHERE item_id = ?1 AND node_id = ?2 AND kind = 'command'
                   AND json_extract(spec, '$.instance') IS NULL AND json_extract(spec, '$.conditions') IS NULL
                   AND created_at >= ?3",
                params![self.item.id, node.id, self.guard_since(&node.id)?],
                |r| r.get(0),
            )?
        };
        let locals = self.locals_at(visit)?;
        let mut vars = self.item.vars().clone();
        vars.extend(locals.clone());
        let fallback = json!({ "command": spec.command, "allow_failure": spec.allow_failure });
        let script_of = Some(node);
        let prepared = render_spec(spec, self.item, &vars);
        let impossible = match &prepared {
            Ok(v) if v.get("claims").is_some() => crate::locks::impossible(self.ctx, &v["claims"])?,
            _ => None,
        };
        let (status, error, mut rendered) = match prepared {
            Err(problem) => ("failed", format!("The command could not be prepared: {problem}."), fallback),
            Ok(v) if impossible.is_some() => {
                ("failed", format!("The command cannot be handed out: {}.", impossible.clone().unwrap_or_default()), v)
            }
            Ok(v) if streak >= spec.max_runs() as i64 => (
                "failed",
                format!(
                    "'{}' already ran {streak} times in a row for this item without anyone stepping in. \
                     Retry to run it once more, or close the state by hand.",
                    node.label()
                ),
                v,
            ),
            Ok(v) => ("queued", String::new(), v),
        };
        add_script(&mut rendered, script_of);
        add_given(tx, &self.item.id, node, visit, &mut rendered)?;
        if !locals.is_empty() {
            rendered["locals"] = Value::Object(locals);
        }
        if visit.is_instance() {
            rendered["instance"] = json!(true);
        }
        let at = now();
        // A protected command keeps the variables it was queued with: every attempt, and a retry a
        // person authorizes, runs on exactly these, whatever the item's variables become.
        let (inputs, fingerprint) = if spec.protected {
            let inputs = Value::Object(vars.clone());
            let marked = crate::snapshot::canonical(&json!({ "spec": rendered, "inputs": inputs }));
            (Some(inputs.to_string()), Some(crate::snapshot::sha256_hex(marked.as_bytes())))
        } else {
            (None, None)
        };
        tx.execute(
            "INSERT INTO jobs (id, item_id, process_id, visit_id, node_id, node_name, kind, pool, spec, status, run,
                               max_attempts, created_at, finished_at, error, operation_id, requires, inputs, fingerprint)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, 'command', ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18)",
            params![
                new_id("job"),
                self.item.id,
                self.item.process_id,
                visit.id,
                node.id,
                node.label(),
                spec.pool(),
                rendered.to_string(),
                status,
                runs + 1,
                spec.retries as i64 + 1,
                at,
                (status == "failed").then_some(&at),
                error,
                new_id("op"),
                json!(requirements(&rendered)).to_string(),
                inputs,
                fingerprint
            ],
        )?;
        Ok(())
    }

    /// A timer for `node`: the state's own node, a boundary event on it, an event after its gate,
    /// or the start of an event sub-process (`holder`: the state it belongs to, empty for the top level).
    fn queue_timer(&mut self, holder: &str, node: &Node, spec: &TimerSpec, fired: u32) -> Result<()> {
        let cycle = match spec {
            TimerSpec::Cycle { repeat, every, .. } => json!({ "repeat": repeat, "every": every.to_json(), "fired": fired }),
            _ => Value::Null,
        };
        // A cron expression that names no moment to come never fires.
        match spec.first() {
            Some(due) => self.queue_timer_at(holder, node, due, cycle),
            None => Ok(()),
        }
    }

    fn queue_timer_at(&mut self, holder: &str, node: &Node, due: String, cycle: Value) -> Result<()> {
        self.ctx.tx.execute(
            "INSERT INTO jobs (id, item_id, process_id, visit_id, node_id, node_name, kind, pool, spec, status, due_at, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, 'timer', '', ?7, 'queued', ?8, ?9)",
            params![
                new_id("job"),
                self.item.id,
                self.item.process_id,
                holder,
                node.id,
                node.label(),
                json!({ "due": due, "cycle": cycle }).to_string(),
                due,
                now()
            ],
        )?;
        Ok(())
    }

    /// A repeating timer that keeps listening fires again one interval later, while repeats are left.
    fn rearm_cycle(&mut self, job: &Job, node: &Node) -> Result<()> {
        let cycle = &job.spec["cycle"];
        // A timer queued by an earlier version holds its interval as a number of seconds.
        let Some(every) = Every::from_json(&cycle["every"]) else { return Ok(()) };
        let fired = cycle["fired"].as_u64().unwrap_or(0) + 1;
        if cycle["repeat"].as_u64().is_some_and(|repeat| fired >= repeat) {
            return Ok(());
        }
        let Some(due) = every.after_due(job.spec["due"].as_str().unwrap_or_default()) else { return Ok(()) };
        self.queue_timer_at(
            &job.visit_id,
            node,
            due,
            json!({ "repeat": cycle["repeat"], "every": cycle["every"], "fired": fired }),
        )
    }

    /// Keeps a result where conditions can read it: under the node's id, or, for one run of a
    /// multi-instance action, with that run (the action gathers them when it completes).
    fn store_result(&mut self, visit: &Visit, node: &Node, result: Value) -> Result<()> {
        if !visit.is_instance() {
            self.gate_result(visit, node, &result)?;
        }
        if visit.meta["instance"]["of"] == json!("multi") {
            return set_meta(self.ctx, &visit.id, |m| {
                m.insert("result".into(), result);
            });
        }
        self.write_vars(Some(&visit.id), &Map::from_iter([(node.id.clone(), result)]))
    }

    /// A job ended well: a command finished, or a timer came due.
    fn job_done(&mut self, job: &Job, result: Option<Value>) -> Result<()> {
        let g = self.graph;
        if job.spec.get("asks").is_some() {
            // The answer to a condition of the state itself: `settle` looks at whoever asked.
            return self.reconsider();
        }
        if let Some(start) = g.node(&job.node_id).filter(|n| g.starts_event_sub(n)) {
            // The timer that starts an event sub-process.
            let scope = if job.visit_id.is_empty() { None } else { Some(self.visit(&job.visit_id)?) };
            if scope.as_ref().is_some_and(|v| v.status != "active") {
                return Ok(());
            }
            if keeps_listening(g, start) && !start.needs_all() {
                self.rearm_cycle(job, start)?;
            }
            self.happened(&job.visit_id, scope.as_ref(), start, &Map::new())?;
            return self.reconsider();
        }
        let visit = self.visit(&job.visit_id)?;
        if visit.status != "active" {
            return Ok(());
        }
        if job.node_id != visit.node_id {
            // The timer of a boundary event, or of an event after an event-based gate.
            if let Some(catcher) = g.node(&job.node_id) {
                if keeps_listening(g, catcher) && !catcher.needs_all() {
                    self.rearm_cycle(job, catcher)?;
                }
                self.happened(&visit.id, Some(&visit), catcher, &Map::new())?;
            }
        } else if let Some(node) = g.node(&visit.node_id) {
            if job.spec["conditions"] == json!(true) {
                // The verdicts are in: the way out is picked with them.
                if job.spec["after_work"] == json!(true) {
                    self.finish_work(&visit, node)?;
                } else {
                    self.leave(&visit, node, false)?;
                }
            } else if job.kind == "timer" {
                // Its own timer: one of several things it waits for, when it is a multiple event.
                self.happened(&visit.id, Some(&visit), node, &Map::new())?;
            } else {
                if let Some(result) = result {
                    self.store_result(&visit, node, result)?;
                }
                self.finish_work(&visit, node)?;
            }
        }
        self.reconsider()
    }

    // --------------------------------------------------------------- events

    fn arm_boundaries(&mut self, visit: &Visit, node: &Node) -> Result<()> {
        let g = self.graph;
        for boundary in g.boundary_events(&node.id) {
            self.arm(&visit.id, Some(visit), boundary, false)?;
        }
        Ok(())
    }

    /// The event sub-processes of a scope (`None`: of the top level) begin to listen for their start events.
    fn arm_event_subs(&mut self, scope: Option<&Visit>) -> Result<()> {
        let g = self.graph;
        let holder = scope.map(|v| v.id.clone()).unwrap_or_default();
        for (_, start) in g.event_subs(scope.map(|v| v.node_id.as_str())) {
            self.arm(&holder, scope, start, false)?;
        }
        Ok(())
    }

    /// Starts waiting for what `catcher` catches: a timer, a message, a signal or a condition.
    /// `holder`: the state it is waited for (empty: the item itself, at the top level).
    /// `own`: the state is the catching event itself. Errors, escalations and compensations are
    /// not waited for: whoever throws them looks for their catcher.
    fn arm(&mut self, holder: &str, visit: Option<&Visit>, catcher: &Node, own: bool) -> Result<()> {
        // A state that is tried again (after a problem) does not listen twice.
        if self.listening(holder, catcher)? > 0 {
            return Ok(());
        }
        let several = catcher.is_multiple();
        for (part, definition) in catcher.definitions().iter().enumerate() {
            self.arm_one(holder, visit, catcher, definition, own, several.then_some(part))?;
        }
        Ok(())
    }

    /// How many timers and subscriptions still wait for `catcher` on behalf of `holder`.
    fn listening(&self, holder: &str, catcher: &Node) -> Result<i64> {
        Ok(self.ctx.tx.query_row(
            "SELECT (SELECT COUNT(*) FROM jobs WHERE item_id = ?1 AND visit_id = ?2 AND node_id = ?3 AND kind = 'timer' AND status = 'queued')
                  + (SELECT COUNT(*) FROM subscriptions WHERE item_id = ?1 AND visit_id = ?2 AND node_id = ?3 AND status = 'open')",
            params![self.item.id, holder, catcher.id],
            |r| r.get(0),
        )?)
    }

    /// One of the things `catcher` waits for has happened and is no longer listened for. `true`
    /// when the catcher fires now: always, except for a parallel multiple event, which fires only
    /// once every one of its definitions has happened.
    fn caught(&self, holder: &str, catcher: &Node) -> Result<bool> {
        Ok(!catcher.needs_all() || self.listening(holder, catcher)? == 0)
    }

    /// Listens for one event definition of `catcher`.
    fn arm_one(
        &mut self,
        holder: &str,
        visit: Option<&Visit>,
        catcher: &Node,
        definition: &Node,
        own: bool,
        part: Option<usize>,
    ) -> Result<()> {
        if let Some(spec) = definition.timer() {
            return self.queue_timer(holder, catcher, &spec, 0);
        }
        // The subscription of a condition has no name of its own: it remembers which definition it is.
        let position = part.map(|p| p.to_string()).unwrap_or_default();
        let (kind, name) = if let Some(name) = definition.waits_for_message() {
            ("message", name)
        } else if let Some(name) = definition.waits_for_signal() {
            ("signal", name)
        } else if definition.waits_for_condition().is_some() {
            ("condition", position.as_str())
        } else {
            return Ok(());
        };
        let names = match visit {
            Some(v) => self.names_at(v)?,
            None => {
                let mut vars = self.item.vars().clone();
                vars.insert("item".into(), json!({ "id": self.item.id, "name": self.item.name, "ref": self.item.external_ref }));
                vars
            }
        };
        let key = match crate::expr::render(definition.data_str("correlation_key"), &names) {
            Ok(key) => key,
            Err(problem) => {
                let text = format!("The correlation key of '{}' could not be worked out: {problem}.", catcher.label());
                return match visit {
                    Some(v) if own => self.problem(v, text),
                    Some(v) => set_meta(self.ctx, &v.id, |m| {
                        m.insert("warning".into(), json!(text));
                    }),
                    None => {
                        tracing::warn!("item {}: {text} It does not listen.", self.item.id);
                        Ok(())
                    }
                };
            }
        };
        let id = new_id("sub");
        self.ctx.tx.execute(
            "INSERT INTO subscriptions (id, item_id, process_id, visit_id, node_id, node_name, kind, name, key, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
            params![
                id,
                self.item.id,
                self.item.process_id,
                holder,
                catcher.id,
                catcher.label(),
                kind,
                name,
                // For a condition the key remembers whether it held when last looked at.
                if kind == "message" { key } else { String::new() },
                now()
            ],
        )?;
        if kind == "message" {
            let kept: i64 = self.ctx.tx.query_row(
                "SELECT COUNT(*) FROM messages WHERE name = ?1 AND expires_at > ?2",
                params![name, now()],
                |r| r.get(0),
            )?;
            if kept > 0 {
                self.deferred.push(Deferred::Buffered { subscription: id });
            }
        }
        Ok(())
    }

    /// Looks at the conditions the item waits for. One that has become true fires; it fires again
    /// only after it has been false in between. `true` when something fired.
    fn check_conditions(&mut self) -> Result<bool> {
        let g = self.graph;
        let waiting = db::subscriptions_where(
            self.ctx.tx,
            "item_id = ?1 AND status = 'open' AND kind = 'condition'",
            &[self.item.id.as_str()],
        )?;
        let mut fired = false;
        for sub in waiting {
            let open: Option<String> = self
                .ctx
                .tx
                .query_row("SELECT key FROM subscriptions WHERE id = ?1 AND status = 'open'", [&sub.id], |r| r.get(0))
                .optional()?;
            let Some(last) = open else { continue }; // an earlier firing took it away
            let holder = if sub.visit_id.is_empty() { None } else { Some(self.visit(&sub.visit_id)?) };
            if holder.as_ref().is_some_and(|v| v.status != "active") {
                continue;
            }
            let Some(catcher) = g.node(&sub.node_id) else { continue };
            let definitions = catcher.definitions();
            let Some(condition) = definitions.get(sub.name.parse::<usize>().unwrap_or(0)).and_then(|d| d.waits_for_condition())
            else {
                continue;
            };
            let vars = match &holder {
                Some(v) => self.vars_at(v)?,
                None => self.item.vars().clone(),
            };
            let language = definitions[sub.name.parse::<usize>().unwrap_or(0)].condition_language();
            let moment = if crate::model::scripted_language(&language) { fingerprint(&vars) } else { String::new() };
            let what = format!("event:{}", sub.name);
            // Not yet decidable (a variable is not set) counts as not true.
            let holds = match self.own_condition(holder.as_ref(), catcher, &what, &moment, condition, &language, &vars, None)? {
                Answer::Is(verdict) => verdict.unwrap_or(false),
                Answer::Awaited => continue,
            };
            if holds == (last == "true") && !last.is_empty() {
                continue;
            }
            let (seq, steps) = (self.seq, self.steps);
            self.ctx.tx.execute_batch("SAVEPOINT condition")?;
            self.ctx.tx.execute(
                "UPDATE subscriptions SET key = ?2 WHERE id = ?1",
                params![sub.id, if holds { "true" } else { "false" }],
            )?;
            let mut tried = Ok(());
            if holds {
                let keeps = keeps_listening(g, catcher);
                if !keeps || catcher.needs_all() {
                    self.ctx.tx.execute(
                        "UPDATE subscriptions SET status = 'fired', closed_at = ?2 WHERE id = ?1",
                        params![sub.id, now()],
                    )?;
                }
                tried = self.happened(&sub.visit_id, holder.as_ref(), catcher, &Map::new());
            }
            match tried {
                Ok(()) => {
                    self.ctx.tx.execute_batch("RELEASE condition")?;
                    fired |= holds;
                }
                Err(problem) => {
                    self.ctx.tx.execute_batch("ROLLBACK TO condition; RELEASE condition")?;
                    (self.seq, self.steps) = (seq, steps);
                    tracing::warn!(
                        "item {}: the condition of '{}' holds, but the item could not move: {problem}",
                        self.item.id,
                        catcher.label()
                    );
                }
            }
        }
        Ok(fired)
    }

    /// What `catcher` listens for on behalf of `holder` (a state, or the item itself at the top
    /// level) has happened, and that listener is already taken away. The variables that came with
    /// it are kept; the catcher fires unless it is a parallel multiple event with more to wait for.
    fn happened(&mut self, holder_id: &str, holder: Option<&Visit>, catcher: &Node, variables: &Vars) -> Result<()> {
        let g = self.graph;
        let event_sub = g.starts_event_sub(catcher);
        if event_sub || holder.is_none() {
            self.write_vars(holder.map(|v| v.id.as_str()), variables)?;
        }
        if !self.caught(holder_id, catcher)? {
            // Not everything has happened yet: what came with this part is kept all the same.
            if let Some(visit) = holder.filter(|_| !event_sub) {
                self.write_vars(Some(&visit.id), variables)?;
            }
            return Ok(());
        }
        match (holder, event_sub) {
            (_, true) => self.fire_event_sub(holder, catcher)?,
            (Some(visit), false) => self.fire(visit, catcher, variables)?,
            (None, false) => {}
        }
        // A parallel multiple event that does not interrupt waits for all its definitions anew.
        if catcher.needs_all() && keeps_listening(g, catcher) {
            let still_open = match holder {
                Some(visit) => self.visit(&visit.id)?.status == "active",
                None => self.item.status == "in_progress",
            };
            if still_open {
                self.arm(holder_id, holder, catcher, false)?;
            }
        }
        Ok(())
    }

    /// Something `visit` was waiting for happened at `catcher`: its own event, a boundary event on
    /// it, or one of the events after its event-based gate.
    fn fire(&mut self, visit: &Visit, catcher: &Node, variables: &Vars) -> Result<()> {
        if visit.status == "closed" {
            return Ok(());
        }
        self.write_vars(Some(&visit.id), variables)?;
        let g = self.graph;
        let Some(node) = g.node(&visit.node_id) else { return Ok(()) };
        if catcher.id == node.id {
            if visit.status == "pending" {
                return Ok(()); // not started yet: nothing was listening
            }
            self.finish_work(visit, node)
        } else if catcher.role() == Role::Boundary && catcher.attached_to.as_deref() == Some(node.id.as_str()) {
            self.fire_boundary(visit, catcher)
        } else if node.role() == Role::GateEvent {
            let Some(edge) = g.flow_out(&node.id).into_iter().find(|e| e.target == catcher.id) else { return Ok(()) };
            if !node.waits_for_every_event() {
                return self.close(&visit.id, &[edge], ENGINE);
            }
            // A parallel event-based gate: each event goes its way when it happens, and the gate
            // is done when the last one has.
            self.pass_event(catcher, Some(&edge.id), Some(&visit.id), visit.scope_id.as_deref())?;
            let left: i64 = self.ctx.tx.query_row(
                "SELECT (SELECT COUNT(*) FROM jobs WHERE visit_id = ?1 AND kind = 'timer' AND status = 'queued')
                      + (SELECT COUNT(*) FROM subscriptions WHERE visit_id = ?1 AND status = 'open')",
                [&visit.id],
                |r| r.get(0),
            )?;
            if left == 0 { self.close(&visit.id, &[], ENGINE) } else { Ok(()) }
        } else {
            Ok(())
        }
    }

    fn fire_boundary(&mut self, host: &Visit, boundary: &Node) -> Result<()> {
        if boundary.event_type() == "cancel" {
            return self.cancel_transaction(host, &format!("Cancelled by '{}'.", boundary.label()));
        }
        if boundary.interrupting() {
            self.cancel_visit(host, "interrupted", &format!("Interrupted by '{}'.", boundary.label()))?;
        }
        self.pass_event(boundary, None, Some(&host.id), host.scope_id.as_deref())
    }

    /// The start event of an event sub-process happened while its scope (`None`: the item at the
    /// top level) is open. An interrupting one stops everything else in the scope and takes its
    /// place; the scope ends when the event sub-process does.
    fn fire_event_sub(&mut self, scope: Option<&Visit>, start: &Node) -> Result<()> {
        let g = self.graph;
        let Some(sub) = start.parent.as_deref().and_then(|p| g.node(p)) else { return Ok(()) };
        let scope = match scope {
            Some(v) => Some(self.visit(&v.id)?),
            None => None,
        };
        if scope.as_ref().is_some_and(|v| v.status == "closed") || (scope.is_none() && self.item.status != "in_progress") {
            return Ok(());
        }
        let scope_id = scope.as_ref().map(|v| v.id.clone());
        if starts_interrupting(start) {
            let why = format!("Interrupted by '{}'.", sub.label());
            for v in db::open_visits(self.ctx.tx, &self.item.id)? {
                if v.scope_id == scope_id {
                    self.cancel_visit(&v, "interrupted", &why)?;
                }
            }
            self.disarm_event_subs(scope.as_ref(), &why)?;
        }
        let mut meta = Map::from_iter([("scope".to_string(), json!("sub")), ("event_sub".to_string(), json!(true))]);
        own_variables(&mut meta, sub, &g.declared_variables(&sub.id));
        let id = self.insert_visit(sub, None, scope_id.as_deref(), "active", scope_id.as_deref(), Value::Object(meta))?;
        self.pass_event(start, None, Some(&id), Some(&id))
    }

    /// The event sub-processes of a scope stop listening.
    fn disarm_event_subs(&mut self, scope: Option<&Visit>, why: &str) -> Result<()> {
        let g = self.graph;
        let holder = scope.map(|v| v.id.clone()).unwrap_or_default();
        let at = now();
        for (_, start) in g.event_subs(scope.map(|v| v.node_id.as_str())) {
            self.ctx.tx.execute(
                &format!(
                    "UPDATE jobs SET {}
                             status = 'cancelled', finished_at = ?4, token = NULL, lease_until = NULL, error = ?5
                     WHERE item_id = ?1 AND visit_id = ?2 AND node_id = ?3 AND status IN ('queued', 'running')",
                    PROTECTED_IN_DOUBT.replace("{why}", "?5")
                ),
                params![self.item.id, holder, start.id, at, why],
            )?;
            self.ctx.tx.execute(
                "UPDATE subscriptions SET status = 'cancelled', closed_at = ?4
                 WHERE item_id = ?1 AND visit_id = ?2 AND node_id = ?3 AND status = 'open'",
                params![self.item.id, holder, start.id, at],
            )?;
        }
        Ok(())
    }

    /// Who catches `code`, looking from the state `start` outwards: at each level first the event
    /// sub-processes inside the scope, then the boundary events on it, and last the event
    /// sub-processes of the top level.
    fn find_catcher(&self, start: Option<String>, event_type: &str, code: &str) -> Result<Option<Catch<'a>>> {
        let g = self.graph;
        let pick = |candidates: Vec<&'a Node>| {
            candidates
                .into_iter()
                .filter_map(|b| b.catches(event_type, code).map(|named| (named, b)))
                .max_by_key(|(named, _)| *named)
                .map(|(_, b)| b)
        };
        let mut at = start;
        // The event sub-process the thrower is inside does not catch what it throws itself.
        let mut inside: Option<String> = None;
        loop {
            let visit = match &at {
                Some(id) => Some(self.visit(id)?),
                None => None,
            };
            let holds_subs = match &visit {
                Some(v) => v.status != "closed" && matches!(v.meta_str("scope"), "sub" | "adhoc"),
                None => true,
            };
            if holds_subs {
                let starts: Vec<&'a Node> = g
                    .event_subs(visit.as_ref().map(|v| v.node_id.as_str()))
                    .into_iter()
                    .filter(|(sub, _)| inside.as_deref() != Some(sub.id.as_str()))
                    .map(|(_, start)| start)
                    .collect();
                if let Some(found) = pick(starts) {
                    return Ok(Some(Catch::EventSub(visit, found)));
                }
            }
            let Some(visit) = visit else { return Ok(None) };
            if visit.status != "closed"
                && !visit.is_instance()
                && let Some(boundary) = pick(g.boundary_events(&visit.node_id))
            {
                return Ok(Some(Catch::Boundary(visit, boundary)));
            }
            inside = g.node(&visit.node_id).filter(|n| n.is_event_sub()).map(|n| n.id.clone());
            at = visit.scope_id;
        }
    }

    fn take(&mut self, catch: Catch<'a>) -> Result<()> {
        match catch {
            Catch::Boundary(host, boundary) => self.fire_boundary(&host, boundary),
            Catch::EventSub(scope, start) => self.fire_event_sub(scope.as_ref(), start),
        }
    }

    /// Ends the item where it is: every open state is interrupted.
    fn end_item(&mut self, outcome: &str, ended: &str, why: &str) -> Result<()> {
        self.item.outcome = outcome.to_string();
        let open = db::open_visits(self.ctx.tx, &self.item.id)?;
        if outcome == crate::pause::STOPPED {
            // Where a person cut the run off: what lay ahead of these steps was never done, and
            // the reports count it so (see `pause::cut_off`).
            let mut at: Vec<&str> = open.iter().map(|v| v.node_id.as_str()).collect();
            at.sort_unstable();
            at.dedup();
            if !self.item.metadata.is_object() {
                self.item.metadata = json!({});
            }
            self.item.metadata["stopped_at"] = json!(at);
            self.ctx
                .tx
                .execute("UPDATE items SET metadata = ?2 WHERE id = ?1", params![self.item.id, self.item.metadata.to_string()])?;
        }
        for v in open {
            self.cancel_visit(&v, ended, why)?;
        }
        Ok(())
    }

    /// An event that makes something happen: end events and intermediate throw events. One with
    /// several definitions throws them all: first its signals, messages and escalations, then the
    /// one that ends things its own way (an error, a cancellation, a compensation, ...), if any.
    fn throw(&mut self, visit: &Visit, node: &Node) -> Result<()> {
        if !node.is_multiple() {
            return self.throw_one(visit, node);
        }
        let (quiet, ending): (Vec<Node>, Vec<Node>) =
            node.definitions().into_iter().partition(|d| matches!(d.event_type(), "" | "signal" | "message" | "escalation"));
        for definition in &quiet {
            if !self.emit(visit, definition)? {
                return Ok(());
            }
        }
        match ending.first() {
            Some(last) => self.throw_one(visit, last),
            None => self.finish_work(visit, node),
        }
    }

    /// Throws a signal, a message or an escalation. `false` when the state does not go on from
    /// here: it has a problem, or an interrupting catcher closed it.
    fn emit(&mut self, visit: &Visit, node: &Node) -> Result<bool> {
        match node.event_type() {
            "signal" if !node.event_ref().is_empty() => {
                let Some(variables) = self.payload(visit, node)? else { return Ok(false) };
                self.deferred.push(Deferred::Signal { name: node.event_ref().to_string(), variables });
            }
            "message" if !node.event_ref().is_empty() => return self.post(visit, node, node.event_ref()),
            "escalation" => {
                match self.find_catcher(visit.scope_id.clone(), "escalation", node.event_ref())? {
                    Some(catch) => self.take(catch)?,
                    // Nothing here catches it: the state that called this item may.
                    None => {
                        if let (Some(parent_item), Some(parent_visit)) = (&self.item.parent_item_id, &self.item.parent_visit_id) {
                            self.deferred.push(Deferred::Escalated {
                                parent_item: parent_item.clone(),
                                parent_visit: parent_visit.clone(),
                                code: node.event_ref().to_string(),
                            });
                        }
                    }
                }
                // An interrupting catcher has just closed this state together with its sub-process.
                return Ok(self.visit(&visit.id)?.status != "closed");
            }
            _ => {}
        }
        Ok(true)
    }

    fn throw_one(&mut self, visit: &Visit, node: &Node) -> Result<()> {
        let g = self.graph;
        match node.event_type() {
            "signal" | "message" | "escalation" => {
                if self.emit(visit, node)? {
                    let now = self.visit(&visit.id)?;
                    self.finish_work(&now, node)?;
                }
                Ok(())
            }
            "error" if node.role() == Role::End => {
                self.close(&visit.id, &[], ENGINE)?;
                let code = node.event_ref();
                match self.find_catcher(visit.scope_id.clone(), "error", code)? {
                    Some(catch) => self.take(catch),
                    None => {
                        let why = format!("Ended by error '{code}' at '{}', which nothing caught.", node.label());
                        self.end_item(&format!("error:{code}"), "error", &why)
                    }
                }
            }
            "cancel" if node.role() == Role::End => {
                self.close(&visit.id, &[], ENGINE)?;
                // The transaction this end event sits in, looking outwards.
                let mut at = visit.scope_id.clone();
                while let Some(id) = at {
                    let scope = self.visit(&id)?;
                    if g.node(&scope.node_id).is_some_and(|n| n.is_transaction()) && scope.meta_str("scope") == "sub" {
                        return self.cancel_transaction(&scope, &format!("Cancelled by '{}'.", node.label()));
                    }
                    at = scope.scope_id;
                }
                Ok(())
            }
            "terminate" if node.role() == Role::End => {
                self.close(&visit.id, &[], ENGINE)?;
                let why = format!("Ended by '{}'.", node.label());
                for v in db::open_visits(self.ctx.tx, &self.item.id)? {
                    if v.scope_id == visit.scope_id {
                        self.cancel_visit(&v, "terminated", &why)?;
                    }
                }
                Ok(())
            }
            "compensation" => self.compensate(visit, node),
            "link" => match g.link_target(node) {
                Some(target) => {
                    self.close(&visit.id, &[], ENGINE)?;
                    self.pass_event(target, None, Some(&visit.id), visit.scope_id.as_deref())
                }
                None => self.problem(visit, format!("No link event named '{}' catches this one.", node.event_ref())),
            },
            _ => self.finish_work(visit, node),
        }
    }

    /// A script task: the engine sets variables itself.
    fn assign(&mut self, visit: &Visit, node: &Node) -> Result<()> {
        let mut vars = self.vars_at(visit)?;
        let mut set = Map::new();
        for (name, expression) in node.assignments() {
            match crate::expr::evaluate(&expression, &vars) {
                Ok(value) => {
                    vars.insert(name.clone(), value.clone());
                    set.insert(name, value);
                }
                Err(problem) => {
                    return self.problem(visit, format!("'{name} = {expression}' could not be worked out: {problem}."));
                }
            }
        }
        self.write_vars(Some(&visit.id), &set)?;
        self.finish_work(visit, node)
    }

    // --------------------------------------------------------- compensation

    /// The completed states under `scope` whose work can be undone: those with a compensation
    /// action or a compensation event sub-process of their own. A completed sub-process without
    /// either is looked into. Of a multi-instance or loop action, each completed run is undone
    /// by itself, with the variables that run had.
    fn compensables(&self, all: &[Visit], scope: Option<&str>, only: &str, out: &mut Vec<Visit>) {
        let g = self.graph;
        for v in all.iter().filter(|v| v.status == "closed" && v.scope_id.as_deref() == scope) {
            if v.meta.get("compensated") == Some(&json!(true)) || !v.meta_str("ended").is_empty() {
                continue;
            }
            if v.is_instance() {
                self.compensables(all, Some(&v.id), "", out);
                continue;
            }
            if !only.is_empty() && v.node_id != only {
                continue;
            }
            let own_handler = g.compensation_handler(&v.node_id).is_some()
                || g.event_subs(Some(&v.node_id)).iter().any(|(_, start)| start.event_type() == "compensation");
            if own_handler {
                let ran = |r: &&Visit| r.status == "closed" && r.is_instance() && r.scope_id.as_deref() == Some(v.id.as_str());
                let runs: Vec<&Visit> = all.iter().filter(ran).collect();
                if runs.is_empty() {
                    out.push(v.clone());
                }
                for run in runs {
                    if run.meta.get("compensated") != Some(&json!(true)) && run.meta_str("ended").is_empty() {
                        out.push(run.clone());
                    }
                }
            } else {
                self.compensables(all, Some(&v.id), "", out);
            }
        }
    }

    /// Queues the compensation of what was completed under `scope` on the state `on` (a throw
    /// event, or a transaction that is being cancelled): last completed first.
    fn queue_compensation(&mut self, on: &Visit, scope: Option<&str>, only: &str, cancelling: bool) -> Result<bool> {
        let all = db::item_visits(self.ctx.tx, &self.item.id)?;
        let mut done = Vec::new();
        self.compensables(&all, scope, only, &mut done);
        done.sort_by(|a, b| (&b.closed_at, b.seq).cmp(&(&a.closed_at, a.seq)));
        let queue: Vec<&str> = done.iter().map(|v| v.id.as_str()).collect();
        set_meta(self.ctx, &on.id, |m| {
            m.insert("scope".into(), json!("compensation"));
            m.insert("compensate".into(), json!(queue));
            if cancelling {
                m.insert("cancelling".into(), json!(true));
            }
        })?;
        self.compensate_next(&self.visit(&on.id)?)
    }

    /// Undoes what was completed in this scope: the compensation actions of the completed states
    /// run one after the other, last completed first. The throw event waits for them.
    fn compensate(&mut self, visit: &Visit, node: &Node) -> Result<()> {
        // Inside a compensation event sub-process, "this scope" is the sub-process being undone;
        // inside any other event sub-process, it is the scope that event sub-process belongs to.
        let scope = match &visit.scope_id {
            Some(id) => {
                let around = self.visit(id)?;
                match around.meta_str("compensates") {
                    "" if around.meta.get("event_sub") == Some(&json!(true)) => around.scope_id.clone(),
                    "" => Some(id.clone()),
                    undone => Some(undone.to_string()),
                }
            }
            None => None,
        };
        if !self.queue_compensation(visit, scope.as_deref(), node.data_str("activity"), false)? {
            let fresh = self.visit(&visit.id)?;
            return self.finish_work(&fresh, node);
        }
        Ok(())
    }

    /// Starts the next compensation action. `false` when none is left.
    fn compensate_next(&mut self, throw: &Visit) -> Result<bool> {
        let mut queue: Vec<String> = serde_json::from_value(throw.meta["compensate"].clone()).unwrap_or_default();
        let g = self.graph;
        while !queue.is_empty() {
            let undone = self.visit(&queue.remove(0))?;
            set_meta(self.ctx, &throw.id, |m| {
                m.insert("compensate".into(), json!(queue));
            })?;
            // The action that undoes sees what the undone state saw.
            let locals = self.locals_at(&undone)?;
            let own_sub = g.event_subs(Some(&undone.node_id)).into_iter().find(|(_, start)| start.event_type() == "compensation");
            if let Some(handler) = g.compensation_handler(&undone.node_id) {
                set_meta(self.ctx, &undone.id, |m| {
                    m.insert("compensated".into(), json!(true));
                })?;
                self.arrive_with(handler, None, Some(&undone.id), Some(&throw.id), false, Some(locals))?;
                return Ok(true);
            } else if let Some((sub, start)) = own_sub {
                set_meta(self.ctx, &undone.id, |m| {
                    m.insert("compensated".into(), json!(true));
                })?;
                let meta = json!({ "scope": "sub", "event_sub": true, "compensates": undone.id, "locals": locals });
                let id = self.insert_visit(sub, None, Some(&undone.id), "active", Some(&throw.id), meta)?;
                self.pass_event(start, None, Some(&id), Some(&id))?;
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// A transaction is cancelled: what still runs inside stops, what was completed inside is
    /// undone, and then the item leaves by the cancel boundary event.
    fn cancel_transaction(&mut self, transaction: &Visit, why: &str) -> Result<()> {
        let fresh = self.visit(&transaction.id)?;
        if fresh.status == "closed" || fresh.meta.get("cancelling") == Some(&json!(true)) {
            return Ok(());
        }
        for v in db::open_visits(self.ctx.tx, &self.item.id)? {
            if v.scope_id.as_deref() == Some(fresh.id.as_str()) {
                self.cancel_visit(&v, "cancelled", why)?;
            }
        }
        self.disarm_event_subs(Some(&fresh), why)?;
        if !self.queue_compensation(&fresh, Some(&fresh.id), "", true)? {
            self.transaction_cancelled(&fresh)?;
        }
        Ok(())
    }

    /// The work of a cancelled transaction has been undone.
    fn transaction_cancelled(&mut self, transaction: &Visit) -> Result<()> {
        let g = self.graph;
        // The boundary event sits on the action, not on one of its runs.
        let host = match (transaction.is_instance(), &transaction.scope_id) {
            (true, Some(body)) => self.visit(body)?,
            _ => self.visit(&transaction.id)?,
        };
        let boundary = g.boundary_events(&host.node_id).into_iter().find(|b| b.event_type() == "cancel");
        self.cancel_visit(&host, "cancelled", "The transaction was cancelled and its completed work undone.")?;
        match boundary {
            Some(boundary) => self.pass_event(boundary, None, Some(&host.id), host.scope_id.as_deref()),
            None => Ok(()),
        }
    }

    // ------------------------------------------- multi-instance and loops

    fn start_multi(&mut self, body: &Visit, node: &Node, multi: &MultiInstance) -> Result<()> {
        let vars = self.vars_at(body)?;
        let elements: Vec<Value> = match crate::expr::evaluate(&multi.collection, &vars) {
            Ok(Value::Array(list)) => list,
            Ok(Value::Number(n)) if n.as_f64().is_some_and(|n| n >= 0.0 && n.fract() == 0.0) => {
                (0..n.as_f64().unwrap_or(0.0) as usize).map(|i| json!(i)).collect()
            }
            Ok(other) => {
                return self.problem(
                    body,
                    format!("'{}' should give a list to run '{}' for, but gives {other}.", multi.collection, node.label()),
                );
            }
            Err(problem) => {
                return self.problem(body, format!("The list to run '{}' for could not be worked out: {problem}.", node.label()));
            }
        };
        if elements.len() > MAX_INSTANCES {
            return self
                .problem(body, format!("'{}' would run {} times; the limit is {MAX_INSTANCES}.", node.label(), elements.len()));
        }
        let total = elements.len();
        set_meta(self.ctx, &body.id, |m| {
            m.insert("scope".into(), json!("multi"));
            m.insert("multi".into(), json!({ "elements": elements, "next": 0, "total": total }));
        })?;
        let first = if multi.sequential { total.min(1) } else { total };
        for _ in 0..first {
            self.next_instance(&body.id, node, multi)?;
        }
        Ok(())
    }

    /// Starts the next run of a multi-instance action. `false` when every element has had its run.
    fn next_instance(&mut self, body_id: &str, node: &Node, multi: &MultiInstance) -> Result<bool> {
        let body = self.visit(body_id)?;
        let state = &body.meta["multi"];
        let (next, total) = (state["next"].as_u64().unwrap_or(0) as usize, state["total"].as_u64().unwrap_or(0) as usize);
        if next >= total {
            return Ok(false);
        }
        let element = state["elements"][next].clone();
        set_meta(self.ctx, body_id, |m| {
            m["multi"]["next"] = json!(next + 1);
        })?;
        let name = if multi.element.trim().is_empty() { "element" } else { multi.element.trim() };
        let mut locals = Map::new();
        locals.insert(name.to_string(), element.clone());
        locals.insert(format!("{name}_index"), json!(next));
        let meta = json!({ "instance": { "of": "multi", "index": next, "total": total, "element": element }, "locals": locals });
        let id = self.insert_visit(node, None, Some(body_id), "active", Some(body_id), meta)?;
        let instance = self.visit(&id)?;
        self.begin_work(&instance, node)?;
        Ok(true)
    }

    fn start_loop(&mut self, body: &Visit, node: &Node, looped: &LoopSpec) -> Result<()> {
        set_meta(self.ctx, &body.id, |m| {
            m.insert("scope".into(), json!("loop"));
            m.insert("loop".into(), json!({ "count": 0 }));
        })?;
        if looped.test_before {
            match self.loop_goes_on(body, node, looped, 0)? {
                Answer::Is(Ok(true)) => {}
                // Nothing inside: `settle` completes it, or comes back with the worker's answer.
                Answer::Is(Ok(false)) | Answer::Awaited => return Ok(()),
                Answer::Is(Err(problem)) => {
                    return self.problem(body, format!("The loop condition of '{}' cannot be decided: {problem}.", node.label()));
                }
            }
        }
        self.loop_run(&body.id, node, 0)
    }

    /// The loop condition, asked after `runs` runs.
    fn loop_goes_on(&mut self, body: &Visit, node: &Node, looped: &LoopSpec, runs: usize) -> Result<Answer> {
        let vars = self.vars_at(body)?;
        let language = crate::model::condition_language(&looped.language);
        self.own_condition(Some(body), node, "loop", &runs.to_string(), &looped.condition, &language, &vars, None)
    }

    fn loop_run(&mut self, body_id: &str, node: &Node, index: usize) -> Result<()> {
        let meta = json!({ "instance": { "of": "loop", "index": index }, "locals": { "loop_index": index } });
        let id = self.insert_visit(node, None, Some(body_id), "active", Some(body_id), meta)?;
        let instance = self.visit(&id)?;
        self.perform(&instance, node)
    }

    // ------------------------------------------------------- call activity

    fn call(&mut self, visit: &Visit, node: &Node, target: &str) -> Result<()> {
        let tx = self.ctx.tx;
        // A pinned item calls the process its snapshot bound when it was pinned, as pinned then.
        let process_id = match &self.item.snapshot_id {
            Some(snapshot_id) => {
                let bound = crate::snapshot::called(tx, snapshot_id, &self.item.process_id, &node.id)?;
                let exists: bool = tx.query_row("SELECT COUNT(*) > 0 FROM processes WHERE id = ?1", [&bound], |r| r.get(0))?;
                if !exists {
                    return self.problem(
                        visit,
                        format!(
                            "'{}' calls the pinned process '{bound}', which was deleted; the called item has nowhere to be kept.",
                            node.label()
                        ),
                    );
                }
                bound
            }
            None => match crate::snapshot::resolve_called(tx, &self.item.process_id, target)? {
                crate::snapshot::Called::Found(id) => id,
                crate::snapshot::Called::Missing => {
                    return self.problem(
                        visit,
                        format!("'{}' calls the process '{target}', which does not exist in this project (a process calls processes of its own project; templates cannot be called: create a process from the template).", node.label()),
                    );
                }
                crate::snapshot::Called::Ambiguous(n) => {
                    return self.problem(
                        visit,
                        format!("'{}' calls '{target}', but {n} processes have that name; use the id.", node.label()),
                    );
                }
            },
        };
        let mut depth = 0;
        let mut up = self.item.parent_item_id.clone();
        while let Some(id) = up {
            depth += 1;
            if depth >= MAX_CALL_DEPTH {
                return self.problem(
                    visit,
                    format!(
                        "'{}' would be call number {depth} inside another; processes seem to call each other in a circle.",
                        node.label()
                    ),
                );
            }
            up = tx.query_row("SELECT parent_item_id FROM items WHERE id = ?1", [&id], |r| r.get(0)).optional()?.flatten();
        }
        let suffix = match visit.meta["instance"]["index"].as_u64() {
            Some(i) => format!(" #{}", i + 1),
            None => String::new(),
        };
        let child_id = new_id("itm");
        let at = now();
        // With an input mapping the called item gets what the mapping names (and the element of
        // its run); without one, a copy of everything the state sees. `data.input_all` says
        // otherwise: everything and the inputs, or the inputs alone even when there are none.
        let given = Value::Object(if node.hands_all() { self.vars_at(visit)? } else { self.locals_at(visit)? });
        tx.execute(
            "INSERT INTO items (id, process_id, name, description, external_ref, metadata, status, created_at, updated_at,
                                variables, parent_item_id, parent_visit_id, snapshot_id, campaign_id)
             VALUES (?1, ?2, ?3, ?4, ?5, ?10, 'not_started', ?6, ?6, ?7, ?8, ?9, ?11, ?12)",
            params![
                child_id,
                process_id,
                format!("{} / {}{suffix}", self.item.name, node.label()),
                format!("Called by '{}' of item '{}'.", node.label(), self.item.name),
                self.item.external_ref,
                at,
                given.to_string(),
                self.item.id,
                visit.id,
                // What it was given, so that only what it changed is handed back.
                json!({ "called_with": given }).to_string(),
                // A pinned item's called items run on the same snapshot.
                self.item.snapshot_id,
                // and are part of the same campaign.
                self.item.campaign_id
            ],
        )?;
        set_meta(self.ctx, &visit.id, |m| {
            m.insert("child_item".into(), json!(child_id));
        })?;
        self.deferred.push(Deferred::StartChild { item_id: child_id });
        Ok(())
    }

    /// The item a call activity sent out has ended.
    fn child_ended(&mut self, visit_id: &str, child_item: &str, outcome: &str, variables: Vars, all: &Vars) -> Result<()> {
        let visit = self.visit(visit_id)?;
        if visit.status != "active" || visit.meta_str("child_item") != child_item {
            return Ok(());
        }
        let g = self.graph;
        let Some(node) = g.node(&visit.node_id) else { return Ok(()) };
        let result = json!({ "ok": outcome.is_empty(), "item_id": child_item, "outcome": outcome, "variables": &variables });
        self.store_result(&visit, node, result)?;
        if let Some(code) = outcome.strip_prefix("error:") {
            return match self.find_catcher(Some(visit.id.clone()), "error", code)? {
                Some(catch) => self.take(catch),
                None => {
                    self.problem(&visit, format!("The called process ended with error '{code}', which nothing here catches."))
                }
            };
        }
        if !outcome.is_empty() {
            return self.problem(&visit, format!("The called item did not finish: it was {outcome}."));
        }
        if node.takes_all() {
            // What the called item set or changed comes back under the same names.
            self.write_vars(Some(&visit.id), &variables)?;
        }
        // An output mapping is worked out over the variables the called item ended with. They are
        // kept with the state, so that another try after a problem has them too.
        if !node.output_mapping().is_empty() {
            set_meta(self.ctx, &visit.id, |m| {
                m.insert("child_variables".into(), Value::Object(all.clone()));
            })?;
        }
        let visit = self.visit(&visit.id)?;
        self.finish_work(&visit, node)?;
        self.reconsider()
    }

    // --------------------------------------------------------------- settle

    /// A state holding inner states has none left: it completes, or starts its next run.
    fn scope_done(&mut self, scope: &Visit) -> Result<()> {
        let g = self.graph;
        let Some(node) = g.node(&scope.node_id) else {
            return set_meta(self.ctx, &scope.id, |m| {
                m.remove("scope");
            });
        };
        match scope.meta_str("scope") {
            "multi" => {
                let multi = node.multi_instance().unwrap_or_default();
                let more = scope.meta["multi"]["next"].as_u64() < scope.meta["multi"]["total"].as_u64();
                if multi.sequential && more {
                    match self.multi_complete(scope, &multi)? {
                        None => return Ok(()), // a worker is asked; its answer brings the item back here
                        Some(false) if self.next_instance(&scope.id, node, &multi)? => return Ok(()),
                        _ => {}
                    }
                }
                // Gather what the runs reported, in the order of the list.
                let mut runs: Vec<Visit> = db::item_visits(self.ctx.tx, &self.item.id)?
                    .into_iter()
                    .filter(|v| v.scope_id.as_deref() == Some(scope.id.as_str()) && v.is_instance())
                    .collect();
                runs.sort_by_key(|v| v.meta["instance"]["index"].as_u64());
                // A run reports the result of its command or called item; a run with inner steps
                // reports what was set inside it.
                let name = if multi.element.trim().is_empty() { "element" } else { multi.element.trim() };
                let index = format!("{name}_index");
                let results: Vec<Value> = runs
                    .iter()
                    .map(|v| {
                        let own: Vars = v
                            .meta
                            .get("locals")
                            .and_then(Value::as_object)
                            .map(|l| {
                                l.iter()
                                    .filter(|(k, _)| *k != name && **k != index)
                                    .map(|(k, v)| (k.clone(), v.clone()))
                                    .collect()
                            })
                            .unwrap_or_default();
                        match v.meta.get("result") {
                            Some(Value::Object(result)) => {
                                let mut both = own;
                                both.extend(result.clone());
                                Value::Object(both)
                            }
                            Some(other) => other.clone(),
                            None if own.is_empty() => Value::Null,
                            None => Value::Object(own),
                        }
                    })
                    .collect();
                let finished = runs.iter().filter(|v| v.meta_str("ended").is_empty()).count();
                let fine = |r: &Value| {
                    r["ok"] != json!(false) && r.as_object().is_none_or(|o| o.values().all(|v| v["ok"] != json!(false)))
                };
                let ok = results.iter().all(fine);
                let gathered = json!({ "ok": ok, "count": finished, "results": results });
                self.write_vars(Some(&scope.id), &Map::from_iter([(node.id.clone(), gathered)]))?;
                let scope = self.visit(&scope.id)?;
                self.finish_work(&scope, node)
            }
            "loop" => {
                let looped = node.loop_spec().unwrap_or_default();
                let count = db::item_visits(self.ctx.tx, &self.item.id)?
                    .iter()
                    .filter(|v| v.scope_id.as_deref() == Some(scope.id.as_str()) && v.is_instance())
                    .count();
                if count == 0 && !looped.test_before {
                    return self.finish_work(scope, node);
                }
                set_meta(self.ctx, &scope.id, |m| {
                    m["loop"]["count"] = json!(count);
                })?;
                let max = if looped.max == 0 { DEFAULT_LOOP_MAX } else { looped.max } as usize;
                // Before the first run this is the check that came first: it was false, or a worker
                // was asked and has answered now.
                match self.loop_goes_on(scope, node, &looped, count)? {
                    Answer::Awaited => Ok(()),
                    Answer::Is(Ok(true)) if count < max => self.loop_run(&scope.id, node, count),
                    Answer::Is(Ok(_)) => self.finish_work(scope, node),
                    Answer::Is(Err(problem)) => {
                        self.problem(scope, format!("The loop condition of '{}' cannot be decided: {problem}.", node.label()))
                    }
                }
            }
            "compensation" => {
                if self.compensate_next(scope)? {
                    return Ok(());
                }
                if scope.meta.get("cancelling") == Some(&json!(true)) {
                    return self.transaction_cancelled(scope);
                }
                self.finish_work(scope, node)
            }
            _ => self.finish_work(scope, node),
        }
    }

    /// Whether the completion condition of a multi-instance action says the rest need not run.
    /// `None` while a worker is asked.
    fn multi_complete(&mut self, body: &Visit, multi: &MultiInstance) -> Result<Option<bool>> {
        let Some(node) = self.graph.node(&body.node_id).filter(|_| !multi.completion_condition.trim().is_empty()) else {
            return Ok(Some(false));
        };
        let runs: Vec<Visit> = db::item_visits(self.ctx.tx, &self.item.id)?
            .into_iter()
            .filter(|v| v.scope_id.as_deref() == Some(body.id.as_str()) && v.is_instance())
            .collect();
        let completed = runs.iter().filter(|v| v.status == "closed" && v.meta_str("ended").is_empty()).count();
        let closed = runs.iter().filter(|v| v.status == "closed").count();
        let instances = json!({ "completed": completed, "total": body.meta["multi"]["total"], "active": runs.len() - closed });
        let extra = Map::from_iter([("instances".to_string(), instances)]);
        let mut vars = self.vars_at(body)?;
        vars.extend(extra.clone());
        let language = crate::model::condition_language(&multi.completion_language);
        if crate::model::scripted_language(&language) && completed == 0 {
            return Ok(Some(false)); // it is looked at after a run, and none has ended yet
        }
        // Asked once per run that ended by itself: runs the answer cancels do not ask again.
        let (condition, moment) = (&multi.completion_condition, completed.to_string());
        Ok(match self.own_condition(Some(body), node, "completion", &moment, condition, &language, &vars, Some(&extra))? {
            Answer::Is(verdict) => Some(verdict.unwrap_or(false)),
            Answer::Awaited => None,
        })
    }

    /// Whether an item at `from` can still come to `to` along the flows.
    fn reaches(&self, from: &str, to: &str) -> bool {
        let g = self.graph;
        let mut seen: HashSet<&str> = HashSet::new();
        let mut stack: Vec<&str> = vec![from];
        while let Some(id) = stack.pop() {
            if !seen.insert(id) {
                continue;
            }
            let Some(node) = g.node(id) else { continue };
            let mut outs: Vec<&Edge> = g.flow_out(&node.id);
            for boundary in g.boundary_events(&node.id) {
                outs.extend(g.flow_out(&boundary.id));
            }
            for e in outs {
                if e.target == to {
                    return true;
                }
                stack.push(e.target.as_str());
            }
        }
        false
    }

    /// Brings the item to rest after a move: completes scopes with nothing left inside, fires
    /// inclusive joins nothing can reach any more, and completes the item when nothing is open.
    fn settle(&mut self) -> Result<()> {
        self.release()?;
        let g = self.graph;
        for _ in 0..MAX_AUTOMATIC_STEPS * 4 {
            let open = db::open_visits(self.ctx.tx, &self.item.id)?;
            let mut moved = false;
            for scope in open.iter().filter(|v| v.status == "active" && v.holds_inner()) {
                let inner: Vec<&Visit> = open.iter().filter(|v| v.scope_id.as_deref() == Some(scope.id.as_str())).collect();
                if self.awaits_answer(scope)? {
                    continue; // a worker is asked about its loop or its completion
                }
                if scope.meta_str("scope") == "adhoc" {
                    // An ad-hoc sub-process is complete when its completion condition says so, looked
                    // at after one of its steps ended. Without one, a person closes it.
                    let Some(node) = g.node(&scope.node_id) else { continue };
                    let condition = node.data_str("completion_condition");
                    let any_ended: i64 = self.ctx.tx.query_row(
                        "SELECT COUNT(*) FROM visits WHERE scope_id = ?1 AND status = 'closed'",
                        [&scope.id],
                        |r| r.get(0),
                    )?;
                    if condition.is_empty() || any_ended == 0 {
                        continue;
                    }
                    let language = crate::model::condition_language(node.data_str("completion_language"));
                    let vars = self.vars_at(scope)?;
                    // Asked once per step that ended by itself: steps the answer cancels do not ask again.
                    let by_itself: i64 = self.ctx.tx.query_row(
                        "SELECT COUNT(*) FROM visits WHERE scope_id = ?1 AND status = 'closed' AND json_extract(meta, '$.ended') IS NULL",
                        [&scope.id],
                        |r| r.get(0),
                    )?;
                    let moment = by_itself.to_string();
                    match self.own_condition(Some(scope), node, "completion", &moment, condition, &language, &vars, None)? {
                        Answer::Is(Ok(true)) => {}
                        _ => continue,
                    }
                    if inner.is_empty() {
                        self.scope_done(scope)?;
                    } else if node.data.get("cancel_remaining") != Some(&json!(false)) {
                        for v in inner {
                            self.cancel_visit(v, "cancelled", "The completion condition of the sub-process was met.")?;
                        }
                    } else {
                        continue;
                    }
                    moved = true;
                    break;
                }
                if inner.is_empty() {
                    self.scope_done(scope)?;
                    moved = true;
                    break;
                }
                if scope.meta_str("scope") == "multi"
                    && let Some(multi) = g.node(&scope.node_id).and_then(|n| n.multi_instance())
                    && self.multi_complete(scope, &multi)? == Some(true)
                {
                    // Enough runs are in: the rest are cancelled, and no further one is started.
                    set_meta(self.ctx, &scope.id, |m| {
                        m["multi"]["next"] = m["multi"]["total"].clone();
                    })?;
                    for v in inner {
                        self.cancel_visit(v, "cancelled", "The completion condition of the action was met.")?;
                    }
                    moved = true;
                    break;
                }
            }
            if moved {
                continue;
            }
            for waiting in open.iter().filter(|v| v.status == "waiting") {
                let Some(node) = g.node(&waiting.node_id).filter(|n| matches!(n.role(), Role::GateInclusive | Role::GateComplex))
                else {
                    continue;
                };
                let here = |v: &Visit| v.status == "waiting" && v.node_id == waiting.node_id && v.scope_id == waiting.scope_id;
                let more_coming = open
                    .iter()
                    .filter(|v| v.scope_id == waiting.scope_id && !here(v))
                    .any(|v| self.reaches(&v.node_id, &node.id));
                if more_coming {
                    continue;
                }
                if node.role() == Role::GateComplex {
                    if self.complex_try(node, waiting.scope_id.as_deref(), true)? {
                        moved = true;
                        break;
                    }
                    continue;
                }
                // Everything that can arrive has arrived: the arrivals merge into one state.
                let arrivals: Vec<&Visit> = open.iter().filter(|v| here(v)).collect();
                let at = now();
                for extra in &arrivals[1..] {
                    self.ctx.tx.execute(
                        "UPDATE visits SET status = 'closed', started_at = ?2, closed_at = ?2, started_by = 'automatic', close_actor = ?3 WHERE id = ?1",
                        params![extra.id, at, ENGINE],
                    )?;
                }
                self.ctx.tx.execute(
                    "UPDATE visits SET status = 'active', started_at = ?2, started_by = 'automatic' WHERE id = ?1",
                    params![arrivals[0].id, at],
                )?;
                let joined = self.visit(&arrivals[0].id)?;
                self.leave(&joined, node, false)?;
                moved = true;
                break;
            }
            if !moved && !self.check_conditions()? {
                break;
            }
        }

        let open: i64 = self.ctx.tx.query_row(
            "SELECT COUNT(*) FROM visits WHERE item_id = ?1 AND status != 'closed'",
            [&self.item.id],
            |r| r.get(0),
        )?;
        // Nothing is left open: the item completes, unless the proof it owes is missing on the way it
        // took (a path that ended where no end event looked at it). It then stays in progress, and says
        // why, until a revalidation proves what is missing.
        // A run a person stopped claims nothing: it ends as stopped, whatever it left unproven.
        let unproven = if open == 0 && self.item.status == "in_progress" && self.item.outcome != crate::pause::STOPPED {
            gates::completion_unproven(self.ctx, self.item, g)?
        } else {
            Vec::new()
        };
        if open == 0 && self.item.status == "in_progress" {
            let had = self.item.metadata.get("unfinished").is_some();
            if !self.item.metadata.is_object() {
                self.item.metadata = json!({});
            }
            if let Some(m) = self.item.metadata.as_object_mut() {
                if unproven.is_empty() {
                    m.remove("unfinished");
                } else {
                    m.insert("unfinished".into(), json!(unproven));
                }
            }
            if had || !unproven.is_empty() {
                self.ctx.tx.execute(
                    "UPDATE items SET metadata = ?2 WHERE id = ?1",
                    params![self.item.id, self.item.metadata.to_string()],
                )?;
            }
        }
        let at = now();
        let item = &mut *self.item;
        if open == 0 && item.status == "in_progress" && unproven.is_empty() {
            item.status = "completed".into();
            item.completed_at = Some(at.clone());
            crate::pause::run_ended(self.ctx.tx, &item.id)?;
            // Nothing listens for a completed item any more: the event sub-processes of the top level stop.
            self.ctx.tx.execute(
                &format!(
                    "UPDATE jobs SET {}
                             status = 'cancelled', finished_at = ?2, token = NULL, lease_until = NULL, error = 'The item was completed.'
                     WHERE item_id = ?1 AND status IN ('queued', 'running')",
                    PROTECTED_IN_DOUBT.replace("{why}", "'The item was completed while the protected command was running.'")
                ),
                params![item.id, at],
            )?;
            close_stale_attempts(self.ctx)?;
            withdraw_requests(self.ctx, "item_id", &item.id, "The item was completed.")?;
            self.ctx.tx.execute(
                "UPDATE subscriptions SET status = 'cancelled', closed_at = ?2 WHERE item_id = ?1 AND status = 'open'",
                params![item.id, at],
            )?;
            if let (Some(parent_item), Some(parent_visit)) = (item.parent_item_id.clone(), item.parent_visit_id.clone()) {
                // The caller gets back what this item added or changed, not the copy it was given:
                // otherwise a call inside a loop would nest its own earlier results ever deeper.
                let given = item.metadata.get("called_with").and_then(Value::as_object).cloned().unwrap_or_default();
                let variables: Vars =
                    item.vars().iter().filter(|(k, v)| given.get(*k) != Some(*v)).map(|(k, v)| (k.clone(), v.clone())).collect();
                self.deferred.push(Deferred::ChildEnded {
                    parent_item,
                    parent_visit,
                    child_item: item.id.clone(),
                    outcome: item.outcome.clone(),
                    variables,
                    all: item.vars().clone(),
                });
            }
        }
        item.updated_at = at;
        self.ctx.tx.execute(
            "UPDATE items SET status = ?2, started_at = ?3, completed_at = ?4, updated_at = ?5, outcome = ?6 WHERE id = ?1",
            params![item.id, item.status, item.started_at, item.completed_at, item.updated_at, item.outcome],
        )?;
        Ok(())
    }

    /// States that could not move earlier get another look, e.g. after a variable changed: gates and
    /// conditional events that could not be decided, and states stuck on a problem.
    fn reconsider(&mut self) -> Result<()> {
        let g = self.graph;
        let open: Vec<Visit> =
            db::open_visits(self.ctx.tx, &self.item.id)?.into_iter().filter(|v| v.status == "active").collect();
        for v in open {
            let Some(node) = g.node(&v.node_id) else { continue };
            let stuck = !v.meta_str("problem").is_empty();
            if v.holds_inner() && !stuck {
                continue;
            }
            // A conditional event that began to wait before conditions were watched this way (a store
            // from an earlier version) starts being watched now; one that is already watched is left alone.
            if node.role() == Role::Event && node.waits_for_condition().is_some() && !stuck {
                self.arm(&v.id, Some(&v), node, true)?;
                continue;
            }
            // An event with several definitions is done when its listeners say so, not when one timer of it rang.
            if node.is_multiple() && !node.throws() && !stuck {
                continue;
            }
            let jobs: Vec<Job> = db::jobs_where(self.ctx.tx, "visit_id = ?1", &v.id)?
                .into_iter()
                .filter(|j| j.node_id == v.node_id && j.spec.get("asks").is_none())
                .collect();
            if jobs.iter().any(|j| j.status != "succeeded") {
                continue; // its work is still queued, running, failed or was cancelled: not the engine's call
            }
            let work_done = !jobs.is_empty() || v.meta.get("work_done") == Some(&json!(true));
            if !stuck && !work_done && !g.decides(node) {
                continue;
            }
            // One state that cannot move must not hold back the others: its own problem stays on it.
            let (seq, steps) = (self.seq, self.steps);
            self.ctx.tx.execute_batch("SAVEPOINT reconsider")?;
            let tried = if stuck {
                // A person asked for another try: that is stepping in, so the limit on runs in a row is waived once.
                set_meta(self.ctx, &v.id, |m| {
                    m.remove("problem");
                    m.insert("waived".into(), json!(true));
                    m.insert("stepped_in".into(), json!(now()));
                })
                .and_then(|_| self.visit(&v.id))
                // Work that is done is not done again: only what follows it is tried anew.
                .and_then(|fresh| if work_done { self.finish_work(&fresh, node) } else { self.begin_work(&fresh, node) })
            } else if work_done {
                self.finish_work(&v, node)
            } else {
                self.leave(&v, node, false)
            };
            match tried {
                Ok(()) => {
                    self.ctx.tx.execute_batch("RELEASE reconsider")?;
                    for j in jobs.iter().filter(|j| !j.error.is_empty()) {
                        self.ctx.tx.execute("UPDATE jobs SET error = '' WHERE id = ?1", [&j.id])?;
                    }
                }
                Err(_) => {
                    self.ctx.tx.execute_batch("ROLLBACK TO reconsider; RELEASE reconsider")?;
                    (self.seq, self.steps) = (seq, steps);
                }
            }
        }
        Ok(())
    }

    /// Puts an item that an event created on the place that event names: a start event, a receive
    /// task that creates items, or an event after an event-based gate that does.
    fn begin_at(&mut self, start: &Start) -> Result<()> {
        let g = self.graph;
        let Some(node) = g.node(&start.node_id) else {
            return Err(AppError::invalid("the process no longer has the start this item was created for"));
        };
        self.item.status = "in_progress".into();
        self.item.started_at = Some(now());
        self.arm_event_subs(None)?;
        if let Some(gate) = start.gate.as_deref().and_then(|id| g.node(id)) {
            let id = self.insert_visit(gate, None, None, "active", None, json!({}))?;
            let visit = self.visit(&id)?;
            if gate.waits_for_every_event() {
                // Every event of the gate has come (they were remembered until the last one did):
                // each goes its way, and the gate is done.
                for e in g.flow_out(&gate.id) {
                    if let Some(event) = g.node(&e.target) {
                        self.pass_event(event, Some(&e.id), Some(&id), None)?;
                    }
                }
                return self.close(&id, &[], ENGINE);
            }
            return self.fire(&visit, node, &Map::new());
        }
        if node.needs_all() {
            // A parallel multiple start event: every one of its definitions has happened.
            let id = self.insert_visit(node, None, None, "active", None, json!({}))?;
            let visit = self.visit(&id)?;
            return self.finish_work(&visit, node);
        }
        if node.role() == Role::Start {
            self.enter(node, None, None, None)
        } else {
            // A receive task that creates items has had its message.
            self.pass_event(node, None, None, None)
        }
    }

    /// Puts the item on its start: every start node.
    fn begin(&mut self) -> Result<()> {
        let g = self.graph;
        let starts = g.start_nodes();
        if starts.is_empty() {
            return Err(AppError::invalid("the process has no start: add a start event or a state without incoming flow"));
        }
        self.item.status = "in_progress".into();
        self.item.started_at = Some(now());
        self.arm_event_subs(None)?;
        for node in starts {
            self.enter(node, None, None, None)?;
        }
        Ok(())
    }
}

/// Marks the state of a sub-process that begins: whether it keeps what is set inside it, and
/// the variables its data objects declare, which exist (empty) from its start.
fn own_variables(meta: &mut Vars, sub: &Node, declared: &[String]) {
    if sub.keeps_variables() {
        meta.insert("own_variables".into(), json!(true));
    }
    if !declared.is_empty()
        && let Some(locals) = meta.entry("locals").or_insert_with(|| json!({})).as_object_mut()
    {
        for name in declared {
            locals.entry(name.clone()).or_insert(Value::Null);
        }
    }
}

/// The job that has a worker evaluate conditions of a scripting language: each by a name, under
/// which the worker reports true or false. `None` for a language nobody evaluates.
fn conditions_job(language: &str, conditions: Vars) -> Option<Value> {
    let (script, file) = crate::model::conditions_script(language)?;
    Some(json!({
        "command": format!("{} \"$TG_SCRIPT\"", crate::model::script_interpreter(language)),
        "dir": null,
        "env": { "TG_CONDITIONS": Value::Object(conditions).to_string() },
        "timeout_seconds": 60.0,
        "allow_failure": false,
        "script": script,
        "script_file": file,
        "conditions": true,
    }))
}

/// Reshapes the result of a DMN decision the way other engines offer it (`data.map_decision_result`):
/// `singleEntry` (one value), `singleResult` (one object), `collectEntries` (a list of values),
/// `resultList` (a list of objects). Anything else leaves DMN's own shape.
fn map_decision_result(result: Value, how: &str) -> Value {
    let rows: Vec<Value> = match &result {
        Value::Null => Vec::new(),
        Value::Array(list) => list.clone(),
        one => vec![one.clone()],
    };
    let entry = |row: &Value| match row {
        // The entry of the first name, as when the result's names were always kept sorted.
        Value::Object(m) => m.iter().min_by(|a, b| a.0.cmp(b.0)).map(|(_, v)| v.clone()).unwrap_or(Value::Null),
        other => other.clone(),
    };
    let object = |row: &Value| match row {
        Value::Object(_) => row.clone(),
        other => json!({ "result": other }),
    };
    match how {
        "singleEntry" => rows.first().map(entry).unwrap_or(Value::Null),
        "singleResult" => rows.first().map(object).unwrap_or(Value::Null),
        "collectEntries" => Value::Array(rows.iter().map(entry).collect()),
        "resultList" => Value::Array(rows.iter().map(object).collect()),
        _ => result,
    }
}

/// BPMN's implicit split: the flows without a condition and those whose condition holds. `None`
/// when a condition cannot be decided or nothing would be taken: a person has to choose.
fn split_all<'g>(outs: &[&'g Edge], vars: &Vars, verdicts: Option<&Vars>) -> Option<Vec<&'g Edge>> {
    let mut chosen = Vec::new();
    for e in outs {
        if e.condition.is_empty() || holds(e, vars, verdicts).ok()? {
            chosen.push(*e);
        }
    }
    (!chosen.is_empty()).then_some(chosen)
}

/// A boundary event or the start of an event sub-process that does not interrupt goes on
/// listening after it fired; every other catcher has had its event.
fn keeps_listening(g: &Graph, catcher: &Node) -> bool {
    if g.starts_event_sub(catcher) {
        !starts_interrupting(catcher)
    } else {
        catcher.role() == Role::Boundary && !catcher.interrupting()
    }
}

/// Whether the start event of an event sub-process ends what else goes on in its scope. An
/// error always does.
fn starts_interrupting(start: &Node) -> bool {
    let definitions = start.definitions();
    definitions.iter().any(|d| d.event_type() == "error")
        || (start.interrupting() && !definitions.iter().any(|d| d.event_type() == "compensation"))
}

// ------------------------------------------------------- across several items

/// Runs `work` on one item and brings it to rest. What it causes elsewhere is added to `deferred`.
fn with_run<T>(ctx: &Ctx, item_id: &str, deferred: &mut Vec<Deferred>, work: impl FnOnce(&mut Run) -> Result<T>) -> Result<T> {
    let mut item = db::load_item(ctx.tx, item_id)?;
    let graph = crate::snapshot::graph_of_item(ctx.tx, &item)?;
    let mut run = Run::new(ctx, &graph, &mut item, deferred)?;
    let out = work(&mut run)?;
    run.settle()?;
    Ok(out)
}

/// Carries out what moving one item caused in others, until nothing is left.
fn drain(ctx: &Ctx, first: Vec<Deferred>) -> Result<()> {
    let mut queue: VecDeque<Deferred> = first.into();
    let mut done = 0;
    while let Some(next) = queue.pop_front() {
        done += 1;
        if done > MAX_FOLLOW_UPS {
            tracing::warn!("stopped following up after {MAX_FOLLOW_UPS} steps; items seem to trigger each other in a circle");
            break;
        }
        let mut more = Vec::new();
        let outcome = savepoint(ctx, "follow_up", || follow_up(ctx, &next, &mut more))?;
        match outcome {
            Ok(()) => queue.extend(more),
            // The other item could not take it. What happened here stands; the reason is noted where a person will see it.
            Err(problem) => match &next {
                Deferred::ChildEnded { parent_visit, .. } => {
                    set_meta(ctx, parent_visit, |m| {
                        m.insert(
                            "problem".into(),
                            json!(format!("The called item ended, but this item could not move on: {problem}")),
                        );
                    })?;
                }
                Deferred::StartChild { item_id } => {
                    let parent: Option<String> = ctx
                        .tx
                        .query_row("SELECT parent_visit_id FROM items WHERE id = ?1", [item_id], |r| r.get(0))
                        .optional()?
                        .flatten();
                    if let Some(visit) = parent {
                        set_meta(ctx, &visit, |m| {
                            m.insert("problem".into(), json!(format!("The called process could not be started: {problem}")));
                        })?;
                    }
                }
                Deferred::Message { from_visit, name, .. } => {
                    set_meta(ctx, from_visit, |m| {
                        m.insert("delivery".into(), json!(format!("Message '{name}' was not delivered: {problem}")));
                    })?;
                }
                _ => tracing::warn!("a follow-up step failed: {problem}"),
            },
        }
    }
    Ok(())
}

fn follow_up(ctx: &Ctx, step: &Deferred, more: &mut Vec<Deferred>) -> Result<()> {
    match step {
        Deferred::StartChild { item_id } => with_run(ctx, item_id, more, |run| run.begin()),
        Deferred::ChildEnded { parent_item, parent_visit, child_item, outcome, variables, all } => {
            if db::load_item(ctx.tx, parent_item).is_err() {
                return Ok(()); // the calling item is gone
            }
            with_run(ctx, parent_item, more, |run| run.child_ended(parent_visit, child_item, outcome, variables.clone(), all))
        }
        Deferred::Escalated { parent_item, parent_visit, code } => {
            if db::load_item(ctx.tx, parent_item).is_err() {
                return Ok(());
            }
            with_run(ctx, parent_item, more, |run| {
                let visit = run.visit(parent_visit)?;
                if visit.status == "active"
                    && let Some(catch) = run.find_catcher(Some(visit.id.clone()), "escalation", code)?
                {
                    run.take(catch)?;
                    run.reconsider()?;
                }
                Ok(())
            })
        }
        Deferred::Buffered { subscription } => {
            let open = db::subscriptions_where(ctx.tx, "id = ?1 AND status = 'open'", &[subscription.as_str()])?;
            let Some(sub) = open.first() else { return Ok(()) };
            let kept: Option<(String, String)> = ctx
                .tx
                .query_row(
                    "SELECT id, variables FROM messages WHERE name = ?1 AND expires_at > ?2 AND (?3 = '' OR key = ?3)
                     ORDER BY created_at, rowid LIMIT 1",
                    params![sub.name, now(), sub.key],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .optional()?;
            let Some((id, variables)) = kept else { return Ok(()) };
            ctx.tx.execute("DELETE FROM messages WHERE id = ?1", [&id])?;
            let variables: Vars = serde_json::from_str(&variables).unwrap_or_default();
            deliver(ctx, sub, &variables, more).map(|_| ())
        }
        Deferred::CancelItem { item_id, why, outcome } => {
            let Ok(item) = db::load_item(ctx.tx, item_id) else { return Ok(()) };
            if item.status == "completed" {
                return Ok(());
            }
            with_run(ctx, item_id, more, |run| {
                // It no longer reports to the state that called it: that state is gone.
                run.item.parent_visit_id = None;
                if run.item.status == "not_started" {
                    run.item.status = "in_progress".into();
                }
                run.end_item(outcome, "cancelled", why)
            })?;
            ctx.tx.execute("UPDATE items SET parent_visit_id = NULL WHERE id = ?1", [item_id])?;
            Ok(())
        }
        Deferred::Message { name, key, variables, from_visit, ttl } => {
            let key = Some(key.as_str()).filter(|k| !k.is_empty());
            let report = deliver_message(ctx, name, key, None, variables, None, *ttl, more)?;
            set_meta(ctx, from_visit, |m| {
                m.insert("delivery".into(), report);
            })
        }
        Deferred::Signal { name, variables } => deliver_signal(ctx, name, variables, more).map(|_| ()),
    }
}

/// Runs `work` on `item`, brings it to rest, follows up in other items, and refreshes `item`.
fn on_item<T>(ctx: &Ctx, item: &mut Item, graph: &Graph, work: impl FnOnce(&mut Run) -> Result<T>) -> Result<T> {
    let mut deferred = Vec::new();
    let out = {
        let mut run = Run::new(ctx, graph, item, &mut deferred)?;
        let out = work(&mut run)?;
        run.settle()?;
        out
    };
    drain(ctx, deferred)?;
    // Another item may have come back to this one (a called process that finished at once).
    *item = db::load_item(ctx.tx, &item.id)?;
    Ok(out)
}

fn merge_into(ctx: &Ctx, item: &mut Item, graph: Option<&Graph>, variables: &Vars) -> Result<()> {
    if variables.is_empty() {
        return Ok(());
    }
    let vars = item.vars_mut();
    for (k, v) in variables {
        if v.is_null() {
            vars.remove(k);
        } else {
            vars.insert(k.clone(), v.clone());
        }
    }
    db::save_variables(ctx.tx, item)?;
    match graph {
        Some(graph) => gates::inputs_changed(ctx, item, graph),
        None => gates::inputs_changed(ctx, item, &crate::snapshot::graph_of_item(ctx.tx, item)?),
    }
}

// ------------------------------------------------------------ entry points

/// Puts a not-yet-started item on the start of its process.
pub fn start_item(ctx: &Ctx, item: &mut Item, graph: &Graph) -> Result<()> {
    if item.status != "not_started" {
        return Err(AppError::conflict(format!("item '{}' was already started", item.name)));
    }
    on_item(ctx, item, graph, |run| run.begin())
}

/// Starts a pending state (one that waits for a manual start).
pub fn start_state(ctx: &Ctx, item: &mut Item, graph: &Graph, visit: &Visit, actor: &str) -> Result<()> {
    match visit.status.as_str() {
        "pending" => {}
        "active" => return Err(AppError::conflict(format!("'{}' is already started", visit.node_name))),
        "waiting" => {
            return Err(AppError::conflict(format!(
                "'{}' is a join waiting for its other incoming paths; it starts by itself",
                visit.node_name
            )));
        }
        _ => return Err(AppError::conflict(format!("'{}' is already closed", visit.node_name))),
    }
    gates::check_manual(ctx, item, graph, visit, false)?;
    // A command that checks what is handed in runs once that is there.
    if let Some(node) = graph.node(&visit.node_id) {
        crate::asks::starting(ctx.tx, node, visit)?;
    }
    ctx.tx.execute(
        "UPDATE visits SET status = 'active', started_at = ?2, started_by = 'manual', start_actor = ?3 WHERE id = ?1",
        params![visit.id, now(), actor],
    )?;
    on_item(ctx, item, graph, |run| match graph.node(&visit.node_id) {
        Some(node) => run.activate(&visit.id, node),
        None => Ok(()),
    })
}

fn describe(graph: &Graph, edges: &[&Edge]) -> String {
    edges
        .iter()
        .map(|e| {
            let target = graph.landing(&e.target).map(|n| n.label()).unwrap_or_default();
            if e.name.is_empty() { format!("'{}' (to {target})", e.id) } else { format!("'{}' (to {target})", e.name) }
        })
        .collect::<Vec<_>>()
        .join(", ")
}

fn resolve<'g>(graph: &'g Graph, outs: &[&'g Edge], wanted: &str) -> Result<&'g Edge> {
    let w = wanted.trim();
    let by = |f: &dyn Fn(&Edge) -> bool| outs.iter().copied().find(|e| f(e));
    by(&|e| e.id == w)
        .or_else(|| by(&|e| !e.name.is_empty() && e.name.eq_ignore_ascii_case(w)))
        .or_else(|| by(&|e| e.target == w))
        .or_else(|| by(&|e| graph.node(&e.target).is_some_and(|n| n.name.eq_ignore_ascii_case(w))))
        .or_else(|| by(&|e| graph.landing(&e.target).is_some_and(|n| n.id == w || n.name.eq_ignore_ascii_case(w))))
        .ok_or_else(|| AppError::invalid(format!("'{w}' is not an outcome here. Available: {}", describe(graph, outs))))
}

/// Sets item variables. A `null` value removes the variable.
/// Variables set on the item from outside (a person, an outside caller): recorded as such, so that
/// the progress checks of its loops can tell new inputs from what a loop wrote itself.
pub fn merge_variables(ctx: &Ctx, item: &mut Item, variables: &Vars) -> Result<()> {
    if !variables.is_empty() {
        if !item.metadata.is_object() {
            item.metadata = json!({});
        }
        let at = now();
        if let Some(m) = item.metadata.as_object_mut() {
            let changed = m.entry("changed_from_outside").or_insert_with(|| json!({}));
            if let Some(changed) = changed.as_object_mut() {
                for name in variables.keys() {
                    changed.insert(name.clone(), json!(at));
                }
            }
        }
        ctx.tx.execute("UPDATE items SET metadata = ?2 WHERE id = ?1", params![item.id, item.metadata.to_string()])?;
    }
    merge_into(ctx, item, None, variables)
}

/// Closes an active state by hand. `outcomes` names the outgoing flow(s) to take: an edge id, an
/// edge name, or the id or name of the next state; or one boundary event of the state, which then
/// fires. Work the engine had handed out for the state is cancelled, with everything inside it.
/// `answers` is what the person confirms and answers of what the step asks (see `asks`).
#[allow(clippy::too_many_arguments)]
pub fn close_state(
    ctx: &Ctx,
    item: &mut Item,
    graph: &Graph,
    visit: &Visit,
    outcomes: &[String],
    actor: &str,
    variables: &Vars,
    answers: &Vars,
) -> Result<()> {
    match visit.status.as_str() {
        "active" => {}
        "pending" => return Err(AppError::conflict(format!("'{}' has not been started yet; start it first", visit.node_name))),
        "waiting" => {
            return Err(AppError::conflict(format!("'{}' is a join waiting for its other incoming paths", visit.node_name)));
        }
        _ => return Err(AppError::conflict(format!("'{}' is already closed", visit.node_name))),
    }
    if visit.meta.get("revalidation").is_some() {
        // A run asked for beside the flow: closing it ends the run, and takes no way out.
        gates::closing_by_hand(ctx, graph, visit)?;
        return on_item(ctx, item, graph, |run| run.close(&visit.id, &[], actor));
    }
    gates::check_manual(ctx, item, graph, visit, true)?;
    gates::closing_by_hand(ctx, graph, visit)?;
    let outs = graph.flow_out(&visit.node_id);
    let node = graph.node(&visit.node_id);
    let role = node.map(|n| n.role()).unwrap_or(Role::Action);
    let by_hand =
        format!("The state was closed by hand{}.", if actor.is_empty() { String::new() } else { format!(" by {actor}") });

    // A boundary event named as the outcome: it fires, as if its timer, message or error had come.
    if let [wanted] = outcomes
        && resolve(graph, &outs, wanted).is_err()
        && let Some(boundary) = graph
            .boundary_events(&visit.node_id)
            .into_iter()
            .filter(|b| b.event_type() != "compensation")
            .find(|b| b.id == wanted.trim() || (!b.name.is_empty() && b.name.eq_ignore_ascii_case(wanted.trim())))
    {
        return on_item(ctx, item, graph, |run| {
            run.write_vars(Some(&visit.id), variables)?;
            // Boundary events sit on the action, not on one of its runs.
            let host = match (visit.is_instance(), &visit.scope_id) {
                (true, Some(body)) => run.visit(body)?,
                _ => visit.clone(),
            };
            set_meta(ctx, &host.id, |m| {
                m.insert("stepped_in".into(), json!(now()));
            })?;
            run.fire_boundary(&host, boundary)?;
            run.reconsider()
        });
    }

    // What the step asks the person for must be there before it closes.
    let asked = match node {
        Some(n) => crate::asks::closing(ctx.tx, n, visit, answers)?,
        None => crate::asks::Closing::default(),
    };

    on_item(ctx, item, graph, |run| {
        // What is still going on inside or for the state stops.
        let inner: Vec<Visit> = db::open_visits(ctx.tx, &run.item.id)?
            .into_iter()
            .filter(|v| v.scope_id.as_deref() == Some(visit.id.as_str()))
            .collect();
        for v in &inner {
            run.cancel_visit(v, "cancelled", &by_hand)?;
        }
        let child = visit.meta_str("child_item");
        if !child.is_empty() {
            run.deferred.push(Deferred::CancelItem { item_id: child.to_string(), why: by_hand.clone(), outcome: "cancelled" });
        }
        run.disarm(&visit.id, &by_hand)?;
        set_meta(ctx, &visit.id, |m| {
            m.remove("scope");
            m.remove("problem");
        })?;

        // The result first, so that conditions on the way out can read it.
        let (commands, succeeded): (i64, i64) = ctx.tx.query_row(
            "SELECT COUNT(*), COALESCE(SUM(status = 'succeeded'), 0) FROM jobs WHERE visit_id = ?1 AND node_id = ?2 AND kind = 'command'
               AND json_extract(spec, '$.conditions') IS NULL",
            params![visit.id, visit.node_id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        // A command that did not finish leaves no result. Closing by hand records one: passed, unless the caller says otherwise.
        let unfinished = succeeded == 0 && (commands > 0 || node.is_some_and(|n| n.run().is_some())) && !visit.holds_inner();
        let mut variables = variables.clone();
        if unfinished && let Some(n) = node {
            let result =
                variables.remove(&visit.node_id).unwrap_or_else(|| json!({ "ok": true, "manual": true, "actor": actor }));
            run.store_result(visit, n, result)?;
        }
        if node.is_some_and(|n| !n.asks().is_empty()) {
            // Under the step's name, as a result contract leaves its evidence, beside what the caller records there.
            // Each stay leaves its own: what an earlier stay handed in or answered does not stay behind.
            let kept = run.item.vars().get(&visit.node_id).and_then(Value::as_object).cloned();
            let given = match variables.remove(&visit.node_id) {
                Some(Value::Object(given)) => Some(given),
                _ => None,
            };
            let mut result = given.clone().or_else(|| kept.clone()).unwrap_or_default();
            if asked.evidence.is_empty() {
                result.remove("evidence");
            } else {
                result.insert("evidence".into(), json!(asked.evidence));
            }
            if asked.answers.is_empty() {
                result.remove("answers");
            } else {
                result.insert("answers".into(), Value::Object(asked.answers.clone()));
                // With who gave them, for the history.
                set_meta(ctx, &visit.id, |m| {
                    m.insert("answers".into(), Value::Object(asked.answers.clone()));
                })?;
            }
            if !result.is_empty() || kept.is_some() || given.is_some() {
                variables.insert(visit.node_id.clone(), Value::Object(result));
            }
        }
        run.write_vars(Some(&visit.id), &variables)?;
        if let Some(n) = node {
            // A person closes it: what cannot be worked out is left out, not a reason to refuse.
            let fresh = run.visit(&visit.id)?;
            run.hand_on(&fresh, n, None, false).map_err(AppError::invalid)?;
        }

        // Conditions in a scripting language pick the way out once a worker has evaluated them: the
        // work is done by hand now, and the state stays open until the verdicts are in.
        // (When that job failed, the person has to name the outcome: nothing more is asked.)
        let failed = db::jobs_where(ctx.tx, "visit_id = ?1", &visit.id)?
            .iter()
            .any(|j| j.spec["conditions"] == json!(true) && j.status == "failed");
        if outcomes.is_empty()
            && visit.meta.get("verdicts").is_none()
            && !visit.is_instance()
            && !failed
            && let Some(n) = node
        {
            let fresh = run.visit(&visit.id)?;
            if run.ask_worker(&fresh, n, true)? {
                set_meta(ctx, &visit.id, |m| {
                    m.insert("work_done".into(), json!(true));
                    m.insert("stepped_in".into(), json!(now()));
                })?;
                return run.reconsider();
            }
        }
        let vars = run.vars_at(visit)?;
        let verdicts = visit.meta.get("verdicts").and_then(Value::as_object);
        let chosen: Vec<&Edge> = if visit.is_instance() || role == Role::GateParallel || outs.is_empty() {
            if visit.is_instance() { Vec::new() } else { outs.clone() }
        } else if outs.len() == 1 {
            if let Some(w) = outcomes.first() {
                resolve(graph, &outs, w)?;
            }
            outs.clone()
        } else if outcomes.is_empty() && node.is_some_and(|n| n.splits_all()) {
            split_all(&outs, &vars, verdicts).ok_or_else(|| {
                AppError::invalid(format!(
                    "'{}' takes every flow whose condition holds, but none can be taken now; name the outcomes. Available: {}",
                    visit.node_name,
                    describe(graph, &outs)
                ))
            })?
        } else if outcomes.is_empty() && node.is_some_and(|n| graph.decides(n)) {
            // Nobody named an outcome: let the conditions pick, now that the variables are in.
            decide(role, &outs, &vars, verdicts).map_err(|why| {
                AppError::invalid(format!(
                    "'{}' needs an outcome, because {why}. Available: {}",
                    visit.node_name,
                    describe(graph, &outs)
                ))
            })?
        } else if matches!(role, Role::GateInclusive | Role::GateComplex) || node.is_some_and(|n| n.splits_all()) {
            if outcomes.is_empty() {
                return Err(AppError::invalid(format!(
                    "'{}' needs at least one outcome. Available: {}",
                    visit.node_name,
                    describe(graph, &outs)
                )));
            }
            let mut picked: Vec<&Edge> = Vec::new();
            for w in outcomes {
                let e = resolve(graph, &outs, w)?;
                if !picked.iter().any(|p| p.id == e.id) {
                    picked.push(e);
                }
            }
            picked
        } else {
            if outcomes.len() != 1 {
                return Err(AppError::invalid(format!(
                    "'{}' needs exactly one outcome. Available: {}",
                    visit.node_name,
                    describe(graph, &outs)
                )));
            }
            vec![resolve(graph, &outs, &outcomes[0])?]
        };
        run.close(&visit.id, &chosen, actor)?;
        run.reconsider()
    })
}

/// Starts one inner step of an open ad-hoc sub-process. `scope` is the state of the sub-process.
pub fn start_step(ctx: &Ctx, item: &mut Item, graph: &Graph, scope: &Visit, step: &str, actor: &str) -> Result<()> {
    if scope.status != "active" || scope.meta_str("scope") != "adhoc" {
        return Err(AppError::conflict(format!("'{}' is not an open ad-hoc sub-process", scope.node_name)));
    }
    let steps = graph.ad_hoc_steps(&scope.node_id);
    let wanted = step.trim();
    let node =
        steps.iter().find(|n| n.id == wanted).or_else(|| steps.iter().find(|n| n.name.eq_ignore_ascii_case(wanted))).ok_or_else(
            || {
                let names: Vec<String> = steps.iter().map(|n| format!("'{}'", n.label())).collect();
                AppError::invalid(format!(
                    "'{wanted}' is not a step of '{}' that can be started. Available: {}",
                    scope.node_name,
                    names.join(", ")
                ))
            },
        )?;
    on_item(ctx, item, graph, |run| {
        // Starting a step is stepping in: runs in a row are counted anew from here.
        set_meta(ctx, &scope.id, |m| {
            m.insert("stepped_in".into(), json!(now()));
            m.insert("started_by".into(), json!(actor));
        })?;
        run.enter(node, None, Some(&scope.id), Some(&scope.id))?;
        run.reconsider()
    })
}

/// Starts an event sub-process by hand, as if its start event had happened: `wanted` is its id
/// or name (or that of its start event). `scope`: the open sub-process it belongs to, when it is
/// not one of the top level.
pub fn start_event_sub(
    ctx: &Ctx,
    item: &mut Item,
    graph: &Graph,
    wanted: &str,
    scope: Option<&Visit>,
    variables: &Vars,
    actor: &str,
) -> Result<()> {
    if item.status != "in_progress" {
        return Err(AppError::conflict(format!("item '{}' is not under way", item.name)));
    }
    if scope.is_some_and(|v| v.status != "active" || !matches!(v.meta_str("scope"), "sub" | "adhoc")) {
        return Err(AppError::conflict("that state is not an open sub-process"));
    }
    let wanted = wanted.trim();
    let named = |n: &Node| n.id == wanted || n.name.eq_ignore_ascii_case(wanted);
    let candidates = graph.event_subs(scope.map(|v| v.node_id.as_str()));
    let Some((sub, start)) = candidates.iter().find(|(sub, start)| named(sub) || named(start)) else {
        let names: Vec<String> = candidates.iter().map(|(sub, _)| format!("'{}'", sub.label())).collect();
        return Err(AppError::invalid(format!(
            "'{wanted}' is not an event sub-process of {}. Available: {}",
            scope.map(|v| format!("'{}'", v.node_name)).unwrap_or_else(|| "the process".into()),
            if names.is_empty() { "none".into() } else { names.join(", ") }
        )));
    };
    if start.definitions().iter().any(|d| d.event_type() == "compensation") {
        return Err(AppError::invalid(format!(
            "'{}' undoes its sub-process once that is completed; it starts on a compensation, not by hand",
            sub.label()
        )));
    }
    on_item(ctx, item, graph, |run| {
        run.write_vars(scope.map(|v| v.id.as_str()), variables)?;
        let before = run.seq;
        run.fire_event_sub(scope, start)?;
        // Who started it is kept with the state of the event sub-process.
        ctx.tx.execute(
            "UPDATE visits SET started_by = 'manual', start_actor = ?3, meta = json_set(meta, '$.stepped_in', ?4)
             WHERE item_id = ?1 AND seq = ?2 AND node_id = ?5",
            params![run.item.id, before + 1, actor, now(), sub.id],
        )?;
        run.reconsider()
    })
}

/// Lets the engine look at the item again: gates that could not be decided are evaluated anew, and
/// states stuck on a problem are tried again.
pub fn advance(ctx: &Ctx, item: &mut Item, graph: &Graph) -> Result<()> {
    if item.status != "in_progress" {
        return Ok(());
    }
    // Someone asked for another look: what a worker found for scripted conditions is asked anew.
    ctx.tx.execute(
        "UPDATE visits SET meta = json_remove(meta, '$.verdicts')
         WHERE item_id = ?1 AND status = 'active' AND json_extract(meta, '$.verdicts') IS NOT NULL",
        [&item.id],
    )?;
    on_item(ctx, item, graph, |run| run.reconsider())
}

/// A person stops a run for good: everything open in it is cancelled, with the commands that run
/// and the runs it called, and it ends with the outcome `stopped`. The state that called it, if
/// one did, hears that it did not finish.
pub fn stop_item(ctx: &Ctx, item: &mut Item, graph: &Graph, why: &str) -> Result<()> {
    on_item(ctx, item, graph, |run| {
        if run.item.status == "not_started" {
            run.item.status = "in_progress".into();
        }
        run.end_item(crate::pause::STOPPED, "cancelled", why)
    })
}

/// An item is about to be deleted: the items it called are cancelled, and the state that called
/// it is told.
pub fn item_removed(ctx: &Ctx, item: &Item) -> Result<()> {
    let mut deferred = Vec::new();
    let mut stmt = ctx.tx.prepare("SELECT id FROM items WHERE parent_item_id = ?1 AND status != 'completed'")?;
    let children: Vec<String> = stmt.query_map([&item.id], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
    drop(stmt);
    for child in children {
        deferred.push(Deferred::CancelItem {
            item_id: child,
            why: format!("The item '{}' that called it was deleted.", item.name),
            outcome: "cancelled",
        });
    }
    if let (Some(parent_item), Some(parent_visit)) = (&item.parent_item_id, &item.parent_visit_id)
        && item.status != "completed"
    {
        deferred.push(Deferred::ChildEnded {
            parent_item: parent_item.clone(),
            parent_visit: parent_visit.clone(),
            child_item: item.id.clone(),
            outcome: "deleted".into(),
            variables: Map::new(),
            all: Map::new(),
        });
    }
    drain(ctx, deferred)
}

/// Puts an item away instead of deleting it, because evidence refers to it: whatever called it
/// or it called hears of it as of a deletion, it is cancelled if it was still running, and it is
/// kept, left out of lists, with its history.
pub fn archive_item(ctx: &Ctx, item: &Item, why: &str) -> Result<()> {
    item_removed(ctx, item)?;
    drain(ctx, vec![Deferred::CancelItem { item_id: item.id.clone(), why: why.to_string(), outcome: "cancelled" }])?;
    ctx.tx.execute("UPDATE items SET archived_at = ?2 WHERE id = ?1 AND archived_at IS NULL", params![item.id, now()])?;
    Ok(())
}

// ------------------------------------------------------ messages and signals

/// Where an event creates an item: on a start event, on a receive task that creates items, or
/// on an event after an event-based gate that does (`gate`). `part`: which definition of a
/// multiple event it was.
#[derive(Debug, Clone)]
struct Start {
    node_id: String,
    gate: Option<String>,
    part: Option<usize>,
}

/// Every place of the top level where an event can create an item, with the event definition
/// that does it.
fn start_points(graph: &Graph) -> Vec<(Start, Node)> {
    let mut out = Vec::new();
    let top = |n: &&Node| n.parent.is_none();
    let creates = |n: &Node| n.data.get("instantiate") == Some(&json!(true)) && graph.flow_in(&n.id).is_empty();
    let mut add = |node: &Node, gate: Option<&Node>| {
        let several = node.is_multiple();
        for (part, definition) in node.definitions().into_iter().enumerate() {
            out.push((
                Start { node_id: node.id.clone(), gate: gate.map(|g| g.id.clone()), part: several.then_some(part) },
                definition,
            ));
        }
    };
    for node in graph.nodes.iter().filter(top) {
        match node.role() {
            Role::Start => add(node, None),
            Role::Action if creates(node) && node.waits_for_message().is_some() => add(node, None),
            Role::GateEvent if creates(node) => {
                for e in graph.flow_out(&node.id) {
                    if let Some(event) = graph.node(&e.target) {
                        add(event, Some(node));
                    }
                }
            }
            _ => {}
        }
    }
    out
}

/// Creates an item on one start of a process and lets it run.
fn create_started(
    ctx: &Ctx,
    process: &db::Process,
    start: &Start,
    label: &str,
    description: &str,
    variables: &Vars,
    deferred: &mut Vec<Deferred>,
) -> Result<Value> {
    let id = new_id("itm");
    let at = now();
    let snapshot =
        if process.pin_items || process.graph.is_strict() { Some(crate::snapshot::pin(ctx.tx, &process.id)?) } else { None };
    ctx.tx.execute(
        "INSERT INTO items (id, process_id, name, description, status, created_at, updated_at, variables, snapshot_id)
         VALUES (?1, ?2, ?3, ?4, 'not_started', ?5, ?5, ?6, ?7)",
        params![id, process.id, label, description, at, Value::Object(variables.clone()).to_string(), snapshot],
    )?;
    with_run(ctx, &id, deferred, |run| run.begin_at(start))?;
    Ok(json!({ "item_id": id, "item_name": label, "process_id": process.id, "process_name": process.name }))
}

/// A start that needs several events before it creates its item: a parallel multiple start
/// event, or an event-based gate of the parallel kind that creates the item. Gives what stands
/// for the whole (the event or the gate), the parts it needs, and the part `start` is.
fn start_group(graph: &Graph, start: &Start) -> Option<(String, Vec<String>, String)> {
    let node = graph.node(&start.node_id)?;
    let parts_of = |n: &Node| -> Vec<String> {
        if n.needs_all() { (0..n.definitions().len()).map(|i| format!("{}#{i}", n.id)).collect() } else { vec![n.id.clone()] }
    };
    let this = if node.needs_all() { format!("{}#{}", node.id, start.part.unwrap_or(0)) } else { node.id.clone() };
    if let Some(gate) = start.gate.as_deref().and_then(|id| graph.node(id)).filter(|g| g.waits_for_every_event()) {
        let parts = graph.flow_out(&gate.id).iter().filter_map(|e| graph.node(&e.target)).flat_map(parts_of).collect();
        return Some((gate.id.clone(), parts, this));
    }
    node.needs_all().then(|| (node.id.clone(), parts_of(node), this))
}

/// An event that can create an item has come to a start of a process. Most starts create the
/// item at once (`Ok`). One that needs several events remembers this one, with what it carried,
/// and creates the item when the last has come; until then it reports what it still waits for
/// (`Err`). Messages that carry a correlation key are gathered per key; an event without one
/// (a signal, a timer, a message without key) counts for every key.
#[allow(clippy::too_many_arguments)]
fn event_at_start(
    ctx: &Ctx,
    process: &db::Process,
    start: &Start,
    key: &str,
    label: &str,
    description: &str,
    variables: &Vars,
    deferred: &mut Vec<Deferred>,
) -> Result<std::result::Result<Value, Value>> {
    let Some((group, parts, this)) = start_group(&process.graph, start) else {
        return create_started(ctx, process, start, label, description, variables, deferred).map(Ok);
    };
    ctx.tx.execute(
        "INSERT INTO start_parts (process_id, group_id, part, key, variables, at) VALUES (?1, ?2, ?3, ?4, ?5, ?6)
         ON CONFLICT(process_id, group_id, part, key) DO UPDATE SET variables = ?5, at = ?6",
        params![process.id, group, this, key, Value::Object(variables.clone()).to_string(), now()],
    )?;
    let mut stmt = ctx
        .tx
        .prepare("SELECT part, key, variables FROM start_parts WHERE process_id = ?1 AND group_id = ?2 ORDER BY at, rowid")?;
    let rows: Vec<(String, String, String)> = stmt
        .query_map(params![process.id, group], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
        .collect::<rusqlite::Result<_>>()?;
    drop(stmt);
    // The keys this event can complete: its own, or, when it has none, every key that waits, oldest first.
    let mut keys: Vec<&str> = Vec::new();
    if key.is_empty() {
        for (_, k, _) in rows.iter().filter(|(_, k, _)| !k.is_empty()) {
            if !keys.contains(&k.as_str()) {
                keys.push(k);
            }
        }
        keys.push("");
    } else {
        keys.push(key);
    }
    let had = |part: &str, k: &str| {
        rows.iter()
            .rfind(|(p, rk, _)| p == part && rk == k)
            .or_else(|| rows.iter().rfind(|(p, rk, _)| p == part && rk.is_empty()))
    };
    let Some(complete) = keys.iter().find(|k| parts.iter().all(|p| had(p, k).is_some())) else {
        let arrived = parts.iter().filter(|p| had(p, key).is_some()).count();
        let name = process.graph.node(&group).map(|n| n.label()).unwrap_or_default();
        return Ok(Err(json!({
            "process_id": process.id, "process_name": process.name, "node_id": group, "node_name": name,
            "key": key, "arrived": arrived, "of": parts.len(),
        })));
    };
    // What the events carried comes together in the order they came.
    let mut gathered = Map::new();
    for (part, k, vars) in &rows {
        if had(part, complete).is_some_and(|(p, rk, _)| p == part && rk == k) {
            if let Ok(Value::Object(vars)) = serde_json::from_str::<Value>(vars) {
                gathered.extend(vars);
            }
            ctx.tx.execute(
                "DELETE FROM start_parts WHERE process_id = ?1 AND group_id = ?2 AND part = ?3 AND key = ?4",
                params![process.id, group, part, k],
            )?;
        }
    }
    create_started(ctx, process, start, label, description, &gathered, deferred).map(Ok)
}

/// For every process (not template), the first start whose event definition `wanted` accepts.
fn starts_where(ctx: &Ctx, wanted: impl Fn(&Node) -> bool) -> Result<Vec<(db::Process, Start, Node)>> {
    let mut starts = Vec::new();
    for process in db::list_processes(ctx.tx, Some("process"), None)? {
        if let Some((start, definition)) = start_points(&process.graph).into_iter().find(|(_, d)| wanted(d)) {
            starts.push((process, start, definition));
        }
    }
    Ok(starts)
}

/// The processes that begin with this message or signal get it: `started` lists the items it
/// created, `remembered` the starts that took it and still wait for other events.
#[allow(clippy::too_many_arguments)]
fn start_from_event(
    ctx: &Ctx,
    event_type: &str,
    name: &str,
    key: &str,
    item_name: Option<&str>,
    variables: &Vars,
    deferred: &mut Vec<Deferred>,
    only_one: bool,
) -> Result<(Vec<Value>, Vec<Value>)> {
    let starts = starts_where(ctx, |d| match event_type {
        "message" => d.waits_for_message() == Some(name),
        _ => d.waits_for_signal() == Some(name),
    })?;
    if only_one && starts.len() > 1 {
        let names: Vec<String> = starts.iter().map(|(p, ..)| format!("'{}'", p.name)).collect();
        return Err(AppError::conflict(format!(
            "{} processes start on message '{name}' ({}); a message goes to one receiver",
            starts.len(),
            names.join(", ")
        )));
    }
    let (mut started, mut remembered) = (Vec::new(), Vec::new());
    for (process, start, _) in starts {
        let label = item_name.map(str::to_string).unwrap_or_else(|| format!("{name} {}", &now()[..19]));
        let why = format!("Started by {event_type} '{name}'.");
        match event_at_start(ctx, &process, &start, key, &label, &why, variables, deferred)? {
            Ok(item) => started.push(item),
            Err(waits) => remembered.push(waits),
        }
    }
    Ok((started, remembered))
}

/// Whether the condition of a start event holds for these variables. Before an item exists
/// there is no worker to ask: a condition in a scripting language never holds.
fn start_condition_holds(definition: &Node, condition: &str, variables: &Vars) -> bool {
    match definition.condition_language().as_str() {
        "" => crate::expr::test(condition, variables).unwrap_or(false),
        "feel" => crate::expr::test(&format!("={}", condition.trim().trim_start_matches('=')), variables).unwrap_or(false),
        _ => false,
    }
}

/// Offers variables to the processes that start on a condition: each whose condition holds for
/// them starts an item with them.
pub fn publish_condition(ctx: &Ctx, variables: &Vars, item_name: Option<&str>) -> Result<Value> {
    let mut deferred = Vec::new();
    let (mut started, mut remembered) = (Vec::new(), Vec::new());
    let holds = |d: &Node| d.waits_for_condition().is_some_and(|c| start_condition_holds(d, c, variables));
    for (process, start, definition) in starts_where(ctx, holds)? {
        let condition = definition.waits_for_condition().unwrap_or_default();
        let label = item_name.map(str::to_string).unwrap_or_else(|| format!("{} {}", process.name, &now()[..19]));
        let why = format!("Started because '{condition}' holds.");
        match event_at_start(ctx, &process, &start, "", &label, &why, variables, &mut deferred)? {
            Ok(item) => started.push(item),
            Err(waits) => remembered.push(waits),
        }
    }
    drain(ctx, deferred)?;
    Ok(json!({ "started": started, "remembered": remembered }))
}

// ---------------------------------------------------------------- schedules

/// The timers that create items of a process: one per start event (or event after a gate that
/// creates items) with a timer definition.
fn timer_starts(graph: &Graph) -> Vec<(Start, Node, TimerSpec)> {
    let mut out: Vec<(Start, Node, TimerSpec)> = Vec::new();
    for (start, definition) in start_points(graph) {
        if let Some(spec) = definition.timer()
            && !out.iter().any(|(s, ..)| s.node_id == start.node_id)
        {
            out.push((start, definition, spec));
        }
    }
    out
}

/// Brings the schedule of a process in line with its timer start events. Called whenever a
/// process is saved. Templates create no items.
pub fn sync_schedules(tx: &rusqlite::Transaction, process: &db::Process) -> Result<()> {
    let mut keep: Vec<String> = Vec::new();
    if process.kind == "process" {
        for (start, definition, spec) in timer_starts(&process.graph) {
            let data = &definition.data;
            let text =
                json!({ "cycle": data.get("cycle"), "date": data.get("date"), "duration": data.get("duration") }).to_string();
            let known: Option<String> = tx
                .query_row(
                    "SELECT spec FROM schedules WHERE process_id = ?1 AND node_id = ?2",
                    params![process.id, start.node_id],
                    |r| r.get(0),
                )
                .optional()?;
            // A timer that was not edited keeps counting; a new or changed one starts afresh.
            if known.as_deref() != Some(text.as_str()) {
                tx.execute(
                    "INSERT INTO schedules (process_id, node_id, spec, due_at, fired) VALUES (?1, ?2, ?3, ?4, 0)
                     ON CONFLICT(process_id, node_id) DO UPDATE SET spec = ?3, due_at = ?4, fired = 0",
                    params![process.id, start.node_id, text, spec.first()],
                )?;
            }
            keep.push(start.node_id);
        }
    }
    tx.execute(
        "DELETE FROM schedules WHERE process_id = ?1 AND node_id NOT IN (SELECT value FROM json_each(?2))",
        params![process.id, json!(keep).to_string()],
    )?;
    // Conditional start events the engine looks at by itself.
    let mut watched: Vec<String> = Vec::new();
    if process.kind == "process" {
        for (start, definition) in start_points(&process.graph) {
            let (Some(condition), Some(every)) = (definition.waits_for_condition(), definition.checks_every()) else { continue };
            let part = start.part.unwrap_or(0) as i64;
            let text = json!({ "condition": condition, "language": definition.condition_language(), "every": every }).to_string();
            let known: Option<String> = tx
                .query_row(
                    "SELECT spec FROM start_conditions WHERE process_id = ?1 AND node_id = ?2 AND part = ?3",
                    params![process.id, start.node_id, part],
                    |r| r.get(0),
                )
                .optional()?;
            if known.as_deref() != Some(text.as_str()) {
                tx.execute(
                    "INSERT INTO start_conditions (process_id, node_id, part, spec, due_at, held) VALUES (?1, ?2, ?3, ?4, ?5, NULL)
                     ON CONFLICT(process_id, node_id, part) DO UPDATE SET spec = ?4, due_at = ?5, held = NULL",
                    params![process.id, start.node_id, part, text, now()],
                )?;
            }
            watched.push(format!("{}#{part}", start.node_id));
        }
    }
    tx.execute(
        "DELETE FROM start_conditions WHERE process_id = ?1 AND node_id || '#' || part NOT IN (SELECT value FROM json_each(?2))",
        params![process.id, json!(watched).to_string()],
    )?;
    // Events remembered for a start that is gone are forgotten.
    let groups: Vec<String> = match process.kind.as_str() {
        "process" => {
            start_points(&process.graph).iter().filter_map(|(s, _)| start_group(&process.graph, s)).map(|g| g.0).collect()
        }
        _ => Vec::new(),
    };
    tx.execute(
        "DELETE FROM start_parts WHERE process_id = ?1 AND group_id NOT IN (SELECT value FROM json_each(?2))",
        params![process.id, json!(groups).to_string()],
    )?;
    Ok(())
}

/// Timer start events that are due create their items.
pub fn fire_schedules(ctx: &Ctx) -> Result<usize> {
    let mut stmt =
        ctx.tx.prepare("SELECT process_id, node_id, due_at, fired FROM schedules WHERE due_at IS NOT NULL AND due_at <= ?1")?;
    let due: Vec<(String, String, String, u32)> =
        stmt.query_map([now()], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?.collect::<rusqlite::Result<_>>()?;
    drop(stmt);
    let mut deferred = Vec::new();
    let mut fired_now = 0;
    for (process_id, node_id, due_at, fired) in due {
        let process = db::load_process(ctx.tx, &process_id)?;
        let found = timer_starts(&process.graph).into_iter().find(|(s, ..)| s.node_id == node_id);
        let next = match &found {
            Some((_, _, TimerSpec::Cycle { repeat, every, .. })) if repeat.is_none_or(|r| fired + 1 < r) => {
                every.after_due(&due_at)
            }
            _ => None,
        };
        ctx.tx.execute(
            "UPDATE schedules SET due_at = ?3, fired = fired + 1 WHERE process_id = ?1 AND node_id = ?2",
            params![process_id, node_id, next],
        )?;
        let Some((start, ..)) = found else { continue };
        let label = format!("{} {}", process.name, &now()[..19]);
        let started = savepoint(ctx, "schedule", || {
            event_at_start(ctx, &process, &start, "", &label, "Started by its timer.", &Map::new(), &mut deferred)
        })?;
        match started {
            Ok(_) => fired_now += 1,
            Err(problem) => tracing::warn!("process {process_id}: the timer start could not create an item: {problem}"),
        }
    }
    drain(ctx, deferred)?;
    Ok(fired_now)
}

/// Conditional start events that the engine looks at by itself (`data.check_every`): with no
/// variables on offer, so what they can go by is the clock. One whose condition has turned true
/// since it was last looked at creates its item.
pub fn check_start_conditions(ctx: &Ctx) -> Result<usize> {
    let mut stmt = ctx.tx.prepare("SELECT process_id, node_id, part, held FROM start_conditions WHERE due_at <= ?1")?;
    let due: Vec<(String, String, i64, Option<bool>)> =
        stmt.query_map([now()], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?.collect::<rusqlite::Result<_>>()?;
    drop(stmt);
    let mut deferred = Vec::new();
    let mut started_now = 0;
    for (process_id, node_id, part, held) in due {
        let process = db::load_process(ctx.tx, &process_id)?;
        let found = start_points(&process.graph)
            .into_iter()
            .find(|(s, d)| s.node_id == node_id && s.part.unwrap_or(0) as i64 == part && d.waits_for_condition().is_some());
        let Some((start, definition)) = found else { continue };
        let condition = definition.waits_for_condition().unwrap_or_default();
        let holds = start_condition_holds(&definition, condition, &Map::new());
        ctx.tx.execute(
            "UPDATE start_conditions SET held = ?4, due_at = ?5 WHERE process_id = ?1 AND node_id = ?2 AND part = ?3",
            params![process_id, node_id, part, holds, db::after(definition.checks_every().unwrap_or(60.0))],
        )?;
        if !holds || held == Some(true) {
            continue;
        }
        let label = format!("{} {}", process.name, &now()[..19]);
        let why = format!("Started because '{condition}' holds.");
        let started = savepoint(ctx, "condition_start", || {
            event_at_start(ctx, &process, &start, "", &label, &why, &Map::new(), &mut deferred)
        })?;
        match started {
            Ok(_) => started_now += 1,
            Err(problem) => tracing::warn!("process {process_id}: the conditional start could not create an item: {problem}"),
        }
    }
    drain(ctx, deferred)?;
    Ok(started_now)
}

fn deliver(ctx: &Ctx, sub: &db::Subscription, variables: &Vars, deferred: &mut Vec<Deferred>) -> Result<Value> {
    let variables = variables.clone();
    with_run(ctx, &sub.item_id, deferred, |run| {
        let g = run.graph;
        let Some(catcher) = g.node(&sub.node_id) else { return Ok(()) };
        // A boundary event or event sub-process that does not interrupt keeps listening; everything
        // else has had its event. A parallel multiple event has had this part of it.
        if !keeps_listening(g, catcher) || catcher.needs_all() {
            ctx.tx.execute("UPDATE subscriptions SET status = 'fired', closed_at = ?2 WHERE id = ?1", params![sub.id, now()])?;
        }
        let holder = if sub.visit_id.is_empty() { None } else { Some(run.visit(&sub.visit_id)?) };
        run.happened(&sub.visit_id, holder.as_ref(), catcher, &variables)?;
        run.reconsider()
    })?;
    let item_name: String = ctx.tx.query_row("SELECT name FROM items WHERE id = ?1", [&sub.item_id], |r| r.get(0))?;
    Ok(json!({ "item_id": sub.item_id, "item_name": item_name, "node_id": sub.node_id, "node_name": sub.node_name }))
}

#[allow(clippy::too_many_arguments)]
fn deliver_message(
    ctx: &Ctx,
    name: &str,
    key: Option<&str>,
    item_id: Option<&str>,
    variables: &Vars,
    item_name: Option<&str>,
    ttl: f64,
    deferred: &mut Vec<Deferred>,
) -> Result<Value> {
    ctx.tx.execute("DELETE FROM messages WHERE expires_at <= ?1", [now()])?;
    let waiting = db::subscriptions_where(ctx.tx, "status = 'open' AND kind = 'message' AND name = ?1", &[name])?;
    // A state that named a key takes only messages with that key; one without takes any. Naming the item overrides both.
    let mut matching: Vec<&db::Subscription> = waiting
        .iter()
        .filter(|s| item_id.is_none_or(|id| s.item_id == id))
        .filter(|s| match (key, item_id) {
            (Some(k), _) => s.key.is_empty() || s.key == k,
            (None, Some(_)) => true,
            (None, None) => s.key.is_empty(),
        })
        .collect();
    if key.is_some() && matching.iter().any(|s| !s.key.is_empty()) {
        matching.retain(|s| !s.key.is_empty());
    }
    match matching.as_slice() {
        [one] => Ok(json!({ "delivered": true, "received_by": deliver(ctx, one, variables, deferred)?, "started": [] })),
        [] => {
            let (started, remembered) = if item_id.is_none() {
                start_from_event(ctx, "message", name, key.unwrap_or_default(), item_name, variables, deferred, true)?
            } else {
                (Vec::new(), Vec::new())
            };
            // Nobody waits: the message is kept for as long as its sender asked, for whoever comes to wait.
            let kept = started.is_empty() && remembered.is_empty() && ttl > 0.0 && item_id.is_none();
            if kept {
                ctx.tx.execute(
                    "INSERT INTO messages (id, name, key, variables, created_at, expires_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                    params![
                        new_id("msg"),
                        name,
                        key.unwrap_or_default(),
                        Value::Object(variables.clone()).to_string(),
                        now(),
                        db::after(ttl)
                    ],
                )?;
            }
            let delivered = !started.is_empty() || !remembered.is_empty();
            Ok(json!({ "delivered": delivered, "received_by": null, "started": started, "remembered": remembered, "kept": kept }))
        }
        many => Err(AppError::conflict(format!(
            "{} states wait for message '{name}'{}; a message goes to one receiver, so say which with `key` or `item_id`",
            many.len(),
            key.map(|k| format!(" with key '{k}'")).unwrap_or_default()
        ))),
    }
}

fn deliver_signal(ctx: &Ctx, name: &str, variables: &Vars, deferred: &mut Vec<Deferred>) -> Result<Value> {
    let waiting = db::subscriptions_where(ctx.tx, "status = 'open' AND kind = 'signal' AND name = ?1", &[name])?;
    let mut received = Vec::new();
    for sub in &waiting {
        // One receiver that cannot take the signal does not keep it from the others.
        if let Ok(by) = savepoint(ctx, "signal", || deliver(ctx, sub, variables, deferred))? {
            received.push(by);
        }
    }
    let (started, remembered) = start_from_event(ctx, "signal", name, "", None, variables, deferred, false)?;
    let delivered = !received.is_empty() || !started.is_empty() || !remembered.is_empty();
    Ok(json!({ "delivered": delivered, "received_by": received, "started": started, "remembered": remembered }))
}

/// Sends a message to the one state that waits for it, or starts the process that begins with it.
/// When nobody waits, `delivered` is false; with `ttl` (seconds) the message is then kept that
/// long for the first state that comes to wait for it.
pub fn publish_message(
    ctx: &Ctx,
    name: &str,
    key: Option<&str>,
    item_id: Option<&str>,
    variables: &Vars,
    item_name: Option<&str>,
    ttl: f64,
) -> Result<Value> {
    let mut deferred = Vec::new();
    let report = deliver_message(ctx, name, key, item_id, variables, item_name, ttl, &mut deferred)?;
    drain(ctx, deferred)?;
    Ok(report)
}

/// Broadcasts a signal: every state waiting for it gets it, and every process starting on it starts.
pub fn publish_signal(ctx: &Ctx, name: &str, variables: &Vars) -> Result<Value> {
    let mut deferred = Vec::new();
    let report = deliver_signal(ctx, name, variables, &mut deferred)?;
    drain(ctx, deferred)?;
    Ok(report)
}

// --------------------------------------------------------------------- jobs

/// The work of a state is done (a command finished, a timer fired): record it and move the item on.
/// A problem while moving on does not undo the result; it is reported on the job for a person.
pub fn work_done(ctx: &Ctx, job: &Job, result: Option<Value>, exit_code: Option<i64>, output: &Vars) -> Result<()> {
    ctx.tx.execute(
        "UPDATE jobs SET status = 'succeeded', finished_at = ?2, exit_code = ?3, output = ?4, error = '', token = NULL,
                         lease_until = NULL WHERE id = ?1",
        params![job.id, now(), exit_code, Value::Object(output.clone()).to_string()],
    )?;
    // The result is kept whatever happens next.
    let own = db::load_visit(ctx.tx, &job.visit_id).is_ok_and(|v| v.node_id == job.node_id);
    let mut item = db::load_item(ctx.tx, &job.item_id)?;
    let graph = crate::snapshot::graph_of_item(ctx.tx, &item)?;
    if job.spec.get("asks").is_some() {
        // The answer to a condition of the state itself stays on the job, where it is looked up.
    } else if own && job.spec["conditions"] == json!(true) {
        // What the worker found for each condition stays with the state; it is no result of the item.
        set_meta(ctx, &job.visit_id, |m| {
            m.insert("verdicts".into(), Value::Object(output.clone()));
        })?;
    } else if own && let Some(result) = result {
        let mut nothing = Vec::new();
        let mut run = Run::new(ctx, &graph, &mut item, &mut nothing)?;
        let visit = run.visit(&job.visit_id)?;
        if let Some(node) = graph.node(&job.node_id) {
            run.store_result(&visit, node, with_handed(result, &job.spec))?;
        }
        // What a script reports becomes variables themselves, not a result under the task's id.
        if job.spec.get("script").is_some() {
            run.write_vars(Some(&visit.id), output)?;
        }
    }
    let moved = savepoint(ctx, "continuation", || on_item(ctx, &mut item, &graph, |run| run.job_done(job, None)))?;
    if let Err(problem) = moved {
        // The command did succeed, so the job stays succeeded; the note on it is what a person sees.
        ctx.tx.execute(
            "UPDATE jobs SET error = ?2 WHERE id = ?1",
            params![
                job.id,
                format!(
                    "The command succeeded, but the item could not move on: {problem}. Correct the diagram, then let the engine check again."
                )
            ],
        )?;
    }
    Ok(())
}

/// An attempt failed. It is tried again while attempts are left. After that, an error boundary
/// event on the action (or on a sub-process around it) takes the item; without one, a person has to look.
pub fn attempt_failed(
    ctx: &Ctx,
    job: &Job,
    error: &str,
    exit_code: Option<i64>,
    error_code: Option<&str>,
) -> Result<&'static str> {
    // An error the command names itself is a result of the work, not a hiccup: it is not retried.
    let named = error_code.is_some_and(|c| !c.trim().is_empty());
    let status = if job.attempt < job.max_attempts && !named { "queued" } else { "failed" };
    ctx.tx.execute(
        "UPDATE jobs SET status = ?2, error = ?3, exit_code = ?4, worker = CASE WHEN ?2 = 'queued' THEN NULL ELSE worker END,
                         token = NULL, lease_until = NULL, finished_at = CASE WHEN ?2 = 'failed' THEN ?5 END WHERE id = ?1",
        params![job.id, status, error, exit_code, now()],
    )?;
    // Conditions that could not be evaluated are no error of the process: a person decides the gate or retries.
    if status == "failed" && job.spec["conditions"] != json!(true) {
        let code = error_code.map(str::trim).unwrap_or_default().to_string();
        let mut item = db::load_item(ctx.tx, &job.item_id)?;
        let graph = crate::snapshot::graph_of_item(ctx.tx, &item)?;
        let caught = savepoint(ctx, "catch", || {
            on_item(ctx, &mut item, &graph, |run| {
                // A revalidation run stands beside the flow: its failure is a person's to look at.
                if run.visit(&job.visit_id)?.meta.get("revalidation").is_some() {
                    return Ok(false);
                }
                let Some(catch) = run.find_catcher(Some(job.visit_id.clone()), "error", &code)? else {
                    return Ok(false);
                };
                let visit = run.visit(&job.visit_id)?;
                if let Some(node) = run.graph.node(&visit.node_id) {
                    run.store_result(
                        &visit,
                        node,
                        json!({ "ok": false, "error": code, "exit_code": exit_code, "message": error }),
                    )?;
                }
                run.take(catch)?;
                run.reconsider()?;
                Ok(true)
            })
        })?;
        if let Err(problem) = caught {
            tracing::warn!("job {}: the error could not be handed to its boundary event: {problem}", job.id);
        }
    }
    Ok(status)
}

/// Jobs whose worker stopped reporting go back to the queue.
pub fn expire_leases(ctx: &Ctx) -> Result<usize> {
    let expired = db::jobs_where(ctx.tx, "status = 'running' AND lease_until < ?1", &now())?;
    for job in &expired {
        let worker = job.worker.as_deref().unwrap_or("its worker");
        let error = format!("Worker '{worker}' stopped reporting during attempt {}.", job.attempt);
        if job.protected() {
            // The command may have run, and may still be running: it is not handed out again.
            in_doubt(
                ctx,
                job,
                &format!(
                    "{error} The protected command may have had its effect; reconcile the job before anything runs it again."
                ),
                "lost",
            )?;
            continue;
        }
        ctx.tx.execute(
            "UPDATE job_attempts SET status = 'lost', finished_at = ?2, diagnostic = ?3 WHERE attempt_id = ?1",
            params![job.attempt_id, now(), error],
        )?;
        // The command may still be running wherever its worker was: what it writes stays locked.
        crate::locks::in_doubt(ctx, &job.id, &error)?;
        let lost: i64 = ctx.tx.query_row("SELECT lost FROM jobs WHERE id = ?1", [&job.id], |r| r.get(0))?;
        let mut job = job.clone();
        if lost < MAX_LOST_WORKERS {
            // Losing a worker says nothing about the command: it does not use up a retry.
            job.max_attempts += 1;
        }
        ctx.tx.execute("UPDATE jobs SET lost = lost + 1, max_attempts = ?2 WHERE id = ?1", params![job.id, job.max_attempts])?;
        attempt_failed(ctx, &job, &error, None, None)?;
    }
    Ok(expired.len())
}

/// Fires the timers that are due.
pub fn fire_timers(ctx: &Ctx) -> Result<usize> {
    let due = db::jobs_where(ctx.tx, "kind = 'timer' AND status = 'queued' AND due_at <= ?1", &now())?;
    // The timers of a paused run wait with it: they fire when it is resumed, if they are due then.
    let paused = if due.is_empty() { Default::default() } else { crate::pause::paused_items(ctx.tx)? };
    let mut fired = 0;
    for job in due.iter().filter(|j| !paused.contains(&j.item_id)) {
        // An earlier timer of this round may have interrupted the state this one belonged to.
        if db::load_job(ctx.tx, &job.id)?.status == "queued" {
            work_done(ctx, job, None, None, &Map::new())?;
            fired += 1;
        }
    }
    Ok(fired)
}

/// Puts a failed or cancelled job back in the queue. The state must still be waiting for it.
pub fn retry_job(ctx: &Ctx, job: &Job) -> Result<()> {
    if !matches!(job.status.as_str(), "failed" | "cancelled") {
        return Err(AppError::conflict(format!("the job is {}; only a failed or cancelled job can be retried", job.status)));
    }
    if job.kind == "timer" && job.visit_id.is_empty() {
        // The timer of an event sub-process at the top level belongs to the item, not to a state.
        ctx.tx.execute(
            "UPDATE jobs SET status = 'queued', error = '', finished_at = NULL, due_at = ?2 WHERE id = ?1",
            params![job.id, now()],
        )?;
        return Ok(());
    }
    if job.spec.get("asks").is_some() {
        // A condition of the state itself is asked again as it was; a stale answer is asked anew by itself.
        if !job.visit_id.is_empty() && db::load_visit(ctx.tx, &job.visit_id)?.status != "active" {
            return Err(AppError::conflict(format!(
                "'{}' is no longer waiting for this job; the item has moved on",
                job.node_name
            )));
        }
        ctx.tx.execute(
            "UPDATE jobs SET status = 'queued', error = '', exit_code = NULL, finished_at = NULL, worker = NULL, token = NULL,
                             lease_until = NULL, max_attempts = attempt + 1 WHERE id = ?1",
            [&job.id],
        )?;
        return Ok(());
    }
    let visit = db::load_visit(ctx.tx, &job.visit_id)?;
    if visit.status != "active" {
        return Err(AppError::conflict(format!("'{}' is no longer waiting for this job; the item has moved on", job.node_name)));
    }
    if job.protected() {
        if matches!(job.recovery.as_str(), "unresolved" | "blocked") {
            return Err(AppError::conflict(format!(
                "the protected command of '{}' may have had its effect ({}); reconcile it with job_reconcile instead of retrying",
                job.node_name, job.recovery_reason
            )));
        }
        // It is known not to have started (or a person authorized one more run): it runs again as it
        // was queued, with the same inputs and the same operation id.
        set_meta(ctx, &visit.id, |m| {
            m.insert("stepped_in".into(), json!(now()));
        })?;
        ctx.tx.execute(
            "UPDATE jobs SET status = 'queued', error = '', exit_code = NULL, finished_at = NULL, worker = NULL, token = NULL,
                             lease_until = NULL, max_attempts = attempt + 1 WHERE id = ?1",
            [&job.id],
        )?;
        return Ok(());
    }
    if job.kind == "timer" {
        ctx.tx.execute(
            "UPDATE jobs SET status = 'queued', error = '', finished_at = NULL, due_at = ?2 WHERE id = ?1",
            params![job.id, now()],
        )?;
        return Ok(());
    }
    let mut item = db::load_item(ctx.tx, &job.item_id)?;
    let graph = crate::snapshot::graph_of_item(ctx.tx, &item)?;
    let mut deferred = Vec::new();
    if job.spec["conditions"] == json!(true) {
        // The conditions are asked again as the diagram has them now.
        let run = Run::new(ctx, &graph, &mut item, &mut deferred)?;
        let scripted: Vec<&Edge> = graph.flow_out(&job.node_id).into_iter().filter(|e| e.scripted()).collect();
        let spec = run
            .conditions_spec(&visit, &scripted, job.spec["after_work"] == json!(true))
            .ok_or_else(|| AppError::conflict(format!("'{}' no longer has conditions a worker evaluates", job.node_name)))?;
        ctx.tx.execute(
            "UPDATE jobs SET status = 'queued', error = '', exit_code = NULL, finished_at = NULL, worker = NULL, token = NULL,
                             lease_until = NULL, spec = ?2, max_attempts = attempt + 1 WHERE id = ?1",
            params![job.id, spec.to_string()],
        )?;
        // Asking again is stepping in: rounds in a row are counted anew from here.
        set_meta(ctx, &visit.id, |m| {
            m.insert("stepped_in".into(), json!(now()));
        })?;
        return Ok(());
    }
    // The command is prepared again: the diagram or the variables may have been corrected meanwhile.
    let spec = graph
        .node(&job.node_id)
        .and_then(|n| n.run())
        .ok_or_else(|| AppError::conflict(format!("'{}' no longer has a command to run", job.node_name)))?;
    let run = Run::new(ctx, &graph, &mut item, &mut deferred)?;
    let locals = run.locals_at(&visit)?;
    let mut vars = run.item.vars().clone();
    vars.extend(locals.clone());
    let mut rendered = render_spec(&spec, run.item, &vars)
        .map_err(|problem| AppError::invalid(format!("the command cannot be prepared: {problem}")))?;
    if let Some(claims) = rendered.get("claims")
        && let Some(why) = crate::locks::impossible(ctx, claims)?
    {
        return Err(AppError::conflict(format!("the command cannot be handed out: {why}")));
    }
    add_script(&mut rendered, graph.node(&job.node_id));
    if let Some(node) = graph.node(&job.node_id) {
        // What it checks may have been taken back since it failed: it runs again on files, not on nothing.
        crate::asks::starting(ctx.tx, node, &visit)?;
        add_given(ctx.tx, &job.item_id, node, &visit, &mut rendered)?;
    }
    if !locals.is_empty() {
        rendered["locals"] = Value::Object(locals);
    }
    if visit.is_instance() {
        rendered["instance"] = json!(true);
    }
    // Asking for another run is stepping in: runs in a row are counted anew from here.
    set_meta(ctx, &visit.id, |m| {
        m.insert("stepped_in".into(), json!(now()));
    })?;
    ctx.tx.execute(
        "UPDATE jobs SET status = 'queued', error = '', exit_code = NULL, finished_at = NULL, worker = NULL, token = NULL,
                         lease_until = NULL, spec = ?2, pool = ?3, max_attempts = attempt + ?4 WHERE id = ?1",
        params![job.id, rendered.to_string(), spec.pool(), spec.retries as i64 + 1],
    )?;
    Ok(())
}

/// What a step of an item stands on now, for a bypass of the given kind to name (see
/// [`crate::bypass`]): its latest run and result, or the latest mark of its loop.
pub fn standing(ctx: &Ctx, item: &Item, graph: &Graph, node_id: &str, kind: &str) -> Result<Value> {
    match (kind, graph.node(node_id)) {
        ("progress", Some(node)) => progress::standing(ctx, item, node),
        _ => gates::standing(ctx, &item.id, node_id),
    }
}
