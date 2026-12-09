//! Automatic layout: a flow is not drawn through a node it has nothing to do with.

use tracegate::layout::{auto_layout, crossed, crossings, drawing, route, untidy};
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
        assert_eq!(crossings(&again), Vec::<String>::new(), "{name}, laid out again");
        let mut twice = again.clone();
        auto_layout(&mut twice);
        assert!(twice == again, "{name}: laying out twice gives the same as once");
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
    // What leaves a boundary event leaves it away from its action: its name is written beside that flow.
    let down = line(&g, "nudge", "noted");
    assert_eq!(down[0].0, down[1].0, "the flow of the boundary event leaves it downwards: {down:?}");
    assert_eq!((drawn.names["nudge"].anchor, drawn.names["nudge"].y), ("top-left", 37.0), "{:?}", drawn.names["nudge"]);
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
    // Two events on the same spot: wherever the names go, they sit on each other.
    let mut g = laid_out(SEVERAL);
    let wait = g.node("wait").unwrap().position.unwrap();
    g.nodes.iter_mut().find(|n| n.id == "begin").unwrap().name = "Begin".into();
    move_to(&mut g, "begin", wait.x, wait.y);
    let found = untidy(&g);
    assert!(found.iter().any(|f| f == "the name of 'begin' sits on the name of 'wait'"), "{found:?}");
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

fn hard(name: &str) -> Graph {
    laid_out(HARD.iter().find(|(hard, _)| *hard == name).unwrap().1)
}

fn drawn_line(g: &Graph, from: &str, to: &str) -> Vec<[f64; 2]> {
    let e = g.edges.iter().find(|e| e.source == from && e.target == to).unwrap();
    drawing(g).lines[&e.id].clone()
}

/// Two flows are not drawn as one line: where their usual lines would run along each other,
/// one of them is led beside the other. They leave a node by one side, and arrive by one, as one line.
#[test]
fn flows_are_not_drawn_as_one_line() {
    for name in ["loops", "swap", "merge"] {
        assert_eq!(untidy(&hard(name)), Vec::<String>::new(), "{name}");
    }
    // Three rework loops under one path, two of them leaving the same action: each on its own level.
    let g = hard("loops");
    let level = |from: &str, to: &str| drawn_line(&g, from, to)[1][1];
    let mut levels = vec![level("d", "b"), level("d", "a"), level("e", "a")];
    levels.sort_by(|a, b| a.partial_cmp(b).unwrap());
    assert!(levels.windows(2).all(|w| w[1] - w[0] >= 8.0), "{levels:?}");
    assert_eq!(crossings(&g), Vec::<String>::new());
}

/// Flows cross only where there is no way around.
#[test]
fn flows_cross_only_where_they_must() {
    for (name, yaml) in everything() {
        let g = laid_out(&yaml);
        assert_eq!(crossings(&g), Vec::<String>::new(), "{name}");
        assert!(drawing(&g).hops.is_empty(), "{name}: no flow hops over another");
    }
    // Four actions, each of the two on the left sending to both on the right, by sides set by
    // hand: one crossing is all there is, and no line runs along another.
    let g = hard("swap");
    assert_eq!(crossings(&g).len(), 1, "{:?}", crossings(&g));
    // Where they cross, the one that runs level hops over the other: the diagram draws an arch
    // there, so that the crossing is not taken for a place where the two meet.
    let drawn = drawing(&g);
    let hops: Vec<(&String, &Vec<[f64; 2]>)> = drawn.hops.iter().collect();
    assert_eq!(hops.len(), 1, "{hops:?}");
    let (edge, at) = (hops[0].0, hops[0].1[0]);
    assert!(crossings(&g)[0].ends_with(&format!("at {}, {}", at[0], at[1])), "{:?} {at:?}", crossings(&g));
    let level = drawn.lines[edge]
        .windows(2)
        .any(|w| w[0][1] == at[1] && w[1][1] == at[1] && w[0][0].min(w[1][0]) < at[0] && at[0] < w[0][0].max(w[1][0]));
    assert!(level, "the flow that hops runs level there: {:?} {at:?}", drawn.lines[edge]);
    // An action in the middle of a fan sending to the end: its flow has to leave the fan, which
    // it does at one place.
    let g = hard("merge");
    let found = crossings(&g);
    assert!(found.len() <= 2 && found.iter().all(|c| c.contains("b -> end") && c.ends_with("at 830, 345")), "{found:?}");
}

/// A flow keeps clear of a data object in its way, and of the border of a node it passes,
/// where what is pinned on a node hangs over.
#[test]
fn a_flow_keeps_clear_of_artifacts_and_of_the_borders_of_nodes() {
    let g = hard("border");
    assert_eq!(untidy(&g), Vec::<String>::new());
    let line = drawn_line(&g, "a", "b");
    let (over, memo) = (frame(&g, "over"), frame(&g, "memo"));
    assert!(line.len() > 2, "the line goes around: {line:?}");
    for w in line.windows(2) {
        let (x0, x1, y0, y1) = (w[0][0].min(w[1][0]), w[0][0].max(w[1][0]), w[0][1].min(w[1][1]), w[0][1].max(w[1][1]));
        for (name, r, room) in [("over", over, 11.0), ("memo", memo, 11.0)] {
            let clear = x1 <= r.0 - room || x0 >= r.2 + room || y1 <= r.1 - room || y0 >= r.3 + room;
            assert!(clear, "{:?} keeps {room}px from '{name}' {r:?}", w);
        }
    }
}

/// A flow inside a sub-process does not run through the title of its frame.
#[test]
fn a_flow_keeps_clear_of_the_title_of_a_frame() {
    let g = hard("title");
    assert_eq!(untidy(&g), Vec::<String>::new());
    // The start event sits right under the title and its flow leaves upwards: it turns before the title.
    let line = drawn_line(&g, "s", "w");
    assert!(line[1][1] > 125.0, "{line:?}");
}

/// A side with another node right in front of it: the line leaves by that side all the same,
/// through the gap, and around. Only where the two touch does it run through, and that is reported.
#[test]
fn a_walled_in_side_is_left_through_the_gap() {
    let mut g = hard("walled");
    let through: Vec<String> = untidy(&g).into_iter().filter(|u| u.contains("runs through")).collect();
    assert_eq!(through, Vec::<String>::new());
    let line = drawn_line(&g, "a", "b");
    assert!(line[1][0] > 230.0 && line[1][0] < 236.0, "it turns in the gap of 6px: {line:?}");
    assert_eq!(untidy(&g), vec!["a -> b runs along the border of 'wall'".to_string()]);
    // Two nodes right behind each other, joined from the bottom of one to the top of the other.
    let line = drawn_line(&g, "near", "next");
    assert_eq!((line[0], *line.last().unwrap()), ([165.0, 470.0], [317.0, 400.0]));
    // No gap at all: the usual line, and the report says what it runs through.
    move_to(&mut g, "wall", 230.0, 60.0);
    assert_eq!(drawn_line(&g, "a", "b"), vec![[230.0, 135.0], [500.0, 135.0]]);
    assert_eq!(untidy(&g), vec!["a -> b runs through 'wall'".to_string()]);
}

/// Sides set by hand so that one flow arrives where another leaves: drawn, and reported.
#[test]
fn a_flow_arriving_where_another_leaves_is_reported() {
    let found = untidy(&hard("inout"));
    assert!(found.contains(&"a -> b and b -> c are drawn as one line".to_string()), "{found:?}");
    // The layout itself does not pick such sides.
    let mut g = hard("inout");
    auto_layout(&mut g);
    assert_eq!(untidy(&g), Vec::<String>::new());
}

/// Pictures that used to come out untidy: flows that had to share a line or cross, a line along
/// the border of a node, through a data object or the title of a frame, a side that is walled in.
const HARD: [(&str, &str); 7] = [
    (
        "loops",
        r#"
name: Loops
nodes:
  - { id: a, kind: "bpmn:task", name: A }
  - { id: b, kind: "bpmn:task", name: B }
  - { id: c, kind: "bpmn:task", name: C }
  - { id: d, kind: "bpmn:task", name: D }
  - { id: e, kind: "bpmn:task", name: E }
edges:
  - { from: a, to: b }
  - { from: b, to: c }
  - { from: c, to: d }
  - { from: d, to: e }
  - { from: c, to: a, name: again }
  - { from: d, to: b, name: redo }
  - { from: e, to: a, name: from scratch }
  - { from: d, to: a }
"#,
    ),
    (
        "swap",
        r#"
name: Swap
nodes:
  - { id: a, kind: "bpmn:task", name: A, position: { x: 100, y: 100 } }
  - { id: b, kind: "bpmn:task", name: B, position: { x: 100, y: 300 } }
  - { id: c, kind: "bpmn:task", name: C, position: { x: 500, y: 100 } }
  - { id: d, kind: "bpmn:task", name: D, position: { x: 500, y: 300 } }
edges:
  - { from: a, to: d, source_handle: right, target_handle: left }
  - { from: b, to: c, source_handle: right, target_handle: left }
  - { from: a, to: c, source_handle: right, target_handle: left }
  - { from: b, to: d, source_handle: right, target_handle: left }
"#,
    ),
    (
        "walled",
        r#"
name: Walled
nodes:
  - { id: a, kind: "bpmn:task", name: A, position: { x: 100, y: 100 } }
  - { id: wall, kind: "bpmn:task", name: Wall, position: { x: 236, y: 60 }, size: { width: 130, height: 150 } }
  - { id: b, kind: "bpmn:task", name: B, position: { x: 500, y: 100 } }
  - { id: near, kind: "bpmn:task", name: Near, position: { x: 100, y: 400 } }
  - { id: next, kind: "bpmn:task", name: Next, position: { x: 252, y: 400 } }
edges:
  - { from: a, to: b, source_handle: right, target_handle: left }
  - { from: near, to: next, source_handle: bottom, target_handle: top }
"#,
    ),
    (
        "border",
        r#"
name: Border
nodes:
  - { id: a, kind: "bpmn:task", name: A, position: { x: 100, y: 100 } }
  - { id: over, kind: "bpmn:task", name: Over, position: { x: 300, y: 58 } }
  - { id: memo, kind: "bpmn:dataObject", name: Memo, position: { x: 480, y: 110 } }
  - { id: b, kind: "bpmn:task", name: B, position: { x: 600, y: 100 } }
edges:
  - { from: a, to: b, source_handle: right, target_handle: left }
"#,
    ),
    (
        "title",
        r#"
name: Title
nodes:
  - { id: sub, kind: "bpmn:subProcess", name: A long title for this frame, position: { x: 100, y: 100 }, size: { width: 520, height: 240 } }
  - { id: s, kind: "bpmn:startEvent", parent: sub, position: { x: 130, y: 130 } }
  - { id: w, kind: "bpmn:task", name: Work, parent: sub, position: { x: 420, y: 220 } }
  - { id: v, kind: "bpmn:task", name: Verify, parent: sub, position: { x: 150, y: 240 } }
edges:
  - { from: s, to: w, source_handle: top, target_handle: top, name: go }
  - { from: v, to: w, source_handle: top, target_handle: top }
"#,
    ),
    (
        "merge",
        r#"
name: Merge
nodes:
  - { id: start, kind: "bpmn:startEvent" }
  - { id: split, kind: "bpmn:parallelGateway" }
  - { id: a, kind: "bpmn:task", name: A }
  - { id: b, kind: "bpmn:task", name: B }
  - { id: c, kind: "bpmn:task", name: C }
  - { id: d, kind: "bpmn:task", name: D }
  - { id: join, kind: "bpmn:parallelGateway" }
  - { id: after, kind: "bpmn:task", name: After }
  - { id: end, kind: "bpmn:endEvent" }
edges:
  - { from: start, to: split }
  - { from: split, to: a }
  - { from: split, to: b }
  - { from: split, to: c }
  - { from: split, to: d }
  - { from: a, to: join }
  - { from: b, to: join }
  - { from: c, to: join }
  - { from: d, to: join }
  - { from: join, to: after }
  - { from: after, to: end }
  - { from: after, to: a, name: once more }
  - { from: b, to: end, name: enough }
"#,
    ),
    (
        "inout",
        r#"
name: In and out
nodes:
  - { id: a, kind: "bpmn:task", name: A, position: { x: 100, y: 100 } }
  - { id: b, kind: "bpmn:task", name: B, position: { x: 400, y: 100 } }
  - { id: c, kind: "bpmn:task", name: C, position: { x: 400, y: 320 } }
  - { id: d, kind: "bpmn:task", name: D, position: { x: 100, y: 320 } }
edges:
  - { from: a, to: b, source_handle: bottom, target_handle: bottom }
  - { from: b, to: c, source_handle: bottom, target_handle: top }
  - { from: d, to: b, source_handle: right, target_handle: bottom }
"#,
    ),
];

/// A line that has to pass where the texts of another flow stand: no other place has room for
/// them, so the text in its way is cut to the room it has.
#[test]
fn a_label_with_a_line_in_its_way_is_cut_to_the_room_it_has() {
    let mut g = laid_out(&example("change-review"));
    let e = g.edges.iter_mut().find(|e| e.source == "lane" && e.target == "ready").unwrap();
    e.target_handle = Some("top".into());
    e.data.remove("detour");
    assert_eq!(untidy(&g), Vec::<String>::new());
    let picture = drawing(&g);
    let beside = g.edges.iter().find(|e| e.source == "lane" && e.target == "investigate").unwrap();
    let condition = picture.labels[&beside.id].iter().find(|p| p.show == Some("condition")).unwrap();
    let up = drawn_line(&g, "lane", "ready")[2][0];
    assert!(condition.x + condition.room.unwrap() < up, "{condition:?} ends before the line at {up}");
}

/// What is pinned on an event or a gate stands beside it, level with its upper and lower edge.
/// A flow that turns towards such a node turns before those places when there is room.
#[test]
fn a_flow_turns_before_the_places_where_the_badges_of_a_gate_hang() {
    let g = laid_out(
        r#"
name: Wings
nodes:
  - { id: work, kind: "bpmn:task", name: Work, position: { x: 100, y: 300 } }
  - { id: which, kind: "bpmn:exclusiveGateway", name: "Which?", position: { x: 290, y: 100 } }
edges:
  - { from: work, to: which, source_handle: right, target_handle: left }
"#,
    );
    assert_eq!(untidy(&g), Vec::<String>::new());
    let line = drawn_line(&g, "work", "which");
    let gate = frame(&g, "which");
    // The usual line would go up halfway, 30px before the gate, through where its lower left badge hangs.
    let upright: Vec<f64> = line.windows(2).filter(|w| w[0][0] == w[1][0]).map(|w| w[0][0]).collect();
    assert!(upright.iter().all(|x| *x <= gate.0 + 13.0 - 46.0), "{line:?}");
    assert_eq!(*line.last().unwrap(), [gate.0, (gate.1 + gate.3) / 2.0]);
}

/// Five boundary events on one task, each with a name and a flow of its own.
const CROWD: &str = r#"
name: Crowd
nodes:
  - { id: begin, kind: "bpmn:startEvent" }
  - { id: work, kind: "bpmn:task", name: Work }
  - { id: done, kind: "bpmn:endEvent" }
  - { id: late, kind: "bpmn:boundaryEvent", name: Too late, attached_to: work, data: { event_type: timer, duration: 90m } }
  - { id: broke, kind: "bpmn:boundaryEvent", name: Broke, attached_to: work, data: { event_type: error, error: BROKEN } }
  - { id: heads_up, kind: "bpmn:boundaryEvent", name: Heads up, attached_to: work, data: { event_type: escalation, escalation: LATE, interrupting: false } }
  - { id: remark, kind: "bpmn:boundaryEvent", name: Remark, attached_to: work, data: { event_type: message, message: remark, interrupting: false } }
  - { id: stock, kind: "bpmn:boundaryEvent", name: Running low, attached_to: work, data: { event_type: conditional, condition: "stock < 0", interrupting: false } }
  - { id: tell, kind: "bpmn:task", name: Tell }
  - { id: stop, kind: "bpmn:endEvent", name: Stop }
edges:
  - { from: begin, to: work }
  - { from: work, to: done }
  - { from: late, to: stop }
  - { from: broke, to: stop }
  - { from: heads_up, to: tell }
  - { from: remark, to: tell }
  - { from: stock, to: tell }
  - { from: tell, to: stop }
"#;

/// Whether two boxes (left, top, right, bottom) lie on each other.
fn on_each_other(a: (f64, f64, f64, f64), b: (f64, f64, f64, f64)) -> bool {
    a.0 < b.2 && b.0 < a.2 && a.1 < b.3 && b.1 < a.3
}

/// More boundary events than the border of a task holds: the task is made wide enough to seat
/// them all, and their names, which have no room between the flows that leave them, are cut to
/// the room there is. No name lies on another, and no flow runs through one.
#[test]
fn a_task_seats_all_its_boundary_events_and_their_names_keep_apart() {
    let g = laid_out(CROWD);
    let events = ["late", "broke", "heads_up", "remark", "stock"];
    let work = frame(&g, "work");
    assert!(work.2 - work.0 > 130.0, "the task is wider than usual: {work:?}");
    for other in ["begin", "done", "tell", "stop"] {
        assert_eq!(g.node(other).unwrap().size, None, "'{other}' keeps the size of its kind");
    }
    assert_eq!(line(&g, "work", "done").len(), 2, "the flow to the end is a straight line");
    let mut seats: Vec<(f64, f64, f64, f64)> = events.iter().map(|id| frame(&g, id)).collect();
    for seat in &seats {
        assert!(seat.0 >= work.0 && seat.2 <= work.2, "the event sits on the border of its task: {seat:?} on {work:?}");
        assert_eq!((seat.1 + seat.3) / 2.0, work.3, "on its lower border");
    }
    seats.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap());
    assert!(seats.windows(2).all(|w| w[1].0 >= w[0].2), "no event sits on another: {seats:?}");
    assert_eq!(untidy(&g), Vec::<String>::new());
    let drawn = drawing(&g);
    for (i, a) in events.iter().enumerate() {
        let flow = g.edges.iter().find(|e| e.source == *a).unwrap();
        let line = &drawn.lines[&flow.id];
        assert_eq!(line[0][0], line[1][0], "what leaves '{a}' leaves it downwards, away from the task: {line:?}");
        for b in &events[i + 1..] {
            assert!(!on_each_other(drawn.name_boxes[*a], drawn.name_boxes[*b]), "the names of '{a}' and '{b}' keep apart");
        }
    }
    let cut: Vec<f64> = events.iter().filter_map(|id| drawn.names[*id].room).collect();
    assert!(!cut.is_empty() && cut.iter().all(|room| *room >= 30.0), "names are cut, to no less than is readable: {cut:?}");
    // The same again gives the same: the task is not widened a second time.
    let mut again = g.clone();
    auto_layout(&mut again);
    assert_eq!(again, g);
}

/// On a sub-process, which is wide, the boundary events sit as far apart as their names need:
/// every name is written in full beside the flow of its event.
#[test]
fn boundary_events_on_a_wide_frame_sit_as_far_apart_as_their_names_need() {
    let g = laid_out(
        &CROWD
            .replace(r#"- { id: work, kind: "bpmn:task", name: Work }"#, &{
                let inner = (1..=5)
                    .map(|i| format!(r#"  - {{ id: step{i}, kind: "bpmn:task", name: Step {i}, parent: work }}"#))
                    .collect::<Vec<_>>();
                format!("- {{ id: work, kind: \"bpmn:subProcess\", name: Work }}\n{}", inner.join("\n"))
            })
            .replace("edges:", &{
                let inner = (1..5).map(|i| format!("  - {{ from: step{i}, to: step{} }}", i + 1)).collect::<Vec<_>>();
                format!("edges:\n{}", inner.join("\n"))
            }),
    );
    assert_eq!(untidy(&g), Vec::<String>::new());
    let drawn = drawing(&g);
    let events = ["late", "broke", "heads_up", "remark", "stock"];
    for (i, a) in events.iter().enumerate() {
        assert_eq!(drawn.names[*a].room, None, "the name of '{a}' is written in full: {:?}", drawn.names[*a]);
        assert!(
            drawn.names[*a].anchor.starts_with("top-"),
            "beside the flow of its event, under the border: {:?}",
            drawn.names[*a]
        );
        for b in &events[i + 1..] {
            assert!(!on_each_other(drawn.name_boxes[*a], drawn.name_boxes[*b]), "the names of '{a}' and '{b}' keep apart");
        }
    }
}

/// A gate placed 20 pixels beside a frame: the flow from the frame's lower half has no way to
/// the gate but through the place where the gate's lower left badges hang. The drawing says
/// that those hang under the gate instead, and no name is written where they hang.
#[test]
fn badges_give_way_to_a_flow_that_has_no_other_way() {
    let source = r#"
name: Close
nodes:
  - { id: sub, kind: "bpmn:subProcess", name: Sub, position: { x: 190, y: 143 }, size: { width: 520, height: 290 } }
  - { id: inner, kind: "bpmn:task", name: Inner, parent: sub, position: { x: 230, y: 200 } }
  - { id: answer, kind: "bpmn:eventBasedGateway", name: "Answer?", position: { x: 730, y: 190 } }
  - { id: yes, kind: "bpmn:intermediateEvent", name: Accepted, position: { x: 860, y: 137 }, data: { event_type: message, message: accepted } }
  - { id: week, kind: "bpmn:intermediateEvent", name: A week, position: { x: 860, y: 257 }, data: { event_type: timer, duration: 7d } }
edges:
  - { from: sub, to: answer, source_handle: right, target_handle: left }
  - { from: answer, to: yes }
  - { from: answer, to: week }
"#;
    let g = laid_out(source);
    assert_eq!(untidy(&g), Vec::<String>::new());
    let drawn = drawing(&g);
    let gate = frame(&g, "answer");
    let line = drawn_line(&g, "sub", "answer");
    // The line turns in the 20 pixels between the two: through where badges hang beside the gate, low on its left.
    assert!(line.iter().any(|p| p[0] > 710.0 && p[0] < gate.0 && p[1] > gate.3 - 12.0), "{line:?}");
    // Its own flows leave the gate upwards and downwards, and the frame is close on its left:
    // they hang on its right, under where the badges of its lower right corner hang.
    let moved = &drawn.badges["answer"];
    assert_eq!(moved.keys().copied().collect::<Vec<_>>(), ["bottom-left"], "only that row is moved: {moved:?}");
    let place = &moved["bottom-left"];
    assert_eq!((place.anchor, place.x, place.y), ("top-left", 37.0, 57.0), "a row that grows to the right from there");
    let row = (gate.0 + place.x, gate.1 + place.y, gate.0 + place.x + 46.0, gate.1 + place.y + 17.0);
    for other in ["sub", "yes", "week"] {
        assert!(!on_each_other(frame(&g, other), row), "the badges hang on '{other}'");
    }
    for e in g.edges.iter().filter(|e| e.is_flow()) {
        let line = &drawn.lines[&e.id];
        let through = line.windows(2).any(|w| {
            w[0][0].min(w[1][0]) < row.2
                && w[0][0].max(w[1][0]) > row.0
                && w[0][1].min(w[1][1]) < row.3
                && w[0][1].max(w[1][1]) > row.1
        });
        assert!(!through, "{} -> {} runs through where the badges hang now: {line:?}", e.source, e.target);
    }
    for (what, text) in drawn.boxes.iter().filter(|(what, _)| !what.starts_with("the badges")) {
        assert!(!on_each_other(*text, row), "{what} is written where the badges hang");
    }
    // With room between the two, the line turns before the badges, and they stay where they are.
    let g = laid_out(&source.replace("x: 730", "x: 800").replace("x: 860", "x: 930"));
    assert_eq!(drawing(&g).badges.get("answer"), None);
    // Nothing of this is stored: the same graph gives the same picture.
    assert_eq!(drawing(&laid_out(source)), drawn);
}
