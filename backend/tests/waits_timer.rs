//! A timer is a wait from when it was set to when it fired. Alone in its file: it moves the clock,
//! which is the same for every test of a test program.

use serde_json::{Value, json};
use tracegate::db::App;

fn run(app: &App, op: &str, input: Value) -> Value {
    app.run(op, input.clone(), "cli").unwrap_or_else(|e| panic!("{op} {input} failed: {e}"))
}

#[test]
fn a_timer_is_a_wait_from_when_it_was_set_to_when_it_fired() {
    let app = App::temporary().unwrap();
    let project = run(&app, "project_create", json!({ "name": "Timed" }));
    let p = run(
        &app,
        "process_create",
        json!({ "project_id": project["id"], "source": r#"
name: Cool down
nodes:
  - { id: start, kind: "bpmn:startEvent" }
  - { id: cool, kind: "bpmn:intermediateEvent", name: Ten minutes, data: { event_type: timer, duration: PT10M } }
  - { id: after, kind: "bpmn:task", name: After }
edges:
  - { from: start, to: cool }
  - { from: cool, to: after }
"# }),
    );
    let id = run(&app, "item_create", json!({ "process_id": p["id"], "name": "t1" }))["id"].as_str().unwrap().to_string();
    let waits = |app: &App| run(app, "item_timeline", json!({ "item_id": id }))["runs"][0]["waits"].as_array().unwrap().clone();
    let w = waits(&app);
    assert_eq!(w.len(), 1, "{w:?}");
    assert_eq!(w[0]["kind"], "timer");
    assert_eq!(w[0]["node_id"], "cool");
    assert!(w[0]["reason"].as_str().unwrap().starts_with("until "), "{}", w[0]);
    assert!(w[0]["ended_at"].is_null());
    assert_eq!(app.tick().unwrap(), 0, "not before its time");
    assert!(waits(&app)[0]["ended_at"].is_null());

    tracegate::db::advance_clock_for_tests(11.0 * 60.0);
    assert_eq!(app.tick().unwrap(), 1);
    let w = waits(&app);
    let (from, to) = (w[0]["started_at"].as_str().unwrap(), w[0]["ended_at"].as_str().expect("it fired"));
    let minutes =
        (chrono::DateTime::parse_from_rfc3339(to).unwrap() - chrono::DateTime::parse_from_rfc3339(from).unwrap()).num_minutes();
    assert!((10..=12).contains(&minutes), "{from} to {to}");
}
