//! Canonical process graph: one model for BPMN 2.0, VSM and mixed diagrams.
//!
//! Every node and edge carries a notation-tagged `kind` (`bpmn:task`,
//! `vsm:inventory`, ...). The tracking engine only looks at the kind's `Role`,
//! so elements of both notations can be wired together in one diagram.

use std::collections::{HashMap, HashSet};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::calendar::{Cron, Every, Span};
use crate::error::{AppError, Result};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Trigger {
    /// The state waits as `pending` until someone starts it (API, MCP or GUI).
    Manual,
    /// The state starts as soon as the previous state closes.
    Automatic,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Position {
    pub x: f64,
    pub y: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Size {
    pub width: f64,
    pub height: f64,
}

/// A visual component that is not a connection: action, gate, event, VSM symbol, lane...
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Node {
    /// Unique within the process. Letters, digits, `_`, `-`, `.`; must not start with a digit.
    pub id: String,
    /// Notation-tagged kind, e.g. `bpmn:task`, `bpmn:exclusiveGateway`, `vsm:process`. See `meta_kinds`.
    pub kind: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub name: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub description: String,
    /// How the state starts for an item. Defaults to the kind's default (automatic).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trigger: Option<Trigger>,
    /// When true the state closes itself as soon as it starts (pass-through).
    /// Defaults to true for start/end events, parallel gates, and gates that only
    /// merge paths (several incoming flows, one outgoing).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auto_complete: Option<bool>,
    /// Top-left corner on the canvas. Omitted positions are laid out automatically.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub position: Option<Position>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size: Option<Size>,
    /// The sub-process this node is drawn and executed inside. Omitted for the top level.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<String>,
    /// Boundary events only: the action or sub-process the event sits on.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attached_to: Option<String>,
    /// Makes the action executable: a worker runs this command when the state starts, and the
    /// state closes with the result. Without it the action is manual: a person closes it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run: Option<RunSpec>,
    /// Properties by kind; `meta_kinds` lists them all. VSM metrics (`cycle_time`, `wait_time`, ...),
    /// BPMN `task_type` and `event_type`, and what makes BPMN elements execute: `duration` (timers),
    /// `message` + `correlation_key`, `signal`, `error`, `escalation`, `link`, `condition`
    /// (events), `interrupting` (boundary events), `called_process` (call activities),
    /// `multi_instance`, `loop`, `for_compensation`, `activity`, `set` (activities).
    /// For a step a person closes: `asks`, what the person hands in, confirms or answers first
    /// (a list of `{ name, type, description, required }`, `type` being `artifact` (default),
    /// `confirm` or `text`), and `uses`, the names of artifacts handed in earlier that the step
    /// is shown.
    #[serde(default, skip_serializing_if = "Map::is_empty")]
    pub data: Map<String, Value>,
}

/// What a worker runs for an executable action.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RunSpec {
    /// Shell command (`sh -c`). It sees the item as environment variables: `TG_ITEM_ID`,
    /// `TG_ITEM_NAME`, `TG_ITEM_REF`, `TG_NODE_ID`, `TG_RUN`, `TG_ATTEMPT`, and every text, number or
    /// boolean variable as `TG_VAR_<NAME>`. A JSON object written to the file `$TG_OUTPUT` becomes
    /// variables under this node's id; files written to the directory `$TG_ARTIFACTS` are attached
    /// to the state as documents. A script task (`data.script`) needs no command: the interpreter
    /// of its language is run with the script, and the other settings here apply to it.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub command: String,
    /// Which workers may run it. A worker serves the pools it was started with. Default `default`.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub pool: String,
    /// Directory to run in, on the worker's machine. `${name}` is replaced by the item variable
    /// of that name. Default: an empty scratch directory that is removed afterwards.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub dir: String,
    /// Extra environment variables. `${name}` in a value is replaced by the item variable.
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub env: std::collections::BTreeMap<String, String>,
    /// Longest time one attempt may take: `90s`, `30m`, `2h`. Default 1h.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub timeout: String,
    /// How many more times to try after a failure before a person has to look. Default 0.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub retries: u32,
    /// When true, a non-zero exit code is a result, not a failure: the state closes with
    /// `<node id>.ok = false` so that the next gate can send the item back for rework.
    #[serde(default, skip_serializing_if = "is_false")]
    pub allow_failure: bool,
    /// How many times in a row this action may run for one item without anyone stepping in
    /// (a runaway rework loop). Default 5.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub max_runs: u32,
    /// What the command must report, and what each exit code means. With it, the command writes a
    /// result envelope to `$TG_OUTPUT` instead of free variables, and the state closes only on a
    /// result that names one of these outcomes, matches the exit code and carries the evidence the
    /// outcome requires. See `ResultContract`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<ResultContract>,
    /// Protected execution, for commands with effects outside Tracegate that must not happen
    /// twice. Needs `result`. Once the command may have started, nothing that leaves its outcome
    /// in doubt (a lost worker, a timeout, a cancellation, an unreadable result) runs it again by
    /// itself: the job waits for a person to reconcile it (`job_reconcile`). The command keeps the
    /// inputs it was queued with, and sees a stable `$TG_OPERATION_ID` to deduplicate on.
    #[serde(default, skip_serializing_if = "is_false")]
    pub protected: bool,
    /// Named resources the command needs while it runs: `{ key: "path:${repo}", mode: write }`
    /// (`read` is shared, `write` exclusive). It is handed out only with all of them. See `locks`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub resources: Vec<crate::locks::ResourceClaim>,
    /// Slots of the workspace's counted capacity pools it takes while it runs: `{ farm: 1 }`.
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub capacity: std::collections::BTreeMap<String, u32>,
}

/// An action whose work is done outside Tracegate, by a system that takes requests and answers
/// later (`data.external`): a batch farm, an investigation by an agent, a review in another tool.
/// No worker waits for it and there is no time limit: the request is kept until it is answered,
/// withdrawn or cancelled, across restarts.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ExternalSpec {
    /// What kind of request it is, for the responders that list them (e.g. `batch`, `investigation`).
    #[serde(rename = "type")]
    pub kind: String,
    /// Which responders take it. Default `default`.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub pool: String,
    /// What the request carries: names with expressions over what the state sees (e.g. `{ "repo": "repo_url" }`).
    /// Worked out once, when the request is made; it does not change afterwards. Default: nothing.
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub input: std::collections::BTreeMap<String, String>,
    /// What the answer must be. Required.
    pub result: ResultContract,
    /// Named resources held from the moment a responder takes the request until it ends, without
    /// a worker. As for a command.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub resources: Vec<crate::locks::ResourceClaim>,
    /// Slots of capacity pools held for the whole request.
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub capacity: std::collections::BTreeMap<String, u32>,
}

impl ExternalSpec {
    pub fn read(value: &Value) -> std::result::Result<ExternalSpec, String> {
        let spec: ExternalSpec = serde_json::from_value(value.clone()).map_err(|e| e.to_string())?;
        if spec.kind.trim().is_empty() {
            return Err("it needs a type".into());
        }
        spec.result.check(false).map_err(|p| format!("its result contract: {p}"))?;
        crate::locks::check(&spec.resources, &spec.capacity)?;
        Ok(spec)
    }
    pub fn pool(&self) -> &str {
        if self.pool.trim().is_empty() { DEFAULT_POOL } else { self.pool.trim() }
    }
}

/// The version of the result contract and result envelope formats this server reads.
pub const RESULT_CONTRACT_VERSION: u32 = 1;

/// What a command or an external action must report (`run.result`, `data.external.result`).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ResultContract {
    /// The version of this format: 1.
    pub version: u32,
    /// The outcomes the work may end with, by name (lower case letters, digits and `_`). The names
    /// are the process's own: Tracegate gives none of them a meaning. The outcome is kept as
    /// `<node id>.outcome`, for the conditions of the flows that follow.
    pub outcomes: std::collections::BTreeMap<String, OutcomeSpec>,
}

/// What makes an action mandatory in a strict process.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Mandatory {
    /// The outcomes of its result contract that count as success.
    pub accept: Vec<String>,
    /// The item variables its result is worked out from. When one is replaced, the result and
    /// everything that depends on it become stale.
    #[serde(default)]
    pub inputs: Vec<String>,
}

/// What a step asks of the person who closes it (an entry of `data.asks`): an artifact to hand in
/// (a file or a link), a statement to confirm, or a short answer to type. The step cannot be
/// closed by hand until each one that is required is there.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Ask {
    /// Its name in this process: lower-case letters, digits and `_`. A later step that names an
    /// artifact in `uses` is shown the latest one handed in under this name; a confirmation or an
    /// answer is kept as `<node id>.answers.<name>`.
    pub name: String,
    /// What kind of thing is asked. Default: an artifact.
    #[serde(default, rename = "type", skip_serializing_if = "AskType::is_artifact")]
    pub kind: AskType,
    /// What is wanted, in the words shown to the person: what the artifact is, the statement to
    /// confirm, or the question to answer.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub description: String,
    /// Whether the step can be closed without it. Default: it cannot.
    #[serde(default = "ask_required", skip_serializing_if = "Clone::clone")]
    pub required: bool,
}

/// The kinds of thing a step can ask of a person (`type` of an entry of `data.asks`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum AskType {
    /// A file or a link, handed in with document_add (`ask`) while the step is open.
    #[default]
    Artifact,
    /// A statement the person ticks as true: `answers: { <name>: true }` when closing.
    Confirm,
    /// A short answer the person types: `answers: { <name>: "..." }` when closing.
    Text,
}

impl AskType {
    pub fn is_artifact(&self) -> bool {
        *self == AskType::Artifact
    }
    pub fn as_str(&self) -> &'static str {
        match self {
            AskType::Artifact => "artifact",
            AskType::Confirm => "confirm",
            AskType::Text => "text",
        }
    }
}

fn ask_required() -> bool {
    true
}

/// Whether `name` can name an artifact: lower-case letters, digits and `_`, not starting with a digit.
pub fn valid_artifact_name(name: &str) -> bool {
    let mut chars = name.chars();
    matches!(chars.next(), Some(c) if c.is_ascii_lowercase() || c == '_')
        && name.len() <= 64
        && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
}

/// Which way the measure of a progress check has to go.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum Direction {
    /// Remaining work goes down (a number, or a list or set that shrinks).
    #[default]
    Decrease,
    /// Accepted units add up (a number that grows, or a set that gains units it never had).
    Increase,
}

/// The progress check of an action a flow brings back (an issue loop, a repeated sub-process, an
/// external action): instead of stopping after a few runs in a row, the loop goes on while it
/// makes progress and pauses, saying why, when it does not.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ProgressPolicy {
    /// What the measurements belong to, e.g. `${campaign}`: the same scope keeps one history,
    /// whichever item measures it. Empty: this item.
    #[serde(default)]
    pub scope: String,
    /// The variables (dotted paths) whose values are the state of the work. Nothing else is
    /// compared: timestamps, attempt ids and logs left out of it do not count as change.
    #[serde(default)]
    pub state: Vec<String>,
    /// The variable that measures the work: a number, or a list or set of units (its size).
    pub measure: String,
    #[serde(default)]
    pub direction: Direction,
    /// Runs in a row without progress that are let through before the loop pauses.
    #[serde(default)]
    pub allowance: u32,
    /// The most runs the scope may take, progress or not, across every input epoch.
    pub ceiling: u32,
    /// The variables that the loop works from (a reference, a baseline). Changed from outside the
    /// loop, they start a new epoch: earlier measurements are kept but no longer compared.
    #[serde(default)]
    pub inputs: Vec<String>,
    /// The units not yet resolved (count or list). The loop is finished when none remain; an end
    /// event is not reached while some do. Without it, a decreasing measure is what remains.
    #[serde(default)]
    pub unresolved: Option<String>,
    /// The units that can be worked on now (count or list). None while some remain unresolved:
    /// the loop pauses, as nothing it can do would resolve them.
    #[serde(default)]
    pub eligible: Option<String>,
}

impl ProgressPolicy {
    /// The variable that says what remains unresolved, if any does.
    pub fn unresolved_var(&self) -> Option<&str> {
        match (&self.unresolved, self.direction) {
            (Some(v), _) => Some(v.as_str()),
            (None, Direction::Decrease) => Some(self.measure.as_str()),
            (None, Direction::Increase) => None,
        }
    }
}

/// One outcome of a result contract.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct OutcomeSpec {
    /// Commands: the exit codes that mean this outcome. A code that no outcome lists breaks the
    /// contract, `allow_failure` or not. External actions have no exit codes.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub exit_codes: Vec<i64>,
    /// The roles of the evidence a result with this outcome must carry, e.g. `report`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub evidence: Vec<String>,
}

fn valid_contract_name(name: &str) -> bool {
    let mut chars = name.chars();
    chars.next().is_some_and(|c| c.is_ascii_lowercase())
        && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
        && name.len() <= 64
}

impl ResultContract {
    /// Checks the declaration. `commands`: whether it belongs to a command (outcomes need exit
    /// codes) or to an external action (they have none).
    pub fn check(&self, commands: bool) -> std::result::Result<(), String> {
        if self.version != RESULT_CONTRACT_VERSION {
            return Err(format!("its version is {}, and this server reads version {RESULT_CONTRACT_VERSION}", self.version));
        }
        if self.outcomes.is_empty() {
            return Err("it names no outcome".into());
        }
        let mut codes: std::collections::BTreeMap<i64, &str> = Default::default();
        for (name, spec) in &self.outcomes {
            if !valid_contract_name(name) {
                return Err(format!(
                    "the outcome name '{name}' is not valid: use lower case letters, digits and '_', starting with a letter"
                ));
            }
            for role in &spec.evidence {
                if !valid_contract_name(role) {
                    return Err(format!(
                        "the evidence role '{role}' of '{name}' is not valid: use lower case letters, digits and '_'"
                    ));
                }
            }
            if commands && spec.exit_codes.is_empty() {
                return Err(format!("the outcome '{name}' lists no exit code, so no command can end with it"));
            }
            if !commands && !spec.exit_codes.is_empty() {
                return Err(format!("the outcome '{name}' lists exit codes, but an external action has none"));
            }
            for code in &spec.exit_codes {
                if let Some(other) = codes.insert(*code, name) {
                    return Err(format!("the exit code {code} means both '{other}' and '{name}'"));
                }
            }
        }
        Ok(())
    }

    /// The outcome an exit code means.
    pub fn outcome_of(&self, exit_code: i64) -> Option<&str> {
        self.outcomes.iter().find(|(_, o)| o.exit_codes.contains(&exit_code)).map(|(n, _)| n.as_str())
    }
}

/// Runs an action once per element of a list (BPMN multi-instance), in `data.multi_instance`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct MultiInstance {
    /// Expression giving the list, e.g. `modules` or `inventory.files`. A number runs that many times.
    #[serde(default)]
    pub collection: String,
    /// Name under which each run sees its element. Default `element`. The position is `<name>_index`.
    #[serde(default)]
    pub element: String,
    /// One after the other instead of all at once.
    #[serde(default)]
    pub sequential: bool,
    /// Checked after each run: when true, the remaining runs are cancelled.
    #[serde(default)]
    pub completion_condition: String,
    /// The language of the completion condition, as for the condition of a flow: empty for
    /// Tracegate's own (FEEL with a leading `=`), `feel`, or `javascript`, `python`, `groovy`,
    /// which a worker evaluates.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub completion_language: String,
}

/// Repeats an action while a condition holds (BPMN standard loop), in `data.loop`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct LoopSpec {
    /// The action runs again while this is true.
    #[serde(default)]
    pub condition: String,
    /// Check before the first run too. Default false: the action runs at least once.
    #[serde(default)]
    pub test_before: bool,
    /// Upper bound on the number of runs. Default 100.
    #[serde(default)]
    pub max: u32,
    /// The language of the condition, as for the condition of a flow: empty for Tracegate's own
    /// (FEEL with a leading `=`), `feel`, or `javascript`, `python`, `groovy`, which a worker evaluates.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub language: String,
}

/// When a timer fires.
#[derive(Debug, Clone, PartialEq)]
pub enum TimerSpec {
    /// So long after the state started (`data.duration`).
    After(Span),
    /// At a moment in time (`data.date`), kept in the form of `db::now()`.
    At(String),
    /// Again and again (`data.cycle`): `repeat` times (None: without end), the first time at
    /// `start` or one step after the state started.
    Cycle { repeat: Option<u32>, start: Option<String>, every: Every },
}

impl TimerSpec {
    /// The first moment the timer fires, for a state that starts now.
    pub fn first(&self) -> Option<String> {
        match self {
            TimerSpec::After(span) => Some(crate::calendar::stamp(span.after(crate::db::clock()))),
            TimerSpec::At(at) => Some(at.clone()),
            TimerSpec::Cycle { start, every, .. } => start.clone().or_else(|| every.first()),
        }
    }
}

/// The shortest interval a repeating timer may have.
pub const MIN_CYCLE_SECONDS: f64 = 1.0;

/// `2026-12-24T10:00:00Z` (or with an offset, or without a time) in the form of `db::now()`.
pub fn parse_date(text: &str) -> Option<String> {
    use chrono::{DateTime, NaiveDate, NaiveDateTime, SecondsFormat, Utc};
    let text = text.trim();
    let utc = if let Ok(t) = DateTime::parse_from_rfc3339(text) {
        t.with_timezone(&Utc)
    } else if let Ok(t) = NaiveDateTime::parse_from_str(text, "%Y-%m-%dT%H:%M:%S") {
        t.and_utc()
    } else if let Ok(t) = NaiveDateTime::parse_from_str(text, "%Y-%m-%d %H:%M:%S") {
        t.and_utc()
    } else {
        NaiveDate::parse_from_str(text, "%Y-%m-%d").ok()?.and_hms_opt(0, 0, 0)?.and_utc()
    };
    Some(utc.to_rfc3339_opts(SecondsFormat::Millis, true))
}

/// `R3/PT10M`, `R/P1M`, `R5/2026-12-24T10:00:00Z/P1D`, a plain duration (`10m`: without end), or
/// a cron expression (`0 2 * * *`, `0 0/5 * * * ?`, `@daily`; see `calendar::Cron`).
pub fn parse_cycle(text: &str) -> Option<TimerSpec> {
    let text = text.trim();
    if Cron::looks_like(text) {
        return Cron::parse(text).ok().map(|cron| TimerSpec::Cycle { repeat: None, start: None, every: Every::Cron(cron) });
    }
    let parts: Vec<&str> = text.split('/').map(str::trim).collect();
    let (repeat, start, every) = match parts.as_slice() {
        [every] if !every.starts_with(['R', 'r']) => (None, None, *every),
        [r, every] => (Some(*r), None, *every),
        [r, start, every] => (Some(*r), Some(*start), *every),
        _ => return None,
    };
    let repeat = match repeat.map(|r| r[1..].trim()) {
        None | Some("") => None,
        Some(n) => Some(n.parse::<u32>().ok()?),
    };
    let start = match start {
        Some(s) => Some(parse_date(s)?),
        None => None,
    };
    let mut every = Span::parse(&Value::String(every.to_string())).filter(Span::is_positive)?;
    if every.months == 0 {
        every.seconds = every.seconds.max(MIN_CYCLE_SECONDS);
    }
    Some(TimerSpec::Cycle { repeat, start, every: Every::Span(every) })
}

fn is_zero(n: &u32) -> bool {
    *n == 0
}

fn is_false(b: &bool) -> bool {
    !*b
}

pub const DEFAULT_POOL: &str = "default";
pub const DEFAULT_TIMEOUT_SECONDS: f64 = 3600.0;
pub const DEFAULT_MAX_RUNS: u32 = 5;

impl RunSpec {
    pub fn pool(&self) -> &str {
        if self.pool.trim().is_empty() { DEFAULT_POOL } else { self.pool.trim() }
    }
    pub fn timeout_seconds(&self) -> f64 {
        parse_duration_seconds(&Value::String(self.timeout.clone())).filter(|s| *s > 0.0).unwrap_or(DEFAULT_TIMEOUT_SECONDS)
    }
    pub fn max_runs(&self) -> u32 {
        if self.max_runs == 0 { DEFAULT_MAX_RUNS } else { self.max_runs }
    }
}

/// A connection between two nodes.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Edge {
    /// Unique within the process. Generated when omitted.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub id: String,
    /// Defaults to `bpmn:sequenceFlow`. See `meta_kinds`.
    #[serde(default = "default_edge_kind")]
    pub kind: String,
    #[serde(alias = "from")]
    pub source: String,
    #[serde(alias = "to")]
    pub target: String,
    /// Label. On the outgoing edges of a gate this is the outcome name (e.g. `approved`, `rework`).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub name: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub description: String,
    /// Makes the gate decide by itself: the flow is taken when this is true for the item's
    /// variables, e.g. `cargo_checks.ok` or `compare.max_error < 1e-6`. Among the flows of a gate,
    /// the one without a condition is the default, taken when no condition is true.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub condition: String,
    /// Side of the source node the edge leaves from: top, right, bottom or left.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_handle: Option<String>,
    /// Side of the target node the edge arrives at: top, right, bottom or left.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_handle: Option<String>,
    #[serde(default, skip_serializing_if = "Map::is_empty")]
    pub data: Map<String, Value>,
}

fn default_edge_kind() -> String {
    "bpmn:sequenceFlow".into()
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Graph {
    #[serde(default)]
    pub nodes: Vec<Node>,
    #[serde(default)]
    pub edges: Vec<Edge>,
}

/// What the tracking engine does with a node.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    Start,
    End,
    Event,
    Action,
    GateExclusive,
    GateParallel,
    GateInclusive,
    /// An event on the border of an action: entered when it fires, never through a flow.
    Boundary,
    /// A gate that waits for the first of the events that follow it.
    GateEvent,
    /// Splits like an inclusive gate; as a join it fires once enough of its incoming paths arrived.
    GateComplex,
    /// Drawn but never entered by an item (annotations, data objects, kaizen bursts...).
    Passive,
    /// Lanes and pools: a frame behind other nodes.
    Container,
}

impl Role {
    pub fn is_flow(self) -> bool {
        !matches!(self, Role::Passive | Role::Container)
    }
    pub fn is_gate(self) -> bool {
        matches!(self, Role::GateExclusive | Role::GateParallel | Role::GateInclusive | Role::GateEvent | Role::GateComplex)
    }
    pub fn category(self) -> &'static str {
        match self {
            Role::Start | Role::End | Role::Event | Role::Boundary => "event",
            Role::Action => "action",
            Role::GateExclusive | Role::GateParallel | Role::GateInclusive | Role::GateEvent | Role::GateComplex => "gate",
            Role::Passive => "artifact",
            Role::Container => "container",
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize)]
pub struct NodeKind {
    pub id: &'static str,
    pub notation: &'static str,
    pub label: &'static str,
    pub role: Role,
    pub category: &'static str,
    pub default_trigger: Trigger,
    pub default_auto_complete: bool,
    pub width: f64,
    pub height: f64,
    pub description: &'static str,
}

#[derive(Debug, Clone, Copy, Serialize)]
pub struct EdgeKind {
    pub id: &'static str,
    pub notation: &'static str,
    pub label: &'static str,
    /// Flow edges move items from state to state; the others are informational only.
    pub flow: bool,
    pub description: &'static str,
}

const fn nk(
    id: &'static str,
    label: &'static str,
    role: Role,
    auto_complete: bool,
    width: f64,
    height: f64,
    description: &'static str,
) -> NodeKind {
    let category = match role {
        Role::Start | Role::End | Role::Event | Role::Boundary => "event",
        Role::Action => "action",
        Role::GateExclusive | Role::GateParallel | Role::GateInclusive | Role::GateEvent | Role::GateComplex => "gate",
        Role::Passive => "artifact",
        Role::Container => "container",
    };
    // Every id is "bpmn:..." or "vsm:...".
    let notation = if id.as_bytes()[0] == b'v' { "vsm" } else { "bpmn" };
    NodeKind {
        id,
        notation,
        label,
        role,
        category,
        default_trigger: Trigger::Automatic,
        default_auto_complete: auto_complete,
        width,
        height,
        description,
    }
}

pub const NODE_KINDS: &[NodeKind] = &[
    nk("bpmn:startEvent", "Start event", Role::Start, true, 36.0, 36.0, "Where an item enters the process."),
    nk("bpmn:endEvent", "End event", Role::End, true, 36.0, 36.0, "Where an item leaves the process."),
    nk(
        "bpmn:intermediateEvent",
        "Intermediate event",
        Role::Event,
        false,
        36.0,
        36.0,
        "A wait for something to happen (message, timer...). Closed when it happens.",
    ),
    nk(
        "bpmn:task",
        "Task",
        Role::Action,
        false,
        130.0,
        70.0,
        "An action: a unit of work on the item. Set data.task_type to user, service, manual, script, send, receive or businessRule.",
    ),
    nk(
        "bpmn:subProcess",
        "Sub-process",
        Role::Action,
        false,
        130.0,
        70.0,
        "An action whose work is the steps drawn inside it (their `parent`). data.triggered_by_event makes it an event sub-process (started by its start event while the surrounding scope is open), data.transaction a transaction (a cancel end event undoes it), data.ad_hoc an ad-hoc sub-process (its steps are started in any order).",
    ),
    nk("bpmn:callActivity", "Call activity", Role::Action, false, 130.0, 70.0, "An action that calls a reusable process."),
    nk(
        "bpmn:exclusiveGateway",
        "Exclusive gate",
        Role::GateExclusive,
        false,
        50.0,
        50.0,
        "A gate with exactly one outcome chosen when it closes. Rework loops leave from here.",
    ),
    nk(
        "bpmn:parallelGateway",
        "Parallel gate",
        Role::GateParallel,
        true,
        50.0,
        50.0,
        "Splits into all outgoing paths, or waits for all incoming paths.",
    ),
    nk(
        "bpmn:inclusiveGateway",
        "Inclusive gate",
        Role::GateInclusive,
        false,
        50.0,
        50.0,
        "A gate where one or more outcomes are chosen when it closes.",
    ),
    nk("bpmn:dataObject", "Data object", Role::Passive, false, 36.0, 50.0, "A document or piece of data used by the process."),
    nk("bpmn:dataStore", "Data store", Role::Passive, false, 50.0, 50.0, "A place where data persists."),
    nk("bpmn:textAnnotation", "Annotation", Role::Passive, false, 150.0, 44.0, "A free-text remark on the diagram."),
    nk(
        "bpmn:lane",
        "Lane / pool",
        Role::Container,
        false,
        640.0,
        200.0,
        "A frame grouping the steps of one participant or role.",
    ),
    nk(
        "vsm:process",
        "Process step",
        Role::Action,
        false,
        140.0,
        104.0,
        "A VSM process box with its data box (data.cycle_time, changeover_time, uptime, operators).",
    ),
    nk(
        "vsm:inventory",
        "Inventory",
        Role::Action,
        false,
        56.0,
        50.0,
        "A VSM inventory triangle: work waiting between steps (data.quantity, data.wait_time).",
    ),
    nk("vsm:supermarket", "Supermarket", Role::Action, false, 56.0, 60.0, "A controlled buffer that downstream steps pull from."),
    nk("vsm:supplier", "Supplier", Role::Action, true, 120.0, 72.0, "The outside source of the value stream."),
    nk("vsm:customer", "Customer", Role::Action, true, 120.0, 72.0, "The outside receiver of the value stream."),
    nk(
        "vsm:productionControl",
        "Production control",
        Role::Passive,
        false,
        150.0,
        72.0,
        "The planning function that sends information to the steps.",
    ),
    nk("vsm:kaizen", "Kaizen burst", Role::Passive, false, 110.0, 76.0, "An improvement idea pinned to the map."),
    nk(
        "bpmn:boundaryEvent",
        "Boundary event",
        Role::Boundary,
        true,
        36.0,
        36.0,
        "An event on the border of an action or sub-process (attached_to). When it fires while the action is open, the item leaves along the event's flow: instead of the action (interrupting) or in addition to it (data.interrupting = false). data.event_type: timer, message, signal, error, escalation or compensation.",
    ),
    nk(
        "bpmn:eventBasedGateway",
        "Event-based gate",
        Role::GateEvent,
        false,
        50.0,
        50.0,
        "A gate that waits for the first of the events that follow it (timers, messages, signals) and takes that path.",
    ),
    nk(
        "bpmn:complexGateway",
        "Complex gate",
        Role::GateComplex,
        false,
        50.0,
        50.0,
        "Splits like an inclusive gate. As a join it fires as soon as enough incoming paths have arrived (data.activation_count, or data.activation_condition over `arrived` and `incoming`); the paths that arrive later are absorbed.",
    ),
];

pub const EDGE_KINDS: &[EdgeKind] = &[
    EdgeKind {
        id: "bpmn:sequenceFlow",
        notation: "bpmn",
        label: "Sequence flow",
        flow: true,
        description: "Order of states. Items travel along it.",
    },
    EdgeKind {
        id: "bpmn:messageFlow",
        notation: "bpmn",
        label: "Message flow",
        flow: false,
        description: "A message between participants. Informational.",
    },
    EdgeKind {
        id: "bpmn:association",
        notation: "bpmn",
        label: "Association",
        flow: false,
        description: "Links an artifact or annotation to an element. Informational.",
    },
    EdgeKind {
        id: "vsm:push",
        notation: "vsm",
        label: "Push",
        flow: true,
        description: "Material pushed to the next step. Items travel along it.",
    },
    EdgeKind {
        id: "vsm:pull",
        notation: "vsm",
        label: "Pull",
        flow: true,
        description: "Material pulled by the next step. Items travel along it.",
    },
    EdgeKind {
        id: "vsm:shipment",
        notation: "vsm",
        label: "Shipment",
        flow: true,
        description: "External shipment from a supplier or to a customer. Items travel along it.",
    },
    EdgeKind {
        id: "vsm:manualInfo",
        notation: "vsm",
        label: "Manual information",
        flow: false,
        description: "Information passed by hand or by talking. Informational.",
    },
    EdgeKind {
        id: "vsm:electronicInfo",
        notation: "vsm",
        label: "Electronic information",
        flow: false,
        description: "Information passed electronically. Informational.",
    },
];

pub fn node_kind(id: &str) -> Option<&'static NodeKind> {
    NODE_KINDS.iter().find(|k| k.id == id)
}

pub fn edge_kind(id: &str) -> Option<&'static EdgeKind> {
    EDGE_KINDS.iter().find(|k| k.id == id)
}

impl Node {
    pub fn kind_info(&self) -> &'static NodeKind {
        node_kind(&self.kind).unwrap_or(&NODE_KINDS[3])
    }
    pub fn role(&self) -> Role {
        self.kind_info().role
    }
    pub fn trigger(&self) -> Trigger {
        self.trigger.unwrap_or(self.kind_info().default_trigger)
    }
    pub fn size(&self) -> Size {
        let k = self.kind_info();
        self.size.unwrap_or(Size { width: k.width, height: k.height })
    }
    pub fn center(&self) -> Position {
        let p = self.position.unwrap_or(Position { x: 0.0, y: 0.0 });
        let s = self.size();
        Position { x: p.x + s.width / 2.0, y: p.y + s.height / 2.0 }
    }
    pub fn label(&self) -> String {
        if self.name.is_empty() { self.id.clone() } else { self.name.clone() }
    }
    /// The command a worker runs here: the action's own command, or the interpreter of its script.
    /// Only actions execute.
    /// The external action this action asks for (`data.external`), when it is one.
    pub fn external(&self) -> Option<ExternalSpec> {
        let value = self.data.get("external").filter(|_| self.role() == Role::Action)?;
        ExternalSpec::read(value).ok()
    }
    pub fn run(&self) -> Option<RunSpec> {
        if self.role() != Role::Action {
            return None;
        }
        if let Some(r) = self.run.as_ref().filter(|r| !r.command.trim().is_empty()) {
            return Some(r.clone());
        }
        let (format, _) = self.script()?;
        let interpreter = match self.data_str("interpreter") {
            "" => script_interpreter(format).to_string(),
            given => given.to_string(),
        };
        let mut spec = self.run.clone().unwrap_or_default();
        spec.command = format!("{interpreter} \"$TG_SCRIPT\"");
        Some(spec)
    }
    /// A script a worker runs with the interpreter of its language: the language and the text.
    /// Tracegate's own `name = expression` lines (`data.set`) are not a script in this sense.
    pub fn script(&self) -> Option<(&str, &str)> {
        let text = self.data.get("script").and_then(Value::as_str).filter(|t| !t.trim().is_empty())?;
        let commanded = self.run.as_ref().is_some_and(|r| !r.command.trim().is_empty());
        let feel = self.data_str("script_format").eq_ignore_ascii_case("feel");
        (self.role() == Role::Action && !commanded && !feel).then_some((self.data_str("script_format"), text))
    }
    /// A script task written in FEEL (`script_format: feel`): one expression, which the engine
    /// works out itself. Its value is kept under `data.result_variable`, or under the task's id.
    pub fn feel_script(&self) -> Option<&str> {
        let text = self.data.get("script").and_then(Value::as_str).map(str::trim).filter(|t| !t.is_empty())?;
        let commanded = self.run.as_ref().is_some_and(|r| !r.command.trim().is_empty());
        (self.role() == Role::Action && !commanded && self.data_str("script_format").eq_ignore_ascii_case("feel")).then_some(text)
    }
    /// A business-rule task that names a decision of an imported DMN file (`data.decision_ref`:
    /// the decision's id or name). A table written in the task itself (`data.decision`) wins.
    pub fn decision_ref(&self) -> Option<&str> {
        let named = self.data_str("decision_ref");
        (self.role() == Role::Action && !named.is_empty() && self.decision().is_none() && self.run().is_none()).then_some(named)
    }
    /// Where the result of a decision or a FEEL script is kept: `data.result_variable`, or the node's id.
    pub fn result_variable(&self) -> String {
        match self.data_str("result_variable") {
            "" => self.id.clone(),
            given => given.to_string(),
        }
    }
    /// Sub-processes imported before these kinds were executed carried a remark instead of a
    /// setting. `true` when something was rewritten.
    pub fn migrate(&mut self) -> bool {
        let legacy = self.data.get("not_executed").and_then(Value::as_str).map(str::to_string);
        let key = match legacy.as_deref() {
            Some(LEGACY_EVENT_SUB) => Some("triggered_by_event"),
            Some(LEGACY_TRANSACTION) => Some("transaction"),
            Some(LEGACY_AD_HOC) => Some("ad_hoc"),
            _ => None,
        };
        if legacy.is_some() {
            self.data.remove("not_executed");
        }
        if let Some(key) = key {
            self.data.insert(key.into(), Value::Bool(true));
        }
        legacy.is_some()
    }
    fn flag(&self, key: &str) -> bool {
        self.data.get(key) == Some(&Value::Bool(true))
    }
    /// A sub-process started by its own start event while the scope around it is open.
    pub fn is_event_sub(&self) -> bool {
        self.kind == "bpmn:subProcess" && (self.flag("triggered_by_event") || self.data_str("not_executed") == LEGACY_EVENT_SUB)
    }
    /// A sub-process whose completed work is undone when it is cancelled.
    pub fn is_transaction(&self) -> bool {
        self.kind == "bpmn:subProcess" && (self.flag("transaction") || self.data_str("not_executed") == LEGACY_TRANSACTION)
    }
    /// A sub-process that keeps to itself what is set inside it (`data.own_variables`): it is
    /// gone when the sub-process ends, except what `data.output` hands on.
    pub fn keeps_variables(&self) -> bool {
        self.kind == "bpmn:subProcess" && self.flag("own_variables")
    }
    /// How often the engine looks at the condition of a conditional start event by itself
    /// (`data.check_every`), in seconds; at least one.
    pub fn checks_every(&self) -> Option<f64> {
        self.data.get("check_every").and_then(parse_duration_seconds).filter(|s| *s > 0.0).map(|s| s.max(1.0))
    }
    /// A sub-process whose inner steps are started in any order, any number of times.
    pub fn is_ad_hoc(&self) -> bool {
        self.kind == "bpmn:subProcess" && (self.flag("ad_hoc") || self.data_str("not_executed") == LEGACY_AD_HOC)
    }
    /// A mandatory action of a strict process (`data.mandatory`).
    pub fn mandatory(&self) -> Option<Mandatory> {
        serde_json::from_value(self.data.get("mandatory")?.clone()).ok()
    }
    /// The progress check of an action a flow brings back (`data.progress`).
    pub fn progress(&self) -> Option<ProgressPolicy> {
        serde_json::from_value(self.data.get("progress")?.clone()).ok()
    }
    /// The mandatory actions whose current, accepted result this node needs before it starts
    /// (`data.requires`).
    pub fn requires(&self) -> Vec<String> {
        match self.data.get("requires") {
            Some(Value::Array(list)) => list.iter().filter_map(Value::as_str).map(str::to_string).collect(),
            Some(Value::String(one)) if !one.is_empty() => vec![one.clone()],
            _ => Vec::new(),
        }
    }
    /// The artifacts this step asks the person who closes it to hand in (`data.asks`).
    pub fn asks(&self) -> Vec<Ask> {
        self.data.get("asks").and_then(|v| serde_json::from_value(v.clone()).ok()).unwrap_or_default()
    }
    /// A command that waits to be started by hand and asks for artifacts: a person hands them in
    /// while it waits, and starting it runs the command on them.
    pub fn checks_hand_ins(&self) -> bool {
        self.role() == Role::Action && self.run().is_some() && self.trigger() == Trigger::Manual && !self.asks().is_empty()
    }
    /// The artifacts handed in earlier that this step is shown (`data.uses`): their names.
    pub fn uses(&self) -> Vec<String> {
        match self.data.get("uses") {
            Some(Value::Array(list)) => list.iter().filter_map(Value::as_str).map(str::to_string).collect(),
            Some(Value::String(one)) if !one.is_empty() => vec![one.clone()],
            _ => Vec::new(),
        }
    }
    pub fn data_str(&self, key: &str) -> &str {
        self.data.get(key).and_then(Value::as_str).map(str::trim).unwrap_or_default()
    }
    /// `timer`, `message`, `signal`, `error`, `escalation`, `compensation`, `link`, `conditional`,
    /// `terminate`, or empty for a plain event.
    pub fn event_type(&self) -> &str {
        if self.is_multiple() {
            return "multiple";
        }
        match self.data_str("event_type") {
            "none" => "",
            "compensate" => "compensation", // BPMN's own spelling of the event definition
            other => other,
        }
    }
    /// An event with several event definitions (`data.events`): a catching one happens when any
    /// one of them does (BPMN's multiple event), or, with `data.parallel`, when all of them have
    /// (parallel multiple); a throwing one throws them all.
    pub fn is_multiple(&self) -> bool {
        matches!(self.role(), Role::Start | Role::Event | Role::Boundary | Role::End)
            && self.data.get("events").and_then(Value::as_array).is_some_and(|list| list.iter().any(Value::is_object))
    }
    /// An event-based gate that waits for every event after it rather than for the first
    /// (`data.event_gate_type: parallel`).
    pub fn waits_for_every_event(&self) -> bool {
        self.role() == Role::GateEvent && self.data_str("event_gate_type") == "parallel"
    }
    /// A catching event that waits for every one of its definitions.
    pub fn needs_all(&self) -> bool {
        self.is_multiple() && self.flag("parallel") && !self.throws()
    }
    /// The event definitions of an event, each as an event of its own with one definition: the
    /// event itself when it has one, and one stand-in per entry of `data.events` otherwise.
    pub fn definitions(&self) -> Vec<Node> {
        if !self.is_multiple() {
            return vec![self.clone()];
        }
        let entries = self.data.get("events").and_then(Value::as_array).cloned().unwrap_or_default();
        let mut shared = self.data.clone();
        for key in ["events", "event_type", "parallel"] {
            shared.remove(key);
        }
        entries
            .iter()
            .filter_map(Value::as_object)
            .map(|entry| {
                let mut one = self.clone();
                one.data = shared.clone();
                one.data.extend(entry.clone());
                one
            })
            .collect()
    }
    /// Whether this event catches a thrown `event_type` (an error, an escalation) with `code`:
    /// `Some(true)` when it names that code, `Some(false)` when it catches any.
    pub fn catches(&self, event_type: &str, code: &str) -> Option<bool> {
        if self.needs_all() {
            return None;
        }
        self.definitions()
            .iter()
            .filter(|d| d.event_type() == event_type && (d.event_ref().is_empty() || d.event_ref() == code))
            .map(|d| !d.event_ref().is_empty())
            .max()
    }
    /// Events that make something happen rather than wait for it: end events, and intermediate
    /// events set to pass through (BPMN's intermediate throw events).
    pub fn throws(&self) -> bool {
        self.role() == Role::End || (self.role() == Role::Event && self.auto_complete == Some(true))
    }
    /// The name an event refers to: the message, signal or link name, or the error or escalation code.
    pub fn event_ref(&self) -> &str {
        match self.event_type() {
            t @ ("message" | "signal" | "error" | "escalation" | "link") => self.data_str(t),
            _ => "",
        }
    }
    /// For a timer event: when it fires. A cycle wins over a date, a date over a duration.
    pub fn timer(&self) -> Option<TimerSpec> {
        if !matches!(self.role(), Role::Event | Role::Boundary | Role::Start) || self.event_type() != "timer" || self.throws() {
            return None;
        }
        if let Some(cycle) = self.data.get("cycle").and_then(Value::as_str).filter(|c| !c.trim().is_empty()) {
            return parse_cycle(cycle);
        }
        if let Some(date) = self.data.get("date").and_then(Value::as_str).filter(|d| !d.trim().is_empty()) {
            return parse_date(date).map(TimerSpec::At);
        }
        self.data.get("duration").and_then(Span::parse).filter(|s| s.seconds >= 0.0).map(TimerSpec::After)
    }
    /// The condition a conditional event waits for: an intermediate event, a boundary event, the
    /// start of an event sub-process, or a start event of the process.
    pub fn waits_for_condition(&self) -> Option<&str> {
        let condition = self.data_str("condition");
        let catches = matches!(self.role(), Role::Event | Role::Boundary | Role::Start)
            && self.event_type() == "conditional"
            && !self.throws();
        (catches && !condition.is_empty()).then_some(condition)
    }
    /// The language of the condition a conditional event waits for (`data.language`), as for a flow.
    pub fn condition_language(&self) -> String {
        condition_language(self.data_str("language"))
    }
    /// The conditions of the state itself, with their language: of its loop, of the completion of
    /// its runs or of its ad-hoc sub-process, and of the conditional events it is or holds.
    pub fn own_conditions(&self) -> Vec<(&'static str, String, String)> {
        let mut out = Vec::new();
        if let Some(looped) = self.loop_spec() {
            out.push(("loop condition", looped.condition, condition_language(&looped.language)));
        }
        if let Some(multi) = self.multi_instance().filter(|m| !m.completion_condition.trim().is_empty()) {
            out.push(("completion condition", multi.completion_condition, condition_language(&multi.completion_language)));
        }
        let ad_hoc = self.data_str("completion_condition");
        if self.data.get("ad_hoc") == Some(&Value::Bool(true)) && !ad_hoc.is_empty() {
            out.push(("completion condition", ad_hoc.to_string(), condition_language(self.data_str("completion_language"))));
        }
        for definition in self.definitions() {
            if let Some(condition) = definition.waits_for_condition() {
                out.push(("condition", condition.to_string(), definition.condition_language()));
            }
        }
        out
    }
    /// Whether one of those conditions is put to a worker.
    pub fn asks_worker(&self) -> bool {
        self.own_conditions().iter().any(|(_, _, language)| scripted_language(language))
    }
    /// Boundary events: whether firing ends the action it sits on. Default true.
    pub fn interrupting(&self) -> bool {
        self.data.get("interrupting").and_then(Value::as_bool).unwrap_or(true) && self.event_type() != "compensation"
    }
    /// The message this node waits for: a message catch event or a receive task with a message name.
    pub fn waits_for_message(&self) -> Option<&str> {
        let name = self.data_str("message");
        let catches = match self.role() {
            Role::Event | Role::Boundary | Role::Start => self.event_type() == "message" && !self.throws(),
            Role::Action => self.data_str("task_type") == "receive" && self.run().is_none(),
            _ => false,
        };
        (catches && !name.is_empty()).then_some(name)
    }
    /// The signal this node waits for.
    pub fn waits_for_signal(&self) -> Option<&str> {
        let name = self.data_str("signal");
        let catches =
            matches!(self.role(), Role::Event | Role::Boundary | Role::Start) && self.event_type() == "signal" && !self.throws();
        (catches && !name.is_empty()).then_some(name)
    }
    /// A call activity's target: the id or name of the process an item is sent through.
    pub fn called_process(&self) -> Option<&str> {
        let name = self.data_str("called_process");
        (self.kind == "bpmn:callActivity" && !name.is_empty()).then_some(name)
    }
    pub fn multi_instance(&self) -> Option<MultiInstance> {
        let spec = self.data.get("multi_instance").filter(|_| self.role() == Role::Action)?;
        serde_json::from_value::<MultiInstance>(spec.clone()).ok().filter(|m| !m.collection.trim().is_empty())
    }
    pub fn loop_spec(&self) -> Option<LoopSpec> {
        let spec = self.data.get("loop").filter(|_| self.role() == Role::Action)?;
        serde_json::from_value::<LoopSpec>(spec.clone()).ok().filter(|l| !l.condition.trim().is_empty())
    }
    /// An action that only runs to undo another one (BPMN `isForCompensation`).
    pub fn for_compensation(&self) -> bool {
        self.data.get("for_compensation") == Some(&Value::Bool(true))
    }
    /// Variables the engine sets itself when the state starts (a BPMN script task): name and
    /// expression, in the order of their names.
    pub fn assignments(&self) -> Vec<(String, String)> {
        match self.data.get("set").filter(|_| self.role() == Role::Action && self.run().is_none()) {
            Some(Value::Object(map)) => by_name(map),
            _ => Vec::new(),
        }
    }
    /// The message a send task sends when it starts.
    pub fn sends_message(&self) -> Option<&str> {
        let name = self.data_str("message");
        (self.role() == Role::Action && self.data_str("task_type") == "send" && !name.is_empty() && self.run().is_none())
            .then_some(name)
    }
    /// The decision table of a business-rule task (`data.decision`); see `crate::decision`.
    pub fn decision(&self) -> Option<&Value> {
        self.data.get("decision").filter(|d| d.is_object() && self.role() == Role::Action && self.run().is_none())
    }
    fn mapping(&self, key: &str) -> Vec<(String, String)> {
        match self.data.get(key).filter(|_| self.role() == Role::Action) {
            Some(Value::Object(map)) => by_name(map),
            _ => Vec::new(),
        }
    }
    /// Variables of its own an action starts with (`data.input`): name and expression. A call
    /// activity with an input mapping hands the called item these and nothing else.
    pub fn input_mapping(&self) -> Vec<(String, String)> {
        self.mapping("input")
    }
    /// Whether a call activity hands the called item everything it sees (`data.input_all`). Not
    /// said, it does when it has no inputs; `true` hands over everything and the inputs in
    /// addition; `false` only the inputs, which may be none.
    pub fn hands_all(&self) -> bool {
        self.data.get("input_all").and_then(Value::as_bool).unwrap_or_else(|| self.input_mapping().is_empty())
    }
    /// Whether what the called item set or changed becomes variables of the caller under the
    /// same names (`data.output_all`), besides being kept under the id of the call activity.
    pub fn takes_all(&self) -> bool {
        self.flag("output_all")
    }
    /// What an action hands on when it completes (`data.output`): name and expression, worked out
    /// over what the action sees (for a call activity: over the variables of the called item).
    pub fn output_mapping(&self) -> Vec<(String, String)> {
        self.mapping("output")
    }
    /// BPMN's implicit split (`data.split: all`): every outgoing flow without a condition is taken,
    /// and every one whose condition holds. Without it, several ways out of an action mean a choice.
    pub fn splits_all(&self) -> bool {
        self.data_str("split") == "all" && !self.role().is_gate()
    }
    /// Who does the work of this state: `person`, `worker` (a command), `timer`, `event` (a message,
    /// a signal or a condition it waits for), `process` (a call activity: another process), `steps`
    /// (a sub-process: its inner steps) or `engine` (it passes through, or a condition decides).
    pub fn performer(&self, graph: &Graph) -> &'static str {
        if graph.is_scope(self) {
            "steps"
        } else if self.called_process().is_some() {
            "process"
        } else if self.external().is_some() {
            "external"
        } else if self.run().is_some() {
            "worker"
        } else if self.role() == Role::Boundary || self.throws() {
            "engine"
        } else if self.role().is_gate() && graph.decides(self) && graph.flow_out(&self.id).iter().any(|e| e.scripted()) {
            // Its conditions are in a scripting language: a worker evaluates them.
            "worker"
        } else if self.timer().is_some() {
            "timer"
        } else if self.is_multiple()
            || self.waits_for_message().is_some()
            || self.waits_for_signal().is_some()
            || self.role() == Role::GateEvent
            || (self.role() == Role::Event && self.event_type() == "conditional")
        {
            "event"
        } else if !self.assignments().is_empty()
            || self.decision().is_some()
            || self.decision_ref().is_some()
            || self.feel_script().is_some()
            || self.sends_message().is_some()
            || self.role() == Role::Boundary
            || graph.auto_completes(self)
            || (self.role().is_gate() && graph.decides(self))
        {
            "engine"
        } else {
            "person"
        }
    }
}

const LEGACY_EVENT_SUB: &str = "an event sub-process";
const LEGACY_TRANSACTION: &str = "a transaction";
const LEGACY_AD_HOC: &str = "an ad-hoc sub-process";

/// The program that runs a script of the given language (`scriptFormat`) on a worker.
pub fn script_interpreter(format: &str) -> &str {
    match format.trim().to_ascii_lowercase().as_str() {
        "" | "sh" | "shell" => "sh",
        "javascript" | "js" | "ecmascript" | "node" | "nodejs" => "node",
        "python" | "python3" | "py" => "python3",
        "bash" => "bash",
        "ruby" | "rb" => "ruby",
        "groovy" => "groovy",
        "perl" => "perl",
        "php" => "php",
        "r" => "Rscript",
        "powershell" | "pwsh" => "pwsh",
        _ => format.trim(),
    }
}

/// The file ending a script of the given language is written with.
pub fn script_extension(format: &str) -> &'static str {
    match script_interpreter(format) {
        "node" => "js",
        "python3" => "py",
        "ruby" => "rb",
        "groovy" => "groovy",
        "perl" => "pl",
        "php" => "php",
        "Rscript" => "R",
        "pwsh" => "ps1",
        _ => "sh",
    }
}

/// The scripts that evaluate flow conditions written in a scripting language. Each reads the
/// item's variables from `$TG_VARIABLES` and the conditions (flow id and text) from
/// `$TG_CONDITIONS`, and writes true or false per flow to `$TG_OUTPUT`. A variable is a name in
/// the condition; `execution.getVariable("name")`, as other engines write it, works too.
const CONDITIONS_JS: &str = r#"const fs = require("fs");
const __tg_vars = JSON.parse(fs.readFileSync(process.env.TG_VARIABLES, "utf8"));
const __tg_conditions = JSON.parse(process.env.TG_CONDITIONS);
const __tg_scope = Object.assign(
  { execution: { getVariable: (n) => __tg_vars[n], hasVariable: (n) => n in __tg_vars }, variables: __tg_vars },
  __tg_vars,
);
const __tg_out = {};
for (const [__tg_id, __tg_text] of Object.entries(__tg_conditions)) {
  __tg_out[__tg_id] = Boolean(
    (function () {
      with (__tg_scope) {
        return eval(__tg_text);
      }
    })(),
  );
}
fs.writeFileSync(process.env.TG_OUTPUT, JSON.stringify(__tg_out));
"#;
const CONDITIONS_PY: &str = r#"import json, os

class _Execution:
    def __init__(self, variables):
        self._variables = variables
    def getVariable(self, name):
        return self._variables.get(name)
    def hasVariable(self, name):
        return name in self._variables

with open(os.environ["TG_VARIABLES"]) as f:
    _variables = json.load(f)
_out = {}
for _id, _text in json.loads(os.environ["TG_CONDITIONS"]).items():
    _scope = dict(_variables)
    _scope["execution"] = _Execution(_variables)
    _scope["variables"] = _variables
    _out[_id] = bool(eval(_text.strip(), {}, _scope))
with open(os.environ["TG_OUTPUT"], "w") as f:
    json.dump(_out, f)
"#;
const CONDITIONS_GROOVY: &str = r#"import groovy.json.JsonOutput
import groovy.json.JsonSlurper

def vars = new JsonSlurper().parse(new File(System.getenv("TG_VARIABLES")))
def conditions = new JsonSlurper().parseText(System.getenv("TG_CONDITIONS"))
def out = [:]
conditions.each { id, text ->
    def binding = new Binding(new HashMap(vars))
    binding.setVariable("execution", [getVariable: { n -> vars[n] }, hasVariable: { n -> vars.containsKey(n) }])
    binding.setVariable("variables", vars)
    out[id] = new GroovyShell(binding).evaluate(text) as boolean
}
new File(System.getenv("TG_OUTPUT")).text = JsonOutput.toJson(out)
"#;

/// The script that evaluates conditions of a scripting language, and the file it is written to.
pub fn conditions_script(language: &str) -> Option<(&'static str, &'static str)> {
    match language {
        "javascript" => Some((CONDITIONS_JS, "conditions.js")),
        "python" => Some((CONDITIONS_PY, "conditions.py")),
        "groovy" => Some((CONDITIONS_GROOVY, "conditions.groovy")),
        _ => None,
    }
}

/// The language of a condition as it is written (`language`): empty for Tracegate's own
/// expressions, or `feel`, `javascript`, `python`, `groovy`. Anything else is returned as written.
pub fn condition_language(written: &str) -> String {
    let written = written.trim().to_ascii_lowercase();
    // Other tools name languages by a URI or a MIME type: the last word of it is what counts.
    let word = written.rsplit(['/', ':', '#']).find(|w| !w.is_empty()).unwrap_or_default();
    match word {
        "" | "tracegate" | "juel" | "el" => String::new(),
        "feel" => "feel".into(),
        "javascript" | "js" | "ecmascript" | "node" | "nodejs" | "x-javascript" => "javascript".into(),
        "python" | "python3" | "py" | "jython" | "x-python" => "python".into(),
        "groovy" | "x-groovy" => "groovy".into(),
        other => other.to_string(),
    }
}

/// Whether conditions of this language are evaluated by a worker rather than by the engine.
pub fn scripted_language(language: &str) -> bool {
    !matches!(language, "" | "feel")
}

impl Edge {
    /// The language its condition is written in (`data.language`): empty for Tracegate's own
    /// expressions (FEEL when they start with `=`), or `feel`, `javascript`, `python`, `groovy`.
    /// Anything else is returned as written.
    pub fn language(&self) -> String {
        condition_language(self.data.get("language").and_then(Value::as_str).unwrap_or_default())
    }
    /// Whether a worker has to evaluate the condition, because it is written in a scripting language.
    pub fn scripted(&self) -> bool {
        !self.condition.trim().is_empty() && scripted_language(&self.language())
    }
    pub fn is_flow(&self) -> bool {
        edge_kind(&self.kind).map(|k| k.flow).unwrap_or(false)
    }
}

/// A capacity pool name: letters, digits, '_' and '-'.
pub fn valid_capacity_name(name: &str) -> bool {
    !name.is_empty() && name.len() <= 64 && name.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-'))
}

fn valid_id(id: &str) -> bool {
    let mut chars = id.chars();
    match chars.next() {
        Some(c) if c.is_ascii_alphabetic() || c == '_' => {}
        _ => return false,
    }
    chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'))
}

impl Graph {
    pub fn node(&self, id: &str) -> Option<&Node> {
        self.nodes.iter().find(|n| n.id == id)
    }
    pub fn edge(&self, id: &str) -> Option<&Edge> {
        self.edges.iter().find(|e| e.id == id)
    }
    /// Whether a flow edge can carry an item: both ends are flow nodes of the same sub-process,
    /// and it does not lead into a boundary event (those are only entered when they fire).
    fn carries(&self, e: &Edge) -> bool {
        if !e.is_flow() {
            return false;
        }
        match (self.node(&e.source), self.node(&e.target)) {
            (Some(s), Some(t)) => {
                s.role().is_flow()
                    && t.role().is_flow()
                    && t.role() != Role::Boundary
                    && s.parent == t.parent
                    // An event sub-process is started by its event, never through a flow.
                    && !s.is_event_sub()
                    && !t.is_event_sub()
            }
            _ => false,
        }
    }
    /// Outgoing flow edges whose target is a flow node.
    pub fn flow_out(&self, node_id: &str) -> Vec<&Edge> {
        self.edges.iter().filter(|e| e.source == node_id && self.carries(e)).collect()
    }
    pub fn flow_in(&self, node_id: &str) -> Vec<&Edge> {
        self.edges.iter().filter(|e| e.target == node_id && self.carries(e)).collect()
    }
    /// The flow nodes drawn inside a sub-process.
    pub fn children(&self, id: &str) -> Vec<&Node> {
        self.nodes.iter().filter(|n| n.parent.as_deref() == Some(id) && n.role().is_flow()).collect()
    }
    /// The variables a sub-process declares as its own: the data objects drawn inside it that
    /// name a variable (`data.variable`). They exist while the sub-process runs.
    pub fn declared_variables(&self, scope: &str) -> Vec<String> {
        self.nodes
            .iter()
            .filter(|n| n.kind == "bpmn:dataObject" && n.parent.as_deref() == Some(scope))
            .map(|n| n.data_str("variable").to_string())
            .filter(|name| !name.is_empty())
            .collect()
    }
    /// A sub-process with inner steps that the engine runs through.
    pub fn is_scope(&self, node: &Node) -> bool {
        node.kind == "bpmn:subProcess" && !self.children(&node.id).is_empty()
    }
    /// The event sub-processes of the top level (`None`) or of a sub-process, each with the start
    /// event that triggers it.
    pub fn event_subs(&self, scope: Option<&str>) -> Vec<(&Node, &Node)> {
        self.nodes
            .iter()
            .filter(|n| n.is_event_sub() && n.parent.as_deref() == scope)
            .filter_map(|n| self.children(&n.id).into_iter().find(|c| c.role() == Role::Start).map(|start| (n, start)))
            .collect()
    }
    /// Whether `node` is the start event of an event sub-process.
    pub fn starts_event_sub(&self, node: &Node) -> bool {
        node.role() == Role::Start && node.parent.as_deref().and_then(|p| self.node(p)).is_some_and(|p| p.is_event_sub())
    }
    /// The inner steps of an ad-hoc sub-process that can be started at any time: those no flow leads to.
    pub fn ad_hoc_steps(&self, id: &str) -> Vec<&Node> {
        self.children(id)
            .into_iter()
            .filter(|n| n.role() != Role::Boundary && !n.for_compensation() && !n.is_event_sub())
            .filter(|n| self.flow_in(&n.id).is_empty())
            .collect()
    }
    /// The boundary events sitting on an action.
    pub fn boundary_events(&self, id: &str) -> Vec<&Node> {
        self.nodes.iter().filter(|n| n.role() == Role::Boundary && n.attached_to.as_deref() == Some(id)).collect()
    }
    /// The action that undoes `id`: the target of its compensation boundary event.
    pub fn compensation_handler(&self, id: &str) -> Option<&Node> {
        let boundary = self.boundary_events(id).into_iter().find(|b| b.event_type() == "compensation")?;
        self.edges.iter().filter(|e| e.source == boundary.id).filter_map(|e| self.node(&e.target)).find(|n| n.role().is_flow())
    }
    /// The catch event a link throw event jumps to: same name, same sub-process.
    pub fn link_target(&self, throw: &Node) -> Option<&Node> {
        let name = throw.event_ref();
        self.nodes.iter().find(|n| {
            n.role() == Role::Event
                && !n.throws()
                && n.event_type() == "link"
                && n.event_ref() == name
                && n.parent == throw.parent
        })
    }
    /// Whether `node` closes itself on entry. An explicit setting wins; otherwise
    /// the kind's default applies, and a gate that only merges paths passes through.
    pub fn auto_completes(&self, node: &Node) -> bool {
        node.auto_complete.unwrap_or_else(|| {
            let kind = node.kind_info();
            kind.default_auto_complete
                || (matches!(kind.role, Role::GateExclusive | Role::GateInclusive | Role::GateComplex)
                    && self.flow_out(&node.id).len() <= 1
                    && self.flow_in(&node.id).len() >= 2)
        })
    }
    /// Whether the outgoing flows of `node` carry conditions, so that the engine picks the way out:
    /// of a gate as soon as it is reached, of an action or event once its work is done.
    /// An explicit `auto_complete: false` keeps the decision with a person.
    pub fn decides(&self, node: &Node) -> bool {
        node.auto_complete != Some(false) && self.flow_out(&node.id).iter().any(|e| !e.condition.trim().is_empty())
    }
    /// Ids of the flow edges that lead back to an earlier state: the rework loops.
    /// Found by a depth-first walk from the start nodes; an edge to a node still
    /// on the walk's stack closes a cycle.
    pub fn back_edges(&self) -> HashSet<String> {
        let mut back = HashSet::new();
        let mut state: HashMap<&str, u8> = HashMap::new();
        let mut roots: Vec<&str> = self.start_nodes().iter().map(|n| n.id.as_str()).collect();
        roots.extend(self.flow_nodes().iter().map(|n| n.id.as_str()));
        for root in roots {
            if state.contains_key(root) {
                continue;
            }
            state.insert(root, 1);
            let mut stack: Vec<(&str, Vec<&Edge>, usize)> = vec![(root, self.flow_out(root), 0)];
            while let Some((node, outs, idx)) = stack.pop() {
                if idx < outs.len() {
                    let e = outs[idx];
                    stack.push((node, outs, idx + 1));
                    match state.get(e.target.as_str()) {
                        Some(1) => {
                            back.insert(e.id.clone());
                        }
                        Some(_) => {}
                        None => {
                            state.insert(e.target.as_str(), 1);
                            stack.push((e.target.as_str(), self.flow_out(&e.target), 0));
                        }
                    }
                } else {
                    state.insert(node, 2);
                }
            }
        }
        back
    }
    /// Where an item comes to rest when it is sent to `node_id`: pass-through
    /// states with a single way out (merge gates, start events) are skipped.
    pub fn landing(&self, node_id: &str) -> Option<&Node> {
        let mut node = self.node(node_id)?;
        let mut seen: HashSet<&str> = HashSet::new();
        while seen.insert(node.id.as_str()) && node.trigger() == Trigger::Automatic && self.auto_completes(node) {
            match self.flow_out(&node.id).as_slice() {
                [only] => node = self.node(&only.target)?,
                _ => break,
            }
        }
        Some(node)
    }
    /// Item variables the commands of this process expect: the names used as `${name}`.
    pub fn inputs(&self) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        for r in self.nodes.iter().filter_map(|n| n.run()) {
            for text in std::iter::once(&r.dir).chain(r.env.values()) {
                for name in crate::expr::placeholders(text) {
                    if !out.contains(&name) && self.node(&name).is_none() && name != "item" {
                        out.push(name);
                    }
                }
            }
        }
        out
    }
    pub fn flow_nodes(&self) -> Vec<&Node> {
        self.nodes.iter().filter(|n| n.role().is_flow()).collect()
    }
    /// Where an item enters the process: see `start_nodes_in`.
    pub fn start_nodes(&self) -> Vec<&Node> {
        self.start_nodes_in(None)
    }
    /// Where an item enters the top level (`None`) or a sub-process: its plain start events; when
    /// it has none, its other start events; when it has none at all, every node without an
    /// incoming flow. Boundary events, compensation actions, link targets and event sub-processes
    /// are never starts.
    pub fn start_nodes_in(&self, scope: Option<&str>) -> Vec<&Node> {
        let inside: Vec<&Node> = self
            .flow_nodes()
            .into_iter()
            .filter(|n| n.parent.as_deref() == scope && n.role() != Role::Boundary && !n.for_compensation() && !n.is_event_sub())
            .filter(|n| !(n.role() == Role::Event && n.event_type() == "link" && !n.throws()))
            .collect();
        let starts: Vec<&Node> = inside.iter().copied().filter(|n| n.role() == Role::Start).collect();
        let plain: Vec<&Node> = starts.iter().copied().filter(|n| n.event_type().is_empty()).collect();
        if !plain.is_empty() {
            plain
        } else if !starts.is_empty() {
            starts
        } else {
            inside.into_iter().filter(|n| self.flow_in(&n.id).is_empty()).collect()
        }
    }
    /// How deep a node sits inside sub-processes. `None` when its parents form a cycle.
    pub fn depth(&self, node: &Node) -> Option<usize> {
        let (mut depth, mut at) = (0, node);
        while let Some(parent) = at.parent.as_deref() {
            at = self.node(parent)?;
            depth += 1;
            if depth > self.nodes.len() {
                return None;
            }
        }
        Some(depth)
    }

    /// A strict process: one with mandatory actions. Its items' results are kept as receipts, with
    /// what they were worked out from, and nothing moves on past an obligation that is not met.
    /// A node that rightly has no outgoing flow: an end, a step of an ad-hoc sub-process, a link
    /// that jumps, what only undoes or handles another.
    pub fn may_end_without_flow(&self, n: &Node) -> bool {
        n.role() == Role::End
            || n.for_compensation()
            || n.is_event_sub()
            || n.parent.as_deref().and_then(|p| self.node(p)).is_some_and(|p| p.is_ad_hoc())
            || (n.throws() && n.event_type() == "link")
            || (n.role() == Role::Boundary && n.event_type() == "compensation")
    }

    /// Whether a flow can lead from `from` back to `to` (or to itself, through at least one flow).
    /// A boundary event on an action counts as a way out of it.
    pub fn leads_to(&self, from: &str, to: &str) -> bool {
        let next = |at: &str| -> Vec<&str> {
            let mut out: Vec<&str> = self.flow_out(at).into_iter().map(|e| e.target.as_str()).collect();
            out.extend(self.nodes.iter().filter(|n| n.attached_to.as_deref() == Some(at)).map(|n| n.id.as_str()));
            out
        };
        let mut seen = std::collections::HashSet::new();
        let mut todo: Vec<&str> = next(from);
        while let Some(at) = todo.pop() {
            if at == to {
                return true;
            }
            if seen.insert(at) {
                todo.extend(next(at));
            }
        }
        false
    }

    /// The actions with a progress check whose loop takes in `node_id`: the action itself, a
    /// node on a cycle through it, or a step inside one of those.
    pub fn progress_over(&self, node_id: &str) -> Vec<&Node> {
        let mut around = vec![node_id.to_string()];
        let mut at = self.node(node_id).and_then(|n| n.parent.clone());
        while let Some(parent) = at {
            at = self.node(&parent).and_then(|n| n.parent.clone());
            around.push(parent);
        }
        self.nodes
            .iter()
            .filter(|p| p.data.contains_key("progress"))
            .filter(|p| around.iter().any(|n| *n == p.id || (self.leads_to(&p.id, n) && self.leads_to(n, &p.id))))
            .collect()
    }

    pub fn has_progress(&self) -> bool {
        self.nodes.iter().any(|n| n.data.contains_key("progress"))
    }

    /// A progress check that decides when its loop is finished: an end event waits for it.
    pub fn has_termination(&self) -> bool {
        self.nodes.iter().filter_map(Node::progress).any(|p| p.unresolved_var().is_some())
    }

    /// The declarations of progress checks, complete or refused.
    fn check_progress(&self) -> Result<()> {
        for n in self.nodes.iter().filter(|n| n.data.contains_key("progress")) {
            let refuse = |why: String| Err(AppError::invalid(format!("the progress check of '{}' {why}", n.label())));
            let p: ProgressPolicy = match serde_json::from_value(n.data["progress"].clone()) {
                Ok(p) => p,
                Err(e) => {
                    return refuse(format!(
                        "cannot be read ({e}): give {{ measure, ceiling }} and, as needed, scope, state, direction, allowance, inputs, unresolved, eligible"
                    ));
                }
            };
            if n.role() != Role::Action {
                return refuse("is on something that does no work; put it on the action the loop repeats".into());
            }
            if n.multi_instance().is_some() || n.loop_spec().is_some() {
                return refuse(
                    "is on an action that repeats by itself; its own list or maximum bounds it. Put the check on an action a flow brings back".into(),
                );
            }
            if !self.leads_to(&n.id, &n.id) {
                return refuse("is on an action that no flow brings back: it never runs twice".into());
            }
            if p.ceiling == 0 {
                return refuse("has a ceiling of 0: give the most runs it may ever take".into());
            }
            if p.allowance >= p.ceiling {
                return refuse(format!(
                    "lets {} runs without progress through, which is not below its ceiling of {}",
                    p.allowance, p.ceiling
                ));
            }
            let mut watched: Vec<&str> = vec![p.measure.as_str()];
            watched.extend(p.state.iter().map(String::as_str));
            watched.extend(p.unresolved.iter().map(String::as_str));
            watched.extend(p.eligible.iter().map(String::as_str));
            for name in watched.iter().copied().chain(p.inputs.iter().map(String::as_str)) {
                let ok = !name.is_empty()
                    && name
                        .split('.')
                        .all(|part| !part.is_empty() && part.chars().all(|c| c.is_alphanumeric() || c == '_' || c == '-'));
                if !ok {
                    return refuse(format!(
                        "names '{name}', which is not a variable (a name, or a dotted path such as fix.remaining)"
                    ));
                }
            }
            if let Some(both) = p.inputs.iter().find(|i| watched.contains(&i.as_str())) {
                return refuse(format!(
                    "has '{both}' both as an input and as what it measures: inputs are what the loop works from, not what it changes"
                ));
            }
        }
        Ok(())
    }

    pub fn is_strict(&self) -> bool {
        self.nodes.iter().any(|n| n.data.contains_key("mandatory"))
    }

    /// Every artifact a result contract of this process can leave: the evidence roles of its outcomes.
    fn contract_roles(&self) -> std::collections::BTreeSet<String> {
        let mut roles = std::collections::BTreeSet::new();
        for n in &self.nodes {
            let contract = match (n.run(), n.external()) {
                (Some(run), _) => run.result,
                (None, Some(external)) => Some(external.result),
                (None, None) => None,
            };
            for outcome in contract.iter().flat_map(|c| c.outcomes.values()) {
                roles.extend(outcome.evidence.iter().cloned());
            }
        }
        roles
    }

    /// What steps ask for and use (`data.asks`, `data.uses`), readable or refused: only a step a
    /// person closes asks, each artifact has a name, and what is used is asked for somewhere.
    fn check_asks(&self) -> Result<()> {
        let mut asked = self.contract_roles();
        for n in &self.nodes {
            let Some(raw) = n.data.get("asks") else { continue };
            let asks: Vec<Ask> = serde_json::from_value(raw.clone()).map_err(|e| {
                AppError::invalid(format!(
                    "what '{}' asks for cannot be read ({e}): give asks as a list of {{ name, type (artifact, confirm or text), description, required }}",
                    n.label()
                ))
            })?;
            if asks.is_empty() {
                continue;
            }
            // A command that waits to be started by hand can ask too: what is handed in while it
            // waits is given to the command as files, which checks it.
            let checked = n.checks_hand_ins();
            if checked {
                if n.multi_instance().is_some() || n.loop_spec().is_some() {
                    return Err(AppError::invalid(format!(
                        "'{}' asks for artifacts for its command and repeats: a step that repeats cannot ask, since each of its runs would need its own",
                        n.label()
                    )));
                }
                let roles: std::collections::BTreeSet<String> = n
                    .run()
                    .and_then(|r| r.result)
                    .iter()
                    .flat_map(|c| c.outcomes.values())
                    .flat_map(|o| o.evidence.iter().cloned())
                    .collect();
                for ask in &asks {
                    if !ask.kind.is_artifact() {
                        return Err(AppError::invalid(format!(
                            "'{}' asks to {} '{}', but a command closes it: only a step a person closes asks for a tick or an answer. A command is given files (type: artifact)",
                            n.label(),
                            if ask.kind == AskType::Confirm { "confirm" } else { "answer" },
                            ask.name
                        )));
                    }
                    if roles.contains(&ask.name) {
                        return Err(AppError::invalid(format!(
                            "'{}' asks for '{}' and its command's result names evidence of that role too: give one of the two another name",
                            n.label(),
                            ask.name
                        )));
                    }
                }
            } else if n.performer(self) != "person" {
                return Err(AppError::invalid(format!(
                    "'{}' asks for artifacts, but no person closes it (it is done by {}): only a manual action or a manual gate asks, or a command that waits to be started by hand (trigger: manual), which is given what is handed in. A command hands its artifacts in as the evidence of its result contract (run.result)",
                    n.label(),
                    match n.performer(self) {
                        "worker" => "a worker",
                        "external" => "an outside responder",
                        "process" => "a called process",
                        "steps" => "the steps inside it",
                        "timer" => "a timer",
                        "event" => "an event",
                        _ => "the engine",
                    }
                )));
            }
            let mut seen = std::collections::BTreeSet::new();
            for ask in &asks {
                if !valid_artifact_name(&ask.name) {
                    return Err(AppError::invalid(format!(
                        "'{}' asks for '{}', which is not an artifact name: use lower-case letters, digits and _",
                        n.label(),
                        ask.name
                    )));
                }
                if !seen.insert(ask.name.as_str()) {
                    return Err(AppError::invalid(format!("'{}' asks for '{}' twice", n.label(), ask.name)));
                }
                if ask.kind == AskType::Confirm && ask.description.trim().is_empty() {
                    return Err(AppError::invalid(format!(
                        "'{}' asks to confirm '{}' without saying what: give the statement as its description",
                        n.label(),
                        ask.name
                    )));
                }
                // Only an artifact is something a later step can be shown.
                if ask.kind.is_artifact() {
                    asked.insert(ask.name.clone());
                }
            }
        }
        for n in &self.nodes {
            if let Some(raw) = n.data.get("uses")
                && !matches!(raw, Value::String(_))
                && !raw.as_array().is_some_and(|l| l.iter().all(Value::is_string))
            {
                return Err(AppError::invalid(format!(
                    "what '{}' uses cannot be read: give uses as a list of artifact names",
                    n.label()
                )));
            }
            if let Some(unknown) = n.uses().iter().find(|u| !asked.contains(*u)) {
                return Err(AppError::invalid(format!(
                    "'{}' uses the artifact '{unknown}', which no step of this process asks for (asks) and no result contract names as evidence",
                    n.label()
                )));
            }
        }
        Ok(())
    }

    /// The declarations of a strict process, complete or refused: mandatory actions are automated,
    /// with a result contract, and name the outcomes that count as success; `requires` names
    /// mandatory actions.
    fn check_gates(&self) -> Result<()> {
        for n in &self.nodes {
            if let Some(raw) = n.data.get("mandatory") {
                let m: Mandatory = serde_json::from_value(raw.clone()).map_err(|e| {
                    AppError::invalid(format!(
                        "the mandatory declaration of '{}' cannot be read ({e}): give {{ accept: [outcomes], inputs: [variables] }}",
                        n.label()
                    ))
                })?;
                let outcomes: Vec<String> = match (n.run(), n.external()) {
                    (Some(run), _) => match &run.result {
                        Some(contract) => contract.outcomes.keys().cloned().collect(),
                        None => {
                            return Err(AppError::invalid(format!(
                                "'{}' is mandatory, so its command needs a result contract (run.result): an exit code alone proves nothing",
                                n.label()
                            )));
                        }
                    },
                    (None, Some(external)) => external.result.outcomes.keys().cloned().collect(),
                    (None, None) => {
                        return Err(AppError::invalid(format!(
                            "'{}' is mandatory, but it runs no command and no external action: only those, with a result contract, can be mandatory (a step done by hand, or a call, stays an ordinary step)",
                            n.label()
                        )));
                    }
                };
                if n.multi_instance().is_some() || n.loop_spec().is_some() {
                    return Err(AppError::invalid(format!(
                        "'{}' is mandatory and runs several times (multi-instance or loop): give each run its own mandatory action instead",
                        n.label()
                    )));
                }
                if m.accept.is_empty() {
                    return Err(AppError::invalid(format!(
                        "the mandatory action '{}' names no accepted outcome (mandatory.accept)",
                        n.label()
                    )));
                }
                if let Some(unknown) = m.accept.iter().find(|o| !outcomes.contains(o)) {
                    return Err(AppError::invalid(format!(
                        "the mandatory action '{}' accepts the outcome '{unknown}', which its result contract does not declare",
                        n.label()
                    )));
                }
                if let Some(bad) = m.inputs.iter().find(|i| !valid_id(i)) {
                    return Err(AppError::invalid(format!("'{bad}' is not a variable name (in the inputs of '{}')", n.label())));
                }
            }
            for wanted in n.requires() {
                match self.node(&wanted) {
                    Some(m) if m.data.contains_key("mandatory") => {}
                    Some(m) => {
                        return Err(AppError::invalid(format!(
                            "'{}' requires '{}', which is not mandatory: only a mandatory action leaves a receipt to require",
                            n.label(),
                            m.label()
                        )));
                    }
                    None => {
                        return Err(AppError::invalid(format!("'{}' requires '{wanted}', which does not exist", n.label())));
                    }
                }
                if wanted == n.id {
                    return Err(AppError::invalid(format!("'{}' requires itself", n.label())));
                }
            }
            if !n.requires().is_empty()
                && matches!(n.role(), Role::GateParallel | Role::GateComplex | Role::GateInclusive)
                && self.flow_in(&n.id).len() > 1
            {
                return Err(AppError::invalid(format!(
                    "'{}' is a join: put its requires on the step after it, which the join enters",
                    n.label()
                )));
            }
        }
        // Results depend on the results they require: that order has no cycle.
        let mut done: HashSet<&str> = HashSet::new();
        for start in &self.nodes {
            let mut path: Vec<(&str, Vec<String>)> = vec![(start.id.as_str(), start.requires())];
            let mut on_path: HashSet<&str> = HashSet::from([start.id.as_str()]);
            if done.contains(start.id.as_str()) {
                continue;
            }
            while let Some((at, left)) = path.last_mut() {
                let at = *at;
                match left.pop() {
                    Some(next) => {
                        let Some(next) = self.node(&next) else { continue };
                        if on_path.contains(next.id.as_str()) {
                            return Err(AppError::invalid(format!(
                                "'{}' and '{}' require each other (through requires): a result cannot depend on itself",
                                self.node(at).map(Node::label).unwrap_or_default(),
                                next.label()
                            )));
                        }
                        if !done.contains(next.id.as_str()) {
                            on_path.insert(next.id.as_str());
                            path.push((next.id.as_str(), next.requires()));
                        }
                    }
                    None => {
                        on_path.remove(at);
                        done.insert(at);
                        path.pop();
                    }
                }
            }
        }
        // The proof is looked at where a path ends, at an end event: a step with no way out would
        // end the item without it.
        if self.is_strict() || self.has_termination() {
            for n in self.nodes.iter().filter(|n| n.role().is_flow() && !self.may_end_without_flow(n)) {
                if self.flow_out(&n.id).is_empty() {
                    return Err(AppError::invalid(format!(
                        "'{}' has no way out: in a process with mandatory actions every path ends at an end event, where the checks are looked at",
                        n.label()
                    )));
                }
            }
        }
        Ok(())
    }

    /// Checks structure and fills everything a client may omit: edge ids,
    /// positions (auto layout) and edge handles.
    pub fn normalize(&mut self) -> Result<()> {
        let mut seen: HashSet<String> = HashSet::new();
        for n in &self.nodes {
            if !valid_id(&n.id) {
                return Err(AppError::invalid(format!(
                    "node id '{}' is not valid: use letters, digits, '_', '-', '.', not starting with a digit",
                    n.id
                )));
            }
            if node_kind(&n.kind).is_none() {
                return Err(AppError::invalid(format!(
                    "node '{}' has unknown kind '{}'; call meta_kinds for the list",
                    n.id, n.kind
                )));
            }
            if !seen.insert(n.id.clone()) {
                return Err(AppError::invalid(format!("duplicate id '{}'", n.id)));
            }
        }
        for e in &self.edges {
            if !e.id.is_empty() && !valid_id(&e.id) {
                return Err(AppError::invalid(format!("edge id '{}' is not valid", e.id)));
            }
            if !e.id.is_empty() && !seen.insert(e.id.clone()) {
                return Err(AppError::invalid(format!("duplicate id '{}'", e.id)));
            }
            if edge_kind(&e.kind).is_none() {
                return Err(AppError::invalid(format!(
                    "edge '{}' -> '{}' has unknown kind '{}'; call meta_kinds for the list",
                    e.source, e.target, e.kind
                )));
            }
            for end in [&e.source, &e.target] {
                if !self.nodes.iter().any(|n| &n.id == end) {
                    return Err(AppError::invalid(format!(
                        "edge '{}' -> '{}' refers to missing node '{}'",
                        e.source, e.target, end
                    )));
                }
            }
            for h in [&e.source_handle, &e.target_handle].into_iter().flatten() {
                if !matches!(h.as_str(), "top" | "right" | "bottom" | "left") {
                    return Err(AppError::invalid(format!("edge handle '{h}' is not valid: use top, right, bottom or left")));
                }
            }
        }
        for i in 0..self.edges.len() {
            if self.edges[i].id.is_empty() {
                let base = format!("e_{}_{}", self.edges[i].source, self.edges[i].target);
                let mut id = base.clone();
                let mut n = 2;
                while !seen.insert(id.clone()) {
                    id = format!("{base}_{n}");
                    n += 1;
                }
                self.edges[i].id = id;
            }
        }
        for n in &self.nodes {
            if let Some(run) = &n.run {
                if let Some(contract) = &run.result
                    && let Err(problem) = contract.check(true)
                {
                    return Err(AppError::invalid(format!("the result contract of '{}' cannot be used: {problem}", n.label())));
                }
                if let Err(problem) = crate::locks::check(&run.resources, &run.capacity) {
                    return Err(AppError::invalid(format!("what '{}' needs while it runs: {problem}", n.label())));
                }
                if run.protected && run.result.is_none() {
                    return Err(AppError::invalid(format!(
                        "'{}' is protected but declares no result contract (run.result); a protected command needs one, so that its outcome is never guessed",
                        n.label()
                    )));
                }
            }
            if let Some(external) = n.data.get("external") {
                if let Err(problem) = ExternalSpec::read(external) {
                    return Err(AppError::invalid(format!("the external action of '{}' cannot be used: {problem}", n.label())));
                }
                if n.run.is_some() || n.called_process().is_some() {
                    return Err(AppError::invalid(format!(
                        "'{}' is an external action (data.external); it cannot also have a command or call a process",
                        n.label()
                    )));
                }
            }
        }
        for n in self.nodes.iter_mut() {
            let scripted = n.data.get("script").and_then(Value::as_str).is_some_and(|t| !t.trim().is_empty());
            if n.run.as_ref().is_some_and(|r| r.command.trim().is_empty() && (!scripted || *r == RunSpec::default())) {
                n.run = None;
            }
            n.migrate();
            for link in [&mut n.parent, &mut n.attached_to] {
                if link.as_deref().is_some_and(|l| l.trim().is_empty()) {
                    *link = None;
                }
            }
        }
        // Structure: what sits on what, and what is inside what.
        let mut hosts: Vec<(usize, Option<String>)> = Vec::new();
        for (i, n) in self.nodes.iter().enumerate() {
            match (&n.attached_to, n.role()) {
                (Some(host), Role::Boundary) => match self.node(host) {
                    Some(h) if h.role() == Role::Action => hosts.push((i, h.parent.clone())),
                    Some(h) => {
                        return Err(AppError::invalid(format!(
                            "boundary event '{}' sits on '{}', which is not an action or sub-process",
                            n.id,
                            h.label()
                        )));
                    }
                    None => {
                        return Err(AppError::invalid(format!(
                            "boundary event '{}' is attached to '{host}', which does not exist; remove it together with its action",
                            n.id
                        )));
                    }
                },
                (None, Role::Boundary) => {
                    return Err(AppError::invalid(format!(
                        "boundary event '{}' needs attached_to: the id of the action it sits on",
                        n.id
                    )));
                }
                (Some(_), _) => {
                    return Err(AppError::invalid(format!("'{}' has attached_to but is not a boundary event", n.id)));
                }
                (None, _) => {}
            }
        }
        // A boundary event lives where its action lives.
        for (i, parent) in hosts {
            self.nodes[i].parent = parent;
        }
        for n in &self.nodes {
            let Some(parent) = &n.parent else { continue };
            match self.node(parent) {
                Some(p) if p.kind == "bpmn:subProcess" => {}
                Some(p) => {
                    return Err(AppError::invalid(format!(
                        "'{}' is placed inside '{}', which is not a sub-process",
                        n.id,
                        p.label()
                    )));
                }
                None => {
                    return Err(AppError::invalid(format!(
                        "'{}' is placed inside '{parent}', which does not exist; remove the inner steps together with their sub-process",
                        n.id
                    )));
                }
            }
            if self.depth(n).is_none() {
                return Err(AppError::invalid(format!("'{}' is placed inside itself", n.id)));
            }
        }
        for e in self.edges.iter_mut() {
            e.condition = e.condition.trim().to_string();
        }
        self.check_gates()?;
        self.check_progress()?;
        self.check_asks()?;
        crate::layout::place_missing(self);
        crate::layout::assign_handles(self, false);
        Ok(())
    }

    /// Non-blocking findings shown to the person mapping the process.
    pub fn warnings(&self) -> Vec<String> {
        let mut out = Vec::new();
        let flow = self.flow_nodes();
        if flow.is_empty() {
            out.push("The process has no action, gate or event yet.".to_string());
            return out;
        }
        let starts = self.start_nodes();
        if starts.is_empty() {
            out.push("No start: every state has an incoming flow, so an item has nowhere to begin.".into());
        }
        // What an item can come to: along the flows, onto the boundary events of an action, into
        // a sub-process, to the action that compensates another, and across a link.
        let mut reached: HashSet<&str> = HashSet::new();
        let mut stack: Vec<&str> = starts.iter().map(|n| n.id.as_str()).collect();
        // Start events that create items by themselves (timer, message, signal, condition), and
        // the event sub-processes of the top level, which listen while an item is under way.
        stack.extend(self.nodes.iter().filter(|n| n.role() == Role::Start && n.parent.is_none()).map(|n| n.id.as_str()));
        stack.extend(self.event_subs(None).iter().map(|(sub, _)| sub.id.as_str()));
        while let Some(id) = stack.pop() {
            if !reached.insert(id) {
                continue;
            }
            let Some(node) = self.node(id) else { continue };
            stack.extend(self.flow_out(id).iter().map(|e| e.target.as_str()));
            stack.extend(self.boundary_events(id).iter().map(|b| b.id.as_str()));
            if self.is_scope(node) {
                stack.extend(self.start_nodes_in(Some(id)).iter().map(|n| n.id.as_str()));
                stack.extend(self.event_subs(Some(id)).iter().map(|(sub, _)| sub.id.as_str()));
                if node.is_ad_hoc() {
                    stack.extend(self.ad_hoc_steps(id).iter().map(|n| n.id.as_str()));
                }
            }
            if let Some(handler) = self.compensation_handler(id) {
                stack.push(handler.id.as_str());
            }
            if node.throws() && node.event_type() == "link" {
                stack.extend(self.link_target(node).map(|n| n.id.as_str()));
            }
        }
        for n in &flow {
            if !reached.contains(n.id.as_str()) {
                out.push(format!("'{}' cannot be reached from a start.", n.label()));
            }
            let outs = self.flow_out(&n.id);
            let ends_here = self.may_end_without_flow(n);
            if outs.is_empty() && !ends_here && self.nodes.iter().any(|x| x.role() == Role::End && x.parent == n.parent) {
                out.push(format!("'{}' has no outgoing flow and is not an end event.", n.label()));
            }
            if matches!(n.role(), Role::GateExclusive | Role::GateInclusive | Role::GateComplex) && outs.len() > 1 {
                let mut names: HashMap<String, usize> = HashMap::new();
                for e in &outs {
                    *names.entry(e.name.to_lowercase()).or_default() += 1;
                }
                if names.contains_key("") {
                    out.push(format!("Gate '{}' has an outgoing flow without an outcome name.", n.label()));
                }
                if names.values().any(|c| *c > 1) {
                    out.push(format!("Gate '{}' has two outgoing flows with the same outcome name.", n.label()));
                }
            }
            if n.role() == Role::Action && outs.len() > 1 && !n.splits_all() {
                out.push(format!(
                    "'{}' has several outgoing flows; closing it will require choosing one. Consider a gate.",
                    n.label()
                ));
            }
            let conditional: Vec<&&Edge> = outs.iter().filter(|e| !e.condition.is_empty()).collect();
            for e in conditional.iter().filter(|e| !e.scripted()) {
                let text = if e.language() == "feel" && crate::expr::feel(&e.condition).is_none() {
                    format!("={}", e.condition)
                } else {
                    e.condition.clone()
                };
                if let Err(problem) = crate::expr::check(&text) {
                    out.push(format!(
                        "The condition '{}' on a flow out of '{}' cannot be read: {problem}.",
                        e.condition,
                        n.label()
                    ));
                }
            }
            if !conditional.is_empty() {
                if n.role() == Role::GateParallel {
                    out.push(format!("Parallel gate '{}' takes every outgoing flow; its conditions are ignored.", n.label()));
                } else if outs.len() - conditional.len() > 1 {
                    out.push(format!(
                        "'{}' has several outgoing flows without a condition; only one can be the default.",
                        n.label()
                    ));
                }
            }
            if n.is_event_sub() {
                let starts: Vec<&Node> = self.children(&n.id).into_iter().filter(|c| c.role() == Role::Start).collect();
                match starts.as_slice() {
                    [start] if start.event_type().is_empty() => out.push(format!(
                        "The start event of event sub-process '{}' has no type (data.event_type: timer, message, signal, error, escalation, conditional or compensation); it never starts.",
                        n.label()
                    )),
                    [_] => {}
                    [] => out.push(format!("Event sub-process '{}' needs a start event inside it; it never starts.", n.label())),
                    _ => out.push(format!("Event sub-process '{}' has several start events; only the first is used.", n.label())),
                }
                if self.edges.iter().any(|e| e.is_flow() && (e.source == n.id || e.target == n.id)) {
                    out.push(format!(
                        "Event sub-process '{}' is started by its event; the flows to and from it are ignored.",
                        n.label()
                    ));
                }
            }
            if n.is_transaction()
                && self.children(&n.id).iter().any(|c| c.role() == Role::End && c.event_type() == "cancel")
                && !self.boundary_events(&n.id).iter().any(|b| b.event_type() == "cancel")
            {
                out.push(format!(
                    "Transaction '{}' can be cancelled, but has no cancel boundary event; after undoing its work the item goes nowhere from there.",
                    n.label()
                ));
            }
            if n.event_type() == "cancel"
                && n.role() == Role::End
                && !n.parent.as_deref().and_then(|p| self.node(p)).is_some_and(|p| p.is_transaction())
            {
                out.push(format!(
                    "Cancel end event '{}' is not inside a transaction; it ends its path like a plain end event.",
                    n.label()
                ));
            }
            if let Some((format, _)) = n.script().filter(|(format, _)| format.eq_ignore_ascii_case("juel")) {
                out.push(format!(
                    "The script of '{}' is in {format}, which no interpreter runs; set variables with data.set instead.",
                    n.label()
                ));
            }
            if let Some(table) = n.decision()
                && let Err(problem) = crate::decision::check(table)
            {
                out.push(format!("The decision table of '{}' cannot be read: {problem}.", n.label()));
            }
            if n.role() == Role::Start && n.parent.is_none() && n.event_type() == "timer" && n.timer().is_none() {
                out.push(format!(
                    "Timer start '{}' has no usable data.date, data.cycle or data.duration; it creates no items by itself.",
                    n.label()
                ));
            }
            if n.kind == "bpmn:callActivity" && n.called_process().is_none() && n.run.is_none() {
                out.push(format!(
                    "Call activity '{}' names no process (data.called_process); it waits until someone closes it.",
                    n.label()
                ));
            }
            if (self.is_scope(n) || n.called_process().is_some()) && n.run.is_some() {
                out.push(format!(
                    "'{}' has a command, but its work is its inner steps or the process it calls; the command is never run.",
                    n.label()
                ));
            }
            for d in n.definitions().iter().filter(|_| n.role() == Role::Boundary) {
                match d.event_type() {
                    "timer" if d.timer().is_none() => out.push(format!(
                        "Boundary timer '{}' has no usable data.duration (e.g. 10m), data.date or data.cycle; it never fires by itself.",
                        n.label()
                    )),
                    "conditional" if d.waits_for_condition().is_none() => out.push(format!(
                        "Boundary event '{}' has no condition (data.condition); it only fires when someone takes it by hand.",
                        n.label()
                    )),
                    "message" | "signal" if d.event_ref().is_empty() => out.push(format!(
                        "Boundary event '{}' names no {} (data.{}); it only fires when someone takes it by hand.",
                        n.label(),
                        d.event_type(),
                        d.event_type()
                    )),
                    "timer" | "message" | "signal" | "error" | "escalation" | "compensation" | "conditional" | "cancel" => {}
                    other => out.push(format!(
                        "Boundary event '{}' has the type '{other}', which Tracegate does not execute on a boundary; it only fires when someone takes it by hand.",
                        n.label()
                    )),
                }
            }
            if n.is_multiple() {
                let definitions = n.definitions();
                let listed = n.data.get("events").and_then(Value::as_array).map(Vec::len).unwrap_or(0);
                if definitions.len() != listed || definitions.iter().any(|d| d.event_type().is_empty()) {
                    out.push(format!(
                        "Each entry of data.events of '{}' needs an event_type (message, signal, timer, conditional, ...).",
                        n.label()
                    ));
                }
                let thrown = |d: &Node| matches!(d.event_type(), "error" | "escalation" | "compensation" | "cancel");
                if n.needs_all() && definitions.iter().any(thrown) {
                    out.push(format!(
                        "'{}' waits for all of its events (data.parallel), but an error, an escalation, a compensation or a cancellation is thrown at it, not waited for; it catches none of them.",
                        n.label()
                    ));
                }
                if !n.throws() && n.role() != Role::Boundary {
                    for d in &definitions {
                        let waits = d.timer().is_some()
                            || d.waits_for_message().is_some()
                            || d.waits_for_signal().is_some()
                            || d.waits_for_condition().is_some();
                        let caught_in_event_sub = self.starts_event_sub(n) && thrown(d);
                        if !waits && !caught_in_event_sub && !d.event_type().is_empty() {
                            out.push(format!(
                                "The {} of '{}' is not complete (its name, time or condition is missing); the event does not wait for it.",
                                d.event_type(),
                                n.label()
                            ));
                        }
                    }
                }
                if n.throws()
                    && definitions.iter().filter(|d| !matches!(d.event_type(), "" | "signal" | "message" | "escalation")).count()
                        > 1
                {
                    out.push(format!(
                        "'{}' throws more than one of error, cancel, terminate, compensation and link; only the first of them happens.",
                        n.label()
                    ));
                }
            }
            if n.throws() && n.event_type() == "link" && self.link_target(n).is_none() {
                out.push(format!("Link event '{}' has no catching link event of the same name (data.link).", n.label()));
            }
            if let Some(spec) = n.data.get("multi_instance").filter(|_| n.multi_instance().is_none()) {
                out.push(format!("The multi-instance setting of '{}' is not usable ({spec}); it needs `collection`.", n.label()));
            }
            if n.run.is_some() && n.role() != Role::Action {
                out.push(format!("'{}' has a command but is not an action; the command is never run.", n.label()));
            }
            if let Some(r) = n.run() {
                for text in std::iter::once(&r.dir).chain(r.env.values()) {
                    if let Err(problem) = crate::expr::render(text, &Map::new())
                        && !problem.ends_with("is not set")
                    {
                        out.push(format!("The command settings of '{}' cannot be read: {problem}.", n.label()));
                    }
                }
                if !r.timeout.is_empty() && parse_duration_seconds(&Value::String(r.timeout.clone())).is_none() {
                    out.push(format!("The timeout '{}' of '{}' is not a duration such as 90s, 30m or 2h.", r.timeout, n.label()));
                }
            }
            if n.role() == Role::Event && n.data.get("event_type").and_then(Value::as_str) == Some("timer") && n.timer().is_none()
            {
                out.push(format!(
                    "Timer '{}' has no usable data.duration (e.g. 10m, P1M), data.date or data.cycle (e.g. R3/PT10M, 0 2 * * *); it waits until someone closes it.",
                    n.label()
                ));
            }
        }
        for n in self.flow_nodes() {
            for (what, text, language) in n.own_conditions() {
                if scripted_language(&language) {
                    if conditions_script(&language).is_none() {
                        out.push(format!(
                            "The {what} of '{}' is written in '{language}', which is not evaluated (javascript, python and groovy are, by a worker); it never holds.",
                            n.label()
                        ));
                    } else if n.role() == Role::Start && n.parent.is_none() {
                        out.push(format!(
                            "The {what} of start event '{}' is written in {language}; before an item exists there is nothing a worker could be given, so it has to be in Tracegate's language or FEEL.",
                            n.label()
                        ));
                    }
                    continue;
                }
                let read =
                    if language == "feel" && crate::expr::feel(&text).is_none() { format!("={text}") } else { text.clone() };
                if let Err(problem) = crate::expr::check(&read) {
                    out.push(format!("The {what} '{text}' of '{}' cannot be read: {problem}.", n.label()));
                }
            }
            let mut languages: Vec<String> = self.flow_out(&n.id).iter().filter(|e| e.scripted()).map(|e| e.language()).collect();
            languages.sort();
            languages.dedup();
            for language in languages.iter().filter(|l| conditions_script(l).is_none()) {
                out.push(format!(
                    "A condition on a flow out of '{}' is written in '{language}', which is not evaluated (javascript, python and groovy are, by a worker); a person decides there.",
                    n.label()
                ));
            }
            if languages.len() > 1 && languages.iter().all(|l| conditions_script(l).is_some()) {
                out.push(format!(
                    "The conditions on the flows out of '{}' are written in several scripting languages ({}); use one, or a person decides there.",
                    n.label(),
                    languages.join(", ")
                ));
            }
        }
        for e in &self.edges {
            if e.is_flow()
                && let (Some(a), Some(b)) = (self.node(&e.source), self.node(&e.target))
                && a.role().is_flow()
                && b.role().is_flow()
            {
                if b.role() == Role::Boundary {
                    out.push(format!("Flow '{}' -> '{}' leads into a boundary event; boundary events are only entered when they fire. It is ignored.", a.label(), b.label()));
                } else if a.parent != b.parent {
                    out.push(format!("Flow '{}' -> '{}' crosses the border of a sub-process; it is ignored. Connect to the sub-process itself.", a.label(), b.label()));
                }
            }
            if e.is_flow() {
                for end in [&e.source, &e.target] {
                    if let Some(n) = self.node(end)
                        && !n.role().is_flow()
                    {
                        out.push(format!(
                            "Flow '{}' -> '{}' touches '{}', which items never enter; it is ignored for tracking.",
                            e.source,
                            e.target,
                            n.label()
                        ));
                    }
                }
            }
        }
        out
    }
}

/// The text ("code") form of a process: what the YAML/JSON editor shows.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ProcessSource {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default)]
    pub nodes: Vec<Node>,
    #[serde(default)]
    pub edges: Vec<Edge>,
}

/// Parses a duration such as `45s`, `10m`, `2h`, `3d`, `1w` or a bare number of seconds.
pub fn parse_duration_seconds(v: &Value) -> Option<f64> {
    match v {
        Value::Number(n) => n.as_f64(),
        Value::String(s) if s.trim().starts_with(['P', 'p']) => iso_duration_seconds(s.trim()),
        Value::String(s) => {
            let s = s.trim().to_lowercase();
            let split = s.find(|c: char| !(c.is_ascii_digit() || c == '.')).unwrap_or(s.len());
            let num: f64 = s[..split].parse().ok()?;
            let mult = match s[split..].trim() {
                "" | "s" | "sec" | "secs" => 1.0,
                "m" | "min" | "mins" => 60.0,
                "h" | "hr" | "hrs" => 3600.0,
                "d" | "day" | "days" => 86400.0,
                "w" | "wk" | "week" | "weeks" => 604800.0,
                _ => return None,
            };
            Some(num * mult)
        }
        _ => None,
    }
}

/// ISO 8601 durations of a fixed length: `PT90S`, `PT10M`, `PT2H`, `P1D`, `P1W`, `P1DT12H`.
/// Months and years have no fixed length: timers take them (`calendar::Span`), other durations do not.
fn iso_duration_seconds(iso: &str) -> Option<f64> {
    Span::parse_iso(iso).filter(|s| s.months == 0).map(|s| s.seconds)
}

/// The entries of a JSON object as (name, text), in the order of their names. The order is part of
/// what the engine does (assignments are made in it), so it is stated here rather than left to the
/// map: a build in which serde_json keeps insertion order (its `preserve_order` feature, which a
/// dependency of the desktop turns on) must behave as one that sorts.
pub(crate) fn by_name(map: &serde_json::Map<String, Value>) -> Vec<(String, String)> {
    let mut entries: Vec<(String, String)> =
        map.iter().map(|(k, v)| (k.clone(), v.as_str().map(str::to_string).unwrap_or_else(|| v.to_string()))).collect();
    entries.sort_by(|a, b| a.0.cmp(&b.0));
    entries
}
