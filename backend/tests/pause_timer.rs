//! A paused run's timers wait with it. Alone in its file: it moves the clock, which is the same
//! for every test of a test program.

use serde_json::{Value, json};
use tracegate::db::App;

fn run(app: &App, op: &str, input: Value) -> Value {
    app.run(op, input.clone(), "cli").unwrap_or_else(|e| panic!("{op} {input} failed: {e}"))
}

#[test]
fn a_timer_of_a_paused_run_fires_when_the_run_is_resumed() {
    let app = App::temporary().unwrap();
    let p = run(
        &app,
        "process_create",
        json!({ "source": r#"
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
    let start =
        |name: &str| run(&app, "item_create", json!({ "process_id": p["id"], "name": name }))["id"].as_str().unwrap().to_string();
    let (held, free) = (start("held"), start("free"));
    let at = |id: &str| run(&app, "item_get", json!({ "item_id": id }))["tracking"]["current"][0]["node_id"].clone();
    run(&app, "item_pause", json!({ "item_id": held }));

    tracegate::db::advance_clock_for_tests(11.0 * 60.0);
    assert_eq!(app.tick().unwrap(), 1, "only the timer of the run that is not paused fires");
    assert_eq!((at(&held), at(&free)), (json!("cool"), json!("after")));
    assert_eq!(app.tick().unwrap(), 0);

    run(&app, "item_resume", json!({ "item_id": held }));
    assert_eq!(app.tick().unwrap(), 1, "due while paused: it fires once the run goes on");
    assert_eq!(at(&held), json!("after"));
}
