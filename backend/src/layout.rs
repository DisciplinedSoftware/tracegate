//! Automatic placement, so a process written as code (or built through the
//! API/MCP without coordinates) still renders as a readable diagram.

use std::cell::{OnceCell, RefCell};
use std::collections::{BTreeMap, HashMap};
use std::rc::Rc;

use serde::Serialize;
use serde_json::Value;

use crate::model::{Edge, Graph, Node, Position, Role, Size};

const COL: f64 = 230.0;
const ROW: f64 = 150.0;
const LEFT: f64 = 140.0;
const TOP: f64 = 140.0;

const GAP_X: f64 = 100.0;
const GAP_Y: f64 = 80.0;
/// Room between the border of a sub-process and its inner steps; more at the top, for its name.
const PAD: f64 = 40.0;
const PAD_TOP: f64 = 56.0;

/// The action a boundary event sits on, for everything else the node itself.
fn anchor_of<'a>(g: &'a Graph, id: &'a str) -> &'a str {
    g.node(id).filter(|n| n.role() == Role::Boundary).and_then(|n| n.attached_to.as_deref()).unwrap_or(id)
}

/// Longest-path layering of the flow nodes of one scope (the top level, or the inside of one
/// sub-process), ignoring back edges (rework loops). Columns and rows are as wide and as high as
/// their largest node, so an expanded sub-process takes the room it needs.
fn layer_scope(g: &Graph, scope: Option<&str>, sizes: &HashMap<String, Size>) -> HashMap<String, Position> {
    let flow: Vec<&str> = g
        .flow_nodes()
        .iter()
        .filter(|n| n.parent.as_deref() == scope && n.role() != Role::Boundary)
        .map(|n| n.id.as_str())
        .collect();
    let back = g.back_edges();
    // A flow leaving a boundary event is laid out as if it left the action the event sits on.
    // Each with a rank for ordering the branches of a split: the flows of a node in the order they
    // were drawn, and what leaves by a boundary event after what leaves the action itself.
    let ranked: Vec<(&str, &str, (bool, usize))> = g
        .edges
        .iter()
        .enumerate()
        .filter(|(_, e)| e.is_flow() && !back.contains(&e.id))
        .map(|(i, e)| (anchor_of(g, &e.source), e.target.as_str(), (anchor_of(g, &e.source) != e.source, i)))
        .filter(|(s, t, _)| s != t && flow.contains(s) && flow.contains(t))
        .collect();
    let forward: Vec<(&str, &str)> = ranked.iter().map(|(s, t, _)| (*s, *t)).collect();
    let size_of = |id: &str| {
        sizes.get(id).copied().unwrap_or_else(|| g.node(id).map(|n| n.size()).unwrap_or(Size { width: 130.0, height: 70.0 }))
    };

    // Longest path from a source, over the forward edges only (they form a DAG).
    let mut indegree: HashMap<&str, usize> = flow.iter().map(|id| (*id, 0)).collect();
    for (_, t) in &forward {
        *indegree.get_mut(t).unwrap() += 1;
    }
    let mut layer: HashMap<&str, usize> = flow.iter().map(|id| (*id, 0)).collect();
    let mut ready: Vec<&str> = flow.iter().copied().filter(|id| indegree[id] == 0).collect();
    while let Some(id) = ready.pop() {
        for (s, t) in &forward {
            if *s == id {
                let l = layer[id] + 1;
                let e = layer.get_mut(t).unwrap();
                *e = (*e).max(l);
                let d = indegree.get_mut(t).unwrap();
                *d -= 1;
                if *d == 0 {
                    ready.push(t);
                }
            }
        }
    }

    let max_layer = layer.values().copied().max().unwrap_or(0);
    let mut columns: Vec<Vec<&str>> = vec![Vec::new(); max_layer + 1];
    for id in &flow {
        columns[layer[id]].push(id);
    }
    // The parts of the process that no flow connects, each named after its first node: they are
    // laid out one under the other, so that the flows of one do not run through another.
    let mut part: HashMap<&str, usize> = flow.iter().enumerate().map(|(i, id)| (*id, i)).collect();
    let linked: Vec<(&str, &str)> = g
        .edges
        .iter()
        .filter(|e| e.is_flow())
        .map(|e| (anchor_of(g, &e.source), anchor_of(g, &e.target)))
        .filter(|(s, t)| flow.contains(s) && flow.contains(t))
        .collect();
    loop {
        let mut changed = false;
        for (s, t) in &linked {
            let least = part[s].min(part[t]);
            changed |= part[s] != least || part[t] != least;
            part.insert(s, least);
            part.insert(t, least);
        }
        if !changed {
            break;
        }
    }
    // A node that no flow leads to or from (the action that undoes another, say) has no flows
    // to keep apart: it stays among the first part, where it finds a place beside the others.
    let alone: Vec<&str> = flow.iter().copied().filter(|id| part.values().filter(|p| **p == part[id]).count() == 1).collect();
    for id in alone {
        part.insert(id, 0);
    }
    let mut parts: Vec<usize> = part.values().copied().collect();
    parts.sort();
    parts.dedup();
    let mut row: HashMap<&str, usize> = HashMap::new();
    let within: Vec<(usize, &Vec<&str>)> =
        parts.iter().flat_map(|this| columns.iter().map(move |column| (*this, column))).collect();
    let (mut first_row, mut last_part) = (0, usize::MAX);
    for (this, column) in within {
        // A part starts under the last row of the parts before it.
        if this != last_part {
            (first_row, last_part) = (row.values().copied().max().map_or(0, |r| r + 1), this);
        }
        // Order by the row of the predecessors, then by the order of the flows that lead here.
        let mut keyed: Vec<(f64, (bool, usize), usize, &str)> = column
            .iter()
            .filter(|id| part[*id] == this)
            .enumerate()
            .map(|(i, id)| {
                let preds: Vec<f64> =
                    forward.iter().filter(|(_, t)| t == id).filter_map(|(s, _)| row.get(s).map(|r| *r as f64)).collect();
                let key = if preds.is_empty() { f64::MAX } else { preds.iter().sum::<f64>() / preds.len() as f64 };
                let rank = ranked.iter().filter(|(_, t, _)| t == id).map(|(_, _, r)| *r).min().unwrap_or((false, usize::MAX));
                (key, rank, i, *id)
            })
            .collect();
        keyed.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap().then(a.1.cmp(&b.1)).then(a.2.cmp(&b.2)));
        // A node stays on the row of what leads to it (the upper one after a join), so a side path
        // keeps to its own row and the main path stays on one straight line.
        let mut next = first_row;
        for (key, _, _, id) in keyed.iter() {
            let wanted = if *key == f64::MAX { next } else { key.floor() as usize };
            let at = wanted.max(next);
            row.insert(id, at);
            next = at + 1;
        }
    }

    let rows = row.values().copied().max().map(|r| r + 1).unwrap_or(0);
    let mut widths = vec![130.0_f64; max_layer + 1];
    let mut heights = vec![70.0_f64; rows];
    for id in &flow {
        let s = size_of(id);
        widths[layer[id]] = widths[layer[id]].max(s.width);
        heights[row[id]] = heights[row[id]].max(s.height);
    }
    let lefts: Vec<f64> = widths
        .iter()
        .scan(LEFT - 65.0, |x, w| {
            let at = *x;
            *x += w + GAP_X;
            Some(at)
        })
        .collect();
    let tops: Vec<f64> = heights
        .iter()
        .scan(TOP - 35.0, |y, h| {
            let at = *y;
            *y += h + GAP_Y;
            Some(at)
        })
        .collect();
    let mut pos = HashMap::new();
    for id in &flow {
        let s = size_of(id);
        let (l, r) = (layer[id], row[id]);
        let cx = lefts[l] + widths[l] / 2.0;
        let cy = tops[r] + heights[r] / 2.0;
        pos.insert(id.to_string(), Position { x: cx - s.width / 2.0, y: cy - s.height / 2.0 });
    }
    pos
}

fn extent(pos: &HashMap<String, Position>, size_of: &dyn Fn(&str) -> Size) -> Option<(f64, f64, f64, f64)> {
    let mut b: Option<(f64, f64, f64, f64)> = None;
    for (id, p) in pos {
        let s = size_of(id);
        let (x0, y0, x1, y1) = b.unwrap_or((f64::MAX, f64::MAX, f64::MIN, f64::MIN));
        b = Some((x0.min(p.x), y0.min(p.y), x1.max(p.x + s.width), y1.max(p.y + s.height)));
    }
    b
}

/// Sub-processes with inner steps, innermost first.
fn scopes(g: &Graph) -> Vec<String> {
    let mut scopes: Vec<(usize, String)> = g
        .nodes
        .iter()
        .filter(|n| n.kind == "bpmn:subProcess" && !g.children(&n.id).is_empty())
        .map(|n| (g.depth(n).unwrap_or(0), n.id.clone()))
        .collect();
    scopes.sort_by_key(|s| std::cmp::Reverse(s.0));
    scopes.into_iter().map(|(_, id)| id).collect()
}

/// Where a boundary event sits: on the bottom border of its action, from the right.
fn on_border(host: Position, host_size: Size, nth: usize) -> Position {
    Position { x: host.x + host_size.width - 50.0 - SEAT * nth as f64, y: host.y + host_size.height - 18.0 }
}

/// How far apart boundary events sit on a border at the least.
const SEAT: f64 = 44.0;

/// An action with more boundary events than its border holds is as wide as they need: an event
/// that found no seat would hang in the air beside it.
fn with_seats(g: &Graph, id: &str, size: Size) -> Size {
    let events = g.nodes.iter().filter(|b| b.role() == Role::Boundary && b.attached_to.as_deref() == Some(id)).count();
    let needed = 64.0 + SEAT * events.saturating_sub(1) as f64;
    // The leftmost may hang over the corner a little, as the third does on an action of the usual width.
    if events > 0 && needed > size.width + 22.0 { Size { width: needed, ..size } } else { size }
}

/// Where the boundary events of one action sit on its bottom border, from the right, as
/// distances from its left edge. Each has a flow leaving downwards and its name beside that
/// flow: on an action wide enough they sit as far apart as the names need, so that every name
/// has room before the next flow.
fn seats(host_width: f64, events: &[&Node]) -> Vec<f64> {
    // What the name of each event but the rightmost wants between its flow and the next one.
    let wanted: Vec<f64> =
        events.iter().skip(1).map(|b| name_size(b, None).map(|(width, _)| width + 14.0).unwrap_or(SEAT).max(SEAT)).collect();
    let (least, more): (f64, f64) = (SEAT * wanted.len() as f64, wanted.iter().map(|w| w - SEAT).sum());
    // The leftmost stays on the border: what the action cannot give, every name gives up in part.
    let share = if more > 0.0 { ((host_width - 64.0 - least) / more).clamp(0.0, 1.0) } else { 0.0 };
    let mut at = host_width - 50.0;
    let mut out = vec![at];
    for w in wanted {
        at -= (SEAT + (w - SEAT) * share).round();
        out.push(at);
    }
    out
}

/// Positions for every flow node and artifact, and sizes for the sub-processes that hold inner steps.
fn layered(g: &Graph) -> (HashMap<String, Position>, HashMap<String, Size>) {
    // Inner steps first: a sub-process is as large as what it holds.
    let mut sizes: HashMap<String, Size> = HashMap::new();
    let mut inner: HashMap<String, HashMap<String, Position>> = HashMap::new();
    let holders = scopes(g);
    for n in g.nodes.iter().filter(|n| n.role() != Role::Boundary && !holders.contains(&n.id)) {
        let wide = with_seats(g, &n.id, n.size());
        if wide != n.size() {
            sizes.insert(n.id.clone(), wide);
        }
    }
    for scope in holders {
        let mut local = layer_scope(g, Some(&scope), &sizes);
        let size_of = |id: &str| {
            sizes.get(id).copied().unwrap_or_else(|| g.node(id).map(|n| n.size()).unwrap_or(Size { width: 130.0, height: 70.0 }))
        };
        // The artifacts drawn inside it (a data object, a note) sit under its inner steps, each
        // under the step it is attached to when there is one: inside the frame, not under the diagram.
        if let Some((left, _, _, bottom)) = extent(&local, &size_of) {
            let mut used: HashMap<i64, usize> = HashMap::new();
            let mut free_x = left;
            for n in g.nodes.iter().filter(|n| n.role() == Role::Passive && n.parent.as_deref() == Some(scope.as_str())) {
                let attached = g.edges.iter().find_map(|e| {
                    let other = if e.source == n.id {
                        &e.target
                    } else if e.target == n.id {
                        &e.source
                    } else {
                        return None;
                    };
                    local.get(other).copied()
                });
                let x = match attached {
                    Some(a) => a.x,
                    None => {
                        free_x += n.size().width + 30.0;
                        free_x - n.size().width - 30.0
                    }
                };
                let slot = used.entry(x as i64).or_insert(0);
                local.insert(n.id.clone(), Position { x, y: bottom + 40.0 + *slot as f64 * (n.size().height + 40.0) });
                *slot += 1;
            }
        }
        let Some((x0, y0, x1, y1)) = extent(&local, &size_of) else { continue };
        for p in local.values_mut() {
            *p = Position { x: p.x - x0 + PAD, y: p.y - y0 + PAD_TOP };
        }
        sizes.insert(scope.clone(), with_seats(g, &scope, Size { width: x1 - x0 + 2.0 * PAD, height: y1 - y0 + PAD_TOP + PAD }));
        inner.insert(scope, local);
    }
    let mut pos = layer_scope(g, None, &sizes);
    let tallest_bottom = pos
        .iter()
        .map(|(id, p)| {
            p.y + sizes
                .get(id)
                .copied()
                .unwrap_or_else(|| g.node(id).map(|n| n.size()).unwrap_or(Size { width: 0.0, height: 0.0 }))
                .height
        })
        .fold(TOP, f64::max);
    // Outermost first, so that a sub-process knows where it is before its inner steps are placed.
    let mut outer_first = scopes(g);
    outer_first.reverse();
    for scope in outer_first {
        let (Some(origin), Some(local)) = (pos.get(&scope).copied(), inner.get(&scope)) else { continue };
        for (id, p) in local {
            pos.insert(id.clone(), Position { x: origin.x + p.x, y: origin.y + p.y });
        }
    }
    for host in g.nodes.iter().filter(|n| n.role() != Role::Boundary) {
        let mut events: Vec<&Node> =
            g.nodes.iter().filter(|b| b.role() == Role::Boundary && b.attached_to.as_deref() == Some(host.id.as_str())).collect();
        let Some(at) = pos.get(&host.id).copied().filter(|_| !events.is_empty()) else { continue };
        let size = sizes.get(&host.id).copied().unwrap_or(host.size());
        // Their flows leave downwards and turn to where they lead. The one that leads the least
        // far to the right sits rightmost, and so on: so each turns before the next one's line
        // and none crosses another. Those that lead elsewhere, or nowhere, sit to their left.
        let leads_to = |b: &Node| {
            let targets =
                g.edges.iter().filter(|e| e.is_flow() && e.source == b.id).filter_map(|e| pos.get(anchor_of(g, &e.target)));
            targets.map(|t| t.x).filter(|x| *x >= at.x + size.width).fold(f64::MAX, f64::min)
        };
        events.sort_by(|a, b| leads_to(a).partial_cmp(&leads_to(b)).unwrap());
        for (b, x) in events.iter().zip(seats(size.width, &events)) {
            pos.insert(b.id.clone(), Position { x: at.x + x, y: at.y + size.height - 18.0 });
        }
    }

    // Artifacts sit below the flow, under the node they are attached to when there is one.
    let bottom = tallest_bottom + 40.0;
    let mut used: HashMap<i64, usize> = HashMap::new();
    let mut free_x = LEFT;
    for n in g.nodes.iter().filter(|n| n.role() == Role::Passive) {
        if pos.contains_key(&n.id) {
            continue; // placed inside its sub-process
        }
        let s = n.size();
        let anchor = g.edges.iter().find_map(|e| {
            let other = if e.source == n.id {
                &e.target
            } else if e.target == n.id {
                &e.source
            } else {
                return None;
            };
            pos.get(other).copied().filter(|_| g.node(other).is_some_and(|o| o.role().is_flow()))
        });
        let x = match anchor {
            Some(a) => a.x,
            None => {
                free_x += COL;
                free_x - COL
            }
        };
        let slot = used.entry(x as i64).or_insert(0);
        // Low enough to stay clear of the rework loops that run under the flow.
        let y = bottom + 110.0 + *slot as f64 * 110.0;
        *slot += 1;
        pos.insert(n.id.clone(), Position { x, y: y - s.height / 2.0 });
    }
    (pos, sizes)
}

/// Gives a sub-process whose inner steps are placed a frame around them, when it has none.
fn frame_scopes(g: &mut Graph) {
    for scope in scopes(g) {
        let Some(node) = g.node(&scope) else { continue };
        if node.size.is_some() && node.position.is_some() {
            continue;
        }
        let placed: HashMap<String, Position> = g
            .nodes
            .iter()
            .filter(|n| n.parent.as_deref() == Some(scope.as_str()))
            .filter_map(|n| n.position.map(|p| (n.id.clone(), p)))
            .collect();
        let size_of = |id: &str| g.node(id).map(|n| n.size()).unwrap_or(Size { width: 130.0, height: 70.0 });
        let Some((x0, y0, x1, y1)) = extent(&placed, &size_of) else { continue };
        let (position, size) =
            (Position { x: x0 - PAD, y: y0 - PAD_TOP }, Size { width: x1 - x0 + 2.0 * PAD, height: y1 - y0 + PAD_TOP + PAD });
        let node = g.nodes.iter_mut().find(|n| n.id == scope).unwrap();
        node.position.get_or_insert(position);
        node.size.get_or_insert(size);
    }
}

fn overlaps(g: &Graph, skip: &str, p: Position, w: f64, h: f64) -> bool {
    g.nodes.iter().any(|n| {
        if n.id == skip || n.role() == Role::Container {
            return false;
        }
        let Some(q) = n.position else { return false };
        let s = n.size();
        p.x < q.x + s.width + 20.0 && q.x < p.x + w + 20.0 && p.y < q.y + s.height + 20.0 && q.y < p.y + h + 20.0
    })
}

/// Gives a position to every node that has none.
pub fn place_missing(g: &mut Graph) {
    if g.nodes.iter().all(|n| n.position.is_some()) {
        return;
    }
    let none_placed = g.nodes.iter().filter(|n| n.role() != Role::Container).all(|n| n.position.is_none());
    if none_placed {
        let (pos, sizes) = layered(g);
        let mut lane_y = pos.values().map(|p| p.y).fold(0.0, f64::max) + 260.0;
        let holders = scopes(g);
        for n in g.nodes.iter_mut() {
            match sizes.get(&n.id) {
                // A sub-process keeps the size it was given; an action is only ever made wider, for its boundary events.
                Some(size) if holders.contains(&n.id) => drop(n.size.get_or_insert(*size)),
                Some(size) => n.size = Some(*size),
                None => {}
            }
        }
        for n in g.nodes.iter_mut().filter(|n| n.position.is_none()) {
            n.position = Some(match pos.get(&n.id) {
                Some(p) => *p,
                None => {
                    lane_y += 220.0;
                    Position { x: 40.0, y: lane_y - 220.0 }
                }
            });
        }
        return;
    }
    // Some nodes are already placed by hand: keep them and slot the new ones next to a neighbour.
    frame_scopes(g);
    let missing: Vec<String> = g.nodes.iter().filter(|n| n.position.is_none()).map(|n| n.id.clone()).collect();
    for id in missing {
        let me = g.node(&id).unwrap().size();
        // A boundary event belongs on the border of its action.
        let host =
            g.node(&id).filter(|n| n.role() == Role::Boundary).and_then(|n| n.attached_to.as_deref()).and_then(|h| g.node(h));
        if let Some((at, size)) = host.and_then(|h| h.position.map(|p| (p, h.size()))) {
            let host_id = host.map(|h| h.id.clone()).unwrap_or_default();
            let taken =
                g.nodes.iter().filter(|n| n.attached_to.as_deref() == Some(host_id.as_str()) && n.position.is_some()).count();
            g.nodes.iter_mut().find(|n| n.id == id).unwrap().position = Some(on_border(at, size, taken));
            continue;
        }
        let pred = g
            .edges
            .iter()
            .find(|e| e.target == id && e.source != id)
            .and_then(|e| g.node(&e.source))
            .filter(|n| n.position.is_some());
        let succ = g
            .edges
            .iter()
            .find(|e| e.source == id && e.target != id)
            .and_then(|e| g.node(&e.target))
            .filter(|n| n.position.is_some());
        let mut p = if let Some(n) = pred {
            let (q, s) = (n.position.unwrap(), n.size());
            Position { x: q.x + s.width + COL - 130.0, y: q.y + (s.height - me.height) / 2.0 }
        } else if let Some(n) = succ {
            let (q, s) = (n.position.unwrap(), n.size());
            Position { x: q.x - (COL - 130.0) - me.width, y: q.y + (s.height - me.height) / 2.0 }
        } else {
            let placed = g.nodes.iter().filter_map(|n| n.position.map(|q| (q, n.size())));
            let (mut min_x, mut max_y) = (f64::MAX, f64::MIN);
            for (q, s) in placed {
                min_x = min_x.min(q.x);
                max_y = max_y.max(q.y + s.height);
            }
            Position { x: min_x, y: max_y + 60.0 }
        };
        let mut guard = 0;
        while overlaps(g, &id, p, me.width, me.height) && guard < 200 {
            p.y += ROW - 40.0;
            guard += 1;
        }
        g.nodes.iter_mut().find(|n| n.id == id).unwrap().position = Some(p);
    }
}

/// The point in the middle of one side of a node.
fn side_point(p: Position, s: Size, side: &str) -> (f64, f64) {
    match side {
        "left" => (p.x, p.y + s.height / 2.0),
        "top" => (p.x + s.width / 2.0, p.y),
        "bottom" => (p.x + s.width / 2.0, p.y + s.height),
        _ => (p.x + s.width, p.y + s.height / 2.0),
    }
}

/// The key under which an edge keeps how far out its line runs (`data.detour`), when the layout
/// had to send it around something. Only lines that leave and arrive on the same side use it.
pub const DETOUR: &str = "detour";

/// How far beyond its two ends a line that leaves and arrives on the same side runs when nothing
/// says otherwise: longer lines run further out.
fn usual_detour(a: (f64, f64), b: (f64, f64)) -> f64 {
    26.0 + (((b.0 - a.0).abs() + (b.1 - a.1).abs()) * 0.05).min(120.0)
}

/// The right-angled line of the usual shape between two node sides, as its corner points.
/// `detour`: for a line that leaves and arrives on the same side, how far beyond both ends it runs.
pub fn route(
    source: (Position, Size),
    target: (Position, Size),
    source_side: &str,
    target_side: &str,
    detour: Option<f64>,
) -> Vec<(f64, f64)> {
    let (a, b) = (side_point(source.0, source.1, source_side), side_point(target.0, target.1, target_side));
    let out = detour.filter(|d| *d > 0.0).unwrap_or_else(|| usual_detour(a, b));
    let vertical = |side: &str| matches!(side, "top" | "bottom");
    let mut pts = vec![a];
    match (vertical(source_side), vertical(target_side)) {
        (false, false) if source_side == target_side => {
            let x = if source_side == "right" { a.0.max(b.0) + out } else { a.0.min(b.0) - out };
            pts.extend([(x, a.1), (x, b.1)]);
        }
        (false, false) if (a.1 - b.1).abs() > 1.0 => {
            let mx = (a.0 + b.0) / 2.0;
            pts.extend([(mx, a.1), (mx, b.1)]);
        }
        (true, true) if source_side == target_side => {
            let y = if source_side == "bottom" { a.1.max(b.1) + out } else { a.1.min(b.1) - out };
            pts.extend([(a.0, y), (b.0, y)]);
        }
        (true, true) if (a.0 - b.0).abs() > 1.0 => {
            let my = (a.1 + b.1) / 2.0;
            pts.extend([(a.0, my), (b.0, my)]);
        }
        (true, false) => pts.push((a.0, b.1)),
        (false, true) => pts.push((b.0, a.1)),
        _ => {}
    }
    pts.push(b);
    pts
}

/// A box: left, top, right, bottom.
pub type Rect = (f64, f64, f64, f64);

fn rect(p: Position, s: Size) -> Rect {
    (p.x, p.y, p.x + s.width, p.y + s.height)
}

fn overlap(a: Rect, b: Rect) -> bool {
    a.0 < b.2 && b.0 < a.2 && a.1 < b.3 && b.1 < a.3
}

/// Whether a right-angled line passes through the inside of a box (running along its border does not count).
fn through(line: &[(f64, f64)], r: Rect) -> bool {
    line.windows(2).any(|w| {
        let (ax, bx) = (w[0].0.min(w[1].0), w[0].0.max(w[1].0));
        let (ay, by) = (w[0].1.min(w[1].1), w[0].1.max(w[1].1));
        ax < r.2 && bx > r.0 && ay < r.3 && by > r.1
    })
}

/// Whether a right-angled line passes through the inside of a node (touching its border does not count).
fn passes_through(line: &[(f64, f64)], p: Position, s: Size) -> bool {
    through(line, grow(rect(p, s), -INSET))
}

type Block = (Position, Size);

const INSET: f64 = 3.0;

fn grow(r: Rect, by: f64) -> Rect {
    (r.0 - by, r.1 - by, r.2 + by, r.3 + by)
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum WallKind {
    /// A node the flow has nothing to do with.
    Node,
    /// The action a boundary event at one end of the flow sits on: the line starts on its border.
    Host,
    /// A name or a title. Its box is a generous guess, so a line may cut its corner.
    Text,
}

/// How much room a line leaves around what it is led past: all of it, just enough not to touch
/// (where there is no way with all of it), or none to speak of (through a gap between two nodes).
#[derive(Clone, Copy, Debug, PartialEq)]
enum Room {
    All,
    Little,
    None,
}

/// Something a flow keeps out of, and the room it leaves around it.
#[derive(Clone, Copy, Debug)]
struct Wall {
    rect: Rect,
    kind: WallKind,
}

impl Wall {
    fn text(rect: Rect) -> Wall {
        Wall { rect, kind: WallKind::Text }
    }
    /// Whether a line comes closer than it should: through the thing, or through the band
    /// around a node where its badges hang.
    fn hit(&self, line: &[(f64, f64)]) -> bool {
        through(line, grow(self.rect, if self.kind == WallKind::Node { BAND - 0.5 } else { -INSET }))
    }
    /// The room a line led around it leaves, and how far beside it such a line passes.
    fn room(&self, room: Room) -> (f64, f64) {
        match (self.kind, room) {
            (WallKind::Node, Room::All) => (BAND, 20.0),
            (WallKind::Node, Room::Little) => (4.0, 8.0),
            (WallKind::Node, Room::None) => (1.5, 3.0),
            (WallKind::Host, Room::None) => (0.0, 3.0),
            (WallKind::Host, _) => (0.0, 8.0),
            (WallKind::Text, Room::All) => (6.0, 10.0),
            (WallKind::Text, Room::Little) => (0.0, 4.0),
            (WallKind::Text, Room::None) => (0.0, 2.0),
        }
    }
}

fn ancestors(g: &Graph, id: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut at = g.node(id).and_then(|n| n.parent.clone());
    while let Some(p) = at {
        at = g.node(&p).and_then(|n| n.parent.clone());
        out.push(p);
        if out.len() > g.nodes.len() {
            break;
        }
    }
    out
}

/// The nodes a flow between `source` and `target` should keep out of: every placed node (lanes
/// and pools apart) except the two ends, what they sit inside, what sits inside them, and the
/// boundary events on them.
fn obstacles<'g>(g: &'g Graph, source: &str, target: &str) -> Vec<&'g Node> {
    let around: Vec<String> = [source, target].iter().flat_map(|id| ancestors(g, id)).collect();
    g.nodes
        .iter()
        .filter(|n| n.role() != Role::Container && n.position.is_some())
        .filter(|n| n.id != source && n.id != target && !around.contains(&n.id))
        .filter(|n| !ancestors(g, &n.id).iter().any(|a| a == source || a == target))
        .filter(|n| !n.attached_to.as_deref().is_some_and(|host| host == source || host == target))
        .collect()
}

/// What a flow keeps out of: the nodes it has nothing to do with, their names where those are
/// written beside the shape (on the sides given, else the usual one), and the titles of the frames.
fn walls(g: &Graph, e: &Edge, sides: &NameSides, titles: &[Rect]) -> Vec<Wall> {
    let mut out = Vec::new();
    for n in obstacles(g, &e.source, &e.target) {
        let Some(p) = n.position else { continue };
        out.push(Wall { rect: rect(p, n.size()), kind: if hosts(g, e, n) { WallKind::Host } else { WallKind::Node } });
        if let Some((_, name)) = name_on(g, n, sides.get(n.id.as_str()).copied().unwrap_or(Spot::on(name_sides(g, n)[0]))) {
            out.push(Wall::text(name));
        }
    }
    out.extend(titles.iter().map(|r| Wall::text(*r)));
    out
}

/// What one flow keeps out of, held by every search made for it.
type Walls = Rc<Vec<Wall>>;

/// What is worked out once while the lines of a picture are led, and asked for again and again:
/// what each flow keeps out of and where the badges hang (the sides of the flows have no part
/// in either), and the ways already found. Good for one graph with its nodes where they are,
/// and for one choice of where the names are written and the badges hang.
struct Seen<'w> {
    /// By the source of a flow, then by its target.
    walls: RefCell<HashMap<String, HashMap<String, Walls>>>,
    wings: OnceCell<Vec<Rect>>,
    titles: OnceCell<Vec<Rect>>,
    ways: &'w Ways,
}

impl<'w> Seen<'w> {
    fn new(ways: &'w Ways) -> Self {
        Seen { walls: RefCell::default(), wings: OnceCell::new(), titles: OnceCell::new(), ways }
    }
    fn walls(&self, g: &Graph, e: &Edge, names: &NameSides) -> Walls {
        if let Some(known) = self.walls.borrow().get(&e.source).and_then(|from| from.get(&e.target)) {
            return known.clone();
        }
        let titles = self.titles.get_or_init(|| title_boxes(g).into_iter().map(|(_, r)| r).collect());
        let found = Rc::new(walls(g, e, names, titles));
        self.walls.borrow_mut().entry(e.source.clone()).or_default().insert(e.target.clone(), found.clone());
        found
    }
    fn wings(&self, g: &Graph, names: &NameSides) -> &[Rect] {
        self.wings.get_or_init(|| wings(g, &names.inward))
    }
}

/// The corners of a node its badges hang on.
pub const CORNERS: [&str; 4] = ["top-left", "top-right", "bottom-left", "bottom-right"];

/// The rows of badges (node id, corner) that do not hang in their usual place, and where they
/// hang instead: the number of the place among those `badge_places` gives.
type Inward<'g> = BTreeMap<(&'g str, &'static str), usize>;

/// How long a row of badges is taken to be, and how high.
const WING: (f64, f64) = (46.0, 17.0);

/// Where the badges of one corner of an event or a gate can hang, the usual place first: the
/// box a row of them fills, and where the row starts, relative to the node's upper left corner.
/// Such a node is too small to carry them on its corners, so they stand beside it, level with
/// its upper or its lower edge. Where a flow has no way but through that place they hang
/// somewhere else around the node, the nearest places first: over or under it from that corner
/// inwards, beside it a row further out, and last on its other side. Empty for a node large
/// enough to carry its badges.
fn badge_places(n: &Node, corner: &str) -> Vec<(Rect, Place)> {
    let small = matches!(n.role(), Role::Start | Role::End | Role::Event) || n.role().is_gate();
    let Some(p) = n.position.filter(|_| small) else { return Vec::new() };
    let (w, h) = (n.size().width, n.size().height);
    let (top, right) = (corner.starts_with("top"), corner.ends_with("right"));
    // Beside the node, on its right or its left, a row whose upper edge is at this height.
    let beside = |right: bool, y: f64| {
        if right {
            ((p.x + w, y, p.x + w - 13.0 + WING.0, y + WING.1), Place::at(w - 13.0, y - p.y, "top-left"))
        } else {
            ((p.x + 13.0 - WING.0, y, p.x, y + WING.1), Place::at(13.0, y - p.y, "top-right"))
        }
    };
    // Over or under the node, from this corner inwards, in the first row or the second.
    let row = |over: bool, nth: f64| {
        let out = 4.0 + nth * (WING.1 + 2.0);
        let y = if over { p.y - out - WING.1 } else { p.y + h + out };
        if right {
            ((p.x + w - WING.0, y, p.x + w, y + WING.1), Place::at(w, y - p.y, "top-right"))
        } else {
            ((p.x, y, p.x + WING.0, y + WING.1), Place::at(0.0, y - p.y, "top-left"))
        }
    };
    let (upper, lower) = (p.y - 7.0 - WING.1 - 2.0, p.y + h + 5.0 + 2.0);
    let (level, further, opposite) = if top { (p.y - 7.0, upper, lower) } else { (p.y + h - 12.0, lower, upper) };
    vec![
        beside(right, level),
        row(top, 0.0),
        row(top, 1.0),
        beside(right, further),
        row(!top, 0.0),
        row(!top, 1.0),
        beside(right, opposite),
        beside(!right, further),
        beside(!right, opposite),
    ]
}

/// Where the badges of one corner hang, given which rows were moved.
fn wing(n: &Node, corner: &'static str, inward: &Inward) -> Option<Rect> {
    let nth = inward.get(&(n.id.as_str(), corner)).copied().unwrap_or(0);
    badge_places(n, corner).get(nth).map(|(r, _)| *r)
}

/// Where the badges of every event and gate hang. A flow keeps out of these places where it has another way.
fn wings(g: &Graph, inward: &Inward) -> Vec<Rect> {
    g.nodes.iter().flat_map(|n| CORNERS.iter().filter_map(move |corner| wing(n, corner, inward))).collect()
}

/// Which rows of badges hang elsewhere than usual: those that did already, and those a flow
/// now runs through, moved on to the next place that is free of lines, of other nodes and of
/// the node's other rows. A row only ever moves on, so that lines and badges settle.
fn hang_inward<'g>(g: &'g Graph, lines: &[(usize, Vec<(f64, f64)>)], inward: &Inward<'g>) -> Inward<'g> {
    let flows: Vec<&Vec<(f64, f64)>> = lines.iter().filter(|(i, _)| g.edges[*i].is_flow()).map(|(_, l)| l).collect();
    let crossed = |r: Rect| flows.iter().any(|l| through(l, r));
    let mut out = inward.clone();
    for n in &g.nodes {
        for corner in CORNERS {
            let places = badge_places(n, corner);
            let now = out.get(&(n.id.as_str(), corner)).copied().unwrap_or(0);
            if places.get(now).is_none_or(|(r, _)| !crossed(*r)) {
                continue;
            }
            let others = node_boxes(g, &[n.id.as_str()], Some(&n.id));
            let rows: Vec<Rect> = CORNERS.iter().filter(|c| **c != corner).filter_map(|c| wing(n, c, &out)).collect();
            let free = |r: Rect| !crossed(r) && !others.iter().chain(&rows).any(|b| overlap(*b, r));
            if let Some(next) = (now + 1..places.len()).find(|nth| free(places[*nth].0)) {
                out.insert((n.id.as_str(), corner), next);
            }
        }
    }
    out
}

/// Whether a boundary event at one end of the edge sits on this node: the line starts on its border.
fn hosts(g: &Graph, e: &Edge, n: &Node) -> bool {
    [&e.source, &e.target].iter().any(|end| g.node(end).is_some_and(|b| b.attached_to.as_deref() == Some(n.id.as_str())))
}

fn ends(g: &Graph, e: &Edge) -> Option<(Block, Block)> {
    let (s, t) = (g.node(&e.source)?, g.node(&e.target)?);
    Some(((s.position?, s.size()), (t.position?, t.size())))
}

fn sides_of(e: &Edge) -> (&str, &str) {
    (e.source_handle.as_deref().unwrap_or("right"), e.target_handle.as_deref().unwrap_or("left"))
}

/// Whether a pair of sides gives a line that leaves and arrives the way the sides face, given
/// where the two side points lie.
fn faces(a: (f64, f64), b: (f64, f64), sides: (&str, &str)) -> bool {
    const ROOM: f64 = 12.0;
    let leaves = match sides.0 {
        "right" => b.0 > a.0 + ROOM,
        "left" => b.0 < a.0 - ROOM,
        "bottom" => b.1 > a.1 + ROOM,
        _ => b.1 < a.1 - ROOM,
    };
    let arrives = match sides.1 {
        "left" => b.0 > a.0 + ROOM,
        "right" => b.0 < a.0 - ROOM,
        "top" => b.1 > a.1 + ROOM,
        _ => b.1 < a.1 - ROOM,
    };
    sides.0 == sides.1 || (leaves && arrives)
}

/// The other ways a flow can be drawn when its usual one would run through a node, best first.
const OTHER_SIDES: &[(&str, &str)] = &[
    ("right", "bottom"),
    ("right", "top"),
    ("right", "left"),
    ("bottom", "left"),
    ("top", "left"),
    ("bottom", "top"),
    ("top", "bottom"),
    ("bottom", "right"),
    ("top", "right"),
    ("bottom", "bottom"),
    ("top", "top"),
];

/// The side by which a flow leaves a boundary event: the one that points away from the action
/// the event sits on, so that the flow does not run along that action's border and leaves the
/// room beside it to the event's name. None for any other flow: it may leave by any side.
fn outward(g: &Graph, e: &Edge) -> Option<&'static str> {
    let event = g.node(&e.source).filter(|n| n.role() == Role::Boundary && n.position.is_some())?;
    let host = event.attached_to.as_deref().and_then(|h| g.node(h))?;
    let (c, p, s) = (event.center(), host.position?, host.size());
    let borders = [("bottom", p.y + s.height - c.y), ("top", c.y - p.y), ("right", p.x + s.width - c.x), ("left", c.x - p.x)];
    borders.into_iter().min_by(|a, b| a.1.abs().partial_cmp(&b.1.abs()).unwrap()).map(|(side, _)| side)
}

/// Room between a line that runs around a node and that node.
const CLEAR: f64 = 30.0;

/// How far out a line under (`below`) or over the two ends could run to pass just beyond each of
/// the things that lie between them, nearest first.
fn detours(s: Block, t: Block, below: bool, walls: &[Wall]) -> Vec<f64> {
    let side = if below { "bottom" } else { "top" };
    let (a, b) = (side_point(s.0, s.1, side), side_point(t.0, t.1, side));
    let (x0, x1) = (a.0.min(b.0), a.0.max(b.0));
    let mut out: Vec<f64> = walls
        .iter()
        .filter(|w| w.rect.0 < x1 && w.rect.2 > x0)
        .map(|w| if below { w.rect.3 + CLEAR - a.1.max(b.1) } else { a.1.min(b.1) - (w.rect.1 - CLEAR) })
        .filter(|d| *d > usual_detour(a, b))
        .map(f64::round)
        .collect();
    out.sort_by(|p, q| p.partial_cmp(q).unwrap());
    out.dedup();
    out.truncate(12);
    out
}

/// The sides, and for a line around something how far out it runs, that take a flow from one
/// node to the other past as few other nodes as possible. The usual sides win when they are clear.
fn clear_sides(
    g: &Graph,
    e: &Edge,
    usual: (&'static str, &'static str),
    seen: &Seen,
) -> ((&'static str, &'static str), Option<f64>) {
    let Some((s, t)) = ends(g, e) else { return (usual, None) };
    let walls = seen.walls(g, e, &NameSides::new());
    let through = |sides: (&str, &str), detour: Option<f64>| {
        let line = route(s, t, sides.0, sides.1, detour);
        walls.iter().filter(|w| w.hit(&line)).count()
    };
    let mut best = (through(usual, None), usual, None);
    if best.0 == 0 {
        return (usual, None);
    }
    let mut consider = |sides: (&'static str, &'static str), detour: Option<f64>| {
        let n = through(sides, detour);
        if n < best.0 {
            best = (n, sides, detour);
        }
        best.0 == 0
    };
    let leaves = outward(g, e);
    // First another pair of sides, then a line that runs around what lies in between.
    for other in OTHER_SIDES.iter().filter(|o| **o != usual && leaves.is_none_or(|side| side == o.0)) {
        let (a, b) = (side_point(s.0, s.1, other.0), side_point(t.0, t.1, other.1));
        if faces(a, b, *other) && consider(*other, None) {
            return (best.1, best.2);
        }
    }
    for (sides, below) in [(("bottom", "bottom"), true), (("top", "top"), false)] {
        if leaves.is_some_and(|side| side != sides.0) {
            continue;
        }
        for detour in detours(s, t, below, &walls) {
            if consider(sides, Some(detour)) {
                return (best.1, best.2);
            }
        }
    }
    (best.1, best.2)
}

// ------------------------------------------------------------ a way around

fn normal(side: &str) -> (f64, f64) {
    match side {
        "left" => (-1.0, 0.0),
        "top" => (0.0, -1.0),
        "bottom" => (0.0, 1.0),
        _ => (1.0, 0.0),
    }
}

/// A line that is already drawn, as the flow being led past it sees it.
struct Laid<'a> {
    line: &'a [(f64, f64)],
    stretches: Vec<Run>,
}

/// One stretch of a line that is already drawn.
#[derive(Clone, Copy)]
struct Run {
    stretch: Stretch,
    /// The flow may run along it: out of a common start, or into a common end.
    free: bool,
    /// At its start, at its end: the line turns there, off a stretch the flow may run along or
    /// into one. The flow that runs on past that corner does not cross the line: the two part.
    parts: [bool; 2],
}

/// What a line is asked to keep to.
struct Ask<'a> {
    walls: &'a [Wall],
    /// Where badges hang: dear, never forbidden.
    wings: &'a [Rect],
    laid: &'a [Laid<'a>],
    room: Room,
    /// Running along another line is dear instead of forbidden.
    shares: bool,
    /// Running through a node is dear instead of forbidden: for a side that is walled in.
    soft: bool,
    /// How far the line runs straight out of a node, and into one, before it may turn.
    stub: f64,
}

const BEND: u64 = 500;
/// Crossing another flow: worth a way around of some bends and a few hundred pixels, not more.
const CROSS: u64 = 2_500;
const SHARE: u64 = 30_000;
const NO_WAY: u64 = u64::MAX / 8;
/// How far beside a line that is already drawn another one runs.
const BESIDE: f64 = 12.0;

/// How far around its two ends a way for a flow is looked for at first. In a large picture
/// most nodes and most lines are far from any one flow.
const REACH: f64 = 300.0;

/// What the search for a way comes to within a fence around the two ends.
#[derive(Clone)]
enum Led {
    /// The way the search over the whole picture finds: nothing beyond the fence had a part in it.
    Way(Vec<(f64, f64)>),
    /// A way, but one that leaves the fence could be as cheap: not with the fence this far out.
    Dearer(f64),
    /// No way inside the fence.
    NoWay,
}

/// What is kept from one search for a way to the next while the lines of a picture are led.
#[derive(Default)]
struct Ways {
    /// What each search came to, by all it looked at (two hashes of it, taken for the thing
    /// itself): the lines of a picture are led again and again with little changed in between,
    /// when sides are tried and when names move.
    found: RefCell<HashMap<(u64, u64), Led>>,
    /// How far out the way between two points was found the last time: looked for there first.
    reached: RefCell<HashMap<[u64; 4], f64>>,
    tables: RefCell<Tables>,
}

/// The tables of a search, as large as its grid: not made anew for each.
#[derive(Default)]
struct Tables {
    level_cost: Vec<u64>,
    upright_cost: Vec<u64>,
    best: Vec<u64>,
    from: Vec<usize>,
}

/// A right-angled line from one node side to another that keeps out of every wall and off the
/// two nodes themselves, does not run along a line that is already drawn and crosses as few of
/// them as it can, with as few corners and as little length as that allows: the cheapest way
/// over the grid of lines that pass beside each box and each drawn line. None when there is no
/// such way (a side that is walled in).
///
/// The search is the same over the whole grid or over the part of it inside a fence around the
/// two ends, as long as it never comes to look at a step that leaves the fence: every step it
/// looks at costs less in all than any way over the fence would. So the way is looked for
/// within `REACH` of the two ends first, and further out only when that cannot be said, in the
/// end over the whole picture. What a flow costs to lead then grows with what is around it,
/// not with the size of the picture.
fn way_around(s: Block, t: Block, sides: (&str, &str), ask: &Ask, ways: &Ways) -> Option<Vec<(f64, f64)>> {
    let (a, b) = (side_point(s.0, s.1, sides.0), side_point(t.0, t.1, sides.1));
    let (da, db) = (normal(sides.0), normal(sides.1));
    let a1 = (a.0 + da.0 * ask.stub, a.1 + da.1 * ask.stub);
    let b1 = (b.0 + db.0 * ask.stub, b.1 + db.1 * ask.stub);
    let own = [s, t].map(|(p, size)| Wall { rect: rect(p, size), kind: WallKind::Node });
    // Each wall as wide as the room around it, and how far beside the thing a line passes.
    let boxes: Vec<(Rect, f64)> = ask
        .walls
        .iter()
        .chain(&own)
        .map(|w| {
            let (margin, pass) = w.room(ask.room);
            (grow(w.rect, margin), pass - margin)
        })
        .collect();
    // Where the line has to squeeze past a node it still keeps its distance wherever it can:
    // the band around each node is dear, and the grid has the lines that pass well clear of it.
    let bands: Vec<Rect> = if ask.room == Room::All {
        Vec::new()
    } else {
        ask.walls.iter().filter(|w| w.kind == WallKind::Node).map(|w| grow(w.rect, BAND)).collect()
    };
    let inside = |p: (f64, f64)| boxes.iter().any(|(w, _)| p.0 > w.0 && p.0 < w.2 && p.1 > w.1 && p.1 < w.3);
    if !ask.soft && (inside(a1) || inside(b1)) {
        return None;
    }
    let join = |r: Rect, q: Rect| (r.0.min(q.0), r.1.min(q.1), r.2.max(q.2), r.3.max(q.3));
    let ends = [b, a1, b1].iter().fold((a.0, a.1, a.0, a.1), |r, p| join(r, (p.0, p.1, p.0, p.1)));
    // All there is to lead the line past: a fence around all of it is none.
    let mut all = boxes.iter().map(|(r, _)| r).chain(&bands).chain(ask.wings).fold(ends, |r, q| join(r, *q));
    all = ask.laid.iter().flat_map(|l| &l.stretches).fold(all, |r, run| join(r, span(&run.stretch)));
    // The grid has lines up to 20 beside the things it is made of.
    let all = grow(all, 40.0);
    let search = Search { a, b, a1, b1, da, db, boxes, bands, ask };
    let between = [a.0, a.1, b.0, b.1].map(f64::to_bits);
    let mut reach = ways.reached.borrow().get(&between).copied().unwrap_or(REACH);
    loop {
        let fence = grow(ends, reach);
        let whole = fence.0 < all.0 && fence.1 < all.1 && fence.2 > all.2 && fence.3 > all.3;
        match search.within((!whole).then_some(fence), ways) {
            Led::Way(line) => {
                ways.reached.borrow_mut().insert(between, reach);
                return Some(line);
            }
            Led::NoWay if whole => return None,
            Led::NoWay => reach *= 4.0,
            Led::Dearer(further) => reach = further.max(reach * 2.0),
        }
    }
}

/// The box a stretch of a line runs in.
fn span(s: &Stretch) -> Rect {
    (s.0.0.min(s.1.0), s.0.1.min(s.1.1), s.0.0.max(s.1.0), s.0.1.max(s.1.1))
}

/// A flow to lead from one node side to another: where it starts and ends, and what it is led past.
struct Search<'a> {
    a: (f64, f64),
    b: (f64, f64),
    /// Where the line may first turn, and last.
    a1: (f64, f64),
    b1: (f64, f64),
    da: (f64, f64),
    db: (f64, f64),
    boxes: Vec<(Rect, f64)>,
    bands: Vec<Rect>,
    ask: &'a Ask<'a>,
}

impl Search<'_> {
    /// The cheapest way over the part of the grid inside a fence; over all of it without one.
    fn within(&self, fence: Option<Rect>, ways: &Ways) -> Led {
        use std::cmp::Reverse;
        use std::collections::BinaryHeap;
        use std::collections::hash_map::DefaultHasher;
        use std::hash::Hasher;
        let Search { a, b, a1, b1, da, db, ask, .. } = *self;
        // What makes a step inside the fence dear: only what lies inside it, or right at it.
        let near = |r: &Rect| fence.is_none_or(|f| overlap(grow(*r, 24.0), f));
        let boxes: Vec<(Rect, f64)> = self.boxes.iter().filter(|(r, _)| near(r)).copied().collect();
        let bands: Vec<Rect> = self.bands.iter().filter(|r| near(r)).copied().collect();
        let wings: Vec<Rect> = ask.wings.iter().filter(|r| near(r)).copied().collect();
        let laid: Vec<Run> =
            ask.laid.iter().flat_map(|l| &l.stretches).filter(|run| !run.free && near(&span(&run.stretch))).copied().collect();
        let dear_places: Vec<Rect> = bands.iter().chain(&wings).copied().collect();

        // The grid: the two ends, halfway between them (where the usual line turns), beside every
        // box, and beside every line that is already drawn.
        let (mut xs, mut ys) = (vec![a1.0, b1.0, (a.0 + b.0) / 2.0], vec![a1.1, b1.1, (a.1 + b.1) / 2.0]);
        for (r, beyond) in &self.boxes {
            xs.extend([r.0 - beyond, r.2 + beyond]);
            ys.extend([r.1 - beyond, r.3 + beyond]);
        }
        for r in &self.bands {
            xs.extend([r.0 - 8.0, r.2 + 8.0]);
            ys.extend([r.1 - 8.0, r.3 + 8.0]);
        }
        for r in ask.wings {
            xs.extend([r.0 - 4.0, r.2 + 4.0]);
            ys.extend([r.1 - 4.0, r.3 + 4.0]);
        }
        for Run { stretch, .. } in ask.laid.iter().flat_map(|l| &l.stretches) {
            if level(stretch) {
                ys.extend([stretch.0.1 - BESIDE, stretch.0.1 + BESIDE]);
            } else {
                xs.extend([stretch.0.0 - BESIDE, stretch.0.0 + BESIDE]);
            }
        }
        for v in [&mut xs, &mut ys] {
            v.sort_by(|p, q| p.partial_cmp(q).unwrap());
            v.dedup_by(|p, q| (*p - *q).abs() < 0.5);
        }
        // Of that grid, the lines inside the fence. The fence itself stands for all that lies
        // beyond: it is the outermost line on each side, and the way stays off it.
        if let Some(f) = fence {
            for (v, low, high) in [(&mut xs, f.0, f.2), (&mut ys, f.1, f.3)] {
                v.retain(|x| *x > low && *x < high);
                v.insert(0, low);
                v.push(high);
            }
        }
        let index = |v: &[f64], at: f64| v.iter().position(|x| (*x - at).abs() < 0.5);
        let (nx, ny) = (xs.len(), ys.len());
        let (Some(start), Some(goal)) = (index(&xs, a1.0).zip(index(&ys, a1.1)), index(&xs, b1.0).zip(index(&ys, b1.1))) else {
            return Led::NoWay;
        };

        // All the search looks at: the same again gives the same way.
        let mut mark = [DefaultHasher::new(), DefaultHasher::new()];
        mark[1].write_u8(1);
        let mut note = |words: &[f64]| mark.iter_mut().for_each(|m| words.iter().for_each(|w| m.write_u64(w.to_bits())));
        note(&[a.0, a.1, b.0, b.1, a1.0, a1.1, b1.0, b1.1, da.0, da.1, db.0, db.1]);
        note(&[fence.is_some() as u8 as f64, ask.soft as u8 as f64, ask.shares as u8 as f64]);
        for v in [&xs, &ys] {
            note(&[v.len() as f64]);
            note(v);
        }
        note(&[boxes.len() as f64]);
        boxes.iter().for_each(|(r, _)| note(&[r.0, r.1, r.2, r.3]));
        note(&[dear_places.len() as f64]);
        dear_places.iter().for_each(|r| note(&[r.0, r.1, r.2, r.3]));
        for Run { stretch: (p, q), parts, .. } in &laid {
            note(&[p.0, p.1, q.0, q.1, parts[0] as u8 as f64, parts[1] as u8 as f64]);
        }
        let mark = (mark[0].finish(), mark[1].finish());
        if let Some(led) = ways.found.borrow().get(&mark) {
            return led.clone();
        }

        // What each step of the grid costs beyond its length: `level[ix * ny + iy]` for the step from
        // column ix to the next in row iy, `upright[ix * ny + iy]` for the step from row iy to the next.
        let mut tables = ways.tables.borrow_mut();
        let Tables { level_cost, upright_cost, best, from } = &mut *tables;
        for costs in [&mut *level_cost, &mut *upright_cost] {
            costs.clear();
            costs.resize(nx * ny, 0);
        }
        // The steps of one direction that overlap a span: those from index `from` up to `to`.
        let steps = |v: &[f64], low: f64, high: f64| {
            let from = v.partition_point(|x| *x <= low).saturating_sub(1);
            let to = v.partition_point(|x| *x < high).min(v.len().saturating_sub(1));
            from..to
        };
        // The grid lines strictly within a span.
        let within =
            |v: &[f64], low: f64, high: f64| v.partition_point(|x| *x <= low + 0.25)..v.partition_point(|x| *x < high - 0.25);
        let dear = |cost: &mut u64, by: u64| *cost = cost.saturating_add(by).min(NO_WAY);
        for (w, _) in &boxes {
            for iy in within(&ys, w.1, w.3) {
                for ix in steps(&xs, w.0, w.2) {
                    let inside = xs[ix + 1].min(w.2) - xs[ix].max(w.0);
                    dear(&mut level_cost[ix * ny + iy], if ask.soft { (inside * 500.0) as u64 } else { NO_WAY });
                }
            }
            for ix in within(&xs, w.0, w.2) {
                for iy in steps(&ys, w.1, w.3) {
                    let inside = ys[iy + 1].min(w.3) - ys[iy].max(w.1);
                    dear(&mut upright_cost[ix * ny + iy], if ask.soft { (inside * 500.0) as u64 } else { NO_WAY });
                }
            }
        }
        for w in &dear_places {
            for iy in within(&ys, w.1, w.3) {
                for ix in steps(&xs, w.0, w.2) {
                    dear(&mut level_cost[ix * ny + iy], ((xs[ix + 1].min(w.2) - xs[ix].max(w.0)) * 40.0) as u64);
                }
            }
            for ix in within(&xs, w.0, w.2) {
                for iy in steps(&ys, w.1, w.3) {
                    dear(&mut upright_cost[ix * ny + iy], ((ys[iy + 1].min(w.3) - ys[iy].max(w.1)) * 40.0) as u64);
                }
            }
        }
        let along = if ask.shares { SHARE } else { NO_WAY };
        for Run { stretch, parts, .. } in &laid {
            let (x0, y0, x1, y1) = span(stretch);
            // Where the line parts from the flow, along and across.
            let parting = |at: f64, across: bool| {
                let end = |p: (f64, f64)| if across { p.1 } else { p.0 };
                (parts[0] && (end(stretch.0) - at).abs() < NEAR) || (parts[1] && (end(stretch.1) - at).abs() < NEAR)
            };
            if level(stretch) {
                for iy in within(&ys, y0 - NEAR, y0 + NEAR) {
                    for ix in steps(&xs, x0, x1) {
                        if xs[ix + 1].min(x1) - xs[ix].max(x0) > 1.0 {
                            dear(&mut level_cost[ix * ny + iy], along);
                        }
                    }
                }
                // The step that takes a line across: the one that ends on it or passes over it.
                let above = ys.partition_point(|y| *y < y0);
                if above >= 1 && above < ny {
                    for ix in xs.partition_point(|x| *x < x0 - 0.5)..xs.partition_point(|x| *x <= x1 + 0.5) {
                        if !parting(xs[ix], false) {
                            dear(&mut upright_cost[ix * ny + above - 1], CROSS);
                        }
                    }
                }
            } else {
                for ix in within(&xs, x0 - NEAR, x0 + NEAR) {
                    for iy in steps(&ys, y0, y1) {
                        if ys[iy + 1].min(y1) - ys[iy].max(y0) > 1.0 {
                            dear(&mut upright_cost[ix * ny + iy], along);
                        }
                    }
                }
                let before = xs.partition_point(|x| *x < x0);
                if before >= 1 && before < nx {
                    for iy in ys.partition_point(|y| *y < y0 - 0.5)..ys.partition_point(|y| *y <= y1 + 0.5) {
                        if !parting(ys[iy], true) {
                            dear(&mut level_cost[(before - 1) * ny + iy], CROSS);
                        }
                    }
                }
            }
        }

        // Directions: right, down, left, up.
        const STEP: [(i64, i64); 4] = [(1, 0), (0, 1), (-1, 0), (0, -1)];
        let dir_of = |d: (f64, f64)| STEP.iter().position(|s| (s.0 as f64, s.1 as f64) == d).unwrap_or(0);
        let state = |ix: usize, iy: usize, dir: usize| (ix * ny + iy) * 4 + dir;
        best.clear();
        best.resize(nx * ny * 4, u64::MAX);
        from.clear();
        from.resize(nx * ny * 4, usize::MAX);
        let first = state(start.0, start.1, dir_of(da));
        best[first] = 0;
        // The straight way to the goal is the least any way from here still costs: looked at first.
        let least = |ix: usize, iy: usize| (((xs[ix] - b1.0).abs() + (ys[iy] - b1.1).abs()) * 10.0).floor() as u64;
        let mut heap = BinaryHeap::from([Reverse((least(start.0, start.1), 0u64, first))]);
        // The line arrives against the way the target side faces.
        let arriving = (dir_of(db) + 2) % 4;
        let mut end = None;
        // The most a step the search came to look at costs in all, and the least a step over
        // the fence would: the search over the whole grid looks at the cheaper steps first.
        let (mut dearest, mut over) = (0, u64::MAX);
        while let Some(Reverse((in_all, cost, at))) = heap.pop() {
            dearest = dearest.max(in_all);
            if cost > best[at] {
                continue;
            }
            let (cell, dir) = (at / 4, at % 4);
            let (ix, iy) = (cell / ny, cell % ny);
            if (ix, iy) == goal && dir == arriving {
                end = Some(at);
                break;
            }
            for (next, step) in STEP.iter().enumerate() {
                if next == (dir + 2) % 4 {
                    continue;
                }
                let turn = if next == dir { 0 } else { BEND };
                if (ix, iy) == goal && next == arriving && turn > 0 {
                    // Turning on the spot, to arrive the right way round.
                    let to = state(ix, iy, next);
                    if cost + turn < best[to] {
                        best[to] = cost + turn;
                        from[to] = at;
                        heap.push(Reverse((cost + turn, cost + turn, to)));
                    }
                    continue;
                }
                let (jx, jy) = (ix as i64 + step.0, iy as i64 + step.1);
                if jx < 0 || jy < 0 || jx >= nx as i64 || jy >= ny as i64 {
                    continue;
                }
                let (jx, jy) = (jx as usize, jy as usize);
                let (p, q) = ((xs[ix], ys[iy]), (xs[jx], ys[jy]));
                let length = (((q.0 - p.0).abs() + (q.1 - p.1).abs()) * 10.0).round() as u64;
                if fence.is_some() && (jx == 0 || jy == 0 || jx == nx - 1 || jy == ny - 1) {
                    // A step onto the fence, at the least: what lies beyond is further still.
                    over = over.min(cost + length + turn + least(jx, jy));
                    continue;
                }
                let extra = if jy == iy { level_cost[ix.min(jx) * ny + iy] } else { upright_cost[ix * ny + iy.min(jy)] };
                if extra >= NO_WAY {
                    continue;
                }
                let to = state(jx, jy, next);
                let reached = cost + length + turn + extra;
                if reached < best[to] {
                    best[to] = reached;
                    from[to] = at;
                    heap.push(Reverse((reached + least(jx, jy), reached, to)));
                }
            }
        }
        let led = match end {
            None => Led::NoWay,
            // A step this far beyond the two ends costs more in all than any the search looked at.
            Some(_) if over <= dearest => Led::Dearer((dearest - least(start.0, start.1)) as f64 / 20.0 + 40.0),
            Some(end) => {
                let mut pts = vec![b, b1];
                let mut at = end;
                while from[at] != usize::MAX {
                    at = from[at];
                    let cell = at / 4;
                    pts.push((xs[cell / ny], ys[cell % ny]));
                }
                pts.push(a);
                pts.reverse();
                // Only the corners stay.
                pts.dedup_by(|p, q| (p.0 - q.0).abs() < 0.5 && (p.1 - q.1).abs() < 0.5);
                let mut corners: Vec<(f64, f64)> = Vec::new();
                for p in pts {
                    while corners.len() >= 2 {
                        let (m, l) = (corners[corners.len() - 1], corners[corners.len() - 2]);
                        let straight = ((l.0 - m.0).abs() < 0.5 && (m.0 - p.0).abs() < 0.5)
                            || ((l.1 - m.1).abs() < 0.5 && (m.1 - p.1).abs() < 0.5);
                        if !straight {
                            break;
                        }
                        corners.pop();
                    }
                    corners.push(p);
                }
                Led::Way(corners)
            }
        };
        ways.found.borrow_mut().insert(mark, led.clone());
        led
    }
}

/// Whether a line of the usual shape between these sides is one to draw: it leaves and arrives
/// the way its sides face, keeps out of every wall and runs through neither of its own two nodes.
fn tidy_line(line: &[(f64, f64)], s: Block, t: Block, sides: (&str, &str), walls: &[Wall], wings: &[Rect]) -> bool {
    faces(line[0], line[line.len() - 1], sides)
        && !walls.iter().any(|w| w.hit(line))
        && !wings.iter().any(|r| through(line, *r))
        && ![s, t].iter().any(|(p, size)| passes_through(line, *p, *size))
}

/// The line of one edge, keeping its two sides: of the usual shape where that is clear of the
/// nodes the edge has nothing to do with and of the flows already drawn (`drawn`; with the detour
/// the edge keeps, if that is clear), else further out, else around whatever is in the way.
/// Where there is no clear way at all (a side that is walled in), the way that runs through the
/// least. Connections that are not flows (message flows, associations) may cross what they like,
/// but get a line around their own two nodes when their sides do not face each other.
fn line_for(g: &Graph, e: &Edge, names: &NameSides, drawn: &[(usize, Vec<(f64, f64)>)], seen: &Seen) -> Option<Vec<(f64, f64)>> {
    let (s, t) = ends(g, e)?;
    let sides = sides_of(e);
    let flow = e.is_flow();
    let walls = if flow { seen.walls(g, e, names) } else { Rc::default() };
    let wings: &[Rect] = if flow { seen.wings(g, names) } else { &[] };
    let laid: Vec<Laid> = drawn
        .iter()
        .filter(|_| flow)
        .map(|(i, line)| {
            let other = &g.edges[*i];
            let mut stretches: Vec<Run> =
                line.windows(2).map(|w| Run { stretch: (w[0], w[1]), free: false, parts: [false; 2] }).collect();
            let last = stretches.len().saturating_sub(1);
            // Flows that leave a node by the same side run out of it as one line, and flows that
            // arrive by the same side run into it as one. Where the other line turns off, the two part.
            if other.source == e.source && sides_of(other).0 == sides.0 {
                stretches[0].free = true;
                if last > 0 {
                    stretches[1].parts[0] = true;
                }
            }
            if other.target == e.target && sides_of(other).1 == sides.1 {
                stretches[last].free = true;
                if last > 0 {
                    stretches[last - 1].parts[1] = true;
                }
            }
            // A flow that arrives where another leaves (the sides were set so by hand) cannot but
            // run along it for the first steps.
            let short = |from: (f64, f64), to: (f64, f64)| {
                let length = (to.0 - from.0).abs() + (to.1 - from.1).abs();
                let part = (20.0 / length.max(1.0)).min(1.0);
                (from.0 + (to.0 - from.0) * part, from.1 + (to.1 - from.1) * part)
            };
            if other.source == e.target && sides_of(other).0 == sides.1 && !stretches[0].free {
                let (from, to) = stretches[0].stretch;
                let cut = short(from, to);
                stretches[0].stretch = (cut, to);
                stretches.insert(0, Run { stretch: (from, cut), free: true, parts: [false; 2] });
            }
            let last = stretches.len() - 1;
            if other.target == e.source && sides_of(other).1 == sides.0 && !stretches[last].free {
                let (from, to) = stretches[last].stretch;
                let cut = short(to, from);
                stretches[last].stretch = (from, cut);
                stretches.push(Run { stretch: (cut, to), free: true, parts: [false; 2] });
            }
            Laid { line, stretches }
        })
        .collect();
    let apart = |line: &[(f64, f64)]| {
        laid.iter().all(|other| {
            let (shared, crossing) = conflicts(line, other.line);
            shared.is_empty() && crossing.is_empty()
        })
    };
    let kept = e.data.get(DETOUR).and_then(Value::as_f64).filter(|d| *d > 0.0);
    let usual = |detour: Option<f64>| route(s, t, sides.0, sides.1, detour);
    if e.source != e.target {
        for detour in [kept, None] {
            let line = usual(detour);
            if tidy_line(&line, s, t, sides, &walls, wings) && apart(&line) {
                return Some(line);
            }
        }
        if flow && sides.0 == sides.1 && matches!(sides.0, "bottom" | "top") {
            let further = detours(s, t, sides.0 == "bottom", &walls).into_iter().map(|d| usual(Some(d)));
            if let Some(line) = further.into_iter().find(|line| tidy_line(line, s, t, sides, &walls, wings) && apart(line)) {
                return Some(line);
            }
        }
    }
    // With all the room, then with little, then through the gap two nodes leave; then the same
    // along another line if it must be: each with a shorter way out of the node where the usual
    // one is shut.
    let rooms: [(Room, &[f64]); 3] = [(Room::All, &[20.0]), (Room::Little, &[20.0, 8.0]), (Room::None, &[8.0, 3.0])];
    for shares in [false, true] {
        if shares && laid.is_empty() {
            break; // nothing to run along: the same question as before
        }
        for (room, stubs) in rooms {
            for stub in stubs {
                let ask = Ask { walls: &walls, wings, laid: &laid, room, shares, soft: false, stub: *stub };
                if let Some(line) = way_around(s, t, sides, &ask, seen.ways) {
                    return Some(line);
                }
            }
        }
    }
    // A side that is walled in: there is no line that runs through nothing. The usual one, unless
    // another runs through less.
    let through = |line: &[(f64, f64)]| walls.iter().filter(|w| w.hit(line)).count();
    let plain = usual(kept);
    let ask = Ask { walls: &walls, wings, laid: &laid, room: Room::None, shares: true, soft: true, stub: 3.0 };
    match way_around(s, t, sides, &ask, seen.ways) {
        Some(line) if through(&line) < through(&plain) => Some(line),
        _ => Some(plain),
    }
}

/// The line of every edge. Each flow alone first; then, the shortest first, every flow that
/// would run along another or cross one is led past those that are already drawn.
fn all_lines(g: &Graph, names: &NameSides, again: usize, seen: &Seen) -> Vec<(usize, Vec<(f64, f64)>)> {
    let mut lines: Vec<(usize, Vec<(f64, f64)>)> =
        g.edges.iter().enumerate().filter_map(|(i, e)| line_for(g, e, names, &[], seen).map(|l| (i, l))).collect();
    let length = |line: &[(f64, f64)]| line.windows(2).map(|w| (w[0].0 - w[1].0).abs() + (w[0].1 - w[1].1).abs()).sum::<f64>();
    let mut order: Vec<usize> = (0..lines.len()).filter(|n| g.edges[lines[*n].0].is_flow()).collect();
    order.sort_by(|p, q| length(&lines[*p].1).partial_cmp(&length(&lines[*q].1)).unwrap().then(p.cmp(q)));
    let mut drawn: Vec<(usize, Vec<(f64, f64)>)> = Vec::new();
    for n in order.iter().copied() {
        let (i, line) = &lines[n];
        let clash = drawn.iter().any(|(_, other)| {
            let (shared, crossing) = conflicts(line, other);
            !shared.is_empty() || !crossing.is_empty()
        });
        if clash && let Some(better) = line_for(g, &g.edges[*i], names, &drawn, seen) {
            lines[n].1 = better;
        }
        drawn.push(lines[n].clone());
    }
    // A flow drawn early knew nothing of those drawn after it. Each that still crosses another
    // is led once more, past all the others as they are now, and keeps the new line when that
    // crosses fewer.
    let trouble = |line: &[(f64, f64)], others: &[(usize, Vec<(f64, f64)>)]| {
        others.iter().fold((0, 0), |(shared, crossing), (_, other)| {
            let (s, c) = conflicts(line, other);
            (shared + s.len(), crossing + c.len())
        })
    };
    let add = |a: (usize, usize), b: (usize, usize)| (a.0 + b.0, a.1 + b.1);
    // What a line runs through that it should keep out of. A line that was led past everything
    // may be the one that runs through the least, where there was no clear way: it is not better
    // for crossing fewer flows.
    let edge_of: Vec<usize> = lines.iter().map(|(i, _)| *i).collect();
    let through = |n: usize, line: &[(f64, f64)]| {
        let e = &g.edges[edge_of[n]];
        let Some((s, t)) = ends(g, e) else { return 0 };
        seen.walls(g, e, names).iter().filter(|w| w.hit(line)).count()
            + seen.wings(g, names).iter().filter(|r| through(line, **r)).count()
            + [s, t].iter().filter(|(p, size)| passes_through(line, *p, *size)).count()
    };
    for _ in 0..again {
        let mut better = false;
        for n in order.iter().copied() {
            let now = order.iter().filter(|m| **m != n).fold((0, 0), |(shared, crossing), m| {
                let (s, c) = conflicts(&lines[n].1, &lines[*m].1);
                (shared + s.len(), crossing + c.len())
            });
            if now.1 == 0 {
                continue;
            }
            let others: Vec<(usize, Vec<(f64, f64)>)> = order.iter().filter(|m| **m != n).map(|m| lines[*m].clone()).collect();
            let found = line_for(g, &g.edges[lines[n].0], names, &others, seen)
                .filter(|line| trouble(line, &others) < now && through(n, line) <= through(n, &lines[n].1));
            if let Some(line) = found {
                lines[n].1 = line;
                better = true;
                continue;
            }
            // Two flows out of one node, or into one, that cross may only have to change places,
            // which neither can do while the other stays where it is: one is led as if the other
            // were not there, then the other past it.
            let meets = |m: usize| {
                let (a, b) = (&g.edges[lines[n].0], &g.edges[lines[m].0]);
                anchor_of(g, &a.source) == anchor_of(g, &b.source) || a.target == b.target
            };
            let crossed: Vec<usize> = order
                .iter()
                .copied()
                .filter(|m| *m != n && meets(*m) && !conflicts(&lines[n].1, &lines[*m].1).1.is_empty())
                .collect();
            'pairs: for m in crossed {
                let rest: Vec<(usize, Vec<(f64, f64)>)> =
                    order.iter().filter(|k| **k != n && **k != m).map(|k| lines[*k].clone()).collect();
                let both = |first: &(usize, Vec<(f64, f64)>), second: &[(f64, f64)]| {
                    let mut with = rest.clone();
                    with.push(first.clone());
                    add(trouble(&first.1, &rest), trouble(second, &with))
                };
                let before = both(&lines[n], &lines[m].1);
                for (first, second) in [(m, n), (n, m)] {
                    let Some(a) = line_for(g, &g.edges[lines[first].0], names, &rest, seen) else { continue };
                    let mut with = rest.clone();
                    with.push((lines[first].0, a));
                    let Some(b) = line_for(g, &g.edges[lines[second].0], names, &with, seen) else { continue };
                    let a = with.pop().unwrap();
                    let clear = through(first, &a.1) <= through(first, &lines[first].1)
                        && through(second, &b) <= through(second, &lines[second].1);
                    if clear && both(&a, &b) < before {
                        (lines[first].1, lines[second].1) = (a.1, b);
                        better = true;
                        break 'pairs;
                    }
                }
            }
        }
        if !better {
            break;
        }
    }
    lines
}

/// How many times the flows that cross others are led again past all the others.
const AGAIN: usize = 1;

// ------------------------------------------------------------------ names
//
// The backend cannot measure text. It takes a name to be as wide as its number of characters
// times an average character (generous for the fonts browsers use at these sizes), wrapped where
// the diagram wraps it. The diagram writes names where `drawing` says, and `e2e/ui.mjs` measures
// what the browser really drew.

/// Name of an event or a gate, beside the shape: 11.5px, wrapped at 130px (10.5px and 96px on a boundary event).
const NAME_CHAR: f64 = 6.9;
const NAME_LINE: f64 = 14.5;
/// What an event is about, under its name ("after 10m", "message 'paid'"): 10.5px.
const NOTE_CHAR: f64 = 6.3;
const NOTE_LINE: f64 = 13.2;
/// Name of a flow: 11px, semi-bold, on one line, with 4px on both sides.
const FLOW_CHAR: f64 = 7.0;
const FLOW_LINE: f64 = 16.0;
/// Condition of a flow: 9.5px monospace, on one line.
const CONDITION_CHAR: f64 = 5.8;
const CONDITION_LINE: f64 = 14.0;

/// Where a piece of text is written: the point, and which point of the text's box sits there
/// (`top` is the middle of its upper edge, `bottom-left` its lower left corner, `left` the middle
/// of its left edge, and so on).
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Place {
    pub x: f64,
    pub y: f64,
    pub anchor: &'static str,
    /// The label of an edge: which of its texts this is (`name`, `condition`, or `both`, one over the other).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub show: Option<&'static str>,
    /// The room the text has, in pixels, when there is none for all of it: longer text is cut.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub room: Option<f64>,
}

impl Place {
    fn at(x: f64, y: f64, anchor: &'static str) -> Place {
        Place { x: x.round(), y: y.round(), anchor, show: None, room: None }
    }
    /// The box of a text of this size written here.
    fn rect(&self, (w, h): (f64, f64)) -> Rect {
        let left = if self.anchor.ends_with("left") {
            self.x
        } else if self.anchor.ends_with("right") {
            self.x - w
        } else {
            self.x - w / 2.0
        };
        let top = if self.anchor.starts_with("top") {
            self.y
        } else if self.anchor.starts_with("bottom") {
            self.y - h
        } else {
            self.y - h / 2.0
        };
        (left, top, left + w, top + h)
    }
}

/// Where the name of a node is written: the side of its shape, and the room it is cut to when
/// there is none for all of it.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Spot {
    side: &'static str,
    room: Option<f64>,
}

impl Spot {
    fn on(side: &'static str) -> Spot {
        Spot { side, room: None }
    }
}

/// What the drawing picks beside the lines: where the name of each node is written, by node id
/// (on the usual side when absent), and which badges hang over or under their node.
#[derive(Clone, Debug, Default, PartialEq)]
struct NameSides<'g> {
    spots: HashMap<&'g str, Spot>,
    inward: Inward<'g>,
}

impl<'g> NameSides<'g> {
    fn new() -> Self {
        Self::default()
    }
    fn get(&self, id: &str) -> Option<&Spot> {
        self.spots.get(id)
    }
    fn insert(&mut self, id: &'g str, spot: Spot) {
        self.spots.insert(id, spot);
    }
}

/// The sides the name of a node can be written on, the usual one first.
fn name_sides(g: &Graph, n: &Node) -> &'static [&'static str] {
    // A boundary event among others on one action has a neighbour's flow on either side: its
    // name goes beside its own flow first, where the automatic layout left room for it.
    let crowded = |n: &Node| g.nodes.iter().any(|b| b.role() == Role::Boundary && b.attached_to == n.attached_to && b.id != n.id);
    match n.role() {
        Role::Boundary if crowded(n) => &["bottom-right", "bottom-left", "bottom", "right", "left"],
        Role::Boundary => &["bottom", "bottom-right", "bottom-left", "right", "left"],
        r if r.is_gate() => &["top", "bottom", "top-right", "top-left", "bottom-right", "bottom-left", "right", "left"],
        _ => &["bottom", "top", "bottom-right", "bottom-left", "top-right", "top-left", "right", "left"],
    }
}

/// The other shapes whose name is written beside them: data objects, data stores, and the
/// inventories and supermarkets of a value stream.
fn named_beside(n: &Node) -> bool {
    matches!(n.kind.as_str(), "bpmn:dataObject" | "bpmn:dataStore" | "vsm:inventory" | "vsm:supermarket")
}

/// How many characters the diagram writes under the name of an event to say what it is about:
/// "after 10m", "message 'paid'", "error DISK", "signal ping, timer PT5S". Nothing for an event
/// without a type, and for cancel, terminate and compensation events.
fn note_length(n: &Node) -> usize {
    let length = |key: &str| n.data_str(key).chars().count();
    if named_beside(n) {
        // "40 pcs · 2d" under an inventory; nothing under a data object.
        let length = |key: &str| match n.data.get(key) {
            Some(Value::String(text)) => text.chars().count(),
            Some(Value::Null) | None => 0,
            Some(other) => other.to_string().chars().count(),
        };
        let (quantity, wait) = (length("quantity"), length("wait_time"));
        let stores = n.kind.starts_with("vsm:");
        return if stores { quantity + wait + if quantity > 0 && wait > 0 { 3 } else { 0 } } else { 0 };
    }
    if let Some(parts) = n.data.get("events").and_then(Value::as_array).filter(|parts| !parts.is_empty()) {
        let text = |part: &Value, key: &str| part.get(key).and_then(Value::as_str).unwrap_or_default().chars().count();
        let each = parts.iter().map(|part| match part.get("event_type").and_then(Value::as_str).unwrap_or_default() {
            "conditional" => 10 + text(part, "condition"),
            "timer" => 6 + text(part, "cycle").max(text(part, "date")).max(text(part, "duration")),
            kind => kind.chars().count() + 1 + text(part, kind),
        });
        return each.sum::<usize>() + 5 * (parts.len() - 1);
    }
    match n.event_type() {
        "timer" => 6 + length("cycle").max(length("date")).max(length("duration")),
        kind @ ("message" | "signal" | "link") if length(kind) > 0 => kind.chars().count() + 3 + length(kind),
        kind @ ("error" | "escalation") if length(kind) > 0 => kind.chars().count() + 1 + length(kind),
        "conditional" if length("condition") > 0 => 10 + length("condition"),
        _ => 0,
    }
}

/// Width and height of the name of an event or a gate as the diagram writes it beside the shape.
/// None for a node that carries its name inside, or has nothing to say. Cut to a room, the name
/// and what stands under it take one line each, as much of it as fits.
fn name_size(n: &Node, cut: Option<f64>) -> Option<(f64, f64)> {
    let event = matches!(n.role(), Role::Start | Role::End | Role::Event | Role::Boundary);
    if !event && !n.role().is_gate() && !named_beside(n) {
        return None;
    }
    let boundary = n.role() == Role::Boundary;
    let room = if boundary { 96.0 } else { 130.0 };
    let (char_width, line) = if boundary { (NAME_CHAR * 10.5 / 11.5, NOTE_LINE) } else { (NAME_CHAR, NAME_LINE) };
    let name = n.name.trim().chars().count() as f64 * char_width;
    // An event with a type says what it is about under its name, a store how much it holds.
    let note = if event || named_beside(n) { note_length(n) as f64 * NOTE_CHAR } else { 0.0 };
    if name == 0.0 && note == 0.0 {
        return None;
    }
    if let Some(cut) = cut {
        let height = if name > 0.0 { line } else { 0.0 } + if note > 0.0 { NOTE_LINE } else { 0.0 };
        return Some((cut.min(name.max(note) + 2.0), height));
    }
    let (lines, note_lines) = ((name / room).ceil(), (note / room).ceil());
    let width = if lines > 1.0 || note_lines > 1.0 { room } else { name.max(note) + 2.0 };
    Some((width, lines * line + note_lines * NOTE_LINE))
}

/// Where the name of a node is written when it sits on `side` of its shape: relative to the
/// upper left corner of the node, and the box it takes on the diagram.
fn name_on(g: &Graph, n: &Node, spot: Spot) -> Option<(Place, Rect)> {
    let size = name_size(n, spot.room)?;
    let side = spot.side;
    let (p, s) = (n.position?, n.size());
    let (w, h) = (s.width, s.height);
    let boundary = n.role() == Role::Boundary;
    let place = match side {
        "top" => Place::at(w / 2.0, -9.0, "bottom"),
        "right" if boundary => Place::at(w + 7.0, h / 2.0 + 3.0, "top-left"),
        "left" if boundary => Place::at(-7.0, h / 2.0 + 3.0, "top-right"),
        "right" => Place::at(w + 7.0, h / 2.0, "left"),
        "left" => Place::at(-7.0, h / 2.0, "right"),
        "bottom-right" => Place::at(w / 2.0 + 8.0, h + 1.0, "top-left"),
        "bottom-left" => Place::at(w / 2.0 - 8.0, h + 1.0, "top-right"),
        "top-right" => Place::at(w / 2.0 + 8.0, -1.0, "bottom-left"),
        "top-left" => Place::at(w / 2.0 - 8.0, -1.0, "bottom-right"),
        "steps" => {
            // Boundary events on one action sit close together: their names step down so that
            // they stay readable, each under the names of the events to its left.
            let before: f64 = g
                .nodes
                .iter()
                .filter(|b| b.role() == Role::Boundary && b.attached_to == n.attached_to && b.id != n.id)
                .filter(|b| b.position.is_some_and(|q| q.x < p.x))
                .filter_map(|b| name_size(b, None))
                .map(|(_, height)| height + 2.0)
                .sum();
            Place::at(w / 2.0, h + 2.0 + before, "top")
        }
        _ if boundary => Place::at(w / 2.0, h + 2.0, "top"),
        _ => Place::at(w / 2.0, h + 5.0, "top"),
    };
    let place = Place { room: spot.room.map(f64::floor), ..place };
    let on_diagram = Place { x: p.x + place.x, y: p.y + place.y, ..place.clone() };
    Some((place, on_diagram.rect(size)))
}

/// The least of a name that is worth writing, in pixels.
const LEAST_NAME: f64 = 30.0;

/// Boundary events crowd on the border of one action, each with a flow leaving downwards: where
/// the name of one has no room on any side, it is cut to the room there is beside its own flow
/// (the diagram shows the rest when it is pointed at). The wider of the two sides.
fn cut_name(n: &Node, fits: &dyn Fn(Spot) -> bool) -> Option<Spot> {
    if n.role() != Role::Boundary {
        return None;
    }
    let (full, _) = name_size(n, None)?;
    let cut = |side: &'static str| {
        (1..)
            .map(|k| (full - 4.0 * k as f64).floor())
            .take_while(|room| *room >= LEAST_NAME)
            .map(|room| Spot { side, room: Some(room) })
            .find(|spot| fits(*spot))
    };
    match (cut("bottom-right"), cut("bottom-left")) {
        (Some(right), Some(left)) => Some(if left.room > right.room { left } else { right }),
        (right, left) => right.or(left),
    }
}

/// Title of a sub-process drawn as a frame: 12px semi-bold in its upper left corner, on one line,
/// cut to the width of the frame; after it, in regular weight, what kind of sub-process it is.
const TITLE_CHAR: f64 = 7.3;
const TITLE_LINE: f64 = 16.0;

/// The box the title of a frame takes: of every sub-process that holds inner steps and is placed.
fn title_box(g: &Graph, n: &Node) -> Option<Rect> {
    if n.kind != "bpmn:subProcess" || g.children(&n.id).is_empty() {
        return None;
    }
    let (p, s) = (n.position?, n.size());
    let flavour = if n.is_event_sub() {
        "event sub-process".len()
    } else if n.is_transaction() {
        "transaction".len()
    } else if n.is_ad_hoc() {
        "ad-hoc".len()
    } else {
        0
    };
    let width = n.name.trim().chars().count() as f64 * TITLE_CHAR + if flavour > 0 { 6.0 + flavour as f64 * 6.4 } else { 0.0 };
    if width == 0.0 {
        return None;
    }
    Some((p.x + 13.0, p.y + 9.0, p.x + 13.0 + width.min(s.width - 26.0), p.y + 9.0 + TITLE_LINE))
}

fn title_boxes(g: &Graph) -> Vec<(String, Rect)> {
    g.nodes.iter().filter_map(|n| title_box(g, n).map(|r| (n.id.clone(), r))).collect()
}

/// Width and height of the name and the condition of an edge, one over the other.
fn label_size(e: &Edge, room: f64) -> Option<(f64, f64)> {
    let name = e.name.trim().chars().count() as f64;
    let condition = e.condition.trim().chars().count() as f64;
    if name == 0.0 && condition == 0.0 {
        return None;
    }
    let width = (name * FLOW_CHAR).max(condition * CONDITION_CHAR) + 8.0;
    let height = if name > 0.0 { FLOW_LINE } else { 0.0 } + if condition > 0.0 { CONDITION_LINE } else { 0.0 };
    Some((width.min(room), height))
}

/// Where a label goes beside one stretch of a line: over a level stretch (or under it), to the
/// right of an upright one (or to its left).
fn beside(p: (f64, f64), q: (f64, f64), along: f64, other_side: bool) -> Place {
    let at = (p.0 + (q.0 - p.0) * along, p.1 + (q.1 - p.1) * along);
    let place = match ((p.1 - q.1).abs() < 0.5, other_side) {
        (true, false) => Place::at(at.0, at.1 - 4.0, "bottom"),
        (true, true) => Place::at(at.0, at.1 + 4.0, "top"),
        (false, false) => Place::at(at.0 + 6.0, at.1, "left"),
        (false, true) => Place::at(at.0 - 6.0, at.1, "right"),
    };
    Place { show: Some("both"), ..place }
}

/// The stretches of a line, longest first.
fn stretches(line: &[(f64, f64)]) -> Vec<((f64, f64), (f64, f64))> {
    let mut out: Vec<((f64, f64), (f64, f64))> = line.windows(2).map(|w| (w[0], w[1])).collect();
    let length = |s: &((f64, f64), (f64, f64))| (s.0.0 - s.1.0).abs() + (s.0.1 - s.1.1).abs();
    out.sort_by(|a, b| length(b).partial_cmp(&length(a)).unwrap());
    out
}

/// How far from a gate the texts of a flow that leaves it sideways begin: beyond the badges that
/// hang off the corners of a gate (how many items are there, how often one came by).
const BESIDE_GATE: f64 = 20.0;

/// Where the name and the condition of an edge are written when nothing is in the way.
/// Leaving a gate: beside the gate, the name over the line and the condition under it (or both
/// beside a line that leaves upwards or downwards). Elsewhere: beside the middle of the longest
/// stretch of the line.
fn usual_label(g: &Graph, e: &Edge, line: &[(f64, f64)]) -> Vec<(Place, Rect)> {
    let (a, b) = (line[0], line[line.len() - 1]);
    let boxed = |place: Place, size: (f64, f64)| {
        let r = place.rect(size);
        (place, r)
    };
    if !g.node(&e.source).is_some_and(|n| n.role().is_gate()) {
        let Some(size) = label_size(e, f64::MAX) else { return Vec::new() };
        let (p, q) = stretches(line)[0];
        return vec![boxed(beside(p, q, 0.5, false), size)];
    }
    let name = e.name.trim().chars().count() as f64 * FLOW_CHAR + 8.0;
    let condition = e.condition.trim().chars().count() as f64 * CONDITION_CHAR + 8.0;
    let (source_side, target_side) = sides_of(e);
    match source_side {
        "right" | "left" => {
            // A level flow leaves little room before the next node: the condition is cut to it.
            let room = if source_side != target_side { ((b.0 - a.0).abs() - BESIDE_GATE - 1.0).max(54.0) } else { 170.0 };
            let (x, upper, lower) = if source_side == "right" {
                (a.0 + BESIDE_GATE, "bottom-left", "top-left")
            } else {
                (a.0 - BESIDE_GATE, "bottom-right", "top-right")
            };
            let mut out = Vec::new();
            if name > 8.0 {
                out.push(boxed(Place { show: Some("name"), ..Place::at(x, a.1 - 4.0, upper) }, (name, FLOW_LINE)));
            }
            if condition > 8.0 {
                let place = Place { show: Some("condition"), room: Some(room.round()), ..Place::at(x, a.1 + 4.0, lower) };
                out.push(boxed(place, (condition.min(room), CONDITION_LINE)));
            }
            out
        }
        side => {
            let Some(size) = label_size(e, 170.0) else { return Vec::new() };
            let (y, anchor) = if side == "bottom" { (a.1 + 7.0, "top-left") } else { (a.1 - 7.0, "bottom-left") };
            vec![boxed(Place { show: Some("both"), room: Some(170.0), ..Place::at(a.0 + 7.0, y, anchor) }, size)]
        }
    }
}

/// The boxes a text must keep out of because a node is drawn there: every placed node except
/// lanes, and except the frames around `inside` (a text may sit inside the sub-process it belongs to).
fn node_boxes(g: &Graph, inside: &[&str], skip: Option<&str>) -> Vec<Rect> {
    let around: Vec<String> = inside.iter().flat_map(|id| ancestors(g, id)).collect();
    g.nodes
        .iter()
        .filter(|n| n.role() != Role::Container && Some(n.id.as_str()) != skip && !around.contains(&n.id))
        .filter_map(|n| n.position.map(|p| rect(p, n.size())))
        .collect()
}

/// What is drawn of a process beyond its shapes: worked out from the positions, the sizes and the
/// sides of the edges alone, so that the diagram, the BPMN export and the tests all see the same.
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct Drawing {
    /// The line of each edge, by edge id: its corner points from the source side to the target
    /// side. A flow keeps clear of the nodes it has nothing to do with, and of their names.
    pub lines: BTreeMap<String, Vec<[f64; 2]>>,
    /// Where the name and the condition of each labelled edge are written, by edge id: beside
    /// the line, on no line, node or other text.
    pub labels: BTreeMap<String, Vec<Place>>,
    /// Where the name of each event and gate is written, by node id, relative to the upper left
    /// corner of the node: on another side of the shape when a line runs through the usual one.
    pub names: BTreeMap<String, Place>,
    /// By node id and corner (`top-left`, `top-right`, `bottom-left`, `bottom-right`), where the
    /// badges of an event or a gate hang when not in their usual place beside it, because a
    /// flow has no way but through that place: somewhere else around the node, relative to its
    /// upper left corner. A row of badges starts at that point and grows away from its anchor.
    pub badges: BTreeMap<String, BTreeMap<&'static str, Place>>,
    /// By edge id, the points where the line of a flow hops over another flow it crosses, so
    /// that a crossing is not taken for two flows that meet: the diagram draws a small arch
    /// there. Of two flows that cross, the one that runs level at that point hops. The points
    /// lie on the line (`lines`); the line itself is the same with or without them.
    pub hops: BTreeMap<String, Vec<[f64; 2]>>,
    /// The boxes the texts are taken to fill (left, top, right, bottom), for whoever checks the picture.
    #[serde(skip)]
    pub boxes: Vec<(String, Rect)>,
    /// The same boxes by what they belong to: the name of a node by its id, the label of an edge
    /// by its id (all of its texts together). A BPMN export writes them as label bounds.
    #[serde(skip)]
    pub name_boxes: BTreeMap<String, Rect>,
    #[serde(skip)]
    pub label_boxes: BTreeMap<String, Rect>,
}

/// The places over and under their nodes that badges were moved to.
fn badges_inward(g: &Graph, inward: &Inward) -> Vec<Rect> {
    inward.keys().filter_map(|(id, corner)| g.node(id).and_then(|n| wing(n, corner, inward))).collect()
}

/// Works out the picture of a graph: a clear line for every flow, and texts that sit on no line.
/// Nothing is moved and nothing is stored.
pub fn drawing(g: &Graph) -> Drawing {
    let mut out = Drawing::default();
    let titles: Vec<Rect> = title_boxes(g).into_iter().map(|(_, r)| r).collect();
    // The lines keep out of the names and the names out of the lines: until neither moves.
    let mut names = NameSides::new();
    let ways = Ways::default();
    let mut lines = all_lines(g, &names, AGAIN, &Seen::new(&ways));
    for _ in 0..4 {
        let usual_labels: Vec<Rect> = lines.iter().flat_map(|(i, l)| usual_label(g, &g.edges[*i], l)).map(|(_, r)| r).collect();
        let mut picked = NameSides { inward: hang_inward(g, &lines, &names.inward), ..NameSides::new() };
        // A name is not written where badges were moved to.
        let mut taken: Vec<Rect> = badges_inward(g, &picked.inward);
        for n in g.nodes.iter().filter(|n| n.position.is_some() && name_size(n, None).is_some()) {
            let boxes = node_boxes(g, &[n.id.as_str()], Some(&n.id));
            let free = |r: Rect| {
                !lines.iter().any(|(_, l)| through(l, r))
                    && !boxes.iter().chain(&taken).chain(&usual_labels).chain(&titles).any(|b| overlap(*b, r))
            };
            let sides = name_sides(g, n);
            let fits = |spot: Spot| name_on(g, n, spot).is_some_and(|(_, r)| free(r));
            // A boundary event among others, with no room on any side: its name is cut to the
            // room there is beside its flow; with none at all, it steps down under the names
            // of the events to its left.
            let steps = Some(Spot::on("steps")).filter(|_| n.role() == Role::Boundary);
            let spot = sides
                .iter()
                .map(|s| Spot::on(s))
                .find(|s| fits(*s))
                .or_else(|| cut_name(n, &fits))
                .or(steps)
                .unwrap_or(Spot::on(sides[0]));
            taken.extend(name_on(g, n, spot).map(|(_, r)| r));
            picked.insert(n.id.as_str(), spot);
        }
        let settled = picked == names;
        names = picked;
        if settled {
            break;
        }
        lines = all_lines(g, &names, AGAIN, &Seen::new(&ways));
    }
    let mut name_boxes: Vec<Rect> = Vec::new();
    for n in &g.nodes {
        if let Some((place, r)) = names.get(n.id.as_str()).and_then(|spot| name_on(g, n, *spot)) {
            out.names.insert(n.id.clone(), place);
            out.boxes.push((format!("the name of '{}'", n.id), r));
            out.name_boxes.insert(n.id.clone(), r);
            name_boxes.push(r);
        }
    }
    for (id, r) in title_boxes(g) {
        out.boxes.push((format!("the title of '{id}'"), r));
    }
    let flows: Vec<&(usize, Vec<(f64, f64)>)> = lines.iter().filter(|(i, _)| g.edges[*i].is_flow()).collect();
    for (n, (i, a)) in flows.iter().enumerate() {
        for (j, b) in flows.iter().skip(n + 1) {
            for p in conflicts(a, b).1 {
                let runs_level = |line: &[(f64, f64)]| stretches(line).iter().any(|s| level(s) && on_stretch(p, s));
                let over = if runs_level(a) { *i } else { *j };
                out.hops.entry(g.edges[over].id.clone()).or_default().push([p.0.round(), p.1.round()]);
            }
        }
    }
    for ((id, corner), nth) in &names.inward {
        let Some((r, place)) = g.node(id).and_then(|n| badge_places(n, corner).get(*nth).cloned()) else { continue };
        out.badges.entry(id.to_string()).or_default().insert(corner, place);
        out.boxes.push((format!("the badges of '{id}'"), r));
    }
    let mut taken: Vec<Rect> = badges_inward(g, &names.inward);
    for (i, line) in &lines {
        let e = &g.edges[*i];
        out.lines.insert(e.id.clone(), line.iter().map(|p| [p.0.round(), p.1.round()]).collect());
        let Some(size) = label_size(e, f64::MAX) else { continue };
        let boxes = node_boxes(g, &[e.source.as_str(), e.target.as_str()], None);
        let free = |r: Rect| {
            !lines.iter().any(|(_, l)| through(l, r))
                && !boxes.iter().chain(&taken).chain(&name_boxes).chain(&titles).any(|b| overlap(*b, r))
        };
        let mut places = usual_label(g, e, line);
        if !places.iter().all(|(_, r)| free(*r)) {
            // Somewhere else along the line: the longest stretches first, on either side of them.
            let stretches = stretches(line);
            let found = stretches.iter().filter(|(p, q)| (p.0 - q.0).abs() + (p.1 - q.1).abs() >= 24.0).find_map(|(p, q)| {
                [0.5, 0.3, 0.7, 0.15, 0.85]
                    .iter()
                    .flat_map(|along| [beside(*p, *q, *along, false), beside(*p, *q, *along, true)])
                    .find(|place| free(place.rect(size)))
            });
            if let Some(place) = found {
                let r = place.rect(size);
                places = vec![(place, r)];
            } else {
                // Nowhere is there room for all of it: each text is cut to the room it has where
                // it stands (the diagram shows the rest when it is pointed at).
                for (place, r) in places.iter_mut().filter(|(_, r)| !free(*r)) {
                    let (width, height) = (r.2 - r.0, r.3 - r.1);
                    let cut =
                        (1..).map(|n| width - 4.0 * n as f64).take_while(|w| *w >= 30.0).find(|w| free(place.rect((*w, height))));
                    if let Some(width) = cut {
                        place.room = Some(width.floor());
                        *r = place.rect((width, height));
                    }
                }
            }
        }
        for (_, r) in &places {
            taken.push(*r);
            out.boxes.push((format!("the label of {} -> {}", e.source, e.target), *r));
            let all = out.label_boxes.entry(e.id.clone()).or_insert(*r);
            *all = (all.0.min(r.0), all.1.min(r.1), all.2.max(r.2), all.3.max(r.3));
        }
        out.labels.insert(e.id.clone(), places.into_iter().map(|(place, _)| place).collect());
    }
    out
}

/// The line the diagram draws for an edge, as its corner points. None while an end is not placed.
pub fn line_of(g: &Graph, e: &Edge) -> Option<Vec<(f64, f64)>> {
    drawing(g).lines.get(&e.id).map(|line| line.iter().map(|p| (p[0], p[1])).collect())
}

/// The nodes the line of an edge is drawn through: none in a tidy diagram.
pub fn crossed<'g>(g: &'g Graph, e: &Edge) -> Vec<&'g str> {
    let Some(line) = line_of(g, e) else { return Vec::new() };
    obstacles(g, &e.source, &e.target)
        .into_iter()
        .filter(|n| passes_through(&line, n.position.unwrap_or(Position { x: 0.0, y: 0.0 }), n.size()))
        .map(|n| n.id.as_str())
        .collect()
}

// ------------------------------------------------------------ line against line

/// Two lines closer than this, side by side, read as one.
const NEAR: f64 = 5.0;

/// The room a flow leaves around a node it has nothing to do with: what is pinned on the corners
/// of a node (notes, documents, where an item is) hangs this far over its border.
pub const BAND: f64 = 12.0;

type Stretch = ((f64, f64), (f64, f64));

fn level(s: &Stretch) -> bool {
    (s.0.1 - s.1.1).abs() < 0.5
}

/// The stretches over which two right-angled lines run along each other.
fn together(a: &[(f64, f64)], b: &[(f64, f64)]) -> Vec<Stretch> {
    let mut out = Vec::new();
    for p in a.windows(2).map(|w| (w[0], w[1])) {
        for q in b.windows(2).map(|w| (w[0], w[1])) {
            if level(&p) != level(&q) || (p.0 == p.1) || (q.0 == q.1) {
                continue;
            }
            // Along: the coordinate the stretches run in; across: the one they keep.
            let flat = level(&p);
            let along = |c: (f64, f64)| if flat { c.0 } else { c.1 };
            let across = |c: (f64, f64)| if flat { c.1 } else { c.0 };
            if (across(p.0) - across(q.0)).abs() >= NEAR {
                continue;
            }
            let from = along(p.0).min(along(p.1)).max(along(q.0).min(along(q.1)));
            let to = along(p.0).max(along(p.1)).min(along(q.0).max(along(q.1)));
            if to - from > 1.0 {
                let at = across(p.0);
                out.push(if level(&p) { ((from, at), (to, at)) } else { ((at, from), (at, to)) });
            }
        }
    }
    out
}

/// The points where two right-angled lines meet without running along each other.
fn meetings(a: &[(f64, f64)], b: &[(f64, f64)]) -> Vec<(f64, f64)> {
    let mut out = Vec::new();
    for p in a.windows(2).map(|w| (w[0], w[1])) {
        for q in b.windows(2).map(|w| (w[0], w[1])) {
            if level(&p) == level(&q) || (p.0 == p.1) || (q.0 == q.1) {
                continue;
            }
            let (h, v) = if level(&p) { (p, q) } else { (q, p) };
            let (x, y) = (v.0.0, h.0.1);
            if x >= h.0.0.min(h.1.0) - 0.5
                && x <= h.0.0.max(h.1.0) + 0.5
                && y >= v.0.1.min(v.1.1) - 0.5
                && y <= v.0.1.max(v.1.1) + 0.5
            {
                out.push((x, y));
            }
        }
    }
    out
}

fn on_stretch(p: (f64, f64), s: &Stretch) -> bool {
    p.0 >= s.0.0.min(s.1.0) - NEAR
        && p.0 <= s.0.0.max(s.1.0) + NEAR
        && p.1 >= s.0.1.min(s.1.1) - NEAR
        && p.1 <= s.0.1.max(s.1.1) + NEAR
}

/// The ends two lines have in common: flows that leave one node by the same side run out of it
/// as one line, and flows that arrive at one node by the same side run into it as one.
fn common_ends(a: &[(f64, f64)], b: &[(f64, f64)]) -> Vec<(f64, f64)> {
    let near = |p: (f64, f64), q: (f64, f64)| (p.0 - q.0).abs() < 1.0 && (p.1 - q.1).abs() < 1.0;
    let (a0, a1, b0, b1) = (a[0], a[a.len() - 1], b[0], b[b.len() - 1]);
    let mut out = Vec::new();
    if near(a0, b0) {
        out.push(a0);
    }
    if near(a1, b1) {
        out.push(a1);
    }
    out
}

/// How two lines get in each other's way: the stretches they share (beyond the one out of a
/// common start or into a common end), and the points where they cross or touch.
fn conflicts(a: &[(f64, f64)], b: &[(f64, f64)]) -> (Vec<Stretch>, Vec<(f64, f64)>) {
    // Most lines of a large picture come nowhere near each other.
    let bounds = |line: &[(f64, f64)]| {
        line.iter()
            .fold((f64::MAX, f64::MAX, f64::MIN, f64::MIN), |r, p| (r.0.min(p.0), r.1.min(p.1), r.2.max(p.0), r.3.max(p.1)))
    };
    if !overlap(grow(bounds(a), NEAR + 1.0), bounds(b)) {
        return (Vec::new(), Vec::new());
    }
    let ends = common_ends(a, b);
    let (allowed, shared): (Vec<Stretch>, Vec<Stretch>) =
        together(a, b).into_iter().partition(|s| ends.iter().any(|e| on_stretch(*e, s)));
    let crossings = meetings(a, b)
        .into_iter()
        .filter(|p| !ends.iter().any(|e| (p.0 - e.0).abs() < NEAR && (p.1 - e.1).abs() < NEAR))
        .filter(|p| !allowed.iter().chain(&shared).any(|s| on_stretch(*p, s)))
        .collect();
    (shared, crossings)
}

fn flow_lines<'g>(g: &'g Graph, picture: &Drawing) -> Vec<(&'g Edge, Vec<(f64, f64)>)> {
    g.edges
        .iter()
        .filter(|e| e.is_flow())
        .filter_map(|e| picture.lines.get(&e.id).map(|l| (e, l.iter().map(|p| (p[0], p[1])).collect())))
        .collect()
}

/// The flows that cross in the picture of a process, in words. A diagram cannot always be drawn
/// without: the layout crosses two flows only where there is no way around.
pub fn crossings(g: &Graph) -> Vec<String> {
    let lines = flow_lines(g, &drawing(g));
    let mut out = Vec::new();
    for (i, (e, a)) in lines.iter().enumerate() {
        for (f, b) in lines.iter().skip(i + 1) {
            for p in conflicts(a, b).1 {
                out.push(format!("{} -> {} crosses {} -> {} at {}, {}", e.source, e.target, f.source, f.target, p.0, p.1));
            }
        }
    }
    out
}

/// What is not tidy in the picture of a process, in words: a flow drawn through a node it has
/// nothing to do with (or along its border, where its badges hang) or back through its own, a
/// flow drawn through a text, a text on a node, two texts on each other, two flows drawn as one
/// line. Empty for a diagram the layout could make tidy.
pub fn untidy(g: &Graph) -> Vec<String> {
    let picture = drawing(g);
    let mut out = Vec::new();
    let lines = flow_lines(g, &picture);
    for (i, (e, a)) in lines.iter().enumerate() {
        for (f, b) in lines.iter().skip(i + 1) {
            if !conflicts(a, b).0.is_empty() {
                out.push(format!("{} -> {} and {} -> {} are drawn as one line", e.source, e.target, f.source, f.target));
            }
        }
    }
    for e in &g.edges {
        let Some(line) = picture.lines.get(&e.id) else { continue };
        let line: Vec<(f64, f64)> = line.iter().map(|p| (p[0], p[1])).collect();
        let name = format!("{} -> {}", e.source, e.target);
        if line.windows(2).any(|w| (w[0].0 - w[1].0).abs() > 0.5 && (w[0].1 - w[1].1).abs() > 0.5) {
            out.push(format!("{name} is not right-angled"));
        }
        if !e.is_flow() {
            continue;
        }
        for n in obstacles(g, &e.source, &e.target) {
            let Some(p) = n.position else { continue };
            let r = rect(p, n.size());
            if passes_through(&line, p, n.size()) {
                out.push(format!("{name} runs through '{}'", n.id));
            } else if !hosts(g, e, n) && through(&line, (r.0 - BAND + 0.5, r.1 - BAND + 0.5, r.2 + BAND - 0.5, r.3 + BAND - 0.5))
            {
                out.push(format!("{name} runs along the border of '{}'", n.id));
            }
        }
        if let Some((s, t)) = ends(g, e).filter(|_| e.source != e.target)
            && (passes_through(&line, s.0, s.1) || passes_through(&line, t.0, t.1))
        {
            out.push(format!("{name} runs back through its own node"));
        }
        for (text, r) in &picture.boxes {
            if through(&line, *r) {
                out.push(format!("{name} runs through {text}"));
            }
        }
    }
    for (i, (text, r)) in picture.boxes.iter().enumerate() {
        for (other, q) in picture.boxes.iter().skip(i + 1) {
            // The name and the condition beside a gate are two boxes of one label.
            if text != other && overlap(*r, *q) {
                out.push(format!("{text} sits on {other}"));
            }
        }
    }
    out
}

/// Picks the node sides an edge attaches to. Backward edges (rework loops) run underneath. When
/// the usual line would be drawn through another node (a sub-process frame beside the path, an
/// action in between), the sides that give a line clear of it are taken instead, or the line is
/// sent around it (`data.detour`).
/// What is drawn in the end is worked out by `drawing`, which leads every flow around what is in
/// its way whatever its sides are.
pub fn assign_handles(g: &mut Graph, force: bool) {
    let centers: HashMap<String, Position> = g.nodes.iter().map(|n| (n.id.clone(), n.center())).collect();
    // The names are where they usually are while the sides are picked.
    let ways = Ways::default();
    let seen = Seen::new(&ways);
    let mut picked: Vec<(usize, &'static str, &'static str, Option<Option<f64>>)> = Vec::new();
    for (i, e) in g.edges.iter().enumerate() {
        if !force && e.source_handle.is_some() && e.target_handle.is_some() {
            continue;
        }
        let (Some(s), Some(t)) = (centers.get(&e.source), centers.get(&e.target)) else { continue };
        let (dx, dy) = (t.x - s.x, t.y - s.y);
        let usual: (&'static str, &'static str) = if e.source == e.target {
            ("right", "top")
        } else if dx >= 40.0 {
            // Forward: straight when level, otherwise leave vertically and arrive from the left.
            if dy.abs() < 40.0 {
                ("right", "left")
            } else if dy > 0.0 {
                ("bottom", "left")
            } else {
                ("top", "left")
            }
        } else if dx.abs() < 40.0 {
            if dy > 0.0 { ("bottom", "top") } else { ("top", "bottom") }
        } else if dy > 100.0 {
            ("bottom", "right")
        } else {
            ("bottom", "bottom")
        };
        // What leaves a boundary event leaves it away from its action.
        let usual = outward(g, e).map_or(usual, |side| (side, usual.1));
        // Only a flow whose two sides are both free to choose is led around what is in its way;
        // an association to a note may cross what it likes.
        let free = force || (e.source_handle.is_none() && e.target_handle.is_none());
        if free && e.source != e.target && e.is_flow() {
            let (sides, detour) = clear_sides(g, e, usual, &seen);
            picked.push((i, sides.0, sides.1, Some(detour)));
        } else {
            picked.push((i, usual.0, usual.1, None));
        }
    }
    let mut free: Vec<usize> = Vec::new();
    for (i, sh, th, detour) in picked {
        let e = &mut g.edges[i];
        if force || e.source_handle.is_none() {
            e.source_handle = Some(sh.into());
        }
        if force || e.target_handle.is_none() {
            e.target_handle = Some(th.into());
        }
        match detour {
            Some(Some(d)) => {
                e.data.insert(DETOUR.into(), serde_json::json!(d));
                free.push(i);
            }
            Some(None) => {
                e.data.remove(DETOUR);
                free.push(i);
            }
            None => {}
        }
    }
    untangle(g, &free, AGAIN, &seen);
}

/// What is wrong with one line among the others: how many times it runs through something or
/// along another line, and how many times it crosses one.
fn trouble_of(
    g: &Graph,
    names: &NameSides,
    i: usize,
    line: &[(f64, f64)],
    others: &[(usize, Vec<(f64, f64)>)],
    seen: &Seen,
) -> (usize, usize) {
    let e = &g.edges[i];
    let mut hard = seen.walls(g, e, names).iter().filter(|w| w.hit(line)).count();
    if let Some((s, t)) = ends(g, e).filter(|_| e.source != e.target) {
        hard += [s, t].iter().filter(|(p, size)| passes_through(line, *p, *size)).count();
    }
    let mut crossed = 0;
    for (_, other) in others.iter().filter(|(j, _)| *j != i) {
        let (shared, crossing) = conflicts(line, other);
        hard += shared.len();
        crossed += crossing.len();
    }
    (hard, crossed)
}

/// What is wrong with the lines of the flows of a graph, all in all, and which edges (by index)
/// have a part in it.
fn trouble(g: &Graph, names: &NameSides, lines: &[(usize, Vec<(f64, f64)>)], seen: &Seen) -> ((usize, usize), Vec<usize>) {
    let (mut hard, mut crossed) = (0, 0);
    let mut part = Vec::new();
    for (i, line) in lines {
        let (h, c) = trouble_of(g, names, *i, line, lines, seen);
        // What two lines do to each other is counted at both.
        let own = trouble_of(g, names, *i, line, &[], seen).0;
        hard += own * 2 + (h - own);
        crossed += c;
        if (h, c) != (0, 0) {
            part.push(*i);
        }
    }
    ((hard / 2, crossed / 2), part)
}

/// How many flows the search for better sides looks at: it is a finishing touch, not a search
/// for the best picture there is.
const UNTANGLED: usize = 16;

/// Where the lines of the flows whose sides were just picked get in each other's way, or cannot
/// be led clear of a node, tries their other sides and keeps what leaves less wrong: first
/// fewer lines through something or along each other, then fewer crossings.
fn untangle(g: &mut Graph, free: &[usize], again: usize, seen: &Seen) {
    if free.is_empty() {
        return;
    }
    let names = NameSides::new();
    let flows = |g: &Graph| -> Vec<(usize, Vec<(f64, f64)>)> {
        all_lines(g, &names, again, seen).into_iter().filter(|(i, _)| g.edges[*i].is_flow()).collect()
    };
    let mut lines = flows(g);
    let (mut now, part) = trouble(g, &names, &lines, seen);
    let mut changed: Vec<(usize, Edge)> = Vec::new();
    for i in free.iter().copied().filter(|i| part.contains(i)).take(UNTANGLED) {
        if now == (0, 0) {
            break;
        }
        if g.edges[i].source == g.edges[i].target {
            continue;
        }
        let Some((s, t)) = ends(g, &g.edges[i]) else { continue };
        let Some(line) = lines.iter().find(|(j, _)| *j == i).map(|(_, l)| l.clone()) else { continue };
        let others: Vec<(usize, Vec<(f64, f64)>)> = lines.iter().filter(|(j, _)| *j != i).cloned().collect();
        let kept = g.edges[i].clone();
        // Each other pair of sides, with the line led past the others as they are drawn now.
        let mut best = (trouble_of(g, &names, i, &line, &others, seen), None);
        let leaves = outward(g, &kept);
        for sides in [("right", "left")].iter().chain(OTHER_SIDES) {
            if (Some(sides.0), Some(sides.1)) == (kept.source_handle.as_deref(), kept.target_handle.as_deref())
                || leaves.is_some_and(|side| side != sides.0)
                || !faces(side_point(s.0, s.1, sides.0), side_point(t.0, t.1, sides.1), *sides)
            {
                continue;
            }
            let e = &mut g.edges[i];
            (e.source_handle, e.target_handle) = (Some(sides.0.into()), Some(sides.1.into()));
            e.data.remove(DETOUR);
            if let Some(line) = line_for(g, &g.edges[i], &names, &others, seen) {
                let found = trouble_of(g, &names, i, &line, &others, seen);
                if found < best.0 {
                    best = (found, Some(*sides));
                }
            }
        }
        g.edges[i] = kept.clone();
        let Some(sides) = best.1 else { continue };
        // Kept only when the picture as a whole is better for it.
        let e = &mut g.edges[i];
        (e.source_handle, e.target_handle) = (Some(sides.0.into()), Some(sides.1.into()));
        e.data.remove(DETOUR);
        let again = flows(g);
        let (found, _) = trouble(g, &names, &again, seen);
        if found < now {
            (now, lines) = (found, again);
            changed.push((i, kept));
        } else {
            g.edges[i] = kept;
        }
    }
    // A flow that gave way to another which then went elsewhere itself has no reason left to:
    // it gets its usual sides back where the picture is no worse for it.
    for (i, usual) in changed {
        let other = std::mem::replace(&mut g.edges[i], usual);
        let again = flows(g);
        let (found, _) = trouble(g, &names, &again, seen);
        if found <= now {
            now = found;
        } else {
            g.edges[i] = other;
        }
    }
}

/// Recomputes every position and edge side from the structure alone.
pub fn auto_layout(g: &mut Graph) {
    let holders = scopes(g);
    for n in g.nodes.iter_mut() {
        n.position = None;
        if holders.contains(&n.id) {
            n.size = None; // a sub-process is sized again around its inner steps
        }
    }
    place_missing(g);
    assign_handles(g, true);
}
