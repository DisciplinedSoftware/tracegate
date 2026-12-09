//! Automatic placement, so a process written as code (or built through the
//! API/MCP without coordinates) still renders as a readable diagram.

use std::collections::HashMap;

use std::collections::BTreeMap;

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
    let mut row: HashMap<&str, usize> = HashMap::new();
    for column in columns.iter_mut() {
        // Order by the row of the predecessors, then by the order of the flows that lead here.
        let mut keyed: Vec<(f64, (bool, usize), usize, &str)> = column
            .iter()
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
        let mut next = 0;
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
    Position { x: host.x + host_size.width - 50.0 - 44.0 * nth as f64, y: host.y + host_size.height - 18.0 }
}

/// Positions for every flow node and artifact, and sizes for the sub-processes that hold inner steps.
fn layered(g: &Graph) -> (HashMap<String, Position>, HashMap<String, Size>) {
    // Inner steps first: a sub-process is as large as what it holds.
    let mut sizes: HashMap<String, Size> = HashMap::new();
    let mut inner: HashMap<String, HashMap<String, Position>> = HashMap::new();
    for scope in scopes(g) {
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
        sizes.insert(scope.clone(), Size { width: x1 - x0 + 2.0 * PAD, height: y1 - y0 + PAD_TOP + PAD });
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
    let mut seats: HashMap<&str, usize> = HashMap::new();
    for b in g.nodes.iter().filter(|n| n.role() == Role::Boundary) {
        let Some(host) = b.attached_to.as_deref().and_then(|h| g.node(h)) else { continue };
        let Some(at) = pos.get(&host.id).copied() else { continue };
        let seat = seats.entry(host.id.as_str()).or_insert(0);
        pos.insert(b.id.clone(), on_border(at, sizes.get(&host.id).copied().unwrap_or(host.size()), *seat));
        *seat += 1;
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
        for n in g.nodes.iter_mut() {
            if let Some(size) = sizes.get(&n.id) {
                n.size.get_or_insert(*size);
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
    const INSET: f64 = 3.0;
    through(line, (p.x + INSET, p.y + INSET, p.x + s.width - INSET, p.y + s.height - INSET))
}

type Block = (Position, Size);

fn block(r: Rect) -> Block {
    (Position { x: r.0, y: r.1 }, Size { width: r.2 - r.0, height: r.3 - r.1 })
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

/// The nodes a flow between `source` and `target` should keep out of: every placed flow node except
/// the two ends, what they sit inside, what sits inside them, and the boundary events on them.
fn obstacles<'g>(g: &'g Graph, source: &str, target: &str) -> Vec<&'g Node> {
    let around: Vec<String> = [source, target].iter().flat_map(|id| ancestors(g, id)).collect();
    g.nodes
        .iter()
        .filter(|n| n.role().is_flow() && n.position.is_some())
        .filter(|n| n.id != source && n.id != target && !around.contains(&n.id))
        .filter(|n| !ancestors(g, &n.id).iter().any(|a| a == source || a == target))
        .filter(|n| !n.attached_to.as_deref().is_some_and(|host| host == source || host == target))
        .collect()
}

/// What a flow between `source` and `target` keeps out of: the nodes it has nothing to do with,
/// and their names where those are written beside the shape (on the sides given, else the usual one).
fn blocks(g: &Graph, source: &str, target: &str, sides: &NameSides) -> Vec<Block> {
    let mut out = Vec::new();
    for n in obstacles(g, source, target) {
        let Some(p) = n.position else { continue };
        out.push((p, n.size()));
        if let Some((_, name)) = name_on(g, n, sides.get(n.id.as_str()).copied().unwrap_or(name_sides(n)[0])) {
            out.push(block(name));
        }
    }
    out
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

/// Room between a line that runs around a node and that node.
const CLEAR: f64 = 30.0;

/// How far out a line under (`below`) or over the two ends could run to pass just beyond each of
/// the nodes that lie between them, nearest first.
fn detours(s: Block, t: Block, below: bool, blocks: &[Block]) -> Vec<f64> {
    let side = if below { "bottom" } else { "top" };
    let (a, b) = (side_point(s.0, s.1, side), side_point(t.0, t.1, side));
    let (x0, x1) = (a.0.min(b.0), a.0.max(b.0));
    let mut out: Vec<f64> = blocks
        .iter()
        .filter(|(p, size)| p.x < x1 && p.x + size.width > x0)
        .map(|(p, size)| if below { p.y + size.height + CLEAR - a.1.max(b.1) } else { a.1.min(b.1) - (p.y - CLEAR) })
        .filter(|d| *d > usual_detour(a, b))
        .map(f64::round)
        .collect();
    out.sort_by(|p, q| p.partial_cmp(q).unwrap());
    out.dedup();
    out.truncate(12);
    out
}

/// The sides, and for a line around something how far out it runs, that take a flow from one
/// node to the other through as few other nodes as possible. The usual sides win when they are clear.
fn clear_sides(g: &Graph, e: &Edge, usual: (&'static str, &'static str)) -> ((&'static str, &'static str), Option<f64>) {
    let Some((s, t)) = ends(g, e) else { return (usual, None) };
    let blocks = blocks(g, &e.source, &e.target, &NameSides::new());
    let through = |sides: (&str, &str), detour: Option<f64>| {
        let line = route(s, t, sides.0, sides.1, detour);
        blocks.iter().filter(|(p, size)| passes_through(&line, *p, *size)).count()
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
    // First another pair of sides, then a line that runs around what lies in between.
    for other in OTHER_SIDES.iter().filter(|o| **o != usual) {
        let (a, b) = (side_point(s.0, s.1, other.0), side_point(t.0, t.1, other.1));
        if faces(a, b, *other) && consider(*other, None) {
            return (best.1, best.2);
        }
    }
    for (sides, below) in [(("bottom", "bottom"), true), (("top", "top"), false)] {
        for detour in detours(s, t, below, &blocks) {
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

/// A right-angled line from one node side to another that keeps `margin` away from every block and
/// from the two nodes themselves, with as few corners and as little length as that allows: the
/// shortest way over the grid of lines that pass `pass` beside each box. None when there is no
/// such way (a side that is walled in).
fn way_around(s: Block, t: Block, sides: (&str, &str), blocks: &[Block], margin: f64, pass: f64) -> Option<Vec<(f64, f64)>> {
    use std::cmp::Reverse;
    use std::collections::BinaryHeap;
    const STUB: f64 = 20.0;
    const BEND: u64 = 500;
    let (a, b) = (side_point(s.0, s.1, sides.0), side_point(t.0, t.1, sides.1));
    let (da, db) = (normal(sides.0), normal(sides.1));
    let a1 = (a.0 + da.0 * STUB, a.1 + da.1 * STUB);
    let b1 = (b.0 + db.0 * STUB, b.1 + db.1 * STUB);
    let boxes: Vec<Rect> = blocks.iter().chain([&s, &t]).map(|(p, size)| rect(*p, *size)).collect();
    let walls: Vec<Rect> = boxes.iter().map(|r| (r.0 - margin, r.1 - margin, r.2 + margin, r.3 + margin)).collect();
    let inside = |p: (f64, f64)| walls.iter().any(|w| p.0 > w.0 && p.0 < w.2 && p.1 > w.1 && p.1 < w.3);
    if inside(a1) || inside(b1) {
        return None;
    }
    let (mut xs, mut ys) = (vec![a1.0, b1.0], vec![a1.1, b1.1]);
    for r in &boxes {
        xs.extend([r.0 - pass, r.2 + pass]);
        ys.extend([r.1 - pass, r.3 + pass]);
    }
    for v in [&mut xs, &mut ys] {
        v.sort_by(|p, q| p.partial_cmp(q).unwrap());
        v.dedup_by(|p, q| (*p - *q).abs() < 0.5);
    }
    let index = |v: &[f64], at: f64| v.iter().position(|x| (*x - at).abs() < 0.5);
    let (nx, ny) = (xs.len(), ys.len());
    let start = (index(&xs, a1.0)?, index(&ys, a1.1)?);
    let goal = (index(&xs, b1.0)?, index(&ys, b1.1)?);
    let blocked = |p: (f64, f64), q: (f64, f64)| {
        let (x0, x1, y0, y1) = (p.0.min(q.0), p.0.max(q.0), p.1.min(q.1), p.1.max(q.1));
        walls.iter().any(|w| x0 < w.2 && x1 > w.0 && y0 < w.3 && y1 > w.1)
    };
    // Directions: right, down, left, up.
    const STEP: [(i64, i64); 4] = [(1, 0), (0, 1), (-1, 0), (0, -1)];
    let dir_of = |d: (f64, f64)| STEP.iter().position(|s| (s.0 as f64, s.1 as f64) == d).unwrap_or(0);
    let state = |ix: usize, iy: usize, dir: usize| (ix * ny + iy) * 4 + dir;
    let mut best = vec![u64::MAX; nx * ny * 4];
    let mut from = vec![usize::MAX; nx * ny * 4];
    let first = state(start.0, start.1, dir_of(da));
    best[first] = 0;
    let mut heap = BinaryHeap::from([Reverse((0u64, first))]);
    // The line arrives against the way the target side faces.
    let arriving = (dir_of(db) + 2) % 4;
    let mut end = None;
    while let Some(Reverse((cost, at))) = heap.pop() {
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
                    heap.push(Reverse((cost + turn, to)));
                }
                continue;
            }
            let (jx, jy) = (ix as i64 + step.0, iy as i64 + step.1);
            if jx < 0 || jy < 0 || jx >= nx as i64 || jy >= ny as i64 {
                continue;
            }
            let (jx, jy) = (jx as usize, jy as usize);
            let (p, q) = ((xs[ix], ys[iy]), (xs[jx], ys[jy]));
            if blocked(p, q) {
                continue;
            }
            let length = (((q.0 - p.0).abs() + (q.1 - p.1).abs()) * 10.0).round() as u64;
            let to = state(jx, jy, next);
            if cost + length + turn < best[to] {
                best[to] = cost + length + turn;
                from[to] = at;
                heap.push(Reverse((cost + length + turn, to)));
            }
        }
    }
    let mut pts = vec![b, b1];
    let mut at = end?;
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
            let straight =
                ((l.0 - m.0).abs() < 0.5 && (m.0 - p.0).abs() < 0.5) || ((l.1 - m.1).abs() < 0.5 && (m.1 - p.1).abs() < 0.5);
            if !straight {
                break;
            }
            corners.pop();
        }
        corners.push(p);
    }
    Some(corners)
}

/// Whether a line of the usual shape between these sides is one to draw: it leaves and arrives
/// the way its sides face and runs through neither a block nor its own two nodes.
fn tidy_line(line: &[(f64, f64)], s: Block, t: Block, sides: (&str, &str), blocks: &[Block]) -> bool {
    faces(line[0], line[line.len() - 1], sides) && !blocks.iter().chain([&s, &t]).any(|(p, size)| passes_through(line, *p, *size))
}

/// The line of one edge, keeping its two sides: of the usual shape where that is clear of the
/// nodes the edge has nothing to do with (with the detour the edge keeps, if that is clear), else
/// further out, else around whatever is in the way. Connections that are not flows (message flows,
/// associations) may cross what they like, but get a line around their own two nodes when their
/// sides do not face each other.
fn line_for(g: &Graph, e: &Edge, names: &NameSides) -> Option<Vec<(f64, f64)>> {
    let (s, t) = ends(g, e)?;
    let sides = sides_of(e);
    let flow = e.is_flow();
    let blocks = if flow { blocks(g, &e.source, &e.target, names) } else { Vec::new() };
    let kept = e.data.get(DETOUR).and_then(Value::as_f64).filter(|d| *d > 0.0);
    let usual = |detour: Option<f64>| route(s, t, sides.0, sides.1, detour);
    if e.source != e.target {
        for detour in [kept, None] {
            let line = usual(detour);
            if tidy_line(&line, s, t, sides, &blocks) {
                return Some(line);
            }
        }
        if flow && sides.0 == sides.1 && matches!(sides.0, "bottom" | "top") {
            let further = detours(s, t, sides.0 == "bottom", &blocks).into_iter().map(|d| usual(Some(d)));
            if let Some(line) = further.into_iter().find(|line| tidy_line(line, s, t, sides, &blocks)) {
                return Some(line);
            }
        }
    }
    way_around(s, t, sides, &blocks, 12.0, 20.0)
        .or_else(|| way_around(s, t, sides, &blocks, 4.0, 8.0))
        .or_else(|| Some(usual(kept)))
}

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
    /// The label of an edge: the room it has, in pixels; longer text is cut.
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

/// The side of its shape the name of each node is written on, by node id; the usual one when absent.
type NameSides<'g> = HashMap<&'g str, &'static str>;

/// The sides the name of a node can be written on, the usual one first.
fn name_sides(n: &Node) -> &'static [&'static str] {
    match n.role() {
        Role::Boundary => &["bottom", "bottom-right", "bottom-left", "right", "left"],
        r if r.is_gate() => &["top", "bottom", "top-right", "top-left", "bottom-right", "bottom-left", "right", "left"],
        _ => &["bottom", "top", "bottom-right", "bottom-left", "top-right", "top-left", "right", "left"],
    }
}

/// How many characters the diagram writes under the name of an event to say what it is about:
/// "after 10m", "message 'paid'", "error DISK", "signal ping, timer PT5S". Nothing for an event
/// without a type, and for cancel, terminate and compensation events.
fn note_length(n: &Node) -> usize {
    let length = |key: &str| n.data_str(key).chars().count();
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
/// None for a node that carries its name inside, or has nothing to say.
fn name_size(n: &Node) -> Option<(f64, f64)> {
    let event = matches!(n.role(), Role::Start | Role::End | Role::Event | Role::Boundary);
    if !event && !n.role().is_gate() {
        return None;
    }
    let boundary = n.role() == Role::Boundary;
    let room = if boundary { 96.0 } else { 130.0 };
    let (char_width, line) = if boundary { (NAME_CHAR * 10.5 / 11.5, NOTE_LINE) } else { (NAME_CHAR, NAME_LINE) };
    let name = n.name.trim().chars().count() as f64 * char_width;
    // An event with a type says what it is about under its name.
    let note = if event { note_length(n) as f64 * NOTE_CHAR } else { 0.0 };
    if name == 0.0 && note == 0.0 {
        return None;
    }
    let (lines, note_lines) = ((name / room).ceil(), (note / room).ceil());
    let width = if lines > 1.0 || note_lines > 1.0 { room } else { name.max(note) + 2.0 };
    Some((width, lines * line + note_lines * NOTE_LINE))
}

/// Where the name of a node is written when it sits on `side` of its shape: relative to the
/// upper left corner of the node, and the box it takes on the diagram.
fn name_on(g: &Graph, n: &Node, side: &str) -> Option<(Place, Rect)> {
    let size = name_size(n)?;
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
        _ if boundary => {
            // Boundary events on one action sit close together: their names step down so that they stay readable.
            let before = g
                .nodes
                .iter()
                .filter(|b| b.role() == Role::Boundary && b.attached_to == n.attached_to && b.id != n.id)
                .filter(|b| b.position.is_some_and(|q| q.x < p.x))
                .count();
            Place::at(w / 2.0, h + 2.0 + 25.0 * before as f64, "top")
        }
        _ => Place::at(w / 2.0, h + 5.0, "top"),
    };
    let on_diagram = Place { x: p.x + place.x, y: p.y + place.y, ..place.clone() };
    Some((place, on_diagram.rect(size)))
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
            let room = if source_side != target_side { ((b.0 - a.0).abs() - 10.0).max(54.0) } else { 170.0 };
            let (x, upper, lower) = if source_side == "right" {
                (a.0 + 9.0, "bottom-left", "top-left")
            } else {
                (a.0 - 9.0, "bottom-right", "top-right")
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

/// Works out the picture of a graph: a clear line for every flow, and texts that sit on no line.
/// Nothing is moved and nothing is stored.
pub fn drawing(g: &Graph) -> Drawing {
    let mut out = Drawing::default();
    let all_lines = |names: &NameSides| -> Vec<(usize, Vec<(f64, f64)>)> {
        g.edges.iter().enumerate().filter_map(|(i, e)| line_for(g, e, names).map(|l| (i, l))).collect()
    };
    // The lines keep out of the names and the names out of the lines: until neither moves.
    let mut names = NameSides::new();
    let mut lines = all_lines(&names);
    for _ in 0..4 {
        let usual_labels: Vec<Rect> = lines.iter().flat_map(|(i, l)| usual_label(g, &g.edges[*i], l)).map(|(_, r)| r).collect();
        let mut taken: Vec<Rect> = Vec::new();
        let mut picked = NameSides::new();
        for n in g.nodes.iter().filter(|n| n.position.is_some() && name_size(n).is_some()) {
            let boxes = node_boxes(g, &[n.id.as_str()], Some(&n.id));
            let free = |r: Rect| {
                !lines.iter().any(|(_, l)| through(l, r))
                    && !boxes.iter().chain(&taken).chain(&usual_labels).any(|b| overlap(*b, r))
            };
            let sides = name_sides(n);
            let side = sides.iter().copied().find(|s| name_on(g, n, s).is_some_and(|(_, r)| free(r))).unwrap_or(sides[0]);
            taken.extend(name_on(g, n, side).map(|(_, r)| r));
            picked.insert(n.id.as_str(), side);
        }
        let settled = picked == names;
        names = picked;
        if settled {
            break;
        }
        lines = all_lines(&names);
    }
    let mut name_boxes: Vec<Rect> = Vec::new();
    for n in &g.nodes {
        if let Some((place, r)) = names.get(n.id.as_str()).and_then(|side| name_on(g, n, side)) {
            out.names.insert(n.id.clone(), place);
            out.boxes.push((format!("the name of '{}'", n.id), r));
            out.name_boxes.insert(n.id.clone(), r);
            name_boxes.push(r);
        }
    }
    let mut taken: Vec<Rect> = Vec::new();
    for (i, line) in &lines {
        let e = &g.edges[*i];
        out.lines.insert(e.id.clone(), line.iter().map(|p| [p.0.round(), p.1.round()]).collect());
        let Some(size) = label_size(e, f64::MAX) else { continue };
        let boxes = node_boxes(g, &[e.source.as_str(), e.target.as_str()], None);
        let free = |r: Rect| {
            !lines.iter().any(|(_, l)| through(l, r)) && !boxes.iter().chain(&taken).chain(&name_boxes).any(|b| overlap(*b, r))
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

/// What is not tidy in the picture of a process, in words: a flow drawn through a node it has
/// nothing to do with or back through its own, a flow drawn through a text, a text on a node,
/// two texts on each other. Empty for a diagram the layout could make tidy.
pub fn untidy(g: &Graph) -> Vec<String> {
    let picture = drawing(g);
    let mut out = Vec::new();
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
            if n.position.is_some_and(|p| passes_through(&line, p, n.size())) {
                out.push(format!("{name} runs through '{}'", n.id));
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
        // Only a flow whose two sides are both free to choose is led around what is in its way;
        // an association to a note may cross what it likes.
        let free = force || (e.source_handle.is_none() && e.target_handle.is_none());
        if free && e.source != e.target && e.is_flow() {
            let (sides, detour) = clear_sides(g, e, usual);
            picked.push((i, sides.0, sides.1, Some(detour)));
        } else {
            picked.push((i, usual.0, usual.1, None));
        }
    }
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
            }
            Some(None) => {
                e.data.remove(DETOUR);
            }
            None => {}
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
