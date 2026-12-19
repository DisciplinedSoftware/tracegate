//! Campaign reporting, time (plan, slice I): elapsed and task time with a moved clock. Apart from
//! tests/campaign.rs because moving the clock moves it for every test of the same binary.

use serde_json::{Value, json};
use tracegate::db::App;

fn run(app: &App, op: &str, input: Value) -> Value {
    app.run(op, input.clone(), "cli").unwrap_or_else(|e| panic!("{op} {input} failed: {e}"))
}

fn group<'a>(report: &'a Value, process: &str, epoch: &str) -> &'a Value {
    report["groups"]
        .as_array()
        .unwrap()
        .iter()
        .find(|g| g["key"]["process_name"] == process && g["key"]["epoch"] == epoch)
        .unwrap_or_else(|| panic!("no group {process} / {epoch} in {}", report["groups"]))
}

fn near(v: &Value, want: f64) -> bool {
    v.as_f64().is_some_and(|got| (got - want).abs() < 0.5)
}

/// Elapsed time is wall-clock; task time adds parallel stays up and leaves out the stay in a call,
/// whose time is that of the child run, counted in its own group. Open work counts to `as_of`.
#[test]
fn time_is_counted_once_and_open_work_to_as_of() {
    let app = App::temporary().unwrap();
    let project = run(&app, "project_create", json!({ "name": "Timed" }))["id"].as_str().unwrap().to_string();
    run(
        &app,
        "process_create",
        json!({ "project_id": project, "source": "name: Leaf\nnodes:\n  - { id: l_start, kind: \"bpmn:startEvent\" }\n  - { id: leaf, kind: \"bpmn:task\", data: { task_type: user } }\n  - { id: l_end, kind: \"bpmn:endEvent\" }\nedges:\n  - { from: l_start, to: leaf }\n  - { from: leaf, to: l_end }\n" }),
    );
    let timed = run(
        &app,
        "process_create",
        json!({ "project_id": project, "source": r#"
name: Timed
nodes:
  - { id: start, kind: "bpmn:startEvent" }
  - { id: fork, kind: "bpmn:parallelGateway" }
  - { id: a, kind: "bpmn:task", data: { task_type: user } }
  - { id: b, kind: "bpmn:task", data: { task_type: user } }
  - { id: join, kind: "bpmn:parallelGateway" }
  - { id: call, kind: "bpmn:callActivity", data: { called_process: Leaf } }
  - { id: end, kind: "bpmn:endEvent" }
edges:
  - { from: start, to: fork }
  - { from: fork, to: a }
  - { from: fork, to: b }
  - { from: a, to: join }
  - { from: b, to: join }
  - { from: join, to: call }
  - { from: call, to: end }
"# }),
    )["id"]
        .as_str()
        .unwrap()
        .to_string();
    let item = run(&app, "item_create", json!({ "process_id": timed, "name": "t1" }))["id"].as_str().unwrap().to_string();
    tracegate::db::advance_clock_for_tests(600.0);
    run(&app, "state_close", json!({ "item_id": item, "node_id": "a" }));
    tracegate::db::advance_clock_for_tests(600.0);
    run(&app, "state_close", json!({ "item_id": item, "node_id": "b" }));
    let trace = run(&app, "item_trace", json!({ "item_id": item }));
    let child = trace["visits"].as_array().unwrap().iter().find_map(|v| v["child_item"].as_str()).unwrap().to_string();
    tracegate::db::advance_clock_for_tests(300.0);
    run(&app, "state_close", json!({ "item_id": child, "node_id": "leaf" }));
    assert_eq!(run(&app, "item_get", json!({ "item_id": item }))["status"], "completed");

    let report = run(&app, "report_campaign", json!({ "project_id": project }));
    let caller = &group(&report, "Timed", "initial")["time"];
    let leaf = &group(&report, "Leaf", "initial")["time"];
    assert!(near(&caller["elapsed_seconds"], 1500.0), "{caller}");
    assert!(near(&caller["task_seconds"], 1800.0), "a and b side by side add up; the call's 300 s are not added: {caller}");
    assert!(near(&leaf["elapsed_seconds"], 300.0), "{leaf}");
    assert!(near(&leaf["task_seconds"], 300.0), "{leaf}");
    assert!(near(&report["totals"]["time"]["elapsed_seconds"], 1500.0), "{}", report["totals"]["time"]);
    assert!(near(&report["totals"]["time"]["task_seconds"], 2100.0), "{}", report["totals"]["time"]);

    // An open run: its stays count to `as_of`, and so does the elapsed time.
    run(&app, "item_create", json!({ "process_id": timed, "name": "t2" }));
    tracegate::db::advance_clock_for_tests(100.0);
    let as_of = tracegate::db::now();
    let open = run(&app, "report_campaign", json!({ "project_id": project, "as_of": as_of }));
    let caller = &group(&open, "Timed", "initial")["time"];
    assert_eq!(caller["open_runs"], 1);
    assert_eq!(caller["end"], as_of.as_str());
    assert!(near(&caller["elapsed_seconds"], 1600.0), "{caller}");
    assert!(near(&caller["task_seconds"], 2000.0), "{caller}");

    let refused =
        app.run("report_campaign", json!({ "project_id": project, "as_of": "yesterday" }), "cli").unwrap_err().to_string();
    assert!(refused.contains("RFC 3339"), "{refused}");
}
