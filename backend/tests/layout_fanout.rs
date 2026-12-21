//! Automatic layout of a large process: sub-processes whose gate fans out to many tasks that
//! all lead to a second gate, which loops back to the first. Importing and drawing such a
//! process takes a time that grows with what is around each flow, not with the whole picture
//! many times over. On its own because it is the slow one among the layout tests.

use std::time::{Duration, Instant};

use serde_json::{Value, json};
use tracegate::layout::{crossings, untidy};
use tracegate::model::Graph;

/// Four sub-processes, each with a start, a gate `b` that fans out to `count` tasks (and leads
/// to the end), and a gate `c` that all the tasks lead to and that loops back to `b`. Nothing
/// is placed and no flow has its sides: the layout does it all.
fn fan_out(count: usize) -> Value {
    let (mut nodes, mut edges) = (Vec::new(), Vec::new());
    let mut node = |id: &str, kind: &str, parent: Option<&str>| {
        let mut n = json!({ "id": id, "name": id, "kind": format!("bpmn:{kind}") });
        if let Some(parent) = parent {
            n["parent"] = json!(parent);
        }
        nodes.push(n);
    };
    let mut edge = |source: &str, target: &str| {
        edges.push(json!({ "source": source, "target": target, "name": format!("{source}_{target}") }));
    };
    node("start", "startEvent", None);
    node("choose", "exclusiveGateway", None);
    node("end", "endEvent", None);
    edge("start", "choose");
    for j in 0..4 {
        let frame = format!("frame{j}");
        node(&frame, "subProcess", None);
        edge("choose", &frame);
        edge(&frame, "end");
        let (a, b, c, d) = (format!("a{j}"), format!("b{j}"), format!("c{j}"), format!("d{j}"));
        node(&a, "startEvent", Some(&frame));
        node(&b, "exclusiveGateway", Some(&frame));
        node(&c, "exclusiveGateway", Some(&frame));
        node(&d, "endEvent", Some(&frame));
        edge(&a, &b);
        edge(&b, &d);
        edge(&c, &b);
        for i in 0..count {
            let task = format!("task{j}_{i}");
            node(&task, "task", Some(&frame));
            edge(&b, &task);
            edge(&task, &c);
        }
    }
    json!({ "name": "Fan-out", "nodes": nodes, "edges": edges })
}

/// Imports the process and asks for its drawing, as the diagram does: the stored graph, its
/// drawing, and how long the two took.
fn imported_and_drawn(count: usize) -> (Graph, Value, Duration) {
    let app = tracegate::db::App::temporary().unwrap();
    let source = fan_out(count).to_string();
    let started = Instant::now();
    let p = app.run("process_create", json!({ "source": source, "format": "json" }), "cli").unwrap();
    let drawn = app.run("process_drawing", json!({ "process_id": p["id"] }), "cli").unwrap();
    let took = started.elapsed();
    (serde_json::from_value(p["graph"].clone()).unwrap(), drawn, took)
}

/// Every edge has a right-angled line from a side of its source to a side of its target, and
/// no flow is drawn through a node it has nothing to do with.
fn every_edge_is_drawn(g: &Graph, drawn: &Value, name: &str) {
    let box_of = |id: &str| {
        let n = g.node(id).unwrap();
        let (p, s) = (n.position.unwrap(), n.size());
        (p.x, p.y, p.x + s.width, p.y + s.height)
    };
    let on_border = |p: (f64, f64), r: (f64, f64, f64, f64)| {
        let within = p.0 >= r.0 - 1.0 && p.0 <= r.2 + 1.0 && p.1 >= r.1 - 1.0 && p.1 <= r.3 + 1.0;
        let on_side = [(p.0 - r.0), (p.0 - r.2), (p.1 - r.1), (p.1 - r.3)].iter().any(|d| d.abs() <= 1.0);
        within && on_side
    };
    assert_eq!(drawn["lines"].as_object().unwrap().len(), g.edges.len(), "{name}: every edge has its line");
    for e in &g.edges {
        let flow = format!("{name}: {} -> {}", e.source, e.target);
        let line: Vec<(f64, f64)> = drawn["lines"][&e.id]
            .as_array()
            .unwrap_or_else(|| panic!("{flow} has no line"))
            .iter()
            .map(|p| (p[0].as_f64().unwrap(), p[1].as_f64().unwrap()))
            .collect();
        assert!(line.len() >= 2, "{flow}: {line:?}");
        assert!(on_border(line[0], box_of(&e.source)), "{flow} leaves its source: {line:?}");
        assert!(on_border(line[line.len() - 1], box_of(&e.target)), "{flow} arrives at its target: {line:?}");
        for w in line.windows(2) {
            assert!((w[0].0 - w[1].0).abs() < 0.5 || (w[0].1 - w[1].1).abs() < 0.5, "{flow} is right-angled: {line:?}");
            assert!((w[0].0 - w[1].0).abs() + (w[0].1 - w[1].1).abs() > 0.5, "{flow} has no stretch of no length: {line:?}");
        }
        // Not through a node it has nothing to do with: every node but its two ends and the frames around them.
        let around: Vec<&str> = [&e.source, &e.target].iter().filter_map(|id| g.node(id).unwrap().parent.as_deref()).collect();
        for n in g.nodes.iter().filter(|n| n.id != e.source && n.id != e.target && !around.contains(&n.id.as_str())) {
            if n.parent.as_deref() == Some(e.source.as_str()) || n.parent.as_deref() == Some(e.target.as_str()) {
                continue;
            }
            let r = box_of(&n.id);
            let through = line.windows(2).any(|w| {
                let (x0, x1) = (w[0].0.min(w[1].0), w[0].0.max(w[1].0));
                let (y0, y1) = (w[0].1.min(w[1].1), w[0].1.max(w[1].1));
                x0 < r.2 - 3.0 && x1 > r.0 + 3.0 && y0 < r.3 - 3.0 && y1 > r.1 + 3.0
            });
            assert!(!through, "{flow} is drawn through '{}': {line:?}", n.id);
        }
    }
}

/// No flow under a node or a text. Flows on each other, the only finding there may be: the
/// layout looks at 16 flows when it picks other sides, and a fan-out this wide into a gate
/// that loops back has more that share a way into it. How many pairs of them, and how many
/// crossings.
fn lines_on_each_other_and_crossings(g: &Graph) -> (usize, usize) {
    let found = untidy(g);
    let one_line = found.iter().filter(|f| f.ends_with("are drawn as one line")).count();
    assert_eq!(found.len(), one_line, "{found:?}");
    (one_line, crossings(g).len())
}

/// The process of the report: four sub-processes with a fan-out of 32, 151 nodes and 277
/// flows. In a debug build on the machine this was written on it takes 7 seconds, and took 64
/// when every flow was led over a grid of the whole picture (0.9 seconds against 10.8 in a
/// release build). The bound leaves room for a machine several times slower; the wider fan-out
/// below is the one that tells the two apart by far.
#[test]
fn a_nested_looping_fan_out_is_imported_and_drawn_in_time() {
    let (g, drawn, took) = imported_and_drawn(32);
    assert_eq!((g.nodes.len(), g.edges.len()), (151, 277));
    assert!(took < Duration::from_secs(60), "importing and drawing took {took:?}");
    every_edge_is_drawn(&g, &drawn, "32");
    // No more than there were before the flows were led past what is near them only.
    let (one_line, crossed) = lines_on_each_other_and_crossings(&g);
    assert!(one_line <= 160 && crossed <= 75, "{one_line} pairs of flows drawn as one line, {crossed} crossings");
}

/// Twice as wide, 279 nodes and 533 flows: 22 seconds in a debug build on the same machine
/// (3 in a release build), where it took more than six minutes in a release build before.
#[test]
fn a_wider_fan_out_is_imported_and_drawn_in_time() {
    let (g, drawn, took) = imported_and_drawn(64);
    assert_eq!((g.nodes.len(), g.edges.len()), (279, 533));
    assert!(took < Duration::from_secs(180), "importing and drawing took {took:?}");
    every_edge_is_drawn(&g, &drawn, "64");
    lines_on_each_other_and_crossings(&g);
}

/// A fan-out the layout can untangle is drawn tidily: every flow clear of the others, the
/// flows from the first gate to its tasks as one line that each leaves in turn, and only the
/// flow that loops back crossing another, once in each sub-process.
#[test]
fn a_small_fan_out_is_drawn_tidily() {
    let (g, drawn, _) = imported_and_drawn(8);
    every_edge_is_drawn(&g, &drawn, "8");
    assert_eq!(untidy(&g), Vec::<String>::new());
    let crossed = crossings(&g);
    assert_eq!(crossed.len(), 4, "{crossed:?}");
    for j in 0..4 {
        let gate = g.node(&format!("b{j}")).unwrap();
        let trunk = gate.position.unwrap().x + gate.size().width / 2.0;
        for e in g.edges.iter().filter(|e| e.source == gate.id && e.target.starts_with("task")) {
            let line = drawn["lines"][&e.id].as_array().unwrap();
            assert_eq!(line.len(), 3, "{} -> {}: {line:?}", e.source, e.target);
            assert_eq!(line[1][0].as_f64().unwrap(), trunk, "{} -> {}: {line:?}", e.source, e.target);
        }
    }
}
