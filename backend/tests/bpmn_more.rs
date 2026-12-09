//! What the engine learned last: starts that need several events remember them until all have
//! come, conditions of loops, completions and events in a scripting language are put to a worker,
//! cron's `W` and `#`, sub-processes with variables of their own, a default time messages are
//! kept, and conditional starts the engine looks at by itself.

use serde_json::{Value, json};
use tracegate::db::App;

fn run(app: &App, op: &str, input: Value) -> Value {
    app.run(op, input.clone(), "cli").unwrap_or_else(|e| panic!("{op} {input} failed: {e}"))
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

/// What a job asks a worker to evaluate: the conditions by name.
fn asked(job: &Value) -> Value {
    serde_json::from_str(job["spec"]["env"]["TG_CONDITIONS"].as_str().unwrap_or("null")).unwrap()
}

fn items_of(app: &App, process: &Value) -> Vec<Value> {
    run(app, "item_list", json!({ "process_id": process["id"] }))["items"].as_array().unwrap().clone()
}

fn open_listeners(app: &App, item_id: &str) -> Vec<String> {
    let db = app.db.lock().unwrap();
    let mut stmt = db
        .prepare("SELECT kind || ':' || name FROM subscriptions WHERE item_id = ?1 AND status = 'open' AND kind != 'condition' ORDER BY 1")
        .unwrap();
    stmt.query_map([item_id], |r| r.get(0)).unwrap().collect::<rusqlite::Result<_>>().unwrap()
}

// ------------------------------------------------- starts that need several events

#[test]
fn a_parallel_start_remembers_its_events_per_key_until_all_have_come() {
    let app = App::temporary().unwrap();
    let p = process(
        &app,
        r#"
name: Order and payment
nodes:
  - id: begin
    kind: "bpmn:startEvent"
    name: Both
    data:
      parallel: true
      events:
        - { event_type: message, message: order }
        - { event_type: message, message: payment }
        - { event_type: signal, signal: open-for-business }
  - { id: ship, kind: "bpmn:task", name: Ship }
edges:
  - { from: begin, to: ship }
"#,
    );
    // Two orders and one payment come in before anything can start.
    let a = run(&app, "message_publish", json!({ "name": "order", "key": "A", "variables": { "what": "tea" } }));
    assert_eq!(a["delivered"], true);
    assert_eq!(a["started"], json!([]));
    assert_eq!(a["remembered"][0]["arrived"], 1);
    assert_eq!(a["remembered"][0]["of"], 3);
    assert_eq!(a["kept"], false, "it was taken by the start, not put aside as a message nobody waits for");
    run(&app, "message_publish", json!({ "name": "order", "key": "B", "variables": { "what": "jam" } }));
    let paid = run(&app, "message_publish", json!({ "name": "payment", "key": "B", "variables": { "paid": 12 } }));
    assert_eq!(paid["remembered"][0]["arrived"], 2);
    assert_eq!(items_of(&app, &p).len(), 0);
    let listed = run(&app, "subscription_list", json!({ "process_id": p["id"] }));
    let parts: Vec<String> = listed["starts"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| format!("{}/{}", s["part"].as_str().unwrap(), s["key"].as_str().unwrap()))
        .collect();
    assert_eq!(parts, ["begin#0/A", "begin#0/B", "begin#1/B"]);

    // The signal has no key: it completes the oldest set that is complete with it, which is B's.
    let opened = run(&app, "signal_publish", json!({ "name": "open-for-business", "variables": { "season": "winter" } }));
    assert_eq!(opened["started"].as_array().unwrap().len(), 1);
    let b = opened["started"][0]["item_id"].as_str().unwrap().to_string();
    let made = item(&app, &b);
    assert_eq!(names(&made["tracking"]["current"]), ["Ship"]);
    assert_eq!(made["variables"], json!({ "what": "jam", "paid": 12, "season": "winter" }), "what every event carried");
    assert_eq!(open_listeners(&app, &b), Vec::<String>::new(), "it waits for nothing: all had come");
    // A's order is still remembered, and needs its own payment and another signal.
    assert_eq!(run(&app, "subscription_list", json!({ "process_id": p["id"] }))["starts"].as_array().unwrap().len(), 1);
    run(&app, "signal_publish", json!({ "name": "open-for-business" }));
    assert_eq!(items_of(&app, &p).len(), 1);
    let last = run(&app, "message_publish", json!({ "name": "payment", "key": "A", "item_name": "order A" }));
    assert_eq!(last["started"][0]["item_name"], "order A");
    assert_eq!(items_of(&app, &p).len(), 2);
    assert_eq!(run(&app, "subscription_list", json!({ "process_id": p["id"] }))["starts"], json!([]));

    // An event remembered for a start that is drawn away is forgotten.
    run(&app, "message_publish", json!({ "name": "order", "key": "C" }));
    run(
        &app,
        "process_import",
        json!({ "process_id": p["id"], "source": "name: Order and payment\nnodes:\n  - { id: ship, kind: \"bpmn:task\", name: Ship }\n" }),
    );
    assert_eq!(run(&app, "subscription_list", json!({ "process_id": p["id"] }))["starts"], json!([]));
}

#[test]
fn a_parallel_event_gate_that_does_not_create_the_item_waits_for_every_event() {
    let app = App::temporary().unwrap();
    let p = run(
        &app,
        "process_create",
        json!({ "source": r#"
name: Both, later
nodes:
  - { id: start, kind: "bpmn:startEvent" }
  - { id: gate, kind: "bpmn:eventBasedGateway", name: Wait for both, data: { event_gate_type: parallel } }
  - { id: form, kind: "bpmn:intermediateEvent", name: Form, data: { event_type: message, message: form, correlation_key: "${item.name}" } }
  - { id: bell, kind: "bpmn:intermediateEvent", name: Bell, data: { event_type: signal, signal: bell } }
  - { id: check, kind: "bpmn:task", name: Check form }
  - { id: answer, kind: "bpmn:task", name: Answer bell }
edges:
  - { from: start, to: gate }
  - { from: gate, to: form }
  - { from: gate, to: bell }
  - { from: form, to: check }
  - { from: bell, to: answer }
"# }),
    );
    let id = register(&app, &p, "f-1", json!({}));
    assert_eq!(current(&app, &id), ["Wait for both"]);
    assert_eq!(open_listeners(&app, &id), ["message:form", "signal:bell"]);
    run(&app, "signal_publish", json!({ "name": "bell" }));
    assert_eq!(current(&app, &id), ["Answer bell", "Wait for both"], "the bell went its way; the gate waits for the form");
    assert_eq!(open_listeners(&app, &id), ["message:form"]);
    // A second bell is not for this gate any more.
    run(&app, "signal_publish", json!({ "name": "bell" }));
    assert_eq!(current(&app, &id), ["Answer bell", "Wait for both"]);
    run(&app, "message_publish", json!({ "name": "form", "key": "f-1" }));
    assert_eq!(current(&app, &id), ["Answer bell", "Check form"], "the gate is done when its last event has come");
    assert_eq!(items_of(&app, &p).len(), 1);
}

// ------------------------------------- conditions of the state itself, put to a worker

#[test]
fn a_loop_condition_in_a_scripting_language_is_put_to_a_worker_after_each_run() {
    let app = App::temporary().unwrap();
    let p = process(
        &app,
        r#"
name: Polish
nodes:
  - { id: start, kind: "bpmn:startEvent" }
  - id: polish
    kind: "bpmn:task"
    name: Polish
    data: { loop: { condition: "shine < 3 && !execution.hasVariable('enough')", language: javascript } }
  - { id: done, kind: "bpmn:task", name: Done }
edges:
  - { from: start, to: polish }
  - { from: polish, to: done }
"#,
    );
    let id = register(&app, &p, "shoe", json!({ "shine": 0 }));
    assert_eq!(claim(&app), Value::Null, "it runs once before the condition is looked at");
    set(&app, &id, json!({ "shine": 1 }));
    close(&app, &id, "polish");
    let job = claim(&app);
    assert_eq!(job["node"]["id"], "polish");
    assert_eq!(job["spec"]["command"], "node \"$TG_SCRIPT\"");
    assert_eq!(asked(&job), json!({ "loop": "shine < 3 && !execution.hasVariable('enough')" }));
    assert_eq!(job["variables"]["shine"], 1);
    // While the worker is asked, nothing moves, and another look asks nothing twice.
    run(&app, "item_advance", json!({ "item_id": id }));
    assert_eq!(claim(&app), Value::Null);
    assert_eq!(item(&app, &id)["tracking"]["nodes"]["polish"]["status"], "active");
    complete(&app, &job, 0, json!({ "loop": true }));
    let again = item(&app, &id);
    assert_eq!(names(&again["tracking"]["current"]), ["Polish"]);
    assert_eq!(again["variables"].get("loop"), None, "the answer is no variable of the item");
    // The second run: the answer is asked anew, the first one does not count for it.
    close(&app, &id, "polish");
    let second = claim(&app);
    assert_ne!(second["id"], job["id"]);
    complete(&app, &second, 0, json!({ "loop": false }));
    assert_eq!(current(&app, &id), ["Done"]);

    // An answer that could not be given: the job failed, is retried, and then says no.
    let other = register(&app, &p, "boot", json!({ "shine": 0 }));
    close(&app, &other, "polish");
    complete(&app, &claim(&app), 1, json!({}));
    let stuck = item(&app, &other);
    let failed = stuck["tracking"]["jobs"]["polish"].clone();
    assert_eq!(failed["status"], "failed");
    // The item says so, where a person acts: retry, or close the state by hand.
    assert_eq!(stuck["tracking"]["actions"][0]["node_id"], "polish");
    assert_eq!(stuck["tracking"]["actions"][0]["performer"], "person");
    let said = stuck["tracking"]["actions"][0]["problem"].as_str().unwrap();
    assert!(
        said.starts_with("The loop condition could not be evaluated by a worker:") && said.ends_with("close the state by hand."),
        "{said}"
    );
    assert_eq!(stuck["tracking"]["problems"], json!([format!("Polish: {said}")]));
    run(&app, "item_advance", json!({ "item_id": other }));
    assert_eq!(claim(&app), Value::Null, "a failed answer is a person's to retry, it is not asked behind their back");
    run(&app, "job_retry", json!({ "job_id": failed["id"] }));
    let retried = claim(&app);
    assert_eq!(retried["id"], failed["id"]);
    complete(&app, &retried, 0, json!({ "loop": false }));
    assert_eq!(current(&app, &other), ["Done"]);

    // Or by hand: closing the state that waits for the answer ends the loop.
    let third = register(&app, &p, "sole", json!({ "shine": 0 }));
    close(&app, &third, "polish");
    let asked_for = claim(&app);
    complete(&app, &asked_for, 1, json!({}));
    let holder = item(&app, &third)["tracking"]["actions"][0]["visit_id"].as_str().unwrap().to_string();
    run(&app, "state_close", json!({ "item_id": third, "visit_id": holder, "actor": "test" }));
    assert_eq!(current(&app, &third), ["Done"]);
    assert_eq!(item(&app, &third)["tracking"]["problems"], json!([]));
    // A cancelled question is not asked again behind the person's back either.
    let fourth = register(&app, &p, "heel", json!({ "shine": 0 }));
    close(&app, &fourth, "polish");
    let question = claim(&app);
    run(&app, "job_cancel", json!({ "job_id": question["id"], "actor": "test" }));
    assert_eq!(claim(&app), Value::Null);
    let waits = item(&app, &fourth);
    assert!(
        waits["tracking"]["actions"][0]["problem"]
            .as_str()
            .unwrap()
            .starts_with("The loop condition was not evaluated: the job was cancelled.")
    );
}

#[test]
fn a_scripted_loop_condition_checked_first_and_one_in_feel() {
    let app = App::temporary().unwrap();
    let p = process(
        &app,
        r#"
name: Maybe
nodes:
  - { id: start, kind: "bpmn:startEvent" }
  - id: work
    kind: "bpmn:task"
    name: Work
    data: { loop: { condition: "todo > 0", language: python, test_before: true, max: 2 } }
  - id: tidy
    kind: "bpmn:task"
    name: Tidy
    data: { loop: { condition: "count(mess) > 0", language: feel } }
  - { id: done, kind: "bpmn:task", name: Done }
edges:
  - { from: start, to: work }
  - { from: work, to: tidy }
  - { from: tidy, to: done }
"#,
    );
    // Asked before the first run; the answer is no: the action does not run at all.
    let skip = register(&app, &p, "skip", json!({ "todo": 0, "mess": [] }));
    assert_eq!(current(&app, &skip), Vec::<String>::new(), "nothing is open for a person yet");
    let first = claim(&app);
    assert_eq!(first["spec"]["command"], "python3 \"$TG_SCRIPT\"");
    assert_eq!(asked(&first), json!({ "loop": "todo > 0" }));
    complete(&app, &first, 0, json!({ "loop": false }));
    assert_eq!(current(&app, &skip), ["Tidy"]);
    // FEEL is the engine's own: no worker is asked for it.
    close(&app, &skip, "tidy");
    assert_eq!(claim(&app), Value::Null);
    assert_eq!(current(&app, &skip), ["Done"]);

    // The answer is yes, and stays yes: the upper bound ends it.
    let twice = register(&app, &p, "twice", json!({ "todo": 5, "mess": [] }));
    complete(&app, &claim(&app), 0, json!({ "loop": true }));
    assert_eq!(current(&app, &twice), ["Work"]);
    close(&app, &twice, "work");
    complete(&app, &claim(&app), 0, json!({ "loop": true }));
    close(&app, &twice, "work");
    complete(&app, &claim(&app), 0, json!({ "loop": true }));
    assert_eq!(current(&app, &twice), ["Tidy"], "two runs is the most it may have");
}

#[test]
fn completion_conditions_in_a_scripting_language() {
    let app = App::temporary().unwrap();
    let p = process(
        &app,
        r#"
name: Quotes
nodes:
  - { id: start, kind: "bpmn:startEvent" }
  - id: ask
    kind: "bpmn:task"
    name: Ask supplier
    data:
      multi_instance:
        collection: suppliers
        element: supplier
        completion_condition: "instances.completed >= 2"
        completion_language: javascript
  - id: one_by_one
    kind: "bpmn:task"
    name: Call back
    data:
      multi_instance:
        collection: suppliers
        element: supplier
        sequential: true
        completion_condition: "reached"
        completion_language: groovy
  - id: any
    kind: "bpmn:subProcess"
    name: Loose ends
    data: { ad_hoc: true, completion_condition: "len(loose) == 0", completion_language: python }
  - { id: file, kind: "bpmn:task", name: File, parent: any }
  - { id: shred, kind: "bpmn:task", name: Shred, parent: any }
  - { id: done, kind: "bpmn:task", name: Done }
edges:
  - { from: start, to: ask }
  - { from: ask, to: one_by_one }
  - { from: one_by_one, to: any }
  - { from: any, to: done }
"#,
    );
    let id = register(&app, &p, "q", json!({ "suppliers": ["a", "b", "c"], "loose": ["x"] }));
    assert_eq!(current(&app, &id), ["Ask supplier", "Ask supplier", "Ask supplier"]);
    assert_eq!(claim(&app), Value::Null, "nothing is asked before a run has ended");
    close(&app, &id, "ask");
    let first = claim(&app);
    assert_eq!(asked(&first), json!({ "completion": "instances.completed >= 2" }));
    assert_eq!(first["variables"]["instances"], json!({ "completed": 1, "total": 3, "active": 2 }));
    complete(&app, &first, 0, json!({ "completion": false }));
    assert_eq!(current(&app, &id).len(), 2);
    close(&app, &id, "ask");
    let second = claim(&app);
    assert_eq!(second["variables"]["instances"]["completed"], 2);
    complete(&app, &second, 0, json!({ "completion": true }));
    // The third run is cancelled, and the next action begins: one supplier after the other.
    assert_eq!(current(&app, &id), ["Call back"]);
    close(&app, &id, "one_by_one");
    let after_one = claim(&app);
    assert_eq!(after_one["spec"]["command"], "groovy \"$TG_SCRIPT\"");
    assert_eq!(current(&app, &id), Vec::<String>::new(), "the next run waits for the answer");
    complete(&app, &after_one, 0, json!({ "completion": false }));
    assert_eq!(current(&app, &id), ["Call back"]);
    close(&app, &id, "one_by_one");
    complete(&app, &claim(&app), 0, json!({ "completion": true }));
    // Reached: the third supplier is not called. The ad-hoc sub-process is open now.
    let open = item(&app, &id);
    assert_eq!(open["variables"]["one_by_one"]["count"], 2);
    assert_eq!(open["tracking"]["nodes"]["any"]["status"], "active");
    run(&app, "step_start", json!({ "item_id": id, "node_id": "any", "step": "file", "actor": "t" }));
    run(&app, "step_start", json!({ "item_id": id, "node_id": "any", "step": "shred", "actor": "t" }));
    set(&app, &id, json!({ "loose": [] }));
    close(&app, &id, "file");
    let ends = claim(&app);
    assert_eq!(asked(&ends), json!({ "completion": "len(loose) == 0" }));
    complete(&app, &ends, 0, json!({ "completion": true }));
    assert_eq!(current(&app, &id), ["Done"], "the step still open was cancelled with the sub-process complete");
}

#[test]
fn conditional_events_in_a_scripting_language_are_asked_when_the_variables_change() {
    let app = App::temporary().unwrap();
    let p = process(
        &app,
        r#"
name: Watchful
nodes:
  - { id: start, kind: "bpmn:startEvent" }
  - id: enough
    kind: "bpmn:intermediateEvent"
    name: Enough stock
    data: { event_type: conditional, condition: "stock >= 10", language: python }
  - { id: sell, kind: "bpmn:task", name: Sell }
  - id: hot
    kind: "bpmn:boundaryEvent"
    name: Too hot
    attached_to: sell
    data: { event_type: conditional, condition: "temperature > 30", language: javascript, interrupting: false }
  - { id: cool, kind: "bpmn:task", name: Cool down }
  - { id: panic, kind: "bpmn:subProcess", name: Recall, data: { triggered_by_event: true } }
  - id: recalled
    kind: "bpmn:startEvent"
    parent: panic
    data: { event_type: conditional, condition: "recalled == true", language: javascript }
  - { id: pull, kind: "bpmn:task", name: Pull from shelves, parent: panic }
edges:
  - { from: start, to: enough }
  - { from: enough, to: sell }
  - { from: hot, to: cool }
  - { from: recalled, to: pull }
"#,
    );
    let id = register(&app, &p, "w", json!({ "stock": 2 }));
    assert_eq!(current(&app, &id), ["Enough stock"]);
    // Two things watch from the start: the event itself, and the event sub-process of the item.
    let mut first = [claim(&app), claim(&app)];
    assert_eq!(claim(&app), Value::Null);
    first.sort_by_key(|j| j["node"]["id"].as_str().unwrap().to_string());
    assert_eq!(asked(&first[0]), json!({ "event:": "stock >= 10" }));
    assert_eq!(first[0]["spec"]["command"], "python3 \"$TG_SCRIPT\"");
    assert_eq!(asked(&first[1]), json!({ "event:": "recalled == true" }));
    assert_eq!(first[1]["visit_id"], "", "the event sub-process of the top level belongs to the item, not to a state");
    complete(&app, &first[0], 0, json!({ "event:": false }));
    complete(&app, &first[1], 0, json!({ "event:": false }));
    assert_eq!(current(&app, &id), ["Enough stock"]);
    // Nothing changed: nothing is asked again.
    run(&app, "item_advance", json!({ "item_id": id }));
    assert_eq!(claim(&app), Value::Null);
    // A variable changes: both are asked about the new values.
    set(&app, &id, json!({ "stock": 12 }));
    let mut second = [claim(&app), claim(&app)];
    second.sort_by_key(|j| j["node"]["id"].as_str().unwrap().to_string());
    assert_eq!(second[0]["variables"]["stock"], 12);
    complete(&app, &second[1], 0, json!({ "event:": false }));
    complete(&app, &second[0], 0, json!({ "event:": true }));
    assert_eq!(current(&app, &id), ["Sell"]);
    // On "Sell" the boundary event watches; the event sub-process still does.
    let boundary = claim(&app);
    assert_eq!(boundary["node"]["id"], "hot");
    assert_eq!(asked(&boundary), json!({ "event:": "temperature > 30" }));
    complete(&app, &boundary, 1, json!({}));
    assert_eq!(current(&app, &id), ["Sell"], "a condition that cannot be evaluated does not hold");
    set(&app, &id, json!({ "temperature": 35 }));
    let mut third = [claim(&app), claim(&app)];
    third.sort_by_key(|j| j["node"]["id"].as_str().unwrap().to_string());
    assert_eq!(third[0]["node"]["id"], "hot");
    complete(&app, &third[0], 0, json!({ "event:": true }));
    complete(&app, &third[1], 0, json!({ "event:": false }));
    assert_eq!(current(&app, &id), ["Cool down", "Sell"], "it does not interrupt");
    // It stays true: it does not fire again until it has been false in between.
    set(&app, &id, json!({ "temperature": 36 }));
    let mut fourth = [claim(&app), claim(&app)];
    fourth.sort_by_key(|j| j["node"]["id"].as_str().unwrap().to_string());
    complete(&app, &fourth[0], 0, json!({ "event:": true }));
    complete(&app, &fourth[1], 0, json!({ "event:": true }));
    assert_eq!(current(&app, &id), ["Pull from shelves"], "the recall interrupts everything else");
}

// ------------------------------------------------------------------------ cron

#[test]
fn cron_knows_the_nearest_working_day_and_the_nth_weekday() {
    let app = App::temporary().unwrap();
    let p = process(
        &app,
        r#"
name: Month end
nodes:
  - { id: close, kind: "bpmn:startEvent", name: Last working day, data: { event_type: timer, cycle: "0 0 18 LW * ?" } }
  - { id: books, kind: "bpmn:task", name: Close the books }
  - { id: review, kind: "bpmn:boundaryEvent", name: Third Friday, attached_to: books, data: { event_type: timer, cycle: "0 0 9 ? * FRI#3", interrupting: false } }
  - { id: meet, kind: "bpmn:task", name: Review }
edges:
  - { from: close, to: books }
  - { from: review, to: meet }
"#,
    );
    let due: String = app
        .db
        .lock()
        .unwrap()
        .query_row("SELECT due_at FROM schedules WHERE process_id = ?1", [p["id"].as_str().unwrap()], |r| r.get(0))
        .unwrap();
    let day = chrono::NaiveDate::parse_from_str(&due[..10], "%Y-%m-%d").unwrap();
    use chrono::Datelike;
    assert!(day.weekday().number_from_monday() <= 5, "{due} is a working day");
    let later = (1..=3).filter_map(|n| day.checked_add_days(chrono::Days::new(n))).filter(|d| d.month() == day.month());
    assert!(later.into_iter().all(|d| d.weekday().number_from_monday() > 5), "and no working day of the month follows {due}");
    let id = register(&app, &p, "m", json!({}));
    let job: String = app
        .db
        .lock()
        .unwrap()
        .query_row("SELECT due_at FROM jobs WHERE item_id = ?1 AND node_id = 'review' AND status = 'queued'", [&id], |r| r.get(0))
        .unwrap();
    let friday = chrono::NaiveDate::parse_from_str(&job[..10], "%Y-%m-%d").unwrap();
    assert_eq!(friday.weekday(), chrono::Weekday::Fri);
    assert!((15..=21).contains(&friday.day()), "{job} is the third Friday");
    let bad = run(
        &app,
        "process_create",
        json!({ "source": "name: Bad\nnodes:\n  - { id: s, kind: \"bpmn:startEvent\", data: { event_type: timer, cycle: \"0 0 9 ? * FRI#7\" } }\n" }),
    );
    assert!(bad["warnings"].to_string().contains("no usable"), "there is no seventh Friday: {}", bad["warnings"]);
}

// ---------------------------------------------------- variables of a sub-process

#[test]
fn a_sub_process_can_keep_its_variables_to_itself() {
    let app = App::temporary().unwrap();
    let p = process(
        &app,
        r#"
name: Drafting
nodes:
  - { id: start, kind: "bpmn:startEvent" }
  - id: draft
    kind: "bpmn:subProcess"
    name: Draft
    data: { own_variables: true, output: { text: "=upper case(scratch)" } }
  - { id: write, kind: "bpmn:task", name: Write, parent: draft, data: { task_type: script, set: { scratch: "title + '!'", tries: "1" } } }
  - { id: look, kind: "bpmn:task", name: Look, parent: draft }
  - id: shared
    kind: "bpmn:subProcess"
    name: Review
  - { id: note, kind: "bpmn:dataObject", name: Reviewer's note, parent: shared, data: { variable: note } }
  - { id: read, kind: "bpmn:task", name: Read, parent: shared, data: { task_type: script, set: { note: "'fine'", verdict: "note" } } }
  - { id: sign, kind: "bpmn:task", name: Sign, parent: shared }
  - { id: done, kind: "bpmn:task", name: Done }
edges:
  - { from: start, to: draft }
  - { from: write, to: look }
  - { from: draft, to: shared }
  - { from: read, to: sign }
  - { from: shared, to: done }
"#,
    );
    let id = register(&app, &p, "d", json!({ "title": "hello", "note": "from before" }));
    let inside = item(&app, &id);
    assert_eq!(names(&inside["tracking"]["current"]), ["Look"]);
    assert_eq!(inside["variables"], json!({ "title": "hello", "note": "from before" }), "what was set inside stays inside");
    // Set from outside while it runs, a variable the sub-process does not hold is the item's.
    close(&app, &id, "look");
    let after = item(&app, &id);
    assert_eq!(names(&after["tracking"]["current"]), ["Sign"]);
    assert_eq!(after["variables"]["text"], "HELLO!", "the output hands on what should remain");
    assert_eq!(after["variables"].get("scratch"), None);
    assert_eq!(after["variables"].get("tries"), None);
    // The second sub-process shares the item's variables, except the one its data object declares.
    assert_eq!(after["variables"]["verdict"], "fine", "inside, the declared variable was set and read");
    assert_eq!(after["variables"]["note"], "from before", "the item's own variable of that name was not touched");
    close(&app, &id, "sign");
    let end = item(&app, &id);
    assert_eq!(names(&end["tracking"]["current"]), ["Done"]);
    assert_eq!(end["variables"]["note"], "from before");
}

// ------------------------------------------------------------ messages that are kept

#[test]
fn the_server_can_keep_messages_that_name_no_time_themselves() {
    let mut app = App::temporary().unwrap();
    let source = r#"
name: Late listener
nodes:
  - { id: start, kind: "bpmn:startEvent" }
  - { id: prepare, kind: "bpmn:task", name: Prepare }
  - { id: wait, kind: "bpmn:intermediateEvent", name: Go, data: { event_type: message, message: go } }
  - { id: tell, kind: "bpmn:intermediateEvent", name: Tell, auto_complete: true, data: { event_type: message, message: told, throws: true } }
  - { id: done, kind: "bpmn:task", name: Done }
edges:
  - { from: start, to: prepare }
  - { from: prepare, to: wait }
  - { from: wait, to: tell }
  - { from: tell, to: done }
"#;
    let p = process(&app, source);
    // As before: nobody waits, nothing is kept.
    let lost = run(&app, "message_publish", json!({ "name": "go" }));
    assert_eq!((lost["delivered"].clone(), lost["kept"].clone()), (json!(false), json!(false)));
    let early = register(&app, &p, "early", json!({}));
    close(&app, &early, "prepare");
    assert_eq!(current(&app, &early), ["Go"]);

    app.message_ttl = 600.0;
    let kept = run(&app, "message_publish", json!({ "name": "go", "item_id": null, "key": null, "variables": { "by": "post" } }));
    assert_eq!(kept["delivered"], true, "the one that waits takes it");
    let kept = run(&app, "message_publish", json!({ "name": "go", "variables": { "by": "pigeon" } }));
    assert_eq!((kept["delivered"].clone(), kept["kept"].clone()), (json!(false), json!(true)));
    let late = register(&app, &p, "late", json!({}));
    close(&app, &late, "prepare");
    let passed = item(&app, &late);
    assert_eq!(names(&passed["tracking"]["current"]), ["Done"], "the message was waiting for it");
    assert_eq!(passed["variables"]["by"], "pigeon");
    // What a process throws is kept the same way; `ttl: 0` on the sender still says not to.
    let told: i64 =
        app.db.lock().unwrap().query_row("SELECT COUNT(*) FROM messages WHERE name = 'told'", [], |r| r.get(0)).unwrap();
    assert_eq!(told, 2, "one from each item that passed 'Tell'");
    let none = run(&app, "message_publish", json!({ "name": "go", "ttl": "0s" }));
    assert_eq!(none["kept"], false);
}

// ----------------------------------------- conditional starts looked at by the engine

#[test]
fn a_conditional_start_can_be_looked_at_by_the_engine_itself() {
    let app = App::temporary().unwrap();
    let p = process(
        &app,
        r#"
name: After the turn of the year
nodes:
  - id: begin
    kind: "bpmn:startEvent"
    name: It is past 2020
    data: { event_type: conditional, condition: "=now() > date and time(\"2020-01-01T00:00:00Z\")", check_every: 1h }
  - { id: work, kind: "bpmn:task", name: Work }
edges:
  - { from: begin, to: work }
"#,
    );
    assert_eq!(app.tick().unwrap(), 1, "the condition holds when first looked at");
    assert_eq!(items_of(&app, &p).len(), 1);
    assert_eq!(current(&app, items_of(&app, &p)[0]["id"].as_str().unwrap()), ["Work"]);
    // It is looked at again when its time has come, and does not start another while it stays true.
    let look = |app: &App| {
        app.db.lock().unwrap().execute("UPDATE start_conditions SET due_at = '2000-01-01T00:00:00.000Z'", []).unwrap();
        app.tick().unwrap()
    };
    assert_eq!(look(&app), 0);
    assert_eq!(items_of(&app, &p).len(), 1);
    // Offered variables still start it, as before.
    run(&app, "condition_publish", json!({ "variables": {} }));
    assert_eq!(items_of(&app, &p).len(), 2);

    // A condition that is false does not start anything; when the diagram changes it, it is looked at anew.
    let q = process(
        &app,
        r#"
name: Not yet
nodes:
  - id: begin
    kind: "bpmn:startEvent"
    data: { event_type: conditional, condition: "=today() > date(\"2999-01-01\")", check_every: 10s }
  - { id: work, kind: "bpmn:task", name: Work }
edges:
  - { from: begin, to: work }
"#,
    );
    assert_eq!(app.tick().unwrap(), 0);
    assert_eq!(look(&app), 0);
    assert_eq!(items_of(&app, &q).len(), 0);
    let changed = "name: Not yet\nnodes:\n  - id: begin\n    kind: \"bpmn:startEvent\"\n    data: { event_type: conditional, condition: \"=today() > date(\\\"2020-01-01\\\")\", check_every: 10s }\n  - { id: work, kind: \"bpmn:task\", name: Work }\nedges:\n  - { from: begin, to: work }\n";
    run(&app, "process_import", json!({ "process_id": q["id"], "source": changed }));
    assert_eq!(app.tick().unwrap(), 1);
    assert_eq!(items_of(&app, &q).len(), 1);
    // Without `check_every` nothing is looked at by the clock.
    let r = process(
        &app,
        "name: Offered only\nnodes:\n  - { id: begin, kind: \"bpmn:startEvent\", data: { event_type: conditional, condition: \"=now() > date and time(\\\"2020-01-01T00:00:00Z\\\")\" } }\n  - { id: work, kind: \"bpmn:task\", name: Work }\nedges:\n  - { from: begin, to: work }\n",
    );
    assert_eq!(app.tick().unwrap(), 0);
    assert_eq!(items_of(&app, &r).len(), 0);
}

// ----------------------------------------- what a thrown signal or message carries

#[test]
fn a_thrown_signal_or_message_carries_what_its_payload_names() {
    let app = App::temporary().unwrap();
    let listener = process(
        &app,
        r#"
name: Listener
nodes:
  - { id: heard, kind: "bpmn:startEvent", data: { event_type: signal, signal: shout } }
  - { id: note, kind: "bpmn:task", name: Note }
edges:
  - { from: heard, to: note }
"#,
    );
    let p = process(
        &app,
        r#"
name: Speaker
nodes:
  - { id: start, kind: "bpmn:startEvent" }
  - id: some
    kind: "bpmn:intermediateEvent"
    name: Shout some
    auto_complete: true
    data: { event_type: signal, signal: shout, throws: true, payload: { loud: "volume > 5", "who": "=upper case(name)" } }
  - id: all
    kind: "bpmn:intermediateEvent"
    name: Shout all
    auto_complete: true
    data: { event_type: signal, signal: shout, throws: true, payload: all }
  - id: mail
    kind: "bpmn:intermediateEvent"
    name: Write
    auto_complete: true
    data: { event_type: message, message: letter, throws: true, ttl: 1h, payload: { about: "name" } }
  - { id: wait, kind: "bpmn:intermediateEvent", name: Read, data: { event_type: message, message: letter } }
  - id: broken
    kind: "bpmn:intermediateEvent"
    name: Shout nonsense
    auto_complete: true
    data: { event_type: signal, signal: shout, throws: true, payload: { x: "nothing_there + 1" } }
  - { id: done, kind: "bpmn:task", name: Done }
edges:
  - { from: start, to: some }
  - { from: some, to: all }
  - { from: all, to: mail }
  - { from: mail, to: wait }
  - { from: wait, to: broken }
  - { from: broken, to: done }
"#,
    );
    let id = register(&app, &p, "s", json!({ "name": "ada", "volume": 7 }));
    let heard: Vec<Value> =
        items_of(&app, &listener).iter().map(|i| item(&app, i["id"].as_str().unwrap())["variables"].clone()).collect();
    assert_eq!(heard.len(), 2);
    assert!(heard.contains(&json!({ "loud": true, "who": "ADA" })), "{heard:?}");
    assert!(heard.contains(&json!({ "name": "ada", "volume": 7 })), "{heard:?}");
    // The message it sent to itself came with its payload; the last signal cannot be worked out.
    let now = item(&app, &id);
    assert_eq!(now["variables"]["about"], "ada");
    assert_eq!(names(&now["tracking"]["current"]), ["Shout nonsense"]);
    assert!(now["tracking"]["problems"].to_string().contains("carries as 'x = nothing_there + 1' could not be worked out"));
    assert_eq!(items_of(&app, &listener).len(), 2, "nothing was shouted the third time");
    set(&app, &id, json!({ "nothing_there": 1 }));
    run(&app, "item_advance", json!({ "item_id": id }));
    assert_eq!(current(&app, &id), ["Done"]);
    assert_eq!(items_of(&app, &listener).len(), 3);
}

// ------------------------------------------------ what a call activity takes back

#[test]
fn a_call_activity_can_hand_over_everything_and_more_or_nothing_and_take_everything_back() {
    let app = App::temporary().unwrap();
    process(
        &app,
        "name: Child\nnodes:\n  - { id: c, kind: \"bpmn:task\", name: C, data: { task_type: script, set: { answer: \"=if question = null then 0 else question + 1\", seen: \"=x\" } } }\n",
    );
    let p = process(
        &app,
        r#"
name: Parent
nodes:
  - { id: start, kind: "bpmn:startEvent" }
  - { id: more, kind: "bpmn:callActivity", name: More, data: { called_process: Child, input_all: true, input: { question: "x * 2" }, output_all: true } }
  - { id: none, kind: "bpmn:callActivity", name: None, data: { called_process: Child, input_all: false } }
  - { id: done, kind: "bpmn:task", name: Done }
edges:
  - { from: start, to: more }
  - { from: more, to: none }
  - { from: none, to: done }
"#,
    );
    let id = register(&app, &p, "p", json!({ "x": 4 }));
    let end = item(&app, &id);
    assert_eq!(names(&end["tracking"]["current"]), ["Done"]);
    // More: the child saw x and the question, and what it set came back under its own names.
    assert_eq!((&end["variables"]["answer"], &end["variables"]["seen"]), (&json!(9), &json!(4)));
    assert_eq!(end["variables"]["more"]["variables"], json!({ "answer": 9, "seen": 4 }));
    assert_eq!(end["variables"].get("question"), None, "the input was the child's, not the caller's");
    // None: the child saw nothing, and nothing but its result under the call activity's id came back.
    assert_eq!(end["variables"]["none"]["variables"], json!({ "answer": 0 }), "x was not there to be seen");
}

// ------------------------------ answers that do not come, and what a person can do then

#[test]
fn a_failed_event_condition_on_a_looping_action_does_not_hold_up_its_loop() {
    let app = App::temporary().unwrap();
    let p = process(
        &app,
        r#"
name: Watched loop
nodes:
  - { id: start, kind: "bpmn:startEvent" }
  - { id: polish, kind: "bpmn:task", name: Polish, data: { loop: { condition: "shine < 2", language: javascript } } }
  - id: hot
    kind: "bpmn:boundaryEvent"
    name: Too hot
    attached_to: polish
    data: { event_type: conditional, condition: "temperature > 30", language: javascript, interrupting: false }
  - { id: cool, kind: "bpmn:task", name: Cool down }
  - { id: done, kind: "bpmn:task", name: Done }
edges:
  - { from: start, to: polish }
  - { from: polish, to: done }
  - { from: hot, to: cool }
"#,
    );
    let id = register(&app, &p, "w", json!({ "shine": 0 }));
    // The boundary event's condition cannot be evaluated (temperature is not set): its job fails.
    let watch = claim(&app);
    assert_eq!(watch["node"]["id"], "hot");
    complete(&app, &watch, 1, json!({}));
    let waiting = item(&app, &id);
    assert!(waiting["tracking"]["problems"].to_string().contains("Too hot: The condition could not be evaluated by a worker"));
    // The loop goes on all the same: its own condition is asked and answered.
    close(&app, &id, "polish");
    let mut asked_now: Vec<Value> = std::iter::from_fn(|| Some(claim(&app)).filter(|j| !j.is_null())).collect();
    let about_loop =
        asked_now.iter().position(|j| asked(j) == json!({ "loop": "shine < 2" })).expect("the loop condition is asked");
    complete(&app, &asked_now.remove(about_loop), 0, json!({ "loop": false }));
    for other in asked_now {
        complete(&app, &other, 1, json!({}));
    }
    assert_eq!(current(&app, &id), ["Done"]);
}

#[test]
fn a_completion_condition_nobody_answers_is_a_persons_to_retry_or_to_close() {
    let app = App::temporary().unwrap();
    let p = process(
        &app,
        r#"
name: Unanswered
nodes:
  - { id: start, kind: "bpmn:startEvent" }
  - id: ask
    kind: "bpmn:task"
    name: Ask supplier
    data: { multi_instance: { collection: suppliers, element: supplier, completion_condition: "instances.completed >= 2", completion_language: javascript } }
  - { id: any, kind: "bpmn:subProcess", name: Loose ends, data: { ad_hoc: true, completion_condition: "len(loose) == 0", completion_language: python } }
  - { id: file, kind: "bpmn:task", name: File, parent: any }
  - { id: done, kind: "bpmn:task", name: Done }
edges:
  - { from: start, to: ask }
  - { from: ask, to: any }
  - { from: any, to: done }
"#,
    );
    let holder = |id: &str, node: &str| -> Value {
        item(&app, id)["tracking"]["actions"]
            .as_array()
            .unwrap()
            .iter()
            .find(|a| a["node_id"] == node && a["instance"].is_null())
            .cloned()
            .unwrap_or(Value::Null)
    };
    // Runs are still open when the answer fails: the action says so, and closing it by hand ends it.
    let open = register(&app, &p, "open", json!({ "suppliers": ["a", "b", "c"], "loose": [] }));
    close(&app, &open, "ask");
    complete(&app, &claim(&app), 1, json!({}));
    let card = holder(&open, "ask");
    assert!(
        card["problem"].as_str().unwrap().starts_with("The completion condition could not be evaluated by a worker:"),
        "{card}"
    );
    assert_eq!(current(&app, &open).len(), 2, "the other runs are still there");
    run(&app, "state_close", json!({ "item_id": open, "visit_id": card["visit_id"], "actor": "test" }));
    let after = item(&app, &open);
    assert_eq!(after["tracking"]["nodes"]["ask"]["status"], "visited", "{}", after["tracking"]["nodes"]["ask"]);
    assert_eq!(
        names(&after["tracking"]["current"]),
        Vec::<String>::new(),
        "the ad-hoc sub-process is open, with no step started"
    );
    assert_eq!(after["tracking"]["nodes"]["any"]["status"], "active");

    // Every run has ended when the answer fails: the same.
    let closed = register(&app, &p, "closed", json!({ "suppliers": ["a", "b"], "loose": [] }));
    close(&app, &closed, "ask");
    let question = claim(&app);
    close(&app, &closed, "ask");
    complete(&app, &question, 1, json!({}));
    assert_eq!(current(&app, &closed), Vec::<String>::new(), "no run is open, and the action waits for its answer");
    let card = holder(&closed, "ask");
    assert!(card["problem"].as_str().unwrap().contains("close the state by hand"), "{card}");
    // Retrying is the other way: the answer comes, and the action completes by itself.
    run(&app, "job_retry", json!({ "job_id": card["job"]["id"] }));
    complete(&app, &claim(&app), 0, json!({ "completion": false }));
    assert_eq!(item(&app, &closed)["tracking"]["nodes"]["any"]["status"], "active");

    // The ad-hoc sub-process: its completion condition fails after a step; a person closes it.
    run(&app, "step_start", json!({ "item_id": closed, "node_id": "any", "step": "file", "actor": "t" }));
    close(&app, &closed, "file");
    complete(&app, &claim(&app), 1, json!({}));
    let card = holder(&closed, "any");
    assert!(
        card["problem"].as_str().unwrap().starts_with("The completion condition could not be evaluated by a worker:"),
        "{card}"
    );
    run(&app, "state_close", json!({ "item_id": closed, "visit_id": card["visit_id"], "actor": "test" }));
    assert_eq!(current(&app, &closed), ["Done"]);
}
