//! BPMN execution semantics, element by element, on a throwaway store.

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

fn claim(app: &App) -> Value {
    run(app, "job_claim", json!({ "worker": "w" }))["job"].clone()
}

fn complete(app: &App, job: &Value, exit_code: i64, output: Value) -> Value {
    run(app, "job_complete", json!({ "job_id": job["id"], "token": job["token"], "exit_code": exit_code, "output": output }))
}

/// Makes every waiting timer of an item due, then lets the engine's clock run.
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

const SUB_PROCESS: &str = r#"
name: Build and ship
nodes:
  - { id: start, kind: "bpmn:startEvent" }
  - { id: build, kind: "bpmn:subProcess", name: Build }
  - { id: s, kind: "bpmn:startEvent", parent: build }
  - { id: split, kind: "bpmn:parallelGateway", parent: build }
  - { id: compile, kind: "bpmn:task", name: Compile, parent: build }
  - { id: docs, kind: "bpmn:task", name: Docs, parent: build }
  - { id: abort, kind: "bpmn:endEvent", name: Abort, parent: build, data: { event_type: terminate } }
  - { id: ok, kind: "bpmn:endEvent", parent: build }
  - { id: ship, kind: "bpmn:task", name: Ship }
  - { id: end, kind: "bpmn:endEvent" }
edges:
  - { from: start, to: build }
  - { from: s, to: split }
  - { from: split, to: compile }
  - { from: split, to: docs }
  - { from: compile, to: ok }
  - { from: docs, to: abort }
  - { from: build, to: ship }
  - { from: ship, to: end }
"#;

#[test]
fn a_sub_process_runs_its_inner_steps_and_a_terminate_end_stops_the_rest() {
    let app = App::temporary().unwrap();
    let p = process(&app, SUB_PROCESS);
    assert_eq!(p["resolved"]["build"]["performer"], "steps");
    let id = register(&app, &p, "x", json!({}));
    let now = item(&app, &id);
    // The item is in the two inner steps; the sub-process only holds them.
    assert_eq!(names(&now["tracking"]["current"]), ["Compile", "Docs"]);
    assert_eq!(names(&now["tracking"]["inside"]), ["Build"]);
    assert_eq!(now["tracking"]["nodes"]["build"]["holds_inner"], true);
    assert!(fails(&app, "state_close", json!({ "item_id": id })).contains("several active states"));
    // One branch done: the sub-process is not, the other branch is still open.
    close(&app, &id, "compile");
    assert_eq!(current(&app, &id), ["Docs"]);
    assert_eq!(names(&item(&app, &id)["tracking"]["inside"]), ["Build"]);
    // The last inner state closes: the sub-process completes and the item moves on outside.
    close(&app, &id, "docs");
    assert_eq!(current(&app, &id), ["Ship"]);
    assert!(item(&app, &id)["tracking"]["inside"].as_array().unwrap().is_empty());

    // The other order: the terminate end event stops what is still open inside.
    let id = register(&app, &p, "y", json!({}));
    let now = close(&app, &id, "docs");
    assert_eq!(names(&now["tracking"]["current"]), ["Ship"]);
    assert_eq!(now["tracking"]["nodes"]["compile"]["interrupted"], 1);
    let history = run(&app, "item_history", json!({ "item_id": id }));
    let texts: Vec<&str> = history["events"].as_array().unwrap().iter().map(|e| e["text"].as_str().unwrap()).collect();
    assert!(texts.iter().any(|t| t.contains("'Compile' was terminated: Ended by 'Abort'")), "{texts:?}");
    assert_eq!(close(&app, &id, "ship")["status"], "completed");

    // Closing the sub-process by hand stops everything inside it.
    let id = register(&app, &p, "z", json!({}));
    let now = close(&app, &id, "build");
    assert_eq!(names(&now["tracking"]["current"]), ["Ship"]);
    assert_eq!(now["tracking"]["nodes"]["docs"]["interrupted"], 1);

    // Structure is kept consistent: what is inside goes with the sub-process, and loose ends are refused.
    let removed = run(&app, "node_remove", json!({ "process_id": p["id"], "node_id": "build" }));
    assert_eq!(removed["also_removed"].as_array().unwrap().len(), 6);
    assert!(
        fails(&app, "node_add", json!({ "process_id": p["id"], "kind": "bpmn:task", "parent": "nowhere" }))
            .contains("does not exist")
    );
    assert!(fails(&app, "node_add", json!({ "process_id": p["id"], "kind": "bpmn:boundaryEvent" })).contains("attached_to"));
    assert!(
        fails(&app, "node_add", json!({ "process_id": p["id"], "kind": "bpmn:task", "parent": "ship" }))
            .contains("not a sub-process")
    );
}

const BOUNDARY: &str = r#"
name: Boundary
nodes:
  - { id: work, kind: "bpmn:task", name: Work, run: { command: "sleep 100" } }
  - { id: late, kind: "bpmn:boundaryEvent", name: Too late, attached_to: work, data: { event_type: timer, duration: 1h, interrupting: INTERRUPTING } }
  - { id: broken, kind: "bpmn:boundaryEvent", name: Broken, attached_to: work, data: { event_type: error } }
  - { id: disk, kind: "bpmn:boundaryEvent", name: Disk full, attached_to: work, data: { event_type: error, error: DISK } }
  - { id: escalate, kind: "bpmn:task", name: Escalate }
  - { id: repair, kind: "bpmn:task", name: Repair }
  - { id: clean, kind: "bpmn:task", name: Clean up }
  - { id: review, kind: "bpmn:task", name: Review }
edges:
  - { from: work, to: review }
  - { from: late, to: escalate }
  - { from: broken, to: repair }
  - { from: disk, to: clean }
"#;

#[test]
fn an_interrupting_boundary_timer_takes_the_item_away_from_a_running_command() {
    let app = App::temporary().unwrap();
    let p = process(&app, &BOUNDARY.replace("INTERRUPTING", "true"));
    let id = register(&app, &p, "x", json!({}));
    let job = claim(&app);
    let action = &item(&app, &id)["tracking"]["actions"][0];
    assert_eq!(action["boundaries"].as_array().unwrap().len(), 3);
    assert!(action["boundaries"][0]["due_at"].is_string());
    assert_eq!(action["job"]["status"], "running", "the action shows its command, not its boundary timer");

    assert_eq!(ring(&app, &id, "late"), 1);
    let now = item(&app, &id);
    assert_eq!(names(&now["tracking"]["current"]), ["Escalate"]);
    assert_eq!(now["tracking"]["nodes"]["work"]["interrupted"], 1);
    // The worker is told to stop, and what it reports afterwards is refused.
    assert_eq!(run(&app, "job_heartbeat", json!({ "job_id": job["id"], "token": job["token"] }))["continue"], false);
    assert!(
        fails(&app, "job_complete", json!({ "job_id": job["id"], "token": job["token"], "exit_code": 0 }))
            .contains("no longer assigned")
    );
    assert_eq!(run(&app, "job_get", json!({ "job_id": job["id"] }))["status"], "cancelled");
    assert_eq!(close(&app, &id, "escalate")["status"], "completed");
}

#[test]
fn a_boundary_event_that_does_not_interrupt_adds_a_path() {
    let app = App::temporary().unwrap();
    let p = process(&app, &BOUNDARY.replace("INTERRUPTING", "false"));
    let id = register(&app, &p, "x", json!({}));
    let job = claim(&app);
    assert_eq!(ring(&app, &id, "late"), 1);
    assert_eq!(current(&app, &id), ["Escalate", "Work"], "both paths are open");
    assert_eq!(run(&app, "job_heartbeat", json!({ "job_id": job["id"], "token": job["token"] }))["continue"], true);
    complete(&app, &job, 0, json!({}));
    assert_eq!(current(&app, &id), ["Escalate", "Review"]);
    assert_eq!(close(&app, &id, "review")["status"], "in_progress", "the item ends when both paths have");
    assert_eq!(close(&app, &id, "escalate")["status"], "completed");
}

#[test]
fn error_boundary_events_catch_failed_commands() {
    let app = App::temporary().unwrap();
    let p = process(&app, &BOUNDARY.replace("INTERRUPTING", "true"));
    // A plain failure goes to the boundary event that catches any error.
    let id = register(&app, &p, "x", json!({}));
    let failed = complete(&app, &claim(&app), 3, json!({}));
    assert_eq!(failed["job"]["status"], "failed");
    let now = item(&app, &id);
    assert_eq!(names(&now["tracking"]["current"]), ["Repair"]);
    assert_eq!(now["variables"]["work"]["ok"], false);
    assert!(now["tracking"]["problems"].as_array().unwrap().is_empty(), "caught: nobody has to step in");
    assert_eq!(now["tracking"]["jobs"]["late"]["status"], "cancelled", "the boundary timer stopped with its action");

    // An error the command names goes to the boundary event for that code.
    let id = register(&app, &p, "y", json!({}));
    complete(&app, &claim(&app), 1, json!({ "error_code": "DISK" }));
    assert_eq!(current(&app, &id), ["Clean up"]);
    assert_eq!(item(&app, &id)["variables"]["work"]["error"], "DISK");

    // A person can take a boundary path by hand, by naming the boundary event as the outcome.
    let id = register(&app, &p, "z", json!({}));
    let now = run(&app, "state_close", json!({ "item_id": id, "outcome": "Too late", "actor": "pl" }));
    assert_eq!(names(&now["tracking"]["current"]), ["Escalate"]);
    assert!(claim(&app).is_null(), "the queued command went with the action");
}

#[test]
fn an_event_based_gate_takes_the_first_event_and_drops_the_others() {
    let app = App::temporary().unwrap();
    let p = process(
        &app,
        r#"
name: Wait for payment
nodes:
  - { id: wait, kind: "bpmn:eventBasedGateway", name: Paid in time? }
  - { id: paid, kind: "bpmn:intermediateEvent", name: Payment, data: { event_type: message, message: payment, correlation_key: "${order}" } }
  - { id: timeout, kind: "bpmn:intermediateEvent", name: Two weeks, data: { event_type: timer, duration: 14d } }
  - { id: ship, kind: "bpmn:task", name: Ship }
  - { id: remind, kind: "bpmn:task", name: Remind }
edges:
  - { from: wait, to: paid }
  - { from: wait, to: timeout }
  - { from: paid, to: ship }
  - { from: timeout, to: remind }
"#,
    );
    assert_eq!(p["resolved"]["wait"]["performer"], "event");
    let a = register(&app, &p, "order A", json!({ "order": "A" }));
    let b = register(&app, &p, "order B", json!({ "order": "B" }));
    let waiting = &item(&app, &a)["tracking"]["actions"][0];
    assert_eq!((waiting["node_name"].as_str(), waiting["listens"][0]["key"].as_str()), (Some("Paid in time?"), Some("A")));

    // The key picks the item. Without a key the message has no receiver here, and says so.
    assert_eq!(run(&app, "message_publish", json!({ "name": "payment" }))["delivered"], false);
    let sent = run(&app, "message_publish", json!({ "name": "payment", "key": "B", "variables": { "amount": 10 } }));
    assert_eq!(sent["received_by"]["item_name"], "order B");
    let now = item(&app, &b);
    assert_eq!(names(&now["tracking"]["current"]), ["Ship"]);
    assert_eq!(now["variables"]["amount"], 10);
    assert_eq!(now["tracking"]["edges"]["e_wait_paid"], 1);
    // The losing timer is gone: it never fires later.
    assert_eq!(ring(&app, &b, "timeout"), 0);
    assert_eq!(current(&app, &b), ["Ship"]);
    assert_eq!(run(&app, "message_publish", json!({ "name": "payment", "key": "B" }))["delivered"], false, "it listens once");

    // For the other item the timer wins, and the message subscription goes.
    assert_eq!(ring(&app, &a, "timeout"), 1);
    assert_eq!(current(&app, &a), ["Remind"]);
    assert!(run(&app, "subscription_list", json!({ "item_id": a }))["subscriptions"].as_array().unwrap().is_empty());
}

#[test]
fn messages_go_to_one_receiver_and_can_start_a_process() {
    let app = App::temporary().unwrap();
    let p = process(
        &app,
        r#"
name: Orders
nodes:
  - { id: placed, kind: "bpmn:startEvent", name: Order placed, data: { event_type: message, message: order } }
  - { id: confirm, kind: "bpmn:task", name: Await confirmation, data: { task_type: receive, message: confirmed, correlation_key: "${order_id}" } }
  - { id: pack, kind: "bpmn:task", name: Pack }
  - { id: cancel, kind: "bpmn:boundaryEvent", name: Cancelled, attached_to: pack, data: { event_type: message, message: cancelled, correlation_key: "${order_id}" } }
  - { id: note, kind: "bpmn:boundaryEvent", name: Remark, attached_to: pack, data: { event_type: message, message: remark, interrupting: false } }
  - { id: refund, kind: "bpmn:task", name: Refund }
  - { id: read, kind: "bpmn:task", name: Read remark }
  - { id: tell, kind: "bpmn:endEvent", name: Shipped, data: { event_type: message, message: shipped, correlation_key: "${order_id}" } }
  - { id: stop, kind: "bpmn:endEvent" }
edges:
  - { from: refund, to: stop }
  - { from: read, to: stop }
  - { from: placed, to: confirm }
  - { from: confirm, to: pack }
  - { from: pack, to: tell }
  - { from: cancel, to: refund }
  - { from: note, to: read }
"#,
    );
    assert_eq!(p["resolved"]["confirm"]["performer"], "event");
    // Nobody waits for "order", but a process starts on it: a new item is created.
    let started =
        run(&app, "message_publish", json!({ "name": "order", "item_name": "Order 7", "variables": { "order_id": 7 } }));
    assert_eq!(started["started"][0]["item_name"], "Order 7");
    let seven = started["started"][0]["item_id"].as_str().unwrap().to_string();
    let eight = run(&app, "message_publish", json!({ "name": "order", "item_name": "Order 8", "variables": { "order_id": 8 } }))
        ["started"][0]["item_id"]
        .as_str()
        .unwrap()
        .to_string();
    assert_eq!(current(&app, &seven), ["Await confirmation"]);

    // Two items wait for the same message name: the key says which one is meant.
    run(&app, "message_publish", json!({ "name": "confirmed", "key": "8" }));
    assert_eq!(
        (current(&app, &seven), current(&app, &eight)),
        (vec!["Await confirmation".to_string()], vec!["Pack".to_string()])
    );
    // Naming the item works without the key.
    run(&app, "message_publish", json!({ "name": "confirmed", "item_id": seven }));
    assert_eq!(current(&app, &seven), ["Pack"]);
    // Two states wait for "remark" without a key: a message is for one receiver, so this is refused.
    assert!(fails(&app, "message_publish", json!({ "name": "remark" })).contains("2 states wait"));

    // A boundary message that does not interrupt can come more than once; one that interrupts ends the action.
    for _ in 0..2 {
        run(&app, "message_publish", json!({ "name": "remark", "item_id": seven }));
    }
    assert_eq!(current(&app, &seven), ["Pack", "Read remark", "Read remark"]);
    run(&app, "message_publish", json!({ "name": "cancelled", "key": "7" }));
    assert_eq!(current(&app, &seven), ["Read remark", "Read remark", "Refund"]);

    // A message end event sends: here to a second process that waits for it with the same key.
    let waiter = process(
        &app,
        r#"
name: Invoice
nodes:
  - { id: wait, kind: "bpmn:intermediateEvent", name: Wait for shipping, data: { event_type: message, message: shipped, correlation_key: "${order_id}" } }
  - { id: bill, kind: "bpmn:task", name: Bill }
edges:
  - { from: wait, to: bill }
"#,
    );
    let invoice = register(&app, &waiter, "Invoice 8", json!({ "order_id": 8 }));
    let other = register(&app, &waiter, "Invoice 9", json!({ "order_id": 9 }));
    assert_eq!(close(&app, &eight, "pack")["status"], "completed");
    assert_eq!(
        (current(&app, &invoice), current(&app, &other)),
        (vec!["Bill".to_string()], vec!["Wait for shipping".to_string()])
    );
    // A message event can still be closed by hand, as before.
    assert_eq!(names(&close(&app, &other, "wait")["tracking"]["current"]), ["Bill"]);
}

const CHILD: &str = r#"
name: Port one module
nodes:
  - { id: translate, kind: "bpmn:task", name: Translate, run: { command: "translate", allow_failure: true } }
  - { id: verdict, kind: "bpmn:exclusiveGateway", name: "Translated?" }
  - { id: done, kind: "bpmn:endEvent", name: Ported }
  - { id: gave_up, kind: "bpmn:endEvent", name: Gave up, data: { event_type: error, error: UNPORTABLE } }
edges:
  - { from: translate, to: verdict }
  - { from: verdict, to: done, name: "yes", condition: "translate.ok" }
  - { from: verdict, to: gave_up, name: "no" }
"#;

const PARENT: &str = r#"
name: Port a codebase
nodes:
  - { id: port, kind: "bpmn:callActivity", name: Port module, data: { called_process: Port one module } }
  - { id: stuck, kind: "bpmn:boundaryEvent", name: Unportable, attached_to: port, data: { event_type: error, error: UNPORTABLE } }
  - { id: slow, kind: "bpmn:boundaryEvent", name: Too slow, attached_to: port, data: { event_type: timer, duration: 30d } }
  - { id: wrap, kind: "bpmn:task", name: Wrap the original }
  - { id: review, kind: "bpmn:task", name: Review }
  - { id: chase, kind: "bpmn:task", name: Chase }
edges:
  - { from: port, to: review }
  - { from: stuck, to: wrap }
  - { from: slow, to: chase }
"#;

#[test]
fn a_call_activity_sends_a_child_item_through_another_process() {
    let app = App::temporary().unwrap();
    let child = process(&app, CHILD);
    let parent = process(&app, PARENT);
    assert_eq!(parent["resolved"]["port"]["performer"], "process");

    // The child item goes through the called process with the parent's variables, and reports back.
    let id = register(&app, &parent, "solver", json!({ "language": "fortran" }));
    let now = item(&app, &id);
    let action = &now["tracking"]["actions"][0];
    assert_eq!(action["performer"], "process");
    let kid = action["child"]["item_id"].as_str().unwrap().to_string();
    let kid_view = item(&app, &kid);
    assert_eq!(kid_view["name"], "solver / Port module");
    assert_eq!(kid_view["process"]["id"], child["id"]);
    assert_eq!(kid_view["parent"]["item_id"], id.as_str());
    assert_eq!(kid_view["variables"]["language"], "fortran");
    complete(&app, &claim(&app), 0, json!({ "lines": 120 }));
    assert_eq!(item(&app, &kid)["status"], "completed");
    let now = item(&app, &id);
    assert_eq!(names(&now["tracking"]["current"]), ["Review"]);
    assert_eq!(now["variables"]["port"]["ok"], true);
    assert_eq!(now["variables"]["port"]["variables"]["translate"]["lines"], 120);
    assert_eq!(now["tracking"]["children"][0]["status"], "completed");

    // The child ends in an error end event: the parent's boundary event for that error takes over.
    let id = register(&app, &parent, "io", json!({}));
    complete(&app, &claim(&app), 1, json!({}));
    let now = item(&app, &id);
    assert_eq!(names(&now["tracking"]["current"]), ["Wrap the original"]);
    assert_eq!(now["tracking"]["children"][0]["outcome"], "error:UNPORTABLE");
    assert!(now["tracking"]["problems"].as_array().unwrap().is_empty());

    // The parent's state is interrupted while the child runs: the child is cancelled, its job with it.
    let id = register(&app, &parent, "mesh", json!({}));
    let job = claim(&app);
    let kid = item(&app, &id)["tracking"]["children"][0]["item_id"].as_str().unwrap().to_string();
    assert_eq!(ring(&app, &id, "slow"), 1);
    assert_eq!(current(&app, &id), ["Chase"]);
    let kid_view = item(&app, &kid);
    assert_eq!((kid_view["status"].as_str(), kid_view["outcome"].as_str()), (Some("completed"), Some("cancelled")));
    assert_eq!(run(&app, "job_heartbeat", json!({ "job_id": job["id"], "token": job["token"] }))["continue"], false);

    // Deleting a child tells the state that waits for it; an unknown process is a problem, not a silent wait.
    let id = register(&app, &parent, "grid", json!({}));
    let kid = item(&app, &id)["tracking"]["children"][0]["item_id"].as_str().unwrap().to_string();
    run(&app, "item_delete", json!({ "item_id": kid }));
    assert!(item(&app, &id)["tracking"]["problems"][0].as_str().unwrap().contains("did not finish: it was deleted"));
    run(&app, "process_update", json!({ "process_id": child["id"], "name": "Renamed" }));
    let id = register(&app, &parent, "lost", json!({}));
    assert!(item(&app, &id)["tracking"]["problems"][0].as_str().unwrap().contains("does not exist"));
    // Once the name is right again, checking again makes the call.
    run(&app, "process_update", json!({ "process_id": child["id"], "name": "Port one module" }));
    let now = run(&app, "item_advance", json!({ "item_id": id }));
    assert!(now["tracking"]["problems"].as_array().unwrap().is_empty());
    assert_eq!(now["tracking"]["actions"][0]["child"]["status"], "in_progress");

    // A process that calls itself stops after a few levels instead of going on forever.
    let narcissus = process(
        &app,
        "name: Mirror\nnodes:\n  - { id: again, kind: \"bpmn:callActivity\", name: Again, data: { called_process: Mirror } }\n",
    );
    let id = register(&app, &narcissus, "echo", json!({}));
    let all = run(&app, "item_list", json!({ "process_id": narcissus["id"] }));
    assert_eq!(all["items"].as_array().unwrap().len(), 11, "the item and ten calls inside one another");
    assert_eq!(item(&app, &id)["status"], "in_progress");
    let stuck: Vec<&Value> =
        all["items"].as_array().unwrap().iter().filter(|i| !i["problems"].as_array().unwrap().is_empty()).collect();
    assert_eq!(stuck.len(), 1);
    assert!(stuck[0]["problems"][0].as_str().unwrap().contains("in a circle"));
}

#[test]
fn multi_instance_actions_run_once_per_element() {
    let app = App::temporary().unwrap();
    let p = process(
        &app,
        r#"
name: Per module
nodes:
  - id: check
    kind: bpmn:task
    name: Check module
    run: { command: "check $TG_VAR_MODULE", env: { M: "${module}" } }
    data: { multi_instance: { collection: modules, element: module } }
  - { id: sign, kind: "bpmn:task", name: Sign, data: { multi_instance: { collection: "reviewers", element: reviewer, sequential: true, completion_condition: "instances.completed >= 2" } } }
  - { id: retry, kind: "bpmn:task", name: Poll, data: { loop: { condition: "not ready", max: 5 } } }
  - { id: end, kind: "bpmn:endEvent" }
edges:
  - { from: check, to: sign }
  - { from: sign, to: retry }
  - { from: retry, to: end }
"#,
    );
    let modules = json!(["io", "mesh", "solver", "grid", "bc", "post"]);
    let id = register(&app, &p, "x", json!({ "modules": modules, "reviewers": ["ann", "bob", "cy"], "ready": false }));
    // Six runs at once: more than the limit for runs in a row, which is about loops, not lists.
    let now = item(&app, &id);
    assert_eq!(now["tracking"]["current"].as_array().unwrap().len(), 6);
    assert_eq!(names(&now["tracking"]["inside"]), ["Check module"]);
    assert_eq!(now["tracking"]["nodes"]["check"]["visits"], 1, "the runs are one visit of the action");
    assert_eq!(now["tracking"]["actions"][2]["instance"]["element"], "solver");
    let mut seen = Vec::new();
    for i in 0..6 {
        let job = claim(&app);
        // Each run sees its own element; the item's variables do not hold it.
        let module = job["variables"]["module"].as_str().unwrap().to_string();
        assert_eq!(job["spec"]["env"]["M"], module.as_str());
        assert_eq!(job["variables"]["module_index"], i);
        complete(&app, &job, if module == "grid" { 1 } else { 0 }, json!({ "module": module }));
        seen.push(module);
    }
    assert_eq!(json!(seen), modules);
    // "grid" failed (no allow_failure): its run waits for a person, and the action is not done.
    let now = item(&app, &id);
    assert_eq!(names(&now["tracking"]["current"]), ["Check module"]);
    assert!(now["tracking"]["problems"][0].as_str().unwrap().contains("exit code 1"));
    run(
        &app,
        "state_close",
        json!({ "item_id": id, "node_id": "check", "variables": { "check": { "ok": false, "manual": true } } }),
    );
    // All runs are in: the results are gathered in the order of the list.
    let now = item(&app, &id);
    assert_eq!(now["variables"]["check"]["count"], 6);
    assert_eq!(now["variables"]["check"]["ok"], false);
    assert_eq!(now["variables"]["check"]["results"][3]["manual"], true);
    assert_eq!(now["variables"]["check"]["results"][5]["module"], "post");
    assert!(now["variables"].get("module").is_none());

    // One after the other, by people; two signatures are enough, so the third run never starts.
    assert_eq!(names(&now["tracking"]["current"]), ["Sign"]);
    assert_eq!(now["tracking"]["actions"][0]["instance"]["element"], "ann");
    let now = close(&app, &id, "sign");
    assert_eq!(now["tracking"]["actions"][0]["instance"]["element"], "bob");
    let now = close(&app, &id, "sign");
    assert_eq!(names(&now["tracking"]["current"]), ["Poll"]);

    // A loop: the action repeats while its condition holds, up to its maximum.
    close(&app, &id, "retry");
    close(&app, &id, "retry");
    let now = run(&app, "state_close", json!({ "item_id": id, "node_id": "retry", "variables": { "ready": true } }));
    assert_eq!(now["status"], "completed");
    let history = run(&app, "item_history", json!({ "item_id": id }));
    let polls = history["visits"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|v| v["node_id"] == "retry" && v["meta"]["instance"].is_object())
        .count();
    assert_eq!(polls, 3);

    // A list that is not there is a problem to fix, not zero runs.
    let id = register(&app, &p, "y", json!({}));
    assert!(item(&app, &id)["tracking"]["problems"][0].as_str().unwrap().contains("'modules' is not set"));
    let now = run(&app, "item_update", json!({ "item_id": id, "variables": { "modules": [], "reviewers": [], "ready": true } }));
    // Empty lists: nothing to run, the item goes straight on. The loop runs once before it looks at its condition.
    assert_eq!(names(&now["tracking"]["current"]), ["Poll"]);
    assert_eq!(now["variables"]["check"]["count"], 0);
    assert_eq!(close(&app, &id, "retry")["status"], "completed");
}

#[test]
fn compensation_undoes_completed_actions_in_reverse_order() {
    let app = App::temporary().unwrap();
    let p = process(
        &app,
        r#"
name: Trip
nodes:
  - { id: flight, kind: "bpmn:task", name: Book flight }
  - { id: undo_flight, kind: "bpmn:boundaryEvent", attached_to: flight, data: { event_type: compensation } }
  - { id: cancel_flight, kind: "bpmn:task", name: Cancel flight, data: { for_compensation: true } }
  - { id: hotel, kind: "bpmn:task", name: Book hotel }
  - { id: undo_hotel, kind: "bpmn:boundaryEvent", attached_to: hotel, data: { event_type: compensation } }
  - { id: cancel_hotel, kind: "bpmn:task", name: Cancel hotel, data: { for_compensation: true } }
  - { id: car, kind: "bpmn:task", name: Book car }
  - { id: undo_car, kind: "bpmn:boundaryEvent", attached_to: car, data: { event_type: compensation } }
  - { id: cancel_car, kind: "bpmn:task", name: Cancel car, data: { for_compensation: true } }
  - { id: ok, kind: "bpmn:exclusiveGateway", name: "All booked?" }
  - { id: undo, kind: "bpmn:intermediateEvent", name: Undo bookings, auto_complete: true, data: { event_type: compensation } }
  - { id: sorry, kind: "bpmn:task", name: Apologise }
  - { id: end, kind: "bpmn:endEvent" }
edges:
  - { from: flight, to: hotel }
  - { from: hotel, to: car }
  - { from: car, to: ok }
  - { from: ok, to: end, name: "yes" }
  - { from: ok, to: undo, name: "no" }
  - { from: undo, to: sorry }
  - { from: sorry, to: end }
  - { from: undo_flight, to: cancel_flight, kind: "bpmn:association" }
  - { from: undo_hotel, to: cancel_hotel, kind: "bpmn:association" }
  - { from: undo_car, to: cancel_car, kind: "bpmn:association" }
"#,
    );
    let id = register(&app, &p, "x", json!({}));
    assert_eq!(current(&app, &id), ["Book flight"], "the compensation actions are not where an item starts");
    close(&app, &id, "flight");
    close(&app, &id, "hotel");
    // The car is still being booked when a person gives up on it via the gate... close it first, then say no.
    close(&app, &id, "car");
    let now = run(&app, "state_close", json!({ "item_id": id, "outcome": "no" }));
    // Last completed first, one at a time; the throw event holds them and waits.
    assert_eq!(names(&now["tracking"]["current"]), ["Cancel car"]);
    assert_eq!(names(&now["tracking"]["inside"]), ["Undo bookings"]);
    assert_eq!(
        current(&app, &{
            close(&app, &id, "cancel_car");
            id.clone()
        }),
        ["Cancel hotel"]
    );
    close(&app, &id, "cancel_hotel");
    assert_eq!(current(&app, &id), ["Cancel flight"]);
    let now = close(&app, &id, "cancel_flight");
    assert_eq!(names(&now["tracking"]["current"]), ["Apologise"], "the throw event goes on once everything is undone");
    assert_eq!(close(&app, &id, "sorry")["status"], "completed");

    // Only what was completed is undone, and only what is named when the event names an action.
    run(
        &app,
        "node_update",
        json!({ "process_id": p["id"], "node_id": "undo", "data": { "event_type": "compensation", "activity": "flight" } }),
    );
    let id = register(&app, &p, "y", json!({}));
    close(&app, &id, "flight");
    close(&app, &id, "hotel");
    close(&app, &id, "car");
    let now = run(&app, "state_close", json!({ "item_id": id, "outcome": "no" }));
    assert_eq!(names(&now["tracking"]["current"]), ["Cancel flight"]);
    assert_eq!(names(&close(&app, &id, "cancel_flight")["tracking"]["current"]), ["Apologise"]);
}

#[test]
fn an_inclusive_join_waits_for_what_can_still_arrive_and_no_longer() {
    let app = App::temporary().unwrap();
    let p = process(
        &app,
        r#"
name: Checks
nodes:
  - { id: which, kind: "bpmn:inclusiveGateway", name: "Which checks?" }
  - { id: legal, kind: "bpmn:task", name: Legal }
  - { id: security, kind: "bpmn:task", name: Security }
  - { id: finance, kind: "bpmn:task", name: Finance }
  - { id: join, kind: "bpmn:inclusiveGateway" }
  - { id: decide, kind: "bpmn:task", name: Decide }
edges:
  - { from: which, to: legal, name: legal, condition: "needs.legal" }
  - { from: which, to: security, name: security, condition: "needs.security" }
  - { from: which, to: finance, name: finance }
  - { from: legal, to: join }
  - { from: security, to: join }
  - { from: finance, to: join }
  - { from: join, to: decide }
"#,
    );
    // Two of three branches are taken: the join waits for both, and not for the third.
    let id = register(&app, &p, "x", json!({ "needs": { "legal": true, "security": true } }));
    assert_eq!(current(&app, &id), ["Legal", "Security"]);
    let now = close(&app, &id, "legal");
    assert_eq!(names(&now["tracking"]["current"]), ["Security"]);
    assert_eq!(now["tracking"]["waiting"].as_array().unwrap().len(), 1, "the first arrival waits at the join");
    let now = close(&app, &id, "security");
    assert_eq!(names(&now["tracking"]["current"]), ["Decide"]);
    assert_eq!(now["tracking"]["nodes"]["decide"]["visits"], 1, "the paths merged into one");
    // Only the default branch: nothing else can arrive, so the join lets it through at once.
    let id = register(&app, &p, "y", json!({ "needs": { "legal": false, "security": false } }));
    assert_eq!(current(&app, &id), ["Finance"]);
    assert_eq!(names(&close(&app, &id, "finance")["tracking"]["current"]), ["Decide"]);
}

#[test]
fn signals_escalations_links_conditions_scripts_and_uncaught_errors() {
    let app = App::temporary().unwrap();
    let p = process(
        &app,
        r#"
name: Odds and ends
nodes:
  - { id: count, kind: "bpmn:task", name: Count, data: { task_type: script, set: { tries: "0", label: "'run ' + who" } } }
  - { id: hold, kind: "bpmn:intermediateEvent", name: Wait for release, data: { event_type: signal, signal: release } }
  - { id: sub, kind: "bpmn:subProcess", name: Work }
  - { id: warn, kind: "bpmn:intermediateEvent", name: Running late, parent: sub, auto_complete: true, data: { event_type: escalation, escalation: LATE } }
  - { id: inner, kind: "bpmn:task", name: Inner, parent: sub }
  - { id: fail, kind: "bpmn:endEvent", name: Broken, parent: sub, data: { event_type: error, error: BROKEN } }
  - { id: heads_up, kind: "bpmn:boundaryEvent", name: Late, attached_to: sub, data: { event_type: escalation, escalation: LATE, interrupting: false } }
  - { id: tell, kind: "bpmn:task", name: Tell the customer }
  - { id: after, kind: "bpmn:task", name: After }
edges:
  - { from: count, to: hold }
  - { from: hold, to: sub }
  - { from: warn, to: inner }
  - { from: inner, to: fail }
  - { from: heads_up, to: tell }
  - { from: sub, to: after }
"#,
    );
    assert_eq!(p["resolved"]["count"]["performer"], "engine");
    let a = register(&app, &p, "a", json!({ "who": "ann" }));
    let b = register(&app, &p, "b", json!({ "who": "bob" }));
    // The script task set variables by itself and moved on.
    let now = item(&app, &a);
    assert_eq!((now["variables"]["tries"].as_f64(), now["variables"]["label"].as_str()), (Some(0.0), Some("run ann")));
    assert_eq!(names(&now["tracking"]["current"]), ["Wait for release"]);
    // A signal reaches everyone who waits for it.
    let sent = run(&app, "signal_publish", json!({ "name": "release" }));
    assert_eq!(sent["received_by"].as_array().unwrap().len(), 2);
    // The escalation did not interrupt: the sub-process goes on, and a second path tells the customer.
    assert_eq!(current(&app, &a), ["Inner", "Tell the customer"]);
    // The error end event is caught nowhere: the item ends there, and says how.
    let now = close(&app, &a, "inner");
    assert_eq!((now["status"].as_str(), now["outcome"].as_str()), (Some("completed"), Some("error:BROKEN")));
    assert_eq!(now["tracking"]["nodes"]["tell"]["interrupted"], 1);
    assert_eq!(current(&app, &b), ["Inner", "Tell the customer"]);

    let p = process(
        &app,
        r#"
name: Jumps
nodes:
  - { id: first, kind: "bpmn:task", name: First }
  - { id: go, kind: "bpmn:intermediateEvent", name: To the end, auto_complete: true, data: { event_type: link, link: finish } }
  - { id: land, kind: "bpmn:intermediateEvent", name: From anywhere, data: { event_type: link, link: finish } }
  - { id: enough, kind: "bpmn:intermediateEvent", name: Stock is back, data: { event_type: conditional, condition: "stock > 0" } }
  - { id: last, kind: "bpmn:task", name: Last }
edges:
  - { from: first, to: go }
  - { from: land, to: enough }
  - { from: enough, to: last }
"#,
    );
    let id = register(&app, &p, "x", json!({ "stock": 0 }));
    assert_eq!(current(&app, &id), ["First"], "the link target is not a start");
    // The link jumps; the conditional event waits until its condition holds.
    assert_eq!(names(&close(&app, &id, "first")["tracking"]["current"]), ["Stock is back"]);
    assert_eq!(
        names(&run(&app, "item_update", json!({ "item_id": id, "variables": { "stock": 3 } }))["tracking"]["current"]),
        ["Last"]
    );
}

/// A store from the previous version, with an item in the middle of a process, keeps working.
#[test]
fn opens_a_store_from_the_previous_version_with_an_item_under_way() {
    let dir = std::env::temp_dir().join(format!("tracegate-prev-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    {
        let old = rusqlite::Connection::open(dir.join("tracegate.db")).unwrap();
        old.execute_batch(
            "CREATE TABLE processes (id TEXT PRIMARY KEY, kind TEXT NOT NULL, name TEXT NOT NULL, description TEXT NOT NULL DEFAULT '',
                 graph TEXT NOT NULL, version INTEGER NOT NULL DEFAULT 1, source_id TEXT, created_at TEXT NOT NULL, updated_at TEXT NOT NULL);
             CREATE TABLE items (id TEXT PRIMARY KEY, process_id TEXT NOT NULL REFERENCES processes(id) ON DELETE CASCADE, name TEXT NOT NULL,
                 description TEXT NOT NULL DEFAULT '', external_ref TEXT NOT NULL DEFAULT '', metadata TEXT NOT NULL DEFAULT '{}',
                 status TEXT NOT NULL CHECK (status IN ('not_started', 'in_progress', 'completed')), created_at TEXT NOT NULL,
                 started_at TEXT, completed_at TEXT, updated_at TEXT NOT NULL, variables TEXT NOT NULL DEFAULT '{}');
             CREATE TABLE visits (id TEXT PRIMARY KEY, item_id TEXT NOT NULL REFERENCES items(id) ON DELETE CASCADE, seq INTEGER NOT NULL,
                 node_id TEXT NOT NULL, node_name TEXT NOT NULL, node_kind TEXT NOT NULL, via_edge_id TEXT, from_visit_id TEXT,
                 status TEXT NOT NULL CHECK (status IN ('pending', 'waiting', 'active', 'closed')), entered_at TEXT NOT NULL,
                 started_at TEXT, closed_at TEXT, started_by TEXT, start_actor TEXT NOT NULL DEFAULT '',
                 close_actor TEXT NOT NULL DEFAULT '', outcome TEXT NOT NULL DEFAULT '[]', outcome_label TEXT NOT NULL DEFAULT '');
             INSERT INTO processes VALUES ('prc_old', 'process', 'Old', '',
                 '{\"nodes\":[{\"id\":\"a\",\"kind\":\"bpmn:task\",\"name\":\"A\"},{\"id\":\"s\",\"kind\":\"bpmn:subProcess\",\"name\":\"Plain sub-process\"},{\"id\":\"w\",\"kind\":\"bpmn:intermediateEvent\",\"name\":\"Wait\",\"data\":{\"event_type\":\"message\"}}],
                   \"edges\":[{\"id\":\"e1\",\"kind\":\"bpmn:sequenceFlow\",\"source\":\"a\",\"target\":\"s\"},{\"id\":\"e2\",\"kind\":\"bpmn:sequenceFlow\",\"source\":\"s\",\"target\":\"w\"}]}',
                 1, NULL, '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z');
             INSERT INTO items VALUES ('itm_old', 'prc_old', 'kept', '', '', '{}', 'in_progress', '2026-01-01T00:00:00.000Z',
                 '2026-01-01T00:00:00.000Z', NULL, '2026-01-01T00:00:00.000Z', '{\"x\":1}');
             INSERT INTO visits VALUES ('vis_old', 'itm_old', 1, 'a', 'A', 'bpmn:task', NULL, NULL, 'active', '2026-01-01T00:00:00.000Z',
                 '2026-01-01T00:00:00.000Z', NULL, 'automatic', '', '', '[]', '');",
        )
        .unwrap();
    }
    for _ in 0..2 {
        let app = App::open(&dir).unwrap();
        assert_eq!(current(&app, "itm_old"), ["A"]);
    }
    let app = App::open(&dir).unwrap();
    // A sub-process without inner steps and a message event without a message name behave as before:
    // each is one state that a person closes.
    assert_eq!(names(&run(&app, "state_close", json!({ "item_id": "itm_old" }))["tracking"]["current"]), ["Plain sub-process"]);
    assert_eq!(names(&run(&app, "state_close", json!({ "item_id": "itm_old" }))["tracking"]["current"]), ["Wait"]);
    let done = run(&app, "state_close", json!({ "item_id": "itm_old" }));
    assert_eq!(
        (done["status"].as_str(), done["outcome"].as_str(), done["variables"]["x"].as_i64()),
        (Some("completed"), Some(""), Some(1))
    );
    drop(app);
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn layout_puts_inner_steps_inside_their_sub_process_and_boundary_events_on_the_border() {
    let app = App::temporary().unwrap();
    let source = SUB_PROCESS.replace(
        "edges:",
        "  - { id: late, kind: \"bpmn:boundaryEvent\", name: Late, attached_to: build, data: { event_type: timer, duration: 1h } }\n  - { id: chase, kind: \"bpmn:task\", name: Chase }\nedges:\n  - { from: late, to: chase }\n  - { from: chase, to: end }",
    );
    let p = process(&app, &source);
    let node = |id: &str| p["graph"]["nodes"].as_array().unwrap().iter().find(|n| n["id"] == id).unwrap().clone();
    let rect = |id: &str| {
        let n = node(id);
        let size = |key: &str, fallback: f64| n["size"][key].as_f64().unwrap_or(fallback);
        let (w, h) = match n["kind"].as_str().unwrap() {
            "bpmn:task" => (size("width", 130.0), size("height", 70.0)),
            "bpmn:subProcess" => (size("width", 130.0), size("height", 70.0)),
            "bpmn:parallelGateway" => (50.0, 50.0),
            _ => (36.0, 36.0),
        };
        (n["position"]["x"].as_f64().unwrap(), n["position"]["y"].as_f64().unwrap(), w, h)
    };
    let (bx, by, bw, bh) = rect("build");
    assert!(bw > 400.0 && bh > 200.0, "the frame grew around its inner steps: {bw} x {bh}");
    for inner in ["s", "split", "compile", "docs", "abort", "ok"] {
        let (x, y, w, h) = rect(inner);
        assert!(
            x >= bx + 20.0 && y >= by + 20.0 && x + w <= bx + bw - 20.0 && y + h <= by + bh - 20.0,
            "{inner} is inside the frame"
        );
        assert_eq!(node(inner)["parent"], "build");
    }
    // What follows the sub-process is to its right, not on top of it.
    assert!(rect("ship").0 >= bx + bw + 40.0);
    // The boundary event straddles the bottom border, and its parent is that of its action (the top level).
    let (lx, ly, _, lh) = rect("late");
    assert!(lx > bx && lx < bx + bw && ly < by + bh && ly + lh > by + bh, "the boundary event sits on the border");
    assert!(node("late").get("parent").is_none());
    // Laying out again gives the same picture; adding a step later keeps the frame.
    let again = run(&app, "process_layout", json!({ "process_id": p["id"] }));
    assert_eq!(again["graph"]["nodes"], p["graph"]["nodes"]);
    let added = run(&app, "node_add", json!({ "process_id": p["id"], "kind": "bpmn:task", "name": "Lint", "parent": "build" }));
    assert_eq!(added["node"]["parent"], "build");
    assert!(added["node"]["position"]["x"].is_number());
}

/// The seeded example of further BPMN elements, run by a real worker.
#[cfg(unix)]
#[test]
fn the_module_checks_example_runs() {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use tracegate::worker::{self, Client, WorkerOptions};

    let app = Arc::new(App::temporary().unwrap());
    tracegate::seed::seed(&app).unwrap();
    let templates = run(&app, "template_list", json!({}));
    let template = templates["templates"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["name"].as_str().unwrap().starts_with("Module checks"))
        .unwrap();
    let p = run(&app, "process_create_from_template", json!({ "template_id": template["id"], "name": "Modules" }));
    assert!(p["warnings"].as_array().unwrap().is_empty(), "{}", p["warnings"]);
    let id = register(&app, &p, "release-1", json!({}));
    let other = register(&app, &p, "release-2", json!({}));

    let stop = Arc::new(AtomicBool::new(false));
    let options = WorkerOptions {
        name: "test".into(),
        pools: vec!["default".into()],
        workdir: app.data_dir.join("work"),
        poll: std::time::Duration::from_millis(20),
        lease_seconds: 30.0,
    };
    let threads = worker::spawn(Arc::new(Client::Local(app.clone())), options, 2, stop.clone());
    let wait_for = |what: &str, done: &dyn Fn() -> bool| {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
        while !done() {
            assert!(std::time::Instant::now() < deadline, "timed out waiting for {what}");
            let _ = app.tick();
            std::thread::sleep(std::time::Duration::from_millis(25));
        }
    };
    wait_for("the manual action", &|| current(&app, &id) == ["Approve release"] && current(&app, &other) == ["Approve release"]);
    let now = item(&app, &id);
    // Script task, two rounds of three runs each (mesh failed the first), then the sub-process.
    assert_eq!(now["variables"]["modules"], json!(["io", "mesh", "solver"]));
    assert_eq!(now["tracking"]["rework_count"], 1);
    assert_eq!(now["variables"]["test"]["ok"], true);
    let tested: Vec<&str> =
        now["variables"]["test"]["results"].as_array().unwrap().iter().map(|r| r["module"].as_str().unwrap()).collect();
    assert_eq!(tested, ["io", "mesh", "solver"]);
    assert_eq!(now["variables"]["checksum"]["sha"], "0000example");
    assert_eq!(now["tracking"]["nodes"]["package"]["visits"], 1);
    let documents = run(&app, "document_list", json!({ "item_id": id }));
    assert!(documents["documents"].as_array().unwrap().iter().any(|d| d["name"] == "manifest.txt"));
    // The boundary events of the manual action are listening.
    let action = &now["tracking"]["actions"][0];
    assert_eq!(action["boundaries"].as_array().unwrap().len(), 2);
    assert_eq!(action["boundaries"][1]["listens_for"], "withdrawn");

    // The reminder fires by itself and does not interrupt: its path runs and ends next to the approval.
    assert_eq!(ring(&app, &id, "remind"), 1);
    let now = item(&app, &id);
    assert_eq!(names(&now["tracking"]["current"]), ["Approve release"]);
    assert_eq!(now["variables"]["reminded"], true);
    assert_eq!(close(&app, &id, "approve")["status"], "completed");

    // The other release is withdrawn by a message addressed to it by its name: the approval ends.
    let sent = run(&app, "message_publish", json!({ "name": "withdrawn", "key": "release-2" }));
    assert_eq!(sent["received_by"]["item_name"], "release-2");
    let now = item(&app, &other);
    assert_eq!(
        (now["status"].as_str(), now["tracking"]["nodes"]["approve"]["interrupted"].as_i64()),
        (Some("completed"), Some(1))
    );

    stop.store(true, Ordering::Relaxed);
    for t in threads {
        t.join().unwrap();
    }
}

#[test]
fn an_error_inside_a_sub_process_is_caught_on_its_border() {
    let app = App::temporary().unwrap();
    let p = process(
        &app,
        r#"
name: Guarded
nodes:
  - { id: guarded, kind: "bpmn:subProcess", name: Guarded work }
  - { id: split, kind: "bpmn:parallelGateway", parent: guarded }
  - { id: risky, kind: "bpmn:task", name: Risky, parent: guarded, run: { command: "risky" } }
  - { id: other, kind: "bpmn:task", name: Other, parent: guarded }
  - { id: check, kind: "bpmn:exclusiveGateway", name: "Fine?", parent: guarded }
  - { id: bad, kind: "bpmn:endEvent", name: Not fine, parent: guarded, data: { event_type: error, error: BAD } }
  - { id: good, kind: "bpmn:endEvent", parent: guarded }
  - { id: any, kind: "bpmn:boundaryEvent", name: Anything, attached_to: guarded, data: { event_type: error } }
  - { id: bad_caught, kind: "bpmn:boundaryEvent", name: Bad, attached_to: guarded, data: { event_type: error, error: BAD } }
  - { id: recover, kind: "bpmn:task", name: Recover }
  - { id: explain, kind: "bpmn:task", name: Explain }
  - { id: next, kind: "bpmn:task", name: Next }
edges:
  - { from: split, to: risky }
  - { from: split, to: other }
  - { from: risky, to: check }
  - { from: check, to: good, name: "yes", condition: "risky.fine" }
  - { from: check, to: bad, name: "no" }
  - { from: other, to: good }
  - { from: guarded, to: next }
  - { from: any, to: recover }
  - { from: bad_caught, to: explain }
"#,
    );
    // A command fails inside: nothing on the task catches it, the sub-process's boundary does,
    // and everything else inside the sub-process stops.
    let id = register(&app, &p, "x", json!({}));
    complete(&app, &claim(&app), 2, json!({}));
    let now = item(&app, &id);
    assert_eq!(names(&now["tracking"]["current"]), ["Recover"]);
    assert_eq!(now["tracking"]["nodes"]["other"]["interrupted"], 1);
    assert!(now["tracking"]["inside"].as_array().unwrap().is_empty());
    // An error end event inside goes to the boundary event for its code, in preference to the catch-all.
    let id = register(&app, &p, "y", json!({}));
    complete(&app, &claim(&app), 0, json!({ "fine": false }));
    assert_eq!(current(&app, &id), ["Explain"]);
    // No error: the sub-process completes normally once both branches have ended.
    let id = register(&app, &p, "z", json!({}));
    complete(&app, &claim(&app), 0, json!({ "fine": true }));
    assert_eq!(current(&app, &id), ["Other"]);
    assert_eq!(names(&close(&app, &id, "other")["tracking"]["current"]), ["Next"]);
    let history = run(&app, "item_history", json!({ "item_id": id }));
    assert!(history["subscriptions"].as_array().unwrap().is_empty());
}

/// New constructs inside automatic rework loops: they stop, and they do not grow.
#[test]
fn repeated_and_called_actions_in_a_loop_stop_and_do_not_grow() {
    let app = App::temporary().unwrap();
    process(
        &app,
        r#"
name: Unit
nodes:
  - { id: work, kind: "bpmn:task", name: Work, data: { task_type: script, set: { done: "true", size: "3" } } }
"#,
    );
    let p = process(
        &app,
        r#"
name: Round and round
nodes:
  - { id: start, kind: "bpmn:startEvent" }
  - { id: again, kind: "bpmn:exclusiveGateway" }
  - { id: each, kind: "bpmn:callActivity", name: Each unit, data: { called_process: Unit, multi_instance: { collection: units, element: unit } } }
  - { id: test, kind: "bpmn:task", name: Test, run: { command: "false", allow_failure: true }, data: { multi_instance: { collection: units, element: unit } } }
  - { id: passed, kind: "bpmn:exclusiveGateway", name: "Passed?" }
  - { id: end, kind: "bpmn:endEvent" }
edges:
  - { from: start, to: again }
  - { from: again, to: each }
  - { from: each, to: test }
  - { from: test, to: passed }
  - { from: passed, to: end, name: "yes", condition: "test.ok" }
  - { from: passed, to: again, name: "no" }
"#,
    );
    let id = register(&app, &p, "x", json!({ "units": ["a", "b", "c"], "blob": "x".repeat(2000) }));
    // The tests always fail, so the process loops back by itself, round after round.
    let mut rounds = 0;
    let mut largest_claim = 0;
    loop {
        let job = claim(&app);
        if job.is_null() {
            break;
        }
        largest_claim = largest_claim.max(job.to_string().len());
        complete(&app, &job, 1, json!({}));
        rounds += 1;
        assert!(rounds < 100, "the loop never stopped");
    }
    // It stopped at the call activity after five entries in a row, and says so.
    let now = item(&app, &id);
    assert_eq!(rounds, 15, "five rounds of three failing tests");
    assert_eq!(names(&now["tracking"]["current"]), ["Each unit"]);
    assert!(now["tracking"]["problems"][0].as_str().unwrap().contains("5 times in a row"), "{}", now["tracking"]["problems"]);
    let children = run(&app, "item_list", json!({}))["items"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|i| i["parent_item_id"] == id.as_str())
        .count();
    assert_eq!(children, 15, "no more items were sent out after the limit");
    // What comes back from the called items is what they changed, so nothing nests or grows per round.
    assert_eq!(now["variables"]["each"]["results"][0]["variables"], json!({ "done": true, "size": 3.0 }));
    let size = now["variables"].to_string().len();
    assert!(size < 6000 && largest_claim < 12000, "variables: {size} bytes, largest job: {largest_claim} bytes");

    // A person lets it go round once more.
    let now = run(&app, "item_advance", json!({ "item_id": id }));
    assert!(now["tracking"]["problems"].as_array().unwrap().is_empty());
    assert_eq!(names(&now["tracking"]["inside"]), ["Test"]);
    for _ in 0..3 {
        complete(&app, &claim(&app), 0, json!({}));
    }
    assert_eq!(item(&app, &id)["status"], "completed");

    // The same limit for a multi-instance command on its own.
    let p = process(
        &app,
        r#"
name: Only tests
nodes:
  - { id: start, kind: "bpmn:startEvent" }
  - { id: again, kind: "bpmn:exclusiveGateway" }
  - { id: test, kind: "bpmn:task", name: Test, run: { command: "false", allow_failure: true, max_runs: 2 }, data: { multi_instance: { collection: "2" } } }
  - { id: passed, kind: "bpmn:exclusiveGateway", name: "Passed?" }
  - { id: end, kind: "bpmn:endEvent" }
edges:
  - { from: start, to: again }
  - { from: again, to: test }
  - { from: test, to: passed }
  - { from: passed, to: end, name: "yes", condition: "test.ok" }
  - { from: passed, to: again, name: "no" }
"#,
    );
    let id = register(&app, &p, "y", json!({}));
    let mut runs = 0;
    while let job @ Value::Object(_) = claim(&app) {
        complete(&app, &job, 1, json!({}));
        runs += 1;
        assert!(runs < 50);
    }
    assert_eq!(runs, 4, "two entries of two runs each, then it stops");
    assert!(item(&app, &id)["tracking"]["problems"][0].as_str().unwrap().contains("2 times in a row"));

    // A boundary event taken by hand from one run's card takes the whole action, not just that run.
    let p = process(
        &app,
        r#"
name: Signatures
nodes:
  - { id: sign, kind: "bpmn:task", name: Sign, data: { multi_instance: { collection: "3" } } }
  - { id: stop, kind: "bpmn:boundaryEvent", name: Called off, attached_to: sign, data: { event_type: message, message: off } }
  - { id: after, kind: "bpmn:task", name: After }
  - { id: sorry, kind: "bpmn:task", name: Sorry }
edges:
  - { from: sign, to: after }
  - { from: stop, to: sorry }
"#,
    );
    let id = register(&app, &p, "z", json!({}));
    let now = item(&app, &id);
    assert!(
        now["tracking"]["actions"][0]["boundaries"].as_array().unwrap().is_empty(),
        "runs do not list the action's boundary events"
    );
    let visit = now["tracking"]["actions"][1]["visit_id"].clone();
    let now = run(&app, "state_close", json!({ "item_id": id, "visit_id": visit, "outcome": "Called off" }));
    assert_eq!(names(&now["tracking"]["current"]), ["Sorry"]);
    assert!(now["tracking"]["inside"].as_array().unwrap().is_empty());

    // A message that cannot be addressed is not sent to a guess.
    let p = process(
        &app,
        "name: Tell\nnodes:\n  - { id: tell, kind: \"bpmn:intermediateEvent\", name: Tell, auto_complete: true, data: { event_type: message, message: news, correlation_key: \"${order}\" } }\n  - { id: next, kind: \"bpmn:task\", name: Next }\nedges:\n  - { from: tell, to: next }\n",
    );
    let id = register(&app, &p, "m", json!({}));
    let now = item(&app, &id);
    assert_eq!(names(&now["tracking"]["current"]), ["Tell"]);
    assert!(now["tracking"]["problems"][0].as_str().unwrap().contains("'order' is not set"));
    assert_eq!(
        names(&run(&app, "item_update", json!({ "item_id": id, "variables": { "order": 5 } }))["tracking"]["current"]),
        ["Next"]
    );
}
