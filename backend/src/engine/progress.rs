//! Progress checks of loops (`data.progress` on an action a flow brings back).
//!
//! Without one, an action that runs again and again with nobody stepping in is stopped after a few
//! runs in a row. With one, its loop goes on for as long as it makes progress, and pauses, saying
//! why, as soon as it does not:
//! - each run of the action that completes by itself is one mark of its scope: its measure, the
//!   units it counts, and a fingerprint of the declared state (nothing else: timestamps, attempt ids
//!   and logs left out of the state are not looked at). A retried or handed-back delivery is the
//!   same run; a run closed by hand or a revalidation is none;
//! - progress is the measure going the declared way past the best of the epoch, or a set of
//!   accepted units gaining a unit it never had. A changed state with a flat measure is not progress;
//! - the loop pauses on a repeated state or on no progress past the allowance, on a state it was
//!   already in (going round in circles), on a missing measure, on its ceiling, and when nothing can
//!   be worked on while units remain unresolved;
//! - a pause is lifted only by a correction a person records with a reason (which may raise the
//!   ceiling), or by a change of the declared inputs from outside the loop, which starts a new
//!   epoch. "Check again", a retry or a start by hand does not lift it;
//! - an end event is not reached while the last measurement still counts unresolved units.
//!
//! The marks are kept per scope and epoch, never changed nor deleted, and belong to no item: a
//! restart, a new item in the same scope or a new epoch does not wipe out what was found before.

use std::collections::BTreeSet;

use rusqlite::{OptionalExtension, params};
use serde_json::{Map, Value, json};

use super::{Run, set_meta};
use crate::db::{Item, Visit, new_id, now};
use crate::error::{AppError, Result};
use crate::model::{Direction, Graph, Node, ProgressPolicy};
use crate::ops::Ctx;

type Vars = Map<String, Value>;

/// The value at a dotted path of the variables.
fn lookup<'a>(vars: &'a Vars, path: &str) -> Option<&'a Value> {
    let mut parts = path.split('.');
    let mut at = vars.get(parts.next()?)?;
    for part in parts {
        at = at.get(part)?;
    }
    Some(at)
}

fn digest(value: &Value) -> String {
    crate::snapshot::sha256_hex(crate::snapshot::canonical(value).as_bytes())
}

/// A count, with the units it counts when it is a list or a set.
struct Count {
    n: f64,
    units: Option<BTreeSet<String>>,
}

fn count(value: Option<&Value>) -> Option<Count> {
    let unit = |v: &Value| match v {
        Value::String(s) => s.clone(),
        other => crate::snapshot::canonical(other),
    };
    match value? {
        Value::Number(n) => Some(Count { n: n.as_f64()?, units: None }),
        Value::Array(list) => {
            let units: BTreeSet<String> = list.iter().map(unit).collect();
            Some(Count { n: units.len() as f64, units: Some(units) })
        }
        Value::Object(map) => {
            let units: BTreeSet<String> = map.keys().cloned().collect();
            Some(Count { n: units.len() as f64, units: Some(units) })
        }
        _ => None,
    }
}

/// Where a run of the loop is measured: its scope, and the epoch of its inputs.
#[derive(Debug, Clone)]
pub(super) struct Place {
    pub scope: String,
    pub epoch: String,
    /// The digest of the declared inputs now.
    pub inputs: String,
    /// Inputs changed from outside the loop since the last mark: a new epoch begins.
    pub new_epoch: bool,
}

fn inputs_digest(policy: &ProgressPolicy, vars: &Vars) -> String {
    let inputs: Map<String, Value> =
        policy.inputs.iter().map(|name| (name.clone(), lookup(vars, name).cloned().unwrap_or(Value::Null))).collect();
    digest(&Value::Object(inputs))
}

/// The scope and epoch the loop is in. An input the loop's own last run changed keeps the epoch:
/// only a change from outside the loop starts a new one, so the loop cannot renew its own checks.
pub(super) fn place(
    ctx: &Ctx,
    item: &Item,
    node: &Node,
    policy: &ProgressPolicy,
    vars: &Vars,
) -> Result<std::result::Result<Place, String>> {
    let key = if policy.scope.trim().is_empty() {
        format!("item:{}", item.id)
    } else {
        match crate::expr::render(&policy.scope, vars) {
            Ok(k) if !k.trim().is_empty() => k.trim().to_string(),
            Ok(_) => return Ok(Err(format!("its scope '{}' comes out empty", policy.scope))),
            Err(problem) => return Ok(Err(problem)),
        }
    };
    let scope = format!("{}/{}/{key}", item.process_id, node.id);
    let inputs = inputs_digest(policy, vars);
    let latest: Option<(String, String)> = ctx
        .tx
        .query_row("SELECT epoch, at FROM progress_marks WHERE scope = ?1 ORDER BY seq DESC LIMIT 1", [&scope], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })
        .optional()?;
    // Inputs count as changed only when the change came from outside the loop: a person or a caller
    // set them on the item (item_update), or a newer item brought them. A step of the loop that
    // writes them does not renew the loop's checks.
    let from_outside = |since: &str| {
        item.created_at.as_str() > since
            || policy.inputs.iter().any(|name| {
                let top = name.split('.').next().unwrap_or(name);
                item.metadata["changed_from_outside"][top].as_str().is_some_and(|at| at > since)
            })
    };
    let epoch = match &latest {
        None => inputs.clone(),
        Some((epoch, _)) if *epoch == inputs => epoch.clone(),
        Some((_, at)) if from_outside(at) => inputs.clone(),
        Some((epoch, _)) => epoch.clone(),
    };
    let new_epoch = latest.is_some() && {
        let known: i64 = ctx.tx.query_row(
            "SELECT COUNT(*) FROM progress_marks WHERE scope = ?1 AND epoch = ?2",
            params![scope, epoch],
            |r| r.get(0),
        )?;
        known == 0
    };
    Ok(Ok(Place { scope, epoch, inputs, new_epoch }))
}

/// One mark, as read back.
#[derive(Debug, Clone)]
struct Mark {
    seq: i64,
    fingerprint: String,
    measure: Option<f64>,
    units: Option<BTreeSet<String>>,
    verdict: String,
}

fn last_correction(ctx: &Ctx, scope: &str, epoch: &str) -> Result<i64> {
    Ok(ctx.tx.query_row(
        "SELECT COALESCE(MAX(seq), 0) FROM progress_marks WHERE scope = ?1 AND epoch = ?2 AND kind = 'correction'",
        params![scope, epoch],
        |r| r.get(0),
    )?)
}

/// The measurements of the epoch (`since`: only those after that mark), oldest first.
fn measurements(ctx: &Ctx, scope: &str, epoch: &str, since: i64) -> Result<Vec<Mark>> {
    let mut stmt = ctx.tx.prepare(
        "SELECT seq, fingerprint, measure, units, verdict FROM progress_marks
          WHERE scope = ?1 AND epoch = ?2 AND kind IN ('baseline', 'iteration') AND seq > ?3 ORDER BY seq",
    )?;
    let rows = stmt.query_map(params![scope, epoch, since], |r| {
        let units: Option<String> = r.get(3)?;
        Ok(Mark {
            seq: r.get(0)?,
            fingerprint: r.get(1)?,
            measure: r.get(2)?,
            units: units.and_then(|u| serde_json::from_str(&u).ok()),
            verdict: r.get(4)?,
        })
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// Whether a run the scope let through is still working (entered, not yet measured nor ended):
/// the ceiling it reached pauses the loop only once that run is over.
fn running(ctx: &Ctx, scope: &str) -> Result<bool> {
    Ok(ctx.tx.query_row(
        "SELECT EXISTS (SELECT 1 FROM progress_marks e JOIN visits v ON v.id = e.visit_id
                          WHERE e.scope = ?1 AND e.kind = 'entry' AND v.status != 'closed'
                            AND NOT EXISTS (SELECT 1 FROM progress_marks i WHERE i.kind = 'iteration' AND i.visit_id = e.visit_id))",
        [scope],
        |r| r.get(0),
    )?)
}

/// The runs the scope let through, measured or not.
fn runs_in_scope(ctx: &Ctx, scope: &str) -> Result<i64> {
    Ok(ctx.tx.query_row("SELECT COUNT(*) FROM progress_marks WHERE scope = ?1 AND kind = 'entry'", [scope], |r| r.get(0))?)
}

fn ceiling(ctx: &Ctx, scope: &str, policy: &ProgressPolicy) -> Result<i64> {
    let raised: Option<i64> =
        ctx.tx.query_row("SELECT MAX(ceiling) FROM progress_marks WHERE scope = ?1 AND kind = 'correction'", [scope], |r| {
            r.get(0)
        })?;
    Ok(raised.unwrap_or(0).max(policy.ceiling as i64))
}

/// Why the loop is paused, if it is: its ceiling is reached, or a run of this epoch stopped it and
/// no correction came after.
fn paused(ctx: &Ctx, place: &Place, policy: &ProgressPolicy, at_entry: bool) -> Result<Option<(String, String)>> {
    let (used, limit) = (runs_in_scope(ctx, &place.scope)?, ceiling(ctx, &place.scope, policy)?);
    if at_entry && used >= limit {
        return Ok(Some((
            "exhausted".into(),
            format!("it ran {used} times in this scope, which is its ceiling of {limit}, progress or not"),
        )));
    }
    let since = last_correction(ctx, &place.scope, &place.epoch)?;
    Ok(ctx
        .tx
        .query_row(
            "SELECT code, detail FROM progress_marks
              WHERE scope = ?1 AND epoch = ?2 AND kind = 'iteration' AND verdict = 'stop' AND seq > ?3
              ORDER BY seq DESC LIMIT 1",
            params![place.scope, place.epoch, since],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?)
}

struct Measured {
    fingerprint: String,
    measure: Option<Count>,
    unresolved: Option<Option<Count>>,
    eligible: Option<Option<Count>>,
}

fn measure(policy: &ProgressPolicy, vars: &Vars) -> Measured {
    let state: Map<String, Value> =
        policy.state.iter().map(|name| (name.clone(), lookup(vars, name).cloned().unwrap_or(Value::Null))).collect();
    let fingerprint = digest(&json!({ "state": state, "measure": lookup(vars, &policy.measure) }));
    Measured {
        fingerprint,
        measure: count(lookup(vars, &policy.measure)),
        unresolved: policy.unresolved_var().map(|v| count(lookup(vars, v))),
        eligible: policy.eligible.as_ref().map(|v| count(lookup(vars, v))),
    }
}

fn units_json(c: &Option<Count>) -> Option<String> {
    c.as_ref().and_then(|c| c.units.as_ref()).map(|u| serde_json::to_string(u).unwrap_or_default())
}

#[allow(clippy::too_many_arguments)]
fn insert(
    ctx: &Ctx,
    place: &Place,
    kind: &str,
    item: &Item,
    node: &Node,
    visit: Option<&str>,
    m: Option<&Measured>,
    verdict: &str,
    code: &str,
    detail: &str,
    ceiling: Option<i64>,
    actor: &str,
) -> Result<()> {
    let n = |c: &Option<Count>| c.as_ref().map(|c| c.n);
    let flat = |c: &Option<Option<Count>>| c.as_ref().and_then(|c| c.as_ref()).map(|c| c.n as i64);
    ctx.tx.execute(
        "INSERT INTO progress_marks (id, scope, epoch, kind, item_id, node_id, visit_id, measure, units, unresolved, unresolved_units,
                                     eligible, fingerprint, inputs, verdict, code, detail, ceiling, actor, at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, ?20)",
        params![
            new_id("prg"),
            place.scope,
            place.epoch,
            kind,
            item.id,
            node.id,
            visit,
            m.and_then(|m| n(&m.measure)),
            m.and_then(|m| units_json(&m.measure)),
            m.and_then(|m| flat(&m.unresolved)),
            m.and_then(|m| m.unresolved.as_ref().and_then(units_json)),
            m.and_then(|m| flat(&m.eligible)),
            m.map(|m| m.fingerprint.clone()).unwrap_or_default(),
            place.inputs,
            verdict,
            code,
            detail,
            ceiling,
            actor,
            now()
        ],
    )?;
    Ok(())
}

fn listed(units: Option<&BTreeSet<String>>) -> String {
    match units {
        Some(u) if !u.is_empty() => {
            let shown: Vec<&str> = u.iter().take(8).map(String::as_str).collect();
            format!(" ({}{})", shown.join(", "), if u.len() > shown.len() { ", …" } else { "" })
        }
        _ => String::new(),
    }
}

/// What one completed run found, against what came before it in its epoch.
fn judge(
    policy: &ProgressPolicy,
    m: &Measured,
    round: &[Mark],
    epoch: &[Mark],
    used: i64,
    limit: i64,
) -> (String, String, String) {
    let stop = |code: &str, detail: String| ("stop".to_string(), code.to_string(), detail);
    let Some(now) = &m.measure else {
        return stop("missing_measure", format!("'{}' holds no number, list or set to measure after this run", policy.measure));
    };
    if let Some(None) = &m.unresolved {
        let name = policy.unresolved_var().unwrap_or_default();
        return stop("missing_measure", format!("'{name}' holds no count or list of the units still unresolved after this run"));
    }
    if let Some(None) = &m.eligible {
        let name = policy.eligible.clone().unwrap_or_default();
        return stop(
            "missing_measure",
            format!("'{name}' holds no count or list of the units that can be worked on after this run"),
        );
    }
    let unresolved = m.unresolved.as_ref().and_then(|u| u.as_ref());
    if unresolved.is_some_and(|u| u.n <= 0.0) {
        return ("finished".into(), String::new(), "nothing remains unresolved".into());
    }
    if let (Some(Some(eligible)), Some(u)) = (&m.eligible, unresolved)
        && eligible.n <= 0.0
    {
        return stop(
            "no_eligible_work",
            format!(
                "no unit can be worked on, but {} remain unresolved{}: they are not done, and running again would not resolve them",
                u.n,
                listed(u.units.as_ref())
            ),
        );
    }
    let (mut verdict, mut detail) = ("progress".to_string(), String::new());
    // Runs that ended without a measurement have no state to compare.
    let states: Vec<&Mark> = round.iter().filter(|r| !r.fingerprint.is_empty()).collect();
    if let Some(previous) = states.last() {
        if previous.fingerprint == m.fingerprint {
            verdict = "repeated".into();
        } else if let Some(at) = states.iter().position(|r| r.fingerprint == m.fingerprint) {
            let back = states.len() - at;
            return stop(
                "oscillation",
                format!("it is back in the state it was in {back} measurements ago: it goes round in circles (A → B → A)"),
            );
        }
    }
    if verdict == "progress" && !epoch.is_empty() {
        let improved = match (policy.direction, &now.units) {
            (Direction::Increase, Some(units)) => {
                let seen: BTreeSet<&String> = epoch.iter().flat_map(|r| r.units.iter().flatten()).collect();
                units.iter().any(|u| !seen.contains(u))
            }
            (Direction::Increase, None) => epoch.iter().filter_map(|r| r.measure).all(|best| now.n > best),
            (Direction::Decrease, _) => epoch.iter().filter_map(|r| r.measure).all(|best| now.n < best),
        };
        if !improved {
            verdict = "no_progress".into();
        }
    }
    if verdict != "progress" {
        let streak = 1 + round
            .iter()
            .rev()
            .take_while(|r| matches!(r.verdict.as_str(), "repeated" | "no_progress" | "unmeasured"))
            .count();
        let unchanged = verdict == "repeated"
            && round
                .iter()
                .rev()
                .take_while(|r| r.verdict == "repeated" || r.verdict == "no_progress")
                .all(|r| r.verdict == "repeated");
        if streak as u32 > policy.allowance {
            return if unchanged {
                stop(
                    "repeated",
                    format!(
                        "its state did not change in {streak} run{} in a row (only the declared state is looked at: timestamps, attempt ids and logs are not)",
                        if streak == 1 { "" } else { "s" }
                    ),
                )
            } else {
                stop(
                    "no_progress",
                    format!(
                        "'{}' did not {} in {streak} run{} in a row; a changed state alone is not progress",
                        policy.measure,
                        if policy.direction == Direction::Decrease {
                            "go down past its lowest"
                        } else {
                            "go up past its highest"
                        },
                        if streak == 1 { "" } else { "s" }
                    ),
                )
            };
        }
        detail = format!("no progress ({streak} of the {} allowed)", policy.allowance);
    }
    if used >= limit {
        return stop("exhausted", format!("it reached its ceiling of {limit} runs in this scope"));
    }
    (verdict, String::new(), detail)
}

impl Run<'_> {
    /// Before the action of a loop runs again: is it paused? Records where it is measured, and
    /// a baseline when its round has none yet. `false`: it is paused, and says why.
    pub(super) fn progress_entry(&mut self, visit: &Visit, node: &Node) -> Result<bool> {
        let Some(policy) = node.progress() else { return Ok(true) };
        if visit.meta.get("revalidation").is_some() {
            return Ok(true);
        }
        let vars = self.vars_at(visit)?;
        // A person let the loop past its stop (an approved bypass of what it stood on): it runs.
        let let_through = crate::bypass::holds(self.ctx, self.item, self.graph, &node.id, "progress")?;
        let place = match place(self.ctx, self.item, node, &policy, &vars)? {
            Ok(p) => p,
            Err(problem) => {
                self.problem(visit, format!("The progress check of '{}' cannot tell its scope: {problem}.", node.label()))?;
                return Ok(false);
            }
        };
        if place.new_epoch {
            insert(
                self.ctx,
                &place,
                "epoch",
                self.item,
                node,
                Some(&visit.id),
                None,
                "",
                "",
                "its inputs were changed from outside the loop: a new epoch begins; what was measured before stays on record",
                None,
                "",
            )?;
        }
        // The run before this one ended without being measured (it failed, was interrupted or closed
        // by hand): that is a run without progress too.
        self.unmeasured(&place, &policy, node, &visit.id)?;
        if let Some((code, detail)) = paused(self.ctx, &place, &policy, true)?.filter(|_| let_through.is_none()) {
            let text = format!(
                "Paused by its progress check: {detail}. It goes on once a person records a correction with a reason{}.",
                if policy.inputs.is_empty() {
                    String::new()
                } else {
                    format!(", or its inputs ({}) change", policy.inputs.join(", "))
                }
            );
            set_meta(self.ctx, &visit.id, |m| {
                m.insert("problem".into(), json!(text));
                m.insert("progress_paused".into(), json!({ "code": code, "detail": detail, "scope": place.scope }));
                m.remove("scope");
            })?;
            return Ok(false);
        }
        let entered: bool = self.ctx.tx.query_row(
            "SELECT COUNT(*) > 0 FROM progress_marks WHERE visit_id = ?1 AND kind = 'entry'",
            [&visit.id],
            |r| r.get(0),
        )?;
        if !entered {
            insert(self.ctx, &place, "entry", self.item, node, Some(&visit.id), None, "", "", "", None, "")?;
        }
        let since = last_correction(self.ctx, &place.scope, &place.epoch)?;
        let measured = measure(&policy, &vars);
        if measurements(self.ctx, &place.scope, &place.epoch, since)?.is_empty() && measured.measure.is_some() {
            insert(self.ctx, &place, "baseline", self.item, node, Some(&visit.id), Some(&measured), "", "", "", None, "")?;
        }
        set_meta(self.ctx, &visit.id, |m| {
            m.remove("progress_paused");
            m.insert("progress".into(), json!({ "scope": place.scope, "epoch": place.epoch }));
            if let Some(b) = &let_through {
                m.insert("bypassed".into(), json!(b));
            }
        })?;
        Ok(true)
    }

    /// A run of the action of a loop completed by itself: it is measured, once. `true`: the
    /// measurement stopped the loop, and the run is held where it is (done, not moving on) until a
    /// person records a correction: what follows the loop does not run on a stopped loop's result.
    pub(super) fn progress_mark(&mut self, visit: &Visit, node: &Node) -> Result<bool> {
        let Some(policy) = node.progress() else { return Ok(false) };
        if visit.is_instance() || visit.meta.get("revalidation").is_some() {
            return Ok(false);
        }
        let vars = self.vars_at(visit)?;
        let mut place = match place(self.ctx, self.item, node, &policy, &vars)? {
            Ok(p) => p,
            Err(_) => return Ok(false),
        };
        // Held or not by where the loop is now: inputs changed from outside since start a new epoch.
        let now_at = place.clone();
        // Measured where it was entered, whatever the run itself changed.
        if let Some(entered) = visit.meta.get("progress") {
            place.scope = entered["scope"].as_str().unwrap_or(&place.scope).to_string();
            place.epoch = entered["epoch"].as_str().unwrap_or(&place.epoch).to_string();
        }
        let done: bool = self.ctx.tx.query_row(
            "SELECT COUNT(*) > 0 FROM progress_marks WHERE visit_id = ?1 AND kind = 'iteration'",
            [&visit.id],
            |r| r.get(0),
        )?;
        if !done {
            let since = last_correction(self.ctx, &place.scope, &place.epoch)?;
            let epoch = measurements(self.ctx, &place.scope, &place.epoch, 0)?;
            let round: Vec<Mark> = epoch.iter().filter(|m| m.seq > since).cloned().collect();
            let (used, limit) = (runs_in_scope(self.ctx, &place.scope)?, ceiling(self.ctx, &place.scope, &policy)?);
            let measured = measure(&policy, &vars);
            let (verdict, code, detail) = judge(&policy, &measured, &round, &epoch, used, limit);
            let m = Some(&measured);
            insert(
                self.ctx,
                &place,
                "iteration",
                self.item,
                node,
                Some(&visit.id),
                m,
                &verdict,
                &code,
                &detail,
                None,
                ENGINE_ACTOR,
            )?;
        }
        let let_through = crate::bypass::holds(self.ctx, self.item, self.graph, &node.id, "progress")?;
        let Some((code, detail)) = paused(self.ctx, &now_at, &policy, false)?.filter(|_| let_through.is_none()) else {
            set_meta(self.ctx, &visit.id, |m| {
                m.remove("progress_paused");
                if let Some(b) = &let_through {
                    m.insert("bypassed".into(), json!(b));
                }
            })?;
            return Ok(false);
        };
        let text = format!(
            "Stopped by its progress check: {detail}. This run is held here, and the loop goes on once a person records a correction with a reason{}.",
            if policy.inputs.is_empty() {
                String::new()
            } else {
                format!(", or its inputs ({}) are changed from outside it", policy.inputs.join(", "))
            }
        );
        set_meta(self.ctx, &visit.id, |m| {
            m.insert("work_done".into(), json!(true));
            m.insert("problem".into(), json!(text));
            m.insert("progress_paused".into(), json!({ "code": code, "detail": detail, "scope": place.scope }));
            m.remove("scope");
        })?;
        Ok(true)
    }

    /// The last run let through before `current` that ended without a measurement: recorded as a
    /// run without progress, which the allowance holds like any other.
    fn unmeasured(&mut self, place: &Place, policy: &ProgressPolicy, node: &Node, current: &str) -> Result<()> {
        let last: Option<String> = self
            .ctx
            .tx
            .query_row(
                "SELECT e.visit_id FROM progress_marks e JOIN visits v ON v.id = e.visit_id
                  WHERE e.scope = ?1 AND e.epoch = ?2 AND e.kind = 'entry' AND e.visit_id != ?3 AND v.status = 'closed'
                    AND NOT EXISTS (SELECT 1 FROM progress_marks i WHERE i.kind = 'iteration' AND i.visit_id = e.visit_id)
                  ORDER BY e.seq DESC LIMIT 1",
                params![place.scope, place.epoch, current],
                |r| r.get(0),
            )
            .optional()?;
        let Some(last) = last else { return Ok(()) };
        let since = last_correction(self.ctx, &place.scope, &place.epoch)?;
        let round = measurements(self.ctx, &place.scope, &place.epoch, since)?;
        let streak = 1 + round
            .iter()
            .rev()
            .take_while(|r| matches!(r.verdict.as_str(), "repeated" | "no_progress" | "unmeasured"))
            .count();
        let (verdict, code, detail) = if streak as u32 > policy.allowance {
            (
                "stop",
                "missing_measure",
                format!(
                    "{streak} run{} in a row ended without a measurement (it failed, was interrupted or closed by hand) or without progress",
                    if streak == 1 { "" } else { "s" }
                ),
            )
        } else {
            ("unmeasured", "", format!("ended without a measurement ({streak} of the {} allowed)", policy.allowance))
        };
        let blank = Measured { fingerprint: String::new(), measure: None, unresolved: None, eligible: None };
        insert(
            self.ctx,
            place,
            "iteration",
            self.item,
            node,
            Some(&last),
            Some(&blank),
            verdict,
            code,
            &detail,
            None,
            ENGINE_ACTOR,
        )
    }
}

const ENGINE_ACTOR: &str = "";

/// What keeps the item from ending: a loop whose last measurement still counts unresolved units.
/// `end`: the end event that would be reached (only loops of its sub-process or above count), or
/// none when the item would complete with nothing left open.
pub(super) fn unfinished(ctx: &Ctx, item: &Item, graph: &Graph, end: Option<&Node>) -> Result<Vec<super::gates::Unmet>> {
    use super::gates::Unmet;
    let mut reasons = Vec::new();
    for p in graph.nodes.iter() {
        let Some(policy) = p.progress() else { continue };
        if policy.unresolved_var().is_none() {
            continue;
        }
        if crate::bypass::holds(ctx, item, graph, &p.id, "progress")?.is_some() {
            continue;
        }
        if let Some(end) = end
            && end.parent.is_some()
            && end.parent != p.parent
        {
            continue;
        }
        let visited: bool = ctx.tx.query_row(
            "SELECT COUNT(*) > 0 FROM visits WHERE item_id = ?1 AND node_id = ?2",
            params![item.id, p.id],
            |r| r.get(0),
        )?;
        if !visited {
            continue;
        }
        let place = match place(ctx, item, p, &policy, item.vars())? {
            Ok(place) => place,
            Err(problem) => {
                reasons.push(Unmet::progress(
                    &p.id,
                    format!("the progress check of '{}' cannot tell its scope: {problem}", p.label()),
                ));
                continue;
            }
        };
        let last: Option<(Option<i64>, Option<String>)> = ctx
            .tx
            .query_row(
                "SELECT unresolved, unresolved_units FROM progress_marks WHERE scope = ?1 AND kind = 'iteration' ORDER BY seq DESC LIMIT 1",
                [&place.scope],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        match last {
            None => reasons.push(Unmet::progress(&p.id, format!("'{}' has not measured what remains of its work", p.label()))),
            Some((Some(0), _)) => {}
            Some((left, units)) => {
                let units: Option<BTreeSet<String>> = units.and_then(|u| serde_json::from_str(&u).ok());
                reasons.push(Unmet::progress(
                    &p.id,
                    format!(
                        "'{}' leaves {} unresolved{}: the loop is not finished, whatever was accepted on the way",
                        p.label(),
                        left.map(|n| n.to_string()).unwrap_or_else(|| "some".into()),
                        listed(units.as_ref())
                    ),
                ));
            }
        }
    }
    Ok(reasons)
}

/// What a loop's step stands on now: the latest mark of its scope. An approved bypass of its
/// unresolved units waives exactly this, and no longer holds once the loop goes round again.
pub(crate) fn standing(ctx: &Ctx, item: &Item, node: &Node) -> Result<Value> {
    let Some(policy) = node.progress() else { return Ok(json!({ "mark": null })) };
    let Ok(place) = place(ctx, item, node, &policy, item.vars())? else { return Ok(json!({ "mark": null })) };
    let mark: Option<i64> = ctx
        .tx
        .query_row("SELECT MAX(seq) FROM progress_marks WHERE scope = ?1", [&place.scope], |r| r.get(0))
        .optional()?
        .flatten();
    Ok(json!({ "scope": place.scope, "mark": mark }))
}

/// A person corrects a paused loop, with a reason: the loop goes on, compared afresh from here.
/// `ceiling`: a new ceiling, for a loop that reached its own.
pub fn resume(
    ctx: &Ctx,
    item: &mut Item,
    graph: &Graph,
    node_id: &str,
    reason: &str,
    actor: &str,
    raise: Option<u32>,
) -> Result<Value> {
    let node = graph.node(node_id).ok_or_else(|| AppError::not_found("node", node_id))?;
    let policy = node.progress().ok_or_else(|| AppError::invalid(format!("'{}' has no progress check", node.label())))?;
    if reason.trim().is_empty() {
        return Err(AppError::invalid("say what was corrected (reason): the correction is kept with the loop's history"));
    }
    let place = place(ctx, item, node, &policy, item.vars())?
        .map_err(|problem| AppError::invalid(format!("the scope cannot be told: {problem}")))?;
    let Some((code, detail)) = paused(ctx, &place, &policy, !running(ctx, &place.scope)?)? else {
        return Err(AppError::conflict(format!("the loop of '{}' is not paused: there is nothing to correct", node.label())));
    };
    let used = runs_in_scope(ctx, &place.scope)?;
    if code == "exhausted" && raise.is_none_or(|c| i64::from(c) <= used) {
        return Err(AppError::conflict(format!(
            "the loop of '{}' reached its ceiling ({used} runs): give a higher ceiling with the correction",
            node.label()
        )));
    }
    insert(
        ctx,
        &place,
        "correction",
        item,
        node,
        None,
        None,
        "",
        &code,
        &format!("{reason} (it was paused: {detail})"),
        raise.map(i64::from),
        actor,
    )?;
    super::advance(ctx, item, graph)?;
    Ok(json!({ "resumed": node.id, "scope": place.scope }))
}

/// What the progress checks of the item's loops measured, and why one is paused.
pub fn report(ctx: &Ctx, item: &Item, graph: &Graph) -> Result<Value> {
    let mut loops = Vec::new();
    for node in graph.nodes.iter() {
        let Some(policy) = node.progress() else { continue };
        let place = match place(ctx, item, node, &policy, item.vars())? {
            Ok(p) => p,
            Err(problem) => {
                loops.push(json!({ "node_id": node.id, "node_name": node.label(), "policy": policy, "problem": problem }));
                continue;
            }
        };
        let paused = paused(ctx, &place, &policy, !running(ctx, &place.scope)?)?;
        let mut stmt = ctx.tx.prepare(
            "SELECT seq, epoch, kind, item_id, visit_id, measure, units, unresolved, eligible, verdict, code, detail, ceiling, actor, at
               FROM progress_marks WHERE scope = ?1 ORDER BY seq DESC LIMIT 200",
        )?;
        let marks: Vec<Value> = stmt
            .query_map([&place.scope], |r| {
                let units: Option<String> = r.get(6)?;
                let epoch: String = r.get(1)?;
                Ok(json!({
                    "seq": r.get::<_, i64>(0)?, "epoch": epoch.chars().take(12).collect::<String>(), "kind": r.get::<_, String>(2)?,
                    "item_id": r.get::<_, String>(3)?, "visit_id": r.get::<_, Option<String>>(4)?, "measure": r.get::<_, Option<f64>>(5)?,
                    "units": units.and_then(|u| serde_json::from_str::<Value>(&u).ok()), "unresolved": r.get::<_, Option<i64>>(7)?,
                    "eligible": r.get::<_, Option<i64>>(8)?, "verdict": r.get::<_, String>(9)?, "code": r.get::<_, String>(10)?,
                    "detail": r.get::<_, String>(11)?, "ceiling": r.get::<_, Option<i64>>(12)?, "actor": r.get::<_, String>(13)?,
                    "at": r.get::<_, String>(14)?,
                }))
            })?
            .collect::<rusqlite::Result<_>>()?;
        loops.push(json!({
            "node_id": node.id, "node_name": node.label(), "policy": policy, "scope": place.scope,
            "epoch": place.epoch.chars().take(12).collect::<String>(),
            "runs": runs_in_scope(ctx, &place.scope)?, "ceiling": ceiling(ctx, &place.scope, &policy)?,
            "paused": paused.map(|(code, detail)| json!({ "code": code, "detail": detail })),
            "marks": marks,
        }));
    }
    Ok(json!({ "loops": loops }))
}
