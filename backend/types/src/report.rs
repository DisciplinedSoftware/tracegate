//! Campaign report totals, worked out the same way by the desktop and by the publication service:
//! obligation coverage from the counts, elapsed time from the first start to the last end (never
//! by adding elapsed times), and several projects' reports merged into one.

use serde_json::{Map, Value, json};
use std::collections::BTreeMap;

/// Seconds from one RFC 3339 moment to another, or nothing if either does not read.
pub fn seconds_between(from: &str, to: &str) -> Option<f64> {
    let a = chrono::DateTime::parse_from_rfc3339(from).ok()?;
    let b = chrono::DateTime::parse_from_rfc3339(to).ok()?;
    Some((b - a).num_milliseconds() as f64 / 1000.0)
}

/// Obligation coverage from a report's counts. With obligations still undecided there is no
/// denominator yet (unknown is not 100%); with none at all, it is empty.
pub fn coverage(counts: &BTreeMap<String, i64>) -> Value {
    let count = |k: &str| counts.get(k).copied().unwrap_or(0);
    let accepted = count("obligations.accepted");
    let known = ["accepted", "bypassed", "refused", "stale", "blocked", "cancelled", "unproven", "pending"]
        .iter()
        .map(|s| count(&format!("obligations.{s}")))
        .sum::<i64>();
    let undecided = count("obligations.undecided");
    if undecided > 0 {
        json!({ "numerator": accepted, "denominator": { "kind": "at_least", "value": known + undecided,
                "why": format!("{undecided} obligation(s) of unfinished runs may or may not be reached") }, "value": null })
    } else if known == 0 {
        json!({ "numerator": accepted, "denominator": { "kind": "empty", "value": 0,
                "why": if count("runs.total") == 0 { "no runs" } else { "no mandatory actions on the routes taken" } }, "value": null })
    } else {
        json!({ "numerator": accepted, "denominator": { "kind": "known", "value": known, "why": "" },
                "value": accepted as f64 / known as f64 })
    }
}

/// The time of a set of runs: from the first start to `end` (the last completion, or the moment
/// of the report while a run is open), and the summed time of their actions.
pub fn time(first_start: Option<&str>, end: Option<&str>, task_seconds: f64, open_runs: i64) -> Value {
    let elapsed = match (first_start, end) {
        (Some(a), Some(b)) => seconds_between(a, b),
        _ => None,
    };
    json!({ "first_start": first_start, "end": end, "elapsed_seconds": elapsed,
            "task_seconds": task_seconds, "open_runs": open_runs })
}

/// One project's campaign report, to merge.
pub struct Part<'a> {
    pub project_id: &'a str,
    pub project_name: &'a str,
    /// The published revision it comes from (none on the desktop).
    pub revision: Option<u64>,
    pub report: &'a Value,
}

fn add_counts(into: &mut BTreeMap<String, i64>, from: &Value) {
    for (k, v) in from.as_object().into_iter().flatten() {
        *into.entry(k.clone()).or_default() += v.as_i64().unwrap_or(0);
    }
}

/// Several projects' campaign reports as one: counts and outcomes added, coverage worked out
/// again from the added counts, time from the earliest start to the latest end, the groups side by
/// side (each names its project). Each report keeps its own moment: `scope.projects` says, for each
/// project, which moment (and which published revision) its figures are of; `as_of` is the latest.
/// The reports are expected to be of the same kind (`scope.archived` alike).
pub fn merge(parts: &[Part]) -> Value {
    let mut counts = BTreeMap::new();
    let mut current = BTreeMap::new();
    let mut historical = BTreeMap::new();
    let mut remaining: BTreeMap<String, i64> = BTreeMap::new();
    let (mut first_start, mut end): (Option<String>, Option<String>) = (None, None);
    let (mut task_seconds, mut open_runs) = (0.0, 0);
    let mut groups = Vec::new();
    let mut projects = Vec::new();
    let mut as_of: Option<String> = None;
    for p in parts {
        let totals = &p.report["totals"];
        add_counts(&mut counts, &totals["counts"]);
        add_counts(&mut current, &totals["outcomes"]["current"]);
        add_counts(&mut historical, &totals["outcomes"]["historical"]);
        for r in totals["remaining"].as_array().into_iter().flatten() {
            *remaining.entry(r["units"].as_str().unwrap_or("units").to_string()).or_default() += r["count"].as_i64().unwrap_or(0);
        }
        let time = &totals["time"];
        if let Some(s) = time["first_start"].as_str() {
            first_start = Some(first_start.map_or(s.to_string(), |f| f.min(s.to_string())));
        }
        if let Some(e) = time["end"].as_str() {
            end = Some(end.map_or(e.to_string(), |f| f.max(e.to_string())));
        }
        task_seconds += time["task_seconds"].as_f64().unwrap_or(0.0);
        open_runs += time["open_runs"].as_i64().unwrap_or(0);
        if let Some(a) = p.report["as_of"].as_str() {
            as_of = Some(as_of.map_or(a.to_string(), |f| f.max(a.to_string())));
        }
        groups.extend(p.report["groups"].as_array().into_iter().flatten().cloned());
        projects.push(json!({ "project_id": p.project_id, "project_name": p.project_name, "revision": p.revision,
                              "as_of": p.report["as_of"], "runs": totals["counts"]["runs.total"].as_i64().unwrap_or(0) }));
    }
    let remaining: Vec<Value> = remaining.iter().map(|(units, n)| json!({ "units": units, "count": n })).collect();
    let archived = parts.first().map_or(json!(true), |p| p.report["scope"]["archived"].clone());
    let mut scope = Map::new();
    scope.insert("projects".into(), json!(projects));
    scope.insert("archived".into(), archived);
    json!({
        "as_of": as_of,
        "scope": scope,
        "totals": {
            "counts": counts,
            "coverage": coverage(&counts),
            "remaining": remaining,
            "outcomes": { "current": current, "historical": historical },
            "time": time(first_start.as_deref(), end.as_deref(), task_seconds, open_runs),
        },
        "groups": groups,
        "definitions": parts.first().map_or(Value::Null, |p| p.report["definitions"].clone()),
    })
}
