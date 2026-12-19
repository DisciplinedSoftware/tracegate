//! What runs waited for is kept as intervals: a lock held by other work, an outside answer, a
//! mandatory check not met; and a run's timeline gives its states, attempts and waits, with the
//! runs it called.

use serde_json::{Value, json};
use tracegate::db::App;

fn run(app: &App, op: &str, input: Value) -> Value {
    app.run(op, input.clone(), "cli").unwrap_or_else(|e| panic!("{op} {input} failed: {e}"))
}

fn timeline(app: &App, item: &str, with_children: bool) -> Value {
    run(app, "item_timeline", json!({ "item_id": item, "with_children": with_children }))
}

/// The waits of the first run of a timeline.
fn waits(app: &App, item: &str) -> Vec<Value> {
    timeline(app, item, false)["runs"][0]["waits"].as_array().unwrap().clone()
}

fn process(app: &App, project: &Value, source: &str) -> Value {
    run(app, "process_create", json!({ "source": source, "project_id": project["id"] }))
}

fn item(app: &App, p: &Value, name: &str) -> String {
    run(app, "item_create", json!({ "process_id": p["id"], "name": name }))["id"].as_str().unwrap().to_string()
}

const BENCH: &str = r#"
name: Bench
nodes:
  - { id: start, kind: "bpmn:startEvent" }
  - { id: work, kind: "bpmn:task", name: Use the bench, run: { command: ./work, resources: [{ key: "name:bench", mode: write }] } }
  - { id: end, kind: "bpmn:endEvent" }
edges:
  - { from: start, to: work }
  - { from: work, to: end }
"#;

#[test]
fn a_lock_wait_is_kept_from_when_the_work_was_held_back_to_when_it_got_the_lock() {
    let app = App::temporary().unwrap();
    let mine = run(&app, "project_create", json!({ "name": "Mine" }));
    let theirs = run(&app, "project_create", json!({ "name": "Confidential" }));
    let p = process(&app, &mine, BENCH);
    let q = process(&app, &theirs, &BENCH.replace("name: Bench", "name: Secret bench").replace("Use the bench", "Secret step"));
    let first = item(&app, &q, "secret run");
    let second = item(&app, &p, "my run");
    assert!(waits(&app, &second).is_empty(), "nothing holds the bench yet");

    let job = run(&app, "job_claim", json!({ "worker": "w" }))["job"].clone();
    assert_eq!(job["item"]["id"], first.as_str());
    let w = waits(&app, &second);
    assert_eq!(w.len(), 1, "{w:?}");
    assert_eq!(w[0]["kind"], "lock");
    assert_eq!(w[0]["node_id"], "work");
    assert!(w[0]["ended_at"].is_null());
    // It says what it waits for, and names no work of another project.
    let reason = w[0]["reason"].as_str().unwrap();
    assert!(reason.contains("name:bench is held (write) by work of another project"), "{reason}");
    assert!(!reason.contains("Secret") && !reason.contains("secret run"), "{reason}");

    run(&app, "job_complete", json!({ "job_id": job["id"], "token": job["token"], "exit_code": 0 }));
    let next = run(&app, "job_claim", json!({ "worker": "w" }))["job"].clone();
    assert_eq!(next["item"]["id"], second.as_str());
    let w = waits(&app, &second);
    assert_eq!(w.len(), 1);
    let (from, to) = (w[0]["started_at"].as_str().unwrap(), w[0]["ended_at"].as_str().expect("closed when it got the lock"));
    assert!(from <= to);
    // The run's timeline: the state, its attempt, and the wait before it.
    let t = timeline(&app, &second, false);
    let r = &t["runs"][0];
    assert_eq!(r["name"], "my run");
    assert!(r["steps"].as_array().unwrap().iter().any(|s| s["node_id"] == "work" && s["status"] == "active"));
    assert_eq!(r["attempts"][0]["status"], "running");
    assert!(r["attempts"][0]["started_at"].as_str().unwrap() >= from, "it ran once it had waited");
    // The wait history is in the journal.
    let conn = app.db.lock().unwrap();
    let journaled: i64 = conn
        .query_row("SELECT COUNT(*) FROM journal WHERE subject = ?1", [format!("waits:{}", w[0]["id"].as_str().unwrap())], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(journaled, 2, "opened, then closed");
}

const BATCH: &str = r#"
name: Batch
nodes:
  - { id: start, kind: "bpmn:startEvent" }
  - id: batch
    kind: "bpmn:task"
    name: Run batch
    data: { external: { type: batch, result: { version: 1, outcomes: { done: {} } } } }
  - { id: end, kind: "bpmn:endEvent" }
edges:
  - { from: start, to: batch }
  - { from: batch, to: end }
"#;

#[test]
fn an_outside_answer_is_waited_for_from_the_request_to_the_answer() {
    let app = App::temporary().unwrap();
    let project = run(&app, "project_create", json!({ "name": "Out" }));
    let p = process(&app, &project, BATCH);
    let id = item(&app, &p, "b1");
    let w = waits(&app, &id);
    assert_eq!(w.len(), 1, "{w:?}");
    assert_eq!(w[0]["kind"], "external");
    assert!(w[0]["reason"].as_str().unwrap().contains("not taken yet"), "{}", w[0]);
    let request = run(&app, "external_list", json!({ "item_id": id }))["requests"][0].clone();
    assert_eq!(w[0]["started_at"], request["created_at"], "from when the request was made");
    let r = run(&app, "external_claim", json!({ "owner": "o", "types": ["batch"] }))["request"].clone();
    let w = waits(&app, &id);
    assert_eq!(w.len(), 1, "the same wait goes on: {w:?}");
    assert!(w[0]["reason"].as_str().unwrap().contains("claimed"), "{}", w[0]);
    run(
        &app,
        "external_submit",
        json!({ "request_id": r["id"], "token": r["token"], "operation_id": r["operation_id"],
                "result": { "tracegate_result": 1, "operation_id": r["operation_id"], "outcome": "done", "data": {}, "evidence": [] } }),
    );
    let w = waits(&app, &id);
    assert!(w[0]["ended_at"].is_string(), "{w:?}");
}

const STRICT: &str = r#"
name: Strict
nodes:
  - { id: start, kind: "bpmn:startEvent" }
  - id: check
    kind: "bpmn:task"
    name: Check
    run: { command: ./check, allow_failure: true, result: { version: 1, outcomes: { pass: { exit_codes: [0] }, fail: { exit_codes: [1] } } } }
    data: { mandatory: { accept: [pass] } }
  - { id: ship, kind: "bpmn:task", name: Ship, data: { requires: [check] } }
  - { id: end, kind: "bpmn:endEvent" }
edges:
  - { from: start, to: check }
  - { from: check, to: ship }
  - { from: ship, to: end }
"#;

fn complete(app: &App, job: &Value, outcome: &str) {
    run(
        app,
        "job_complete",
        json!({ "job_id": job["id"], "token": job["token"], "exit_code": if outcome == "pass" { 0 } else { 1 },
                "result": { "tracegate_result": 1, "operation_id": job["operation_id"], "attempt_id": job["attempt_id"],
                            "definition_digest": job["definition_digest"], "outcome": outcome, "data": {}, "evidence": [] } }),
    );
}

#[test]
fn a_state_held_back_by_a_mandatory_check_waits_until_the_check_is_proven() {
    let app = App::temporary().unwrap();
    let project = run(&app, "project_create", json!({ "name": "Strict" }));
    let p = process(&app, &project, STRICT);
    let id = item(&app, &p, "r1");
    let claim = || run(&app, "job_claim", json!({ "worker": "w", "capabilities": ["result_contract"] }))["job"].clone();
    complete(&app, &claim(), "fail");
    let w = waits(&app, &id);
    let gate: Vec<&Value> = w.iter().filter(|w| w["kind"] == "gate").collect();
    assert_eq!(gate.len(), 1, "{w:?}");
    assert_eq!(gate[0]["node_id"], "ship");
    assert!(gate[0]["reason"].as_str().unwrap().contains("Check"), "{}", gate[0]);
    assert!(gate[0]["ended_at"].is_null());

    run(&app, "item_revalidate", json!({ "item_id": id, "node_id": "check", "reason": "fixed", "actor": "ann" }));
    complete(&app, &claim(), "pass");
    let w = waits(&app, &id);
    let gate: Vec<&Value> = w.iter().filter(|w| w["kind"] == "gate").collect();
    assert_eq!(gate.len(), 1, "{w:?}");
    assert!(gate[0]["ended_at"].is_string(), "the check is proven: {w:?}");
}

#[test]
fn the_timeline_of_a_run_takes_in_the_runs_it_called() {
    let app = App::temporary().unwrap();
    let project = run(&app, "project_create", json!({ "name": "Calls" }));
    process(&app, &project, "name: Child\nnodes:\n  - { id: inner, kind: \"bpmn:task\", name: Inner }\n");
    let parent = process(
        &app,
        &project,
        r#"
name: Parent
nodes:
  - { id: start, kind: "bpmn:startEvent" }
  - { id: near, kind: "bpmn:callActivity", name: Call near, data: { called_process: Child } }
  - { id: after, kind: "bpmn:task", name: After }
edges:
  - { from: start, to: near }
  - { from: near, to: after }
"#,
    );
    let id = item(&app, &parent, "p1");
    let alone = timeline(&app, &id, false);
    assert_eq!(alone["runs"].as_array().unwrap().len(), 1);
    let all = timeline(&app, &id, true);
    let runs = all["runs"].as_array().unwrap();
    assert_eq!(runs.len(), 2, "{all}");
    assert_eq!(runs[0]["depth"], 0);
    let child = &runs[1];
    assert_eq!(child["called_by"]["node_id"], "near");
    assert_eq!(child["called_by"]["node_name"], "Call near");
    assert_eq!(child["depth"], 1);
    assert_eq!(child["parent_item_id"], id.as_str());
    assert!(child["steps"].as_array().unwrap().iter().any(|s| s["node_id"] == "inner"));
    assert!(all["now"].is_string());
}

#[test]
fn a_run_that_calls_many_has_a_timeline_of_a_size_one_can_publish() {
    let app = App::temporary().unwrap();
    let project = run(&app, "project_create", json!({ "name": "Many" }));
    // Each called run goes through 42 states; 150 of them are past the bound.
    let steps: String = (1..=40)
        .map(|i| format!("  - {{ id: s{i}, kind: \"bpmn:task\", name: S{i}, data: {{ set: {{ v{i}: \"n\" }} }} }}\n"))
        .collect();
    let edges: String = (1..40).map(|i| format!("  - {{ from: s{i}, to: s{} }}\n", i + 1)).collect();
    process(
        &app,
        &project,
        &format!(
            "name: Unit\nnodes:\n  - {{ id: start, kind: \"bpmn:startEvent\" }}\n{steps}  - {{ id: end, kind: \"bpmn:endEvent\" }}\nedges:\n  - {{ from: start, to: s1 }}\n{edges}  - {{ from: s40, to: end }}\n"
        ),
    );
    let p = process(
        &app,
        &project,
        r#"
name: All units
nodes:
  - { id: call, kind: "bpmn:callActivity", name: Each unit, data: { called_process: Unit, input: { n: unit }, multi_instance: { collection: units, element: unit } } }
"#,
    );
    let units: Vec<i64> = (0..150).collect();
    let id = run(&app, "item_create", json!({ "process_id": p["id"], "name": "all", "variables": { "units": units } }))["id"]
        .as_str()
        .unwrap()
        .to_string();
    let all = timeline(&app, &id, true);
    let runs = all["runs"].as_array().unwrap();
    let sizes: Vec<usize> = runs
        .iter()
        .map(|r| ["steps", "attempts", "waits"].iter().map(|k| r[k].as_array().map_or(0, Vec::len)).sum::<usize>())
        .collect();
    // The bound is looked at before each called run: the last one drawn may pass it, none after.
    let rows: usize = sizes[..sizes.len() - 1].iter().sum();
    let left_out = all["runs_left_out"].as_u64().unwrap() as usize;
    assert!(left_out > 0, "{} runs drawn", runs.len());
    assert_eq!(runs.len() - 1 + left_out, 150, "every called run is drawn or counted");
    assert!(rows < tracegate::waits::MAX_ROWS, "{rows} rows before the last run drawn");
    assert!(rows + sizes[sizes.len() - 1] >= tracegate::waits::MAX_ROWS, "and it stopped only past the bound");
    assert!(all.to_string().len() < 4 << 20, "{} bytes", all.to_string().len());
    assert_eq!(timeline(&app, &id, false)["runs_left_out"], 0, "without the runs it called, none is left out");
}
