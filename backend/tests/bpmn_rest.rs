//! What was left of BPMN: events with several definitions, items created by a receive task or an
//! event-based gate, timers by cron expression and by months and years, compensation per run,
//! event sub-processes started by hand, conditions in scripting languages, FEEL and DMN.

use serde_json::{Value, json};
use tracegate::db::App;

fn run(app: &App, op: &str, input: Value) -> Value {
    app.run(op, input.clone(), "cli").unwrap_or_else(|e| panic!("{op} {input} failed: {e}"))
}

#[allow(dead_code)]
fn fails(app: &App, op: &str, input: Value) -> String {
    app.run(op, input.clone(), "cli").err().unwrap_or_else(|| panic!("{op} {input} should fail")).to_string()
}

fn process(app: &App, source: &str) -> Value {
    let p = run(app, "process_create", json!({ "source": source }));
    assert!(p["warnings"].as_array().unwrap().is_empty(), "{}", p["warnings"]);
    p
}

fn register(app: &App, process: &Value, name: &str, variables: Value) -> String {
    run(app, "item_create", json!({ "process_id": process["id"], "name": name, "variables": variables }))["id"]
        .as_str()
        .unwrap()
        .to_string()
}

fn item(app: &App, id: &str) -> Value {
    run(app, "item_get", json!({ "item_id": id }))
}

fn names(list: &Value) -> Vec<String> {
    let mut out: Vec<String> = list.as_array().unwrap().iter().map(|v| v["node_name"].as_str().unwrap().to_string()).collect();
    out.sort();
    out
}

fn current(app: &App, id: &str) -> Vec<String> {
    names(&item(app, id)["tracking"]["current"])
}

fn close(app: &App, id: &str, node: &str) -> Value {
    run(app, "state_close", json!({ "item_id": id, "node_id": node, "actor": "test" }))
}

fn set(app: &App, id: &str, variables: Value) -> Value {
    run(app, "item_update", json!({ "item_id": id, "variables": variables }))
}

#[allow(dead_code)]
fn claim(app: &App) -> Value {
    run(app, "job_claim", json!({ "worker": "w" }))["job"].clone()
}

#[allow(dead_code)]
fn complete(app: &App, job: &Value, exit_code: i64, output: Value) -> Value {
    run(app, "job_complete", json!({ "job_id": job["id"], "token": job["token"], "exit_code": exit_code, "output": output }))
}

/// Makes the waiting timer of a node due, then lets the engine's clock run.
fn ring(app: &App, item_id: &str, node_id: &str) -> usize {
    app.db
        .lock()
        .unwrap()
        .execute(
            "UPDATE jobs SET due_at = '2000-01-01T00:00:00.000Z' WHERE item_id = ?1 AND node_id = ?2 AND status = 'queued'",
            [item_id, node_id],
        )
        .unwrap();
    app.tick().unwrap()
}

#[allow(dead_code)]
fn visits_of(app: &App, id: &str, node: &str) -> i64 {
    item(app, id)["tracking"]["nodes"][node]["visits"].as_i64().unwrap_or(0)
}

// ------------------------------------------------------------ event sub-processes

fn open_listeners(app: &App, item_id: &str) -> Vec<String> {
    let db = app.db.lock().unwrap();
    let mut stmt = db
        .prepare(
            "SELECT kind || ':' || name FROM subscriptions WHERE item_id = ?1 AND status = 'open' AND kind != 'condition'
             UNION ALL SELECT 'timer:' || node_id FROM jobs WHERE item_id = ?1 AND kind = 'timer' AND status = 'queued' ORDER BY 1",
        )
        .unwrap();
    stmt.query_map([item_id], |r| r.get(0)).unwrap().collect::<rusqlite::Result<_>>().unwrap()
}

fn items_of(app: &App, process: &Value) -> Vec<Value> {
    run(app, "item_list", json!({ "process_id": process["id"] }))["items"].as_array().unwrap().clone()
}

// -------------------------------------------------------------------------- timers

#[test]
fn timers_take_cron_expressions_months_and_years() {
    let app = App::temporary().unwrap();
    let p = process(
        &app,
        r#"
name: Calendar
nodes:
  - { id: nightly, kind: "bpmn:startEvent", name: Every night, data: { event_type: timer, cycle: "0 2 * * *" } }
  - { id: month, kind: "bpmn:intermediateEvent", name: A month, data: { event_type: timer, duration: P1M } }
  - { id: work, kind: "bpmn:task", name: Work }
  - { id: nag, kind: "bpmn:boundaryEvent", name: Weekdays at nine, attached_to: work, data: { event_type: timer, cycle: "0 0 9 ? * MON-FRI", interrupting: false } }
  - { id: remind, kind: "bpmn:task", name: Remind }
  - { id: yearly, kind: "bpmn:boundaryEvent", name: Every year, attached_to: work, data: { event_type: timer, cycle: "R2/P1Y", interrupting: false } }
  - { id: review, kind: "bpmn:task", name: Review }
edges:
  - { from: nightly, to: month }
  - { from: month, to: work }
  - { from: nag, to: remind }
  - { from: yearly, to: review }
"#,
    );
    // The start: tonight or tomorrow at two, UTC.
    let due: String = app
        .db
        .lock()
        .unwrap()
        .query_row("SELECT due_at FROM schedules WHERE process_id = ?1", [p["id"].as_str().unwrap()], |r| r.get(0))
        .unwrap();
    assert!(due.ends_with("T02:00:00.000Z"), "{due}");
    let days = tracegate::db::seconds_between(&tracegate::db::now(), &due).unwrap() / 86400.0;
    assert!(days > 0.0 && days <= 1.0, "{days}");

    let id = register(&app, &p, "x", json!({}));
    let job = item(&app, &id)["tracking"]["jobs"]["month"].clone();
    let days =
        tracegate::db::seconds_between(job["created_at"].as_str().unwrap(), job["due_at"].as_str().unwrap()).unwrap() / 86400.0;
    assert!((28.0..=31.01).contains(&days), "a month is a calendar month: {days}");
    ring(&app, &id, "month");
    assert_eq!(current(&app, &id), ["Work"]);

    let due_of = |node: &str| -> Vec<String> {
        let db = app.db.lock().unwrap();
        let mut stmt = db.prepare("SELECT due_at FROM jobs WHERE item_id = ?1 AND node_id = ?2 AND status = 'queued'").unwrap();
        stmt.query_map([id.as_str(), node], |r| r.get(0)).unwrap().collect::<rusqlite::Result<_>>().unwrap()
    };
    let first = due_of("nag");
    assert!(first.len() == 1 && first[0].ends_with("T09:00:00.000Z"), "{first:?}");
    assert_eq!(ring(&app, &id, "nag"), 1);
    let again = due_of("nag");
    assert!(again.len() == 1 && again[0].ends_with("T09:00:00.000Z"), "a cron timer goes on without end: {again:?}");
    let year = tracegate::db::seconds_between(&tracegate::db::now(), &due_of("yearly")[0]).unwrap() / 86400.0;
    assert!((364.9..=366.1).contains(&year), "{year}");
    assert_eq!(ring(&app, &id, "yearly"), 1);
    assert_eq!(ring(&app, &id, "yearly"), 1);
    assert_eq!(ring(&app, &id, "yearly"), 0, "R2: twice and no more");
    assert_eq!(current(&app, &id), ["Remind", "Review", "Review", "Work"]);

    let warned = run(
        &app,
        "process_create",
        json!({ "source": "name: W\nnodes:\n  - { id: t, kind: \"bpmn:intermediateEvent\", data: { event_type: timer, cycle: \"61 * * * *\" } }\n  - { id: a, kind: \"bpmn:task\" }\nedges:\n  - { from: t, to: a }\n" }),
    );
    assert!(warned["warnings"].to_string().contains("Timer 't' has no usable"), "{}", warned["warnings"]);
}

#[test]
fn a_repeating_timer_queued_by_an_earlier_version_still_repeats() {
    let app = App::temporary().unwrap();
    let p = process(
        &app,
        r#"
name: Old timer
nodes:
  - { id: work, kind: "bpmn:task", name: Work }
  - { id: nag, kind: "bpmn:boundaryEvent", attached_to: work, data: { event_type: timer, cycle: "R3/PT5S", interrupting: false } }
  - { id: remind, kind: "bpmn:task", name: Remind }
edges:
  - { from: nag, to: remind }
"#,
    );
    let id = register(&app, &p, "x", json!({}));
    // What the earlier version wrote: the interval as a number of seconds.
    let spec: String = app.db.lock().unwrap().query_row("SELECT spec FROM jobs WHERE node_id = 'nag'", [], |r| r.get(0)).unwrap();
    let spec: Value = serde_json::from_str(&spec).unwrap();
    assert_eq!(spec["cycle"], json!({ "repeat": 3, "every": 5.0, "fired": 0 }));
    for _ in 0..3 {
        assert_eq!(ring(&app, &id, "nag"), 1);
    }
    assert_eq!(ring(&app, &id, "nag"), 0);
}

// --------------------------------------------------- events with several definitions

const MULTIPLE: &str = r#"
name: Multiple
nodes:
  - { id: start, kind: "bpmn:startEvent" }
  - id: either
    kind: "bpmn:intermediateEvent"
    name: Go or an hour
    data:
      events:
        - { event_type: message, message: go, correlation_key: "${item.name}" }
        - { event_type: timer, duration: PT1H }
  - { id: work, kind: "bpmn:task", name: Work }
  - id: nudge
    kind: "bpmn:boundaryEvent"
    name: Ping or poke
    attached_to: work
    data:
      interrupting: false
      events:
        - { event_type: signal, signal: ping }
        - { event_type: message, message: poke, correlation_key: "${item.name}" }
  - { id: noted, kind: "bpmn:task", name: Noted }
  - id: trouble
    kind: "bpmn:boundaryEvent"
    name: Trouble
    attached_to: work
    data:
      events:
        - { event_type: escalation, escalation: late }
        - { event_type: message, message: abort, correlation_key: "${item.name}" }
  - { id: handle, kind: "bpmn:task", name: Handle }
edges:
  - { from: start, to: either }
  - { from: either, to: work }
  - { from: nudge, to: noted }
  - { from: trouble, to: handle }
"#;

#[test]
fn a_multiple_event_happens_when_any_one_of_its_definitions_does() {
    let app = App::temporary().unwrap();
    let p = process(&app, MULTIPLE);
    assert_eq!(p["resolved"]["either"]["performer"], "event");
    let by_message = register(&app, &p, "m", json!({}));
    let by_timer = register(&app, &p, "t", json!({}));
    assert_eq!(open_listeners(&app, &by_message), ["message:go", "timer:either"]);

    let sent = run(&app, "message_publish", json!({ "name": "go", "key": "m", "variables": { "by": "message" } }));
    assert_eq!(sent["received_by"]["item_name"], "m");
    let now = item(&app, &by_message);
    assert_eq!((names(&now["tracking"]["current"]), &now["variables"]["by"]), (vec!["Work".to_string()], &json!("message")));
    // The other definition no longer waits; the boundary events of the next state do.
    assert_eq!(open_listeners(&app, &by_message), ["message:abort", "message:poke", "signal:ping"]);

    assert_eq!(ring(&app, &by_timer, "either"), 1);
    assert_eq!(current(&app, &by_timer), ["Work"]);
    assert!(!open_listeners(&app, &by_timer).contains(&"message:go".to_string()));

    // A boundary event that does not interrupt goes on listening for each of its definitions.
    run(&app, "signal_publish", json!({ "name": "ping" }));
    run(&app, "message_publish", json!({ "name": "poke", "key": "m" }));
    run(&app, "message_publish", json!({ "name": "poke", "key": "m" }));
    assert_eq!(current(&app, &by_message), ["Noted", "Noted", "Noted", "Work"]);
    assert_eq!(current(&app, &by_timer), ["Noted", "Work"]);
    let listed = &item(&app, &by_message)["tracking"]["actions"];
    let boundary = listed
        .as_array()
        .unwrap()
        .iter()
        .find(|a| a["node_id"] == "work")
        .and_then(|a| a["boundaries"].as_array().unwrap().iter().find(|b| b["node_id"] == "nudge").cloned())
        .unwrap();
    assert_eq!((&boundary["event_type"], &boundary["listens_for"]), (&json!("multiple"), &json!("signal ping, message poke")));

    // The interrupting one: its message takes the item off 'Work'.
    run(&app, "message_publish", json!({ "name": "abort", "key": "m" }));
    assert_eq!(current(&app, &by_message), ["Handle", "Noted", "Noted", "Noted"]);
    assert_eq!(open_listeners(&app, &by_message), Vec::<String>::new());
}

#[test]
fn a_multiple_boundary_event_catches_a_thrown_escalation_among_its_definitions() {
    let app = App::temporary().unwrap();
    let p = process(
        &app,
        r#"
name: Thrown
nodes:
  - { id: sub, kind: "bpmn:subProcess", name: Sub }
  - { id: a, kind: "bpmn:task", name: A, parent: sub }
  - { id: late, kind: "bpmn:endEvent", parent: sub, data: { event_type: escalation, escalation: late } }
  - id: caught
    kind: "bpmn:boundaryEvent"
    attached_to: sub
    data: { events: [ { event_type: timer, duration: P1D }, { event_type: escalation, escalation: late } ] }
  - { id: handle, kind: "bpmn:task", name: Handle }
  - { id: after, kind: "bpmn:task", name: After }
edges:
  - { from: a, to: late }
  - { from: caught, to: handle }
  - { from: sub, to: after }
"#,
    );
    let id = register(&app, &p, "x", json!({}));
    close(&app, &id, "a");
    assert_eq!(current(&app, &id), ["Handle"]);
    assert_eq!(open_listeners(&app, &id), Vec::<String>::new());
}

#[test]
fn a_parallel_multiple_event_waits_for_all_of_its_definitions() {
    let app = App::temporary().unwrap();
    let p = process(
        &app,
        r#"
name: Both
nodes:
  - { id: start, kind: "bpmn:startEvent" }
  - id: both
    kind: "bpmn:intermediateEvent"
    name: Paid and warm
    data:
      parallel: true
      events:
        - { event_type: message, message: paid, correlation_key: "${item.name}" }
        - { event_type: conditional, condition: "temperature > 20" }
        - { event_type: timer, duration: PT1H }
  - { id: work, kind: "bpmn:task", name: Work }
  - id: twice
    kind: "bpmn:boundaryEvent"
    name: Ping and pong
    attached_to: work
    data:
      parallel: true
      interrupting: false
      events:
        - { event_type: signal, signal: ping }
        - { event_type: signal, signal: pong }
  - { id: noted, kind: "bpmn:task", name: Noted }
edges:
  - { from: start, to: both }
  - { from: both, to: work }
  - { from: twice, to: noted }
"#,
    );
    let id = register(&app, &p, "x", json!({ "temperature": 5 }));
    run(&app, "message_publish", json!({ "name": "paid", "key": "x", "variables": { "amount": 12 } }));
    let now = item(&app, &id);
    assert_eq!(names(&now["tracking"]["current"]), ["Paid and warm"], "one of three is not enough");
    assert_eq!(now["variables"]["amount"], 12, "what came with the message is kept");
    assert_eq!(ring(&app, &id, "both"), 1);
    assert_eq!(current(&app, &id), ["Paid and warm"], "two of three is not enough");
    set(&app, &id, json!({ "temperature": 25 }));
    assert_eq!(current(&app, &id), ["Work"]);

    // On a boundary that does not interrupt: both signals, then both again.
    run(&app, "signal_publish", json!({ "name": "ping" }));
    run(&app, "signal_publish", json!({ "name": "ping" }));
    assert_eq!(current(&app, &id), ["Work"]);
    run(&app, "signal_publish", json!({ "name": "pong" }));
    assert_eq!(current(&app, &id), ["Noted", "Work"]);
    run(&app, "signal_publish", json!({ "name": "pong" }));
    assert_eq!(current(&app, &id), ["Noted", "Work"]);
    run(&app, "signal_publish", json!({ "name": "ping" }));
    assert_eq!(current(&app, &id), ["Noted", "Noted", "Work"]);
}

#[test]
fn a_multiple_end_event_throws_all_of_its_definitions() {
    let app = App::temporary().unwrap();
    let listener = process(
        &app,
        r#"
name: Listener
nodes:
  - { id: wait, kind: "bpmn:intermediateEvent", name: Wait, data: { event_type: signal, signal: finished } }
  - { id: heard, kind: "bpmn:task", name: Heard }
edges:
  - { from: wait, to: heard }
"#,
    );
    let report = process(
        &app,
        r#"
name: Report
nodes:
  - { id: got, kind: "bpmn:startEvent", data: { event_type: message, message: report } }
  - { id: file, kind: "bpmn:task", name: File it }
edges:
  - { from: got, to: file }
"#,
    );
    let p = process(
        &app,
        r#"
name: Thrower
nodes:
  - { id: sub, kind: "bpmn:subProcess", name: Sub }
  - { id: a, kind: "bpmn:task", name: A, parent: sub }
  - id: out
    kind: "bpmn:endEvent"
    parent: sub
    data:
      events:
        - { event_type: error, error: E1 }
        - { event_type: signal, signal: finished }
        - { event_type: message, message: report }
  - { id: failed, kind: "bpmn:boundaryEvent", attached_to: sub, data: { event_type: error, error: E1 } }
  - { id: handle, kind: "bpmn:task", name: Handle }
  - { id: after, kind: "bpmn:task", name: After }
edges:
  - { from: a, to: out }
  - { from: failed, to: handle }
  - { from: sub, to: after }
"#,
    );
    let hears = register(&app, &listener, "l", json!({}));
    let id = register(&app, &p, "x", json!({}));
    close(&app, &id, "a");
    assert_eq!(current(&app, &id), ["Handle"], "the error is thrown last and caught on the boundary");
    assert_eq!(current(&app, &hears), ["Heard"]);
    let filed = items_of(&app, &report);
    assert_eq!(filed.len(), 1);
    assert_eq!(current(&app, filed[0]["id"].as_str().unwrap()), ["File it"]);
}

#[test]
fn a_multiple_start_event_starts_on_any_definition_and_a_parallel_one_on_all_of_them() {
    let app = App::temporary().unwrap();
    let any = process(
        &app,
        r#"
name: Any start
nodes:
  - id: begin
    kind: "bpmn:startEvent"
    data:
      events:
        - { event_type: message, message: new-order }
        - { event_type: signal, signal: rush }
        - { event_type: timer, cycle: "R1/P1D" }
        - { event_type: conditional, condition: "stock < 3" }
  - { id: work, kind: "bpmn:task", name: Work }
edges:
  - { from: begin, to: work }
"#,
    );
    run(&app, "message_publish", json!({ "name": "new-order", "item_name": "by message" }));
    run(&app, "signal_publish", json!({ "name": "rush" }));
    run(&app, "condition_publish", json!({ "variables": { "stock": 1 }, "item_name": "by condition" }));
    app.db.lock().unwrap().execute("UPDATE schedules SET due_at = '2000-01-01T00:00:00.000Z'", []).unwrap();
    assert_eq!(app.tick().unwrap(), 1);
    let made = items_of(&app, &any);
    assert_eq!(made.len(), 4);
    for i in &made {
        assert_eq!(current(&app, i["id"].as_str().unwrap()), ["Work"]);
    }

    let all = process(
        &app,
        r#"
name: All start
nodes:
  - id: begin
    kind: "bpmn:startEvent"
    name: Order and payment
    data:
      parallel: true
      events:
        - { event_type: message, message: order }
        - { event_type: message, message: payment, correlation_key: "${order_id}" }
  - { id: ship, kind: "bpmn:task", name: Ship }
edges:
  - { from: begin, to: ship }
"#,
    );
    // The events are remembered until both have come: only then is there an item.
    let first = run(&app, "message_publish", json!({ "name": "order", "variables": { "order_id": "o-7" } }));
    assert_eq!(first["started"], json!([]));
    assert_eq!((first["remembered"][0]["arrived"].clone(), first["remembered"][0]["of"].clone()), (json!(1), json!(2)));
    assert_eq!(items_of(&app, &all).len(), 0);
    let started = run(&app, "message_publish", json!({ "name": "payment", "key": "o-7", "item_name": "o-7" }));
    let id = started["started"][0]["item_id"].as_str().unwrap().to_string();
    assert_eq!(current(&app, &id), ["Ship"]);
    assert_eq!(open_listeners(&app, &id), Vec::<String>::new());
    assert_eq!(item(&app, &id)["variables"]["order_id"], "o-7", "what the first event carried came along");
    // The other way round: the payment waits for its order.
    let other = run(&app, "message_publish", json!({ "name": "payment", "key": "o-8" }));
    assert_eq!(other["remembered"][0]["arrived"], 1);
    let second = run(&app, "message_publish", json!({ "name": "order", "key": "o-8", "item_name": "o-8" }));
    assert_eq!(current(&app, second["started"][0]["item_id"].as_str().unwrap()), ["Ship"]);
    assert_eq!(items_of(&app, &all).len(), 2);
    // By hand, the item passes its start without waiting for anything.
    let by_hand = register(&app, &all, "by hand", json!({}));
    assert_eq!(current(&app, &by_hand), ["Ship"]);
}

// ------------------------------------- items created by a receive task or an event gate

#[test]
fn a_receive_task_or_an_event_based_gate_can_create_the_item() {
    let app = App::temporary().unwrap();
    let claims = process(
        &app,
        r#"
name: Claims
nodes:
  - { id: receive, kind: "bpmn:task", name: Receive claim, data: { task_type: receive, message: claim, instantiate: true } }
  - { id: assess, kind: "bpmn:task", name: Assess }
edges:
  - { from: receive, to: assess }
"#,
    );
    let sent = run(&app, "message_publish", json!({ "name": "claim", "item_name": "c-1", "variables": { "amount": 90 } }));
    let id = sent["started"][0]["item_id"].as_str().unwrap().to_string();
    let now = item(&app, &id);
    assert_eq!((names(&now["tracking"]["current"]), &now["variables"]["amount"]), (vec!["Assess".to_string()], &json!(90)));
    assert_eq!(now["tracking"]["nodes"]["receive"]["visits"], 1);
    // Registered by hand, the item waits at the receive task like at any other.
    let by_hand = register(&app, &claims, "c-2", json!({}));
    assert_eq!(current(&app, &by_hand), ["Receive claim"]);

    let either = process(
        &app,
        r#"
name: Either way in
nodes:
  - { id: gate, kind: "bpmn:eventBasedGateway", name: How it comes, data: { instantiate: true } }
  - { id: by_mail, kind: "bpmn:intermediateEvent", name: By mail, data: { event_type: message, message: mail } }
  - { id: by_signal, kind: "bpmn:intermediateEvent", name: By alarm, data: { event_type: signal, signal: alarm } }
  - { id: by_time, kind: "bpmn:intermediateEvent", name: Weekly, data: { event_type: timer, cycle: "@weekly" } }
  - { id: read, kind: "bpmn:task", name: Read }
  - { id: react, kind: "bpmn:task", name: React }
  - { id: sweep, kind: "bpmn:task", name: Sweep }
edges:
  - { from: gate, to: by_mail }
  - { from: gate, to: by_signal }
  - { from: gate, to: by_time }
  - { from: by_mail, to: read }
  - { from: by_signal, to: react }
  - { from: by_time, to: sweep }
"#,
    );
    run(&app, "message_publish", json!({ "name": "mail", "item_name": "letter" }));
    run(&app, "signal_publish", json!({ "name": "alarm" }));
    app.db.lock().unwrap().execute("UPDATE schedules SET due_at = '2000-01-01T00:00:00.000Z'", []).unwrap();
    assert_eq!(app.tick().unwrap(), 1);
    let mut where_they_are: Vec<String> =
        items_of(&app, &either).iter().flat_map(|i| current(&app, i["id"].as_str().unwrap())).collect();
    where_they_are.sort();
    assert_eq!(where_they_are, ["React", "Read", "Sweep"]);
    let letter = items_of(&app, &either).into_iter().find(|i| i["name"] == "letter").unwrap();
    let id = letter["id"].as_str().unwrap();
    assert_eq!(open_listeners(&app, id), Vec::<String>::new(), "the gate took one way in and waits for nothing else");
    assert_eq!(item(&app, id)["tracking"]["nodes"]["gate"]["visits"], 1);

    let both = process(
        &app,
        r#"
name: Both ways in
nodes:
  - { id: gate, kind: "bpmn:eventBasedGateway", data: { instantiate: true, event_gate_type: parallel } }
  - { id: form, kind: "bpmn:intermediateEvent", name: Form, data: { event_type: message, message: form } }
  - { id: fee, kind: "bpmn:intermediateEvent", name: Fee, data: { event_type: message, message: fee, correlation_key: "${item.name}" } }
  - { id: check_form, kind: "bpmn:task", name: Check form }
  - { id: book_fee, kind: "bpmn:task", name: Book fee }
edges:
  - { from: gate, to: form }
  - { from: gate, to: fee }
  - { from: form, to: check_form }
  - { from: fee, to: book_fee }
"#,
    );
    // The gate needs both: the form is remembered until the fee has come, and only then is there an item.
    let first = run(&app, "message_publish", json!({ "name": "form", "key": "f-1" }));
    assert_eq!(first["started"], json!([]));
    assert_eq!(first["remembered"][0]["node_id"], "gate");
    assert_eq!(items_of(&app, &both).len(), 0);
    let started = run(&app, "message_publish", json!({ "name": "fee", "key": "f-1", "item_name": "f-1" }));
    let id = started["started"][0]["item_id"].as_str().unwrap().to_string();
    assert_eq!(current(&app, &id), ["Book fee", "Check form"], "each event went its way, and the gate is done");
    assert_eq!(open_listeners(&app, &id), Vec::<String>::new());
    assert_eq!(items_of(&app, &both).len(), 1);
}

// ------------------------------------------------------------ compensation per run

#[test]
fn each_completed_run_of_a_multi_instance_action_is_undone_by_itself() {
    let app = App::temporary().unwrap();
    let p = process(
        &app,
        r#"
name: Bookings
nodes:
  - { id: start, kind: "bpmn:startEvent" }
  - id: book
    kind: "bpmn:task"
    name: Book
    data: { multi_instance: { collection: legs, element: leg } }
  - { id: undo, kind: "bpmn:boundaryEvent", attached_to: book, data: { event_type: compensation } }
  - id: cancel
    kind: "bpmn:task"
    name: Cancel booking
    data: { for_compensation: true, task_type: script, set: { last_cancelled: leg } }
  - { id: check, kind: "bpmn:task", name: Check }
  - { id: back, kind: "bpmn:intermediateEvent", name: Undo all, auto_complete: true, data: { event_type: compensation } }
  - { id: done, kind: "bpmn:task", name: Done }
edges:
  - { from: start, to: book }
  - { from: undo, to: cancel, kind: "bpmn:association" }
  - { from: book, to: check }
  - { from: check, to: back }
  - { from: back, to: done }
"#,
    );
    let id = register(&app, &p, "trip", json!({ "legs": ["train", "ferry", "bus"] }));
    let runs: Vec<String> = item(&app, &id)["tracking"]["current"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v["id"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(runs.len(), 3);
    for visit in &runs {
        run(&app, "state_close", json!({ "item_id": id, "visit_id": visit, "actor": "test" }));
    }
    assert_eq!(current(&app, &id), ["Check"]);
    close(&app, &id, "check");
    let now = item(&app, &id);
    assert_eq!(names(&now["tracking"]["current"]), ["Done"]);
    assert_eq!(now["tracking"]["nodes"]["cancel"]["visits"], 3, "once per completed run, not once for the action");
    // Each undoing saw the element of the run it undid; the last run is undone first.
    let history = run(&app, "item_history", json!({ "item_id": id }));
    let seen: Vec<&str> = history["visits"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|v| v["node_id"] == "cancel")
        .map(|v| v["meta"]["locals"]["leg"].as_str().unwrap_or("?"))
        .collect();
    let mut sorted = seen.clone();
    sorted.sort();
    assert_eq!(sorted, ["bus", "ferry", "train"], "{seen:?}");
    // Nothing is undone twice.
    let again = process(
        &app,
        r#"
name: Twice
nodes:
  - { id: a, kind: "bpmn:task", name: A, data: { loop: { condition: "rounds < 2" } } }
  - { id: undo, kind: "bpmn:boundaryEvent", attached_to: a, data: { event_type: compensation } }
  - { id: revert, kind: "bpmn:task", name: Revert, data: { for_compensation: true }, auto_complete: true }
  - { id: first, kind: "bpmn:intermediateEvent", auto_complete: true, data: { event_type: compensation } }
  - { id: second, kind: "bpmn:intermediateEvent", auto_complete: true, data: { event_type: compensation } }
  - { id: end, kind: "bpmn:task", name: End }
edges:
  - { from: undo, to: revert, kind: "bpmn:association" }
  - { from: a, to: first }
  - { from: first, to: second }
  - { from: second, to: end }
"#,
    );
    let looped = register(&app, &again, "l", json!({ "rounds": 0 }));
    run(&app, "state_close", json!({ "item_id": looped, "node_id": "a", "actor": "t", "variables": { "rounds": 1 } }));
    run(&app, "state_close", json!({ "item_id": looped, "node_id": "a", "actor": "t", "variables": { "rounds": 2 } }));
    let now = item(&app, &looped);
    assert_eq!(names(&now["tracking"]["current"]), ["End"]);
    assert_eq!(now["tracking"]["nodes"]["revert"]["visits"], 2, "two runs of the loop, each undone once");
}

// ---------------------------------------------------- event sub-processes by hand

#[test]
fn an_event_sub_process_can_be_started_by_hand() {
    let app = App::temporary().unwrap();
    let p = process(
        &app,
        r#"
name: By hand
nodes:
  - { id: start, kind: "bpmn:startEvent" }
  - { id: stage, kind: "bpmn:subProcess", name: Stage }
  - { id: work, kind: "bpmn:task", name: Work, parent: stage }
  - { id: on_help, kind: "bpmn:subProcess", name: Help, parent: stage, data: { triggered_by_event: true } }
  - { id: h_start, kind: "bpmn:startEvent", parent: on_help, data: { event_type: signal, signal: help, interrupting: false } }
  - { id: assist, kind: "bpmn:task", name: Assist, parent: on_help }
  - { id: on_undo, kind: "bpmn:subProcess", name: Undo, parent: stage, data: { triggered_by_event: true } }
  - { id: u_start, kind: "bpmn:startEvent", parent: on_undo, data: { event_type: compensation } }
  - { id: u_task, kind: "bpmn:task", name: Take back, parent: on_undo }
  - { id: after, kind: "bpmn:task", name: After }
  - { id: on_stop, kind: "bpmn:subProcess", name: Stop, data: { triggered_by_event: true } }
  - { id: s_start, kind: "bpmn:startEvent", parent: on_stop, data: { event_type: timer, duration: P1D } }
  - { id: wrap_up, kind: "bpmn:task", name: Wrap up, parent: on_stop }
edges:
  - { from: start, to: stage }
  - { from: stage, to: after }
  - { from: h_start, to: assist }
  - { from: u_start, to: u_task }
  - { from: s_start, to: wrap_up }
"#,
    );
    let id = register(&app, &p, "x", json!({}));
    let listed = item(&app, &id)["tracking"]["event_subs"].clone();
    let can: Vec<(&str, bool)> =
        listed.as_array().unwrap().iter().map(|e| (e["name"].as_str().unwrap(), e["can_start"].as_bool().unwrap())).collect();
    assert_eq!(can, [("Stop", true), ("Help", true)]);
    // One that does not interrupt runs beside the work, as often as it is started.
    let started = run(
        &app,
        "event_sub_start",
        json!({ "item_id": id, "event_sub": "Help", "actor": "pl", "variables": { "asked": true } }),
    );
    assert_eq!(names(&started["tracking"]["current"]), ["Assist", "Work"]);
    assert_eq!(started["variables"]["asked"], true);
    run(&app, "event_sub_start", json!({ "item_id": id, "event_sub": "on_help", "actor": "pl" }));
    assert_eq!(current(&app, &id), ["Assist", "Assist", "Work"]);
    assert!(fails(&app, "event_sub_start", json!({ "item_id": id, "event_sub": "Undo" })).contains("not by hand"));
    assert!(fails(&app, "event_sub_start", json!({ "item_id": id, "event_sub": "Nope" })).contains("Available: 'Stop'"));
    // The interrupting one of the top level takes the item over; its timer no longer waits.
    let stopped = run(&app, "event_sub_start", json!({ "item_id": id, "event_sub": "Stop", "actor": "pl" }));
    assert_eq!(names(&stopped["tracking"]["current"]), ["Wrap up"]);
    assert_eq!(open_listeners(&app, &id), Vec::<String>::new());
    assert_eq!(stopped["tracking"]["event_subs"], json!([]));
    close(&app, &id, "wrap_up");
    assert_eq!(item(&app, &id)["status"], "completed");
    assert!(fails(&app, "event_sub_start", json!({ "item_id": id, "event_sub": "Stop" })).contains("not under way"));
}

// ------------------------------------------- conditions in a scripting language

const SCRIPTED: &str = r#"
name: Scripted gate
nodes:
  - { id: start, kind: "bpmn:startEvent" }
  - { id: gate, kind: "bpmn:exclusiveGateway", name: How big? }
  - { id: big, kind: "bpmn:task", name: Big }
  - { id: small, kind: "bpmn:task", name: Small }
  - { id: other, kind: "bpmn:task", name: Other }
edges:
  - { from: start, to: gate }
  - { id: to_big, name: big, from: gate, to: big, condition: "amount > 100 && tags.includes('x')", data: { language: javascript } }
  - { id: to_small, name: small, from: gate, to: small, condition: "execution.getVariable('amount') <= 100", data: { language: JavaScript } }
  - { id: to_other, name: other, from: gate, to: other }
"#;

#[test]
fn a_gate_with_conditions_in_a_scripting_language_asks_a_worker() {
    let app = App::temporary().unwrap();
    let p = process(&app, SCRIPTED);
    assert_eq!(p["resolved"]["gate"]["performer"], "worker");
    let id = register(&app, &p, "x", json!({ "amount": 250, "tags": ["x"] }));
    let waiting = item(&app, &id);
    assert_eq!(names(&waiting["tracking"]["current"]), ["How big?"]);
    let said = waiting["tracking"]["problems"].to_string();
    assert!(
        said.contains("No worker is online") && !said.contains("cannot decide"),
        "it waits for a worker like any command: {said}"
    );
    // Another look does not ask twice.
    run(&app, "item_advance", json!({ "item_id": id }));
    let job = claim(&app);
    assert_eq!(job["node"]["id"], "gate");
    assert_eq!(job["spec"]["command"], "node \"$TG_SCRIPT\"");
    assert_eq!(job["spec"]["script_file"], "conditions.js");
    let asked: Value = serde_json::from_str(job["spec"]["env"]["TG_CONDITIONS"].as_str().unwrap()).unwrap();
    assert_eq!(
        asked,
        json!({ "to_big": "amount > 100 && tags.includes('x')", "to_small": "execution.getVariable('amount') <= 100" })
    );
    assert_eq!(claim(&app), Value::Null, "one job for the gate");
    complete(&app, &job, 0, json!({ "to_big": true, "to_small": false }));
    let now = item(&app, &id);
    assert_eq!(names(&now["tracking"]["current"]), ["Big"]);
    assert_eq!(now["variables"].get("to_big"), None, "verdicts are not variables of the item");
    assert_eq!(now["variables"].get("gate"), None);

    // No condition holds: the flow without one is the default.
    let second = register(&app, &p, "y", json!({ "amount": 5, "tags": [] }));
    complete(&app, &claim(&app), 0, json!({ "to_big": false, "to_small": false }));
    assert_eq!(current(&app, &second), ["Other"]);

    // The script fails: the gate is a person's to decide, or the job is retried.
    let third = register(&app, &p, "z", json!({ "tags": [] }));
    complete(&app, &claim(&app), 1, json!({}));
    let stuck = item(&app, &third);
    assert_eq!(names(&stuck["tracking"]["current"]), ["How big?"]);
    let failed = stuck["tracking"]["jobs"]["gate"].clone();
    assert_eq!(failed["status"], "failed");
    run(&app, "job_retry", json!({ "job_id": failed["id"] }));
    let again = claim(&app);
    assert_eq!(again["id"], failed["id"]);
    complete(&app, &again, 1, json!({}));
    let by_hand = run(&app, "state_close", json!({ "item_id": third, "node_id": "gate", "outcome": "Small", "actor": "pl" }));
    assert_eq!(names(&by_hand["tracking"]["current"]), ["Small"]);
    assert_eq!(by_hand["variables"].get("gate"), None, "closing the gate by hand records no result for it");
}

#[test]
fn scripted_conditions_after_an_action_and_in_other_languages() {
    let app = App::temporary().unwrap();
    // (An action with several ways out is remarked on; that is not the point here.)
    let p = run(
        &app,
        "process_create",
        json!({ "source": r#"
name: After work
nodes:
  - { id: review, kind: "bpmn:task", name: Review }
  - { id: ship, kind: "bpmn:task", name: Ship }
  - { id: fix, kind: "bpmn:task", name: Fix }
edges:
  - { id: ok, from: review, to: ship, condition: "verdict == 'ok' and score >= 3", data: { language: python } }
  - { id: bad, from: review, to: fix }
"# }),
    );
    let id = register(&app, &p, "x", json!({}));
    assert_eq!(claim(&app), Value::Null, "the conditions are asked once the work is done, not before");
    run(
        &app,
        "state_close",
        json!({ "item_id": id, "node_id": "review", "actor": "pl", "variables": { "verdict": "ok", "score": 4 } }),
    );
    assert_eq!(current(&app, &id), ["Review"], "the way out waits for a worker");
    let job = claim(&app);
    assert_eq!(
        (&job["spec"]["command"], &job["spec"]["script_file"]),
        (&json!("python3 \"$TG_SCRIPT\""), &json!("conditions.py"))
    );
    assert_eq!(job["variables"]["score"], 4);
    complete(&app, &job, 0, json!({ "ok": true }));
    assert_eq!(current(&app, &id), ["Ship"]);

    // After the variables changed, another look asks the worker again.
    let second = register(&app, &p, "y", json!({}));
    run(
        &app,
        "state_close",
        json!({ "item_id": second, "node_id": "review", "actor": "pl", "variables": { "verdict": "?", "score": 1 } }),
    );
    complete(&app, &claim(&app), 0, json!({ "ok": "perhaps" }));
    let unclear = item(&app, &second);
    assert_eq!(names(&unclear["tracking"]["current"]), ["Review"]);
    assert!(unclear["tracking"]["problems"].to_string().contains("not true or false"), "{}", unclear["tracking"]["problems"]);
    set(&app, &second, json!({ "verdict": "ok", "score": 5 }));
    complete(&app, &claim(&app), 0, json!({ "ok": true }));
    assert_eq!(current(&app, &second), ["Ship"]);

    // A language nobody evaluates is said at once, and a person decides.
    let odd = run(
        &app,
        "process_create",
        json!({ "source": "name: Odd\nnodes:\n  - { id: g, kind: \"bpmn:exclusiveGateway\", name: G }\n  - { id: a, kind: \"bpmn:task\", name: A }\n  - { id: b, kind: \"bpmn:task\", name: B }\nedges:\n  - { from: g, to: a, condition: \"(> x 1)\", data: { language: clojure } }\n  - { from: g, to: b }\n" }),
    );
    assert!(odd["warnings"].to_string().contains("clojure"), "{}", odd["warnings"]);
    let third = register(&app, &odd, "z", json!({ "x": 2 }));
    assert_eq!(claim(&app), Value::Null);
    assert!(item(&app, &third)["tracking"]["problems"].to_string().contains("'clojure' are not evaluated"));
}

#[test]
fn a_compensation_thrown_in_an_event_sub_process_undoes_the_scope_it_belongs_to() {
    let app = App::temporary().unwrap();
    let p = process(
        &app,
        r#"
name: Undo on error
nodes:
  - { id: start, kind: "bpmn:startEvent" }
  - { id: stage, kind: "bpmn:subProcess", name: Stage }
  - { id: reserve, kind: "bpmn:task", name: Reserve, parent: stage }
  - { id: r_undo, kind: "bpmn:boundaryEvent", attached_to: reserve, data: { event_type: compensation } }
  - { id: release, kind: "bpmn:task", name: Release, parent: stage, data: { for_compensation: true } }
  - { id: charge, kind: "bpmn:task", name: Charge, parent: stage }
  - { id: failed, kind: "bpmn:endEvent", parent: stage, data: { event_type: error, error: DECLINED } }
  - { id: on_error, kind: "bpmn:subProcess", name: On error, parent: stage, data: { triggered_by_event: true } }
  - { id: e_start, kind: "bpmn:startEvent", parent: on_error, data: { event_type: error } }
  - { id: e_undo, kind: "bpmn:intermediateEvent", parent: on_error, auto_complete: true, data: { event_type: compensation } }
  - { id: e_tell, kind: "bpmn:task", name: Tell, parent: on_error }
  - { id: outside, kind: "bpmn:task", name: Outside }
edges:
  - { from: start, to: stage }
  - { from: reserve, to: charge }
  - { from: charge, to: failed }
  - { from: r_undo, to: release, kind: "bpmn:association" }
  - { from: e_start, to: e_undo }
  - { from: e_undo, to: e_tell }
  - { from: stage, to: outside }
"#,
    );
    let id = register(&app, &p, "x", json!({}));
    close(&app, &id, "reserve");
    close(&app, &id, "charge");
    assert_eq!(current(&app, &id), ["Release"], "the error event sub-process undoes what its sub-process completed");
    close(&app, &id, "release");
    assert_eq!(current(&app, &id), ["Tell"]);
    close(&app, &id, "e_tell");
    assert_eq!(current(&app, &id), ["Outside"]);
}

// ------------------------------------------------------------------ FEEL and DMN

const DINNER: &str = include_str!("../../examples/dinner.dmn");

#[test]
fn a_dmn_file_is_imported_and_its_decisions_evaluated() {
    let app = App::temporary().unwrap();
    let file = run(&app, "decision_import", json!({ "source": DINNER }));
    assert_eq!(file["warnings"], json!([]));
    assert_eq!((&file["name"], &file["key"], &file["version"]), (&json!("Dinner"), &json!("dinner"), &json!(1)));
    let listed: Vec<(&str, &str, Value)> = file["decisions"]
        .as_array()
        .unwrap()
        .iter()
        .map(|d| (d["id"].as_str().unwrap(), d["name"].as_str().unwrap(), d["requires"].clone()))
        .collect();
    assert_eq!(
        listed,
        [("dish", "Dish", json!([])), ("beverages", "Beverages", json!(["Dish"])), ("price", "Price per guest", json!(["Dish"]))]
    );
    let id = file["id"].as_str().unwrap();
    let ask = |decision: &str, variables: Value| {
        run(&app, "decision_evaluate", json!({ "decision_id": id, "decision": decision, "variables": variables }))["result"]
            .clone()
    };
    assert_eq!(ask("Dish", json!({ "season": "Spring", "guestCount": 6 })), "Steak");
    assert_eq!(ask("dish", json!({ "season": "Winter", "guestCount": 12 })), "Stew");
    // The required decision is evaluated first; collect gives a list.
    assert_eq!(
        ask("Beverages", json!({ "season": "Fall", "guestCount": 4, "guestsWithChildren": true })),
        json!(["Aecht Schlenkerla Rauchbier", "Apple Juice", "Water"])
    );
    assert_eq!(ask("Price per guest", json!({ "season": "Summer", "guestCount": 2 })), 32);
    // No rule matches: the decision has no result.
    assert_eq!(ask("Dish", json!({ "season": "Monsoon", "guestCount": 2 })), Value::Null);
    assert!(fails(&app, "decision_evaluate", json!({ "decision_id": id, "variables": {} })).contains("holds 3 decisions"));
    assert!(fails(&app, "decision_import", json!({ "source": "<definitions" })).contains("cannot be read"));
    // A file that can be read but holds an expression that cannot: imported, and said.
    let broken = DINNER
        .replace("if Dish = \"Stew\" then 12 else if", "if Dish = \"Stew\" then 12 otherwise if")
        .replace("id=\"dinner\"", "id=\"broken\"");
    let warned = run(&app, "decision_import", json!({ "source": broken }));
    assert!(warned["warnings"].to_string().contains("of 'Price per guest' cannot be read"), "{}", warned["warnings"]);
    run(&app, "decision_delete", json!({ "decision_id": "broken" }));

    // Importing the file again replaces it; deleting it takes its decisions away.
    let again =
        run(&app, "decision_import", json!({ "source": DINNER.replace("\"Guiness\"", "\"Guinness\""), "name": "Dinner 2" }));
    assert_eq!((&again["id"], &again["version"], &again["name"]), (&file["id"], &json!(2), &json!("Dinner 2")));
    assert_eq!(run(&app, "decision_list", json!({}))["decisions"].as_array().unwrap().len(), 1);
    assert_eq!(
        ask("Beverages", json!({ "season": "Winter", "guestCount": 9, "guestsWithChildren": false })),
        json!(["Guinness", "Water"])
    );
    assert!(run(&app, "decision_get", json!({ "decision_id": "dinner" }))["source"].as_str().unwrap().contains("Guinness"));
    run(&app, "decision_delete", json!({ "decision_id": id }));
    assert_eq!(run(&app, "decision_list", json!({}))["decisions"], json!([]));
}

const BOOKING: &str = r#"
name: Booking
nodes:
  - { id: start, kind: "bpmn:startEvent" }
  - { id: dish, kind: "bpmn:task", name: Choose dish, data: { task_type: businessRule, decision_ref: Dish, result_variable: dish } }
  - { id: drinks, kind: "bpmn:task", name: Choose drinks, data: { task_type: businessRule, decision_ref: beverages } }
  - id: price
    kind: "bpmn:task"
    name: Work out price
    data:
      task_type: script
      script_format: feel
      result_variable: price
      script: 'guestCount * (if dish = "Stew" then 12 else 25) + count(drinks) * 3'
  - { id: big, kind: "bpmn:exclusiveGateway", name: Large party? }
  - { id: deposit, kind: "bpmn:task", name: Ask for a deposit }
  - { id: confirm, kind: "bpmn:task", name: Confirm }
edges:
  - { from: start, to: dish }
  - { from: dish, to: drinks }
  - { from: drinks, to: price }
  - { from: price, to: big }
  - { from: big, to: deposit, name: "yes", condition: '=guestCount > 8 or price > 200 or some d in drinks satisfies d = "Bordeaux"' }
  - { from: big, to: confirm, name: "no" }
"#;

#[test]
fn business_rule_tasks_name_dmn_decisions_and_feel_runs_scripts_and_conditions() {
    let app = App::temporary().unwrap();
    run(&app, "decision_import", json!({ "source": DINNER }));
    let p = process(&app, BOOKING);
    assert_eq!(
        ["dish", "drinks", "price", "big"].map(|n| p["resolved"][n]["performer"].as_str().unwrap().to_string()),
        ["engine", "engine", "engine", "engine"]
    );
    let small = register(&app, &p, "small", json!({ "season": "Spring", "guestCount": 3, "guestsWithChildren": true }));
    let now = item(&app, &small);
    assert_eq!(names(&now["tracking"]["current"]), ["Confirm"]);
    assert_eq!(now["variables"]["dish"], "Dry Aged Gourmet Steak");
    assert_eq!(now["variables"]["drinks"], json!(["Pinot Noir", "Apple Juice", "Water"]));
    assert_eq!(now["variables"]["price"], 84);
    let large = register(&app, &p, "large", json!({ "season": "Fall", "guestCount": 12, "guestsWithChildren": false }));
    let now = item(&app, &large);
    assert_eq!(
        (names(&now["tracking"]["current"]), &now["variables"]["price"]),
        (vec!["Ask for a deposit".to_string()], &json!(150))
    );
    let wine = register(&app, &p, "wine", json!({ "season": "Winter", "guestCount": 2, "guestsWithChildren": false }));
    assert_eq!(current(&app, &wine), ["Ask for a deposit"], "some ... satisfies found the Bordeaux");

    // What FEEL cannot answer stops the state for a person, with the reason.
    let unknown = register(&app, &p, "unknown", json!({ "season": "Spring" }));
    let stuck = item(&app, &unknown);
    assert_eq!(names(&stuck["tracking"]["current"]), ["Large party?"]);
    assert_eq!(stuck["variables"]["price"], Value::Null, "FEEL gives null where a value is missing");
    let said = stuck["tracking"]["problems"].to_string();
    assert!(said.contains("guestCount") && said.contains("not set"), "{said}");
    set(&app, &unknown, json!({ "guestCount": 20 }));
    assert_eq!(current(&app, &unknown), ["Ask for a deposit"]);
}

#[test]
fn a_decision_that_is_not_stored_is_a_warning_when_saved_and_a_problem_when_reached() {
    let app = App::temporary().unwrap();
    // Like a process imported by an earlier version: the task names a decision, no table is given.
    let p = run(&app, "process_create", json!({ "source": BOOKING }));
    let warned = p["warnings"].to_string();
    assert!(warned.contains("'Choose dish' names the decision 'Dish', which no imported DMN file holds"), "{warned}");
    let id = register(&app, &p, "x", json!({ "season": "Fall", "guestCount": 2, "guestsWithChildren": false }));
    let stuck = item(&app, &id);
    assert_eq!(names(&stuck["tracking"]["current"]), ["Choose dish"]);
    assert!(stuck["tracking"]["problems"].to_string().contains("no imported DMN file holds a decision 'Dish'"));
    // Once the file is there, another look is enough.
    run(&app, "decision_import", json!({ "source": DINNER }));
    assert_eq!(run(&app, "process_validate", json!({ "process_id": p["id"] }))["warnings"], json!([]));
    let moved = run(&app, "item_advance", json!({ "item_id": id }));
    assert_eq!(names(&moved["tracking"]["current"]), ["Confirm"]);
    // The shapes other engines offer for a result.
    let shaped = process(
        &app,
        r#"
name: Shapes
nodes:
  - { id: a, kind: "bpmn:task", data: { task_type: businessRule, decision_ref: beverages, map_decision_result: singleEntry } }
  - { id: b, kind: "bpmn:task", data: { task_type: businessRule, decision_ref: beverages, map_decision_result: resultList } }
  - { id: c, kind: "bpmn:task", data: { task_type: businessRule, decision_ref: dish, map_decision_result: collectEntries } }
  - { id: end, kind: "bpmn:task", name: End }
edges:
  - { from: a, to: b }
  - { from: b, to: c }
  - { from: c, to: end }
"#,
    );
    let s = register(&app, &shaped, "s", json!({ "season": "Winter", "guestCount": 2, "guestsWithChildren": false }));
    let v = item(&app, &s)["variables"].clone();
    assert_eq!(
        (&v["a"], &v["b"], &v["c"]),
        (&json!("Bordeaux"), &json!([{ "result": "Bordeaux" }, { "result": "Water" }]), &json!(["Roastbeef"]))
    );
}

#[test]
fn feel_is_understood_wherever_an_expression_is_written() {
    let app = App::temporary().unwrap();
    let p = process(
        &app,
        r#"
name: Feel everywhere
nodes:
  - { id: start, kind: "bpmn:startEvent" }
  - { id: prepare, kind: "bpmn:task", name: Prepare, data: { task_type: script, set: { total: "=sum(lines.price)", first: "=lines[1].name", due: '=string(date("2026-12-24") + duration("P7D"))' } } }
  - id: each
    kind: "bpmn:task"
    name: Check line
    data:
      multi_instance: { collection: "=lines[price > 10]", element: line, completion_condition: "=instances.completed >= 1" }
      input: { label: '=upper case(line.name) + " (" + string(line.price) + ")"' }
      output: { seen: "=label" }
  - { id: wait, kind: "bpmn:intermediateEvent", name: Enough, data: { event_type: conditional, condition: "=total > 100" } }
  - { id: done, kind: "bpmn:task", name: Done }
edges:
  - { from: start, to: prepare }
  - { from: prepare, to: each }
  - { from: each, to: wait }
  - { from: wait, to: done }
"#,
    );
    let id = register(
        &app,
        &p,
        "x",
        json!({ "lines": [{ "name": "nut", "price": 4 }, { "name": "bolt", "price": 40 }, { "name": "gear", "price": 30 }] }),
    );
    let now = item(&app, &id);
    assert_eq!(
        (&now["variables"]["total"], &now["variables"]["first"], &now["variables"]["due"]),
        (&json!(74), &json!("nut"), &json!("2026-12-31"))
    );
    let runs = now["tracking"]["current"].as_array().unwrap().clone();
    assert_eq!(runs.len(), 2, "the filter kept the two lines over 10");
    assert_eq!(runs[0]["meta"]["locals"]["label"], "BOLT (40)");
    run(&app, "state_close", json!({ "item_id": id, "visit_id": runs[0]["id"], "actor": "t" }));
    let after = item(&app, &id);
    assert_eq!(names(&after["tracking"]["current"]), ["Enough"], "one run was enough; the other was cancelled");
    assert_eq!(after["variables"]["each"]["results"][0]["seen"], "BOLT (40)");
    set(&app, &id, json!({ "total": 101 }));
    assert_eq!(current(&app, &id), ["Done"]);
    // What cannot be read as FEEL is said when the process is saved.
    let bad = run(
        &app,
        "process_create",
        json!({ "source": "name: Bad\nnodes:\n  - { id: g, kind: \"bpmn:exclusiveGateway\", name: G }\n  - { id: a, kind: \"bpmn:task\", name: A }\n  - { id: b, kind: \"bpmn:task\", name: B }\nedges:\n  - { from: g, to: a, name: a, condition: \"=if x then\" }\n  - { from: g, to: b, name: b }\n" }),
    );
    assert!(bad["warnings"].to_string().contains("cannot be read"), "{}", bad["warnings"]);
}

#[test]
fn the_dinner_booking_example_is_clean_and_takes_back_what_it_reserved() {
    let app = App::temporary().unwrap();
    let added = tracegate::seed::seed(&app).unwrap();
    assert!(added.contains(&"Dinner booking (example)".to_string()), "{added:?}");
    assert_eq!(tracegate::seed::seed(&app).unwrap(), Vec::<String>::new(), "seeding twice adds nothing");
    assert_eq!(run(&app, "decision_list", json!({}))["decisions"].as_array().unwrap().len(), 1);
    let templates = run(&app, "template_list", json!({}));
    let template = templates["templates"].as_array().unwrap().iter().find(|t| t["name"] == "Dinner booking (example)").unwrap();
    let p = run(&app, "process_create_from_template", json!({ "template_id": template["id"], "name": "Dinner" }));
    assert_eq!(p["warnings"], json!([]));
    assert_eq!(
        ["requested", "dish", "plan", "reserve", "large", "deposit", "confirm"]
            .map(|n| p["resolved"][n]["performer"].as_str().unwrap().to_string()),
        ["event", "engine", "engine", "worker", "engine", "event", "person"]
    );
    // The message starts an item with what it carries.
    let sent = run(
        &app,
        "message_publish",
        json!({ "name": "booking-request", "item_name": "smith", "variables": { "season": "Winter", "guestCount": 10, "guestsWithChildren": true } }),
    );
    let id = sent["started"][0]["item_id"].as_str().unwrap().to_string();
    let planned = item(&app, &id);
    assert_eq!(planned["variables"]["dish"], "Stew");
    assert_eq!(planned["variables"]["beverages"], json!(["Guiness", "Apple Juice", "Water"]));
    assert_eq!((&planned["variables"]["per_guest"], &planned["variables"]["price"]), (&json!(12), &json!(129)));
    assert_eq!(planned["variables"]["tables"], json!(["table 1", "table 2", "table 3"]));
    for _ in 0..3 {
        complete(&app, &claim(&app), 0, json!({}));
    }
    assert_eq!(current(&app, &id), ["Deposit paid, or two days"], "ten guests: a large party");
    run(&app, "message_publish", json!({ "name": "deposit-paid", "key": "smith" }));
    assert_eq!(current(&app, &id), ["Confirm booking"]);
    // Cancelled: each table is released by a command of its own, then the item ends.
    run(&app, "message_publish", json!({ "name": "booking-cancelled", "key": "smith" }));
    let mut released = Vec::new();
    for _ in 0..3 {
        let job = claim(&app);
        assert_eq!(job["node"]["id"], "release");
        released.push(job["variables"]["table"].as_str().unwrap().to_string());
        complete(&app, &job, 0, json!({}));
    }
    released.sort();
    assert_eq!(released, ["table 1", "table 2", "table 3"]);
    let over = item(&app, &id);
    assert_eq!((&over["status"], &over["variables"]["cancelled"]), (&json!("completed"), &json!(true)));
}

#[test]
fn a_loop_through_a_scripted_gate_is_stopped_and_a_failed_verdict_needs_an_outcome() {
    let app = App::temporary().unwrap();
    let p = process(
        &app,
        r#"
name: Round and round
nodes:
  - { id: start, kind: "bpmn:startEvent" }
  - { id: bump, kind: "bpmn:task", name: Bump, data: { task_type: script, set: { n: "n + 1" } } }
  - { id: again, kind: "bpmn:exclusiveGateway", name: Again? }
  - { id: done, kind: "bpmn:task", name: Done }
edges:
  - { from: start, to: bump }
  - { from: bump, to: again }
  - { id: more, name: more, from: again, to: bump, condition: "n < 100", data: { language: javascript } }
  - { id: enough, name: enough, from: again, to: done }
"#,
    );
    let id = register(&app, &p, "x", json!({ "n": 0 }));
    for round in 1..=5 {
        let job = claim(&app);
        assert_eq!((&job["node"]["id"], &job["run"]), (&json!("again"), &json!(round)));
        complete(&app, &job, 0, json!({ "more": true }));
    }
    assert_eq!(claim(&app), Value::Null, "nobody stepped in: the sixth round is not asked for");
    let stuck = item(&app, &id);
    assert_eq!((names(&stuck["tracking"]["current"]), &stuck["variables"]["n"]), (vec!["Again?".to_string()], &json!(6.0)));
    let stopped = stuck["tracking"]["jobs"]["again"].clone();
    assert_eq!(stopped["status"], "failed");
    assert!(stopped["error"].as_str().unwrap().contains("already evaluated 5 times in a row"), "{}", stopped["error"]);
    // Other things happening to the item do not start it again by themselves.
    run(&app, "item_advance", json!({ "item_id": id }));
    assert_eq!(claim(&app), Value::Null);
    // Retrying is stepping in: the conditions are asked once more.
    run(&app, "job_retry", json!({ "job_id": stopped["id"] }));
    complete(&app, &claim(&app), 0, json!({ "more": false }));
    assert_eq!(current(&app, &id), ["Done"]);

    // The worker could not evaluate them: closing the gate needs an outcome, and says so.
    let second = register(&app, &p, "y", json!({ "n": 0 }));
    complete(&app, &claim(&app), 1, json!({}));
    let refused = fails(&app, "state_close", json!({ "item_id": second, "node_id": "again", "actor": "pl" }));
    assert!(refused.contains("needs an outcome"), "{refused}");
    let closed = run(&app, "state_close", json!({ "item_id": second, "node_id": "again", "outcome": "enough", "actor": "pl" }));
    assert_eq!(names(&closed["tracking"]["current"]), ["Done"]);
}

// ------------------------------------------------------------ DMN files that import others

/// A file that defines a type, input data, a function and a decision, for others to import.
const RATES: &str = r##"<?xml version="1.0" encoding="UTF-8"?>
<definitions xmlns="https://www.omg.org/spec/DMN/20191111/MODEL/" id="rates" name="Rates" namespace="urn:test:rates">
  <itemDefinition name="tRegion"><typeRef>string</typeRef><allowedValues><text>"north", "south"</text></allowedValues></itemDefinition>
  <inputData id="region" name="Region"><variable name="Region" typeRef="tRegion"/></inputData>
  <businessKnowledgeModel id="surcharge" name="Surcharge">
    <encapsulatedLogic><formalParameter name="amount" typeRef="number"/><literalExpression><text>amount * 0.1</text></literalExpression></encapsulatedLogic>
  </businessKnowledgeModel>
  <decision id="rate" name="Rate">
    <variable name="Rate" typeRef="number"/>
    <informationRequirement><requiredInput href="#region"/></informationRequirement>
    <literalExpression><text>if Region = "north" then 0.2 else 0.1</text></literalExpression>
  </decision>
</definitions>"##;

/// A file that imports the rates as `rates` and uses its decision, its function and its type.
const PRICING: &str = r##"<?xml version="1.0" encoding="UTF-8"?>
<definitions xmlns="https://www.omg.org/spec/DMN/20191111/MODEL/" id="pricing" name="Pricing" namespace="urn:test:pricing">
  <import name="rates" namespace="urn:test:rates" importType="https://www.omg.org/spec/DMN/20191111/MODEL/"/>
  <inputData id="amount" name="Amount"><variable name="Amount" typeRef="number"/></inputData>
  <decision id="total" name="Total">
    <variable name="Total" typeRef="number"/>
    <informationRequirement><requiredInput href="#amount"/></informationRequirement>
    <informationRequirement><requiredDecision href="urn:test:rates#rate"/></informationRequirement>
    <knowledgeRequirement><requiredKnowledge href="urn:test:rates#surcharge"/></knowledgeRequirement>
    <literalExpression><text>Amount * (1 + rates.Rate) + rates.Surcharge(Amount)</text></literalExpression>
  </decision>
  <decision id="doubled" name="Doubled">
    <variable name="Doubled" typeRef="number"/>
    <informationRequirement><requiredInput href="#amount"/></informationRequirement>
    <literalExpression><text>Amount * 2</text></literalExpression>
  </decision>
</definitions>"##;

const QUOTE: &str = r#"
name: Quote
nodes:
  - { id: start, kind: "bpmn:startEvent" }
  - { id: total, kind: "bpmn:task", name: Work out total, data: { task_type: businessRule, decision_ref: Total, result_variable: total } }
  - { id: send, kind: "bpmn:task", name: Send quote }
edges:
  - { from: start, to: total }
  - { from: total, to: send }
"#;

fn total(app: &App, variables: Value) -> Value {
    run(app, "decision_evaluate", json!({ "decision_id": "pricing", "decision": "Total", "variables": variables }))["result"]
        .clone()
}

#[test]
fn a_dmn_file_that_imports_another_finds_it_whichever_is_imported_first() {
    let north = json!({ "Amount": 100, "rates": { "Region": "north" } });
    // The importing file first: it is kept, with a remark, and what needs the other file waits.
    let app = App::temporary().unwrap();
    let pricing = run(&app, "decision_import", json!({ "source": PRICING }));
    let warned = pricing["warnings"].to_string();
    assert!(warned.contains("namespace 'urn:test:rates' (as 'rates') is imported and is not stored"), "{warned}");
    assert_eq!(pricing["imports"], json!([{ "name": "rates", "namespace": "urn:test:rates", "file": null }]));
    let refused = fails(&app, "decision_evaluate", json!({ "decision_id": "pricing", "decision": "Total", "variables": north }));
    assert!(
        refused.contains(
            "'Total' needs the DMN file with the namespace 'urn:test:rates' (imported as 'rates'), which is not stored"
        ),
        "{refused}"
    );
    // What does not need the other file is made all the same.
    assert_eq!(
        run(&app, "decision_evaluate", json!({ "decision_id": "pricing", "decision": "Doubled", "variables": { "Amount": 4 } }))
            ["result"],
        json!(8)
    );
    // A business-rule task that names the decision stops with the same reason.
    let p = process(&app, QUOTE);
    let id = register(&app, &p, "x", north.clone());
    let stuck = item(&app, &id);
    assert_eq!(names(&stuck["tracking"]["current"]), ["Work out total"]);
    let said = stuck["tracking"]["problems"].to_string();
    assert!(said.contains("needs the DMN file with the namespace 'urn:test:rates'"), "{said}");
    // Once the other file is there, nothing has to be imported again.
    let rates = run(&app, "decision_import", json!({ "source": RATES }));
    assert_eq!(rates["warnings"], json!([]));
    assert_eq!(total(&app, north.clone()), json!(130));
    let moved = run(&app, "item_advance", json!({ "item_id": id }));
    assert_eq!(
        (names(&moved["tracking"]["current"]), &moved["variables"]["total"]),
        (vec!["Send quote".to_string()], &json!(130))
    );
    let seen = run(&app, "decision_get", json!({ "decision_id": "pricing" }));
    assert_eq!(seen["imports"][0]["file"], json!({ "id": rates["id"], "name": "Rates" }));
    let of_total = seen["decisions"].as_array().unwrap().iter().find(|d| d["name"] == "Total").unwrap().clone();
    assert_eq!((&of_total["inputs"], &of_total["requires"]), (&json!(["Amount"]), &json!(["rates.Rate"])));

    // The imported file first: no remark, the same answers.
    let app = App::temporary().unwrap();
    run(&app, "decision_import", json!({ "source": RATES }));
    let pricing = run(&app, "decision_import", json!({ "source": PRICING }));
    assert_eq!(pricing["warnings"], json!([]));
    assert_eq!(total(&app, north.clone()), json!(130));
    assert_eq!(total(&app, json!({ "Amount": 100, "rates": { "Region": "south" } })), json!(120));
    // The input of the imported file is made to fit the type that file declares: a region it
    // does not allow is no region.
    assert_eq!(total(&app, json!({ "Amount": 100, "rates": { "Region": "east" } })), json!(120));
    // A decision of the imported file is asked through the importing one under the import's name.
    assert_eq!(
        run(&app, "decision_evaluate", json!({ "decision_id": "pricing", "decision": "rates.Rate", "variables": north }))["result"],
        json!(0.2)
    );
    let p = process(&app, QUOTE);
    let id = register(&app, &p, "y", north.clone());
    let done = item(&app, &id);
    assert_eq!((names(&done["tracking"]["current"]), &done["variables"]["total"]), (vec!["Send quote".to_string()], &json!(130)));

    // A newer version of the imported file is the one used from then on.
    let newer = run(&app, "decision_import", json!({ "source": RATES.replace("then 0.2", "then 0.5") }));
    assert_eq!(newer["version"], 2);
    assert_eq!(total(&app, north.clone()), json!(160));
    // Without it, the decision cannot be made any more, and the file says so.
    run(&app, "decision_delete", json!({ "decision_id": "rates" }));
    assert!(
        fails(&app, "decision_evaluate", json!({ "decision_id": "pricing", "decision": "Total", "variables": north }))
            .contains("is not stored")
    );
    assert_eq!(run(&app, "decision_get", json!({ "decision_id": "pricing" }))["imports"][0]["file"], Value::Null);
}

#[test]
fn a_dmn_file_stored_before_imports_were_followed_is_read_again_when_the_store_is_opened() {
    let dir = std::env::temp_dir().join(format!("tracegate-dmn-imports-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    {
        let app = App::open(&dir).unwrap();
        run(&app, "decision_import", json!({ "source": RATES }));
        run(&app, "decision_import", json!({ "source": PRICING }));
        // What the earlier version kept: no imports, and references without their namespace.
        let changed = app
            .db
            .lock()
            .unwrap()
            .execute("UPDATE decisions SET model = replace(json_remove(model, '$.imports'), 'urn:test:rates#', '') WHERE key = 'pricing'", [])
            .unwrap();
        assert_eq!(changed, 1);
        assert_eq!(
            total(&app, json!({ "Amount": 100, "rates": { "Region": "north" } })),
            Value::Null,
            "read the old way, the import is not found"
        );
    }
    let app = App::open(&dir).unwrap();
    assert_eq!(total(&app, json!({ "Amount": 100, "rates": { "Region": "north" } })), json!(130));
    assert_eq!(
        run(&app, "decision_get", json!({ "decision_id": "pricing" }))["version"],
        1,
        "it is the same version of the file"
    );
    drop(app);
    std::fs::remove_dir_all(&dir).ok();
}
