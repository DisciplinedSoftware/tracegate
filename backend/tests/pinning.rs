//! Pinned executions: an item created with `pin: true` runs on the definitions as they were when it
//! was created, while a live item next to it follows every edit.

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

fn current(app: &App, item_id: &str) -> Vec<String> {
    let item = run(app, "item_get", json!({ "item_id": item_id }));
    item["tracking"]["current"].as_array().unwrap().iter().map(|v| v["node_id"].as_str().unwrap().to_string()).collect()
}

/// A data directory that is removed at the end, for tests that restart the server.
struct Dir(std::path::PathBuf);
impl Dir {
    fn new() -> Dir {
        Dir(std::env::temp_dir().join(format!("tracegate-pin-{}", uuid::Uuid::new_v4().simple())))
    }
}
impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

const BASE_DMN: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<definitions xmlns="https://www.omg.org/spec/DMN/20191111/MODEL/" id="base" name="Base" namespace="urn:test:base">
  <decision id="base_rate" name="Base rate">
    <variable name="Base rate" typeRef="number"/>
    <literalExpression><text>BASE</text></literalExpression>
  </decision>
</definitions>"#;

const MAIN_DMN: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<definitions xmlns="https://www.omg.org/spec/DMN/20191111/MODEL/" id="main" name="Main" namespace="urn:test:main">
  <import namespace="urn:test:base" name="base" importType="https://www.omg.org/spec/DMN/20191111/MODEL/"/>
  <decision id="rate" name="Rate">
    <variable name="Rate" typeRef="number"/>
    <informationRequirement id="r1"><requiredDecision href="urn:test:base#base_rate"/></informationRequirement>
    <literalExpression><text>base.Base rate * FACTOR</text></literalExpression>
  </decision>
</definitions>"#;

fn import_dmn(app: &App, base: i64, factor: i64) {
    run(app, "decision_import", json!({ "source": BASE_DMN.replace("BASE", &base.to_string()) }));
    run(app, "decision_import", json!({ "source": MAIN_DMN.replace("FACTOR", &factor.to_string()) }));
}

const CHILD: &str = r#"
name: Child flow
nodes:
  - { id: start, kind: "bpmn:startEvent", name: Start }
  - { id: child_task, kind: "bpmn:task", name: Child task }
  - { id: end, kind: "bpmn:endEvent", name: End }
edges:
  - { from: start, to: child_task }
  - { from: child_task, to: end }
"#;

const PARENT: &str = r#"
name: Parent flow
nodes:
  - { id: start, kind: "bpmn:startEvent", name: Start }
  - { id: review, kind: "bpmn:task", name: Review }
  - { id: build, kind: "bpmn:task", name: Build, run: { command: "echo v1", retries: 0 } }
  - { id: call, kind: "bpmn:callActivity", name: Call child, data: { called_process: Child flow } }
  - { id: rate, kind: "bpmn:task", name: Rate, data: { task_type: businessRule, decision_ref: Rate, result_variable: rate } }
  - { id: last, kind: "bpmn:task", name: Last }
  - { id: end, kind: "bpmn:endEvent", name: End }
edges:
  - { from: start, to: review }
  - { from: review, to: build }
  - { from: build, to: call }
  - { from: call, to: rate }
  - { from: rate, to: last }
  - { from: last, to: end }
"#;

fn claim(app: &App) -> Value {
    run(app, "job_claim", json!({ "worker": "w", "lease_seconds": 600 }))["job"].clone()
}

fn complete(app: &App, job: &Value, code: i64) -> Value {
    run(app, "job_complete", json!({ "job_id": job["id"], "token": job["token"], "exit_code": code }))
}

fn child_of(app: &App, item_id: &str) -> String {
    let items = run(app, "item_list", json!({}));
    items["items"].as_array().unwrap().iter().find(|i| i["parent_item_id"] == json!(item_id)).unwrap()["id"]
        .as_str()
        .unwrap()
        .to_string()
}

#[test]
fn a_pinned_item_keeps_its_definitions_through_edits_renames_and_a_restart() {
    let dir = Dir::new();
    let (parent, child, live, pinned) = {
        let app = App::open(&dir.0).unwrap();
        import_dmn(&app, 2, 10);
        let child = run(&app, "process_create", json!({ "source": CHILD }))["id"].as_str().unwrap().to_string();
        let parent = run(&app, "process_create", json!({ "source": PARENT }))["id"].as_str().unwrap().to_string();
        let live = run(&app, "item_create", json!({ "process_id": parent, "name": "live" }));
        assert!(live.get("snapshot").is_none());
        let pinned = run(&app, "item_create", json!({ "process_id": parent, "name": "pinned", "pin": true }));
        let snapshot = &pinned["snapshot"];
        assert_eq!(snapshot["digest"].as_str().unwrap().len(), 64, "{snapshot}");
        assert_eq!(snapshot["processes"].as_array().unwrap().len(), 2, "the called process is pinned too: {snapshot}");
        assert_eq!(snapshot["decisions"].as_array().unwrap().len(), 1, "{snapshot}");
        assert!(!snapshot["decisions"][0]["imports"]["urn:test:base"].as_str().unwrap().is_empty(), "{snapshot}");
        let (live, pinned) = (live["id"].as_str().unwrap().to_string(), pinned["id"].as_str().unwrap().to_string());
        (parent, child, live, pinned)
    };

    // Edit everything: rename the node both items are in, change the command, change the called
    // process, and import new versions of both DMN files.
    {
        let app = App::open(&dir.0).unwrap();
        run(&app, "node_update", json!({ "process_id": parent, "node_id": "review", "id": "review2", "name": "Review again" }));
        run(&app, "node_update", json!({ "process_id": parent, "node_id": "build", "run": { "command": "echo v2" } }));
        run(&app, "node_update", json!({ "process_id": child, "node_id": "child_task", "id": "child_task2" }));
        import_dmn(&app, 3, 100);
        assert_eq!(current(&app, &live), ["review2"], "the live item follows the rename");
        assert_eq!(current(&app, &pinned), ["review"], "the pinned item keeps its node");
        let view = run(&app, "item_get", json!({ "item_id": pinned }));
        assert_eq!(view["snapshot"]["processes"][1]["changed_since"], json!(true), "{}", view["snapshot"]);
        assert!(view["snapshot"]["graph"]["nodes"].as_array().unwrap().iter().any(|n| n["id"] == "review"));
        // History stays with the pinned ids.
        let history = run(&app, "item_history", json!({ "item_id": pinned }));
        assert!(history.to_string().contains("\"review\""), "{history}");
    }

    // After a restart both move on, each on its own definitions.
    let app = App::open(&dir.0).unwrap();
    for id in [&live, &pinned] {
        run(&app, "state_close", json!({ "item_id": id, "actor": "t" }));
    }
    let mut commands = std::collections::BTreeMap::new();
    for _ in 0..2 {
        let job = claim(&app);
        commands.insert(job["item"]["name"].as_str().unwrap().to_string(), job["spec"]["command"].clone());
        // The pinned command fails once and is retried: the retry keeps the pinned command.
        if job["item"]["name"] == "pinned" && job["attempt"] == 1 {
            complete(&app, &job, 1);
            let failed = run(&app, "job_list", json!({ "item_id": pinned }))["jobs"][0].clone();
            assert_eq!(failed["status"], "failed");
            run(&app, "job_retry", json!({ "job_id": failed["id"] }));
            let again = claim(&app);
            assert_eq!(again["spec"]["command"], "echo v1", "a retry of a pinned item renders its pinned command");
            complete(&app, &again, 0);
        } else {
            complete(&app, &job, 0);
        }
    }
    assert_eq!(commands["live"], "echo v2");
    assert_eq!(commands["pinned"], "echo v1");

    // The called items: the live one runs on the changed child, the pinned one on the pinned child.
    let (live_child, pinned_child) = (child_of(&app, &live), child_of(&app, &pinned));
    assert_eq!(current(&app, &live_child), ["child_task2"]);
    assert_eq!(current(&app, &pinned_child), ["child_task"]);
    let pinned_child_view = run(&app, "item_get", json!({ "item_id": pinned_child }));
    let parent_view = run(&app, "item_get", json!({ "item_id": pinned }));
    assert_eq!(pinned_child_view["snapshot_id"], parent_view["snapshot_id"], "a called item inherits its caller's snapshot");
    for id in [&live_child, &pinned_child] {
        run(&app, "state_close", json!({ "item_id": id, "actor": "t" }));
    }
    // The decisions: the live item sees the new files (3 * 100), the pinned one the old (2 * 10).
    let vars = |id: &str| run(&app, "item_get", json!({ "item_id": id }))["variables"].clone();
    assert_eq!(current(&app, &live), ["last"]);
    assert_eq!(current(&app, &pinned), ["last"]);
    assert_eq!(vars(&live)["rate"], json!(300));
    assert_eq!(vars(&pinned)["rate"], json!(20));

    // A new pinned item sees the edited definitions.
    let fresh = run(&app, "item_create", json!({ "process_id": parent, "name": "fresh", "pin": true }));
    assert_eq!(current(&app, fresh["id"].as_str().unwrap()), ["review2"]);
    assert_ne!(fresh["snapshot"]["digest"], parent_view["snapshot"]["digest"]);
    // Identical definitions are stored once and shared.
    let again = run(&app, "item_create", json!({ "process_id": parent, "name": "fresh 2", "pin": true }));
    assert_eq!(again["snapshot"]["digest"], fresh["snapshot"]["digest"]);
}

#[test]
fn a_process_that_pins_its_items_pins_those_it_starts_by_itself() {
    let app = App::temporary().unwrap();
    let source = r#"
name: Started by message
nodes:
  - { id: start, kind: "bpmn:startEvent", name: Order, data: { event_type: message, message: order } }
  - { id: handle, kind: "bpmn:task", name: Handle }
  - { id: end, kind: "bpmn:endEvent", name: End }
edges:
  - { from: start, to: handle }
  - { from: handle, to: end }
"#;
    let p = run(&app, "process_create", json!({ "source": source, "pin_items": true }));
    assert_eq!(p["pin_items"], true);
    let sent = run(&app, "message_publish", json!({ "name": "order" }));
    let started = sent["started"][0]["item_id"].as_str().unwrap().to_string();
    let item = run(&app, "item_get", json!({ "item_id": started }));
    assert!(item["snapshot_id"].is_string(), "{item}");
    // Turned off, new items are live; pin: false on one item overrides it.
    run(&app, "process_update", json!({ "process_id": p["id"], "pin_items": false }));
    let sent = run(&app, "message_publish", json!({ "name": "order" }));
    let item = run(&app, "item_get", json!({ "item_id": sent["started"][0]["item_id"] }));
    assert!(item["snapshot_id"].is_null());
    run(&app, "process_update", json!({ "process_id": p["id"], "pin_items": true }));
    let item = run(&app, "item_create", json!({ "process_id": p["id"], "name": "x", "pin": false }));
    assert!(item["snapshot_id"].is_null());
}

#[test]
fn what_cannot_be_resolved_without_doubt_is_not_pinned() {
    let app = App::temporary().unwrap();
    let with = |called: &str, decision: &str| {
        format!(
            r#"
name: Refusals {called} {decision}
nodes:
  - {{ id: start, kind: "bpmn:startEvent" }}
  - {{ id: call, kind: "bpmn:callActivity", name: Call, data: {{ called_process: "{called}" }} }}
  - {{ id: rate, kind: "bpmn:task", name: Rate, data: {{ task_type: businessRule, decision_ref: "{decision}" }} }}
  - {{ id: end, kind: "bpmn:endEvent" }}
edges:
  - {{ from: start, to: call }}
  - {{ from: call, to: rate }}
  - {{ from: rate, to: end }}
"#
        )
    };
    run(&app, "process_create", json!({ "source": CHILD }));
    run(&app, "process_create", json!({ "source": CHILD }));
    import_dmn(&app, 2, 10);
    let ambiguous = run(&app, "process_create", json!({ "source": with("Child flow", "Rate") }));
    let why = fails(&app, "item_create", json!({ "process_id": ambiguous["id"], "name": "a", "pin": true }));
    assert!(why.contains("2 processes have the name"), "{why}");
    let only = run(&app, "process_create", json!({ "source": CHILD.replace("Child flow", "Only child") }));
    let dynamic = run(&app, "process_create", json!({ "source": with("${target}", "Rate") }));
    let why = fails(&app, "item_create", json!({ "process_id": dynamic["id"], "name": "a", "pin": true }));
    assert!(why.contains("with an expression"), "{why}");
    let missing = run(&app, "process_create", json!({ "source": with("Only child", "No such decision") }));
    let why = fails(&app, "item_create", json!({ "process_id": missing["id"], "name": "a", "pin": true }));
    assert!(why.contains("no imported DMN file holds"), "{why}");
    // Nothing was left behind by the refusals.
    assert_eq!(run(&app, "item_list", json!({}))["items"].as_array().unwrap().len(), 0);
    // The missing import of a DMN file is refused too.
    let lonely = MAIN_DMN
        .replace("urn:test:main", "urn:test:lonely")
        .replace("urn:test:base", "urn:test:nowhere")
        .replace("id=\"rate\" name=\"Rate\"", "id=\"lonely\" name=\"Lonely\"");
    run(&app, "decision_import", json!({ "source": lonely }));
    let p = run(&app, "process_create", json!({ "source": with("Only child", "Lonely") }));
    let why = fails(&app, "item_create", json!({ "process_id": p["id"], "name": "a", "pin": true }));
    assert!(why.contains("imports"), "{why}");
    // The same process pins fine with a decision that resolves.
    let ok = run(&app, "process_create", json!({ "source": with(only["id"].as_str().unwrap(), "Rate") }));
    run(&app, "item_create", json!({ "process_id": ok["id"], "name": "a", "pin": true }));
}

#[test]
fn a_pinned_definition_that_was_altered_or_lost_stops_the_item() {
    let app = App::temporary().unwrap();
    let simple = run(&app, "process_create", json!({ "source": CHILD }));
    let item = run(&app, "item_create", json!({ "process_id": simple["id"], "name": "x", "pin": true }));
    {
        let conn = app.db.lock().unwrap();
        conn.execute("UPDATE snapshot_definitions SET body = replace(body, 'Child task', 'Tampered')", []).unwrap();
    }
    let why = fails(&app, "state_close", json!({ "item_id": item["id"], "actor": "t" }));
    assert!(why.contains("does not match its SHA-256"), "{why}");
    {
        let conn = app.db.lock().unwrap();
        conn.execute("DELETE FROM snapshot_definitions", []).unwrap();
    }
    let why = fails(&app, "item_get", json!({ "item_id": item["id"] }));
    assert!(why.contains("is missing"), "{why}");
}

#[test]
fn a_process_pinned_as_a_called_process_by_open_items_cannot_be_deleted() {
    let app = App::temporary().unwrap();
    import_dmn(&app, 2, 10);
    let child = run(&app, "process_create", json!({ "source": CHILD }));
    let parent = run(&app, "process_create", json!({ "source": PARENT }));
    let item = run(&app, "item_create", json!({ "process_id": parent["id"], "name": "x", "pin": true }));
    let why = fails(&app, "process_delete", json!({ "process_id": child["id"], "force": true }));
    assert!(why.contains("pinned as a called process"), "{why}");
    run(&app, "item_delete", json!({ "item_id": item["id"] }));
    run(&app, "process_delete", json!({ "process_id": child["id"], "force": true }));
}
