//! End-to-end checks on the operation registry, using a throwaway store.

use serde_json::{Value, json};
use tracegate::db::App;
use tracegate::ops;

fn app() -> App {
    let app = App::temporary().unwrap();
    tracegate::seed::seed(&app).unwrap();
    app
}

fn run(app: &App, op: &str, input: Value) -> Value {
    app.run(op, input.clone(), "cli").unwrap_or_else(|e| panic!("{op} {input} failed: {e}"))
}

fn template_id(app: &App, name_part: &str) -> String {
    let list = run(app, "template_list", json!({}));
    list["templates"].as_array().unwrap().iter().find(|t| t["name"].as_str().unwrap().contains(name_part)).unwrap()["id"]
        .as_str()
        .unwrap()
        .to_string()
}

fn current(item: &Value) -> Vec<String> {
    item["tracking"]["current"].as_array().unwrap().iter().map(|v| v["node_name"].as_str().unwrap().to_string()).collect()
}

fn close(app: &App, item_id: &str, outcome: Option<&str>) -> Value {
    run(app, "state_close", json!({ "item_id": item_id, "outcome": outcome, "actor": "test" }))
}

#[test]
fn every_operation_is_exposed_as_rest_route_and_mcp_tool() {
    let registry: Vec<_> = ops::surface().collect();
    let tools = tracegate::mcp::tools();
    let openapi = ops::openapi();
    assert!(registry.len() >= 40);
    let mut names = std::collections::HashSet::new();
    for op in ops::registry() {
        assert!(names.insert(op.name), "duplicate operation name {}", op.name);
    }
    // The desktop's own workers take and report jobs; no route or tool lets anyone else.
    for internal in ["job_claim", "job_heartbeat", "job_complete", "job_fail"] {
        assert!(ops::find(internal).is_some_and(|op| op.internal), "{internal} must be internal");
        assert!(tools.iter().all(|t| t.name != internal), "{internal} is an MCP tool");
        assert!(ops::find_public(internal).is_none());
    }
    for op in registry.iter().copied() {
        assert_eq!(op.schema["type"], "object", "{} input must be an object", op.name);
        for p in op.path_params() {
            assert!(op.schema["properties"].get(p).is_some(), "{}: path parameter {p} is not an input field", op.name);
        }
        let path = &openapi["paths"][format!("/api{}", op.path)][op.method.to_lowercase()];
        assert_eq!(path["operationId"], op.name, "no REST route for {}", op.name);
        // What a person decides alone (sharing a private project; confirming, approving or settling
        // a bypass, and who may; people's keys) is not offered to agents. An agent may ask for a bypass, and read.
        let bypass_by_person = [
            "bypass_confirm",
            "bypass_approve",
            "bypass_refuse",
            "bypass_withdraw",
            "bypass_configure",
            "bypass_rule",
            "bypass_people",
        ];
        assert_eq!(!op.agents && op.name.starts_with("bypass_"), bypass_by_person.contains(&op.name), "{}", op.name);
        if !op.agents {
            // People's keys (passkeys) are touched by people only.
            assert!(
                op.name.starts_with("share_") || op.name.starts_with("person_") || bypass_by_person.contains(&op.name),
                "{} is kept from agents",
                op.name
            );
            assert!(tools.iter().all(|t| t.name != op.name), "{} is an MCP tool", op.name);
            continue;
        }
        let tool = tools.iter().find(|t| t.name == op.name).unwrap_or_else(|| panic!("no MCP tool for {}", op.name));
        assert_eq!(Value::Object((*tool.input_schema).clone()), op.schema);
        let path = &openapi["paths"][format!("/api{}", op.path)][op.method.to_lowercase()];
        assert_eq!(path["operationId"], op.name, "no REST route for {}", op.name);
    }
    assert_eq!(tools.len(), registry.iter().filter(|o| o.agents).count());
    // Building the router panics on conflicting or malformed routes.
    let app = std::sync::Arc::new(App::temporary().unwrap());
    let _ =
        tracegate::http::router(app, tracegate::http::HttpOptions { static_dir: None, token: "t".repeat(32), mounted: vec![] });
}

#[test]
fn port_process_with_rework_loops() {
    let app = app();
    let process = run(
        &app,
        "process_create_from_template",
        json!({ "template_id": template_id(&app, "Codebase port"), "name": "Port of solver" }),
    );
    assert!(process["warnings"].as_array().unwrap().is_empty(), "{}", process["warnings"]);
    assert_eq!(process["rework_edges"].as_array().unwrap().len(), 5, "{}", process["rework_edges"]);
    // Guidance notes travel from the template to the process.
    assert_eq!(process["attachments"]["files_mapped"]["process_notes"], 1);
    let pid = process["id"].as_str().unwrap();

    let item = run(
        &app,
        "item_create",
        json!({ "process_id": pid, "name": "solver-core", "external_ref": "https://example.com/solver" }),
    );
    let id = item["id"].as_str().unwrap().to_string();
    // The start event and the merge gate pass through; the item waits in the first action.
    assert_eq!(current(&item), ["Fortran inventory"]);
    assert_eq!(item["status"], "in_progress");

    assert_eq!(current(&close(&app, &id, None)), ["All files mapped?"]);
    // A gate needs an outcome.
    let err = app.run("state_close", json!({ "item_id": id }), "cli").unwrap_err();
    assert!(err.to_string().contains("exactly one outcome"), "{err}");
    // First rework loop: no -> Fix setup -> back to the inventory.
    assert_eq!(current(&close(&app, &id, Some("no"))), ["Fix setup"]);
    assert_eq!(current(&close(&app, &id, None)), ["Fortran inventory"]);
    close(&app, &id, None);
    assert_eq!(current(&close(&app, &id, Some("yes"))), ["Reference outputs"]);
    close(&app, &id, None);
    // The wait event holds the item until it is closed.
    assert_eq!(current(&close(&app, &id, Some("yes"))), ["Wait for Rust commit"]);
    assert_eq!(current(&close(&app, &id, None)), ["Cargo checks"]);
    close(&app, &id, None);
    // Second rework loop, with the reason recorded on the gate.
    let back = run(&app, "state_close", json!({ "item_id": id, "outcome": "no", "note": "clippy failures", "actor": "ci" }));
    assert_eq!(current(&back), ["Wait for Rust commit"]);
    assert_eq!(back["tracking"]["nodes"]["wait_commit"]["visits"], 2);
    assert_eq!(back["tracking"]["rework_count"], 2, "one setup loop and one verification loop");
    assert_eq!(back["attachments"]["checks_pass"]["item_notes"], 1);
    assert_eq!(back["tracking"]["edges"]["e_checks_pass_verify_merge"], 1);

    close(&app, &id, None); // wait
    close(&app, &id, None); // cargo checks
    close(&app, &id, Some("yes"));
    close(&app, &id, None); // numerical equivalence
    close(&app, &id, Some("yes"));
    close(&app, &id, None); // performance
    let at_signoff = close(&app, &id, Some("Sign-off")); // outcome by target name
    // Sign-off is manual: reached but not started.
    assert!(current(&at_signoff).is_empty());
    assert_eq!(at_signoff["tracking"]["pending"][0]["node_name"], "Sign-off");
    assert_eq!(at_signoff["tracking"]["actions"][0]["action"], "start");
    let err = app.run("state_close", json!({ "item_id": id }), "cli").unwrap_err();
    assert_eq!(err.code(), "conflict");
    assert_eq!(current(&run(&app, "state_start", json!({ "item_id": id, "actor": "owner" }))), ["Sign-off"]);

    // Evidence on an action: a text document and a link.
    let doc = run(
        &app,
        "document_add",
        json!({ "item_id": id, "node_id": "sign_off", "name": "sign-off.md", "text": "# Approved\n", "author": "owner" }),
    );
    assert_eq!(doc["media_type"], "text/markdown");
    assert!(doc["visit_id"].is_string());
    run(&app, "document_add", json!({ "item_id": id, "node_id": "Sign-off", "url": "https://example.com/report" }));
    let read = run(&app, "document_read", json!({ "document_id": doc["id"] }));
    assert_eq!(read["content"], "# Approved\n");

    close(&app, &id, None);
    let done = close(&app, &id, Some("yes"));
    assert_eq!(done["status"], "completed");
    assert_eq!(done["tracking"]["progress"]["percent"], 100);
    assert_eq!(done["attachments"]["sign_off"]["item_documents"], 2);

    let history = run(&app, "item_history", json!({ "item_id": id }));
    let events = history["events"].as_array().unwrap();
    assert!(events.iter().any(|e| e["kind"] == "note" && e["text"] == "clippy failures"));
    assert!(events.iter().any(|e| e["text"] == "Closed 'Checks pass?' with outcome 'no'" && e["actor"] == "ci"));
    assert!(events.windows(2).all(|w| w[0]["at"].as_str() <= w[1]["at"].as_str()));

    let overview = run(&app, "report_overview", json!({}));
    assert_eq!(overview["summary"]["by_status"]["completed"], 1);
    assert_eq!(overview["items"][0]["documents"], 2);
    let report = run(&app, "report_process", json!({ "process_id": pid }));
    let wait = report["nodes"].as_array().unwrap().iter().find(|n| n["node_id"] == "wait_commit").unwrap();
    assert_eq!(wait["entries"], 2);
    assert_eq!(wait["rework_entries"], 1);

    let audit = run(&app, "audit_list", json!({ "item_id": id, "limit": 500 }));
    assert!(audit["entries"].as_array().unwrap().iter().any(|e| e["op"] == "state_close" && e["actor"] == "ci"));

    // A state an item sits in cannot be removed; an idle one can.
    let other = run(&app, "item_create", json!({ "process_id": pid, "name": "solver-io" }));
    assert_eq!(current(&other), ["Fortran inventory"]);
    let err = app.run("node_remove", json!({ "process_id": pid, "node_id": "inventory" }), "cli").unwrap_err();
    assert_eq!(err.code(), "conflict");
    // Deleting a process with items needs force.
    assert_eq!(app.run("process_delete", json!({ "process_id": pid }), "cli").unwrap_err().code(), "conflict");
    run(&app, "process_delete", json!({ "process_id": pid, "force": true }));
}

#[test]
fn templates_round_trip_with_their_documents() {
    let app = app();
    let process = run(
        &app,
        "process_create",
        json!({ "name": "Review", "source": "nodes:\n  - {id: s, kind: 'bpmn:startEvent'}\n  - {id: a, kind: 'bpmn:task', name: Draft}\n  - {id: g, kind: 'bpmn:exclusiveGateway', name: Good?}\nedges:\n  - {from: s, to: a}\n  - {from: a, to: g}\n  - {from: g, to: a, name: redo}\n" }),
    );
    let pid = process["id"].as_str().unwrap();
    // Positions and edge sides were filled in.
    assert!(process["graph"]["nodes"][0]["position"]["x"].is_number());
    assert_eq!(process["graph"]["edges"][2]["source_handle"], "bottom");
    run(&app, "document_add", json!({ "process_id": pid, "node_id": "g", "name": "checklist.txt", "text": "1. read it" }));
    run(&app, "note_add", json!({ "process_id": pid, "node_id": "a", "body": "Use the house style." }));

    let template = run(&app, "template_create_from_process", json!({ "process_id": pid }));
    assert_eq!(template["kind"], "template");
    assert_eq!(template["attachments"]["g"]["process_documents"], 1);
    // Templates hold no items.
    assert_eq!(
        app.run("item_create", json!({ "process_id": template["id"], "name": "x" }), "cli").unwrap_err().code(),
        "invalid"
    );

    let copy = run(&app, "process_create_from_template", json!({ "template_id": template["id"], "name": "Review 2" }));
    let docs = run(&app, "document_list", json!({ "process_id": copy["id"], "node_id": "g" }));
    let read = run(&app, "document_read", json!({ "document_id": docs["documents"][0]["id"] }));
    assert_eq!(read["content"], "1. read it");
    // Deleting the original leaves the copy's file intact.
    run(&app, "process_delete", json!({ "process_id": pid }));
    assert_eq!(run(&app, "document_read", json!({ "document_id": docs["documents"][0]["id"] }))["content"], "1. read it");

    // Granular editing, as an MCP client would do it.
    let cid = copy["id"].as_str().unwrap();
    let added = run(&app, "node_add", json!({ "process_id": cid, "kind": "bpmn:endEvent", "name": "Done" }));
    let end = added["node"]["id"].as_str().unwrap();
    run(&app, "edge_add", json!({ "process_id": cid, "source": "g", "target": end, "name": "ok" }));
    run(&app, "node_update", json!({ "process_id": cid, "node_id": "g", "id": "gate", "trigger": "manual" }));
    let got = run(&app, "process_get", json!({ "process_id": cid }));
    assert_eq!(got["resolved"]["gate"]["trigger"], "manual");
    assert_eq!(got["attachments"]["gate"]["process_documents"], 1, "attachments follow a renamed node");
    assert!(got["warnings"].as_array().unwrap().is_empty(), "{}", got["warnings"]);
    // Stale writers are refused.
    let err = app.run("process_update", json!({ "process_id": cid, "name": "x", "expected_version": 1 }), "cli").unwrap_err();
    assert_eq!(err.code(), "conflict");
}

#[test]
fn parallel_split_and_join() {
    let app = app();
    let yaml = "name: Parallel\nnodes:\n  - {id: s, kind: 'bpmn:startEvent'}\n  - {id: split, kind: 'bpmn:parallelGateway'}\n  - {id: a, kind: 'bpmn:task', name: A}\n  - {id: b, kind: 'bpmn:task', name: B}\n  - {id: join, kind: 'bpmn:parallelGateway'}\n  - {id: e, kind: 'bpmn:endEvent'}\nedges:\n  - {from: s, to: split}\n  - {from: split, to: a}\n  - {from: split, to: b}\n  - {from: a, to: join}\n  - {from: b, to: join}\n  - {from: join, to: e}\n";
    let process = run(&app, "process_create", json!({ "source": yaml }));
    let item = run(&app, "item_create", json!({ "process_id": process["id"], "name": "x" }));
    let id = item["id"].as_str().unwrap();
    assert_eq!(current(&item), ["A", "B"]);
    // With two active states the caller must say which one.
    assert_eq!(app.run("state_close", json!({ "item_id": id }), "cli").unwrap_err().code(), "invalid");
    let half = run(&app, "state_close", json!({ "item_id": id, "node_id": "A" }));
    assert_eq!(half["status"], "in_progress");
    assert_eq!(half["tracking"]["waiting"].as_array().unwrap().len(), 1);
    let done = run(&app, "state_close", json!({ "item_id": id, "node_id": "b" }));
    assert_eq!(done["status"], "completed");
}

#[test]
fn bpmn_export_and_import_round_trip() {
    let app = app();
    for name in ["Codebase port", "Delivery value stream"] {
        let tid = template_id(&app, name);
        let original = run(&app, "process_get", json!({ "process_id": tid }));
        let xml = run(&app, "process_export", json!({ "process_id": tid, "format": "bpmn" }));
        let xml = xml["source"].as_str().unwrap();
        assert!(xml.contains("<bpmn:definitions") && xml.contains("bpmndi:BPMNShape"));
        let copy = run(&app, "process_create", json!({ "name": "copy", "source": xml }));
        assert!(copy.get("import_warnings").is_none(), "{}", copy["import_warnings"]);
        assert_eq!(copy["graph"], original["graph"], "{name}: BPMN round trip changed the diagram");
        // YAML round trip as well.
        let yaml = run(&app, "process_export", json!({ "process_id": tid }));
        let again = run(&app, "process_create", json!({ "name": "copy2", "source": yaml["source"] }));
        assert_eq!(again["graph"], original["graph"]);
    }
}

#[test]
fn imports_a_file_written_by_another_bpmn_tool() {
    let app = app();
    let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<definitions xmlns="http://www.omg.org/spec/BPMN/20100524/MODEL" xmlns:bpmndi="http://www.omg.org/spec/BPMN/20100524/DI" xmlns:dc="http://www.omg.org/spec/DD/20100524/DC" xmlns:di="http://www.omg.org/spec/DD/20100524/DI" id="Definitions_1" targetNamespace="http://bpmn.io/schema/bpmn">
  <process id="Process_1" name="Order handling" isExecutable="true">
    <startEvent id="StartEvent_1" name="Order received"><outgoing>Flow_1</outgoing></startEvent>
    <userTask id="Activity_check" name="Check order"><documentation>Verify stock.</documentation></userTask>
    <exclusiveGateway id="Gateway_ok" name="In stock?" />
    <endEvent id="Event_done" name="Shipped" />
    <endEvent id="Event_rejected" name="Rejected"><terminateEventDefinition id="t1" /></endEvent>
    <sequenceFlow id="Flow_1" sourceRef="StartEvent_1" targetRef="Activity_check" />
    <sequenceFlow id="Flow_2" sourceRef="Activity_check" targetRef="Gateway_ok" />
    <sequenceFlow id="Flow_3" name="yes" sourceRef="Gateway_ok" targetRef="Event_done" />
    <sequenceFlow id="Flow_4" name="no" sourceRef="Gateway_ok" targetRef="Event_rejected" />
  </process>
  <bpmndi:BPMNDiagram id="BPMNDiagram_1">
    <bpmndi:BPMNPlane id="BPMNPlane_1" bpmnElement="Process_1">
      <bpmndi:BPMNShape id="s1" bpmnElement="StartEvent_1"><dc:Bounds x="152" y="102" width="36" height="36" /></bpmndi:BPMNShape>
      <bpmndi:BPMNShape id="s2" bpmnElement="Activity_check"><dc:Bounds x="240" y="80" width="100" height="80" /></bpmndi:BPMNShape>
      <bpmndi:BPMNShape id="s3" bpmnElement="Gateway_ok" isMarkerVisible="true"><dc:Bounds x="395" y="95" width="50" height="50" /></bpmndi:BPMNShape>
      <bpmndi:BPMNShape id="s4" bpmnElement="Event_done"><dc:Bounds x="502" y="102" width="36" height="36" /></bpmndi:BPMNShape>
      <bpmndi:BPMNShape id="s5" bpmnElement="Event_rejected"><dc:Bounds x="502" y="212" width="36" height="36" /></bpmndi:BPMNShape>
      <bpmndi:BPMNEdge id="e4" bpmnElement="Flow_4"><di:waypoint x="420" y="145" /><di:waypoint x="420" y="230" /><di:waypoint x="502" y="230" /></bpmndi:BPMNEdge>
    </bpmndi:BPMNPlane>
  </bpmndi:BPMNDiagram>
</definitions>"#;
    let p = run(&app, "process_create", json!({ "source": xml }));
    assert_eq!(p["name"], "Order handling");
    let nodes = p["graph"]["nodes"].as_array().unwrap();
    let check = nodes.iter().find(|n| n["id"] == "Activity_check").unwrap();
    assert_eq!(check["data"]["task_type"], "user");
    assert_eq!(check["description"], "Verify stock.");
    assert_eq!(check["position"], json!({ "x": 240.0, "y": 80.0 }));
    assert_eq!(check["size"], json!({ "width": 100.0, "height": 80.0 }));
    let rejected = p["graph"]["edges"].as_array().unwrap().iter().find(|e| e["id"] == "Flow_4").unwrap();
    assert_eq!((rejected["source_handle"].as_str(), rejected["target_handle"].as_str()), (Some("bottom"), Some("left")));

    let item = run(&app, "item_create", json!({ "process_id": p["id"], "name": "order 1" }));
    let id = item["id"].as_str().unwrap();
    close(&app, id, None);
    assert_eq!(close(&app, id, Some("no"))["status"], "completed");
}

const LANES: &str = r#"
name: Build and test
nodes:
  - { id: lane_dev, kind: "bpmn:lane", name: Developer, position: { x: 40, y: 40 }, size: { width: 700, height: 200 } }
  - { id: lane_qa, kind: "bpmn:lane", name: QA, position: { x: 40, y: 240 }, size: { width: 700, height: 200 } }
  - { id: s, kind: "bpmn:startEvent", position: { x: 100, y: 122 } }
  - { id: build, kind: "bpmn:task", name: Build, description: "Compile & package <all>.", position: { x: 200, y: 105 } }
  - { id: test, kind: "bpmn:task", name: Test, position: { x: 400, y: 305 }, data: { task_type: service } }
  - { id: e, kind: "bpmn:endEvent", position: { x: 620, y: 322 }, data: { event_type: terminate } }
  - { id: spec, kind: "bpmn:dataObject", name: Spec, position: { x: 230, y: 50 } }
  - { id: results, kind: "bpmn:dataStore", name: Results, position: { x: 560, y: 260 } }
  - { id: remark, kind: "bpmn:textAnnotation", name: "Nightly only", position: { x: 420, y: 250 } }
edges:
  - { from: s, to: build }
  - { from: build, to: test }
  - { from: test, to: e }
  - { from: spec, to: build, kind: "bpmn:association" }
  - { from: remark, to: test, kind: "bpmn:association" }
  - { from: test, to: results, kind: "bpmn:association" }
  - { id: handover, from: build, to: test, kind: "bpmn:messageFlow", name: handover }
"#;

fn by_id(graph: &Value, key: &str) -> Vec<Value> {
    let mut list = graph[key].as_array().unwrap().clone();
    list.sort_by_key(|v| v["id"].as_str().unwrap().to_string());
    list
}

#[test]
fn bpmn_round_trip_with_lanes_artifacts_and_message_flow() {
    let app = app();
    let original = run(&app, "process_create", json!({ "source": LANES }));
    let xml = run(&app, "process_export", json!({ "process_id": original["id"], "format": "bpmn" }));
    let xml = xml["source"].as_str().unwrap();
    for expected in [
        "<bpmn:laneSet",
        "<bpmn:flowNodeRef>build</bpmn:flowNodeRef>",
        "<bpmn:messageFlow",
        "<bpmn:dataStoreReference",
        "<bpmn:terminateEventDefinition",
        "Compile &amp; package &lt;all&gt;.",
    ] {
        assert!(xml.contains(expected), "export lacks {expected}");
    }
    let copy = run(&app, "process_create", json!({ "name": "copy", "source": xml }));
    assert!(copy.get("import_warnings").is_none(), "{}", copy["import_warnings"]);
    // The pool written around the lanes for other tools must not come back as an element.
    assert_eq!(by_id(&copy["graph"], "nodes"), by_id(&original["graph"], "nodes"));
    assert_eq!(by_id(&copy["graph"], "edges"), by_id(&original["graph"], "edges"));

    // A drawn pool survives as a pool.
    let with_pool = LANES.replace("name: Developer,", "name: Team,").replace(
        "{ id: lane_qa, kind: \"bpmn:lane\", name: QA,",
        "{ id: lane_qa, kind: \"bpmn:lane\", name: QA, data: { pool: true },",
    );
    let pooled = run(&app, "process_create", json!({ "source": with_pool }));
    let xml = run(&app, "process_export", json!({ "process_id": pooled["id"], "format": "bpmn" }));
    let again = run(&app, "process_create", json!({ "name": "copy", "source": xml["source"] }));
    assert_eq!(by_id(&again["graph"], "nodes"), by_id(&pooled["graph"], "nodes"));
}

#[test]
fn editing_a_process_as_code() {
    let app = app();
    let process = run(
        &app,
        "process_create",
        json!({ "name": "Review", "source": "nodes:\n  - {id: s, kind: 'bpmn:startEvent'}\n  - {id: a, kind: 'bpmn:task', name: Draft}\nedges:\n  - {from: s, to: a}\n" }),
    );
    let pid = process["id"].as_str().unwrap();
    let item = run(&app, "item_create", json!({ "process_id": pid, "name": "doc" }));
    assert_eq!(current(&item), ["Draft"]);

    // Export, change the text, import: a renamed step and a new gate with a rework loop.
    let yaml = run(&app, "process_export", json!({ "process_id": pid, "format": "yaml" }));
    let edited = yaml["source"].as_str().unwrap().replace("name: Draft", "name: Write draft").replace(
        "edges:",
        "- id: ok\n  kind: bpmn:exclusiveGateway\n  name: Good?\nedges:\n- {from: a, to: ok}\n- {from: ok, to: a, name: redo}",
    );
    let updated = run(&app, "process_import", json!({ "process_id": pid, "source": edited, "expected_version": 1 }));
    assert_eq!(updated["version"], 2);
    assert_eq!(updated["rework_edges"], json!(["e_ok_a"]));
    let ok = updated["graph"]["nodes"].as_array().unwrap().iter().find(|n| n["id"] == "ok").unwrap();
    assert!(ok["position"]["x"].is_number(), "the node added in code was placed");
    // The item already in the process follows the edited diagram.
    assert_eq!(current(&close(&app, item["id"].as_str().unwrap(), None)), ["Good?"]);

    // Stale text is refused, broken text explains itself, and a state in use cannot be dropped.
    let stale =
        app.run("process_import", json!({ "process_id": pid, "source": edited, "expected_version": 1 }), "cli").unwrap_err();
    assert_eq!(stale.code(), "conflict");
    let broken = app
        .run("process_import", json!({ "process_id": pid, "source": "nodes:\n  - {id: x, kind: 'bpmn:nope'}\n" }), "cli")
        .unwrap_err();
    assert!(broken.to_string().contains("unknown kind 'bpmn:nope'"), "{broken}");
    let dropped = app
        .run("process_import", json!({ "process_id": pid, "source": "nodes:\n  - {id: s, kind: 'bpmn:startEvent'}\n" }), "cli")
        .unwrap_err();
    assert!(dropped.to_string().contains("'Good?' cannot be removed: item 'doc' is currently in that state"), "{dropped}");
    assert_eq!(run(&app, "process_get", json!({ "process_id": pid }))["version"], 2, "failed imports change nothing");
}

// ---------------------------------------------------------------- execution

fn automated(app: &App) -> (String, Value) {
    let process = run(
        app,
        "process_create_from_template",
        json!({ "template_id": template_id(app, "Automated checks"), "name": "Automated" }),
    );
    assert!(process["warnings"].as_array().unwrap().is_empty(), "{}", process["warnings"]);
    assert_eq!(process["resolved"]["checks"]["performer"], "worker");
    assert_eq!(process["resolved"]["checks_pass"]["performer"], "engine");
    assert_eq!(process["resolved"]["pause"]["performer"], "timer");
    assert_eq!(process["resolved"]["sign_off"]["performer"], "person");
    assert_eq!(process["resolved"]["approved"]["performer"], "person");
    let item = run(app, "item_create", json!({ "process_id": process["id"], "name": "solver-core" }));
    (item["id"].as_str().unwrap().to_string(), item)
}

fn claim(app: &App, worker: &str) -> Value {
    run(app, "job_claim", json!({ "worker": worker }))["job"].clone()
}

fn item(app: &App, id: &str) -> Value {
    run(app, "item_get", json!({ "item_id": id }))
}

/// Plays the worker by hand: every job handed out, what was reported, and where the item went.
#[test]
fn engine_hands_out_jobs_and_decides_gates() {
    let app = app();
    let (id, created) = automated(&app);
    // Registering already queued the first command; nothing ran inside the call.
    assert_eq!(current(&created), ["Prepare"]);
    assert_eq!(created["tracking"]["actions"][0]["performer"], "worker");
    assert_eq!(created["tracking"]["actions"][0]["job"]["status"], "queued");
    // No worker has shown up yet, and the item says so instead of just sitting there.
    assert!(
        created["tracking"]["problems"][0]
            .as_str()
            .unwrap()
            .contains("No worker of this desktop is running, so the pool 'default'")
    );
    // Workers that serve other pools only: the item says how the desktop was started.
    assert!(run(&app, "job_claim", json!({ "worker": "elsewhere", "pools": ["farm"] }))["job"].is_null());
    let said = item(&app, &id)["tracking"]["problems"][0].as_str().unwrap().to_string();
    assert!(said.contains("No worker of this desktop serves the pool 'default'") && said.contains("--pool"), "{said}");

    let job = claim(&app, "w1");
    assert!(item(&app, &id)["tracking"]["problems"].as_array().unwrap().is_empty(), "a worker is there now");
    assert_eq!(job["node"]["id"], "prepare");
    assert_eq!(job["item"]["name"], "solver-core");
    assert!(job["spec"]["command"].as_str().unwrap().contains("inventory"));
    assert!(claim(&app, "w2").is_null(), "a job is handed out once");
    let token = job["token"].as_str().unwrap();
    assert_eq!(run(&app, "job_heartbeat", json!({ "job_id": job["id"], "token": token }))["continue"], true);
    assert_eq!(run(&app, "job_heartbeat", json!({ "job_id": job["id"], "token": "stolen" }))["continue"], false);
    let wrong = app.run("job_complete", json!({ "job_id": job["id"], "token": "stolen", "exit_code": 0 }), "cli");
    assert!(wrong.unwrap_err().to_string().contains("no longer assigned"));
    run(
        &app,
        "job_complete",
        json!({ "job_id": job["id"], "token": token, "exit_code": 0, "output": { "files": 3 }, "log": "$ prepare\nok\n" }),
    );

    // The result is a variable under the node's id, the log is evidence on the state.
    let now = item(&app, &id);
    assert_eq!(now["variables"]["prepare"]["ok"], true);
    assert_eq!(now["variables"]["prepare"]["files"], 3);
    assert_eq!(now["variables"]["prepare"]["worker"], "w1");
    assert_eq!(now["attachments"]["prepare"]["item_documents"], 1);
    assert_eq!(current(&now), ["Run checks"], "the merge gate passes through");

    // The checks fail: allowed, so it is a result. The gate takes its default flow and a timer starts.
    let job = claim(&app, "w1");
    assert_eq!((job["node"]["id"].as_str(), job["run"].as_i64()), (Some("checks"), Some(1)));
    run(&app, "job_complete", json!({ "job_id": job["id"], "token": job["token"], "exit_code": 1 }));
    let now = item(&app, &id);
    assert_eq!(now["variables"]["checks"]["ok"], false);
    assert_eq!(current(&now), ["Wait 3 s"]);
    assert_eq!(now["tracking"]["actions"][0]["performer"], "timer");
    assert_eq!(now["tracking"]["edges"]["e_checks_pass_pause"], 1);

    // The timer is the engine's own work: it fires on the clock, here made due at once.
    assert_eq!(app.tick().unwrap(), 0, "not due yet");
    let timer = now["tracking"]["actions"][0]["job"]["id"].as_str().unwrap().to_string();
    app.db.lock().unwrap().execute("UPDATE jobs SET due_at = '2000-01-01T00:00:00.000Z' WHERE id = ?1", [&timer]).unwrap();
    assert_eq!(app.tick().unwrap(), 1);
    let now = item(&app, &id);
    assert_eq!(current(&now), ["Run checks"]);
    assert_eq!(now["tracking"]["rework_count"], 1);

    // Second run passes; the next gate reads a number the command reported.
    let job = claim(&app, "w1");
    assert_eq!(job["run"], 2);
    run(&app, "job_complete", json!({ "job_id": job["id"], "token": job["token"], "exit_code": 0 }));
    let job = claim(&app, "w1");
    assert_eq!(job["node"]["id"], "measure");
    run(&app, "job_complete", json!({ "job_id": job["id"], "token": job["token"], "exit_code": 0, "output": { "score": 0.97 } }));

    // The manual action: the engine stops and waits for a person.
    let now = item(&app, &id);
    assert_eq!(current(&now), ["Sign-off"]);
    assert_eq!(now["tracking"]["actions"][0]["performer"], "person");
    assert!(now["tracking"]["actions"][0]["job"].is_null());
    assert!(claim(&app, "w1").is_null());
    assert!(now["tracking"]["problems"].as_array().unwrap().is_empty());
    let now = run(&app, "state_close", json!({ "item_id": id, "actor": "pl" }));
    assert_eq!(current(&now), ["Approved?"], "a gate without conditions is decided by a person");
    let done = run(&app, "state_close", json!({ "item_id": id, "outcome": "yes", "actor": "pl" }));
    assert_eq!(done["status"], "completed");

    let history = run(&app, "item_history", json!({ "item_id": id }));
    assert_eq!(history["jobs"].as_array().unwrap().len(), 5, "four commands and one timer");
    let texts: Vec<&str> = history["events"].as_array().unwrap().iter().map(|e| e["text"].as_str().unwrap()).collect();
    assert!(texts.iter().any(|t| t.contains("finished with exit code 1")), "{texts:?}");
    let engine_closed = history["visits"].as_array().unwrap().iter().filter(|v| v["close_actor"] == "engine").count();
    assert!(engine_closed >= 8, "{engine_closed}");
}

#[test]
fn failures_retries_and_stepping_in_by_hand() {
    let app = app();
    let source = r#"
name: Flaky
nodes:
  - { id: start, kind: "bpmn:startEvent" }
  - { id: build, kind: "bpmn:task", name: Build, run: { command: "make", retries: 1, dir: "${src}/build", pool: big } }
  - { id: ok, kind: "bpmn:exclusiveGateway", name: "Built?" }
  - { id: ship, kind: "bpmn:task", name: Ship }
  - { id: end, kind: "bpmn:endEvent" }
edges:
  - { from: start, to: build }
  - { from: build, to: ok }
  - { from: ok, to: ship, name: "yes", condition: "build.ok and build.size < limit" }
  - { from: ok, to: build, name: "no", condition: "not build.ok" }
  - { from: ship, to: end }
"#;
    let process = run(&app, "process_create", json!({ "source": source }));
    assert_eq!(process["inputs"], json!(["src"]));
    let created = run(&app, "item_create", json!({ "process_id": process["id"], "name": "lib" }));
    let id = created["id"].as_str().unwrap().to_string();

    // The command needs a variable nobody gave: the job waits for a person instead of running wrongly.
    let action = &created["tracking"]["actions"][0];
    assert_eq!(action["job"]["status"], "failed");
    assert!(action["problem"].as_str().unwrap().contains("'src' is not set"), "{action}");
    assert_eq!(created["tracking"]["problems"].as_array().unwrap().len(), 1);
    let job_id = action["job"]["id"].as_str().unwrap().to_string();
    assert!(app.run("job_retry", json!({ "job_id": job_id }), "cli").is_err(), "still not set");
    run(&app, "item_update", json!({ "item_id": id, "variables": { "src": "/srv/lib" } }));
    run(&app, "job_retry", json!({ "job_id": job_id }));

    // Only a worker of the right pool gets it.
    assert!(claim(&app, "small").is_null());
    let take = |worker: &str| run(&app, "job_claim", json!({ "worker": worker, "pools": ["big"] }))["job"].clone();
    let job = take("big-1");
    assert_eq!(job["spec"]["dir"], "/srv/lib/build");
    // A failed attempt is tried again once (retries: 1), then a person has to look.
    let failed = run(&app, "job_complete", json!({ "job_id": job_id, "token": job["token"], "exit_code": 2, "log": "boom" }));
    assert_eq!(failed["job"]["status"], "queued");
    let job = take("big-1");
    assert_eq!(job["attempt"], 2);
    let failed = run(
        &app,
        "job_fail",
        json!({ "job_id": job_id, "token": job["token"], "error": "The command was stopped after its time limit." }),
    );
    assert_eq!(failed["job"]["status"], "failed");
    let now = item(&app, &id);
    assert_eq!(current(&now), ["Build"], "a failure never moves the item on");
    assert!(now["tracking"]["problems"][0].as_str().unwrap().contains("time limit"));
    assert_eq!(now["attachments"]["build"]["item_documents"], 1, "the log of the failed attempt is kept");

    // Retried by a person; this time it works, but the gate cannot be decided: `limit` is not set.
    run(&app, "job_retry", json!({ "job_id": job_id, "actor": "pl" }));
    let job = take("big-2");
    run(&app, "job_complete", json!({ "job_id": job_id, "token": job["token"], "exit_code": 0, "output": { "size": 10 } }));
    let now = item(&app, &id);
    assert_eq!(current(&now), ["Built?"]);
    assert!(now["tracking"]["problems"][0].as_str().unwrap().contains("'limit' is not set"), "{}", now["tracking"]["problems"]);
    // Setting the variable is enough: the engine decides the waiting gate.
    let now = run(&app, "item_update", json!({ "item_id": id, "variables": { "limit": 100 } }));
    assert_eq!(current(&now), ["Ship"]);
    assert!(now["tracking"]["problems"].as_array().unwrap().is_empty());

    // Stepping in: a second item whose build is closed by hand while a worker has it.
    let other = run(
        &app,
        "item_create",
        json!({ "process_id": process["id"], "name": "app", "variables": { "src": "/srv/app", "limit": 5 } }),
    );
    let other_id = other["id"].as_str().unwrap().to_string();
    let job = take("big-1");
    let closed = run(
        &app,
        "state_close",
        json!({ "item_id": other_id, "actor": "pl", "variables": { "build": { "ok": true, "size": 3 } }, "note": "built on my machine" }),
    );
    assert_eq!(current(&closed), ["Ship"], "the gate decided from what the person recorded");
    assert_eq!(run(&app, "job_heartbeat", json!({ "job_id": job["id"], "token": job["token"] }))["continue"], false);
    assert_eq!(run(&app, "job_get", json!({ "job_id": job["id"] }))["status"], "cancelled");
    assert!(app.run("job_complete", json!({ "job_id": job["id"], "token": job["token"], "exit_code": 0 }), "cli").is_err());

    let workers = run(&app, "worker_list", json!({}));
    assert_eq!(workers["workers"].as_array().unwrap().len(), 3);
    assert!(workers["workers"].as_array().unwrap().iter().all(|w| w["online"] == true));
}

#[test]
fn lost_workers_runaway_loops_and_broken_continuations() {
    let app = app();
    let source = r#"
name: Loop
nodes:
  - { id: start, kind: "bpmn:startEvent" }
  - { id: again, kind: "bpmn:exclusiveGateway" }
  - { id: test, kind: "bpmn:task", name: Test, run: { command: "false", allow_failure: true, max_runs: 3 } }
  - { id: ok, kind: "bpmn:exclusiveGateway", name: "Passed?" }
  - { id: end, kind: "bpmn:endEvent" }
edges:
  - { from: start, to: again }
  - { from: again, to: test }
  - { from: test, to: ok }
  - { from: ok, to: end, name: "yes", condition: test.ok }
  - { from: ok, to: again, name: "no" }
"#;
    let process = run(&app, "process_create", json!({ "source": source }));
    let id = run(&app, "item_create", json!({ "process_id": process["id"], "name": "x" }))["id"].as_str().unwrap().to_string();

    // A worker that disappears: its lease runs out and the job goes to the next worker, without using a retry.
    let lost = run(&app, "job_claim", json!({ "worker": "vm-1", "lease_seconds": 0 }))["job"].clone();
    std::thread::sleep(std::time::Duration::from_millis(5));
    assert_eq!(app.tick().unwrap(), 1);
    let job = claim(&app, "vm-2");
    assert_eq!((job["id"].clone(), job["attempt"].as_i64()), (lost["id"].clone(), Some(2)));
    let late = app.run("job_complete", json!({ "job_id": lost["id"], "token": lost["token"], "exit_code": 0 }), "cli");
    assert!(late.is_err(), "the lost worker's late result is refused");

    // The command keeps failing and the process keeps looping back: after max_runs the engine stops and asks.
    run(&app, "job_complete", json!({ "job_id": job["id"], "token": job["token"], "exit_code": 1 }));
    for _ in 0..2 {
        let job = claim(&app, "vm-2");
        run(&app, "job_complete", json!({ "job_id": job["id"], "token": job["token"], "exit_code": 1 }));
    }
    assert!(claim(&app, "vm-2").is_null(), "the fourth run is not handed out");
    let now = item(&app, &id);
    assert_eq!(now["tracking"]["rework_count"], 3);
    assert!(now["tracking"]["problems"][0].as_str().unwrap().contains("3 times in a row"), "{}", now["tracking"]["problems"]);
    // A person lets it run once more, and it passes.
    let stuck = now["tracking"]["actions"][0]["job"]["id"].clone();
    run(&app, "job_retry", json!({ "job_id": stuck, "actor": "pl" }));
    let job = claim(&app, "vm-2");
    run(&app, "job_complete", json!({ "job_id": job["id"], "token": job["token"], "exit_code": 0 }));
    assert_eq!(item(&app, &id)["status"], "completed");

    // A diagram whose gates send the item round forever: the result of the command is kept, the problem reported.
    let endless = r#"
name: Endless
nodes:
  - { id: work, kind: "bpmn:task", name: Work, run: { command: "true" } }
  - { id: a, kind: "bpmn:exclusiveGateway", auto_complete: true }
  - { id: b, kind: "bpmn:exclusiveGateway", auto_complete: true }
edges:
  - { from: work, to: a }
  - { from: a, to: b }
  - { from: b, to: a }
"#;
    let process = run(&app, "process_create", json!({ "source": endless }));
    let id = run(&app, "item_create", json!({ "process_id": process["id"], "name": "y" }))["id"].as_str().unwrap().to_string();
    let job = claim(&app, "vm-2");
    let reported = run(&app, "job_complete", json!({ "job_id": job["id"], "token": job["token"], "exit_code": 0 }));
    assert_eq!(reported["job"]["status"], "succeeded", "the command did succeed");
    assert!(reported["job"]["error"].as_str().unwrap().contains("endless loop"), "{}", reported["job"]["error"]);
    let now = item(&app, &id);
    assert_eq!(now["variables"]["work"]["ok"], true, "the result was not thrown away");
    assert_eq!(current(&now), ["Work"]);
    assert!(now["tracking"]["problems"][0].as_str().unwrap().contains("could not move on"), "{}", now["tracking"]["problems"]);
    // Checking again changes nothing while the diagram is wrong, and does not fail either.
    assert_eq!(current(&run(&app, "item_advance", json!({ "item_id": id }))), ["Work"]);
    // Once the diagram is corrected, the item moves on with the result it already had.
    run(&app, "edge_remove", json!({ "process_id": process["id"], "edge_id": "e_b_a" }));
    let moved = run(&app, "item_advance", json!({ "item_id": id }));
    assert_eq!(moved["status"], "completed");
    assert_eq!(moved["variables"]["work"]["worker"], "vm-2");
    assert!(moved["tracking"]["jobs"]["work"]["error"].as_str().unwrap().is_empty());
}

/// The real worker loop on the real engine: commands run, exit codes decide, logs and files come back.
#[cfg(unix)]
#[test]
fn worker_runs_commands_for_the_engine() {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use tracegate::worker::{self, Client, WorkerOptions};

    let app = Arc::new(app());
    let (id, _) = automated(&app);
    let source = r#"
name: Slow
nodes:
  - { id: sleepy, kind: "bpmn:task", name: Sleepy, run: { command: "echo started; sleep 30", timeout: 1s } }
  - { id: env, kind: "bpmn:task", name: Env, run: { command: 'echo "$GREETING $TG_VAR_WHO from $(pwd)"; echo "{\"where\": \"$(pwd)\"}" > $TG_OUTPUT', dir: "${dir}", env: { GREETING: "hello ${who}" } } }
edges:
  - { from: sleepy, to: env }
"#;
    let slow = run(&app, "process_create", json!({ "source": source }));
    let dir = std::env::temp_dir().canonicalize().unwrap();
    let slow_id = run(
        &app,
        "item_create",
        json!({ "process_id": slow["id"], "name": "s", "variables": { "who": "you", "dir": dir } }),
    )["id"]
        .as_str()
        .unwrap()
        .to_string();

    let stop = Arc::new(AtomicBool::new(false));
    let options = WorkerOptions {
        name: "test".into(),
        pools: vec!["default".into()],
        workdir: app.data_dir.join("work"),
        poll: std::time::Duration::from_millis(20),
        lease_seconds: 30.0,
    };
    let threads = worker::spawn(Arc::new(Client::local(app.clone())), options, 2, stop.clone());
    let wait_for = |what: &str, done: &dyn Fn() -> bool| {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
        while !done() {
            assert!(std::time::Instant::now() < deadline, "timed out waiting for {what}");
            let _ = app.tick();
            std::thread::sleep(std::time::Duration::from_millis(25));
        }
    };

    // The whole automatic part runs by itself, rework loop and timer included, and stops at the manual action.
    wait_for("the manual action", &|| current(&item(&app, &id)) == ["Sign-off"]);
    let now = item(&app, &id);
    assert_eq!(now["tracking"]["rework_count"], 1);
    assert_eq!(now["variables"]["checks"]["run"], 2);
    assert_eq!(now["variables"]["measure"]["score"], 0.97);
    assert_eq!(now["variables"]["prepare"]["files"], 3);
    let documents = run(&app, "document_list", json!({ "item_id": id }));
    let names: Vec<&str> = documents["documents"].as_array().unwrap().iter().map(|d| d["name"].as_str().unwrap()).collect();
    assert!(names.contains(&"inventory.txt") && names.contains(&"checks run 1 attempt 1.log"), "{names:?}");
    let log_id = now["tracking"]["jobs"]["checks"]["log_document_id"].as_str().unwrap();
    let log = run(&app, "document_read", json!({ "document_id": log_id }))["content"].as_str().unwrap().to_string();
    assert!(log.contains("checking solver-core, run 2") && log.contains("# exit code 0"), "{log}");

    // A command over its time limit is stopped and reported; closing by hand moves on.
    wait_for("the timeout", &|| item(&app, &slow_id)["tracking"]["problems"].as_array().is_some_and(|p| !p.is_empty()));
    let now = item(&app, &slow_id);
    assert!(now["tracking"]["problems"][0].as_str().unwrap().contains("time limit"), "{}", now["tracking"]["problems"]);
    run(&app, "state_close", json!({ "item_id": slow_id, "actor": "pl" }));
    wait_for("the second command", &|| item(&app, &slow_id)["status"] == "completed");
    let now = item(&app, &slow_id);
    assert_eq!(now["variables"]["sleepy"]["manual"], true);
    assert_eq!(now["variables"]["env"]["where"], json!(dir), "ran in the directory named by the item variable");
    let log_id = now["tracking"]["jobs"]["env"]["log_document_id"].as_str().unwrap();
    let log = run(&app, "document_read", json!({ "document_id": log_id }))["content"].as_str().unwrap().to_string();
    assert!(log.contains("hello you you from"), "{log}");

    stop.store(true, Ordering::Relaxed);
    for t in threads {
        t.join().unwrap();
    }
    assert!(std::fs::read_dir(app.data_dir.join("work")).unwrap().next().is_none(), "scratch directories are removed");
}

#[test]
fn conditions_commands_and_timers_survive_bpmn() {
    let app = app();
    let process = run(&app, "process_create", json!({ "name": "A", "template_id": template_id(&app, "Automated checks") }));
    let xml = run(&app, "process_export", json!({ "process_id": process["id"], "format": "bpmn" }))["source"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(
        xml.contains("<bpmn:conditionExpression xsi:type=\"bpmn:tFormalExpression\">=checks.ok</bpmn:conditionExpression>"),
        "{xml}"
    );
    assert!(xml.contains("default=\"e_checks_pass_pause\"") && xml.contains("PT3S") && xml.contains("isExecutable=\"true\""));
    let back = run(&app, "process_create", json!({ "name": "B", "source": xml }));
    assert!(back["import_warnings"].is_null(), "{}", back["import_warnings"]);
    let strip = |g: &Value| {
        let mut g = g.clone();
        for n in g["nodes"].as_array_mut().unwrap() {
            n.as_object_mut().unwrap().remove("position");
        }
        g
    };
    assert_eq!(strip(&back["graph"]), strip(&process["graph"]));

    // A file from another tool: a default flow named on the gateway and a FEEL condition.
    let foreign = r#"<?xml version="1.0"?>
<definitions xmlns="http://www.omg.org/spec/BPMN/20100524/MODEL" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance">
  <process id="p" isExecutable="true">
    <startEvent id="s"/><exclusiveGateway id="g" default="f_no"/><endEvent id="yes"/><endEvent id="no"/>
    <intermediateCatchEvent id="t"><timerEventDefinition><timeDuration>PT1H30M</timeDuration></timerEventDefinition></intermediateCatchEvent>
    <sequenceFlow id="f0" sourceRef="s" targetRef="t"/><sequenceFlow id="f1" sourceRef="t" targetRef="g"/>
    <sequenceFlow id="f_yes" sourceRef="g" targetRef="yes"><conditionExpression xsi:type="tFormalExpression">=amount &gt; 100</conditionExpression></sequenceFlow>
    <sequenceFlow id="f_no" sourceRef="g" targetRef="no"/>
  </process>
</definitions>"#;
    let imported = run(&app, "process_create", json!({ "name": "Foreign", "source": foreign }));
    let edge = |id: &str| imported["graph"]["edges"].as_array().unwrap().iter().find(|e| e["id"] == id).unwrap().clone();
    assert_eq!(edge("f_yes")["condition"], "=amount > 100", "a FEEL condition of another tool stays FEEL");
    assert!(edge("f_no").get("condition").is_none());
    let timer = imported["graph"]["nodes"].as_array().unwrap().iter().find(|n| n["id"] == "t").unwrap();
    assert_eq!(timer["data"]["duration"], "PT1H30M", "the duration is kept as the file writes it; the engine reads ISO 8601");
    // And it runs: the timer fires, the condition picks the end.
    let id = run(&app, "item_create", json!({ "process_id": imported["id"], "name": "i", "variables": { "amount": 250 } }))["id"]
        .as_str()
        .unwrap()
        .to_string();
    app.db.lock().unwrap().execute("UPDATE jobs SET due_at = '2000-01-01T00:00:00.000Z'", []).unwrap();
    app.tick().unwrap();
    let done = item(&app, &id);
    assert_eq!(done["status"], "completed");
    assert_eq!(done["tracking"]["edges"]["f_yes"], 1);
}

#[test]
fn closing_by_hand_keeps_a_finished_result() {
    let app = app();
    let source = r#"
name: Pick
nodes:
  - { id: build, kind: "bpmn:task", name: Build, run: { command: "make" } }
  - { id: a, kind: "bpmn:task", name: A }
  - { id: b, kind: "bpmn:task", name: B }
  - { id: nap, kind: "bpmn:intermediateEvent", name: Nap, data: { event_type: timer, duration: 1h } }
edges:
  - { from: build, to: a, name: "left" }
  - { from: build, to: b, name: "right" }
  - { from: a, to: nap }
"#;
    let process = run(&app, "process_create", json!({ "source": source }));
    let id = run(&app, "item_create", json!({ "process_id": process["id"], "name": "x" }))["id"].as_str().unwrap().to_string();
    let job = claim(&app, "w");
    run(&app, "job_complete", json!({ "job_id": job["id"], "token": job["token"], "exit_code": 0, "output": { "size": 7 } }));
    // The command is done, but the action has two ways out and no conditions: a person picks.
    let now = item(&app, &id);
    assert_eq!(current(&now), ["Build"]);
    assert_eq!(now["tracking"]["actions"][0]["performer"], "person");
    let now = run(&app, "state_close", json!({ "item_id": id, "outcome": "left" }));
    assert_eq!(now["variables"]["build"]["size"], 7, "what the command reported is still there");
    assert!(now["variables"]["build"].get("manual").is_none());
    // Closing a timer early cancels it and leaves no made-up result.
    let now = close(&app, &id, None);
    assert_eq!(current(&now), ["Nap"]);
    let now = close(&app, &id, None);
    assert_eq!(now["status"], "completed");
    assert!(now["variables"].get("nap").is_none());
    assert_eq!(now["tracking"]["jobs"]["nap"]["status"], "cancelled");
    assert_eq!(app.tick().unwrap(), 0);
}

/// Conditions on the flows out of a manual action do not take the action away from its person.
#[test]
fn a_manual_action_with_conditional_flows_still_waits_for_its_person() {
    let app = app();
    let source = r#"
name: Review
nodes:
  - { id: review, kind: "bpmn:task", name: Review, data: { task_type: user } }
  - { id: wait, kind: "bpmn:intermediateEvent", name: Reply, data: { event_type: message } }
  - { id: merge, kind: "bpmn:task", name: Merge }
  - { id: redo, kind: "bpmn:task", name: Redo }
  - { id: shelve, kind: "bpmn:task", name: Shelve }
edges:
  - { from: review, to: wait }
  - { from: wait, to: merge, name: "yes", condition: "approved" }
  - { from: wait, to: redo, name: "no" }
  - { from: merge, to: redo, condition: "approved" }
  - { from: merge, to: shelve }
"#;
    let process = run(&app, "process_create", json!({ "source": source }));
    assert_eq!(process["resolved"]["wait"]["performer"], "person");
    assert_eq!(process["resolved"]["merge"]["performer"], "person");
    // The variable is already there, yet nothing closes by itself.
    let created =
        run(&app, "item_create", json!({ "process_id": process["id"], "name": "pr", "variables": { "approved": true } }));
    let id = created["id"].as_str().unwrap().to_string();
    assert_eq!(current(&created), ["Review"]);
    let now = close(&app, &id, None);
    assert_eq!(current(&now), ["Reply"], "the wait event waits, whatever its conditions say");
    assert!(now["tracking"]["problems"].as_array().unwrap().is_empty());
    assert_eq!(now["tracking"]["actions"][0]["performer"], "person");
    assert_eq!(current(&run(&app, "item_advance", json!({ "item_id": id }))), ["Reply"]);
    assert_eq!(current(&run(&app, "item_update", json!({ "item_id": id, "variables": { "note": 1 } }))), ["Reply"]);
    // When the person closes it without naming an outcome, the conditions pick the way.
    let now = close(&app, &id, None);
    assert_eq!(current(&now), ["Merge"]);
    assert_eq!(current(&close(&app, &id, None)), ["Redo"]);
}
