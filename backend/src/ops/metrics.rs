//! Campaign reporting (plan, slice I): what a set of runs achieved, counted once, each count with
//! what it is made of. One computation for the desktop and for a published revision: it reads the
//! engine's own verdicts (the gate report of each run, its visits, attempts, receipts, progress
//! marks) and takes the moment open intervals are counted to (`as_of`) as an input, so a published
//! report is the same numbers as the local one at the moment the revision was taken.
//!
//! Counting units, so nothing is counted twice:
//! - a *run* is an item; items a call activity sent out (`parent_item_id`) are *child runs*, counted
//!   apart from the runs that called them, in the group of their own process;
//! - an *obligation* is one mandatory action of one run, judged by the latest visit there and its
//!   receipt, on the definition the run is pinned to: a parallel join or a repeated action does not
//!   make more of it;
//! - task time sums the stays in actions, not in what holds other states (a sub-process, a call, a
//!   repeated action), whose time is already the time of what is inside.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{Value, json};

use super::{Ctx, Op, op};
use crate::db::{self, Item, now, seconds_between};
use crate::error::{AppError, Result};
use crate::model::{Graph, Role};

pub fn ops() -> Vec<Op> {
    vec![op(
        "report_campaign",
        "GET",
        "/reports/campaign",
        "Campaign report: the runs of a campaign (or of a project, or of the whole workspace when neither is given), grouped by process, definition revision and input epoch. Execution (not started, in progress, completed) is kept apart from acceptance (accepted, partial, refused, blocked, stale, pending, no obligations). Obligation coverage, remaining units, evidence, attempts and retries, rework, progress iterations, current waits, current and historical outcomes, elapsed and summed task time. Every count lists what it is made of (`contributors`), and `definitions` says for each its unit, denominator, exclusions and time basis. `as_of` is the moment open intervals are counted to (default: now). Archived runs are left out.",
        report_campaign,
    )]
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CampaignInput {
    /// The runs of one campaign.
    pub campaign_id: Option<String>,
    /// The runs of one project (all its campaigns, and runs in none).
    pub project_id: Option<String>,
    /// Only the runs of one process.
    pub process_id: Option<String>,
    /// The moment open intervals are counted to (RFC 3339). Default: now.
    pub as_of: Option<String>,
}

/// The counts of one group, each with what it is made of.
#[derive(Default)]
struct Tally {
    counts: BTreeMap<String, i64>,
    contributors: BTreeMap<String, Vec<Value>>,
    remaining: BTreeMap<String, i64>,
    current_outcomes: BTreeMap<String, i64>,
    historical_outcomes: BTreeMap<String, i64>,
    first_start: Option<String>,
    last_end: Option<String>,
    open_runs: i64,
    task_seconds: f64,
}

impl Tally {
    fn add(&mut self, key: &str, by: Value) {
        *self.counts.entry(key.to_string()).or_default() += 1;
        self.contributors.entry(key.to_string()).or_default().push(by);
    }
    fn add_n(&mut self, key: &str, n: i64, by: Value) {
        *self.counts.entry(key.to_string()).or_default() += n;
        self.contributors.entry(key.to_string()).or_default().push(by);
    }
    fn count(&self, key: &str) -> i64 {
        self.counts.get(key).copied().unwrap_or(0)
    }
    fn merge_counts(&mut self, other: &Tally) {
        for (k, v) in &other.counts {
            *self.counts.entry(k.clone()).or_default() += v;
        }
        for (k, v) in &other.remaining {
            *self.remaining.entry(k.clone()).or_default() += v;
        }
        for (k, v) in &other.current_outcomes {
            *self.current_outcomes.entry(k.clone()).or_default() += v;
        }
        for (k, v) in &other.historical_outcomes {
            *self.historical_outcomes.entry(k.clone()).or_default() += v;
        }
        self.first_start = [self.first_start.take(), other.first_start.clone()].into_iter().flatten().min();
        self.last_end = [self.last_end.take(), other.last_end.clone()].into_iter().flatten().max();
        self.open_runs += other.open_runs;
        self.task_seconds += other.task_seconds;
    }
    fn value(&self, as_of: &str, contributors: bool) -> Value {
        let accepted = self.count("obligations.accepted");
        let known = ["accepted", "refused", "stale", "blocked", "cancelled", "unproven", "pending"]
            .iter()
            .map(|s| self.count(&format!("obligations.{s}")))
            .sum::<i64>();
        let undecided = self.count("obligations.undecided");
        // Unknown is not 100%: with obligations still undecided there is no denominator yet.
        let coverage = if undecided > 0 {
            json!({ "numerator": accepted, "denominator": { "kind": "at_least", "value": known + undecided,
                    "why": format!("{undecided} obligation(s) of unfinished runs may or may not be reached") }, "value": null })
        } else if known == 0 {
            json!({ "numerator": accepted, "denominator": { "kind": "empty", "value": 0,
                    "why": if self.count("runs.total") == 0 { "no runs" } else { "no mandatory actions on the routes taken" } }, "value": null })
        } else {
            json!({ "numerator": accepted, "denominator": { "kind": "known", "value": known, "why": "" },
                    "value": accepted as f64 / known as f64 })
        };
        let end = if self.open_runs > 0 { Some(as_of.to_string()) } else { self.last_end.clone() };
        let elapsed = match (&self.first_start, &end) {
            (Some(a), Some(b)) => seconds_between(a, b),
            _ => None,
        };
        let mut out = json!({
            "counts": self.counts,
            "coverage": coverage,
            "remaining": self.remaining.iter().map(|(units, n)| json!({ "units": units, "count": n })).collect::<Vec<_>>(),
            "outcomes": { "current": self.current_outcomes, "historical": self.historical_outcomes },
            "time": { "first_start": self.first_start, "end": end, "elapsed_seconds": elapsed,
                      "task_seconds": self.task_seconds, "open_runs": self.open_runs },
        });
        if contributors {
            out["contributors"] = json!(self.contributors);
        }
        out
    }
}

/// The nodes an open run can still reach from where it is: following flows, into the sub-processes it
/// reaches (their start events and event sub-processes), and the boundary events on what it reaches.
fn reachable(graph: &Graph, from: impl IntoIterator<Item = String>) -> BTreeSet<String> {
    let mut seen = BTreeSet::new();
    let mut todo: Vec<String> = from.into_iter().collect();
    while let Some(id) = todo.pop() {
        if !seen.insert(id.clone()) {
            continue;
        }
        for e in graph.edges.iter().filter(|e| e.is_flow() && e.source == id) {
            todo.push(e.target.clone());
        }
        for n in &graph.nodes {
            let on_it = n.attached_to.as_deref() == Some(id.as_str());
            let starts_inside = n.parent.as_deref() == Some(id.as_str()) && (n.role() == Role::Start || n.is_event_sub());
            if on_it || starts_inside {
                todo.push(n.id.clone());
            }
        }
    }
    seen
}

fn rows(ctx: &Ctx, sql: &str, params: &[&dyn rusqlite::ToSql]) -> Result<Vec<Vec<Value>>> {
    let mut stmt = ctx.tx.prepare(sql)?;
    let n = stmt.column_count();
    let out = stmt
        .query_map(params, |r| {
            (0..n)
                .map(|i| {
                    Ok(match r.get_ref(i)? {
                        rusqlite::types::ValueRef::Null => Value::Null,
                        rusqlite::types::ValueRef::Integer(v) => json!(v),
                        rusqlite::types::ValueRef::Real(v) => json!(v),
                        rusqlite::types::ValueRef::Text(t) => json!(String::from_utf8_lossy(t)),
                        rusqlite::types::ValueRef::Blob(_) => Value::Null,
                    })
                })
                .collect()
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(out)
}

fn text(v: &Value) -> String {
    v.as_str().unwrap_or_default().to_string()
}

pub fn report_campaign(ctx: &Ctx, input: CampaignInput) -> Result<Value> {
    let as_of = input.as_of.clone().unwrap_or_else(now);
    let mut project = input.project_id.clone();
    let mut campaign_name = None;
    if let Some(c) = &input.campaign_id {
        let found = rows(ctx, "SELECT project_id, name FROM campaigns WHERE id = ?1", &[c])?;
        let row = found.first().ok_or_else(|| AppError::not_found("campaign", c))?;
        if project.as_ref().is_some_and(|p| *p != text(&row[0])) {
            return Err(AppError::invalid(format!("campaign '{c}' is not in project '{}'", project.unwrap_or_default())));
        }
        project = Some(text(&row[0]));
        campaign_name = Some(text(&row[1]));
    }
    let ids = rows(
        ctx,
        "SELECT i.id FROM items i JOIN processes p ON p.id = i.process_id
          WHERE p.kind = 'process' AND i.archived_at IS NULL
            AND (?1 IS NULL OR i.campaign_id = ?1) AND (?2 IS NULL OR p.project_id = ?2) AND (?3 IS NULL OR i.process_id = ?3)
          ORDER BY i.created_at, i.id",
        &[&input.campaign_id, &project, &input.process_id],
    )?;
    let lock_waits = crate::locks::waiting_now(ctx)?;
    let mut processes: HashMap<String, db::Process> = HashMap::new();
    let mut campaigns: HashMap<String, String> = HashMap::new();
    let mut groups: BTreeMap<(String, String, String, String), Tally> = BTreeMap::new();

    for row in ids {
        let item = db::load_item(ctx.tx, &text(&row[0]))?;
        if !processes.contains_key(&item.process_id) {
            processes.insert(item.process_id.clone(), db::load_process(ctx.tx, &item.process_id)?);
        }
        let process = &processes[&item.process_id];
        let graph = crate::snapshot::graph_of_item(ctx.tx, &item)?;
        let revision = match &item.snapshot_id {
            Some(s) => {
                format!("v{} (pinned)", crate::snapshot::summary(ctx.tx, s)?["version"].as_i64().unwrap_or(process.version))
            }
            None => format!("v{} (live)", process.version),
        };
        let epoch = epoch_of(ctx, &item)?;
        let campaign = item.campaign_id.clone().unwrap_or_default();
        if !campaign.is_empty() && !campaigns.contains_key(&campaign) {
            let name = rows(ctx, "SELECT name FROM campaigns WHERE id = ?1", &[&campaign])?;
            campaigns.insert(campaign.clone(), name.first().map(|r| text(&r[0])).unwrap_or_default());
        }
        let tally = groups.entry((campaign, item.process_id.clone(), revision, epoch)).or_default();
        let before: BTreeMap<String, usize> = tally.contributors.iter().map(|(k, v)| (k.clone(), v.len())).collect();
        count_run(ctx, tally, &item, &graph, &as_of, &lock_waits)?;
        // Each contributor says which run it is of and, for a step, which step, by name.
        for (key, list) in tally.contributors.iter_mut() {
            for c in list.iter_mut().skip(before.get(key).copied().unwrap_or(0)) {
                c["run"] = json!(item.name);
                if let Some(node) = c["node_id"].as_str().and_then(|n| graph.node(n))
                    && c.get("node_name").is_none_or(Value::is_null)
                {
                    c["node_name"] = json!(if node.name.is_empty() { &node.id } else { &node.name });
                }
            }
        }
    }

    let mut totals = Tally::default();
    let mut out_groups = Vec::new();
    for ((campaign, process_id, revision, epoch), tally) in &groups {
        totals.merge_counts(tally);
        let mut g = tally.value(&as_of, true);
        g["key"] = json!({
            "campaign_id": if campaign.is_empty() { Value::Null } else { json!(campaign) },
            "campaign_name": campaigns.get(campaign),
            "process_id": process_id, "process_name": processes[process_id].name,
            "revision": revision, "epoch": epoch,
        });
        out_groups.push(g);
    }
    Ok(json!({
        "as_of": as_of,
        "scope": { "campaign_id": input.campaign_id, "campaign_name": campaign_name, "project_id": project, "process_id": input.process_id },
        "totals": totals.value(&as_of, false),
        "groups": out_groups,
        "definitions": definitions(),
    }))
}

/// The input epoch of a run: the latest version of each declared input it has, or `initial`.
fn epoch_of(ctx: &Ctx, item: &Item) -> Result<String> {
    let versions =
        rows(ctx, "SELECT name, MAX(version) FROM input_versions WHERE item_id = ?1 GROUP BY name ORDER BY name", &[&item.id])?;
    if versions.is_empty() {
        return Ok("initial".into());
    }
    Ok(versions.iter().map(|r| format!("{} v{}", text(&r[0]), r[1])).collect::<Vec<_>>().join(", "))
}

fn count_run(
    ctx: &Ctx,
    t: &mut Tally,
    item: &Item,
    graph: &Graph,
    as_of: &str,
    lock_waits: &[(String, String, Vec<String>)],
) -> Result<()> {
    let run = json!({ "item_id": item.id, "name": item.name });
    let finished = item.status == "completed";
    t.add("runs.total", run.clone());
    t.add(if item.parent_item_id.is_some() { "runs.child" } else { "runs.top_level" }, run.clone());
    t.add(&format!("runs.status.{}", item.status), run.clone());
    if let Some(s) = &item.started_at {
        t.first_start = [t.first_start.take(), Some(s.clone())].into_iter().flatten().min();
    }
    if finished {
        if let Some(c) = &item.completed_at {
            t.last_end = [t.last_end.take(), Some(c.clone())].into_iter().flatten().max();
        }
        *t.current_outcomes
            .entry(if item.outcome.is_empty() { "completed".into() } else { item.outcome.clone() })
            .or_default() += 1;
    } else {
        t.open_runs += 1;
    }

    // Obligations, from the engine's own verdicts.
    let report = crate::engine::gate_report(ctx, item, graph)?;
    let open: Vec<String> = db::open_visits(ctx.tx, &item.id)?.into_iter().map(|v| v.node_id).collect();
    let visited_any = !db::item_visits(ctx.tx, &item.id)?.is_empty();
    // An event sub-process of the process can start whenever its event comes, while the run is open.
    let anytime = graph.nodes.iter().filter(|n| n.parent.is_none() && n.is_event_sub()).map(|n| n.id.clone());
    let ahead = if finished {
        BTreeSet::new()
    } else if visited_any {
        reachable(graph, open.into_iter().chain(anytime))
    } else {
        let starts = graph.nodes.iter().filter(|n| n.parent.is_none() && n.role() == Role::Start).map(|n| n.id.clone());
        reachable(graph, starts.chain(anytime))
    };
    let mut seen: BTreeMap<&str, i64> = BTreeMap::new();
    for g in report["gates"].as_array().into_iter().flatten().filter(|g| g["mandatory"] == json!(true)) {
        let node = text(&g["node_id"]);
        let bucket = match g["state"].as_str().unwrap_or_default() {
            "accepted" => "accepted",
            "rejected" => "refused",
            "stale" => "stale",
            "blocked" => "blocked",
            "cancelled" => "cancelled",
            "waiting" | "running" => "pending",
            "not_reached" if ahead.contains(&node) => "undecided",
            "not_reached" => "excluded",
            _ => "unproven",
        };
        *seen.entry(bucket).or_default() += 1;
        let by = json!({ "item_id": item.id, "node_id": node, "node_name": g["node_name"], "receipt_id": g["receipt_id"] });
        t.add(&format!("obligations.{bucket}"), by.clone());
        if bucket == "accepted" {
            let receipt = text(&g["receipt_id"]);
            let found = rows(
                ctx,
                "SELECT SUM(e.verified = 'bytes'), SUM(e.verified = 'citation') FROM receipts r JOIN evidence e
                  ON e.kind = 'result' AND e.item_id = r.item_id AND e.visit_id = r.visit_id
                 AND (r.operation_id IS NULL OR e.operation_id = r.operation_id)
                  WHERE r.id = ?1",
                &[&receipt],
            )?;
            let (bytes, citations) =
                found.first().map(|r| (r[0].as_i64().unwrap_or(0), r[1].as_i64().unwrap_or(0))).unwrap_or((0, 0));
            t.add(
                if bytes > 0 {
                    "evidence.bytes"
                } else if citations > 0 {
                    "evidence.citation"
                } else {
                    "evidence.none"
                },
                by,
            );
        }
    }
    for r in report["receipts"].as_array().into_iter().flatten() {
        let outcome = text(&r["outcome"]);
        if r["status"] != json!("current") {
            *t.historical_outcomes.entry(outcome).or_default() += 1;
            t.add(
                "receipts.historical",
                json!({ "item_id": item.id, "node_id": r["node_id"], "receipt_id": r["id"], "status": r["status"] }),
            );
        }
    }
    let obligations: i64 = seen.iter().filter(|(k, _)| **k != "excluded").map(|(_, v)| v).sum();
    let acceptance = if obligations == 0 {
        "no_obligations"
    } else if seen.contains_key("refused") {
        "refused"
    } else if seen.contains_key("stale") {
        "stale"
    } else if seen.contains_key("blocked") {
        "blocked"
    } else if finished && seen.get("accepted") == Some(&obligations) {
        "accepted"
    } else if seen.contains_key("accepted") {
        "partial"
    } else {
        "pending"
    };
    t.add(&format!("runs.acceptance.{acceptance}"), run.clone());

    // Visits: rework, and the time spent in actions.
    let visits = db::item_visits(ctx.tx, &item.id)?;
    let mut entries: BTreeMap<String, i64> = BTreeMap::new();
    for v in &visits {
        let Some(node) = graph.node(&v.node_id) else { continue };
        if !v.is_instance() && node.role() != Role::GateParallel {
            *entries.entry(v.node_id.clone()).or_default() += 1;
        }
        let holds = v.holds_inner() || matches!(node.kind.as_str(), "bpmn:subProcess" | "bpmn:callActivity");
        if node.role() == Role::Action && !holds {
            let from = v.started_at.clone().unwrap_or_else(|| v.entered_at.clone());
            let to = v.closed_at.clone().unwrap_or_else(|| as_of.to_string());
            t.task_seconds += seconds_between(&from, &to).unwrap_or(0.0).max(0.0);
        }
    }
    for (node, n) in entries.iter().filter(|(_, n)| **n > 1) {
        t.add_n("iterations.rework_entries", n - 1, json!({ "item_id": item.id, "node_id": node, "entries": n }));
    }

    // Attempts and retries of commands.
    for a in rows(
        ctx,
        "SELECT a.attempt_id, a.attempt, a.status, j.node_id FROM job_attempts a JOIN jobs j ON j.id = a.job_id
          WHERE j.item_id = ?1 ORDER BY a.started_at, a.attempt_id",
        &[&item.id],
    )? {
        let by = json!({ "item_id": item.id, "node_id": a[3], "attempt_id": a[0], "attempt": a[1], "status": a[2] });
        t.add("iterations.attempts", by.clone());
        if a[1].as_i64().unwrap_or(1) > 1 {
            t.add("iterations.retries", by.clone());
        }
        if matches!(a[2].as_str(), Some("failed" | "lost" | "uncertain")) {
            t.add("iterations.failed_attempts", by);
        }
    }

    // Rounds of loops with a progress check, and the units they still have to do.
    let mut latest: BTreeMap<String, (i64, String)> = BTreeMap::new();
    for m in rows(
        ctx,
        "SELECT kind, verdict, node_id, visit_id, unresolved, unresolved_units FROM progress_marks WHERE item_id = ?1 ORDER BY seq",
        &[&item.id],
    )? {
        if m[0] == json!("iteration") {
            let key = if m[1] == json!("progress") { "iterations.progress" } else { "iterations.no_progress" };
            t.add(key, json!({ "item_id": item.id, "node_id": m[2], "visit_id": m[3], "verdict": m[1] }));
        }
        if let Some(n) = m[4].as_i64() {
            latest.insert(text(&m[2]), (n, text(&m[5])));
        }
    }
    if !finished {
        for (node, (n, units)) in latest {
            let units = if units.is_empty() { "units".to_string() } else { units };
            *t.remaining.entry(units.clone()).or_default() += n;
            t.contributors
                .entry("remaining".into())
                .or_default()
                .push(json!({ "item_id": item.id, "node_id": node, "count": n, "units": units }));
        }
    }

    // What it waits for now (these are not kept as history: live at `as_of`).
    for (holder, node, why) in lock_waits.iter().filter(|(i, _, _)| *i == item.id) {
        t.add("waits.locks", json!({ "item_id": holder, "node_name": node, "waits_for": why }));
    }
    for r in rows(
        ctx,
        "SELECT id, node_id, status, created_at FROM external_requests WHERE item_id = ?1 AND status IN ('pending', 'claimed', 'running')",
        &[&item.id],
    )? {
        t.add(
            "waits.external",
            json!({ "item_id": item.id, "request_id": r[0], "node_id": r[1], "status": r[2], "since": r[3] }),
        );
    }
    Ok(())
}

/// What each figure is: its unit, what it is divided by, what it leaves out, and its time basis.
fn definitions() -> Value {
    json!({
        "runs": { "unit": "runs (items)", "basis": "the items of the scope, archived ones left out; a child run (an item a call activity sent out) is counted apart, in the group of its own process", "execution": "not started, in progress, completed: where the engine is, not whether the result is accepted" },
        "runs.acceptance": { "unit": "runs", "rule": "refused: an obligation has a current result that is not accepted; stale: one rests on a replaced input; blocked: one cannot go on; accepted: finished and every applicable obligation accepted; partial: some accepted, not all; pending: none accepted yet; no obligations: nothing mandatory on its route, so acceptance is not known (not counted as accepted)" },
        "obligations": { "unit": "obligations: one mandatory action of one run, judged by its latest visit and receipt, on the definition the run is pinned to", "excluded": "actions a finished run did not reach (unselected alternatives), and actions an open run can no longer reach", "undecided": "actions an open run has not reached and still can: not counted in the denominator, which is then unknown", "historical": "superseded and stale receipts are history, not current results" },
        "coverage": { "unit": "obligations", "numerator": "obligations with a current accepted receipt", "denominator": "applicable obligations: reached by their runs, unselected alternatives excluded; unknown (at least n) while open runs may still reach more; empty when there are none", "basis": "as of `as_of`" },
        "evidence": { "unit": "accepted obligations", "rule": "bytes: Tracegate holds the result's evidence and checked its digest; citation: only a locator and a digest someone gave; none: the result cites nothing" },
        "iterations": { "attempts": "attempts of commands, each counted once", "retries": "attempts after the first of the same run of a command", "failed_attempts": "attempts that failed, were lost or are in doubt", "rework_entries": "entries into a state beyond the first of the same run (a parallel join entered once per branch and the runs of a repeated action are not rework)", "progress": "rounds of a loop with a progress check, judged progress or not" },
        "remaining": { "unit": "as the loop's measure says (counts with different units are kept apart)", "rule": "the latest measure of each loop of an open run" },
        "waits": { "unit": "work waiting now", "basis": "live at `as_of`: waits are not kept as history" },
        "time": { "elapsed": "wall-clock from the first start to the last completion, or to `as_of` while a run is open", "task": "the sum of the stays in actions (parallel ones add up), from their start (or entry) to their close, or to `as_of` while open; stays in a sub-process, a call or a repeated action are not added, their insides are" },
    })
}
