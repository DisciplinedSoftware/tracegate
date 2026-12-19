//! Mapping: processes, templates, and their nodes and edges.

use std::collections::BTreeMap;

use rusqlite::params;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use super::{Ctx, Empty, Op, op};
use crate::db::{self, AttachmentCount, Process, attachment_counts, new_id, now};
use crate::error::{AppError, Result};
use crate::model::{EDGE_KINDS, Edge, Graph, NODE_KINDS, Node, Position, Role, RunSpec, Size, Trigger};
use crate::source::{self, Format};

pub fn ops() -> Vec<Op> {
    vec![
        op(
            "meta_kinds",
            "GET",
            "/meta/kinds",
            "List every node and edge kind (BPMN 2.0 and VSM) that a process can contain, with its role and defaults.",
            meta_kinds,
        ),
        op("process_list", "GET", "/processes", "List processes, templates, or both, with item counts.", process_list),
        op(
            "template_list",
            "GET",
            "/templates",
            "List templates. A template is a process definition that holds no items and is copied to create processes.",
            template_list,
        ),
        op(
            "process_create",
            "POST",
            "/processes",
            "Create a process (or a template with is_template). Start blank, from a graph, from code (YAML, JSON or BPMN 2.0 XML in `source`; scripts a BPMN file keeps in files of their own go in `resources`), or copy a template with template_id.",
            process_create,
        ),
        op(
            "process_create_from_template",
            "POST",
            "/templates/{template_id}/processes",
            "Create a process from a template. Copies the diagram and the notes and documents attached to its gates and actions.",
            process_create_from_template,
        ),
        op(
            "template_create_from_process",
            "POST",
            "/processes/{process_id}/template",
            "Generate a template from an existing process. Copies the diagram and its definition-level notes and documents; items are not copied.",
            template_create_from_process,
        ),
        op(
            "process_get",
            "GET",
            "/processes/{process_id}",
            "Get a process or template: diagram, warnings, attachment counts per node and where its items currently are.",
            process_get,
        ),
        op(
            "process_update",
            "PATCH",
            "/processes/{process_id}",
            "Rename, re-describe, or replace the whole diagram of a process or template.",
            process_update,
        ),
        op(
            "process_delete",
            "DELETE",
            "/processes/{process_id}",
            "Delete a process or template. A process that still has items needs force=true, which deletes the items and their history too.",
            process_delete,
        ),
        op(
            "process_export",
            "GET",
            "/processes/{process_id}/source",
            "Get the process as code: YAML (default), JSON or BPMN 2.0 XML.",
            process_export,
        ),
        op(
            "process_import",
            "PUT",
            "/processes/{process_id}/source",
            "Replace the process diagram from code: YAML, JSON or BPMN 2.0 XML (scripts a BPMN file keeps in files of their own go in `resources`).",
            process_import,
        ),
        op(
            "process_validate",
            "GET",
            "/processes/{process_id}/validation",
            "Check a process for mapping problems (no start, unreachable states, gates without outcome names...).",
            process_validate,
        ),
        op(
            "process_layout",
            "POST",
            "/processes/{process_id}/layout",
            "Recompute the position of every node and the side every edge attaches to.",
            process_layout,
        ),
        op(
            "process_drawing",
            "POST",
            "/drawing",
            "Work out how a diagram is drawn, without changing or storing anything: the line of every edge (flows are led around the nodes they have nothing to do with, whatever their sides are) and where the names of edges, events and gates are written so that they sit on no line; where the badges of an event or a gate hang when a flow takes their usual place, and where a flow hops over another it has to cross. For the stored process `process_id`, or for a `graph` as given, for example one whose nodes were just moved.",
            process_drawing,
        )
        .quiet(),
        op(
            "node_add",
            "POST",
            "/processes/{process_id}/nodes",
            "Add a node (action, gate, event, VSM symbol, lane...) to a process. `parent` puts it inside a sub-process; a boundary event needs `attached_to`.",
            node_add,
        ),
        op(
            "node_update",
            "PATCH",
            "/processes/{process_id}/nodes/{node_id}",
            "Change a node: name, description, kind, trigger (manual/automatic), auto_complete, run (the command a worker executes), position, size, data.",
            node_update,
        ),
        op(
            "node_remove",
            "DELETE",
            "/processes/{process_id}/nodes/{node_id}",
            "Remove a node and the edges connected to it. The boundary events on it and the steps inside it are removed too.",
            node_remove,
        ),
        op(
            "edge_add",
            "POST",
            "/processes/{process_id}/edges",
            "Connect two nodes. On a gate, the edge name is the outcome (e.g. yes / no) and `condition` lets the engine take it by itself.",
            edge_add,
        ),
        op(
            "edge_update",
            "PATCH",
            "/processes/{process_id}/edges/{edge_id}",
            "Change an edge: name, description, condition, kind, ends, attachment sides, data.",
            edge_update,
        ),
        op("edge_remove", "DELETE", "/processes/{process_id}/edges/{edge_id}", "Remove an edge.", edge_remove),
    ]
}

// ----------------------------------------------------------------- views

#[derive(Serialize)]
struct Resolved {
    role: Role,
    /// event, action, gate, artifact or container
    category: &'static str,
    trigger: Trigger,
    auto_complete: bool,
    /// Who does the work of the state: `person`, `worker`, `timer` or `engine`.
    performer: &'static str,
    /// True when conditions on the outgoing flows let the engine pick the way.
    decides: bool,
}

#[derive(Serialize)]
struct Occupant {
    item_id: String,
    item_name: String,
    /// active, pending or waiting
    status: String,
}

#[derive(Serialize)]
pub struct ProcessView {
    #[serde(flatten)]
    process: Process,
    /// Effective engine settings per node, after defaults are applied.
    resolved: BTreeMap<String, Resolved>,
    warnings: Vec<String>,
    /// Definition-level notes and documents per node id ("" = on the process itself).
    attachments: BTreeMap<String, AttachmentCount>,
    /// Which items are currently in which state.
    occupancy: BTreeMap<String, Vec<Occupant>>,
    item_count: i64,
    /// Edges that lead back to an earlier state: the rework loops of the diagram.
    rework_edges: Vec<String>,
    /// Item variables the commands of this process expect (used as `${name}`).
    inputs: Vec<String>,
    /// Remarks from a BPMN import, when the call imported one.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    import_warnings: Vec<String>,
}

pub fn view(ctx: &Ctx, process: Process, import_warnings: Vec<String>) -> Result<ProcessView> {
    let g = &process.graph;
    let resolved = g
        .nodes
        .iter()
        .map(|n| {
            (
                n.id.clone(),
                Resolved {
                    role: n.role(),
                    category: n.role().category(),
                    trigger: n.trigger(),
                    auto_complete: g.auto_completes(n),
                    performer: n.performer(g),
                    decides: g.decides(n),
                },
            )
        })
        .collect();
    let mut occupancy: BTreeMap<String, Vec<Occupant>> = BTreeMap::new();
    let mut stmt = ctx.tx.prepare(
        "SELECT v.node_id, i.id, i.name, v.status FROM visits v JOIN items i ON i.id = v.item_id
         WHERE i.process_id = ?1 AND v.status != 'closed' ORDER BY i.name COLLATE NOCASE",
    )?;
    let rows = stmt.query_map([&process.id], |r| {
        Ok((r.get::<_, String>(0)?, Occupant { item_id: r.get(1)?, item_name: r.get(2)?, status: r.get(3)? }))
    })?;
    for row in rows {
        let (node, occupant) = row?;
        occupancy.entry(node).or_default().push(occupant);
    }
    drop(stmt);
    let item_count: i64 = ctx.tx.query_row("SELECT COUNT(*) FROM items WHERE process_id = ?1", [&process.id], |r| r.get(0))?;
    Ok(ProcessView {
        warnings: warnings(ctx, g)?,
        rework_edges: {
            let mut ids: Vec<String> = g.back_edges().into_iter().collect();
            ids.sort();
            ids
        },
        attachments: attachment_counts(ctx.tx, &process.id, None)?,
        inputs: g.inputs(),
        resolved,
        occupancy,
        item_count,
        import_warnings,
        process,
    })
}

#[derive(Serialize)]
struct ProcessSummary {
    id: String,
    kind: String,
    name: String,
    description: String,
    version: i64,
    source_id: Option<String>,
    created_at: String,
    updated_at: String,
    project_id: Option<String>,
    node_count: usize,
    pin_items: bool,
    item_count: i64,
    items_in_progress: i64,
    items_completed: i64,
}

fn summaries(ctx: &Ctx, kind: Option<&str>, project_id: Option<&str>) -> Result<Vec<ProcessSummary>> {
    let mut out = Vec::new();
    for p in db::list_processes(ctx.tx, kind, project_id)? {
        let (total, running, done): (i64, i64, i64) = ctx.tx.query_row(
            "SELECT COUNT(*), COALESCE(SUM(status = 'in_progress'), 0), COALESCE(SUM(status = 'completed'), 0) FROM items WHERE process_id = ?1",
            [&p.id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )?;
        out.push(ProcessSummary {
            node_count: p.graph.nodes.len(),
            pin_items: p.pin_items,
            id: p.id,
            kind: p.kind,
            name: p.name,
            description: p.description,
            version: p.version,
            source_id: p.source_id,
            created_at: p.created_at,
            updated_at: p.updated_at,
            project_id: p.project_id,
            item_count: total,
            items_in_progress: running,
            items_completed: done,
        });
    }
    Ok(out)
}

// ------------------------------------------------------------- operations

fn meta_kinds(_: &Ctx, _: Empty) -> Result<Value> {
    Ok(json!({
        "node_kinds": NODE_KINDS,
        "edge_kinds": EDGE_KINDS,
        "task_types": ["user", "service", "manual", "script", "send", "receive", "businessRule"],
        "event_types": ["message", "timer", "signal", "conditional", "escalation", "error", "cancel", "terminate", "compensation", "link", "multiple"],
        "execution": {
            "run": "On an action: { command, pool, dir, env, timeout, retries, allow_failure, max_runs }. Only `command` is required; a script task (data.script) needs none.",
            "command_environment": ["TG_ITEM_ID", "TG_ITEM_NAME", "TG_ITEM_REF", "TG_PROCESS_ID", "TG_NODE_ID", "TG_JOB_ID", "TG_RUN", "TG_ATTEMPT", "TG_VAR_<NAME>", "TG_VARIABLES", "TG_OUTPUT", "TG_ARTIFACTS", "TG_SCRIPT"],
            "result": "After a command: variables.<node id> = { ok, exit_code, duration_seconds, run, worker, ...what the command wrote as JSON to $TG_OUTPUT }. `error_code` in $TG_OUTPUT with a non-zero exit names the error for an error boundary event or an error event sub-process.",
            "conditions": "Operators = != < <= > >= and or not + - * / % ( ); values: numbers, 'text', true, false, null, lists ['a', 'b']; variables by path: a.b[0] (positions from 0). JUEL's eq ne lt gt le ge, div mod, `empty x` and `c ? a : b` are read too. A variable that is not set is an error, so a misspelt name stops the gate for a person. An expression that starts with `=` is FEEL, with FEEL's own rules and functions (positions from 1, a missing variable is null, `if .. then .. else`, `for`, `some/every`, lists, contexts, ranges, dates and durations, the built-in functions); this holds wherever an expression is written: conditions, inputs and outputs, data.set, completion conditions.",
            "scripted_conditions": "A flow with data.language = javascript, python or groovy has its condition evaluated by a worker (node, python3 or groovy on the worker's machine): variables are names in the condition, and execution.getVariable('name') works too. The state waits for that job like for a command; if it fails, a person decides or retries. The conditions of a state itself can be scripted the same way: data.loop.language, data.multi_instance.completion_language, data.completion_language of an ad-hoc sub-process, and data.language of a conditional event (intermediate, boundary, start of an event sub-process). Such a job has spec.asks (`loop`, `completion` or `event:<part>`) and reports output { <asks>: true or false }; it is asked once after each run that ended (loop, completion) or once per change of the variables (event), and one that failed counts as not answered until it is retried. The conditional start event of a process cannot be scripted: there is no item yet whose worker could be asked.",
            "variables": "Variables belong to the item, except: what data.input names on an action (its own while it is open), the element of a multi-instance run, everything set inside one run of a multi-instance action (gathered into variables.<node id>.results), everything set inside a sub-process with data.own_variables = true (gone when it ends, except what its data.output hands on), and a variable a data object drawn inside a sub-process declares (data.variable = name on the bpmn:dataObject: that one name belongs to the sub-process). data.output = { name: expression } hands values on when the action completes.",
            "timers": "data.duration (30s, 10m, 2h, 1d, or ISO 8601: PT10M, P1M, P1Y2M3DT4H; a month is a calendar month), data.date (2026-12-24T10:00:00Z) or data.cycle (R3/PT10M: three times ten minutes apart; R/P1M or 1h: without end; R5/2026-12-24T10:00:00Z/P1D: from a date; or a cron expression, in UTC: `0 2 * * *` (minute hour day month weekday), `0 0 9 ? * MON-FRI` (with seconds in front, as Spring and Camunda 8 write it; a seventh field is a year), `@daily`. Weekdays count from Sunday = 0. Day of the month: L its last day, L-2 two days before it, 15W the working day nearest to the 15th (in the same month), LW its last working day. Weekday: FRI#3 the third Friday of the month, FRIL (or 5L) its last Friday)."
        },
        "bpmn": {
            "sub_process": "A bpmn:subProcess with nodes whose `parent` is its id runs those inner steps; it completes when none of them is open. Without inner steps it is one plain action. What is set inside sets the item's variables, unless data.own_variables = true (see execution.variables).",
            "event_sub_process": "A bpmn:subProcess with data.triggered_by_event = true, placed in a sub-process or at the top level, is started by its one start event while the scope around it is open: data.event_type timer (duration, date or cycle), message, signal, conditional, error (data.error), escalation or compensation (or several of them, see multiple_events). event_sub_start starts one by hand, as if its event had happened (not a compensation one). With data.interrupting = false on the start event it runs beside the rest, as often as the event comes; otherwise it ends everything else in its scope and the scope ends with it. An error or escalation goes to the event sub-processes of a scope before the boundary events on it.",
            "transaction": "A bpmn:subProcess with data.transaction = true. An end event inside with data.event_type = cancel stops what still runs in it, undoes what was completed in it (the compensation actions, last completed first) and leaves by the boundary event with data.event_type = cancel. Naming that boundary event as `outcome` of state_close cancels the transaction by hand.",
            "ad_hoc_sub_process": "A bpmn:subProcess with data.ad_hoc = true: its inner steps without an incoming flow are started from outside, in any order and any number of times, with step_start; tracking.actions lists them as `steps`. data.activate (an expression giving node ids) starts some on entry. data.completion_condition is looked at whenever a step ended: when true the sub-process completes, cancelling what is still open unless data.cancel_remaining = false. Without a completion condition a person closes it (state_close).",
            "call_activity": "bpmn:callActivity with data.called_process (id or name of a process) sends a child item through that process, with a copy of the variables (or, with data.input, what it names plus the element of its run and the own variables of the scopes around it; data.input_all = true hands over everything and the inputs in addition, data.input_all = false only the inputs, which may be none); the result is variables.<node id> = { ok, item_id, outcome, variables }, and data.output = { name: expression } is worked out over the child's variables. With data.output_all = true every variable the child ended with is also set on the caller under its own name. An escalation nothing catches in the child reaches the escalation boundary events of the call activity.",
            "boundary_event": "bpmn:boundaryEvent with attached_to = the action. data.event_type: timer (data.duration, data.date or data.cycle), message (data.message, data.correlation_key), signal (data.signal), conditional (data.condition: fires when it becomes true), error (data.error = code, empty catches any), escalation (data.escalation), cancel (on a transaction), compensation. data.interrupting = false keeps the action open. Naming a boundary event as `outcome` of state_close fires it by hand.",
            "events": "bpmn:intermediateEvent catches by default: timer (data.duration or data.date), message (data.message + data.correlation_key, delivered with message_publish), signal (data.signal, signal_publish), conditional (data.condition), link (data.link). With auto_complete = true it throws: message (data.ttl keeps it when nobody waits yet; without it the server's --message-ttl holds, which is none by default), signal, escalation, compensation (data.activity limits it to one action), link. bpmn:endEvent throws: message, signal, error (data.error), escalation, compensation, cancel (in a transaction), terminate. A bpmn:startEvent of the process starts a new item by itself: on a message or signal when it is published, on a timer (data.date, data.cycle or data.duration) when it is due, on a condition (data.condition) when condition_publish offers variables for which it holds, or, with data.check_every = 1m, when the engine itself sees it become true (it looks with no variables, so the condition is about the clock: `=today() > date(\"2027-01-01\")`). A thrown message or signal carries no variables unless data.payload says so: `all` (everything the state sees) or { name: expression }.",
            "multiple_events": "An event with data.events = [ { event_type, ...what that type needs }, ... ] has several definitions. A catching one (start, intermediate, boundary, start of an event sub-process) happens when any one of them does; with data.parallel = true only when all of them have (a parallel multiple event; a start event of this kind remembers each event, per correlation key, until all have come, and only then creates the item, with the variables all of them carried; an event without a key, such as a signal or a timer, counts for every key; subscription_list shows what is remembered as `starts`). A throwing one (end event, intermediate event with auto_complete = true) throws them all: its signals, messages and escalations first, then at most one of error, cancel, terminate, compensation or link.",
            "event_based_gate": "bpmn:eventBasedGateway waits for the first of the timer, message, signal or conditional events its flows lead to. With data.event_gate_type = parallel it waits for all of them: each goes its way when it happens. With data.instantiate = true on a gate without incoming flow, the first of its events creates the item (a message or signal when published, a timer when due, a condition through condition_publish); a parallel one creates it when all of its events have come, remembered per correlation key like the events of a parallel multiple start.",
            "complex_gate": "bpmn:complexGateway splits like an inclusive gate. As a join it fires once data.activation_count paths have arrived, or data.activation_condition (over `arrived`, `incoming` and the variables) holds; the paths of the same round that arrive later are absorbed. Without either it waits for every path that can still arrive.",
            "receive_and_send": "A task with data.task_type = receive and data.message waits for that message; with data.instantiate = true and no incoming flow, that message creates the item. A task with data.task_type = send and data.message sends it (data.correlation_key, data.ttl, data.payload) and moves on; with a command instead, it runs the command.",
            "script_task": "A task with data.set = { name: expression } and no command: the engine sets those variables and moves on. A task with data.script and data.script_format (javascript, python, sh, bash, ruby, groovy, perl, php, r, powershell; data.interpreter overrides the program) is run by a worker: the script reads the variables from the JSON file $TG_VARIABLES, and the JSON object it writes to $TG_OUTPUT becomes variables. `run` gives it a pool, timeout, retries and so on. With data.script_format = feel the script is one FEEL expression the engine works out itself; its value is kept under data.result_variable (default: the node id).",
            "business_rule_task": "A task with data.decision = { hit_policy, inputs: [expression], outputs: [name], rules: [{ when: [test], then: [value] }] } evaluates the table when it starts; the result is variables.<node id> (or data.result_variable): the outputs of the matching rule with `matched` and `rule`, or for collect, rule_order and output_order `results` (and `values` for one output), or with data.decision.aggregation (sum, min, max, count) `value`. Tests: `-`, a value, `> 5`, `[1..5]`, `'a', 'b'`, `not(...)`. Hit policies: unique, first, any, priority, collect, rule_order, output_order. Instead of a table of its own, data.decision_ref names a decision (by id or name) of a DMN file imported with decision_import: its required decisions are evaluated first, its tests and expressions are FEEL, and the result has DMN's shape (one output: the value; several: an object; collect, rule order and output order: a list). data.map_decision_result = singleEntry | singleResult | collectEntries | resultList reshapes it as other engines do.",
            "layout": "Positions, sizes and the sides a flow leaves and arrives by (source_handle, target_handle) may be omitted: process_layout sets them. Where the usual line between two nodes would run through another node, it also sets data.detour on the flow: how far (in pixels) a line that leaves and arrives on the same side runs out before it turns. What is drawn is worked out from positions and sides each time (process_drawing): a flow whose line would run through a node it has nothing to do with (a data object or a note too), along its border, through a name or through the title of a sub-process frame is led around it, also after nodes were moved or sides chosen by hand, and the name of an event or a gate moves to another side of its shape when a flow runs through the usual one. Two flows are not drawn as one line (only out of a common side of one node, or into one), and they cross only where there is no way around; process_layout picks other sides for a flow when that saves a crossing. Where two flows cross, process_drawing names the point in 'hops' under the flow that runs level there: it is drawn with a small arch over the other. Boundary events are seated on the bottom border of their action, the one whose flow leads the least far rightmost, and an action with more of them than its border holds is made wider; their names are cut to the room between two flows where they do not fit in full ('room' in 'names'). The badges of an event or a gate move to another place around it where a flow has no way but through the usual one ('badges').",
            "implicit_split": "data.split = all on an action or event with several outgoing flows takes every flow without a condition and every flow whose condition holds (BPMN's implicit split). Without it, several ways out of an action are a choice.",
            "input_output": "data.input = { name: expression } gives an action variables of its own for as long as it is open; data.output = { name: expression } is worked out when it completes and set where the action stands. On a multi-instance action both are worked out per run, and the outputs become part of that run's entry in variables.<node id>.results.",
            "multi_instance": "data.multi_instance = { collection, element, sequential, completion_condition, completion_language } on an action, sub-process or call activity runs it once per element of the list `collection` evaluates to. Each run sees `<element>` and `<element>_index`, and what is set inside a run stays with it; the results are gathered in variables.<node id> = { ok, count, results }. The completion condition can read instances.completed, instances.total, instances.active.",
            "loop": "data.loop = { condition, language, test_before, max } repeats an action while the condition is true (max 100 by default).",
            "compensation": "An action with a compensation boundary event is undone by the action that event points to (data.for_compensation = true on that action); a sub-process can instead hold an event sub-process whose start event has data.event_type = compensation. A compensation throw event undoes the completed actions of its scope, last completed first, looking into completed sub-processes that have no compensation of their own. Of a multi-instance or loop action every completed run is undone by itself, with the variables that run had.",
            "not_executed": ["choreographies and conversations (BPMN does not execute them either)", "a condition in a scripting language on the start event of a process (there is no item yet; write it as an expression or in FEEL)"]
        },
        "glossary": {
            "process": "A mapped workflow: nodes connected by edges. Notation is per element, so BPMN and VSM elements can be mixed.",
            "template": "A process definition kept as a starting point. It holds no items.",
            "item": "The thing being tracked through a process, e.g. one codebase being ported.",
            "action": "A node where work happens (BPMN task, VSM process step).",
            "gate": "A node where a decision is taken (BPMN gateway). Its outgoing edges are its outcomes; an outcome may loop back (rework).",
            "state": "One stay of an item in one node. It is pending (waiting for a manual start), active, or closed.",
            "trigger": "automatic: the state starts when the previous one closes. manual: it waits until someone starts it.",
            "performer": "Who does the work of a state. person: a manual action or decision, closed with state_close. worker: an action with `run`, a command a worker executes. timer: a timer event. event: it waits for a message, a signal or a condition. process: a call activity, another item goes through another process. steps: a sub-process, its inner steps. engine: pass-through states, script tasks and gates decided by conditions.",
            "job": "One execution of an action's command, queued for a pool of workers. Its result is stored in the item's variables under the node id.",
            "variables": "What the process knows about an item. Conditions on the flows out of a gate read them, e.g. `cargo_checks.ok`.",
            "condition": "An expression on a flow out of a gate. The gate takes the first flow whose condition is true; the flow without a condition is the default."
        }
    }))
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct ListInput {
    /// `process` (default), `template` or `all`.
    kind: Option<String>,
    /// Only the processes of this project.
    project_id: Option<String>,
}

fn process_list(ctx: &Ctx, input: ListInput) -> Result<Value> {
    let kind = match input.kind.as_deref().unwrap_or("process") {
        "all" => None,
        k @ ("process" | "template") => Some(k),
        other => return Err(AppError::invalid(format!("kind '{other}' is not valid: use process, template or all"))),
    };
    Ok(json!({ "processes": summaries(ctx, kind, input.project_id.as_deref())? }))
}

fn template_list(ctx: &Ctx, _: Empty) -> Result<Value> {
    Ok(json!({ "templates": summaries(ctx, Some("template"), None)? }))
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct CreateInput {
    /// Required unless `source` carries a name.
    name: Option<String>,
    description: Option<String>,
    /// Create a template instead of a process. Templates belong to the workspace, not to a project.
    #[serde(default)]
    is_template: bool,
    /// The project the process goes to. Default: the workspace's default project.
    project_id: Option<String>,
    /// Copy the diagram, notes and documents of this template (or process).
    template_id: Option<String>,
    /// The diagram as structured data.
    graph: Option<Graph>,
    /// The diagram as code: YAML, JSON or BPMN 2.0 XML text.
    source: Option<String>,
    /// Format of `source`. Detected when omitted.
    format: Option<Format>,
    /// For BPMN XML that keeps scripts in files of their own (`camunda:resource="classpath://rules/check.groovy"`):
    /// the text of those files by name (`{"check.groovy": "..."}`; the name as the file writes it, its path or
    /// its file name). A script found here is taken into the process; one that is missing is named in `import_warnings`.
    #[serde(default)]
    resources: std::collections::BTreeMap<String, String>,
    /// Pin the items this process creates by itself (timer, message, signal and condition starts):
    /// each runs on a snapshot of the definitions taken when it is created. Default false.
    pin_items: Option<bool>,
}

/// Copies a definition, including its definition-level notes and documents.
fn copy_definition(
    ctx: &Ctx,
    from: &Process,
    kind: &str,
    project_id: Option<&str>,
    name: String,
    description: String,
) -> Result<Process> {
    let project_id = match kind {
        "template" if project_id.is_some() => return Err(AppError::invalid("a template belongs to no project")),
        "template" => None,
        _ => Some(db::project_for_new_process(ctx.tx, project_id)?),
    };
    let at = now();
    let p = Process {
        id: new_id(if kind == "template" { "tpl" } else { "prc" }),
        kind: kind.into(),
        name,
        description,
        version: 1,
        source_id: Some(from.id.clone()),
        created_at: at.clone(),
        updated_at: at.clone(),
        graph: from.graph.clone(),
        pin_items: from.pin_items,
        project_id,
        archived_at: None,
    };
    db::insert_process(ctx.tx, &p)?;
    ctx.tx.execute(
        "INSERT INTO notes (id, scope, process_id, node_id, body, author, created_at, updated_at)
         SELECT 'not_' || lower(hex(randomblob(6))), 'process', ?2, node_id, body, author, created_at, updated_at
         FROM notes WHERE process_id = ?1 AND scope = 'process'",
        params![from.id, p.id],
    )?;
    let mut stmt =
        ctx.tx.prepare(&format!("SELECT {} FROM documents WHERE process_id = ?1 AND scope = 'process'", db::DOCUMENT_COLS))?;
    let docs = stmt.query_map([&from.id], db::document_from_row)?.collect::<rusqlite::Result<Vec<_>>>()?;
    drop(stmt);
    for d in docs {
        // A copy refers to the same content: blobs are kept once per SHA-256.
        let id = new_id("doc");
        ctx.tx.execute(
            "INSERT INTO documents (id, scope, process_id, node_id, name, description, kind, url, media_type, size, sha256, author, created_at)
             VALUES (?1, 'process', ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
            params![id, p.id, d.node_id, d.name, d.description, d.kind, d.url, d.media_type, d.size, d.sha256, d.author, d.created_at],
        )?;
    }
    ctx.touch(Some(&p.id), None);
    Ok(p)
}

fn process_create(ctx: &Ctx, input: CreateInput) -> Result<ProcessView> {
    let kind = if input.is_template { "template" } else { "process" };
    if let Some(template_id) = &input.template_id {
        if input.graph.is_some() || input.source.is_some() {
            return Err(AppError::invalid("give either template_id or a diagram (graph / source), not both"));
        }
        let from = db::load_process(ctx.tx, template_id)?;
        let name = input.name.unwrap_or_else(|| from.name.clone());
        let description = input.description.unwrap_or_else(|| from.description.clone());
        let p = copy_definition(ctx, &from, kind, input.project_id.as_deref(), name, description)?;
        return view(ctx, p, vec![]);
    }
    let (mut name, mut description, mut graph, mut warnings) =
        (input.name, input.description, input.graph.unwrap_or_default(), vec![]);
    if let Some(text) = &input.source {
        if !graph.nodes.is_empty() {
            return Err(AppError::invalid("give either graph or source, not both"));
        }
        let (parsed, w) = source::parse_with(input.format, text, &input.resources)?;
        name = name.or(parsed.name);
        description = description.or(parsed.description);
        graph = Graph { nodes: parsed.nodes, edges: parsed.edges };
        warnings = w;
    }
    let name = name.filter(|n| !n.trim().is_empty()).ok_or_else(|| AppError::invalid("name is required"))?;
    graph.normalize()?;
    let project_id = match kind {
        "template" if input.project_id.is_some() => return Err(AppError::invalid("a template belongs to no project")),
        "template" => None,
        _ => Some(db::project_for_new_process(ctx.tx, input.project_id.as_deref())?),
    };
    let at = now();
    let p = Process {
        id: new_id(if input.is_template { "tpl" } else { "prc" }),
        kind: kind.into(),
        name,
        description: description.unwrap_or_default(),
        version: 1,
        source_id: None,
        created_at: at.clone(),
        updated_at: at,
        graph,
        pin_items: input.pin_items.unwrap_or(false),
        project_id,
        archived_at: None,
    };
    db::insert_process(ctx.tx, &p)?;
    ctx.touch(Some(&p.id), None);
    view(ctx, p, warnings)
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct FromTemplateInput {
    template_id: String,
    /// The project the process goes to. Default: the workspace's default project.
    project_id: Option<String>,
    /// Defaults to the template's name.
    name: Option<String>,
    description: Option<String>,
}

fn process_create_from_template(ctx: &Ctx, input: FromTemplateInput) -> Result<ProcessView> {
    let from = db::load_process(ctx.tx, &input.template_id)?;
    let name = input.name.unwrap_or_else(|| from.name.clone());
    let description = input.description.unwrap_or_else(|| from.description.clone());
    let p = copy_definition(ctx, &from, "process", input.project_id.as_deref(), name, description)?;
    view(ctx, p, vec![])
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct ToTemplateInput {
    process_id: String,
    /// Defaults to "<process name> template".
    name: Option<String>,
    description: Option<String>,
}

fn template_create_from_process(ctx: &Ctx, input: ToTemplateInput) -> Result<ProcessView> {
    let from = db::load_process(ctx.tx, &input.process_id)?;
    let name = input.name.unwrap_or_else(|| format!("{} template", from.name));
    let description = input.description.unwrap_or_else(|| from.description.clone());
    let p = copy_definition(ctx, &from, "template", None, name, description)?;
    view(ctx, p, vec![])
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct IdInput {
    process_id: String,
}

fn process_get(ctx: &Ctx, input: IdInput) -> Result<ProcessView> {
    view(ctx, db::load_process(ctx.tx, &input.process_id)?, vec![])
}

pub(crate) fn check_version(p: &Process, expected: Option<i64>) -> Result<()> {
    match expected {
        Some(v) if v != p.version => Err(AppError::conflict(format!(
            "the process changed since version {v} (it is now at version {}); reload it and apply the change again",
            p.version
        ))),
        _ => Ok(()),
    }
}

/// Validates and stores a changed diagram. A state an item is currently in cannot be removed.
/// Pinned items do not count: they keep running on their snapshot.
pub(crate) fn save_graph(ctx: &Ctx, p: &mut Process) -> Result<()> {
    p.graph.normalize()?;
    // A step that changes scope is checked as grouping checks it, however the diagram was sent.
    if let Ok(stored) = db::load_process(ctx.tx, &p.id) {
        super::structure::check_scope_changes(ctx, &stored, &p.graph)?;
    }
    let mut stmt = ctx.tx.prepare(
        "SELECT DISTINCT v.node_id, v.node_name, i.name FROM visits v JOIN items i ON i.id = v.item_id
         WHERE i.process_id = ?1 AND v.status != 'closed' AND i.snapshot_id IS NULL",
    )?;
    let open = stmt
        .query_map([&p.id], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?)))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    drop(stmt);
    for (node_id, node_name, item_name) in open {
        if p.graph.node(&node_id).is_none() {
            return Err(AppError::conflict(format!(
                "'{node_name}' cannot be removed: item '{item_name}' is currently in that state"
            )));
        }
    }
    db::update_process(ctx.tx, p)
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct UpdateInput {
    process_id: String,
    name: Option<String>,
    description: Option<String>,
    /// Replaces the whole diagram.
    graph: Option<Graph>,
    /// Reject the change if the process is no longer at this version (someone else edited it).
    expected_version: Option<i64>,
    /// Pin the items this process creates by itself (timer, message, signal and condition starts).
    pin_items: Option<bool>,
}

fn process_update(ctx: &Ctx, input: UpdateInput) -> Result<ProcessView> {
    let mut p = db::load_process(ctx.tx, &input.process_id)?;
    check_version(&p, input.expected_version)?;
    if let Some(name) = input.name {
        if name.trim().is_empty() {
            return Err(AppError::invalid("name cannot be empty"));
        }
        p.name = name;
    }
    if let Some(d) = input.description {
        p.description = d;
    }
    if let Some(g) = input.graph {
        p.graph = g;
    }
    if let Some(pin) = input.pin_items {
        p.pin_items = pin;
    }
    save_graph(ctx, &mut p)?;
    view(ctx, p, vec![])
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct DeleteInput {
    process_id: String,
    /// Also delete the items tracked in this process, with their history, notes and documents.
    #[serde(default)]
    force: bool,
}

fn process_delete(ctx: &Ctx, input: DeleteInput) -> Result<Value> {
    let p = db::load_process(ctx.tx, &input.process_id)?;
    let items: i64 = ctx.tx.query_row("SELECT COUNT(*) FROM items WHERE process_id = ?1", [&p.id], |r| r.get(0))?;
    if items > 0 && !input.force {
        return Err(AppError::conflict(format!(
            "'{}' still tracks {items} item(s); pass force=true to delete them and their history as well",
            p.name
        )));
    }
    // Pinned items of other processes that may still call this one would lose the items they
    // called, or have nowhere to keep the next one: they have to end first.
    let needed = crate::snapshot::processes_needed_by_open_items(ctx.tx)?;
    if let Some(snapshots) = needed.get(&p.id) {
        let mut stmt = ctx.tx.prepare(&format!(
            "SELECT name FROM items WHERE status != 'completed' AND process_id != ?1 AND snapshot_id IN ({}) ORDER BY name LIMIT 5",
            vec!["?"; snapshots.len()].join(", ")
        ))?;
        let mut values: Vec<&str> = vec![p.id.as_str()];
        values.extend(snapshots.iter().map(String::as_str));
        let names: Vec<String> =
            stmt.query_map(rusqlite::params_from_iter(values), |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
        return Err(AppError::conflict(format!(
            "'{}' is pinned as a called process by items that are still open ({}); complete or delete them first",
            p.name,
            names.join(", ")
        )));
    }
    // Evidence is kept with what it is evidence of: such a process is archived, with its items,
    // instead of deleted. Nothing starts in it any more and nothing calls it.
    if super::storage::kept_count(ctx, "process_id", &p.id)? > 0 {
        for item in db::list_items_archived(ctx.tx, Some(&p.id), None, true)? {
            crate::engine::archive_item(ctx, &item, "Archived with its process instead of deleted: evidence refers to it.")?;
        }
        for table in ["schedules", "start_conditions", "start_parts"] {
            ctx.tx.execute(&format!("DELETE FROM {table} WHERE process_id = ?1"), [&p.id])?;
        }
        ctx.tx.execute("UPDATE processes SET archived_at = ?2 WHERE id = ?1", params![p.id, now()])?;
        return Ok(json!({ "archived": p.id, "items_archived": items, "why": "evidence refers to its items; they are kept" }));
    }
    // Items elsewhere that these items called, or that called them, must hear of it.
    for item in db::list_items(ctx.tx, Some(&p.id), None)? {
        crate::engine::item_removed(ctx, &item)?;
    }
    ctx.tx.execute("DELETE FROM processes WHERE id = ?1", [&p.id])?;
    Ok(json!({ "deleted": p.id, "items_deleted": items }))
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct ExportInput {
    process_id: String,
    /// yaml (default), json or bpmn.
    format: Option<Format>,
}

fn process_export(ctx: &Ctx, input: ExportInput) -> Result<Value> {
    let p = db::load_process(ctx.tx, &input.process_id)?;
    let format = input.format.unwrap_or(Format::Yaml);
    let slug: String = p.name.to_lowercase().chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '-' }).collect();
    Ok(json!({
        "format": format,
        "source": source::render(format, &p)?,
        "file_name": format!("{}.{}", slug.trim_matches('-'), format.extension()),
        "media_type": format.media_type(),
        "version": p.version,
    }))
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct ImportInput {
    process_id: String,
    /// YAML, JSON or BPMN 2.0 XML text.
    source: String,
    /// Detected when omitted.
    format: Option<Format>,
    /// For BPMN XML that keeps scripts in files of their own (`camunda:resource="classpath://rules/check.groovy"`):
    /// the text of those files by name (`{"check.groovy": "..."}`; the name as the file writes it, its path or
    /// its file name). A script found here is taken into the process; one that is missing is named in `import_warnings`.
    #[serde(default)]
    resources: std::collections::BTreeMap<String, String>,
    expected_version: Option<i64>,
}

fn process_import(ctx: &Ctx, input: ImportInput) -> Result<ProcessView> {
    let mut p = db::load_process(ctx.tx, &input.process_id)?;
    check_version(&p, input.expected_version)?;
    let (parsed, warnings) = source::parse_with(input.format, &input.source, &input.resources)?;
    if let Some(name) = parsed.name.filter(|n| !n.trim().is_empty()) {
        p.name = name;
    }
    if let Some(d) = parsed.description {
        p.description = d;
    }
    p.graph = Graph { nodes: parsed.nodes, edges: parsed.edges };
    save_graph(ctx, &mut p)?;
    view(ctx, p, warnings)
}

/// What the diagram itself says is doubtful, and what only the store can tell: a business-rule
/// task that names a decision no imported DMN file holds.
fn warnings(ctx: &Ctx, graph: &Graph) -> Result<Vec<String>> {
    let mut out = graph.warnings();
    for n in &graph.nodes {
        if let Some(reference) = n.decision_ref()
            && db::find_decision(ctx.tx, reference)?.is_none()
        {
            out.push(format!(
                "'{}' names the decision '{reference}', which no imported DMN file holds; import the file (decision_import), or the task stops there with a problem.",
                n.label()
            ));
        }
    }
    Ok(out)
}

fn process_validate(ctx: &Ctx, input: IdInput) -> Result<Value> {
    let p = db::load_process(ctx.tx, &input.process_id)?;
    let warnings = warnings(ctx, &p.graph)?;
    Ok(json!({ "valid": warnings.is_empty(), "warnings": warnings }))
}

fn process_layout(ctx: &Ctx, input: IdInput) -> Result<ProcessView> {
    let mut p = db::load_process(ctx.tx, &input.process_id)?;
    crate::layout::auto_layout(&mut p.graph);
    save_graph(ctx, &mut p)?;
    view(ctx, p, vec![])
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct DrawingInput {
    /// The process to draw, as it is stored.
    process_id: Option<String>,
    /// Or the graph to draw, as it is given: nodes with their positions (and sizes), edges with their sides.
    graph: Option<Graph>,
}

fn process_drawing(ctx: &Ctx, input: DrawingInput) -> Result<crate::layout::Drawing> {
    let graph = match (input.graph, input.process_id) {
        (Some(graph), _) => graph,
        (None, Some(id)) => db::load_process(ctx.tx, &id)?.graph,
        (None, None) => return Err(AppError::invalid("give the process_id of a stored process, or a graph")),
    };
    Ok(crate::layout::drawing(&graph))
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct NodeInput {
    process_id: String,
    /// On node_add: the id of the new node (generated when omitted). On node_update: a new id for the node.
    id: Option<String>,
    /// Required on node_add. See meta_kinds.
    kind: Option<String>,
    name: Option<String>,
    description: Option<String>,
    trigger: Option<Trigger>,
    auto_complete: Option<bool>,
    /// Omit to let Tracegate place the node next to its neighbours.
    position: Option<Position>,
    size: Option<Size>,
    /// Makes the action executable by a worker. An empty `command` removes it again.
    run: Option<RunSpec>,
    /// The sub-process to put the node inside. An empty string moves it to the top level.
    parent: Option<String>,
    /// Boundary events: the action or sub-process the event sits on.
    attached_to: Option<String>,
    /// Replaces the node's data.
    data: Option<Map<String, Value>>,
    /// node_update and node_remove: the node to change.
    node_id: Option<String>,
    expected_version: Option<i64>,
}

fn node_add(ctx: &Ctx, input: NodeInput) -> Result<Value> {
    let mut p = db::load_process(ctx.tx, &input.process_id)?;
    check_version(&p, input.expected_version)?;
    let kind = input.kind.ok_or_else(|| AppError::invalid("kind is required; call meta_kinds for the list"))?;
    let id = input.id.unwrap_or_else(|| new_id("n"));
    p.graph.nodes.push(Node {
        id: id.clone(),
        kind,
        name: input.name.unwrap_or_default(),
        description: input.description.unwrap_or_default(),
        trigger: input.trigger,
        auto_complete: input.auto_complete,
        position: input.position,
        size: input.size,
        run: input.run,
        parent: input.parent,
        attached_to: input.attached_to,
        data: input.data.unwrap_or_default(),
    });
    save_graph(ctx, &mut p)?;
    Ok(json!({ "node": p.graph.node(&id), "version": p.version }))
}

fn node_update(ctx: &Ctx, input: NodeInput) -> Result<Value> {
    let mut p = db::load_process(ctx.tx, &input.process_id)?;
    check_version(&p, input.expected_version)?;
    let node_id = input.node_id.ok_or_else(|| AppError::invalid("node_id is required"))?;
    let new_id = input.id.clone().unwrap_or_else(|| node_id.clone());
    let n = p.graph.nodes.iter_mut().find(|n| n.id == node_id).ok_or_else(|| AppError::not_found("node", &node_id))?;
    n.id = new_id.clone();
    if let Some(v) = input.kind {
        n.kind = v;
    }
    if let Some(v) = input.name {
        n.name = v;
    }
    if let Some(v) = input.description {
        n.description = v;
    }
    if input.trigger.is_some() {
        n.trigger = input.trigger;
    }
    if input.auto_complete.is_some() {
        n.auto_complete = input.auto_complete;
    }
    if input.position.is_some() {
        n.position = input.position;
    }
    if input.size.is_some() {
        n.size = input.size;
    }
    if let Some(v) = input.data {
        n.data = v;
    }
    if input.run.is_some() {
        n.run = input.run;
    }
    if input.parent.is_some() {
        n.parent = input.parent;
    }
    if input.attached_to.is_some() {
        n.attached_to = input.attached_to;
    }
    if new_id != node_id {
        for other in p.graph.nodes.iter_mut() {
            for link in [&mut other.parent, &mut other.attached_to] {
                if link.as_deref() == Some(node_id.as_str()) {
                    *link = Some(new_id.clone());
                }
            }
            if other.data.get("activity").and_then(Value::as_str) == Some(node_id.as_str()) {
                other.data.insert("activity".into(), json!(new_id));
            }
        }
        for e in p.graph.edges.iter_mut() {
            if e.source == node_id {
                e.source = new_id.clone();
            }
            if e.target == node_id {
                e.target = new_id.clone();
            }
        }
        // Keep history and attachments pointing at the renamed node. Pinned items keep the node
        // ids of their snapshot, so their history, work and attachments are left as they are.
        for table in ["notes", "documents"] {
            ctx.tx.execute(
                &format!(
                    "UPDATE {table} SET node_id = ?3 WHERE process_id = ?1 AND node_id = ?2
                       AND (item_id IS NULL OR item_id IN (SELECT id FROM items WHERE snapshot_id IS NULL))"
                ),
                params![p.id, node_id, new_id],
            )?;
        }
        for table in ["visits", "jobs", "subscriptions"] {
            ctx.tx.execute(
                &format!(
                    "UPDATE {table} SET node_id = ?3 WHERE node_id = ?2
                       AND item_id IN (SELECT id FROM items WHERE process_id = ?1 AND snapshot_id IS NULL)"
                ),
                params![p.id, node_id, new_id],
            )?;
        }
    }
    save_graph(ctx, &mut p)?;
    Ok(json!({ "node": p.graph.node(&new_id), "version": p.version }))
}

fn node_remove(ctx: &Ctx, input: NodeInput) -> Result<Value> {
    let mut p = db::load_process(ctx.tx, &input.process_id)?;
    check_version(&p, input.expected_version)?;
    let node_id = input.node_id.ok_or_else(|| AppError::invalid("node_id is required"))?;
    if p.graph.node(&node_id).is_none() {
        return Err(AppError::not_found("node", &node_id));
    }
    // What sits on the node or inside it goes with it.
    let mut gone: Vec<String> = vec![node_id.clone()];
    loop {
        let more: Vec<String> = p
            .graph
            .nodes
            .iter()
            .filter(|n| !gone.contains(&n.id))
            .filter(|n| [&n.parent, &n.attached_to].into_iter().flatten().any(|link| gone.contains(link)))
            .map(|n| n.id.clone())
            .collect();
        if more.is_empty() {
            break;
        }
        gone.extend(more);
    }
    p.graph.nodes.retain(|n| !gone.contains(&n.id));
    let before = p.graph.edges.len();
    p.graph.edges.retain(|e| !gone.contains(&e.source) && !gone.contains(&e.target));
    let edges_removed = before - p.graph.edges.len();
    save_graph(ctx, &mut p)?;
    Ok(json!({ "removed": node_id, "also_removed": gone[1..], "edges_removed": edges_removed, "version": p.version }))
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct EdgeInput {
    process_id: String,
    /// On edge_add: the id of the new edge (generated when omitted).
    id: Option<String>,
    /// Defaults to bpmn:sequenceFlow. See meta_kinds.
    kind: Option<String>,
    /// Source node id. Required on edge_add.
    #[serde(alias = "from")]
    source: Option<String>,
    /// Target node id. Required on edge_add.
    #[serde(alias = "to")]
    target: Option<String>,
    /// Label; the outcome name when the source is a gate.
    name: Option<String>,
    description: Option<String>,
    /// When true for the item's variables, the gate takes this flow by itself. Empty removes it.
    condition: Option<String>,
    /// top, right, bottom or left. Chosen automatically when omitted.
    source_handle: Option<String>,
    /// top, right, bottom or left. Chosen automatically when omitted.
    target_handle: Option<String>,
    data: Option<Map<String, Value>>,
    /// edge_update and edge_remove: the edge to change.
    edge_id: Option<String>,
    expected_version: Option<i64>,
}

fn edge_add(ctx: &Ctx, input: EdgeInput) -> Result<Value> {
    let mut p = db::load_process(ctx.tx, &input.process_id)?;
    check_version(&p, input.expected_version)?;
    let source = input.source.ok_or_else(|| AppError::invalid("source is required"))?;
    let target = input.target.ok_or_else(|| AppError::invalid("target is required"))?;
    let id = input.id.unwrap_or_else(|| new_id("e"));
    p.graph.edges.push(Edge {
        id: id.clone(),
        kind: input.kind.unwrap_or_else(|| "bpmn:sequenceFlow".into()),
        source,
        target,
        name: input.name.unwrap_or_default(),
        description: input.description.unwrap_or_default(),
        condition: input.condition.unwrap_or_default(),
        source_handle: input.source_handle,
        target_handle: input.target_handle,
        data: input.data.unwrap_or_default(),
    });
    save_graph(ctx, &mut p)?;
    Ok(json!({ "edge": p.graph.edge(&id), "version": p.version }))
}

fn edge_update(ctx: &Ctx, input: EdgeInput) -> Result<Value> {
    let mut p = db::load_process(ctx.tx, &input.process_id)?;
    check_version(&p, input.expected_version)?;
    let edge_id = input.edge_id.ok_or_else(|| AppError::invalid("edge_id is required"))?;
    let e = p.graph.edges.iter_mut().find(|e| e.id == edge_id).ok_or_else(|| AppError::not_found("edge", &edge_id))?;
    let moved = input.source.is_some() || input.target.is_some();
    if let Some(v) = input.kind {
        e.kind = v;
    }
    if let Some(v) = input.source {
        e.source = v;
    }
    if let Some(v) = input.target {
        e.target = v;
    }
    if let Some(v) = input.name {
        e.name = v;
    }
    if let Some(v) = input.description {
        e.description = v;
    }
    if let Some(v) = input.condition {
        e.condition = v;
    }
    if moved && input.source_handle.is_none() && input.target_handle.is_none() {
        e.source_handle = None;
        e.target_handle = None;
    }
    if input.source_handle.is_some() {
        e.source_handle = input.source_handle;
    }
    if input.target_handle.is_some() {
        e.target_handle = input.target_handle;
    }
    if let Some(v) = input.data {
        e.data = v;
    }
    save_graph(ctx, &mut p)?;
    Ok(json!({ "edge": p.graph.edge(&edge_id), "version": p.version }))
}

fn edge_remove(ctx: &Ctx, input: EdgeInput) -> Result<Value> {
    let mut p = db::load_process(ctx.tx, &input.process_id)?;
    check_version(&p, input.expected_version)?;
    let edge_id = input.edge_id.ok_or_else(|| AppError::invalid("edge_id is required"))?;
    if p.graph.edge(&edge_id).is_none() {
        return Err(AppError::not_found("edge", &edge_id));
    }
    p.graph.edges.retain(|e| e.id != edge_id);
    save_graph(ctx, &mut p)?;
    Ok(json!({ "removed": edge_id, "version": p.version }))
}
