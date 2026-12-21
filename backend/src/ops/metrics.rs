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

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use tracegate_types::report::{self, Part};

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
        "Campaign report: the runs of a campaign (or of a project, or of the whole workspace when neither is given: each project's report at one moment, merged as the publication service merges published ones, `scope.projects` naming them), grouped by process, definition revision and input epoch. Execution (not started, in progress, completed) is kept apart from acceptance (accepted, partial, refused, blocked, stale, pending, no obligations). Obligation coverage, remaining units, evidence, attempts and retries, rework, progress iterations, current waits, current and historical outcomes, elapsed and summed task time. Every count lists what it is made of (`contributors`), and `definitions` says for each its unit, denominator, exclusions and time basis. `as_of` is the moment the report is of (default: now): the runs, definitions, results and waits as they stood then, rebuilt from the journal, and open intervals counted to it; a moment still to come is now. Archived runs are counted, in their own figure too (`runs.archived`) and marked `archived` where they are listed; `archived: false` leaves them out.",
        report_campaign,
    )
    .dated()]
}

#[derive(Deserialize, JsonSchema, Clone)]
#[serde(deny_unknown_fields)]
pub struct CampaignInput {
    /// The runs of one campaign.
    pub campaign_id: Option<String>,
    /// The runs of one project (all its campaigns, and runs in none).
    pub project_id: Option<String>,
    /// Only the runs of one process.
    pub process_id: Option<String>,
    /// Archived runs (put away instead of deleted, because evidence refers to them): counted, in
    /// their own figure too, unless this is false. Default: true.
    pub archived: Option<bool>,
    /// The moment the report is of (RFC 3339): as things stood then, open intervals counted to it.
    /// A moment still to come is now. Default: now.
    pub as_of: Option<String>,
}

#[derive(Clone)]
struct Remaining {
    seq: i64,
    count: i64,
    unit: String,
    by: Value,
    open: bool,
}

impl Remaining {
    fn merge(&mut self, other: &Remaining) {
        let open = self.open || other.open;
        if other.seq > self.seq {
            *self = other.clone();
        }
        self.open = open;
    }
}

/// The counts of one group, each with what it is made of.
#[derive(Default)]
struct Tally {
    counts: BTreeMap<String, i64>,
    contributors: BTreeMap<String, Vec<Value>>,
    /// The latest measure of each progress scope, by whichever run took it, and whether a run of
    /// it is still open. A scope (such as a campaign) can be measured by several runs: it is
    /// counted once, while any of them is open.
    remaining: BTreeMap<String, Remaining>,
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
    fn merge_counts(&mut self, other: &Tally) {
        for (k, v) in &other.counts {
            *self.counts.entry(k.clone()).or_default() += v;
        }
        for (scope, mark) in &other.remaining {
            match self.remaining.get_mut(scope) {
                Some(m) => m.merge(mark),
                None => {
                    self.remaining.insert(scope.clone(), mark.clone());
                }
            }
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
        // The same formulas as a merge of several projects' reports.
        let coverage = report::coverage(&self.counts);
        let end = if self.open_runs > 0 { Some(as_of.to_string()) } else { self.last_end.clone() };
        let mut by_unit: BTreeMap<&str, i64> = BTreeMap::new();
        for r in self.remaining.values().filter(|r| r.open) {
            *by_unit.entry(&r.unit).or_default() += r.count;
        }
        let remaining: Vec<Value> = by_unit.iter().map(|(units, n)| json!({ "units": units, "count": n })).collect();
        let mut out = json!({
            "counts": self.counts,
            "coverage": coverage,
            "remaining": remaining,
            "outcomes": { "current": self.current_outcomes, "historical": self.historical_outcomes },
            "time": report::time(self.first_start.as_deref(), end.as_deref(), self.task_seconds, self.open_runs),
        });
        if contributors {
            out["contributors"] = json!(self.contributors);
            out["contributors"]["remaining"] =
                json!(self.remaining.values().filter(|r| r.open).map(|r| r.by.clone()).collect::<Vec<_>>());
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
    let as_of = match &input.as_of {
        Some(t) if chrono::DateTime::parse_from_rfc3339(t).is_err() => {
            return Err(AppError::invalid(format!("as_of '{t}' is not a time in RFC 3339 (such as 2026-12-19T08:00:00Z)")));
        }
        Some(t) => t.clone(),
        None => now(),
    };
    if input.campaign_id.is_none() && input.project_id.is_none() && input.process_id.is_none() {
        // The whole workspace: each project's report at the one moment, merged as the publication
        // service merges the published ones.
        let projects = rows(
            ctx,
            "SELECT id, name FROM projects WHERE id IN (SELECT project_id FROM processes WHERE kind = 'process') ORDER BY id",
            &[],
        )?;
        let mut reports = Vec::new();
        for p in &projects {
            let one = CampaignInput { project_id: Some(text(&p[0])), as_of: Some(as_of.clone()), ..input.clone() };
            reports.push((text(&p[0]), text(&p[1]), report_campaign(ctx, one)?));
        }
        let parts: Vec<Part> = reports
            .iter()
            .map(|(id, name, report)| Part { project_id: id, project_name: name, revision: None, report })
            .collect();
        let mut merged = tracegate_types::report::merge(&parts);
        merged["as_of"] = json!(as_of);
        merged["scope"]["archived"] = json!(input.archived.unwrap_or(true));
        merged["definitions"] = definitions();
        return Ok(merged);
    }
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
    let with_archived = input.archived.unwrap_or(true);
    // An archived run, and the runs it called (they were cancelled with it, not archived): put
    // away together, counted or left out together.
    let archived: HashSet<String> = rows(
        ctx,
        "WITH RECURSIVE gone(id) AS (
            SELECT id FROM items WHERE archived_at IS NOT NULL
            UNION SELECT i.id FROM items i JOIN gone g ON i.parent_item_id = g.id)
         SELECT id FROM gone",
        &[],
    )?
    .iter()
    .map(|r| text(&r[0]))
    .collect();
    let ids: Vec<Vec<Value>> = rows(
        ctx,
        "SELECT i.id FROM items i JOIN processes p ON p.id = i.process_id
          WHERE p.kind = 'process'
            AND (?1 IS NULL OR i.campaign_id = ?1) AND (?2 IS NULL OR p.project_id = ?2) AND (?3 IS NULL OR i.process_id = ?3)
          ORDER BY i.created_at, i.id",
        &[&input.campaign_id, &project, &input.process_id],
    )?
    .into_iter()
    .filter(|r| with_archived || !archived.contains(&text(&r[0])))
    .collect();
    let mut processes: HashMap<String, db::Process> = HashMap::new();
    let mut campaigns: HashMap<String, String> = HashMap::new();
    let mut projects: HashMap<String, String> = HashMap::new();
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
        let put_away = archived.contains(&item.id);
        count_run(ctx, tally, &item, &graph, &as_of, put_away)?;
        // Each contributor says which run it is of and, for a step, which step, by name.
        for (key, list) in tally.contributors.iter_mut() {
            for c in list.iter_mut().skip(before.get(key).copied().unwrap_or(0)) {
                c["run"] = json!(item.name);
                if put_away {
                    c["archived"] = json!(true);
                }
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
    for p in processes.values() {
        if let Some(id) = &p.project_id
            && !projects.contains_key(id)
        {
            let name = rows(ctx, "SELECT name FROM projects WHERE id = ?1", &[id])?;
            projects.insert(id.clone(), name.first().map(|r| text(&r[0])).unwrap_or_default());
        }
    }
    for ((campaign, process_id, revision, epoch), tally) in &groups {
        totals.merge_counts(tally);
        let mut g = tally.value(&as_of, true);
        g["key"] = json!({
            "campaign_id": if campaign.is_empty() { Value::Null } else { json!(campaign) },
            "campaign_name": campaigns.get(campaign),
            "project_id": processes[process_id].project_id,
            "project_name": processes[process_id].project_id.as_ref().and_then(|p| projects.get(p)),
            "process_id": process_id, "process_name": processes[process_id].name,
            "revision": revision, "epoch": epoch,
        });
        out_groups.push(g);
    }
    Ok(json!({
        "as_of": as_of,
        "scope": { "campaign_id": input.campaign_id, "campaign_name": campaign_name, "project_id": project, "process_id": input.process_id,
                   "archived": with_archived },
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

fn count_run(ctx: &Ctx, t: &mut Tally, item: &Item, graph: &Graph, as_of: &str, archived: bool) -> Result<()> {
    let run = json!({ "item_id": item.id, "name": item.name });
    let finished = item.status == "completed";
    t.add("runs.total", run.clone());
    t.add(if item.parent_item_id.is_some() { "runs.child" } else { "runs.top_level" }, run.clone());
    if archived {
        t.add("runs.archived", run.clone());
    }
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

    // The states it went through, and the path of scopes to each (what a link to a state names).
    let visits = db::item_visits(ctx.tx, &item.id)?;
    let scope_of: HashMap<&str, Option<&str>> = visits.iter().map(|v| (v.id.as_str(), v.scope_id.as_deref())).collect();
    let path_to = |visit: &str| -> String {
        let mut path = vec![visit.to_string()];
        let mut at = scope_of.get(visit).copied().flatten();
        while let Some(scope) = at {
            path.push(scope.to_string());
            at = scope_of.get(scope).copied().flatten();
        }
        path.reverse();
        path.join("/")
    };
    let latest_visit = |node: &str| visits.iter().rev().find(|v| v.node_id == node).map(|v| path_to(&v.id));

    // Obligations, from the engine's own verdicts.
    let report = crate::engine::gate_report(ctx, item, graph)?;
    let open: Vec<String> = db::open_visits(ctx.tx, &item.id)?.into_iter().map(|v| v.node_id).collect();
    let visited_any = !db::item_visits(ctx.tx, &item.id)?.is_empty();
    // An event sub-process of the process can start whenever its event comes, while the run is open.
    let anytime = graph.nodes.iter().filter(|n| n.parent.is_none() && n.is_event_sub()).map(|n| n.id.clone());
    // A run a person stopped did not choose against what lay ahead of it: it was cut off there.
    let cut_off = crate::pause::cut_off(item);
    let ahead = if let Some(at) = &cut_off {
        // Not what only an event could have started: that was never owed.
        if visited_any {
            reachable(graph, at.iter().cloned())
        } else {
            reachable(graph, graph.nodes.iter().filter(|n| n.parent.is_none() && n.role() == Role::Start).map(|n| n.id.clone()))
        }
    } else if finished {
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
            // Let past by a person: counted apart, never as accepted.
            "bypassed" => "bypassed",
            "rejected" => "refused",
            "stale" => "stale",
            "blocked" => "blocked",
            "cancelled" => "cancelled",
            "waiting" | "running" => "pending",
            // Ahead of where a person stopped the run: owed and never done, as the step it was at.
            "not_reached" if cut_off.is_some() && ahead.contains(&node) => "cancelled",
            "not_reached" if ahead.contains(&node) => "undecided",
            "not_reached" => "excluded",
            // No current result: closed without one, or its latest replaced by a later run.
            "closed_without_result" | "superseded" => "unproven",
            other => return Err(AppError::invalid(format!("the gate report has a state this report does not know: '{other}'"))),
        };
        *seen.entry(bucket).or_default() += 1;
        let by = json!({ "item_id": item.id, "node_id": node, "node_name": g["node_name"], "receipt_id": g["receipt_id"],
                         "visit_path": latest_visit(&node) });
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
    // A step let past that has no mandatory gate of its own (a loop's progress stop, a call, a
    // process that is not strict) is a bypassed obligation all the same.
    let gated: BTreeSet<String> = report["gates"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|g| g["mandatory"] == json!(true))
        .map(|g| text(&g["node_id"]))
        .collect();
    let approved = rows(
        ctx,
        "SELECT DISTINCT node_id, node_name, kind FROM bypasses WHERE item_id = ?1 AND state = 'approved' ORDER BY node_id, kind",
        &[&item.id],
    )?;
    let mut counted = std::collections::HashSet::new();
    for b in approved {
        let node = text(&b[0]);
        if gated.contains(&node) || counted.contains(&node) {
            continue;
        }
        if let Some(id) = crate::bypass::holds(ctx, item, graph, &node, b[2].as_str().unwrap_or("action"))? {
            counted.insert(node.clone());
            *seen.entry("bypassed").or_default() += 1;
            t.add(
                "obligations.bypassed",
                json!({ "item_id": item.id, "node_id": node, "node_name": b[1], "bypass_id": id, "visit_path": latest_visit(&node) }),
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
    // A run it called that a person let past a step is not proven either: it shows here too, so a
    // bypass is not laundered through a call.
    let inside = bypassed_inside(ctx, &item.id)?;
    for b in &inside {
        t.add("obligations.bypassed_inside", b.clone());
    }
    let accepted_or_bypassed = seen.get("accepted").copied().unwrap_or(0) + seen.get("bypassed").copied().unwrap_or(0);
    let acceptance = if obligations == 0 && inside.is_empty() {
        "no_obligations"
    } else if seen.contains_key("refused") {
        "refused"
    } else if seen.contains_key("stale") {
        "stale"
    } else if seen.contains_key("blocked") {
        "blocked"
    } else if finished && seen.get("accepted") == Some(&obligations) && inside.is_empty() {
        "accepted"
    } else if finished && accepted_or_bypassed == obligations {
        "bypassed"
    } else if seen.contains_key("accepted") {
        "partial"
    } else {
        "pending"
    };
    t.add(&format!("runs.acceptance.{acceptance}"), run.clone());

    // Visits: rework, and the time spent in actions.
    let mut entries: BTreeMap<String, i64> = BTreeMap::new();
    for v in &visits {
        let Some(node) = graph.node(&v.node_id) else { continue };
        if !v.is_instance() && !super::report::entered_once_per_branch(graph, node) {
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
        t.add_n(
            "iterations.rework_entries",
            n - 1,
            json!({ "item_id": item.id, "node_id": node, "entries": n, "visit_path": latest_visit(node) }),
        );
    }

    // Attempts and retries of commands.
    for a in rows(
        ctx,
        "SELECT a.attempt_id, a.attempt, a.status, j.node_id, j.visit_id FROM job_attempts a JOIN jobs j ON j.id = a.job_id
          WHERE j.item_id = ?1 ORDER BY a.started_at, a.attempt_id",
        &[&item.id],
    )? {
        let visit = a[4].as_str().filter(|v| scope_of.contains_key(v)).map(path_to);
        let by = json!({ "item_id": item.id, "node_id": a[3], "attempt_id": a[0], "attempt": a[1], "status": a[2], "visit_path": visit });
        t.add("iterations.attempts", by.clone());
        if a[2] == json!("completed") {
            t.add("iterations.successful_attempts", by.clone());
        }
        if a[1].as_i64().unwrap_or(1) > 1 {
            t.add("iterations.retries", by.clone());
        }
        if matches!(a[2].as_str(), Some("failed" | "lost" | "uncertain")) {
            t.add("iterations.failed_attempts", by);
        }
    }

    // Rounds of loops with a progress check, and the units they still have to do.
    for m in rows(
        ctx,
        "SELECT kind, verdict, node_id, visit_id, unresolved, scope, seq FROM progress_marks WHERE item_id = ?1 ORDER BY seq",
        &[&item.id],
    )? {
        let visit = m[3].as_str().filter(|v| scope_of.contains_key(v)).map(path_to);
        if m[0] == json!("iteration") {
            // `finished`: the round that left nothing unresolved, a round with progress too.
            let key = if matches!(m[1].as_str(), Some("progress" | "finished")) {
                "iterations.progress"
            } else {
                "iterations.no_progress"
            };
            t.add(key, json!({ "item_id": item.id, "node_id": m[2], "visit_path": visit, "verdict": m[1] }));
        }
        let Some(n) = m[4].as_i64() else { continue };
        let node = text(&m[2]);
        // The unit is what the loop measures: counts of different measures are kept apart.
        let unit = graph
            .node(&node)
            .and_then(|n| n.progress())
            .and_then(|p| p.unresolved_var().map(str::to_string))
            .unwrap_or_else(|| "units".into());
        let scope = format!("{}/{node}", text(&m[5]));
        let seq = m[6].as_i64().unwrap_or(0);
        let by = json!({ "item_id": item.id, "node_id": node, "visit_path": visit, "count": n, "units": unit, "scope": m[5] });
        let mark = Remaining { seq, count: n, unit, by, open: !finished };
        match t.remaining.get_mut(&scope) {
            Some(r) => r.merge(&mark),
            None => {
                t.remaining.insert(scope, mark);
            }
        }
    }

    // What it waits for at the moment of the report: the waits kept for it that were open then.
    for w in rows(
        ctx,
        "SELECT id, kind, node_id, reason, started_at, subject FROM waits WHERE item_id = ?1 AND ended_at IS NULL ORDER BY started_at, id",
        &[&item.id],
    )? {
        let key = match w[1].as_str() {
            Some("lock") => "waits.locks",
            Some("external") => "waits.external",
            Some("gate") => "waits.gates",
            _ => "waits.timers",
        };
        let node = text(&w[2]);
        let node_name = graph.node(&node).map(|n| n.label()).unwrap_or_else(|| node.clone());
        let mut by = json!({ "item_id": item.id, "wait_id": w[0], "node_id": node, "node_name": node_name, "reason": w[3], "since": w[4],
                             "visit_path": latest_visit(&node) });
        if key == "waits.external" {
            by["request_id"] = w[5].clone();
        }
        t.add(key, by);
    }
    Ok(())
}

/// What each figure is: its unit, what it is divided by, what it leaves out, and its time basis.
fn definitions() -> Value {
    json!({
        "runs": { "unit": "runs (items)", "basis": "the items of the scope, archived ones (put away instead of deleted, because evidence refers to them, with the runs they called) included and also counted apart, unless the report leaves them out; a child run (an item a call activity sent out) is counted apart, in the group of its own process", "execution": "not started, in progress, completed: where the engine is, not whether the result is accepted" },
        "runs.acceptance": { "unit": "runs", "rule": "refused: an obligation has a current result that is not accepted; stale: one rests on a replaced input; blocked: one cannot go on; accepted: finished and every applicable obligation accepted, with nothing bypassed in the runs it called; bypassed: finished, and a person let it (or a run it called) past an obligation, the rest accepted; partial: some accepted, not all; pending: none accepted yet; no obligations: nothing mandatory on its route, so acceptance is not known (not counted as accepted)" },
        "obligations": { "unit": "obligations: one mandatory action of one run, judged by its latest visit and receipt, on the definition the run is pinned to", "excluded": "actions a finished run did not reach (unselected alternatives), and actions an open run can no longer reach", "undecided": "actions an open run has not reached and still can: not counted in the denominator, which is then unknown", "cancelled": "actions interrupted before a result, and actions a run a person stopped had not reached and still could: in the denominator, never accepted", "unproven": "no current result: closed without one, or its latest replaced by a later run", "bypassed": "a person let the run past it (asked with a reason, confirmed, approved): in the denominator, never accepted", "bypassed_inside": "steps of runs it called that a person let past (not counted in its own obligations)", "historical": "superseded and stale receipts are history, not current results" },
        "coverage": { "unit": "obligations", "numerator": "obligations with a current accepted receipt", "denominator": "applicable obligations: reached by their runs, unselected alternatives excluded; unknown (at least n) while open runs may still reach more; empty when there are none", "basis": "as of `as_of`" },
        "evidence": { "unit": "accepted obligations", "rule": "bytes: Tracegate holds the result's evidence and checked its digest; citation: only a locator and a digest someone gave; none: the result cites nothing" },
        "iterations": { "attempts": "attempts of commands, each counted once", "successful_attempts": "attempts that completed (whatever outcome their result gave)", "retries": "attempts after the first of the same run of a command", "failed_attempts": "attempts that failed, were lost or are in doubt", "rework_entries": "entries into a state beyond the first of the same run (a parallel join entered once per branch and the runs of a repeated action are not rework)", "progress": "rounds of a loop with a progress check, judged progress (or finished: nothing left unresolved) or not" },
        "remaining": { "unit": "as the loop's measure says (counts with different units are kept apart)", "rule": "the latest measure of each progress scope that has a run still open, whichever run took it: a scope measured by several runs (such as a campaign) is counted once" },
        "waits": { "unit": "work waiting", "basis": "what waited at `as_of`: a lock or a slot, an outside answer, a mandatory check, a timer; the history of each wait, with its start and end, is in its run's timeline (`item_timeline`)" },
        "time": { "elapsed": "wall-clock from the first start to the last completion, or to `as_of` while a run is open", "task": "the sum of the stays in actions (parallel ones add up), from their start (or entry) to their close, or to `as_of` while open; stays in a sub-process, a call or a repeated action are not added, their insides are" },
    })
}

/// The bypasses in effect in the runs an item called, and theirs in turn.
fn bypassed_inside(ctx: &Ctx, item_id: &str) -> Result<Vec<Value>> {
    let mut stmt = ctx.tx.prepare(
        // A called run is found through its call, also once the call was closed by hand or
        // interrupted (the run no longer reports to it, the call still names it).
        "WITH RECURSIVE called(id) AS (
             SELECT i.id FROM items i JOIN visits v ON v.id = i.parent_visit_id OR json_extract(v.meta, '$.child_item') = i.id
              WHERE v.item_id = ?1
             UNION SELECT i.id FROM items i JOIN visits v ON v.id = i.parent_visit_id OR json_extract(v.meta, '$.child_item') = i.id
               JOIN called c ON v.item_id = c.id)
         SELECT DISTINCT b.item_id, b.node_id, b.kind FROM bypasses b JOIN called c ON c.id = b.item_id WHERE b.state = 'approved'",
    )?;
    let found: Vec<(String, String, String)> =
        stmt.query_map([item_id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?.collect::<rusqlite::Result<_>>()?;
    let mut out = Vec::new();
    for (child, node, kind) in found {
        let item = db::load_item(ctx.tx, &child)?;
        if let Some(b) = crate::bypass::holds_for_item(ctx, &item, &node, &kind)? {
            out.push(json!({ "item_id": item_id, "called_item_id": child, "node_id": node, "bypass_id": b }));
        }
    }
    Ok(out)
}
