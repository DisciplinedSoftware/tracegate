//! Automatic layout: a flow is not drawn through a node it has nothing to do with.

use tracegate::layout::{auto_layout, crossed, drawing, route, untidy};
use tracegate::model::{Graph, ProcessSource};

fn laid_out(yaml: &str) -> Graph {
    let source: ProcessSource = serde_yaml_ng::from_str(yaml).expect("the process parses");
    let mut graph = Graph { nodes: source.nodes, edges: source.edges };
    graph.normalize().expect("the process is valid");
    graph
}

/// Every flow whose line runs through a node: `source -> target through [nodes]`.
fn lines_through_nodes(g: &Graph) -> Vec<String> {
    g.edges
        .iter()
        .filter(|e| e.is_flow())
        .filter_map(|e| {
            let through = crossed(g, e);
            (!through.is_empty()).then(|| format!("{} -> {} through {:?}", e.source, e.target, through))
        })
        .collect()
}

/// A transaction with a cancel boundary event, next to another sub-process: what leaves by the
/// boundary event comes back to the main path behind the second sub-process.
const FLAVOURS: &str = r#"
name: Flavours
nodes:
  - { id: start, kind: "bpmn:startEvent" }
  - { id: booking, kind: "bpmn:subProcess", name: Booking, data: { transaction: true } }
  - { id: hotel, kind: "bpmn:task", name: Book hotel, parent: booking }
  - { id: hotel_c, kind: "bpmn:boundaryEvent", attached_to: hotel, data: { event_type: compensation } }
  - { id: cancel_hotel, kind: "bpmn:task", name: Cancel hotel, parent: booking, data: { for_compensation: true } }
  - { id: fine, kind: "bpmn:exclusiveGateway", name: "All fine?", parent: booking }
  - { id: booked, kind: "bpmn:endEvent", parent: booking }
  - { id: failed, kind: "bpmn:endEvent", name: Give up, parent: booking, data: { event_type: cancel } }
  - { id: cancelled, kind: "bpmn:boundaryEvent", name: Cancelled, attached_to: booking, data: { event_type: cancel } }
  - { id: dig, kind: "bpmn:subProcess", name: Investigate }
  - { id: logs, kind: "bpmn:task", name: Read logs, parent: dig }
  - { id: ask, kind: "bpmn:task", name: Ask the author, parent: dig }
  - { id: apologise, kind: "bpmn:task", name: Apologise }
  - { id: finish, kind: "bpmn:endEvent", name: Finished }
edges:
  - { from: start, to: booking }
  - { from: hotel, to: fine }
  - { from: fine, to: booked, name: "yes" }
  - { from: fine, to: failed, name: "no" }
  - { from: hotel_c, to: cancel_hotel, kind: "bpmn:association" }
  - { from: booking, to: dig }
  - { from: cancelled, to: apologise }
  - { from: dig, to: finish }
  - { from: apologise, to: finish }
"#;

/// A timer on a sub-process whose way out skips the sub-process after it and joins two steps later.
const SKIP: &str = r#"
name: Skip
nodes:
  - { id: start, kind: "bpmn:startEvent" }
  - { id: build, kind: "bpmn:subProcess", name: Build }
  - { id: compile, kind: "bpmn:task", name: Compile, parent: build }
  - { id: link, kind: "bpmn:task", name: Link, parent: build }
  - { id: late, kind: "bpmn:boundaryEvent", name: Too late, attached_to: build, data: { event_type: timer, duration: 10m } }
  - { id: check, kind: "bpmn:subProcess", name: Check }
  - { id: unit, kind: "bpmn:task", name: Unit tests, parent: check }
  - { id: lint, kind: "bpmn:task", name: Lint, parent: check }
  - { id: failed, kind: "bpmn:boundaryEvent", name: Failed, attached_to: check, data: { event_type: error, error: red } }
  - { id: warn, kind: "bpmn:task", name: Warn the team }
  - { id: fix, kind: "bpmn:task", name: Fix }
  - { id: ship, kind: "bpmn:task", name: Ship }
  - { id: done, kind: "bpmn:endEvent" }
edges:
  - { from: start, to: build }
  - { from: compile, to: link }
  - { from: build, to: check }
  - { from: unit, to: lint }
  - { from: late, to: warn }
  - { from: failed, to: fix }
  - { from: fix, to: check }
  - { from: check, to: ship }
  - { from: warn, to: ship }
  - { from: ship, to: done }
"#;

#[test]
fn a_flow_is_not_drawn_through_a_frame_beside_its_path() {
    for (name, yaml) in [("flavours", FLAVOURS), ("skip", SKIP)] {
        let g = laid_out(yaml);
        assert_eq!(lines_through_nodes(&g), Vec::<String>::new(), "{name}");
        // The same after asking for a fresh layout.
        let mut again = g.clone();
        auto_layout(&mut again);
        assert_eq!(lines_through_nodes(&again), Vec::<String>::new(), "{name}, laid out again");
        assert_eq!(again, g, "{name}: laying out again changes nothing");
    }
    // What leaves the transaction by its boundary event meets the end from below, not through 'Investigate'.
    let g = laid_out(FLAVOURS);
    let back = g.edges.iter().find(|e| e.source == "apologise" && e.target == "finish").unwrap();
    assert_eq!((back.source_handle.as_deref(), back.target_handle.as_deref()), (Some("right"), Some("bottom")));
}

#[test]
fn the_examples_are_laid_out_without_lines_through_nodes() {
    for file in ["change-review", "automated-checks", "module-checks", "codebase-port", "delivery-value-stream"] {
        let path = format!("{}/../examples/{file}.yaml", env!("CARGO_MANIFEST_DIR"));
        let g = laid_out(&std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{path}: {e}")));
        assert_eq!(lines_through_nodes(&g), Vec::<String>::new(), "{file}");
    }
}

#[test]
fn sides_chosen_by_hand_are_kept() {
    let mut source: ProcessSource = serde_yaml_ng::from_str(FLAVOURS).unwrap();
    let back = source.edges.iter_mut().find(|e| e.source == "apologise").unwrap();
    back.source_handle = Some("top".into());
    back.target_handle = Some("left".into());
    let mut g = Graph { nodes: source.nodes, edges: source.edges };
    g.normalize().unwrap();
    let back = g.edges.iter().find(|e| e.source == "apologise").unwrap();
    assert_eq!((back.source_handle.as_deref(), back.target_handle.as_deref()), (Some("top"), Some("left")));
}

/// The process of the browser check with a boundary event whose flow leaves downwards.
const SEVERAL: &str = r#"
name: Several
nodes:
  - { id: begin, kind: "bpmn:startEvent" }
  - { id: wait, kind: "bpmn:intermediateEvent", name: Wait, data: { event_type: message, message: go } }
  - { id: work, kind: "bpmn:task", name: Work }
  - { id: nudge, kind: "bpmn:boundaryEvent", name: Nudge, attached_to: work, data: { event_type: timer, duration: 1h, interrupting: false } }
  - { id: noted, kind: "bpmn:task", name: Noted }
  - { id: finish, kind: "bpmn:endEvent", name: Finish }
edges:
  - { from: begin, to: wait }
  - { from: wait, to: work }
  - { from: nudge, to: noted }
  - { from: noted, to: finish }
  - { from: work, to: finish }
"#;

const EXAMPLES: [&str; 6] =
    ["change-review", "automated-checks", "module-checks", "codebase-port", "delivery-value-stream", "dinner-booking"];

fn example(file: &str) -> String {
    let path = format!("{}/../examples/{file}.yaml", env!("CARGO_MANIFEST_DIR"));
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{path}: {e}"))
}

fn everything() -> Vec<(String, String)> {
    let mut all: Vec<(String, String)> = EXAMPLES.iter().map(|file| (file.to_string(), example(file))).collect();
    all.extend(
        [("flavours", FLAVOURS), ("skip", SKIP), ("several", SEVERAL)].map(|(name, yaml)| (name.to_string(), yaml.to_string())),
    );
    all
}

fn move_to(g: &mut Graph, id: &str, x: f64, y: f64) {
    g.nodes.iter_mut().find(|n| n.id == id).unwrap().position = Some(tracegate::model::Position { x, y });
}

fn line(g: &Graph, from: &str, to: &str) -> Vec<(f64, f64)> {
    let e = g.edges.iter().find(|e| e.source == from && e.target == to).unwrap();
    tracegate::layout::line_of(g, e).unwrap()
}

/// Left, top, right, bottom of a node.
fn frame(g: &Graph, id: &str) -> (f64, f64, f64, f64) {
    let n = g.node(id).unwrap();
    let (p, s) = (n.position.unwrap(), n.size());
    (p.x, p.y, p.x + s.width, p.y + s.height)
}

/// Every seeded example and template, and the processes of the cases that were wrong before:
/// (a) no flow runs through a node it has nothing to do with, nor back through its own,
/// (b) no flow runs through the name of an event or a gate,
/// (c) no label of a flow sits on a line, on a node, on a name or on another label.
#[test]
fn every_example_is_drawn_tidily() {
    for (name, yaml) in everything() {
        let g = laid_out(&yaml);
        assert_eq!(untidy(&g), Vec::<String>::new(), "{name}");
        let drawn = drawing(&g);
        assert_eq!(drawn.lines.len(), g.edges.len(), "{name}: every edge has its line");
        let named = g.edges.iter().filter(|e| !e.name.is_empty() || !e.condition.is_empty()).count();
        assert_eq!(drawn.labels.len(), named, "{name}: every named flow has a place for its label");
        // The picture is worked out from the graph alone: asking again gives the same.
        assert_eq!(drawing(&g), drawn, "{name}");
        let mut again = g.clone();
        auto_layout(&mut again);
        assert_eq!(untidy(&again), Vec::<String>::new(), "{name}, laid out again");
    }
}

/// The two cases reported: a flow arriving from below at an end event ran over its name, and
/// the flow of a boundary event ran through the name under it.
#[test]
fn a_name_moves_to_another_side_when_a_flow_takes_its_place() {
    let g = laid_out(FLAVOURS);
    let back = line(&g, "apologise", "finish");
    let end = frame(&g, "finish");
    assert_eq!(back[back.len() - 1], ((end.0 + end.2) / 2.0, end.3), "the flow arrives at the lower side of the end event");
    let drawn = drawing(&g);
    assert_eq!(drawn.names["finish"].anchor, "bottom", "'Finished' is written over the event: {:?}", drawn.names["finish"]);
    assert!(drawn.names["finish"].y < 0.0);
    // An event nothing arrives at from below keeps its name under it.
    assert_eq!(
        (drawn.names["failed"].anchor, drawn.names["failed"].y > 36.0),
        ("top", true),
        "'Give up': {:?}",
        drawn.names["failed"]
    );
    let g = laid_out(SEVERAL);
    let drawn = drawing(&g);
    assert_eq!(drawn.names["wait"].anchor, "top", "a name stays under its event when nothing is in the way");
    assert!(drawn.names["wait"].y > 36.0);
    assert_eq!(
        (drawn.names["nudge"].anchor, drawn.names["nudge"].y),
        ("top", 38.0),
        "two short lines fit over the flow that runs under the action"
    );
    // With more to say under its name ("every 0 0 9 ? * MON-FRI" takes three lines) the name
    // would reach down into the flow from the action to the end, which runs under both.
    let g = laid_out(&SEVERAL.replace("duration: 1h", r#"cycle: "0 0 9 ? * MON-FRI""#));
    let drawn = drawing(&g);
    let nudge = &drawn.names["nudge"];
    assert!(nudge.anchor.ends_with("left") && nudge.x > 18.0, "'Nudge' is written to the right of its event: {nudge:?}");
    assert_eq!(untidy(&g), Vec::<String>::new());
}

/// A node dragged elsewhere keeps its sides; its flows are led around what is now in their way,
/// and nothing else is moved (the picture is worked out without touching the graph).
#[test]
fn the_flows_of_a_moved_node_are_led_around_what_is_in_their_way() {
    let mut g = laid_out(FLAVOURS);
    let start = frame(&g, "start");
    // Under the start event, left of both frames: the end is now on the far side of them.
    move_to(&mut g, "apologise", start.0 - 60.0, start.3 + 40.0);
    let before = g.clone();
    let e = g.edges.iter().find(|e| e.source == "apologise" && e.target == "finish").unwrap();
    assert_eq!((e.source_handle.as_deref(), e.target_handle.as_deref()), (Some("right"), Some("bottom")), "the sides it had");
    // The line of the usual shape for these sides would run straight through both frames.
    let (s, t) = (g.node("apologise").unwrap(), g.node("finish").unwrap());
    let usual = route((s.position.unwrap(), s.size()), (t.position.unwrap(), t.size()), "right", "bottom", None);
    let through = |line: &[(f64, f64)], id: &str| {
        let f = frame(&g, id);
        line.windows(2).any(|w| {
            w[0].0.min(w[1].0) < f.2 - 3.0
                && w[0].0.max(w[1].0) > f.0 + 3.0
                && w[0].1.min(w[1].1) < f.3 - 3.0
                && w[0].1.max(w[1].1) > f.1 + 3.0
        })
    };
    assert!(through(&usual, "booking") && through(&usual, "dig"), "{usual:?}");
    let led = line(&g, "apologise", "finish");
    assert!(!through(&led, "booking") && !through(&led, "dig"), "{led:?}");
    assert!(led.len() > usual.len(), "it takes more corners to get around: {led:?}");
    assert_eq!(untidy(&g), Vec::<String>::new());
    assert_eq!(g, before, "nothing was moved and nothing was stored");
    // Moved back, the line is the plain one again.
    let home = laid_out(FLAVOURS);
    assert_eq!(line(&home, "apologise", "finish").len(), 3);
}

/// Sides chosen by hand are kept even when they face away from each other; the line then goes around.
#[test]
fn sides_that_do_not_face_each_other_are_kept_and_the_line_goes_around() {
    let mut g = laid_out(FLAVOURS);
    let e = g.edges.iter_mut().find(|e| e.source == "dig" && e.target == "finish").unwrap();
    e.source_handle = Some("top".into());
    e.target_handle = Some("right".into());
    let led = line(&g, "dig", "finish");
    let (from, to) = (frame(&g, "dig"), frame(&g, "finish"));
    assert_eq!(led[0], ((from.0 + from.2) / 2.0, from.1), "it leaves the upper side");
    assert_eq!(led[led.len() - 1], (to.2, (to.1 + to.3) / 2.0), "it arrives at the right side");
    assert!(led[1].1 < from.1 && led[led.len() - 2].0 > to.2, "leaving upwards and arriving from the right: {led:?}");
    assert_eq!(untidy(&g), Vec::<String>::new());
    // A flow that comes back to its own node goes around the corner.
    let mut g = laid_out(SEVERAL);
    let mut again = g.edges[0].clone();
    (again.id, again.source, again.target) = ("again".into(), "noted".into(), "noted".into());
    (again.source_handle, again.target_handle) = (Some("right".into()), Some("top".into()));
    g.edges.push(again);
    assert_eq!(line(&g, "noted", "noted").len(), 5);
    assert_eq!(untidy(&g), Vec::<String>::new());
}

/// The check itself is not blind: where no tidy picture exists, it says what is wrong.
#[test]
fn what_cannot_be_drawn_tidily_is_reported() {
    let mut g = laid_out(SEVERAL);
    // The end event put in the middle of an action it has nothing to do with.
    let noted = frame(&g, "noted");
    move_to(&mut g, "finish", noted.0 + 40.0, noted.1 + 15.0);
    let found = untidy(&g);
    assert!(found.iter().any(|f| f == "work -> finish runs through 'noted'"), "{found:?}");
    // Two events on the same spot: wherever the names go, the flow between the two runs through one.
    let mut g = laid_out(SEVERAL);
    let wait = g.node("wait").unwrap().position.unwrap();
    g.nodes.iter_mut().find(|n| n.id == "begin").unwrap().name = "Begin".into();
    move_to(&mut g, "begin", wait.x, wait.y);
    let found = untidy(&g);
    assert!(found.iter().any(|f| f == "begin -> wait runs through the name of 'wait'"), "{found:?}");
}

/// The operation gives the picture of a stored process, or of a graph as it is handed in.
#[test]
fn the_drawing_operation_draws_a_stored_process_or_a_given_graph() {
    let app = tracegate::db::App::temporary().unwrap();
    let run = |op: &str, input: serde_json::Value| app.run(op, input, "cli");
    let p = run("process_create", serde_json::json!({ "source": FLAVOURS })).unwrap();
    let stored = run("process_drawing", serde_json::json!({ "process_id": p["id"] })).unwrap();
    let back =
        p["graph"]["edges"].as_array().unwrap().iter().find(|e| e["source"] == "apologise").unwrap()["id"].as_str().unwrap();
    assert_eq!(stored["lines"][back].as_array().unwrap().len(), 3);
    assert_eq!(stored["names"]["finish"]["anchor"], "bottom");
    assert_eq!(stored["labels"].as_object().unwrap().len(), 2, "the two outcomes of the gate: {}", stored["labels"]);
    let yes = p["graph"]["edges"].as_array().unwrap().iter().find(|e| e["name"] == "yes").unwrap()["id"].as_str().unwrap();
    assert_eq!(stored["labels"][yes][0]["show"], "name");
    // The same graph with the action moved: only the picture differs, the stored process does not.
    let mut graph = p["graph"].clone();
    let start = graph["nodes"].as_array().unwrap().iter().find(|n| n["id"] == "start").unwrap()["position"].clone();
    let moved = graph["nodes"].as_array_mut().unwrap().iter_mut().find(|n| n["id"] == "apologise").unwrap();
    moved["position"] = serde_json::json!({ "x": start["x"].as_f64().unwrap() - 60.0, "y": start["y"].as_f64().unwrap() + 76.0 });
    let given = run("process_drawing", serde_json::json!({ "graph": graph })).unwrap();
    assert!(given["lines"][back].as_array().unwrap().len() > 3, "{}", given["lines"][back]);
    let after = run("process_get", serde_json::json!({ "process_id": p["id"] })).unwrap();
    assert_eq!(after["version"], p["version"]);
    assert_eq!(after["graph"], p["graph"]);
    assert!(run("process_drawing", serde_json::json!({})).is_err());
    // The BPMN export writes the same corners as waypoints.
    let xml = run("process_export", serde_json::json!({ "process_id": p["id"], "format": "bpmn" })).unwrap()["source"]
        .as_str()
        .unwrap()
        .to_string();
    let di = &xml[xml.find(&format!(r#"<bpmndi:BPMNEdge id="{back}_di""#)).unwrap()..];
    let di = &di[..di.find("</bpmndi:BPMNEdge>").unwrap()];
    for point in stored["lines"][back].as_array().unwrap() {
        assert!(
            di.contains(&format!(
                r#"<di:waypoint x="{:.0}" y="{:.0}" />"#,
                point[0].as_f64().unwrap(),
                point[1].as_f64().unwrap()
            )),
            "{di}"
        );
    }
    assert_eq!(di.matches("<di:waypoint").count(), 3);
}

/// A data object or a note drawn inside a sub-process is placed inside its frame, and the frame
/// stays where the flow puts it: it does not grow over what stands before it.
#[test]
fn what_is_drawn_inside_a_sub_process_is_placed_inside_its_frame() {
    let g = laid_out(
        r#"
name: With a memo
nodes:
  - { id: start, kind: "bpmn:startEvent" }
  - { id: polish, kind: "bpmn:task", name: Polish }
  - { id: draft, kind: "bpmn:subProcess", name: Draft }
  - { id: memo, kind: "bpmn:dataObject", name: Memo, parent: draft }
  - { id: remark, kind: "bpmn:textAnnotation", name: Mind the deadline, parent: draft }
  - { id: write, kind: "bpmn:task", name: Write, parent: draft }
  - { id: read, kind: "bpmn:task", name: Read, parent: draft }
  - { id: outside, kind: "bpmn:dataObject", name: Archive }
  - { id: end, kind: "bpmn:endEvent" }
edges:
  - { from: start, to: polish }
  - { from: polish, to: draft }
  - { from: write, to: read }
  - { from: remark, to: read, kind: "bpmn:association" }
  - { from: draft, to: end }
"#,
    );
    let around = frame(&g, "draft");
    let inside = |id: &str| {
        let r = frame(&g, id);
        r.0 >= around.0 && r.1 >= around.1 && r.2 <= around.2 && r.3 <= around.3
    };
    for id in ["memo", "remark", "write", "read"] {
        assert!(inside(id), "{id} {:?} lies in the frame {around:?}", frame(&g, id));
    }
    assert!(!inside("outside"));
    assert_eq!(frame(&g, "remark").0, frame(&g, "read").0, "a note sits under the step it is attached to");
    for id in ["start", "polish", "end", "outside"] {
        let r = frame(&g, id);
        assert!(
            r.2 <= around.0 || r.0 >= around.2 || r.3 <= around.1 || r.1 >= around.3,
            "{id} {r:?} stays clear of the frame {around:?}"
        );
    }
    assert_eq!(untidy(&g), Vec::<String>::new());
}
