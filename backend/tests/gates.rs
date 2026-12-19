//! Strict processes: mandatory actions leave receipts with what they were worked out from; a
//! replaced input makes its descendants stale, and nothing (a late result, a person closing a state
//! or picking a way out) moves the item past an obligation that is not met. Revalidation is explicit
//! and keeps the history.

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

const CONTRACT: &str = "{ version: 1, outcomes: { pass: { exit_codes: [0] }, fail: { exit_codes: [1] } } }";

/// Two independent branches, each with its own baseline, and a final join. Branch A has a check
/// and a verification that depends on it; the release after the join requires all three.
const RELEASE: &str = r#"
name: Release
nodes:
  - { id: start, kind: "bpmn:startEvent" }
  - { id: fork, kind: "bpmn:parallelGateway" }
  - id: check_a
    kind: "bpmn:task"
    run: { command: ./check a, allow_failure: true, result: CONTRACT }
    data: { mandatory: { accept: [pass], inputs: [baseline_a] } }
  - id: verify_a
    kind: "bpmn:task"
    run: { command: ./verify a, allow_failure: true, result: CONTRACT }
    data: { mandatory: { accept: [pass] }, requires: [check_a] }
  - id: check_b
    kind: "bpmn:task"
    run: { command: ./check b, allow_failure: true, result: CONTRACT }
    data: { mandatory: { accept: [pass], inputs: [baseline_b] } }
  - { id: join, kind: "bpmn:parallelGateway" }
  - { id: release, kind: "bpmn:task", trigger: manual, name: Release, data: { requires: [check_a, verify_a, check_b] } }
  - { id: end, kind: "bpmn:endEvent" }
edges:
  - { from: start, to: fork }
  - { from: fork, to: check_a }
  - { from: check_a, to: verify_a }
  - { from: verify_a, to: join }
  - { from: fork, to: check_b }
  - { from: check_b, to: join }
  - { from: join, to: release }
  - { from: release, to: end }
"#;

fn source(text: &str) -> String {
    text.replace("CONTRACT", CONTRACT)
}

fn setup() -> (App, String) {
    let app = App::temporary().unwrap();
    let p = run(&app, "process_create", json!({ "source": source(RELEASE) }));
    let item = run(
        &app,
        "item_create",
        json!({ "process_id": p["id"], "name": "r1", "variables": { "baseline_a": "a1", "baseline_b": "b1" } }),
    );
    assert!(item["snapshot_id"].is_string(), "a strict process pins its items: {item}");
    (app, item["id"].as_str().unwrap().to_string())
}

/// Claims the next queued job, which must be the one of `node`.
fn claim(app: &App, node: &str) -> Value {
    let job = run(app, "job_claim", json!({ "worker": "w", "capabilities": ["result_contract"] }))["job"].clone();
    assert_eq!(job["node"]["id"], node, "the next job should be the one of {node}: {job}");
    job
}

fn complete(app: &App, job: &Value, outcome: &str) -> Value {
    let code = if outcome == "pass" { 0 } else { 1 };
    run(
        app,
        "job_complete",
        json!({ "job_id": job["id"], "token": job["token"], "exit_code": code,
                "result": { "tracegate_result": 1, "operation_id": job["operation_id"], "attempt_id": job["attempt_id"],
                            "definition_digest": job["definition_digest"], "outcome": outcome, "data": {}, "evidence": [] } }),
    )
}

fn item(app: &App, id: &str) -> Value {
    run(app, "item_get", json!({ "item_id": id }))
}

fn states(app: &App, id: &str) -> Vec<(String, String)> {
    let tracking = item(app, id)["tracking"].clone();
    let mut out: Vec<(String, String)> = ["current", "pending"]
        .iter()
        .flat_map(|k| tracking[*k].as_array().cloned().unwrap_or_default())
        .collect::<Vec<_>>()
        .iter()
        .map(|v| (v["node_id"].as_str().unwrap().to_string(), v["status"].as_str().unwrap().to_string()))
        .collect();
    out.sort();
    out
}

fn gate(app: &App, id: &str, node: &str) -> Value {
    let gates = run(app, "item_gates", json!({ "item_id": id }));
    gates["gates"].as_array().unwrap().iter().find(|g| g["node_id"] == node).cloned().unwrap()
}

fn receipts(app: &App, id: &str, node: &str) -> Vec<Value> {
    let gates = run(app, "item_gates", json!({ "item_id": id }));
    gates["receipts"].as_array().unwrap().iter().filter(|r| r["node_id"] == node).cloned().collect()
}

fn statuses(app: &App, id: &str, node: &str) -> Vec<String> {
    receipts(app, id, node).iter().map(|r| r["status"].as_str().unwrap().to_string()).collect()
}

#[test]
fn a_replaced_baseline_makes_only_its_descendants_stale_and_nothing_but_fresh_proof_moves_on() {
    let (app, id) = setup();

    // Branch A proves itself; branch B's check is in flight when its baseline is replaced.
    let a = claim(&app, "check_a");
    complete(&app, &a, "pass");
    let b = claim(&app, "check_b");
    let v = claim(&app, "verify_a");
    complete(&app, &v, "pass");
    run(&app, "item_update", json!({ "item_id": id, "variables": { "baseline_b": "b2" } }));
    assert_eq!(gate(&app, &id, "check_a")["state"], "accepted", "branch A is not affected");
    assert_eq!(gate(&app, &id, "verify_a")["state"], "accepted");

    // The delayed result from the old baseline is kept, and does not unlock the join.
    complete(&app, &b, "pass");
    assert_eq!(statuses(&app, &id, "check_b"), ["stale"]);
    let held = gate(&app, &id, "check_b");
    assert_eq!(held["state"], "blocked", "{held}");
    assert!(held["blocked"][0].as_str().unwrap().contains("baseline_b"), "{held}");
    assert!(!states(&app, &id).iter().any(|(n, _)| n == "release"), "the join must not fire: {:?}", states(&app, &id));
    let manifest = &receipts(&app, &id, "check_b")[0]["manifest"];
    assert_eq!(manifest["inputs"][0]["name"], "baseline_b");
    assert_eq!(manifest["inputs"][0]["version"], 1);
    assert!(manifest["snapshot"].is_string(), "the definitions it ran under: {manifest}");

    // Neither looking again nor an unrelated edit moves the held state.
    run(&app, "item_advance", json!({ "item_id": id }));
    run(&app, "item_update", json!({ "item_id": id, "variables": { "note": "unrelated" } }));
    assert!(!states(&app, &id).iter().any(|(n, _)| n == "release"), "{:?}", states(&app, &id));
    assert_eq!(gate(&app, &id, "check_b")["state"], "blocked");

    // A person can neither close the held state nor pick its way out.
    let refused = fails(&app, "state_close", json!({ "item_id": id, "node_id": "check_b", "outcome": "join" }));
    assert!(refused.contains("Blocked by mandatory checks"), "{refused}");

    // Revalidation runs it on the current baseline; the stale receipt stays as history.
    let refused = fails(&app, "item_revalidate", json!({ "item_id": id, "node_id": "check_b", "reason": "" }));
    assert!(refused.contains("reason"), "{refused}");
    run(&app, "item_revalidate", json!({ "item_id": id, "node_id": "check_b", "reason": "baseline b2", "actor": "ann" }));
    let b2 = claim(&app, "check_b");
    complete(&app, &b2, "pass");
    assert_eq!(statuses(&app, &id, "check_b"), ["stale", "current"]);
    assert_eq!(receipts(&app, &id, "check_b")[1]["manifest"]["inputs"][0]["version"], 2);
    assert_eq!(states(&app, &id), [("release".to_string(), "pending".to_string())], "the join fired");

    // Branch A's baseline is replaced: its check and the verification that depends on it become
    // stale; branch B's fresh proof stays current.
    run(&app, "item_update", json!({ "item_id": id, "variables": { "baseline_a": "a2" } }));
    assert_eq!(statuses(&app, &id, "check_a"), ["stale"]);
    assert_eq!(statuses(&app, &id, "verify_a"), ["stale"]);
    assert!(receipts(&app, &id, "verify_a")[0]["cause"].as_str().unwrap().contains("check_a"));
    assert_eq!(statuses(&app, &id, "check_b"), ["stale", "current"]);
    assert_eq!(gate(&app, &id, "check_b")["state"], "accepted");

    // The release is held at start and at close.
    let refused = fails(&app, "state_start", json!({ "item_id": id, "node_id": "release" }));
    assert!(refused.contains("check_a") && refused.contains("stale"), "{refused}");

    // A revalidation run that a person closes ends there: it takes no way out of its own, and
    // proves nothing.
    run(&app, "item_revalidate", json!({ "item_id": id, "node_id": "check_a", "reason": "closed early" }));
    let verify_runs =
        |app: &App| run(app, "item_history", json!({ "item_id": id })).to_string().matches("\"node_id\":\"verify_a\"").count();
    let before = verify_runs(&app);
    run(&app, "state_close", json!({ "item_id": id, "node_id": "check_a", "outcome": "verify_a" }));
    assert_eq!(verify_runs(&app), before, "no second token");
    assert_eq!(gate(&app, &id, "check_a")["state"], "closed_without_result");

    // Revalidating only the check is not enough: the verification still rests on the old one.
    run(&app, "item_revalidate", json!({ "item_id": id, "node_id": "check_a", "reason": "baseline a2" }));
    complete(&app, &claim(&app, "check_a"), "pass");
    assert_eq!(statuses(&app, &id, "check_a"), ["stale", "current"]);
    let refused = fails(&app, "state_start", json!({ "item_id": id, "node_id": "release" }));
    assert!(refused.contains("verify_a"), "{refused}");
    assert_eq!(gate(&app, &id, "verify_a")["state"], "stale");

    // A revalidation that fails its check is no proof.
    run(&app, "item_revalidate", json!({ "item_id": id, "node_id": "verify_a", "reason": "after a2" }));
    complete(&app, &claim(&app, "verify_a"), "fail");
    assert_eq!(gate(&app, &id, "verify_a")["state"], "rejected");
    let refused = fails(&app, "state_start", json!({ "item_id": id, "node_id": "release" }));
    assert!(refused.contains("not one of its accepted outcomes"), "{refused}");

    run(&app, "item_revalidate", json!({ "item_id": id, "node_id": "verify_a", "reason": "flake" }));
    complete(&app, &claim(&app, "verify_a"), "pass");
    assert_eq!(statuses(&app, &id, "verify_a"), ["stale", "superseded", "current"]);
    let upstream = &receipts(&app, &id, "verify_a")[2]["manifest"]["upstream"];
    assert_eq!(upstream, &json!([receipts(&app, &id, "check_a")[1]["id"]]), "it rests on the fresh check");

    // Now the release can start, close, and the item completes. Nothing was re-run by itself.
    run(&app, "state_start", json!({ "item_id": id, "node_id": "release" }));
    run(&app, "state_close", json!({ "item_id": id, "node_id": "release" }));
    assert_eq!(item(&app, &id)["status"], "completed");
    let jobs = run(&app, "job_list", json!({ "item_id": id }));
    assert_eq!(jobs["jobs"].as_array().unwrap().len(), 8, "three first runs and five asked for");

    // Receipts are kept: deleting the item archives it, and the records cannot be changed underneath.
    let gone = run(&app, "item_delete", json!({ "item_id": id }));
    assert_eq!(gone["archived"], json!(id), "{gone}");
    let conn = app.db.lock().unwrap();
    let err = conn.execute("DELETE FROM receipts", []).unwrap_err().to_string();
    assert!(err.contains("never deleted"), "{err}");
    let err = conn.execute("UPDATE receipts SET outcome = 'pass' WHERE status = 'stale'", []).unwrap_err().to_string();
    assert!(err.contains("only moves on"), "{err}");
    let err = conn.execute("UPDATE receipts SET status = 'current' WHERE status = 'stale'", []).unwrap_err().to_string();
    assert!(err.contains("only moves on"), "{err}");
    let n: i64 = conn.query_row("SELECT COUNT(*) FROM receipts WHERE item_id = ?1", [&id], |r| r.get(0)).unwrap();
    assert_eq!(n, 7, "check_a 2, verify_a 3, check_b 2; the release and the run closed by a person leave none");
}

/// A mandatory check, then a choice. A person closing the check, or picking the way out of the
/// choice, substitutes for nothing.
const CHOICE: &str = r#"
name: Choice
nodes:
  - { id: start, kind: "bpmn:startEvent" }
  - id: check
    kind: "bpmn:task"
    run: { command: ./check, allow_failure: true, result: CONTRACT }
    data: { mandatory: { accept: [pass], inputs: [baseline] } }
  - { id: route, kind: "bpmn:exclusiveGateway", name: Route }
  - { id: ship, kind: "bpmn:task", trigger: manual, name: Ship, data: { requires: [check] } }
  - { id: note, kind: "bpmn:task", trigger: manual, name: Note }
  - { id: end, kind: "bpmn:endEvent" }
  - { id: noted, kind: "bpmn:endEvent", name: Noted }
edges:
  - { from: start, to: check }
  - { from: check, to: route }
  - { id: to_ship, from: route, to: ship, name: ship, condition: "check.outcome = 'pass'" }
  - { id: to_note, from: route, to: note, name: note }
  - { from: ship, to: end }
  - { from: note, to: noted }
"#;

#[test]
fn closing_by_hand_and_picking_the_way_prove_nothing() {
    let app = App::temporary().unwrap();
    let p = run(&app, "process_create", json!({ "source": source(CHOICE) }));
    let id = run(&app, "item_create", json!({ "process_id": p["id"], "name": "c", "variables": { "baseline": 1 } }))["id"]
        .as_str()
        .unwrap()
        .to_string();

    // The check is closed by hand (it cannot be given a made-up result), and the way to "ship"
    // is picked by hand.
    let refused = fails(
        &app,
        "state_close",
        json!({ "item_id": id, "node_id": "check", "variables": { "check": { "outcome": "pass", "ok": true } } }),
    );
    assert!(refused.contains("under its contract"), "{refused}");
    run(&app, "state_close", json!({ "item_id": id, "node_id": "check" }));
    assert!(receipts(&app, &id, "check").is_empty(), "closing by hand leaves no receipt");
    let at = states(&app, &id);
    if at.iter().any(|(n, _)| n == "route") {
        run(&app, "state_close", json!({ "item_id": id, "node_id": "route", "outcome": "ship" }));
    }
    assert_eq!(states(&app, &id), [("ship".to_string(), "pending".to_string())]);
    let held = gate(&app, &id, "ship");
    assert_eq!(held["state"], "blocked", "{held}");
    let refused = fails(&app, "state_start", json!({ "item_id": id, "node_id": "ship" }));
    assert!(refused.contains("'check'") || refused.contains("check"), "{refused}");
    assert_eq!(gate(&app, &id, "check")["state"], "closed_without_result");

    // Only fresh proof releases it, and the hand-closed run stays in the history.
    run(&app, "item_revalidate", json!({ "item_id": id, "node_id": "check", "reason": "was closed by hand" }));
    complete(&app, &claim(&app, "check"), "pass");
    assert_eq!(states(&app, &id), [("ship".to_string(), "pending".to_string())], "a person starts it");
    run(&app, "state_start", json!({ "item_id": id, "node_id": "ship" }));
    run(&app, "state_close", json!({ "item_id": id, "node_id": "ship" }));
    assert_eq!(item(&app, &id)["status"], "completed");
    let history = run(&app, "item_history", json!({ "item_id": id }));
    let text = history.to_string();
    assert!(text.contains("by_hand"), "the hand-closed run is kept");
}

#[test]
fn the_end_of_the_route_will_not_take_a_hand_closed_or_stale_mandatory_action() {
    let app = App::temporary().unwrap();
    let p = run(&app, "process_create", json!({ "source": source(CHOICE) }));
    let id = run(&app, "item_create", json!({ "process_id": p["id"], "name": "c", "variables": { "baseline": 1 } }))["id"]
        .as_str()
        .unwrap()
        .to_string();
    // Closed by hand, then the other way: the end of that route is held.
    run(&app, "state_close", json!({ "item_id": id, "node_id": "check" }));
    if states(&app, &id).iter().any(|(n, _)| n == "route") {
        run(&app, "state_close", json!({ "item_id": id, "node_id": "route", "outcome": "note" }));
    }
    run(&app, "state_start", json!({ "item_id": id, "node_id": "note" })).to_string();
    run(&app, "state_close", json!({ "item_id": id, "node_id": "note" }));
    assert_ne!(item(&app, &id)["status"], "completed", "{}", run(&app, "item_history", json!({ "item_id": id })));
    assert_eq!(states(&app, &id), [("noted".to_string(), "pending".to_string())]);
    let gates = run(&app, "item_gates", json!({ "item_id": id }));
    assert!(gates.to_string().contains("closed by hand"), "{gates}");
    // Fresh proof releases the held end by itself.
    run(&app, "item_revalidate", json!({ "item_id": id, "node_id": "check", "reason": "closed by hand" }));
    complete(&app, &claim(&app, "check"), "pass");
    assert_eq!(item(&app, &id)["status"], "completed");

    // A real result that took the other way (a rejected outcome) may end there.
    let p2 = run(&app, "process_create", json!({ "source": source(CHOICE).replace("name: Choice", "name: Choice two") }));
    let id2 = run(&app, "item_create", json!({ "process_id": p2["id"], "name": "d", "variables": { "baseline": 1 } }))["id"]
        .as_str()
        .unwrap()
        .to_string();
    complete(&app, &claim(&app, "check"), "fail");
    assert_eq!(gate(&app, &id2, "check")["state"], "rejected");
    run(&app, "state_start", json!({ "item_id": id2, "node_id": "note" }));
    run(&app, "state_close", json!({ "item_id": id2, "node_id": "note" }));
    assert_eq!(item(&app, &id2)["status"], "completed");
}

#[test]
fn staleness_crosses_into_called_processes() {
    let app = App::temporary().unwrap();
    let child = format!(
        r#"
name: Deploy
nodes:
  - {{ id: start, kind: "bpmn:startEvent" }}
  - id: deploy
    kind: "bpmn:task"
    run: {{ command: ./deploy, allow_failure: true, result: {CONTRACT} }}
    data: {{ mandatory: {{ accept: [pass] }} }}
  - {{ id: confirm, kind: "bpmn:task", trigger: manual, name: Confirm }}
  - {{ id: end, kind: "bpmn:endEvent" }}
edges:
  - {{ from: start, to: deploy }}
  - {{ from: deploy, to: confirm }}
  - {{ from: confirm, to: end }}
"#
    );
    run(&app, "process_create", json!({ "source": child }));
    let parent = r#"
name: Ship
nodes:
  - { id: start, kind: "bpmn:startEvent" }
  - id: build
    kind: "bpmn:task"
    run: { command: ./build, allow_failure: true, result: CONTRACT }
    data: { mandatory: { accept: [pass], inputs: [revision] } }
  - { id: call, kind: "bpmn:callActivity", name: Deploy, data: { called_process: Deploy, requires: [build] } }
  - { id: end, kind: "bpmn:endEvent" }
edges:
  - { from: start, to: build }
  - { from: build, to: call }
  - { from: call, to: end }
"#;
    let p = run(&app, "process_create", json!({ "source": source(parent) }));
    let id = run(&app, "item_create", json!({ "process_id": p["id"], "name": "s", "variables": { "revision": "r1" } }))["id"]
        .as_str()
        .unwrap()
        .to_string();
    complete(&app, &claim(&app, "build"), "pass");
    complete(&app, &claim(&app, "deploy"), "pass");
    let children = run(&app, "item_list", json!({}))["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["parent_item_id"] == json!(id))
        .cloned()
        .unwrap();
    let child_id = children["id"].as_str().unwrap();
    assert_eq!(statuses(&app, child_id, "deploy"), ["current"]);

    // The parent's revision is replaced: its build is stale, and so is the deploy the child ran on it.
    run(&app, "item_update", json!({ "item_id": id, "variables": { "revision": "r2" } }));
    assert_eq!(statuses(&app, &id, "build"), ["stale"]);
    assert_eq!(statuses(&app, child_id, "deploy"), ["stale"]);
    // The child cannot reach its end on a stale deploy.
    run(&app, "state_start", json!({ "item_id": child_id, "node_id": "confirm" })).to_string();
    run(&app, "state_close", json!({ "item_id": child_id, "node_id": "confirm" }));
    assert_ne!(item(&app, child_id)["status"], "completed");
    assert_eq!(item(&app, &id)["status"], "in_progress");
    assert_eq!(states(&app, child_id), [("end".to_string(), "pending".to_string())], "its end is held");

    // Revalidating the deploy before the build gives a deploy that is stale from the start.
    run(&app, "item_revalidate", json!({ "item_id": child_id, "node_id": "deploy", "reason": "too early" }));
    complete(&app, &claim(&app, "deploy"), "pass");
    assert_eq!(statuses(&app, child_id, "deploy"), ["stale", "stale"]);
    assert_ne!(item(&app, child_id)["status"], "completed");

    // The build first, then the deploy: the deploy rests on the new build, and the held end of the
    // child goes on by itself, then the parent's.
    run(&app, "item_revalidate", json!({ "item_id": id, "node_id": "build", "reason": "revision r2" }));
    complete(&app, &claim(&app, "build"), "pass");
    run(&app, "item_revalidate", json!({ "item_id": child_id, "node_id": "deploy", "reason": "on build r2" }));
    complete(&app, &claim(&app, "deploy"), "pass");
    assert_eq!(statuses(&app, child_id, "deploy"), ["stale", "stale", "current"]);
    let build = receipts(&app, &id, "build")[1]["id"].clone();
    assert_eq!(receipts(&app, child_id, "deploy")[2]["manifest"]["upstream"], json!([build]));
    assert_eq!(item(&app, child_id)["status"], "completed");
    assert_eq!(item(&app, &id)["status"], "completed");
}

/// A check, then a deploy that rests on it.
const DEPLOY: &str = r#"
name: Deploy flow
nodes:
  - { id: start, kind: "bpmn:startEvent" }
  - id: check
    kind: "bpmn:task"
    run: { command: ./check, allow_failure: true, result: CONTRACT }
    data: { mandatory: { accept: [pass], inputs: [baseline] } }
  - id: deploy
    kind: "bpmn:task"
    run: { command: ./deploy, protected: true, result: CONTRACT }
    data: { mandatory: { accept: [pass] }, requires: [check] }
  - { id: end, kind: "bpmn:endEvent" }
edges:
  - { from: start, to: check }
  - { from: check, to: deploy }
  - { from: deploy, to: end }
"#;

#[test]
fn work_queued_on_proof_that_went_stale_is_not_handed_out() {
    let app = App::temporary().unwrap();
    let p = run(&app, "process_create", json!({ "source": source(DEPLOY) }));
    let id = run(&app, "item_create", json!({ "process_id": p["id"], "name": "d", "variables": { "baseline": 1 } }))["id"]
        .as_str()
        .unwrap()
        .to_string();
    complete(&app, &claim(&app, "check"), "pass");
    // The deploy is queued; then the baseline is replaced before any worker takes it.
    run(&app, "item_update", json!({ "item_id": id, "variables": { "baseline": 2 } }));
    let none = run(&app, "job_claim", json!({ "worker": "w", "capabilities": ["result_contract", "protected"] }));
    assert!(none["job"].is_null(), "the deploy must not be handed out on a stale check: {none}");
    let jobs = run(&app, "job_list", json!({ "item_id": id }));
    let deploy = jobs["jobs"].as_array().unwrap().iter().find(|j| j["node_id"] == "deploy").unwrap().clone();
    assert_eq!(deploy["status"], "cancelled", "{deploy}");
    assert_eq!(gate(&app, &id, "deploy")["state"], "blocked");

    // Neither a person closing it, nor revalidating it before what it rests on, gets it through.
    let refused = fails(&app, "state_close", json!({ "item_id": id, "node_id": "deploy" }));
    assert!(refused.contains("Blocked") || refused.contains("protected"), "{refused}");
    let refused = fails(&app, "item_revalidate", json!({ "item_id": id, "node_id": "deploy", "reason": "now" }));
    assert!(refused.contains("Revalidate that first"), "{refused}");

    // The check, then the deploy: each explicitly. Nothing replays by itself.
    run(&app, "item_revalidate", json!({ "item_id": id, "node_id": "check", "reason": "baseline 2" }));
    complete(&app, &claim(&app, "check"), "pass");
    let none = run(&app, "job_claim", json!({ "worker": "w", "capabilities": ["result_contract", "protected"] }));
    assert!(none["job"].is_null(), "{none}");
    run(&app, "item_revalidate", json!({ "item_id": id, "node_id": "deploy", "reason": "check passed on 2" }));
    let refused = fails(&app, "item_revalidate", json!({ "item_id": id, "node_id": "deploy", "reason": "twice" }));
    assert!(refused.contains("still running"), "{refused}");
    let job = run(&app, "job_claim", json!({ "worker": "w", "capabilities": ["result_contract", "protected"] }))["job"].clone();
    assert_eq!(job["node"]["id"], "deploy");
    complete(&app, &job, "pass");
    assert_eq!(item(&app, &id)["status"], "completed");
}

#[test]
fn same_inputs_give_the_same_fingerprint() {
    let app = App::temporary().unwrap();
    let p = run(&app, "process_create", json!({ "source": source(CHOICE) }));
    let mut ids = Vec::new();
    for (name, baseline) in [("one", 1), ("two", 1), ("three", 2)] {
        let id = run(&app, "item_create", json!({ "process_id": p["id"], "name": name, "variables": { "baseline": baseline } }))
            ["id"]
            .as_str()
            .unwrap()
            .to_string();
        complete(&app, &claim(&app, "check"), "pass");
        ids.push(id);
    }
    let print = |id: &str| receipts(&app, id, "check")[0]["fingerprint"].as_str().unwrap().to_string();
    assert_eq!(print(&ids[0]), print(&ids[1]));
    assert_ne!(print(&ids[0]), print(&ids[2]));
}

/// The ways a person, an event or a sub-process can end a mandatory action without its result.
#[test]
fn no_other_way_around_the_proof_reaches_the_end() {
    let app = App::temporary().unwrap();
    let strict = |name: &str, body: &str| {
        let text = format!("name: {name}\nnodes:\n  - {{ id: start, kind: \"bpmn:startEvent\" }}\n{body}");
        run(&app, "process_create", json!({ "source": source(&text) }))
    };
    let check = "run: { command: ./check, allow_failure: true, result: CONTRACT }, data: { mandatory: { accept: [pass] } }";
    let start =
        |p: &Value| run(&app, "item_create", json!({ "process_id": p["id"], "name": "x" }))["id"].as_str().unwrap().to_string();
    let held = |id: &str| {
        let view = item(&app, id);
        assert_ne!(view["status"], "completed", "{}", view["tracking"]);
        let gates = run(&app, "item_gates", json!({ "item_id": id }));
        assert!(!gates["held"].as_array().unwrap().is_empty(), "{gates}");
        gates["held"][0]["why"].to_string()
    };

    // A sub-process closed by hand around the running action.
    let p = strict(
        "Boxed",
        &format!(
            "  - {{ id: box, kind: \"bpmn:subProcess\", name: Box }}\n  - {{ id: s0, kind: \"bpmn:startEvent\", parent: box }}\n  - {{ id: inner, kind: \"bpmn:task\", parent: box, {check} }}\n  - {{ id: e0, kind: \"bpmn:endEvent\", parent: box }}\n  - {{ id: end, kind: \"bpmn:endEvent\" }}\nedges:\n  - {{ from: start, to: box }}\n  - {{ from: s0, to: inner }}\n  - {{ from: inner, to: e0 }}\n  - {{ from: box, to: end }}\n"
        ),
    );
    let id = start(&p);
    run(&app, "state_close", json!({ "item_id": id, "node_id": "box" }));
    assert!(held(&id).contains("without a result"));
    assert_eq!(gate(&app, &id, "inner")["state"], "cancelled");

    // Its boundary event fired by hand.
    let p = strict(
        "Bounded",
        &format!(
            "  - {{ id: work, kind: \"bpmn:task\", {check} }}\n  - {{ id: late, kind: \"bpmn:boundaryEvent\", attached_to: work, data: {{ event_type: timer, duration: 1h }} }}\n  - {{ id: end, kind: \"bpmn:endEvent\" }}\n  - {{ id: gave_up, kind: \"bpmn:endEvent\" }}\nedges:\n  - {{ from: start, to: work }}\n  - {{ from: work, to: end }}\n  - {{ from: late, to: gave_up }}\n"
        ),
    );
    let id = start(&p);
    run(&app, "state_close", json!({ "item_id": id, "node_id": "work", "outcome": "late" }));
    assert!(held(&id).contains("'work'"));

    // A call closed by hand while the called item has not proven its part.
    run(
        &app,
        "process_create",
        json!({ "source": source(&format!("name: Callee\nnodes:\n  - {{ id: start, kind: \"bpmn:startEvent\" }}\n  - {{ id: c, kind: \"bpmn:task\", {check} }}\n  - {{ id: end, kind: \"bpmn:endEvent\" }}\nedges:\n  - {{ from: start, to: c }}\n  - {{ from: c, to: end }}\n")) }),
    );
    let p = strict(
        "Caller",
        &format!(
            "  - {{ id: own, kind: \"bpmn:task\", {check} }}\n  - {{ id: call, kind: \"bpmn:callActivity\", data: {{ called_process: Callee }} }}\n  - {{ id: end, kind: \"bpmn:endEvent\" }}\nedges:\n  - {{ from: start, to: own }}\n  - {{ from: own, to: call }}\n  - {{ from: call, to: end }}\n"
        ),
    );
    let id = start(&p);
    complete(&app, &claim(&app, "own"), "pass");
    run(&app, "state_close", json!({ "item_id": id, "node_id": "call" }));
    assert!(held(&id).contains("did not reach its end"));

    // A terminate end that would cut off an open mandatory action.
    let p = strict(
        "Cut",
        &format!(
            "  - {{ id: fork, kind: \"bpmn:parallelGateway\" }}\n  - {{ id: work, kind: \"bpmn:task\", {check} }}\n  - {{ id: stop, kind: \"bpmn:endEvent\", data: {{ event_type: terminate }} }}\n  - {{ id: end, kind: \"bpmn:endEvent\" }}\nedges:\n  - {{ from: start, to: fork }}\n  - {{ from: fork, to: work }}\n  - {{ from: fork, to: stop }}\n  - {{ from: work, to: end }}\n"
        ),
    );
    let id = start(&p);
    assert!(held(&id).contains("cut it off"));
    // When the action has proven itself, the terminate end goes on by itself.
    complete(&app, &claim(&app, "work"), "pass");
    assert_eq!(item(&app, &id)["status"], "completed");
}

#[test]
fn incomplete_declarations_are_refused_when_authored() {
    let app = App::temporary().unwrap();
    let base = |node: &str| {
        format!(
            "name: Bad\nnodes:\n  - {{ id: start, kind: \"bpmn:startEvent\" }}\n{node}\n  - {{ id: end, kind: \"bpmn:endEvent\" }}\nedges:\n  - {{ from: start, to: x }}\n  - {{ from: x, to: end }}\n"
        )
    };
    let cases = [
        ("  - { id: x, kind: \"bpmn:task\", trigger: manual, data: { mandatory: { accept: [ok] } } }", "runs no command"),
        (
            "  - { id: x, kind: \"bpmn:task\", run: { command: ./x, result: CONTRACT }, data: { mandatory: { accept: [pass] }, loop: { condition: \"false\" } } }",
            "runs several times",
        ),
        ("  - { id: x, kind: \"bpmn:task\", run: { command: ./x }, data: { mandatory: { accept: [ok] } } }", "result contract"),
        (
            "  - { id: x, kind: \"bpmn:task\", run: { command: ./x, result: CONTRACT }, data: { mandatory: { accept: [] } } }",
            "no accepted outcome",
        ),
        (
            "  - { id: x, kind: \"bpmn:task\", run: { command: ./x, result: CONTRACT }, data: { mandatory: { accept: [great] } } }",
            "does not declare",
        ),
        (
            "  - { id: x, kind: \"bpmn:task\", run: { command: ./x, result: CONTRACT }, data: { mandatory: { accept: [pass], when: 1 } } }",
            "cannot be read",
        ),
        ("  - { id: x, kind: \"bpmn:task\", trigger: manual, data: { requires: [start] } }", "not mandatory"),
        ("  - { id: x, kind: \"bpmn:task\", trigger: manual, data: { requires: [nowhere] } }", "does not exist"),
    ];
    for (node, expected) in cases {
        let refused = fails(&app, "process_create", json!({ "source": source(&base(node)) }));
        assert!(refused.contains(expected), "{node}: {refused}");
    }
    let cycle = source(
        r#"
name: Cycle
nodes:
  - { id: start, kind: "bpmn:startEvent" }
  - { id: x, kind: "bpmn:task", run: { command: ./x, result: CONTRACT }, data: { mandatory: { accept: [pass] }, requires: [y] } }
  - { id: y, kind: "bpmn:task", run: { command: ./y, result: CONTRACT }, data: { mandatory: { accept: [pass] }, requires: [x] } }
  - { id: end, kind: "bpmn:endEvent" }
edges:
  - { from: start, to: x }
  - { from: x, to: y }
  - { from: y, to: end }
"#,
    );
    assert!(fails(&app, "process_create", json!({ "source": cycle })).contains("require each other"));
    // A path that ends without an end event would end the item where no check is looked at.
    let dead_end = source(
        r#"
name: Dead end
nodes:
  - { id: start, kind: "bpmn:startEvent" }
  - { id: check, kind: "bpmn:task", run: { command: ./c, result: CONTRACT }, data: { mandatory: { accept: [pass] } } }
  - { id: choice, kind: "bpmn:exclusiveGateway" }
  - { id: note, kind: "bpmn:task", name: Just a note, trigger: manual }
  - { id: end, kind: "bpmn:endEvent" }
edges:
  - { from: start, to: choice }
  - { from: choice, to: check }
  - { from: choice, to: note }
  - { from: check, to: end }
"#,
    );
    assert!(fails(&app, "process_create", json!({ "source": dead_end })).contains("'Just a note' has no way out"));

    // A strict process always pins its items.
    let p = run(&app, "process_create", json!({ "source": source(RELEASE) }));
    let refused = fails(&app, "item_create", json!({ "process_id": p["id"], "name": "u", "pin": false }));
    assert!(refused.contains("pinned"), "{refused}");
    // A process with open unpinned items cannot become strict under them.
    let loose = run(
        &app,
        "process_create",
        json!({ "source": "name: Loose\nnodes:\n  - { id: start, kind: \"bpmn:startEvent\" }\n  - { id: t, kind: \"bpmn:task\", trigger: manual }\n  - { id: end, kind: \"bpmn:endEvent\" }\nedges:\n  - { from: start, to: t }\n  - { from: t, to: end }\n" }),
    );
    run(&app, "item_create", json!({ "process_id": loose["id"], "name": "open" }));
    let refused = fails(
        &app,
        "process_import",
        json!({ "process_id": loose["id"], "source": source("name: Loose\nnodes:\n  - { id: start, kind: \"bpmn:startEvent\" }\n  - { id: t, kind: \"bpmn:task\", run: { command: ./t, result: CONTRACT }, data: { mandatory: { accept: [pass] } } }\n  - { id: end, kind: \"bpmn:endEvent\" }\nedges:\n  - { from: start, to: t }\n  - { from: t, to: end }\n") }),
    );
    assert!(refused.contains("unpinned"), "{refused}");

    // And an ordinary process is untouched by any of this.
    let plain = run(
        &app,
        "process_create",
        json!({ "source": "name: Plain\nnodes:\n  - { id: start, kind: \"bpmn:startEvent\" }\n  - { id: t, kind: \"bpmn:task\", trigger: manual }\n  - { id: end, kind: \"bpmn:endEvent\" }\nedges:\n  - { from: start, to: t }\n  - { from: t, to: end }\n" }),
    );
    let i = run(&app, "item_create", json!({ "process_id": plain["id"], "name": "p" }));
    assert!(i["snapshot_id"].is_null());
    assert!(i.get("gates").is_none());
}

#[test]
fn steps_that_rightly_have_no_flow_out_are_allowed_in_a_strict_process() {
    let app = App::temporary().unwrap();
    // Steps of an ad-hoc sub-process and a link that jumps have no flow out, rightly.
    let adhoc = source(
        r#"
name: Ad hoc
nodes:
  - { id: start, kind: "bpmn:startEvent" }
  - { id: check, kind: "bpmn:task", run: { command: ./c, result: CONTRACT }, data: { mandatory: { accept: [pass] } } }
  - { id: tidy, kind: "bpmn:subProcess", data: { ad_hoc: true } }
  - { id: a, kind: "bpmn:task", trigger: manual, parent: tidy }
  - { id: b, kind: "bpmn:task", trigger: manual, parent: tidy }
  - { id: jump, kind: "bpmn:intermediateEvent", auto_complete: true, data: { event_type: link, link: away } }
  - { id: land, kind: "bpmn:intermediateEvent", data: { event_type: link, link: away } }
  - { id: end, kind: "bpmn:endEvent" }
edges:
  - { from: start, to: check }
  - { from: check, to: tidy }
  - { from: tidy, to: jump }
  - { from: land, to: end }
"#,
    );
    run(&app, "process_create", json!({ "source": adhoc }));
}
