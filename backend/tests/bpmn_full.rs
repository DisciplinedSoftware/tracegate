//! The BPMN elements that complete the engine: event sub-processes, transactions, ad-hoc
//! sub-processes, complex gates, timers with dates and cycles, timer and conditional starts,
//! conditional boundary events, scripts, decision tables, variables of their own, kept messages.

use serde_json::{Value, json};
use tracegate::db::App;

fn run(app: &App, op: &str, input: Value) -> Value {
    app.run(op, input.clone(), "cli").unwrap_or_else(|e| panic!("{op} {input} failed: {e}"))
}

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

fn claim(app: &App) -> Value {
    run(app, "job_claim", json!({ "worker": "w" }))["job"].clone()
}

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

fn visits_of(app: &App, id: &str, node: &str) -> i64 {
    item(app, id)["tracking"]["nodes"][node]["visits"].as_i64().unwrap_or(0)
}

// ------------------------------------------------------------ event sub-processes

const ORDER: &str = r#"
name: Order
nodes:
  - { id: start, kind: "bpmn:startEvent" }
  - { id: work, kind: "bpmn:task", name: Work }
  - { id: more, kind: "bpmn:task", name: More }
  - { id: on_cancel, kind: "bpmn:subProcess", name: On cancel, data: { triggered_by_event: true } }
  - { id: c_start, kind: "bpmn:startEvent", parent: on_cancel, data: { event_type: message, message: cancel, correlation_key: "${item.name}" } }
  - { id: cleanup, kind: "bpmn:task", name: Clean up, parent: on_cancel }
  - { id: on_note, kind: "bpmn:subProcess", name: On note, data: { triggered_by_event: true } }
  - { id: n_start, kind: "bpmn:startEvent", parent: on_note, data: { event_type: signal, signal: note, interrupting: false } }
  - { id: log, kind: "bpmn:task", name: Log it, parent: on_note }
edges:
  - { from: start, to: work }
  - { from: work, to: more }
  - { from: c_start, to: cleanup }
  - { from: n_start, to: log }
"#;

#[test]
fn event_sub_processes_of_the_process_start_on_their_event() {
    let app = App::temporary().unwrap();
    let p = process(&app, ORDER);
    let id = register(&app, &p, "o-1", json!({}));
    let other = register(&app, &p, "o-2", json!({}));
    let now = item(&app, &id);
    assert_eq!(names(&now["tracking"]["current"]), ["Work"], "an event sub-process is not where an item starts");
    let listening: Vec<(&str, bool)> = now["tracking"]["event_subs"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| (e["name"].as_str().unwrap(), e["interrupting"].as_bool().unwrap()))
        .collect();
    assert_eq!(listening, [("On cancel", true), ("On note", false)]);

    // One that does not interrupt runs beside the rest, as often as its event comes.
    assert_eq!(run(&app, "signal_publish", json!({ "name": "note" }))["received_by"].as_array().unwrap().len(), 2);
    run(&app, "signal_publish", json!({ "name": "note" }));
    assert_eq!(current(&app, &id), ["Log it", "Log it", "Work"]);
    assert_eq!(names(&item(&app, &id)["tracking"]["inside"]), ["On note", "On note"]);
    close(&app, &id, "log");
    assert_eq!(current(&app, &id), ["Log it", "Work"]);

    // An interrupting one ends everything else, for the item its key names.
    let sent = run(&app, "message_publish", json!({ "name": "cancel", "key": "o-1" }));
    assert_eq!(sent["received_by"]["item_name"], "o-1");
    let now = item(&app, &id);
    assert_eq!(names(&now["tracking"]["current"]), ["Clean up"]);
    assert_eq!(now["tracking"]["nodes"]["work"]["interrupted"], 1);
    assert!(now["tracking"]["event_subs"].as_array().unwrap().is_empty(), "nothing else can start once it was interrupted");
    assert_eq!(
        run(&app, "signal_publish", json!({ "name": "note" }))["received_by"].as_array().unwrap().len(),
        1,
        "only the other item"
    );
    assert_eq!(current(&app, &other), ["Log it", "Log it", "Log it", "Work"]);

    let history = run(&app, "item_history", json!({ "item_id": id }));
    let texts: Vec<&str> = history["events"].as_array().unwrap().iter().map(|e| e["text"].as_str().unwrap()).collect();
    assert!(texts.contains(&"'Work' was interrupted: Interrupted by 'On cancel'."), "{texts:?}");
    assert!(texts.iter().any(|t| t.starts_with("Message 'cancel' received at")), "{texts:?}");
    assert!(run(&app, "report_overview", json!({}))["items"].as_array().unwrap().len() == 2);

    // When the event sub-process ends, so does the item: 'More' is never reached.
    let done = close(&app, &id, "cleanup");
    assert_eq!((done["status"].as_str(), done["outcome"].as_str()), (Some("completed"), Some("")));
    assert_eq!(visits_of(&app, &id, "more"), 0);

    // An item that completes stops listening.
    close(&app, &other, "log");
    close(&app, &other, "log");
    close(&app, &other, "log");
    close(&app, &other, "work");
    assert_eq!(close(&app, &other, "more")["status"], "completed");
    assert_eq!(run(&app, "message_publish", json!({ "name": "cancel", "key": "o-2" }))["delivered"], false);
    assert_eq!(run(&app, "subscription_list", json!({}))["subscriptions"].as_array().unwrap().len(), 0);
}

const GUARDED: &str = r#"
name: Guarded build
nodes:
  - { id: build, kind: "bpmn:subProcess", name: Build }
  - { id: compile, kind: "bpmn:task", name: Compile, parent: build, run: { command: "make" } }
  - { id: on_fail, kind: "bpmn:subProcess", name: On failure, parent: build, data: { triggered_by_event: true } }
  - { id: f_start, kind: "bpmn:startEvent", parent: on_fail, data: { event_type: error } }
  - { id: triage, kind: "bpmn:task", name: Triage, parent: on_fail }
  - { id: nag, kind: "bpmn:subProcess", name: Nag, parent: build, data: { triggered_by_event: true } }
  - { id: t_start, kind: "bpmn:startEvent", parent: nag, data: { event_type: timer, cycle: "R2/PT10M", interrupting: false } }
  - { id: remind, kind: "bpmn:task", name: Remind, parent: nag, data: { set: { reminders: "reminders + 1" } } }
  - { id: caught, kind: "bpmn:boundaryEvent", attached_to: build, data: { event_type: error } }
  - { id: outer, kind: "bpmn:task", name: Outer handler }
  - { id: ship, kind: "bpmn:task", name: Ship }
edges:
  - { from: f_start, to: triage }
  - { from: t_start, to: remind }
  - { from: build, to: ship }
  - { from: caught, to: outer }
"#;

#[test]
fn event_sub_processes_inside_a_sub_process_catch_errors_and_repeat_on_a_cycle() {
    let app = App::temporary().unwrap();
    let p = process(&app, GUARDED);
    let id = register(&app, &p, "x", json!({ "reminders": 0 }));
    assert_eq!(current(&app, &id), ["Compile"]);
    let subs = item(&app, &id)["tracking"]["event_subs"].clone();
    assert_eq!(subs.as_array().unwrap().len(), 2);
    assert!(subs[1]["due_at"].is_string(), "the timer of the event sub-process is waiting: {subs}");

    // A cycle of two fires twice, and the state it belongs to goes on.
    assert_eq!(ring(&app, &id, "t_start"), 1);
    assert_eq!(ring(&app, &id, "t_start"), 1);
    assert_eq!(ring(&app, &id, "t_start"), 0, "R2: no third time");
    let now = item(&app, &id);
    assert_eq!(now["variables"]["reminders"], 2.0);
    assert_eq!(names(&now["tracking"]["current"]), ["Compile"]);

    // The command fails: the error goes to the event sub-process inside, before the boundary event outside.
    let job = claim(&app);
    complete(&app, &job, 2, json!({}));
    let now = item(&app, &id);
    assert_eq!(names(&now["tracking"]["current"]), ["Triage"]);
    assert_eq!(now["tracking"]["nodes"]["compile"]["interrupted"], 1);
    assert!(now["tracking"]["problems"].as_array().unwrap().is_empty(), "{}", now["tracking"]["problems"]);
    // It took the place of the rest of the sub-process: when it ends, the sub-process ends the normal way.
    close(&app, &id, "triage");
    assert_eq!(current(&app, &id), ["Ship"]);
    assert_eq!(visits_of(&app, &id, "outer"), 0);
}

#[test]
fn an_error_event_sub_process_of_the_process_catches_what_nothing_else_does() {
    let app = App::temporary().unwrap();
    let p = process(
        &app,
        r#"
name: Rescued
nodes:
  - { id: a, kind: "bpmn:task", name: A }
  - { id: boom, kind: "bpmn:endEvent", name: Boom, data: { event_type: error, error: E1 } }
  - { id: rescue, kind: "bpmn:subProcess", name: Rescue, data: { triggered_by_event: true } }
  - { id: r_start, kind: "bpmn:startEvent", parent: rescue, data: { event_type: error, error: E1 } }
  - { id: fix, kind: "bpmn:task", name: Fix, parent: rescue }
  - { id: fixed, kind: "bpmn:endEvent", parent: rescue }
edges:
  - { from: a, to: boom }
  - { from: r_start, to: fix }
  - { from: fix, to: fixed }
"#,
    );
    let id = register(&app, &p, "x", json!({}));
    close(&app, &id, "a");
    assert_eq!(current(&app, &id), ["Fix"]);
    let done = close(&app, &id, "fix");
    assert_eq!((done["status"].as_str(), done["outcome"].as_str()), (Some("completed"), Some("")), "the error was handled");
}

// ------------------------------------------------------------------ transactions

const TRIP: &str = r#"
name: Trip
nodes:
  - { id: booking, kind: "bpmn:subProcess", name: Booking, data: { transaction: true } }
  - { id: hotel, kind: "bpmn:task", name: Book hotel, parent: booking }
  - { id: hotel_c, kind: "bpmn:boundaryEvent", attached_to: hotel, data: { event_type: compensation } }
  - { id: cancel_hotel, kind: "bpmn:task", name: Cancel hotel, parent: booking, data: { for_compensation: true } }
  - { id: flight, kind: "bpmn:task", name: Book flight, parent: booking }
  - { id: flight_c, kind: "bpmn:boundaryEvent", attached_to: flight, data: { event_type: compensation } }
  - { id: cancel_flight, kind: "bpmn:task", name: Cancel flight, parent: booking, data: { for_compensation: true } }
  - { id: car, kind: "bpmn:task", name: Book car, parent: booking }
  - { id: fine, kind: "bpmn:exclusiveGateway", name: "All fine?", parent: booking }
  - { id: done, kind: "bpmn:endEvent", parent: booking }
  - { id: failed, kind: "bpmn:endEvent", name: Give up, parent: booking, data: { event_type: cancel } }
  - { id: cancelled, kind: "bpmn:boundaryEvent", name: Cancelled, attached_to: booking, data: { event_type: cancel } }
  - { id: confirm, kind: "bpmn:task", name: Confirm }
  - { id: apologise, kind: "bpmn:task", name: Apologise }
edges:
  - { from: hotel, to: flight }
  - { from: flight, to: fine }
  - { from: fine, to: done, name: "yes" }
  - { from: fine, to: failed, name: "no" }
  - { from: car, to: done }
  - { from: hotel_c, to: cancel_hotel, kind: "bpmn:association" }
  - { from: flight_c, to: cancel_flight, kind: "bpmn:association" }
  - { from: booking, to: confirm }
  - { from: cancelled, to: apologise }
"#;

#[test]
fn cancelling_a_transaction_undoes_what_it_completed_and_leaves_by_the_cancel_event() {
    let app = App::temporary().unwrap();
    let p = process(&app, TRIP);
    let id = register(&app, &p, "rome", json!({}));
    assert_eq!(current(&app, &id), ["Book car", "Book hotel"]);
    close(&app, &id, "hotel");
    close(&app, &id, "flight");
    // The cancel end event: what still runs stops, and what was completed is undone, last first.
    run(&app, "state_close", json!({ "item_id": id, "node_id": "fine", "outcome": "no" }));
    let now = item(&app, &id);
    assert_eq!(names(&now["tracking"]["current"]), ["Cancel flight"]);
    assert_eq!(now["tracking"]["nodes"]["car"]["interrupted"], 1, "the car was not booked yet: it is stopped, not undone");
    close(&app, &id, "cancel_flight");
    assert_eq!(current(&app, &id), ["Cancel hotel"]);
    close(&app, &id, "cancel_hotel");
    let now = item(&app, &id);
    assert_eq!(names(&now["tracking"]["current"]), ["Apologise"]);
    assert_eq!(now["tracking"]["nodes"]["booking"]["interrupted"], 1);
    assert_eq!(visits_of(&app, &id, "confirm"), 0);

    // Without the cancel, the transaction is a sub-process like any other.
    let fine = register(&app, &p, "oslo", json!({}));
    close(&app, &fine, "hotel");
    close(&app, &fine, "flight");
    close(&app, &fine, "car");
    run(&app, "state_close", json!({ "item_id": fine, "node_id": "fine", "outcome": "yes" }));
    assert_eq!(current(&app, &fine), ["Confirm"]);

    // The cancel boundary event taken by hand does the same as the cancel end event.
    let by_hand = register(&app, &p, "lima", json!({}));
    close(&app, &by_hand, "hotel");
    run(&app, "state_close", json!({ "item_id": by_hand, "node_id": "booking", "outcome": "Cancelled" }));
    assert_eq!(current(&app, &by_hand), ["Cancel hotel"]);
    close(&app, &by_hand, "cancel_hotel");
    assert_eq!(current(&app, &by_hand), ["Apologise"]);
}

#[test]
fn compensation_reaches_into_a_completed_sub_process() {
    let app = App::temporary().unwrap();
    let p = process(
        &app,
        r#"
name: Undo deep
nodes:
  - { id: prep, kind: "bpmn:subProcess", name: Prepare }
  - { id: a, kind: "bpmn:task", name: Reserve, parent: prep }
  - { id: a_c, kind: "bpmn:boundaryEvent", attached_to: a, data: { event_type: compensation } }
  - { id: undo_a, kind: "bpmn:task", name: Release, parent: prep, data: { for_compensation: true } }
  - { id: b, kind: "bpmn:task", name: Label, parent: prep }
  - { id: review, kind: "bpmn:task", name: Review }
  - { id: undo, kind: "bpmn:intermediateEvent", name: Undo all, auto_complete: true, data: { event_type: compensation } }
  - { id: last, kind: "bpmn:task", name: Report }
edges:
  - { from: a, to: b }
  - { from: a_c, to: undo_a, kind: "bpmn:association" }
  - { from: prep, to: review }
  - { from: review, to: undo }
  - { from: undo, to: last }
"#,
    );
    let id = register(&app, &p, "x", json!({}));
    close(&app, &id, "a");
    close(&app, &id, "b");
    close(&app, &id, "review");
    assert_eq!(current(&app, &id), ["Release"], "the sub-process is complete, yet its inner step is undone");
    close(&app, &id, "undo_a");
    assert_eq!(current(&app, &id), ["Report"]);
}

// ------------------------------------------------------------- ad-hoc sub-process

const AD_HOC: &str = r#"
name: Investigation
nodes:
  - { id: dig, kind: "bpmn:subProcess", name: Investigate, data: { ad_hoc: true, completion_condition: "solved = true" } }
  - { id: logs, kind: "bpmn:task", name: Read logs, parent: dig }
  - { id: ask, kind: "bpmn:task", name: Ask the author, parent: dig }
  - { id: repro, kind: "bpmn:task", name: Reproduce, parent: dig }
  - { id: bisect, kind: "bpmn:task", name: Bisect, parent: dig }
  - { id: fix, kind: "bpmn:task", name: Fix }
edges:
  - { from: repro, to: bisect }
  - { from: dig, to: fix }
"#;

#[test]
fn the_steps_of_an_ad_hoc_sub_process_are_started_in_any_order() {
    let app = App::temporary().unwrap();
    let p = process(&app, AD_HOC);
    assert_eq!(p["resolved"]["dig"]["performer"], "steps");
    let id = register(&app, &p, "bug-7", json!({}));
    let now = item(&app, &id);
    assert!(now["tracking"]["current"].as_array().unwrap().is_empty(), "nothing starts by itself");
    assert_eq!(names(&now["tracking"]["inside"]), ["Investigate"]);
    let steps: Vec<&str> =
        now["tracking"]["actions"][0]["steps"].as_array().unwrap().iter().map(|s| s["name"].as_str().unwrap()).collect();
    assert_eq!(steps, ["Read logs", "Ask the author", "Reproduce"], "Bisect follows Reproduce: it is not started by hand");

    let start = |step: &str| run(&app, "step_start", json!({ "item_id": id, "step": step, "actor": "pl" }));
    start("logs");
    start("Read logs");
    start("repro");
    assert_eq!(current(&app, &id), ["Read logs", "Read logs", "Reproduce"]);
    assert!(fails(&app, "step_start", json!({ "item_id": id, "step": "bisect" })).contains("not a step"));
    close(&app, &id, "repro");
    assert_eq!(current(&app, &id), ["Bisect", "Read logs", "Read logs"], "flows inside are followed");
    close(&app, &id, "logs");
    assert_eq!(names(&item(&app, &id)["tracking"]["inside"]), ["Investigate"], "not solved yet: it stays open");
    assert_eq!(item(&app, &id)["tracking"]["actions"].as_array().unwrap().last().unwrap()["steps"][0]["started"], 2);

    // The completion condition holds after a step ended: what is still open is cancelled.
    run(&app, "state_close", json!({ "item_id": id, "node_id": "bisect", "variables": { "solved": true } }));
    let now = item(&app, &id);
    assert_eq!(names(&now["tracking"]["current"]), ["Fix"]);
    assert_eq!(now["tracking"]["nodes"]["logs"]["interrupted"], 1);

    // Without a completion condition a person closes it; `activate` names the steps it begins with.
    let free = process(
        &app,
        r#"
name: Free form
nodes:
  - { id: box, kind: "bpmn:subProcess", name: Box, data: { ad_hoc: true, activate: "first" } }
  - { id: a, kind: "bpmn:task", name: A, parent: box }
  - { id: b, kind: "bpmn:task", name: B, parent: box }
  - { id: after, kind: "bpmn:task", name: After }
edges:
  - { from: box, to: after }
"#,
    );
    let id = register(&app, &free, "x", json!({ "first": ["b"] }));
    assert_eq!(current(&app, &id), ["B"]);
    close(&app, &id, "b");
    assert_eq!(names(&item(&app, &id)["tracking"]["inside"]), ["Box"]);
    close(&app, &id, "box");
    assert_eq!(current(&app, &id), ["After"]);
}

// ------------------------------------------------------------------ complex gate

#[test]
fn a_complex_join_fires_when_enough_paths_arrived_and_absorbs_the_rest() {
    let app = App::temporary().unwrap();
    let source = |rule: &str| {
        format!(
            r#"
name: Two of three
nodes:
  - {{ id: split, kind: "bpmn:parallelGateway" }}
  - {{ id: a, kind: "bpmn:task", name: A }}
  - {{ id: b, kind: "bpmn:task", name: B }}
  - {{ id: c, kind: "bpmn:task", name: C }}
  - {{ id: join, kind: "bpmn:complexGateway", name: Two in, data: {{ {rule} }} }}
  - {{ id: after, kind: "bpmn:task", name: After }}
edges:
  - {{ from: split, to: a }}
  - {{ from: split, to: b }}
  - {{ from: split, to: c }}
  - {{ from: a, to: join }}
  - {{ from: b, to: join }}
  - {{ from: c, to: join }}
  - {{ from: join, to: after }}
"#
        )
    };
    for rule in ["activation_count: 2", "activation_condition: \"arrived >= incoming - 1\""] {
        let p = process(&app, &source(rule));
        let id = register(&app, &p, "x", json!({}));
        close(&app, &id, "a");
        assert_eq!(current(&app, &id), ["B", "C"], "{rule}: one is not enough");
        close(&app, &id, "c");
        assert_eq!(current(&app, &id), ["After", "B"], "{rule}: two are");
        close(&app, &id, "b");
        assert_eq!(current(&app, &id), ["After"], "{rule}: the third is absorbed");
        assert_eq!(visits_of(&app, &id, "after"), 1);
        assert_eq!(close(&app, &id, "after")["status"], "completed");
    }
    // Without a rule it waits for every path that can still come, like an inclusive join.
    let p = process(
        &app,
        r#"
name: Whatever comes
nodes:
  - { id: pick, kind: "bpmn:exclusiveGateway", name: Pick }
  - { id: a, kind: "bpmn:task", name: A }
  - { id: b, kind: "bpmn:task", name: B }
  - { id: join, kind: "bpmn:complexGateway", name: Join }
  - { id: after, kind: "bpmn:task", name: After }
edges:
  - { from: pick, to: a, name: a }
  - { from: pick, to: b, name: b }
  - { from: a, to: join }
  - { from: b, to: join }
  - { from: join, to: after }
"#,
    );
    let id = register(&app, &p, "x", json!({}));
    run(&app, "state_close", json!({ "item_id": id, "outcome": "a" }));
    close(&app, &id, "a");
    assert_eq!(current(&app, &id), ["After"]);
}

// ------------------------------------------------------------------------ timers

#[test]
fn timers_take_dates_cycles_and_iso_durations() {
    let app = App::temporary().unwrap();
    let p = process(
        &app,
        r#"
name: Timed
nodes:
  - { id: past, kind: "bpmn:intermediateEvent", name: Since long, data: { event_type: timer, date: "2020-01-01T00:00:00+01:00" } }
  - { id: iso, kind: "bpmn:intermediateEvent", name: Ninety seconds, data: { event_type: timer, duration: PT1M30S } }
  - { id: work, kind: "bpmn:task", name: Work }
  - { id: nag, kind: "bpmn:boundaryEvent", name: Every hour, attached_to: work, data: { event_type: timer, cycle: "R3/PT1H", interrupting: false } }
  - { id: remind, kind: "bpmn:task", name: Remind }
edges:
  - { from: past, to: iso }
  - { from: iso, to: work }
  - { from: nag, to: remind }
"#,
    );
    let id = register(&app, &p, "x", json!({}));
    assert_eq!(current(&app, &id), ["Since long"]);
    assert_eq!(item(&app, &id)["tracking"]["jobs"]["past"]["due_at"], "2019-12-31T23:00:00.000Z");
    assert_eq!(app.tick().unwrap(), 1, "a date that has passed fires at the next look");
    let waiting = item(&app, &id);
    assert_eq!(names(&waiting["tracking"]["current"]), ["Ninety seconds"]);
    let job = &waiting["tracking"]["jobs"]["iso"];
    let seconds = tracegate::db::seconds_between(job["created_at"].as_str().unwrap(), job["due_at"].as_str().unwrap()).unwrap();
    assert!((seconds - 90.0).abs() < 1.0, "{seconds}");
    ring(&app, &id, "iso");
    assert_eq!(current(&app, &id), ["Work"]);
    for round in 1..=3 {
        assert_eq!(ring(&app, &id, "nag"), 1, "round {round}");
    }
    assert_eq!(ring(&app, &id, "nag"), 0, "R3: three times and no more");
    assert_eq!(current(&app, &id), ["Remind", "Remind", "Remind", "Work"]);
}

#[test]
fn a_timer_start_event_creates_items_by_itself() {
    let app = App::temporary().unwrap();
    let source = r#"
name: Nightly check
nodes:
  - { id: nightly, kind: "bpmn:startEvent", name: Every night, data: { event_type: timer, cycle: "R2/P1D" } }
  - { id: check, kind: "bpmn:task", name: Check }
edges:
  - { from: nightly, to: check }
"#;
    let p = process(&app, source);
    let template = run(&app, "template_create_from_process", json!({ "process_id": p["id"] }));
    let due = |app: &App| {
        app.db
            .lock()
            .unwrap()
            .execute("UPDATE schedules SET due_at = '2000-01-01T00:00:00.000Z' WHERE due_at IS NOT NULL", [])
            .unwrap()
    };
    let items = |app: &App| run(app, "item_list", json!({}))["items"].as_array().unwrap().clone();
    assert_eq!(app.tick().unwrap(), 0, "not before its time");
    assert_eq!(due(&app), 1, "one schedule: a template creates no items ({})", template["id"]);
    assert_eq!(app.tick().unwrap(), 1);
    let made = items(&app);
    assert_eq!(made.len(), 1);
    assert!(made[0]["name"].as_str().unwrap().starts_with("Nightly check 20"), "{}", made[0]["name"]);
    assert_eq!(current(&app, made[0]["id"].as_str().unwrap()), ["Check"]);
    // Saving the process without touching the timer does not start the count again.
    run(&app, "process_update", json!({ "process_id": p["id"], "description": "edited" }));
    assert_eq!(due(&app), 1);
    assert_eq!(app.tick().unwrap(), 1);
    assert_eq!(due(&app), 0, "R2: nothing more to come");
    assert_eq!(items(&app).len(), 2);
    // An item can still be registered by hand; it passes the start event without waiting.
    let by_hand = register(&app, &p, "by hand", json!({}));
    assert_eq!(current(&app, &by_hand), ["Check"]);
}

// -------------------------------------------------------------------- conditions

#[test]
fn conditional_events_fire_when_their_condition_becomes_true() {
    let app = App::temporary().unwrap();
    let p = process(
        &app,
        r#"
name: Watched work
nodes:
  - { id: work, kind: "bpmn:task", name: Work }
  - { id: stop, kind: "bpmn:boundaryEvent", name: Halt, attached_to: work, data: { event_type: conditional, condition: "halt = true" } }
  - { id: warn, kind: "bpmn:boundaryEvent", name: Overload, attached_to: work, data: { event_type: conditional, condition: "load > 5", interrupting: false } }
  - { id: halted, kind: "bpmn:task", name: Halted }
  - { id: note, kind: "bpmn:task", name: Note load }
  - { id: next, kind: "bpmn:task", name: Next }
edges:
  - { from: work, to: next }
  - { from: stop, to: halted }
  - { from: warn, to: note }
"#,
    );
    let id = register(&app, &p, "x", json!({}));
    assert_eq!(current(&app, &id), ["Work"]);
    set(&app, &id, json!({ "load": 9 }));
    assert_eq!(current(&app, &id), ["Note load", "Work"]);
    set(&app, &id, json!({ "load": 10 }));
    assert_eq!(current(&app, &id), ["Note load", "Work"], "still true: it does not fire again");
    set(&app, &id, json!({ "load": 1 }));
    set(&app, &id, json!({ "load": 7 }));
    assert_eq!(current(&app, &id), ["Note load", "Note load", "Work"], "false in between: it fires again");
    set(&app, &id, json!({ "halt": true }));
    let now = item(&app, &id);
    assert_eq!(names(&now["tracking"]["current"]), ["Halted", "Note load", "Note load"]);
    assert_eq!(now["tracking"]["nodes"]["work"]["interrupted"], 1);

    // A condition that already holds when the state starts fires at once.
    let early = register(&app, &p, "y", json!({ "halt": true }));
    assert_eq!(current(&app, &early), ["Halted"]);

    // A process can start on a condition: variables are offered to it.
    let hot = process(
        &app,
        r#"
name: Heat alarm
nodes:
  - { id: hot, kind: "bpmn:startEvent", name: Too hot, data: { event_type: conditional, condition: "temperature > 30" } }
  - { id: cool, kind: "bpmn:task", name: Cool down }
edges:
  - { from: hot, to: cool }
"#,
    );
    assert!(
        run(&app, "condition_publish", json!({ "variables": { "temperature": 20 } }))["started"].as_array().unwrap().is_empty()
    );
    let started = run(&app, "condition_publish", json!({ "variables": { "temperature": 35 }, "item_name": "room 4" }));
    assert_eq!(started["started"][0]["process_id"], hot["id"]);
    let made = item(&app, started["started"][0]["item_id"].as_str().unwrap());
    assert_eq!((made["name"].as_str(), made["variables"]["temperature"].as_i64()), (Some("room 4"), Some(35)));
}

// ----------------------------------------------------------- scripts and decisions

#[test]
fn a_script_task_is_run_by_a_worker_with_the_interpreter_of_its_language() {
    let app = App::temporary().unwrap();
    let p = process(
        &app,
        r#"
name: Scripted
nodes:
  - id: calc
    kind: "bpmn:task"
    name: Calculate
    run: { pool: scripts, timeout: 30s }
    data:
      task_type: script
      script_format: python
      script: |
        import json, os
        v = json.load(open(os.environ["TG_VARIABLES"]))
        json.dump({"total": v["a"] + v["b"]}, open(os.environ["TG_OUTPUT"], "w"))
  - { id: big, kind: "bpmn:exclusiveGateway", name: "Big?" }
  - { id: yes, kind: "bpmn:task", name: Big }
  - { id: no, kind: "bpmn:task", name: Small }
edges:
  - { from: calc, to: big }
  - { from: big, to: yes, name: "yes", condition: "total > 10" }
  - { from: big, to: no, name: "no" }
"#,
    );
    assert_eq!(p["resolved"]["calc"]["performer"], "worker");
    let id = register(&app, &p, "x", json!({ "a": 5, "b": 8 }));
    assert!(claim(&app).is_null(), "the script asks for the pool 'scripts'");
    let job = run(&app, "job_claim", json!({ "worker": "w", "pools": ["scripts"] }))["job"].clone();
    assert_eq!(job["spec"]["command"], "python3 \"$TG_SCRIPT\"");
    assert_eq!(job["spec"]["script_file"], "script.py");
    assert!(job["spec"]["script"].as_str().unwrap().contains("json.dump"));
    assert_eq!(job["spec"]["timeout_seconds"], 30.0);
    complete(&app, &job, 0, json!({ "total": 13 }));
    let now = item(&app, &id);
    assert_eq!(now["variables"]["total"], 13, "what a script reports are variables themselves");
    assert_eq!(now["variables"]["calc"]["ok"], true);
    assert!(now["variables"]["calc"].get("total").is_none());
    assert_eq!(names(&now["tracking"]["current"]), ["Big"]);
}

#[test]
fn a_business_rule_task_evaluates_its_decision_table() {
    let app = App::temporary().unwrap();
    let p = process(
        &app,
        r#"
name: Routed
nodes:
  - id: route
    kind: "bpmn:task"
    name: Route
    data:
      task_type: businessRule
      decision:
        hit_policy: first
        inputs: [ risk, "tests.ok" ]
        outputs: [ lane, reviewers ]
        rules:
          - { when: [ "> 7", "-" ], then: [ "'board'", 3 ] }
          - { when: [ "[3..7]", false ], then: [ "'board'", 2 ] }
          - { when: [ "-", "-" ], then: [ "'fast'", 0 ] }
  - { id: lane, kind: "bpmn:exclusiveGateway", name: Lane }
  - { id: board, kind: "bpmn:task", name: Board review }
  - { id: fast, kind: "bpmn:task", name: Fast lane }
edges:
  - { from: route, to: lane }
  - { from: lane, to: board, name: board, condition: "route.lane = 'board'" }
  - { from: lane, to: fast, name: fast }
"#,
    );
    assert_eq!(p["resolved"]["route"]["performer"], "engine");
    let risky = register(&app, &p, "risky", json!({ "risk": 9, "tests": { "ok": true } }));
    let now = item(&app, &risky);
    assert_eq!(names(&now["tracking"]["current"]), ["Board review"]);
    assert_eq!(now["variables"]["route"], json!({ "lane": "board", "reviewers": 3, "matched": 1, "rule": 1 }));
    let failing = register(&app, &p, "failing", json!({ "risk": 4, "tests": { "ok": false } }));
    assert_eq!(item(&app, &failing)["variables"]["route"]["reviewers"], 2);
    let plain = register(&app, &p, "plain", json!({}));
    assert_eq!(current(&app, &plain), ["Fast lane"], "inputs that are not set match only `-`");

    // A table that cannot be read is said when the process is saved, and stops the item where a person sees it.
    let broken = run(
        &app,
        "process_create",
        json!({ "source": "name: Broken\nnodes:\n  - { id: d, kind: \"bpmn:task\", name: D, data: { decision: { hit_policy: unique, inputs: [n], outputs: [x], rules: [ { when: [\"> 0\"], then: [1] }, { when: [\"> 1\"], then: [2] } ] } } }\n" }),
    );
    let id = register(&app, &broken, "x", json!({ "n": 5 }));
    let problems = item(&app, &id)["tracking"]["problems"].to_string();
    assert!(problems.contains("rules 1, 2 all match"), "{problems}");
}

// -------------------------------------------------------------------- variables

#[test]
fn runs_of_a_multi_instance_sub_process_keep_their_own_results() {
    let app = App::temporary().unwrap();
    let p = process(
        &app,
        r#"
name: Per module
nodes:
  - { id: each, kind: "bpmn:subProcess", name: Each module, data: { multi_instance: { collection: modules, element: module } } }
  - { id: build, kind: "bpmn:task", name: Build, parent: each, run: { command: "make" } }
  - { id: size, kind: "bpmn:task", name: Size, parent: each, data: { set: { doubled: "build.bytes * 2" } } }
  - { id: after, kind: "bpmn:task", name: After }
edges:
  - { from: build, to: size }
  - { from: each, to: after }
"#,
    );
    let id = register(&app, &p, "x", json!({ "modules": ["io", "mesh"] }));
    let (first, second) = (claim(&app), claim(&app));
    assert_eq!((first["variables"]["module"].as_str(), second["variables"]["module"].as_str()), (Some("io"), Some("mesh")));
    // The second run finishes first: each result stays with its own run.
    complete(&app, &second, 0, json!({ "bytes": 20 }));
    complete(&app, &first, 0, json!({ "bytes": 10 }));
    let now = item(&app, &id);
    assert_eq!(names(&now["tracking"]["current"]), ["After"]);
    let results = &now["variables"]["each"]["results"];
    assert_eq!((results[0]["build"]["bytes"].as_i64(), results[0]["doubled"].as_f64()), (Some(10), Some(20.0)));
    assert_eq!((results[1]["build"]["bytes"].as_i64(), results[1]["doubled"].as_f64()), (Some(20), Some(40.0)));
    assert_eq!(now["variables"]["each"]["ok"], true);
    assert!(now["variables"].get("build").is_none() && now["variables"].get("doubled").is_none(), "{}", now["variables"]);
}

#[test]
fn inputs_and_outputs_give_an_action_variables_of_its_own() {
    let app = App::temporary().unwrap();
    let p = process(
        &app,
        r#"
name: Scoped
nodes:
  - { id: sub, kind: "bpmn:subProcess", name: Sub, data: { input: { n: "count + 1" }, output: { result: n } } }
  - { id: twice, kind: "bpmn:task", name: Twice, parent: sub, data: { set: { n: "n * 2", seen: "n" } } }
  - { id: after, kind: "bpmn:task", name: After }
edges:
  - { from: sub, to: after }
"#,
    );
    let id = register(&app, &p, "x", json!({ "count": 4 }));
    let now = item(&app, &id);
    assert_eq!(names(&now["tracking"]["current"]), ["After"]);
    assert_eq!(now["variables"], json!({ "count": 4, "result": 10.0, "seen": 10.0 }), "n stayed inside the sub-process");

    // A call activity with mappings hands over what the input names and takes back what the output names.
    let child = process(
        &app,
        "name: Child\nnodes:\n  - { id: c, kind: \"bpmn:task\", name: C, data: { set: { answer: \"question + 1\", extra: \"1\" } } }\n  - { id: hold, kind: \"bpmn:task\", name: Hold }\nedges:\n  - { from: c, to: hold }\n",
    );
    let parent = process(
        &app,
        r#"
name: Parent
nodes:
  - { id: call, kind: "bpmn:callActivity", name: Ask, data: { called_process: Child, input: { question: x }, output: { y: answer } } }
  - { id: after, kind: "bpmn:task", name: After }
edges:
  - { from: call, to: after }
"#,
    );
    let _ = child;
    let id = register(&app, &parent, "p", json!({ "x": 41, "secret": "s" }));
    let sent = item(&app, &id)["tracking"]["children"][0]["item_id"].as_str().unwrap().to_string();
    assert_eq!(
        item(&app, &sent)["variables"],
        json!({ "question": 41, "answer": 42.0, "extra": 1.0 }),
        "the child was given the input only"
    );
    close(&app, &sent, "hold");
    let now = item(&app, &id);
    assert_eq!(names(&now["tracking"]["current"]), ["After"]);
    assert_eq!(now["variables"]["y"], 42.0);
    assert!(now["variables"].get("answer").is_none() && now["variables"].get("question").is_none());

    // An input that cannot be worked out stops the state where a person sees it.
    let stuck = register(&app, &p, "no count", json!({}));
    let problems = item(&app, &stuck)["tracking"]["problems"].to_string();
    assert!(problems.contains("The input 'n = count + 1'"), "{problems}");
    set(&app, &stuck, json!({ "count": 1 }));
    run(&app, "item_advance", json!({ "item_id": stuck }));
    assert_eq!(item(&app, &stuck)["variables"]["result"], 4.0);
}

// --------------------------------------------- messages, escalations, implicit split

#[test]
fn messages_can_be_kept_and_send_tasks_send_them() {
    let app = App::temporary().unwrap();
    let waiter = process(
        &app,
        r#"
name: Waiter
nodes:
  - { id: prep, kind: "bpmn:task", name: Prepare }
  - { id: go, kind: "bpmn:intermediateEvent", name: Go, data: { event_type: message, message: go, correlation_key: "${partner}" } }
  - { id: after, kind: "bpmn:task", name: After }
edges:
  - { from: prep, to: go }
  - { from: go, to: after }
"#,
    );
    // Nobody waits yet. Without a ttl the message is gone; with one it is kept for whoever comes.
    assert_eq!(run(&app, "message_publish", json!({ "name": "go", "key": "a" }))["kept"], false);
    let kept = run(&app, "message_publish", json!({ "name": "go", "key": "a", "ttl": "10m", "variables": { "note": "early" } }));
    assert_eq!((kept["delivered"].as_bool(), kept["kept"].as_bool()), (Some(false), Some(true)));
    let other = register(&app, &waiter, "w-b", json!({ "partner": "b" }));
    close(&app, &other, "prep");
    assert_eq!(current(&app, &other), ["Go"], "the kept message has another key");
    let id = register(&app, &waiter, "w-a", json!({ "partner": "a" }));
    close(&app, &id, "prep");
    let now = item(&app, &id);
    assert_eq!(names(&now["tracking"]["current"]), ["After"], "the message was already there");
    assert_eq!(now["variables"]["note"], "early");
    let again = register(&app, &waiter, "w-a2", json!({ "partner": "a" }));
    close(&app, &again, "prep");
    assert_eq!(current(&app, &again), ["Go"], "a kept message is delivered once");

    // A send task sends its message when it starts; `ttl` keeps it when the receiver is not there yet.
    let sender = process(
        &app,
        r#"
name: Sender
nodes:
  - { id: tell, kind: "bpmn:task", name: Tell, data: { task_type: send, message: go, correlation_key: "${item.name}", ttl: 5m } }
  - { id: sent, kind: "bpmn:task", name: Sent }
edges:
  - { from: tell, to: sent }
"#,
    );
    assert_eq!(sender["resolved"]["tell"]["performer"], "engine");
    let s = register(&app, &sender, "b", json!({}));
    assert_eq!(current(&app, &s), ["Sent"]);
    assert_eq!(current(&app, &other), ["After"]);
    let early = register(&app, &sender, "c", json!({}));
    assert_eq!(current(&app, &early), ["Sent"]);
    let late = register(&app, &waiter, "w-c", json!({ "partner": "c" }));
    close(&app, &late, "prep");
    assert_eq!(current(&app, &late), ["After"]);
}

#[test]
fn an_escalation_in_a_called_item_reaches_the_call_activity() {
    let app = App::temporary().unwrap();
    process(
        &app,
        r#"
name: Slow child
nodes:
  - { id: c, kind: "bpmn:task", name: Work }
  - { id: late, kind: "bpmn:intermediateEvent", name: Late, auto_complete: true, data: { event_type: escalation, escalation: LATE } }
  - { id: rest, kind: "bpmn:task", name: Rest }
edges:
  - { from: c, to: late }
  - { from: late, to: rest }
"#,
    );
    let parent = process(
        &app,
        r#"
name: Caller
nodes:
  - { id: call, kind: "bpmn:callActivity", name: Call, data: { called_process: Slow child } }
  - { id: heard, kind: "bpmn:boundaryEvent", name: Late, attached_to: call, data: { event_type: escalation, escalation: LATE, interrupting: false } }
  - { id: notify, kind: "bpmn:task", name: Notify }
  - { id: after, kind: "bpmn:task", name: After }
edges:
  - { from: call, to: after }
  - { from: heard, to: notify }
"#,
    );
    let id = register(&app, &parent, "p", json!({}));
    let child = item(&app, &id)["tracking"]["children"][0]["item_id"].as_str().unwrap().to_string();
    close(&app, &child, "c");
    assert_eq!(current(&app, &child), ["Rest"], "the escalation does not stop the child");
    assert_eq!(current(&app, &id), ["Call", "Notify"]);
    close(&app, &child, "rest");
    assert_eq!(current(&app, &id), ["After", "Notify"]);
}

#[test]
fn an_action_set_to_split_takes_every_flow_that_holds() {
    let app = App::temporary().unwrap();
    let p = process(
        &app,
        r#"
name: Implicit split
nodes:
  - { id: t, kind: "bpmn:task", name: T, data: { split: all } }
  - { id: a, kind: "bpmn:task", name: A }
  - { id: b, kind: "bpmn:task", name: B }
  - { id: c, kind: "bpmn:task", name: C }
edges:
  - { from: t, to: a }
  - { from: t, to: b, name: big, condition: "big = true" }
  - { from: t, to: c, name: small, condition: "big = false" }
"#,
    );
    let id = register(&app, &p, "x", json!({}));
    assert_eq!(item(&app, &id)["tracking"]["actions"][0]["choose"], "many");
    run(&app, "state_close", json!({ "item_id": id, "variables": { "big": true } }));
    assert_eq!(current(&app, &id), ["A", "B"]);
    let by_hand = register(&app, &p, "y", json!({}));
    run(&app, "state_close", json!({ "item_id": by_hand, "outcomes": ["small", "a"] }));
    assert_eq!(current(&app, &by_hand), ["A", "C"]);
}

#[test]
fn sub_processes_stored_with_the_old_remark_now_execute() {
    let app = App::temporary().unwrap();
    let p = run(
        &app,
        "process_create",
        json!({ "source": "name: Old\nnodes:\n  - { id: box, kind: \"bpmn:subProcess\", name: Box, data: { not_executed: \"an ad-hoc sub-process\" } }\n  - { id: a, kind: \"bpmn:task\", name: A, parent: box }\n" }),
    );
    let node = &p["graph"]["nodes"][0];
    assert_eq!(node["data"], json!({ "ad_hoc": true }));
    assert_eq!(p["resolved"]["box"]["performer"], "steps");
}

#[test]
fn the_change_review_example_is_clean_and_takes_its_lanes() {
    let app = App::temporary().unwrap();
    let p = process(&app, include_str!("../../examples/change-review.yaml"));
    // A small change: the script reports, the table picks the light lane, the transaction runs.
    let id = register(&app, &p, "typo", json!({}));
    let job = claim(&app);
    assert_eq!(job["spec"]["command"], "sh \"$TG_SCRIPT\"");
    complete(&app, &job, 0, json!({ "lines": 160, "touches_solver": false }));
    let now = item(&app, &id);
    assert_eq!(now["variables"]["route"]["lane"], "light");
    assert_eq!(names(&now["tracking"]["current"]), ["Patch"]);
    assert_eq!(now["tracking"]["event_subs"].as_array().unwrap().len(), 2);
    complete(&app, &claim(&app), 0, json!({}));
    // Verification fails: the transaction is cancelled, the patch reverted, the author told.
    complete(&app, &claim(&app), 1, json!({}));
    let revert = claim(&app);
    assert_eq!(revert["node"]["name"], "Revert patch");
    complete(&app, &revert, 0, json!({}));
    assert_eq!(current(&app, &id), ["Tell the author"]);
    assert_eq!(close(&app, &id, "tell")["status"], "completed");
}

#[test]
fn a_sub_process_can_undo_itself_with_a_compensation_event_sub_process() {
    let app = App::temporary().unwrap();
    let p = process(
        &app,
        r#"
name: Undo by handler
nodes:
  - { id: prep, kind: "bpmn:subProcess", name: Prepare }
  - { id: a, kind: "bpmn:task", name: Reserve, parent: prep }
  - { id: a_c, kind: "bpmn:boundaryEvent", attached_to: a, data: { event_type: compensation } }
  - { id: undo_a, kind: "bpmn:task", name: Release, parent: prep, data: { for_compensation: true } }
  - { id: on_undo, kind: "bpmn:subProcess", name: Undo preparation, parent: prep, data: { triggered_by_event: true } }
  - { id: u_start, kind: "bpmn:startEvent", parent: on_undo, data: { event_type: compensation } }
  - { id: inner, kind: "bpmn:intermediateEvent", name: Undo inner, parent: on_undo, auto_complete: true, data: { event_type: compensation } }
  - { id: tidy, kind: "bpmn:task", name: Tidy up, parent: on_undo }
  - { id: review, kind: "bpmn:task", name: Review }
  - { id: undo, kind: "bpmn:intermediateEvent", name: Undo all, auto_complete: true, data: { event_type: compensation } }
  - { id: last, kind: "bpmn:task", name: Report }
edges:
  - { from: a_c, to: undo_a, kind: "bpmn:association" }
  - { from: u_start, to: inner }
  - { from: inner, to: tidy }
  - { from: prep, to: review }
  - { from: review, to: undo }
  - { from: undo, to: last }
"#,
    );
    let id = register(&app, &p, "x", json!({}));
    close(&app, &id, "a");
    assert!(item(&app, &id)["tracking"]["event_subs"].as_array().unwrap().is_empty(), "a compensation handler does not listen");
    close(&app, &id, "review");
    // The sub-process has its own way of undoing: that runs, and decides itself to undo the inner step.
    assert_eq!(current(&app, &id), ["Release"]);
    assert_eq!(names(&item(&app, &id)["tracking"]["inside"]), ["Undo all", "Undo inner", "Undo preparation"]);
    close(&app, &id, "undo_a");
    assert_eq!(current(&app, &id), ["Tidy up"]);
    close(&app, &id, "tidy");
    assert_eq!(current(&app, &id), ["Report"]);
}

#[test]
fn an_interrupting_event_sub_process_cancels_called_items_and_a_retry_does_not_listen_twice() {
    let app = App::temporary().unwrap();
    process(&app, "name: Callee\nnodes:\n  - { id: c, kind: \"bpmn:task\", name: C }\n");
    let p = process(
        &app,
        r#"
name: Caller with an exit
nodes:
  - { id: box, kind: "bpmn:subProcess", name: Box, data: { input: { n: "count + 1" } } }
  - { id: call, kind: "bpmn:callActivity", name: Call, parent: box, data: { called_process: Callee } }
  - { id: on_stop, kind: "bpmn:subProcess", name: On stop, parent: box, data: { triggered_by_event: true } }
  - { id: s_start, kind: "bpmn:startEvent", parent: on_stop, data: { event_type: signal, signal: stop } }
  - { id: note, kind: "bpmn:task", name: Note, parent: on_stop }
  - { id: after, kind: "bpmn:task", name: After }
edges:
  - { from: s_start, to: note }
  - { from: box, to: after }
"#,
    );
    // The input cannot be worked out at first: the sub-process is stuck, then tried again.
    let id = register(&app, &p, "x", json!({}));
    assert!(!item(&app, &id)["tracking"]["problems"].as_array().unwrap().is_empty());
    set(&app, &id, json!({ "count": 1 }));
    run(&app, "item_advance", json!({ "item_id": id }));
    run(&app, "item_advance", json!({ "item_id": id }));
    let listening = run(&app, "subscription_list", json!({}))["subscriptions"].as_array().unwrap().len();
    assert_eq!(listening, 1, "the event sub-process listens once");
    let child = item(&app, &id)["tracking"]["children"][0]["item_id"].as_str().unwrap().to_string();
    assert_eq!(item(&app, &child)["status"], "in_progress");
    run(&app, "signal_publish", json!({ "name": "stop" }));
    assert_eq!(current(&app, &id), ["Note"]);
    let cancelled = item(&app, &child);
    assert_eq!((cancelled["status"].as_str(), cancelled["outcome"].as_str()), (Some("completed"), Some("cancelled")));
    close(&app, &id, "note");
    assert_eq!(current(&app, &id), ["After"]);
}

#[test]
fn what_a_run_sets_or_hands_on_is_gathered_with_its_result() {
    let app = App::temporary().unwrap();
    // A multi-instance script task: what each script reports stays with its run.
    let p = process(
        &app,
        r#"
name: Scripts per file
nodes:
  - { id: each, kind: "bpmn:task", name: Count, data: { task_type: script, script_format: sh, script: "wc -l", multi_instance: { collection: files, element: file } } }
  - { id: after, kind: "bpmn:task", name: After }
edges:
  - { from: each, to: after }
"#,
    );
    let id = register(&app, &p, "x", json!({ "files": ["a", "b"] }));
    let (a, b) = (claim(&app), claim(&app));
    complete(&app, &a, 0, json!({ "total": 3 }));
    complete(&app, &b, 0, json!({ "total": 5 }));
    let now = item(&app, &id);
    let results = &now["variables"]["each"]["results"];
    assert_eq!(
        (results[0]["total"].as_i64(), results[1]["total"].as_i64(), results[1]["ok"].as_bool()),
        (Some(3), Some(5), Some(true))
    );
    assert!(now["variables"].get("total").is_none());

    // A run closed by hand: the variables given with it are part of its result.
    let manual = process(
        &app,
        r#"
name: By hand per file
nodes:
  - { id: each, kind: "bpmn:task", name: Look, data: { multi_instance: { collection: files, element: file }, output: { verdict: "grade" } } }
  - { id: after, kind: "bpmn:task", name: After }
edges:
  - { from: each, to: after }
"#,
    );
    let id = register(&app, &manual, "y", json!({ "files": ["a", "b"] }));
    let runs: Vec<String> = item(&app, &id)["tracking"]["current"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v["id"].as_str().unwrap().to_string())
        .collect();
    run(&app, "state_close", json!({ "item_id": id, "visit_id": runs[0], "variables": { "grade": "good" } }));
    // The second run gives nothing: its output cannot be worked out, which is no reason to refuse a person.
    run(&app, "state_close", json!({ "item_id": id, "visit_id": runs[1] }));
    let now = item(&app, &id);
    assert_eq!(names(&now["tracking"]["current"]), ["After"]);
    assert_eq!(now["variables"]["each"]["results"][0], json!({ "grade": "good", "verdict": "good" }));
    assert!(now["variables"].get("verdict").is_none(), "each run hands on into its own result");
}

#[test]
fn a_call_activity_per_element_hands_on_per_run_and_never_dead_ends() {
    let app = App::temporary().unwrap();
    process(&app, "name: Sizer\nnodes:\n  - { id: c, kind: \"bpmn:task\", name: C, data: { set: { size: \"n * 10\" } } }\n");
    let p = process(
        &app,
        r#"
name: Sizes
nodes:
  - { id: call, kind: "bpmn:callActivity", name: Size, data: { called_process: Sizer, input: { n: unit }, output: { bytes: size }, multi_instance: { collection: units, element: unit } } }
  - { id: after, kind: "bpmn:task", name: After }
edges:
  - { from: call, to: after }
"#,
    );
    let id = register(&app, &p, "x", json!({ "units": [1, 2] }));
    let now = item(&app, &id);
    assert_eq!(names(&now["tracking"]["current"]), ["After"]);
    let results = &now["variables"]["call"]["results"];
    assert_eq!((results[0]["bytes"].as_f64(), results[1]["bytes"].as_f64()), (Some(10.0), Some(20.0)));
    assert!(now["tracking"]["problems"].as_array().unwrap().is_empty(), "{}", now["tracking"]["problems"]);

    // An output the called item does not provide is a problem a person can see, and can close by hand.
    process(&app, "name: Empty\nnodes:\n  - { id: c, kind: \"bpmn:task\", name: C, data: { set: { other: \"1\" } } }\n");
    let single = process(
        &app,
        r#"
name: Wants more
nodes:
  - { id: call, kind: "bpmn:callActivity", name: Ask, data: { called_process: Empty, output: { answer: missing } } }
  - { id: after, kind: "bpmn:task", name: After }
edges:
  - { from: call, to: after }
"#,
    );
    let id = register(&app, &single, "y", json!({}));
    let stuck = item(&app, &id);
    assert!(
        stuck["tracking"]["problems"].to_string().contains("The output 'answer = missing'"),
        "{}",
        stuck["tracking"]["problems"]
    );
    run(&app, "item_advance", json!({ "item_id": id }));
    assert_eq!(item(&app, &id)["tracking"]["children"].as_array().unwrap().len(), 1, "another try does not call again");
    close(&app, &id, "call");
    assert_eq!(current(&app, &id), ["After"]);
}

#[test]
fn smaller_rules_a_decision_does_not_guess_flows_into_event_sub_processes_are_ignored() {
    let app = App::temporary().unwrap();
    // A sum over a variable that is not set is a problem, not a piece of text.
    let p = process(
        &app,
        "name: Strict\nnodes:\n  - { id: d, kind: \"bpmn:task\", name: D, data: { decision: { inputs: [kind], outputs: [n], rules: [ { when: [gold], then: [\"risk - 2\"] } ] } } }\n",
    );
    let id = register(&app, &p, "x", json!({ "kind": "gold" }));
    let problems = item(&app, &id)["tracking"]["problems"].to_string();
    assert!(problems.contains("risk - 2") && problems.contains("not set"), "{problems}");
    set(&app, &id, json!({ "risk": 5 }));
    run(&app, "item_advance", json!({ "item_id": id }));
    assert_eq!(item(&app, &id)["variables"]["d"]["n"], 3.0);

    // A flow drawn to an event sub-process does not start it.
    let drawn = run(
        &app,
        "process_create",
        json!({ "source": r#"
name: Drawn wrongly
nodes:
  - { id: a, kind: "bpmn:task", name: A }
  - { id: sub, kind: "bpmn:subProcess", name: On alarm, data: { triggered_by_event: true } }
  - { id: s, kind: "bpmn:startEvent", parent: sub, data: { event_type: signal, signal: alarm } }
  - { id: t, kind: "bpmn:task", name: T, parent: sub }
edges:
  - { from: a, to: sub }
  - { from: s, to: t }
"# }),
    );
    assert!(drawn["warnings"].to_string().contains("the flows to and from it are ignored"), "{}", drawn["warnings"]);
    let id = register(&app, &drawn, "x", json!({}));
    assert_eq!(close(&app, &id, "a")["status"], "completed");

    // Conditions the engine watches are not listed as something to send, and an ad-hoc
    // sub-process with nothing going on waits for a person.
    let watched = process(
        &app,
        r#"
name: Watched box
nodes:
  - { id: box, kind: "bpmn:subProcess", name: Box, data: { ad_hoc: true } }
  - { id: a, kind: "bpmn:task", name: A, parent: box }
  - { id: stop, kind: "bpmn:boundaryEvent", name: Stop, attached_to: box, data: { event_type: conditional, condition: "halt = true" } }
  - { id: out, kind: "bpmn:task", name: Out }
edges:
  - { from: stop, to: out }
"#,
    );
    let id = register(&app, &watched, "x", json!({}));
    assert!(run(&app, "subscription_list", json!({ "item_id": id }))["subscriptions"].as_array().unwrap().is_empty());
    let action = item(&app, &id)["tracking"]["actions"][0].clone();
    assert_eq!((action["performer"].as_str(), action["listens"].as_array().unwrap().len()), (Some("person"), 0));
    run(&app, "step_start", json!({ "item_id": id, "step": "a" }));
    assert_eq!(item(&app, &id)["tracking"]["actions"].as_array().unwrap().last().unwrap()["performer"], "steps");
    set(&app, &id, json!({ "halt": true }));
    assert_eq!(current(&app, &id), ["Out"]);
}

#[test]
fn a_store_with_the_old_remark_is_rewritten_when_it_is_opened() {
    let dir = std::env::temp_dir().join(format!("tracegate-remark-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let id = {
        let app = App::open(&dir).unwrap();
        let p = process(
            &app,
            "name: Old trip\nnodes:\n  - { id: box, kind: \"bpmn:subProcess\", name: Box, data: { transaction: true } }\n  - { id: a, kind: \"bpmn:task\", name: A, parent: box }\n",
        );
        let id = p["id"].as_str().unwrap().to_string();
        let changed = app
            .db
            .lock()
            .unwrap()
            .execute("UPDATE processes SET graph = replace(graph, '\"transaction\":true', '\"not_executed\":\"a transaction\"') WHERE id = ?1", [&id])
            .unwrap();
        assert_eq!(changed, 1);
        id
    };
    let app = App::open(&dir).unwrap();
    let stored = run(&app, "process_get", json!({ "process_id": id }));
    assert_eq!(
        stored["graph"]["nodes"][0]["data"],
        json!({ "transaction": true }),
        "what the editor reads is the setting, not the remark"
    );
    drop(app);
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn review_points_old_conditional_waits_absorbed_arrivals_idle_ad_hoc_and_cancelled_timers() {
    let app = App::temporary().unwrap();
    // An item that waited on a conditional event before conditions were watched has nothing
    // listening for it; the next look at the item starts watching.
    let p = process(
        &app,
        r#"
name: Waits for a condition
nodes:
  - { id: w, kind: "bpmn:intermediateEvent", name: Until ready, data: { event_type: conditional, condition: "ready = true" } }
  - { id: after, kind: "bpmn:task", name: After }
edges:
  - { from: w, to: after }
"#,
    );
    let id = register(&app, &p, "x", json!({}));
    assert_eq!(app.db.lock().unwrap().execute("DELETE FROM subscriptions WHERE item_id = ?1", [&id]).unwrap(), 1);
    set(&app, &id, json!({ "ready": true }));
    assert_eq!(current(&app, &id), ["After"]);

    // What a complex gate absorbs is not counted as interrupted.
    let two = process(
        &app,
        r#"
name: One of two
nodes:
  - { id: split, kind: "bpmn:parallelGateway" }
  - { id: a, kind: "bpmn:task", name: A }
  - { id: b, kind: "bpmn:task", name: B }
  - { id: join, kind: "bpmn:complexGateway", name: First in, data: { activation_count: 1 } }
  - { id: after, kind: "bpmn:task", name: After }
edges:
  - { from: split, to: a }
  - { from: split, to: b }
  - { from: a, to: join }
  - { from: b, to: join }
  - { from: join, to: after }
"#,
    );
    let id = register(&app, &two, "x", json!({}));
    close(&app, &id, "a");
    close(&app, &id, "b");
    let now = item(&app, &id);
    assert_eq!(names(&now["tracking"]["current"]), ["After"]);
    assert_eq!(now["tracking"]["nodes"]["join"]["interrupted"], 0);

    // The status report says where an item in an idle ad-hoc sub-process is and who it waits for.
    let box_ = process(
        &app,
        "name: Idle box\nnodes:\n  - { id: box, kind: \"bpmn:subProcess\", name: Box, data: { ad_hoc: true } }\n  - { id: a, kind: \"bpmn:task\", name: A, parent: box }\n",
    );
    let id = register(&app, &box_, "idle", json!({}));
    let report = run(&app, "report_overview", json!({ "process_id": box_["id"] }));
    let row = &report["items"][0];
    assert_eq!((row["current"][0]["node_name"].as_str(), row["current"][0]["performer"].as_str()), (Some("Box"), Some("person")));
    run(&app, "step_start", json!({ "item_id": id, "step": "a" }));
    let row = run(&app, "report_overview", json!({ "process_id": box_["id"] }))["items"][0].clone();
    assert_eq!(names(&row["current"]), ["A"]);

    // The timer of an event sub-process of the top level can be cancelled like any other job.
    let timed = process(
        &app,
        r#"
name: Top-level timer
nodes:
  - { id: work, kind: "bpmn:task", name: Work }
  - { id: sub, kind: "bpmn:subProcess", name: Later, data: { triggered_by_event: true } }
  - { id: s, kind: "bpmn:startEvent", parent: sub, data: { event_type: timer, duration: 1h, interrupting: false } }
  - { id: t, kind: "bpmn:task", name: T, parent: sub }
edges:
  - { from: s, to: t }
"#,
    );
    let id = register(&app, &timed, "x", json!({}));
    let job = item(&app, &id)["tracking"]["jobs"]["s"]["id"].as_str().unwrap().to_string();
    assert_eq!(run(&app, "job_cancel", json!({ "job_id": job }))["job"]["status"], "cancelled");
    assert!(item(&app, &id)["tracking"]["event_subs"].as_array().unwrap().is_empty());
    assert_eq!(run(&app, "job_retry", json!({ "job_id": job }))["job"]["status"], "queued");
    assert_eq!(ring(&app, &id, "s"), 1);
    assert_eq!(current(&app, &id), ["T", "Work"]);
}
