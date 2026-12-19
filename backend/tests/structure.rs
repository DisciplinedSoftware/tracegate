//! Regrouping a process (plan, slice H): steps grouped into a sub-process and ungrouped again keep
//! their ids and what the process does; a change that would alter it is refused with the reason,
//! and a preview changes nothing.

use std::collections::BTreeSet;

use serde_json::{Value, json};
use tracegate::db::App;

fn run(app: &App, op: &str, input: Value) -> Value {
    app.run(op, input.clone(), "cli").unwrap_or_else(|e| panic!("{op} {input} failed: {e}"))
}

fn fails(app: &App, op: &str, input: Value) -> String {
    match app.run(op, input.clone(), "cli") {
        Ok(v) => panic!("{op} {input} should have failed, gave {v}"),
        Err(e) => e.to_string(),
    }
}

/// Nodes and flows by what they are and connect, without positions.
fn meaning(graph: &Value) -> (BTreeSet<String>, BTreeSet<String>) {
    let s = |v: &Value| v.as_str().unwrap_or("").to_string();
    let nodes = graph["nodes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|n| format!("{} {} in={} on={}", s(&n["id"]), s(&n["kind"]), s(&n["parent"]), s(&n["attached_to"])))
        .collect();
    let edges = graph["edges"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| format!("{}: {}->{} if {}", s(&e["id"]), s(&e["source"]), s(&e["target"]), s(&e["condition"])))
        .collect();
    (nodes, edges)
}

const CHAIN: &str = r#"
name: Chain
nodes:
  - { id: start, kind: "bpmn:startEvent", position: { x: 0, y: 100 } }
  - { id: a, kind: "bpmn:task", name: A, data: { task_type: user }, position: { x: 100, y: 80 } }
  - { id: b, kind: "bpmn:task", name: B, data: { task_type: user }, position: { x: 300, y: 80 } }
  - { id: late, kind: "bpmn:boundaryEvent", attached_to: b, data: { event_type: timer, duration: 1h, interrupting: false } }
  - { id: note_it, kind: "bpmn:task", name: Note it, data: { task_type: user }, position: { x: 300, y: 250 } }
  - { id: noted, kind: "bpmn:endEvent", position: { x: 500, y: 260 } }
  - { id: c, kind: "bpmn:task", name: C, data: { task_type: user }, position: { x: 500, y: 80 } }
  - { id: end, kind: "bpmn:endEvent", position: { x: 700, y: 100 } }
  - { id: loose, kind: "bpmn:task", name: Loose, data: { task_type: user }, position: { x: 100, y: 400 } }
edges:
  - { id: e1, from: start, to: a }
  - { id: e2, from: a, to: b }
  - { id: e3, from: b, to: c }
  - { id: e4, from: c, to: end }
  - { id: e5, from: late, to: note_it }
  - { id: e6, from: note_it, to: noted }
"#;

fn setup() -> (App, String) {
    let app = App::temporary().unwrap();
    let p = run(&app, "process_create", json!({ "source": CHAIN }))["id"].as_str().unwrap().to_string();
    (app, p)
}

#[test]
fn grouping_and_ungrouping_keep_ids_and_what_the_process_does() {
    let (app, p) = setup();
    let before = run(&app, "process_get", json!({ "process_id": p }));
    let original = meaning(&before["graph"]);

    // The boundary event on b comes with it; its path leaving the group is refused.
    let refused_path = fails(&app, "node_group", json!({ "process_id": p, "node_ids": ["a", "b"], "id": "work" }));
    assert!(refused_path.contains("path of") && refused_path.contains("leads out"), "{refused_path}");

    // A preview changes nothing and says what would.
    let preview = run(&app, "node_group", json!({ "process_id": p, "node_ids": ["a"], "id": "solo", "dry_run": true }));
    assert_eq!(preview["dry_run"], true);
    assert_eq!(preview["preview"]["subprocess"], "solo");
    assert_eq!(preview["preview"]["redirected"].as_array().unwrap().len(), 2, "{}", preview["preview"]);
    assert_eq!(run(&app, "process_get", json!({ "process_id": p }))["version"], before["version"], "a preview saves nothing");

    let grouped = run(&app, "node_group", json!({ "process_id": p, "node_ids": ["a"], "id": "solo", "name": "Solo" }));
    let g = &grouped["process"]["graph"];
    let ids: BTreeSet<&str> = g["nodes"].as_array().unwrap().iter().map(|n| n["id"].as_str().unwrap()).collect();
    assert!(ids.contains("solo") && ids.contains("solo_start") && ids.contains("solo_end"));
    let a = g["nodes"].as_array().unwrap().iter().find(|n| n["id"] == "a").unwrap();
    assert_eq!(a["parent"], "solo", "a is inside, with its id");
    let edge = |id: &str| g["edges"].as_array().unwrap().iter().find(|e| e["id"] == id).unwrap().clone();
    assert_eq!(
        (edge("e1")["source"].clone(), edge("e1")["target"].clone()),
        (json!("start"), json!("solo")),
        "the way in keeps its id"
    );
    assert_eq!(
        (edge("e2")["source"].clone(), edge("e2")["target"].clone()),
        (json!("solo"), json!("b")),
        "the way out keeps its id"
    );
    assert_eq!(grouped["process"]["warnings"], before["warnings"], "no new warnings");
    assert_eq!(grouped["preview"]["redirected"].as_array().unwrap().len(), 2);

    // It runs as before: through the new sub-process to the end.
    let item = run(&app, "item_create", json!({ "process_id": p, "name": "one" }))["id"].as_str().unwrap().to_string();
    for node in ["a", "b", "c"] {
        run(&app, "state_close", json!({ "item_id": item, "node_id": node }));
    }
    assert_eq!(run(&app, "item_get", json!({ "item_id": item }))["status"], "completed");

    // It round-trips through BPMN as a sub-process.
    let bpmn = run(&app, "process_export", json!({ "process_id": p, "format": "bpmn" }));
    let copy = run(&app, "process_create", json!({ "name": "Copy", "source": bpmn["source"], "format": "bpmn" }));
    assert_eq!(meaning(&copy["graph"]), meaning(g), "BPMN keeps the grouping");

    // Ungrouped again: the process is the one it was, ids and all.
    let ungrouped = run(&app, "node_ungroup", json!({ "process_id": p, "node_id": "solo" }));
    assert_eq!(meaning(&ungrouped["process"]["graph"]), original);
}

#[test]
fn changes_that_would_alter_the_process_are_refused_with_the_reason() {
    let (app, p) = setup();
    let version = run(&app, "process_get", json!({ "process_id": p }))["version"].clone();
    let group = |ids: Value| fails(&app, "node_group", json!({ "process_id": p, "node_ids": ids }));
    assert!(group(json!(["start", "a"])).contains("starts its scope"));
    assert!(group(json!(["c", "end"])).contains("end the new sub-process"));
    assert!(group(json!(["late"])).contains("sits on"));
    // b is entered from a, and c from b: two ways in when a is left out.
    assert!(group(json!(["b", "c", "note_it", "noted"])).contains("end the new sub-process"));
    assert!(group(json!(["loose"])).contains("nothing leads into"));
    let in_two = group(json!(["c", "note_it"]));
    assert!(in_two.contains("entered at 2 places"), "{in_two}");
    let out_two = group(json!(["a", "b", "note_it"]));
    assert!(out_two.contains("left by 2 flows") || out_two.contains("one way out"), "{out_two}");

    // A way out with a condition, or from a gate that also leads elsewhere inside.
    let gated = run(
        &app,
        "process_create",
        json!({ "source": r#"
name: Gated
nodes:
  - { id: s, kind: "bpmn:startEvent" }
  - { id: x, kind: "bpmn:task", data: { task_type: user } }
  - { id: g, kind: "bpmn:exclusiveGateway" }
  - { id: y, kind: "bpmn:task", data: { task_type: user } }
  - { id: z, kind: "bpmn:task", data: { task_type: user } }
  - { id: e, kind: "bpmn:endEvent" }
edges:
  - { from: s, to: x }
  - { id: x_g, from: x, to: g, condition: "ready = true" }
  - { id: again, from: g, to: y, condition: "again = true" }
  - { from: y, to: g }
  - { id: done, from: g, to: z }
  - { from: z, to: e }
"# }),
    )["id"]
        .as_str()
        .unwrap()
        .to_string();
    let conditioned = fails(&app, "node_group", json!({ "process_id": gated, "node_ids": ["x"] }));
    assert!(conditioned.contains("has a condition"), "{conditioned}");
    let elsewhere = fails(&app, "node_group", json!({ "process_id": gated, "node_ids": ["g", "y"] }));
    assert!(elsewhere.contains("also leads elsewhere"), "{elsewhere}");

    // An item standing in a step that would move: refused while it is there; pinned ones do not count.
    let item = run(&app, "item_create", json!({ "process_id": p, "name": "here" }))["id"].as_str().unwrap().to_string();
    let busy = fails(&app, "node_group", json!({ "process_id": p, "node_ids": ["a"] }));
    assert!(busy.contains("item 'here' is in 'A'"), "{busy}");
    run(&app, "item_delete", json!({ "item_id": item }));
    run(&app, "item_create", json!({ "process_id": p, "name": "pinned", "pin": true }));
    run(&app, "node_group", json!({ "process_id": p, "node_ids": ["a"], "id": "solo", "dry_run": true }));

    // Ungrouping a sub-process whose frame means something.
    let framed = r#"
name: Framed
nodes:
  - { id: s, kind: "bpmn:startEvent" }
  - { id: box, kind: "bpmn:subProcess", data: { multi_instance: { collection: xs, element: x } } }
  - { id: bs, kind: "bpmn:startEvent", parent: box }
  - { id: t, kind: "bpmn:task", parent: box, data: { task_type: user } }
  - { id: be, kind: "bpmn:endEvent", parent: box }
  - { id: e, kind: "bpmn:endEvent" }
edges:
  - { from: s, to: box }
  - { from: bs, to: t }
  - { from: t, to: be }
  - { from: box, to: e }
"#;
    let f = run(&app, "process_create", json!({ "source": framed }))["id"].as_str().unwrap().to_string();
    assert!(fails(&app, "node_ungroup", json!({ "process_id": f, "node_id": "box" })).contains("once per element"));
    let guarded = framed.replace(", data: { multi_instance: { collection: xs, element: x } }", "").replace(
        "  - { id: e, kind: \"bpmn:endEvent\" }",
        "  - { id: e, kind: \"bpmn:endEvent\" }\n  - { id: stop, kind: \"bpmn:boundaryEvent\", attached_to: box, data: { event_type: message, message: stop } }\n  - { id: stopped, kind: \"bpmn:endEvent\" }",
    ) + "  - { from: stop, to: stopped }\n";
    let f2 = run(&app, "process_create", json!({ "source": guarded }))["id"].as_str().unwrap().to_string();
    assert!(fails(&app, "node_ungroup", json!({ "process_id": f2, "node_id": "box" })).contains("sits on it"));

    // Moving into another scope: a connected step would make flows cross; a loose one goes in.
    run(&app, "node_group", json!({ "process_id": p, "node_ids": ["c"], "id": "box2" }));
    let crossing = fails(&app, "node_move", json!({ "process_id": p, "node_id": "b", "parent": "box2" }));
    assert!(crossing.contains("crosses the border"), "{crossing}");
    let moved = run(&app, "node_move", json!({ "process_id": p, "node_id": "loose", "parent": "box2" }));
    let loose = moved["process"]["graph"]["nodes"].as_array().unwrap().iter().find(|n| n["id"] == "loose").unwrap().clone();
    assert_eq!(loose["parent"], "box2");
    assert!(fails(&app, "node_move", json!({ "process_id": p, "node_id": "box2", "parent": "box2" })).contains("inside itself"));
    assert!(fails(&app, "node_move", json!({ "process_id": p, "node_id": "late", "parent": "box2" })).contains("sits on"));
    let _ = version;
}

const MULTI: &str = r#"
name: Multi
nodes:
  - { id: start, kind: "bpmn:startEvent", position: { x: 0, y: 100 } }
  - { id: a, kind: "bpmn:task", name: A, data: { task_type: user }, position: { x: 100, y: 80 } }
  - { id: warn, kind: "bpmn:boundaryEvent", name: Late, attached_to: a, data: { event_type: timer, duration: 1h, interrupting: false } }
  - { id: fix, kind: "bpmn:task", name: Fix, data: { task_type: user }, position: { x: 100, y: 260 } }
  - { id: inner, kind: "bpmn:subProcess", name: Inner, position: { x: 260, y: 40 }, size: { width: 300, height: 160 } }
  - { id: i_s, kind: "bpmn:startEvent", parent: inner, position: { x: 280, y: 100 } }
  - { id: x, kind: "bpmn:task", name: X, parent: inner, data: { task_type: user }, position: { x: 360, y: 80 } }
  - { id: i_e, kind: "bpmn:endEvent", parent: inner, position: { x: 500, y: 100 } }
  - { id: b, kind: "bpmn:task", name: B, data: { task_type: user }, position: { x: 620, y: 80 } }
  - { id: c, kind: "bpmn:task", name: C, data: { task_type: user }, position: { x: 800, y: 80 } }
  - { id: end, kind: "bpmn:endEvent", position: { x: 980, y: 100 } }
edges:
  - { id: f1, from: start, to: a }
  - { id: f2, from: a, to: inner }
  - { id: f3, from: i_s, to: x }
  - { id: f4, from: x, to: i_e }
  - { id: f5, from: inner, to: b }
  - { id: f6, from: warn, to: fix }
  - { id: f7, from: fix, to: b }
  - { id: f8, from: b, to: c }
  - { id: f9, from: c, to: end }
"#;

#[test]
fn several_steps_with_a_boundary_path_and_a_sub_process_inside_group_run_and_ungroup() {
    let app = App::temporary().unwrap();
    let p = run(&app, "process_create", json!({ "source": MULTI }))["id"].as_str().unwrap().to_string();
    let before = run(&app, "process_get", json!({ "process_id": p }));
    let preview = run(
        &app,
        "node_group",
        json!({ "process_id": p, "node_ids": ["a", "inner", "fix", "b"], "id": "work", "dry_run": true }),
    );
    assert_eq!(preview["preview"]["boundary_events"], json!(["warn"]), "{}", preview["preview"]);
    assert_eq!(preview["preview"]["moved"], json!(["a", "b", "fix", "inner"]));
    let grouped = run(&app, "node_group", json!({ "process_id": p, "node_ids": ["a", "inner", "fix", "b"], "id": "work" }));
    let g = &grouped["process"]["graph"];
    let parent = |id: &str| g["nodes"].as_array().unwrap().iter().find(|n| n["id"] == id).unwrap()["parent"].clone();
    for (id, want) in
        [("a", "work"), ("warn", "work"), ("fix", "work"), ("inner", "work"), ("b", "work"), ("x", "inner"), ("c", "")]
    {
        assert_eq!(parent(id).as_str().unwrap_or(""), want, "{id}");
    }
    assert_eq!(grouped["process"]["warnings"], before["warnings"]);

    // An item goes through it: into the new frame, through the nested one, out to the end.
    let item = run(&app, "item_create", json!({ "process_id": p, "name": "one" }))["id"].as_str().unwrap().to_string();
    for node in ["a", "x", "b", "c"] {
        run(&app, "state_close", json!({ "item_id": item, "node_id": node }));
    }
    assert_eq!(run(&app, "item_get", json!({ "item_id": item }))["status"], "completed");
    run(&app, "item_delete", json!({ "item_id": item }));

    let ungrouped = run(&app, "node_ungroup", json!({ "process_id": p, "node_id": "work" }));
    assert_eq!(meaning(&ungrouped["process"]["graph"]), meaning(&before["graph"]), "ungrouping gives the process back");
}

#[test]
fn a_frame_that_means_something_is_not_ungrouped_and_compensation_stays_in_its_scope() {
    let app = App::temporary().unwrap();
    let frame = |data: &str| {
        format!(
            r#"
name: Framed
nodes:
  - {{ id: s, kind: "bpmn:startEvent" }}
  - {{ id: box, kind: "bpmn:subProcess", name: Box, data: {data} }}
  - {{ id: bs, kind: "bpmn:startEvent", parent: box }}
  - {{ id: t, kind: "bpmn:task", parent: box, data: {{ task_type: user }} }}
  - {{ id: be, kind: "bpmn:endEvent", parent: box }}
  - {{ id: e, kind: "bpmn:endEvent" }}
edges:
  - {{ from: s, to: box }}
  - {{ from: bs, to: t }}
  - {{ from: t, to: be }}
  - {{ from: box, to: e }}
"#
        )
    };
    for (data, why) in [
        ("{ loop: { condition: \"again = true\" } }", "in a loop"),
        ("{ ad_hoc: true }", "ad-hoc"),
        ("{ transaction: true }", "transaction"),
        ("{ own_variables: true }", "its own variables"),
        ("{ input: { a: b } }", "maps variables"),
        ("{ output: { a: b } }", "maps variables"),
        ("{ multi_instance: { collection: xs, element: x } }", "once per element"),
    ] {
        let id = run(&app, "process_create", json!({ "source": frame(data) }))["id"].as_str().unwrap().to_string();
        let refused = fails(&app, "node_ungroup", json!({ "process_id": id, "node_id": "box" }));
        assert!(refused.contains(why), "{data}: {refused}");
        // And nothing changed.
        assert_eq!(run(&app, "process_get", json!({ "process_id": id }))["version"], 1, "{data}");
    }
    // A plain one is ungrouped.
    let plain = run(&app, "process_create", json!({ "source": frame("{}") }))["id"].as_str().unwrap().to_string();
    run(&app, "node_ungroup", json!({ "process_id": plain, "node_id": "box" }));

    // Compensation: an action that can be undone, its handler and the throw that undoes what completed in its scope.
    let comp = run(
        &app,
        "process_create",
        json!({ "source": r#"
name: Compensated
nodes:
  - { id: s, kind: "bpmn:startEvent" }
  - { id: book, kind: "bpmn:task", name: Book, data: { task_type: user } }
  - { id: undo_on, kind: "bpmn:boundaryEvent", attached_to: book, data: { event_type: compensation } }
  - { id: cancel, kind: "bpmn:task", name: Cancel booking, data: { task_type: user, for_compensation: true } }
  - { id: check, kind: "bpmn:task", name: Check, data: { task_type: user } }
  - { id: undo_all, kind: "bpmn:intermediateEvent", name: Undo all, data: { event_type: compensation, throw: true } }
  - { id: e, kind: "bpmn:endEvent" }
edges:
  - { from: s, to: book }
  - { from: book, to: check }
  - { from: check, to: undo_all }
  - { from: undo_all, to: e }
  - { kind: "bpmn:association", from: undo_on, to: cancel }
"# }),
    )["id"]
        .as_str()
        .unwrap()
        .to_string();
    let book = fails(&app, "node_group", json!({ "process_id": comp, "node_ids": ["book"] }));
    assert!(book.contains("compensation"), "{book}");
    let check = fails(&app, "node_group", json!({ "process_id": comp, "node_ids": ["check"] }));
    assert!(check.contains("compensates what completed in its scope"), "{check}");
}

/// The diagram with `id` put in scope `parent` (and the boundary events on it with it).
fn reparent(graph: &Value, id: &str, parent: Option<&str>) -> Value {
    let mut g = graph.clone();
    for n in g["nodes"].as_array_mut().unwrap() {
        if n["id"] == id || n["attached_to"] == id {
            n["parent"] = parent.map(|p| json!(p)).unwrap_or(Value::Null);
        }
    }
    g
}

fn graph_of(app: &App, p: &str) -> Value {
    run(app, "process_get", json!({ "process_id": p }))["graph"].clone()
}

#[test]
fn undo_and_redo_are_checked_as_grouping_is() {
    // The editor's undo sends back a whole earlier diagram (process_update): a step changing scope
    // that way is refused for the same reasons node_group, node_ungroup and node_move refuse it.
    let (app, p) = setup();
    let ungrouped = graph_of(&app, &p);
    run(&app, "node_group", json!({ "process_id": p, "node_ids": ["a"], "id": "solo" }));
    let grouped = graph_of(&app, &p);
    run(&app, "node_ungroup", json!({ "process_id": p, "node_id": "solo" }));

    // An item now stands in A: undoing the ungroup would move it into another scope under it.
    let item = run(&app, "item_create", json!({ "process_id": p, "name": "here" }))["id"].as_str().unwrap().to_string();
    let undo = fails(&app, "process_update", json!({ "process_id": p, "graph": grouped }));
    assert!(undo.contains("item 'here' is in 'A'"), "{undo}");
    assert_eq!(meaning(&graph_of(&app, &p)), meaning(&ungrouped), "a refused undo changes nothing");
    // An edit that moves no step between scopes is not affected: the item stays where it is.
    let mut renamed = graph_of(&app, &p);
    renamed["nodes"].as_array_mut().unwrap().iter_mut().find(|n| n["id"] == "c").unwrap()["name"] = json!("C again");
    run(&app, "process_update", json!({ "process_id": p, "graph": renamed }));
    // Once the item is gone, the same undo, and its redo, go through.
    run(&app, "item_delete", json!({ "item_id": item }));
    run(&app, "process_update", json!({ "process_id": p, "graph": grouped }));
    run(&app, "process_update", json!({ "process_id": p, "graph": ungrouped }));
    // A pinned item does not follow the live definition: it does not hold the undo back.
    run(&app, "item_create", json!({ "process_id": p, "name": "pinned", "pin": true }));
    run(&app, "process_update", json!({ "process_id": p, "graph": grouped }));

    // Undoing the making of a frame that means something (here a transaction) would take its steps out.
    let tx = run(
        &app,
        "process_create",
        json!({ "source": r#"
name: Booking
nodes:
  - { id: s, kind: "bpmn:startEvent" }
  - { id: box, kind: "bpmn:subProcess", name: Box, data: { transaction: true } }
  - { id: bs, kind: "bpmn:startEvent", parent: box }
  - { id: t, kind: "bpmn:task", name: T, parent: box, data: { task_type: user } }
  - { id: be, kind: "bpmn:endEvent", parent: box }
  - { id: e, kind: "bpmn:endEvent" }
edges:
  - { from: s, to: box }
  - { from: bs, to: t }
  - { from: t, to: be }
  - { from: box, to: e }
"# }),
    )["id"]
        .as_str()
        .unwrap()
        .to_string();
    let mut unframed = reparent(&graph_of(&app, &tx), "t", None);
    unframed["nodes"].as_array_mut().unwrap().retain(|n| !["box", "bs", "be"].contains(&n["id"].as_str().unwrap()));
    unframed["edges"].as_array_mut().unwrap().retain(|e| {
        let ends = [e["source"].as_str().unwrap(), e["target"].as_str().unwrap()];
        !ends.iter().any(|x| ["box", "bs", "be"].contains(x))
    });
    let lost = fails(&app, "process_update", json!({ "process_id": tx, "graph": unframed }));
    assert!(lost.contains("'Box' cannot lose its steps") && lost.contains("transaction"), "{lost}");

    // Compensation stays in its scope: neither the action that can be undone nor a step of the scope
    // a compensation throw undoes may be moved into a frame by sending the diagram.
    let comp = run(
        &app,
        "process_create",
        json!({ "source": r#"
name: Compensated
nodes:
  - { id: s, kind: "bpmn:startEvent" }
  - { id: book, kind: "bpmn:task", name: Book, data: { task_type: user } }
  - { id: undo_on, kind: "bpmn:boundaryEvent", attached_to: book, data: { event_type: compensation } }
  - { id: cancel, kind: "bpmn:task", name: Cancel booking, data: { task_type: user, for_compensation: true } }
  - { id: check, kind: "bpmn:task", name: Check, data: { task_type: user } }
  - { id: undo_all, kind: "bpmn:intermediateEvent", name: Undo all, data: { event_type: compensation, throw: true } }
  - { id: e, kind: "bpmn:endEvent" }
  - { id: side, kind: "bpmn:subProcess", name: Side }
  - { id: ss, kind: "bpmn:startEvent", parent: side }
  - { id: se, kind: "bpmn:endEvent", parent: side }
  - { id: holder, kind: "bpmn:dataObject", name: Holder, data: { variable: total } }
edges:
  - { from: s, to: book }
  - { from: book, to: check }
  - { from: check, to: undo_all }
  - { from: undo_all, to: e }
  - { kind: "bpmn:association", from: undo_on, to: cancel }
  - { from: ss, to: se }
"# }),
    )["id"]
        .as_str()
        .unwrap()
        .to_string();
    let g = graph_of(&app, &comp);
    let book = fails(&app, "process_update", json!({ "process_id": comp, "graph": reparent(&g, "book", Some("side")) }));
    assert!(book.contains("takes part in compensation"), "{book}");
    let check = fails(&app, "process_update", json!({ "process_id": comp, "graph": reparent(&g, "check", Some("side")) }));
    assert!(check.contains("compensates what completed in its scope"), "{check}");
    let holder = fails(&app, "process_update", json!({ "process_id": comp, "graph": reparent(&g, "holder", Some("side")) }));
    assert!(holder.contains("holds a variable of its scope"), "{holder}");
    assert_eq!(run(&app, "process_get", json!({ "process_id": comp }))["version"], 1, "nothing was saved");
}
