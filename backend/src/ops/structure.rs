//! Changing how a process is nested without changing what it does: grouping steps into a
//! sub-process, ungrouping one, moving a step into another scope. Each can be previewed
//! (`dry_run`), keeps the ids it can, and refuses a change it cannot make without changing what
//! the process does, saying why, rather than guessing.

use std::collections::BTreeSet;

use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{Value, json};

use super::process::{check_version, save_graph, view};
use super::{Ctx, Op, op};
use crate::db::{self, Process};
use crate::error::{AppError, Result};
use crate::model::{Edge, Graph, Node, Position, Role, Size};

pub fn ops() -> Vec<Op> {
    vec![
        op(
            "node_group",
            "POST",
            "/processes/{process_id}/groups",
            "Put steps into a new sub-process, in the scope they are in, keeping their ids. The flows that led into them lead into the sub-process, the flow that left them leaves from it; a start and an end event are added inside. Refused, with the reason, when that would change what the process does: steps of different scopes, a start or end event, an event sub-process, a data object of the scope, more than one way in or out, a way out with a condition or from a step that also leads elsewhere, a boundary event whose path leaves the steps, or an item currently in one of them. With `dry_run` nothing is saved: the answer says what would change.",
            node_group,
        ),
        op(
            "node_ungroup",
            "POST",
            "/processes/{process_id}/nodes/{node_id}/ungroup",
            "Take the steps out of a sub-process into the scope around it and remove the sub-process, its start and its end event; the flows into and out of it lead to its first and from its last step. Refused for a sub-process whose frame means something (boundary events, multi-instance or loop, transaction, ad-hoc, event sub-process, its own variables or mappings, event sub-processes or data objects inside), one with more than one start, end or way out, or one where an item currently is. With `dry_run` nothing is saved.",
            node_ungroup,
        ),
        op(
            "node_move",
            "POST",
            "/processes/{process_id}/nodes/{node_id}/move",
            "Move a step, with what sits on it and what is inside it, into another sub-process (`parent`) or to the top level (no `parent`), keeping its id. Refused when a flow would then cross the border of a sub-process (connect it after moving, or group instead), for a boundary event (move its action), into itself, or while an item is in it. With `dry_run` nothing is saved.",
            node_move,
        ),
    ]
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct GroupInput {
    process_id: String,
    /// The steps to group, all in one scope. Boundary events come with their action, inner steps with their sub-process.
    node_ids: Vec<String>,
    /// The new sub-process's id (default: made up).
    id: Option<String>,
    name: Option<String>,
    #[serde(default)]
    dry_run: bool,
    expected_version: Option<i64>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct UngroupInput {
    process_id: String,
    node_id: String,
    #[serde(default)]
    dry_run: bool,
    expected_version: Option<i64>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct MoveInput {
    process_id: String,
    node_id: String,
    /// The sub-process to move it into; omitted: the top level.
    parent: Option<String>,
    #[serde(default)]
    dry_run: bool,
    expected_version: Option<i64>,
}

fn refuse(why: impl Into<String>) -> AppError {
    AppError::invalid(why.into())
}

/// Sequence flows between steps items go through.
fn flows(g: &Graph) -> impl Iterator<Item = &Edge> {
    g.edges
        .iter()
        .filter(|e| e.is_flow())
        .filter(|e| [&e.source, &e.target].into_iter().all(|id| g.node(id).is_some_and(|n| n.role().is_flow())))
}

fn label(g: &Graph, id: &str) -> String {
    g.node(id).map(|n| n.label()).unwrap_or_else(|| id.to_string())
}

/// `id` and everything inside it or sitting on it, to any depth.
fn with_dependents(g: &Graph, ids: &BTreeSet<String>) -> BTreeSet<String> {
    let mut out = ids.clone();
    loop {
        let more: Vec<String> = g
            .nodes
            .iter()
            .filter(|n| !out.contains(&n.id))
            .filter(|n| [&n.parent, &n.attached_to].into_iter().flatten().any(|p| out.contains(p)))
            .map(|n| n.id.clone())
            .collect();
        if more.is_empty() {
            return out;
        }
        out.extend(more);
    }
}

/// Items not pinned to a snapshot follow the live definition: one standing in a step being
/// regrouped would find its state in another scope than the one it entered.
fn refuse_if_occupied(ctx: &Ctx, p: &Process, nodes: &BTreeSet<String>) -> Result<()> {
    let mut stmt = ctx.tx.prepare(
        "SELECT v.node_id, i.name FROM visits v JOIN items i ON i.id = v.item_id
          WHERE i.process_id = ?1 AND v.status != 'closed' AND i.snapshot_id IS NULL",
    )?;
    let open = stmt
        .query_map([&p.id], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    if let Some((node, item)) = open.into_iter().find(|(n, _)| nodes.contains(n)) {
        return Err(AppError::conflict(format!(
            "item '{item}' is in '{}' now: finish or move it first (pinned items are not affected)",
            label(&p.graph, &node)
        )));
    }
    Ok(())
}

/// Compensation is scoped: a compensation throw undoes what completed in its own sub-process. Moving
/// an action that can be compensated, a compensation handler or a throw across a border, or
/// regrouping a scope that throws compensation, would change what gets undone.
/// `scopes`: the scopes steps leave or enter (`None`: the top level).
fn refuse_if_compensation(g: &Graph, moving: &BTreeSet<String>, scopes: &[Option<String>]) -> Result<()> {
    let compensates = |n: &Node| n.for_compensation() || n.data_str("event_type") == "compensation";
    if let Some(n) = g.nodes.iter().find(|n| moving.contains(&n.id) && compensates(n)) {
        return Err(refuse(format!("'{}' takes part in compensation: what it undoes depends on its sub-process", n.label())));
    }
    let throws = |n: &Node| n.role() != Role::Boundary && n.data_str("event_type") == "compensation";
    if let Some(n) = g.nodes.iter().find(|n| throws(n) && scopes.contains(&n.parent)) {
        return Err(refuse(format!(
            "'{}' compensates what completed in its scope: moving steps in or out of it would change what is undone",
            n.label()
        )));
    }
    Ok(())
}

/// Warnings the change would add (flows across a border, mostly): the change is refused then.
fn refuse_new_warnings(before: &Graph, after: &Graph) -> Result<()> {
    let old: BTreeSet<String> = before.warnings().into_iter().collect();
    let new: Vec<String> = after.warnings().into_iter().filter(|w| !old.contains(w)).collect();
    if new.is_empty() { Ok(()) } else { Err(refuse(format!("it would change what the process does: {}", new.join(" ")))) }
}

fn unused_id(g: &Graph, wanted: &str) -> String {
    let taken = |id: &str| g.nodes.iter().any(|n| n.id == id) || g.edges.iter().any(|e| e.id == id);
    if !taken(wanted) {
        return wanted.to_string();
    }
    (2..).map(|i| format!("{wanted}_{i}")).find(|id| !taken(id)).unwrap_or_default()
}

fn bounds(nodes: &[&Node]) -> (f64, f64, f64, f64) {
    let mut b = (f64::MAX, f64::MAX, f64::MIN, f64::MIN);
    for n in nodes {
        let p = n.position.unwrap_or(Position { x: 0.0, y: 0.0 });
        let s = n.size();
        b = (b.0.min(p.x), b.1.min(p.y), b.2.max(p.x + s.width), b.3.max(p.y + s.height));
    }
    b
}

fn center_y(n: &Node) -> f64 {
    n.position.map(|p| p.y).unwrap_or(0.0) + n.size().height / 2.0
}

/// Saves the change, or with `dry_run` only says what it would be.
fn finish(ctx: &Ctx, mut p: Process, graph: Graph, dry_run: bool, preview: Value) -> Result<Value> {
    let before = p.graph.clone();
    let mut after = graph;
    after.normalize()?;
    refuse_new_warnings(&before, &after)?;
    if dry_run {
        return Ok(json!({ "dry_run": true, "preview": preview, "graph": after }));
    }
    p.graph = after;
    save_graph(ctx, &mut p)?;
    let saved = view(ctx, p, Vec::new())?;
    Ok(json!({ "dry_run": false, "preview": preview, "process": saved }))
}

fn node_group(ctx: &Ctx, input: GroupInput) -> Result<Value> {
    let p = db::load_process(ctx.tx, &input.process_id)?;
    check_version(&p, input.expected_version)?;
    let g = &p.graph;
    if input.node_ids.is_empty() {
        return Err(refuse("name the steps to group (node_ids)"));
    }
    // The steps named, without boundary events (they come with their action).
    let mut top: BTreeSet<String> = BTreeSet::new();
    for id in &input.node_ids {
        let n = g.node(id).ok_or_else(|| AppError::not_found("node", id))?;
        match n.role() {
            Role::Boundary => {
                let host = n.attached_to.clone().unwrap_or_default();
                if !input.node_ids.contains(&host) {
                    return Err(refuse(format!("'{}' sits on '{}': group that action", n.label(), label(g, &host))));
                }
            }
            Role::Container => return Err(refuse(format!("'{}' is a lane: lanes are not grouped", n.label()))),
            _ => {
                top.insert(id.clone());
            }
        }
    }
    let scope = g.node(top.iter().next().unwrap()).and_then(|n| n.parent.clone());
    if let Some(other) = top.iter().find(|id| g.node(id).and_then(|n| n.parent.clone()) != scope) {
        return Err(refuse(format!(
            "'{}' is in another scope than '{}': group steps of one scope",
            label(g, other),
            label(g, top.iter().next().unwrap())
        )));
    }
    for id in &top {
        let n = g.node(id).unwrap();
        if n.role() == Role::Start {
            return Err(refuse(format!("'{}' starts its scope: a start event stays where it is", n.label())));
        }
        if n.role() == Role::End {
            return Err(refuse(format!("'{}' would end the new sub-process instead of its scope", n.label())));
        }
        if n.is_event_sub() {
            return Err(refuse(format!("'{}' is started by its scope: grouping would change which", n.label())));
        }
        if n.kind == "bpmn:dataObject" && !n.data_str("variable").is_empty() {
            return Err(refuse(format!("'{}' holds a variable of its scope: grouping would change who sees it", n.label())));
        }
    }
    // The boundary events of the grouped actions move with them.
    let boundaries: BTreeSet<String> = g
        .nodes
        .iter()
        .filter(|n| n.role() == Role::Boundary && n.attached_to.as_ref().is_some_and(|h| top.contains(h)))
        .map(|n| n.id.clone())
        .collect();
    let first_level: BTreeSet<String> = top.union(&boundaries).cloned().collect();
    let all = with_dependents(g, &first_level);

    let into: Vec<&Edge> = flows(g).filter(|e| !all.contains(&e.source) && first_level.contains(&e.target)).collect();
    let out: Vec<&Edge> = flows(g).filter(|e| first_level.contains(&e.source) && !all.contains(&e.target)).collect();
    if let Some(e) = out.iter().find(|e| boundaries.contains(&e.source)) {
        return Err(refuse(format!(
            "the path of '{}' leads out to '{}': group that path too, or keep the action out",
            label(g, &e.source),
            label(g, &e.target)
        )));
    }
    let entries: BTreeSet<&str> = into.iter().map(|e| e.target.as_str()).collect();
    if entries.is_empty() {
        return Err(refuse("nothing leads into these steps: a sub-process needs a way in"));
    }
    if entries.len() > 1 {
        let names: Vec<String> = entries.iter().map(|id| format!("'{}'", label(g, id))).collect();
        return Err(refuse(format!(
            "the steps are entered at {} places ({}): a sub-process has one way in",
            names.len(),
            names.join(", ")
        )));
    }
    if out.len() != 1 {
        let why = if out.is_empty() {
            "nothing leads out of these steps".to_string()
        } else {
            format!("the steps are left by {} flows", out.len())
        };
        return Err(refuse(format!("{why}: a sub-process has one way out")));
    }
    let exit = out[0];
    if !exit.condition.trim().is_empty() {
        return Err(refuse(format!(
            "the way out ('{}' -> '{}') has a condition: it would be decided after the sub-process instead of at '{}'",
            label(g, &exit.source),
            label(g, &exit.target),
            label(g, &exit.source)
        )));
    }
    if flows(g).filter(|e| e.source == exit.source).count() > 1 {
        return Err(refuse(format!(
            "'{}' also leads elsewhere inside: the way out would no longer be one of its choices",
            label(g, &exit.source)
        )));
    }
    refuse_if_compensation(g, &all, std::slice::from_ref(&scope))?;
    refuse_if_occupied(ctx, &p, &all)?;

    // The new sub-process, framed around the steps with room for its start and end events.
    let mut next = g.clone();
    let sub_id = unused_id(&next, input.id.as_deref().filter(|s| !s.trim().is_empty()).unwrap_or("group"));
    let members: Vec<&Node> = g.nodes.iter().filter(|n| first_level.contains(&n.id)).collect();
    let (x0, y0, x1, y1) = bounds(&members);
    let entry = entries.iter().next().unwrap().to_string();
    let event = |id: String, kind: &str, x: f64, y: f64| -> Node {
        let mut n: Node = serde_json::from_value(json!({ "id": id, "kind": kind })).expect("a plain event");
        n.parent = Some(sub_id.clone());
        n.position = Some(Position { x, y: y - 18.0 });
        n
    };
    let start_id = unused_id(&next, &format!("{sub_id}_start"));
    let end_id = unused_id(&next, &format!("{sub_id}_end"));
    let start = event(start_id.clone(), "bpmn:startEvent", x0 - 76.0, center_y(g.node(&entry).unwrap()));
    let end = event(end_id.clone(), "bpmn:endEvent", x1 + 40.0, center_y(g.node(&exit.source).unwrap()));
    let mut sub: Node = serde_json::from_value(json!({ "id": sub_id, "kind": "bpmn:subProcess" })).expect("a sub-process");
    sub.name = input.name.clone().unwrap_or_default();
    sub.parent = scope.clone();
    sub.position = Some(Position { x: x0 - 100.0, y: y0 - 50.0 });
    sub.size = Some(Size { width: (x1 - x0) + 200.0, height: (y1 - y0) + 90.0 });
    let mut redirected = Vec::new();
    for n in next.nodes.iter_mut().filter(|n| first_level.contains(&n.id)) {
        n.parent = Some(sub_id.clone());
    }
    for e in next.edges.iter_mut() {
        if into.iter().any(|i| i.id == e.id) {
            redirected.push(json!({ "edge": e.id, "was": format!("{} -> {}", e.source, e.target), "now": format!("{} -> {}", e.source, sub_id) }));
            e.target = sub_id.clone();
            e.target_handle = None;
        } else if e.id == exit.id {
            redirected.push(json!({ "edge": e.id, "was": format!("{} -> {}", e.source, e.target), "now": format!("{} -> {}", sub_id, e.target) }));
            e.source = sub_id.clone();
            e.source_handle = None;
        }
    }
    let flow = |id: String, from: &str, to: &str| -> Edge {
        serde_json::from_value(json!({ "id": id, "kind": "bpmn:sequenceFlow", "source": from, "target": to })).expect("a flow")
    };
    let in_id = unused_id(&next, &format!("{sub_id}_in"));
    let out_id = unused_id(&next, &format!("{sub_id}_out"));
    next.edges.push(flow(in_id.clone(), &start_id, &entry));
    next.edges.push(flow(out_id.clone(), &exit.source, &end_id));
    // The frame goes before what it holds: frames are drawn behind their steps.
    let at = next.nodes.iter().position(|n| first_level.contains(&n.id)).unwrap_or(next.nodes.len());
    next.nodes.insert(at, sub);
    next.nodes.push(start);
    next.nodes.push(end);
    let preview = json!({
        "subprocess": sub_id, "scope": scope, "moved": top, "boundary_events": boundaries,
        "redirected": redirected, "added_nodes": [start_id, end_id], "added_edges": [in_id, out_id],
        "variables": "unchanged: a plain sub-process shares the variables of its scope",
    });
    finish(ctx, p, next, input.dry_run, preview)
}

fn node_ungroup(ctx: &Ctx, input: UngroupInput) -> Result<Value> {
    let p = db::load_process(ctx.tx, &input.process_id)?;
    check_version(&p, input.expected_version)?;
    let g = &p.graph;
    let sub = g.node(&input.node_id).ok_or_else(|| AppError::not_found("node", &input.node_id))?;
    let name = sub.label();
    if sub.kind != "bpmn:subProcess" {
        return Err(refuse(format!("'{name}' is not a sub-process")));
    }
    if let Some(why) = frame_meaning(sub) {
        return Err(refuse(format!("'{name}' cannot be ungrouped: {why}")));
    }
    if let Some(b) = g.nodes.iter().find(|n| n.attached_to.as_deref() == Some(sub.id.as_str())) {
        return Err(refuse(format!(
            "'{name}' cannot be ungrouped: '{}' sits on it and would lose what it interrupts",
            b.label()
        )));
    }
    let inside: Vec<&Node> = g.nodes.iter().filter(|n| n.parent.as_deref() == Some(sub.id.as_str())).collect();
    if let Some(n) = inside.iter().find(|n| n.is_event_sub()) {
        return Err(refuse(format!("'{}' inside would be started by another scope", n.label())));
    }
    if let Some(n) = inside.iter().find(|n| n.kind == "bpmn:dataObject" && !n.data_str("variable").is_empty()) {
        return Err(refuse(format!("'{}' holds a variable of '{name}': it would be seen by the whole scope", n.label())));
    }
    let starts: Vec<&&Node> = inside.iter().filter(|n| n.role() == Role::Start).collect();
    let ends: Vec<&&Node> = inside.iter().filter(|n| n.role() == Role::End).collect();
    if starts.len() != 1 || ends.len() != 1 {
        return Err(refuse(format!(
            "'{name}' has {} start and {} end events: only one of each says where its steps begin and end",
            starts.len(),
            ends.len()
        )));
    }
    let (start, end) = (starts[0], ends[0]);
    if !start.data_str("event_type").is_empty() || !end.data_str("event_type").is_empty() {
        return Err(refuse(format!(
            "the start or end event of '{name}' does something (a trigger or a result): it would be lost"
        )));
    }
    let leaving: Vec<&Edge> = flows(g).filter(|e| e.source == start.id).collect();
    let arriving: Vec<&Edge> = flows(g).filter(|e| e.target == end.id).collect();
    if leaving.len() != 1 || arriving.len() != 1 {
        return Err(refuse(format!("the steps of '{name}' begin or end in more than one place: say which by hand")));
    }
    let (first, last) = (leaving[0].target.clone(), arriving[0].source.clone());
    let outgoing: Vec<&Edge> = flows(g).filter(|e| e.source == sub.id).collect();
    if outgoing.len() > 1 {
        return Err(refuse(format!(
            "'{name}' is left by {} flows: they would all leave from '{}'",
            outgoing.len(),
            label(g, &last)
        )));
    }
    let moved: BTreeSet<String> = with_dependents(g, &BTreeSet::from([sub.id.clone()]));
    refuse_if_compensation(g, &moved, &[sub.parent.clone(), Some(sub.id.clone())])?;
    refuse_if_occupied(ctx, &p, &moved)?;

    let scope = sub.parent.clone();
    let gone: BTreeSet<String> = [sub.id.clone(), start.id.clone(), end.id.clone()].into();
    let mut next = g.clone();
    let mut redirected = Vec::new();
    next.edges.retain(|e| !(e.source == start.id || e.target == end.id));
    for e in next.edges.iter_mut() {
        if e.target == sub.id && e.is_flow() {
            redirected.push(json!({ "edge": e.id, "was": format!("{} -> {}", e.source, e.target), "now": format!("{} -> {}", e.source, first) }));
            e.target = first.clone();
            e.target_handle = None;
        } else if e.source == sub.id && e.is_flow() {
            redirected.push(json!({ "edge": e.id, "was": format!("{} -> {}", e.source, e.target), "now": format!("{} -> {}", last, e.target) }));
            e.source = last.clone();
            e.source_handle = None;
        }
    }
    if let Some(e) = next.edges.iter().find(|e| gone.contains(&e.source) || gone.contains(&e.target)) {
        return Err(refuse(format!("'{}' -> '{}' would lose an end: remove it first", label(g, &e.source), label(g, &e.target))));
    }
    let released: Vec<String> = inside.iter().filter(|n| !gone.contains(&n.id)).map(|n| n.id.clone()).collect();
    for n in next.nodes.iter_mut().filter(|n| n.parent.as_deref() == Some(sub.id.as_str())) {
        n.parent = scope.clone();
    }
    next.nodes.retain(|n| !gone.contains(&n.id));
    let preview = json!({
        "removed_nodes": gone, "scope": scope, "moved": released, "redirected": redirected,
        "removed_edges": [leaving[0].id, arriving[0].id],
    });
    finish(ctx, p, next, input.dry_run, preview)
}

/// What a sub-process's frame means beyond grouping its steps: taking its steps out of it would
/// lose that. `None` for a plain frame.
fn frame_meaning(sub: &Node) -> Option<&'static str> {
    let means = [
        (sub.is_event_sub(), "it is an event sub-process"),
        (sub.is_transaction(), "it is a transaction: what it completed is undone when it is cancelled"),
        (sub.is_ad_hoc(), "it is ad-hoc: its steps start in any order"),
        (sub.multi_instance().is_some() || sub.data.contains_key("multi_instance"), "it runs once per element of a collection"),
        (sub.loop_spec().is_some() || sub.data.contains_key("loop"), "it runs in a loop"),
        (sub.keeps_variables(), "it keeps its own variables"),
        (
            !sub.input_mapping().is_empty()
                || !sub.output_mapping().is_empty()
                || ["input", "output", "input_all", "output_all"].iter().any(|k| sub.data.contains_key(*k)),
            "it maps variables in or out",
        ),
        (sub.for_compensation(), "it undoes another action (compensation)"),
        (sub.data.contains_key("mandatory"), "it is a mandatory action: its results would have nothing to belong to"),
        (sub.data.contains_key("progress"), "it carries a progress check for its loop"),
        (sub.data.contains_key("requires"), "what it requires would no longer be checked"),
    ];
    means.into_iter().find(|(yes, _)| *yes).map(|(_, why)| why)
}

/// The checks of grouping, ungrouping and moving, for any change of the diagram that moves steps
/// from one scope to another: an undo or a redo in the editor, a step dragged into a frame, a
/// whole diagram sent by the API or an agent. Nothing is checked when no step changes scope.
pub(crate) fn check_scope_changes(ctx: &Ctx, before: &Process, after: &Graph) -> Result<()> {
    let g = &before.graph;
    // Steps found in both diagrams whose scope is not the same (boundary events go with their action).
    let moved: Vec<(&Node, &Node)> = g
        .nodes
        .iter()
        .filter_map(|old| after.node(&old.id).map(|new| (old, new)))
        .filter(|(old, new)| old.parent != new.parent && old.role() != Role::Boundary)
        .collect();
    // Frames taken away or turned into something else, whose steps stay.
    let unframed: Vec<&Node> = g
        .nodes
        .iter()
        .filter(|f| f.kind == "bpmn:subProcess" && after.node(&f.id).is_none_or(|n| n.kind != "bpmn:subProcess"))
        .filter(|f| moved.iter().any(|(old, _)| old.parent.as_deref() == Some(f.id.as_str())))
        .collect();
    if moved.is_empty() {
        return Ok(());
    }
    for f in &unframed {
        if let Some(why) = frame_meaning(f) {
            return Err(refuse(format!("'{}' cannot lose its steps: {why}", f.label())));
        }
    }
    for (old, new) in &moved {
        if old.is_event_sub() {
            return Err(refuse(format!("'{}' is started by its scope: moving it would change which", old.label())));
        }
        if old.kind == "bpmn:dataObject" && !old.data_str("variable").is_empty() {
            return Err(refuse(format!("'{}' holds a variable of its scope: moving it would change who sees it", old.label())));
        }
        let moving = with_dependents(g, &BTreeSet::from([old.id.clone()]));
        let scopes = [old.parent.clone(), new.parent.clone()];
        refuse_if_compensation(g, &moving, &scopes)?;
        refuse_if_compensation(after, &moving, &scopes)?;
        refuse_if_occupied(ctx, before, &moving)?;
    }
    Ok(())
}

fn node_move(ctx: &Ctx, input: MoveInput) -> Result<Value> {
    let p = db::load_process(ctx.tx, &input.process_id)?;
    check_version(&p, input.expected_version)?;
    let g = &p.graph;
    let n = g.node(&input.node_id).ok_or_else(|| AppError::not_found("node", &input.node_id))?;
    if n.role() == Role::Boundary {
        return Err(refuse(format!(
            "'{}' sits on '{}': move that action",
            n.label(),
            label(g, n.attached_to.as_deref().unwrap_or(""))
        )));
    }
    let target = input.parent.clone().filter(|s| !s.is_empty());
    let moving = with_dependents(g, &BTreeSet::from([n.id.clone()]));
    let frame = match &target {
        Some(t) => {
            let f = g.node(t).ok_or_else(|| AppError::not_found("node", t))?;
            if f.kind != "bpmn:subProcess" {
                return Err(refuse(format!("'{}' is not a sub-process", f.label())));
            }
            if moving.contains(t) {
                return Err(refuse(format!("'{}' cannot go inside itself", n.label())));
            }
            Some(f)
        }
        None => None,
    };
    if n.parent == target {
        return Err(refuse(format!("'{}' is there already", n.label())));
    }
    refuse_if_compensation(g, &moving, &[n.parent.clone(), target.clone()])?;
    refuse_if_occupied(ctx, &p, &moving)?;
    // Positions are absolute: what lands outside its new frame is put inside it, all of it together.
    let mut delta = (0.0, 0.0);
    if let Some(f) = frame {
        let fp = f.position.unwrap_or(Position { x: 0.0, y: 0.0 });
        let fs = f.size();
        let np = n.position.unwrap_or(Position { x: 0.0, y: 0.0 });
        let ns = n.size();
        let (cx, cy) = (np.x + ns.width / 2.0, np.y + ns.height / 2.0);
        if cx < fp.x || cx > fp.x + fs.width || cy < fp.y || cy > fp.y + fs.height {
            delta = (fp.x + 40.0 - np.x, fp.y + 50.0 - np.y);
        }
    }
    let mut next = g.clone();
    for m in next.nodes.iter_mut().filter(|m| moving.contains(&m.id)) {
        if m.id == n.id {
            m.parent = target.clone();
        }
        if delta != (0.0, 0.0) {
            let at = m.position.unwrap_or(Position { x: 0.0, y: 0.0 });
            m.position = Some(Position { x: at.x + delta.0, y: at.y + delta.1 });
        }
    }
    let connected: Vec<String> = flows(g)
        .filter(|e| moving.contains(&e.source) != moving.contains(&e.target))
        .map(|e| format!("'{}' -> '{}'", label(g, &e.source), label(g, &e.target)))
        .collect();
    let preview = json!({
        "node": n.id, "from": n.parent, "to": target, "with": moving.iter().filter(|m| **m != n.id).collect::<Vec<_>>(),
        "shifted": delta != (0.0, 0.0), "flows": connected,
    });
    finish(ctx, p, next, input.dry_run, preview)
}
