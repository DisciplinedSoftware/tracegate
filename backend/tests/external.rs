//! External actions: a state waits for work done outside, through a durable request that no
//! worker holds. See tests/external_restart.rs for restart, the clock and REST/MCP.

use base64::Engine;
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

/// Submit a batch outside, then route by its outcome; rework sends it back to the batch.
const BATCH: &str = r#"
name: Batch
nodes:
  - { id: start, kind: "bpmn:startEvent" }
  - id: batch
    kind: "bpmn:task"
    name: Run batch
    data:
      external:
        type: batch
        input: { suite: suite, rounds: rounds }
        result:
          version: 1
          outcomes:
            proven: { evidence: [report] }
            partial: {}
            investigation_required: {}
  - { id: route, kind: "bpmn:exclusiveGateway" }
  - { id: review, kind: "bpmn:task", name: Review }
  - { id: decide, kind: "bpmn:exclusiveGateway", name: Decide }
  - { id: end, kind: "bpmn:endEvent" }
edges:
  - { from: start, to: batch }
  - { from: batch, to: route }
  - { from: route, to: end, name: done, condition: "batch.outcome = 'proven'" }
  - { from: route, to: review, name: look }
  - { from: review, to: decide }
  - { from: decide, to: batch, name: again }
  - { from: decide, to: end, name: accept }
"#;

fn setup() -> (App, Value, String) {
    let app = App::temporary().unwrap();
    let p = run(&app, "process_create", json!({ "source": BATCH }));
    assert!(p["warnings"].as_array().is_none_or(|w| w.is_empty()), "{}", p["warnings"]);
    let item = run(
        &app,
        "item_create",
        json!({ "process_id": p["id"], "name": "b1", "variables": { "suite": "smoke", "rounds": [1, 2] } }),
    );
    (app, p, item["id"].as_str().unwrap().to_string())
}

fn item(app: &App, id: &str) -> Value {
    run(app, "item_get", json!({ "item_id": id }))
}

fn current(app: &App, id: &str) -> Vec<String> {
    item(app, id)["tracking"]["current"].as_array().unwrap().iter().map(|v| v["node_id"].as_str().unwrap().to_string()).collect()
}

fn claim(app: &App, owner: &str) -> Value {
    run(app, "external_claim", json!({ "owner": owner, "types": ["batch"] }))["request"].clone()
}

fn envelope(r: &Value, outcome: &str, evidence: Value) -> Value {
    json!({ "tracegate_result": 1, "operation_id": r["operation_id"], "outcome": outcome, "data": { "passed": 40 }, "evidence": evidence })
}

fn submit(app: &App, r: &Value, result: Value) -> Value {
    run(
        app,
        "external_submit",
        json!({ "request_id": r["id"], "token": r["token"], "operation_id": r["operation_id"], "result": result }),
    )
}

#[test]
fn the_request_is_made_with_the_state_and_answered_once() {
    let (app, _, id) = setup();
    // Made when the state was entered, with its input worked out then.
    let listed = run(&app, "external_list", json!({ "item_id": id }))["requests"].clone();
    assert_eq!(listed.as_array().unwrap().len(), 1);
    assert_eq!(listed[0]["status"], "pending");
    assert_eq!(listed[0]["input"], json!({ "suite": "smoke", "rounds": [1, 2] }));
    assert!(listed[0].get("token").is_none(), "tokens are not listed");
    let now = item(&app, &id);
    assert_eq!(now["tracking"]["actions"][0]["performer"], "external");
    assert_eq!(now["tracking"]["actions"][0]["request"]["status"], "pending");
    assert_eq!(now["external_requests"][0]["status"], "pending");
    // No worker is involved.
    assert!(run(&app, "job_claim", json!({ "worker": "w", "capabilities": ["result_contract", "protected"] }))["job"].is_null());
    assert!(run(&app, "job_list", json!({ "item_id": id }))["jobs"].as_array().unwrap().is_empty());
    // Changing the item's variables does not change what the request carries.
    run(&app, "item_update", json!({ "item_id": id, "variables": { "suite": "full" } }));

    // Types and pools pick who gets it.
    assert!(run(&app, "external_claim", json!({ "owner": "x", "types": ["investigation"] }))["request"].is_null());
    assert!(run(&app, "external_claim", json!({ "owner": "x", "pools": ["gpu"] }))["request"].is_null());
    let r = claim(&app, "batcher");
    assert_eq!(r["input"]["suite"], "smoke");
    assert_eq!(r["contract"]["outcomes"]["proven"]["evidence"], json!(["report"]));
    assert!(r["token"].is_string());
    assert!(claim(&app, "other").is_null(), "taken");
    let ack = json!({ "request_id": r["id"], "token": r["token"], "external_run_id": "run-77" });
    assert_eq!(run(&app, "external_acknowledge", ack.clone())["request"]["status"], "running");
    run(&app, "external_acknowledge", ack); // again: harmless
    let why =
        fails(&app, "external_acknowledge", json!({ "request_id": r["id"], "token": r["token"], "external_run_id": "run-78" }));
    assert!(why.contains("acknowledged with run 'run-77'"), "{why}");
    let why =
        fails(&app, "external_acknowledge", json!({ "request_id": r["id"], "token": "wrong", "external_run_id": "run-77" }));
    assert!(why.contains("not held with this token"), "{why}");

    // The report is uploaded for the request, then cited.
    let doc = run(
        &app,
        "document_add",
        json!({ "request_id": r["id"], "token": r["token"], "name": "report.md",
        "content_base64": base64::engine::general_purpose::STANDARD.encode("40 of 40") }),
    );
    let answer = submit(&app, &r, envelope(&r, "proven", json!([{ "role": "report", "document_id": doc["id"] }])));
    assert_eq!(answer["accepted"], true, "{answer}");
    assert_eq!(answer["request"]["status"], "completed");
    let now = item(&app, &id);
    assert_eq!(now["status"], "completed");
    assert_eq!(now["variables"]["batch"]["outcome"], "proven");
    assert_eq!(now["variables"]["batch"]["external_run_id"], "run-77");
    assert_eq!(now["variables"]["batch"]["data"]["passed"], 40);
    // The same answer once more gets the same receipt; another one is refused.
    let again = submit(&app, &r, envelope(&r, "proven", json!([{ "role": "report", "document_id": doc["id"] }])));
    assert_eq!(again["duplicate"], true);
    assert_eq!(again["request"], answer["request"]);
    let why = fails(
        &app,
        "external_submit",
        json!({ "request_id": r["id"], "token": r["token"], "operation_id": r["operation_id"],
        "result": envelope(&r, "partial", json!([])) }),
    );
    assert!(why.contains("already has a different result"), "{why}");
}

#[test]
fn results_that_break_the_contract_leave_the_request_waiting() {
    let (app, _, id) = setup();
    let r = claim(&app, "b");
    let other = run(&app, "document_add", json!({ "item_id": id, "name": "old.md", "text": "from before" }));
    for (result, expected) in [
        (envelope(&r, "proven", json!([])), "requires evidence of the role 'report'"),
        (envelope(&r, "proven", json!([{ "role": "report", "document_id": other["id"] }])), "was not uploaded for this attempt"),
        (envelope(&r, "done", json!([])), "not one of the declared outcomes"),
        (json!({ "tracegate_result": 1, "operation_id": "op_x", "outcome": "partial" }), "answers operation 'op_x'"),
    ] {
        let answer = submit(&app, &r, result);
        assert_eq!(answer["accepted"], false);
        assert!(answer["problem"].as_str().unwrap().contains(expected), "{expected}: {answer}");
        assert_eq!(answer["request"]["status"], "claimed");
        assert_eq!(current(&app, &id), ["batch"]);
    }
    // A result before the acknowledgement is fine, and says which run it came from.
    let answer = run(
        &app,
        "external_submit",
        json!({ "request_id": r["id"], "token": r["token"], "operation_id": r["operation_id"],
        "external_run_id": "late-ack", "result": envelope(&r, "partial", json!([])) }),
    );
    assert_eq!(answer["accepted"], true);
    assert_eq!(answer["request"]["external_run_id"], "late-ack");
    assert_eq!(current(&app, &id), ["review"]);
}

/// Rework enters the state again: a new request with a new operation. What answers the old one
/// cannot move the new one.
#[test]
fn each_entry_of_the_state_has_its_own_request_and_answers_do_not_cross() {
    let (app, _, id) = setup();
    let first = claim(&app, "b");
    submit(&app, &first, envelope(&first, "partial", json!([])));
    run(&app, "state_close", json!({ "item_id": id, "actor": "ana" }));
    run(&app, "state_close", json!({ "item_id": id, "outcome": "again", "actor": "ana" }));
    let requests = run(&app, "external_list", json!({ "item_id": id }))["requests"].clone();
    assert_eq!(requests.as_array().unwrap().len(), 2);
    let second = claim(&app, "b");
    assert_ne!(second["operation_id"], first["operation_id"]);
    assert_ne!(second["visit_id"], first["visit_id"]);
    // The first request's answer, sent with the second request's id, is refused.
    let why = fails(
        &app,
        "external_submit",
        json!({ "request_id": second["id"], "token": second["token"],
        "operation_id": first["operation_id"], "result": envelope(&first, "partial", json!([])) }),
    );
    assert!(why.contains("belongs elsewhere"), "{why}");
    // With the second id and operation but the first's token: not held.
    let answer = run(
        &app,
        "external_submit",
        json!({ "request_id": second["id"], "token": first["token"],
        "operation_id": second["operation_id"], "result": envelope(&second, "partial", json!([])) }),
    );
    assert_eq!(answer["accepted"], false);
    assert_eq!(current(&app, &id), ["batch"]);
    // An envelope naming the other operation is refused by the contract check.
    let answer = submit(&app, &second, envelope(&first, "partial", json!([])));
    assert_eq!(answer["accepted"], false);
    assert_eq!(current(&app, &id), ["batch"]);
    submit(&app, &second, envelope(&second, "investigation_required", json!([])));
    assert_eq!(current(&app, &id), ["review"]);
    assert_eq!(item(&app, &id)["variables"]["batch"]["outcome"], "investigation_required");
}

#[test]
fn a_state_that_ends_withdraws_its_request_and_a_late_answer_is_only_recorded() {
    let (app, p, id) = setup();
    // Nobody took it: withdrawn, nothing to stop.
    run(&app, "state_close", json!({ "item_id": id, "actor": "ana" }));
    let r = run(&app, "external_list", json!({ "item_id": id }))["requests"][0].clone();
    assert_eq!(r["status"], "withdrawn");
    assert!(claim(&app, "b").is_null());

    // Taken and running: the responder is asked to cancel, and confirms.
    let other =
        run(&app, "item_create", json!({ "process_id": p["id"], "name": "b2", "variables": { "suite": "s", "rounds": [] } }));
    let oid = other["id"].as_str().unwrap();
    let r = claim(&app, "b");
    run(&app, "external_acknowledge", json!({ "request_id": r["id"], "token": r["token"], "external_run_id": "run-9" }));
    // A person may close it, but cannot write its result by hand.
    let why =
        fails(&app, "state_close", json!({ "item_id": oid, "actor": "ana", "variables": { "batch": { "outcome": "proven" } } }));
    assert!(why.contains("reports its result under its contract"), "{why}");
    run(&app, "state_close", json!({ "item_id": oid, "actor": "ana" }));
    let now = run(&app, "external_get", json!({ "request_id": r["id"] }));
    assert_eq!(now["status"], "cancel_requested");
    assert!(now["cancel_reason"].as_str().unwrap().contains("closed by hand by ana"), "{now}");
    let ack =
        run(&app, "external_acknowledge", json!({ "request_id": r["id"], "token": r["token"], "external_run_id": "run-9" }));
    assert_eq!(ack["cancel"], true, "the responder learns it should stop");
    // Its result arrives anyway: kept, not used.
    let late = submit(&app, &r, envelope(&r, "partial", json!([])));
    assert_eq!((late["accepted"].as_bool(), late["recorded"].as_bool()), (Some(false), Some(true)), "{late}");
    assert_eq!(late["request"]["late_result"]["result"]["outcome"], "partial");
    assert!(item(&app, oid)["variables"].get("batch").is_none());
    let done = run(&app, "external_cancelled", json!({ "request_id": r["id"], "token": r["token"], "note": "run-9 killed" }));
    assert_eq!(done["request"]["status"], "cancelled");
    assert!(done["request"]["cancelled_at"].is_string());
}

#[test]
fn a_person_cancels_a_request_and_the_state_waits_to_be_closed() {
    let (app, _, id) = setup();
    let r = claim(&app, "b");
    let why = fails(&app, "external_cancel", json!({ "request_id": r["id"], "actor": "", "reason": "x" }));
    assert!(why.contains("actor and reason"), "{why}");
    let now = run(&app, "external_cancel", json!({ "request_id": r["id"], "actor": "ana", "reason": "wrong suite" }));
    assert_eq!(now["status"], "cancel_requested");
    assert_eq!(current(&app, &id), ["batch"]);
    let tracking = &item(&app, &id)["tracking"];
    assert_eq!(tracking["actions"][0]["performer"], "person");
    assert!(tracking["actions"][0]["problem"].as_str().unwrap().contains("wrong suite"), "{tracking}");
    // Deleting the item would lose the record of a run outside that may still go on.
    let why = fails(&app, "item_delete", json!({ "item_id": id }));
    assert!(why.contains("a responder still holds"), "{why}");
    run(&app, "external_cancelled", json!({ "request_id": r["id"], "token": r["token"] }));
    run(&app, "state_close", json!({ "item_id": id, "actor": "ana" }));
    run(&app, "item_delete", json!({ "item_id": id }));
}

/// A responder took the request and was never heard of again: did it start a run outside? It
/// asks again under the same name and gets the same request back, to look the operation up;
/// otherwise a person decides.
#[test]
fn a_request_taken_but_never_acknowledged_is_settled_by_a_person() {
    let (app, _, id) = setup();
    let r = claim(&app, "b");
    // The same responder, restarted, is given the same request back, and nobody else is.
    let again = claim(&app, "b");
    assert_eq!((again["id"].as_str(), again["claimed_again"].as_bool()), (r["id"].as_str(), Some(true)));
    assert_eq!(again["token"], r["token"]);
    assert!(claim(&app, "c").is_null());
    // It can be found by its operation id.
    let found = run(&app, "external_list", json!({ "operation_id": r["operation_id"] }))["requests"].clone();
    assert_eq!(found[0]["id"], r["id"]);
    // Nothing was started: it gives it back.
    run(&app, "external_release", json!({ "request_id": r["id"], "token": r["token"], "reason": "queue full" }));
    let r = claim(&app, "c");
    assert_eq!(r["operation_id"], found[0]["operation_id"], "the same operation");

    // "c" vanishes. A person looks outside, finds no run for the operation, and hands it out again.
    let get = run(&app, "external_get", json!({ "request_id": r["id"] }));
    assert_eq!(get["recovery_actions"], json!(["confirm", "retry", "block"]));
    let proof = run(&app, "document_add", json!({ "item_id": id, "name": "lookup.txt", "text": "no run for the operation" }));
    let ask = |prior: Option<bool>| {
        json!({ "request_id": r["id"], "operation_id": r["operation_id"], "action": "retry", "actor": "ana",
        "reason": "c is decommissioned; the batch system has no run for this operation",
        "evidence": [{ "role": "lookup", "document_id": proof["id"] }], "prior_finished": prior })
    };
    let why = fails(&app, "external_reconcile", ask(None));
    assert!(why.contains("prior_finished"), "{why}");
    run(&app, "external_reconcile", ask(Some(true)));
    // "c" comes back with its old token: it no longer holds the request.
    let late = submit(&app, &r, envelope(&r, "partial", json!([])));
    assert_eq!(late["accepted"], false);
    let d = claim(&app, "d");
    assert_eq!(d["operation_id"], r["operation_id"]);
    assert_eq!(d["recovery"], "retry_authorized");
    // "d" vanishes too, after starting the run; a person confirms its result from outside.
    run(&app, "external_acknowledge", json!({ "request_id": d["id"], "token": d["token"], "external_run_id": "run-d" }));
    let report = run(&app, "document_add", json!({ "item_id": id, "name": "report.md", "text": "all good" }));
    let result = envelope(&d, "proven", json!([{ "role": "report", "document_id": report["id"] }]));
    let why = fails(
        &app,
        "external_reconcile",
        json!({ "request_id": d["id"], "operation_id": d["operation_id"], "action": "confirm",
        "actor": "ana", "reason": "seen in the batch system", "evidence": [], "result": result }),
    );
    assert!(why.contains("needs evidence"), "{why}");
    let settled = run(
        &app,
        "external_reconcile",
        json!({ "request_id": d["id"], "operation_id": d["operation_id"], "action": "confirm",
        "actor": "ana", "reason": "seen in the batch system", "evidence": [{ "role": "report", "document_id": report["id"] }], "result": result }),
    );
    assert_eq!((settled["status"].as_str(), settled["recovery"].as_str()), (Some("completed"), Some("confirmed")));
    assert_eq!(settled["recoveries"].as_array().unwrap().len(), 2);
    assert_eq!(item(&app, &id)["status"], "completed");
    assert_eq!(item(&app, &id)["variables"]["batch"]["confirmed_by"], "ana");
    // "d" reports at last: the request is settled.
    let why = fails(
        &app,
        "external_submit",
        json!({ "request_id": d["id"], "token": d["token"], "operation_id": d["operation_id"],
        "result": envelope(&d, "partial", json!([])) }),
    );
    assert!(why.contains("already has a different result"), "{why}");
}

#[test]
fn external_actions_are_checked_and_kept_through_every_format() {
    let app = App::temporary().unwrap();
    for (bad, why) in [
        ("{ type: batch }", "result"),
        ("{ type: batch, result: { version: 1, outcomes: { ok: { exit_codes: [0] } } } }", "exit code"),
        ("{ type: '', result: { version: 1, outcomes: { ok: {} } } }", "needs a type"),
    ] {
        let source = format!("name: Bad\nnodes:\n  - {{ id: a, kind: \"bpmn:task\", data: {{ external: {bad} }} }}\n");
        let error = fails(&app, "process_create", json!({ "source": source }));
        assert!(error.contains(why), "{bad}: {error}");
    }
    let both = "name: Bad\nnodes:\n  - { id: a, kind: \"bpmn:task\", run: { command: x }, data: { external: { type: b, result: { version: 1, outcomes: { ok: {} } } } } }\n";
    assert!(fails(&app, "process_create", json!({ "source": both })).contains("external"));
    let p = run(&app, "process_create", json!({ "source": BATCH }));
    let original =
        p["graph"]["nodes"].as_array().unwrap().iter().find(|n| n["id"] == "batch").unwrap()["data"]["external"].clone();
    assert_eq!(original["input"]["rounds"], "rounds");
    for format in ["yaml", "json", "bpmn"] {
        let exported = run(&app, "process_export", json!({ "process_id": p["id"], "format": format }));
        let back = run(&app, "process_create", json!({ "source": exported["source"], "name": format!("Back {format}") }));
        let node = back["graph"]["nodes"].as_array().unwrap().iter().find(|n| n["id"] == "batch").unwrap().clone();
        assert_eq!(node["data"]["external"], original, "{format}");
        assert_eq!(
            back["graph"]["nodes"].as_array().unwrap().iter().find(|n| n["id"] == "batch").unwrap()["performer"].as_str(),
            None
        );
    }
}

/// A pinned item's request names the snapshot; its result must name the same definitions.
#[test]
fn a_pinned_item_binds_its_request_to_its_definitions() {
    let (app, p, _) = setup();
    let pinned = run(
        &app,
        "item_create",
        json!({ "process_id": p["id"], "name": "pinned", "pin": true, "variables": { "suite": "s", "rounds": [] } }),
    );
    let digest = item(&app, pinned["id"].as_str().unwrap())["snapshot"]["digest"].clone();
    let requests = run(&app, "external_list", json!({ "item_id": pinned["id"] }))["requests"].clone();
    assert_eq!(requests[0]["definition_digest"], digest);
    let r = loop {
        let r = claim(&app, "b");
        if r["item_id"] == pinned["id"] {
            break r;
        }
        run(&app, "external_release", json!({ "request_id": r["id"], "token": r["token"] }));
        // The other item's request goes to the back: take it with another owner so it is out of the way.
        run(&app, "external_claim", json!({ "owner": "parked" }));
    };
    let answer = submit(&app, &r, envelope(&r, "partial", json!([])));
    assert!(answer["problem"].as_str().unwrap().contains("definition_digest"), "{answer}");
    let mut result = envelope(&r, "partial", json!([]));
    result["definition_digest"] = digest;
    assert_eq!(submit(&app, &r, result)["accepted"], true);
}
