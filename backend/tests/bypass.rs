//! Bypass of mandatory steps: off unless a step, its process or its project allows it, and never
//! where the project forbids it. Asked for with a reason (an agent may ask), confirmed by a person
//! typing the step's name, then approved, by the same person in a separate step or by another
//! person with a role. An approved bypass lets the run past the step, never makes it accepted, is
//! reported apart, and holds only while what it waived stays as it was.

#[path = "support/keys.rs"]
mod keys;
#[path = "support/soft_key.rs"]
mod soft_key;

use serde_json::{Value, json};
use soft_key::SoftKey;
use tracegate::db::App;

fn run(app: &App, op: &str, input: Value) -> Value {
    app.run(op, input.clone(), "cli").unwrap_or_else(|e| panic!("{op} {input} failed: {e}"))
}

fn by(app: &App, source: &'static str, op: &str, input: Value) -> Result<Value, String> {
    app.run(op, input, source).map_err(|e| format!("{}: {e}", e.code()))
}

fn fails(app: &App, op: &str, input: Value) -> String {
    match app.run(op, input.clone(), "cli") {
        Ok(v) => panic!("{op} {input} should have failed, gave {v}"),
        Err(e) => format!("{}: {e}", e.code()),
    }
}

const CONTRACT: &str = "{ version: 1, outcomes: { pass: { exit_codes: [0] }, fail: { exit_codes: [1] } } }";

/// A check, a verification that requires it, and a release after both.
const CHECKED: &str = r#"
name: Checked
nodes:
  - { id: start, kind: "bpmn:startEvent" }
  - id: check
    kind: "bpmn:task"
    name: Check the build
    run: { command: ./check, allow_failure: true, result: CONTRACT }
    data: { mandatory: { accept: [pass], inputs: [baseline] } }
  - id: verify
    kind: "bpmn:task"
    name: Verify
    run: { command: ./verify, allow_failure: true, result: CONTRACT }
    data: { mandatory: { accept: [pass] }, requires: [check] }
  - { id: end, kind: "bpmn:endEvent" }
edges:
  - { from: start, to: check }
  - { from: check, to: verify }
  - { from: verify, to: end }
"#;

fn source(text: &str) -> String {
    text.replace("CONTRACT", CONTRACT)
}

struct Run {
    app: App,
    process: String,
    project: String,
    item: String,
}

fn start(text: &str, vars: Value) -> Run {
    let app = App::temporary().unwrap();
    let p = run(&app, "process_create", json!({ "source": source(text) }));
    let item = run(&app, "item_create", json!({ "process_id": p["id"], "name": "r1", "variables": vars }));
    Run {
        process: p["id"].as_str().unwrap().into(),
        project: p["project_id"].as_str().unwrap().into(),
        item: item["id"].as_str().unwrap().into(),
        app,
    }
}

fn claim(app: &App, node: &str) -> Value {
    let job = run(app, "job_claim", json!({ "worker": "w", "capabilities": ["result_contract"] }))["job"].clone();
    assert_eq!(job["node"]["id"], node, "the next job should be the one of {node}: {job}");
    job
}

fn no_job(app: &App) {
    let job = run(app, "job_claim", json!({ "worker": "w", "capabilities": ["result_contract"] }))["job"].clone();
    assert!(job.is_null(), "no job should be handed out: {job}");
}

fn complete(app: &App, job: &Value, outcome: &str) {
    let code = if outcome == "pass" { 0 } else { 1 };
    run(
        app,
        "job_complete",
        json!({ "job_id": job["id"], "token": job["token"], "exit_code": code,
                "result": { "tracegate_result": 1, "operation_id": job["operation_id"], "attempt_id": job["attempt_id"],
                            "definition_digest": job["definition_digest"], "outcome": outcome, "data": {}, "evidence": [] } }),
    );
}

fn gate(r: &Run, node: &str) -> Value {
    let gates = run(&r.app, "item_gates", json!({ "item_id": r.item }));
    gates["gates"].as_array().unwrap().iter().find(|g| g["node_id"] == node).cloned().unwrap()
}

fn status(r: &Run) -> String {
    run(&r.app, "item_get", json!({ "item_id": r.item }))["status"].as_str().unwrap().to_string()
}

fn allow(r: &Run) {
    run(&r.app, "bypass_configure", json!({ "project_id": r.project, "bypass": "allowed", "actor": "ann" }));
}

fn request(r: &Run, node: &str, source: &'static str) -> String {
    let b = by(
        &r.app,
        source,
        "bypass_request",
        json!({ "item_id": r.item, "node_id": node, "reason": "the checker is down; checked by hand", "actor": "ann" }),
    )
    .unwrap();
    assert_eq!(b["state"], "requested", "{b}");
    b["id"].as_str().unwrap().to_string()
}

/// The check fails: the verification that requires it waits, blocked.
fn failed_check() -> Run {
    let r = start(CHECKED, json!({ "baseline": "b1" }));
    let c = claim(&r.app, "check");
    complete(&r.app, &c, "fail");
    no_job(&r.app);
    assert_eq!(gate(&r, "verify")["state"], "blocked");
    r
}

#[test]
fn bypass_is_off_unless_a_setting_allows_it_and_the_nearest_setting_wins() {
    let r = failed_check();
    let input = json!({ "item_id": r.item, "node_id": "check", "reason": "why not", "actor": "ann" });
    assert!(fails(&r.app, "bypass_request", input.clone()).contains("not allowed unless"), "off by default");

    allow(&r);
    // The process says no: it is nearer than the project.
    run(&r.app, "bypass_rule", json!({ "process_id": r.process, "allowed": false, "actor": "ann" }));
    assert!(fails(&r.app, "bypass_request", input.clone()).contains("the process does not allow it"));
    // The step says yes: nearer still.
    run(&r.app, "bypass_rule", json!({ "process_id": r.process, "node_id": "check", "allowed": true, "actor": "ann" }));
    let options = run(&r.app, "bypass_options", json!({ "item_id": r.item }));
    let step = options["holding"].as_array().unwrap().iter().find(|s| s["node_id"] == "check").unwrap().clone();
    assert_eq!(step["allowed"], true, "{options}");
    assert_eq!(step["setting"], "the step allows it");
    assert_eq!(step["kind"], "action");
    // The project forbids it: that wins over all.
    run(&r.app, "bypass_configure", json!({ "project_id": r.project, "bypass": "forbidden", "actor": "ann" }));
    assert!(fails(&r.app, "bypass_request", input.clone()).contains("forbids"));
    run(&r.app, "bypass_configure", json!({ "project_id": r.project, "bypass": "unset", "actor": "ann" }));
    // Unset again, the step's own setting decides.
    run(&r.app, "bypass_rule", json!({ "process_id": r.process, "node_id": "check", "allowed": null, "actor": "ann" }));
    assert!(fails(&r.app, "bypass_request", input.clone()).contains("the process does not allow it"));
    // Something that does not hold the run back is not bypassed.
    allow(&r);
    run(&r.app, "bypass_rule", json!({ "process_id": r.process, "allowed": null, "actor": "ann" }));
    assert!(
        fails(&r.app, "bypass_request", json!({ "item_id": r.item, "node_id": "verify", "reason": "x" }))
            .contains("does not hold")
    );
    // A reason is required.
    assert!(fails(&r.app, "bypass_request", json!({ "item_id": r.item, "node_id": "check", "reason": "  " })).contains("reason"));
}

#[test]
fn an_agent_asks_but_only_a_person_confirms_and_approves_and_the_step_is_bypassed_never_accepted() {
    let r = failed_check();
    allow(&r);
    // An agent may ask (over MCP or the chat).
    let id = request(&r, "check", "mcp");
    // It may not confirm, approve, refuse or withdraw: refused, not only hidden.
    for op in ["bypass_confirm", "bypass_approve", "bypass_refuse", "bypass_withdraw"] {
        let e = by(&r.app, "mcp", op, json!({ "bypass_id": id, "typed": "Check the build", "actor": "ann" })).unwrap_err();
        assert!(e.starts_with("forbidden"), "{op} by an agent: {e}");
        let e = by(&r.app, "chat", op, json!({ "bypass_id": id, "typed": "Check the build", "actor": "ann" })).unwrap_err();
        assert!(e.starts_with("forbidden"), "{op} by the chat: {e}");
    }
    // Nor change the settings or name people.
    let e = by(&r.app, "mcp", "bypass_configure", json!({ "project_id": r.project, "bypass": "allowed" })).unwrap_err();
    assert!(e.starts_with("forbidden"), "{e}");
    let e = by(&r.app, "mcp", "bypass_people", json!({ "name": "bot", "role": "owner" })).unwrap_err();
    assert!(e.starts_with("forbidden"), "{e}");
    // Any operation that is a person's is refused to an agent by the runtime itself, whatever
    // the operation does.
    let e = by(&r.app, "chat", "share_publish_now", json!({ "project_id": r.project })).unwrap_err();
    assert!(e.starts_with("forbidden") && e.contains("an agent cannot call it"), "{e}");

    // Not approved before it is confirmed; confirmed only with the step's name typed out.
    assert!(fails(&r.app, "bypass_approve", json!({ "bypass_id": id, "actor": "ann" })).contains("requested"));
    assert!(
        fails(&r.app, "bypass_confirm", json!({ "bypass_id": id, "typed": "check", "actor": "ann" }))
            .contains("'Check the build'")
    );
    assert!(fails(&r.app, "bypass_confirm", json!({ "bypass_id": id, "typed": "Check the build" })).contains("actor"));
    let confirmed = run(&r.app, "bypass_confirm", json!({ "bypass_id": id, "typed": "Check the build", "actor": "Ann" }));
    assert_eq!(confirmed["state"], "confirmed");
    // Still waiting: a confirmed request is not approved.
    no_job(&r.app);
    assert_eq!(gate(&r, "verify")["state"], "blocked");
    // Same person: the one who confirmed approves (names compared without case or extra spaces).
    assert!(fails(&r.app, "bypass_approve", json!({ "bypass_id": id, "actor": "bob" })).contains("who confirmed"));
    // Approving lets the run go on: not while a person has paused it.
    run(&r.app, "item_pause", json!({ "item_id": r.item, "actor": "ann" }));
    assert!(fails(&r.app, "bypass_approve", json!({ "bypass_id": id, "actor": "ann" })).contains("is paused"));
    run(&r.app, "item_resume", json!({ "item_id": r.item, "actor": "ann" }));
    let approved = run(&r.app, "bypass_approve", json!({ "bypass_id": id, "actor": " ann " }));
    assert_eq!(approved["state"], "approved", "{approved}");
    assert!(fails(&r.app, "bypass_approve", json!({ "bypass_id": id, "actor": "ann" })).contains("approved"));

    // The run goes on; the step is bypassed, never accepted, and its failed result stays.
    let check = gate(&r, "check");
    assert_eq!(check["state"], "bypassed", "{check}");
    assert_eq!(check["outcome"], "fail");
    assert_eq!(check["bypass_id"], id.as_str());
    let v = claim(&r.app, "verify");
    complete(&r.app, &v, "pass");
    assert_eq!(status(&r), "completed");
    let gates = run(&r.app, "item_gates", json!({ "item_id": r.item }));
    let receipt = gates["receipts"].as_array().unwrap().iter().find(|r| r["node_id"] == "verify").unwrap().clone();
    assert_eq!(receipt["manifest"]["bypassed"][0]["node_id"], "check", "{receipt}");
    assert_eq!(receipt["manifest"]["bypassed"][0]["bypass_id"], id.as_str());
    let b = gates["bypasses"][0].clone();
    assert_eq!((b["requested_by"].as_str(), b["requested_via"].as_str()), (Some("ann"), Some("mcp")));
    assert_eq!((b["confirmed_by"].as_str(), b["decided_by"].as_str()), (Some("Ann"), Some("ann")));
    assert!(b["unmet"].as_str().unwrap().contains("'fail'"), "{b}");

    // Reports count it apart: in the denominator, not accepted.
    let report = run(&r.app, "report_campaign", json!({ "project_id": r.project }));
    let counts = &report["groups"][0]["counts"];
    assert_eq!(counts["obligations.bypassed"], 1, "{counts}");
    assert_eq!(counts["obligations.accepted"], 1);
    assert_eq!(counts["runs.acceptance.bypassed"], 1);
    assert_eq!(counts["runs.acceptance.accepted"].as_i64().unwrap_or(0), 0);
    let coverage = &report["groups"][0]["coverage"];
    assert_eq!((coverage["numerator"].as_i64(), coverage["denominator"]["value"].as_i64()), (Some(1), Some(2)), "{coverage}");

    // Journaled, and named in the run's proof.
    let proof = run(&r.app, "item_proof", json!({ "item_id": r.item }));
    assert!(proof["chain"].to_string().contains(&format!("bypasses:{id}")), "the bypass is journaled");
    assert_eq!(proof["bypasses"][0]["state"], "approved");
    let verified = tracegate::journal::verify_bundle(&proof, &[]);
    assert!(verified.problems.is_empty(), "{:?}", verified.problems);
    let mut forged = proof.clone();
    forged["bypasses"][0]["state"] = json!("refused");
    assert!(!tracegate::journal::verify_bundle(&forged, &[]).problems.is_empty(), "a changed bypass is caught");
    // Nor can one be left out of the list: its journal says it was there.
    let mut dropped = proof.clone();
    dropped["bypasses"] = json!([]);
    let problems = tracegate::journal::verify_bundle(&dropped, &[]).problems;
    assert!(problems.iter().any(|p| p.contains(&format!("bypasses:{id}")) && p.contains("does not list it")), "{problems:?}");
}

#[test]
fn a_request_stops_when_its_step_may_no_longer_be_bypassed() {
    let r = failed_check();
    allow(&r);
    let id = request(&r, "check", "rest");
    // The project forbids it while it is pending: it can be neither confirmed nor approved.
    run(&r.app, "bypass_configure", json!({ "project_id": r.project, "bypass": "forbidden", "actor": "ann" }));
    let e = fails(&r.app, "bypass_confirm", json!({ "bypass_id": id, "typed": "Check the build", "actor": "ann" }));
    assert!(e.starts_with("forbidden") && e.contains("can no longer be bypassed"), "{e}");
    allow(&r);
    run(&r.app, "bypass_confirm", json!({ "bypass_id": id, "typed": "Check the build", "actor": "ann" }));
    // Once confirmed, a rule on the step taking it away stops the approval too.
    run(&r.app, "bypass_rule", json!({ "process_id": r.process, "node_id": "check", "allowed": false, "actor": "ann" }));
    let e = fails(&r.app, "bypass_approve", json!({ "bypass_id": id, "actor": "ann" }));
    assert!(e.starts_with("forbidden") && e.contains("can no longer be bypassed"), "{e}");
    no_job(&r.app);
    assert_eq!(gate(&r, "check")["state"], "rejected");
    // It can still be withdrawn.
    assert_eq!(run(&r.app, "bypass_withdraw", json!({ "bypass_id": id, "actor": "ann" }))["state"], "withdrawn");
}

#[test]
fn another_person_approves_and_a_desktop_with_no_one_else_says_it_cannot() {
    let r = failed_check();
    allow(&r);
    run(&r.app, "bypass_configure", json!({ "project_id": r.project, "approval": "another_person", "actor": "ann" }));
    let ask = json!({ "item_id": r.item, "node_id": "check", "reason": "checked by hand", "actor": "ann" });
    // No one named: it cannot be approved here, and says so before anything is asked.
    assert!(fails(&r.app, "bypass_request", ask.clone()).contains("cannot be approved here"));
    // Only the requester holds a role: still no one else.
    run(&r.app, "bypass_people", json!({ "name": "Ann", "role": "approver", "actor": "ann" }));
    assert!(fails(&r.app, "bypass_request", ask.clone()).contains("cannot be approved here"));
    run(&r.app, "bypass_people", json!({ "name": "Bob", "role": "approver", "actor": "ann" }));
    run(&r.app, "bypass_people", json!({ "name": "Carl", "role": "member", "actor": "ann" }));
    let id = run(&r.app, "bypass_request", ask)["id"].as_str().unwrap().to_string();
    run(&r.app, "bypass_confirm", json!({ "bypass_id": id, "typed": "Check the build", "actor": "ann" }));
    assert!(fails(&r.app, "bypass_approve", json!({ "bypass_id": id, "actor": "ANN" })).contains("another person"));
    assert!(fails(&r.app, "bypass_approve", json!({ "bypass_id": id, "actor": "carl" })).contains("role"));
    assert!(fails(&r.app, "bypass_approve", json!({ "bypass_id": id, "actor": "dan" })).contains("role"));
    assert!(fails(&r.app, "bypass_approve", json!({ "bypass_id": id, "actor": "" })).contains("actor"));
    no_job(&r.app);
    let approved = run(&r.app, "bypass_approve", json!({ "bypass_id": id, "actor": "bob" }));
    assert_eq!((approved["approval"].as_str(), approved["decided_by"].as_str()), (Some("another_person"), Some("bob")));
    claim(&r.app, "verify");
}

#[test]
fn refused_and_withdrawn_requests_let_nothing_through_and_one_is_pending_at_a_time() {
    let r = failed_check();
    allow(&r);
    let id = request(&r, "check", "cli");
    assert!(
        fails(&r.app, "bypass_request", json!({ "item_id": r.item, "node_id": "check", "reason": "again" }))
            .contains("already pending")
    );
    let refused = run(&r.app, "bypass_refuse", json!({ "bypass_id": id, "actor": "bob", "note": "run it again instead" }));
    assert_eq!((refused["state"].as_str(), refused["note"].as_str()), (Some("refused"), Some("run it again instead")));
    assert!(
        fails(&r.app, "bypass_confirm", json!({ "bypass_id": id, "typed": "Check the build", "actor": "ann" }))
            .contains("refused")
    );
    no_job(&r.app);
    assert_eq!(gate(&r, "check")["state"], "rejected");

    let id = request(&r, "check", "cli");
    run(&r.app, "bypass_confirm", json!({ "bypass_id": id, "typed": "Check the build", "actor": "ann" }));
    run(&r.app, "bypass_withdraw", json!({ "bypass_id": id, "actor": "ann" }));
    assert!(fails(&r.app, "bypass_approve", json!({ "bypass_id": id, "actor": "ann" })).contains("withdrawn"));
    no_job(&r.app);
    let report = run(&r.app, "report_campaign", json!({ "project_id": r.project }));
    assert_eq!(report["groups"][0]["counts"]["obligations.bypassed"].as_i64().unwrap_or(0), 0);
}

#[test]
fn approval_checks_the_step_still_holds_the_run_back_for_the_same_thing_and_a_bypass_lapses_when_it_changes() {
    // Revalidated between the request and the approval: the request no longer names what is.
    let r = failed_check();
    allow(&r);
    let id = request(&r, "check", "cli");
    run(&r.app, "bypass_confirm", json!({ "bypass_id": id, "typed": "Check the build", "actor": "ann" }));
    run(&r.app, "item_revalidate", json!({ "item_id": r.item, "node_id": "check", "reason": "try again" }));
    assert!(fails(&r.app, "bypass_approve", json!({ "bypass_id": id, "actor": "ann" })).contains("no longer holds"));
    let c = claim(&r.app, "check");
    complete(&r.app, &c, "pass");
    claim(&r.app, "verify");

    // Approved, then the input the check was worked out from is replaced: the result goes stale,
    // the bypass no longer holds, and the verification that has not started waits again.
    let r = failed_check();
    allow(&r);
    let id = request(&r, "check", "cli");
    run(&r.app, "bypass_confirm", json!({ "bypass_id": id, "typed": "Check the build", "actor": "ann" }));
    run(&r.app, "bypass_approve", json!({ "bypass_id": id, "actor": "ann" }));
    assert_eq!(gate(&r, "check")["state"], "bypassed");
    run(&r.app, "item_update", json!({ "item_id": r.item, "variables": { "baseline": "b2" } }));
    assert_eq!(gate(&r, "check")["state"], "stale", "the bypass waived the result it named, not the next one");
    assert!(gate(&r, "check").get("bypass_id").is_none());
}

#[test]
fn a_result_held_back_because_its_input_changed_while_it_ran_is_let_past() {
    let r = start(CHECKED, json!({ "baseline": "b1" }));
    allow(&r);
    let c = claim(&r.app, "check");
    run(&r.app, "item_update", json!({ "item_id": r.item, "variables": { "baseline": "b2" } }));
    complete(&r.app, &c, "pass");
    assert_eq!(gate(&r, "check")["state"], "blocked");
    no_job(&r.app);
    let options = run(&r.app, "bypass_options", json!({ "item_id": r.item }));
    let held = options["holding"].as_array().unwrap().iter().find(|s| s["node_id"] == "check").unwrap().clone();
    assert!(held["why"].as_str().unwrap().contains("held back"), "{options}");
    let id = request(&r, "check", "cli");
    run(&r.app, "bypass_confirm", json!({ "bypass_id": id, "typed": "Check the build", "actor": "ann" }));
    run(&r.app, "bypass_approve", json!({ "bypass_id": id, "actor": "ann" }));
    assert_eq!(gate(&r, "check")["state"], "bypassed");
    let v = claim(&r.app, "verify");
    complete(&r.app, &v, "pass");
    assert_eq!(status(&r), "completed");
}

/// A run that closes a mandatory action by hand does not complete: the end owes the proof.
#[test]
fn a_run_kept_from_completing_by_a_step_closed_by_hand_completes_once_it_is_bypassed() {
    let r = start(CHECKED, json!({ "baseline": "b1" }));
    allow(&r);
    let c = claim(&r.app, "check");
    complete(&r.app, &c, "pass");
    claim(&r.app, "verify");
    run(&r.app, "state_close", json!({ "item_id": r.item, "node_id": "verify" }));
    assert_eq!(status(&r), "in_progress", "closed by hand proves nothing");
    let id = request(&r, "verify", "cli");
    run(&r.app, "bypass_confirm", json!({ "bypass_id": id, "typed": "Verify", "actor": "ann" }));
    run(&r.app, "bypass_approve", json!({ "bypass_id": id, "actor": "ann" }));
    assert_eq!(status(&r), "completed");
    assert_eq!(gate(&r, "verify")["state"], "bypassed");
}

/// A loop: `fix` runs, then `more` sends it back while `fix.more` is true.
fn looped(progress: &str) -> String {
    format!(
        r#"
name: Fixes
nodes:
  - {{ id: start, kind: "bpmn:startEvent" }}
  - id: fix
    kind: "bpmn:task"
    name: Fix the next issue
    run: {{ command: ./fix }}
    data: {{ progress: {progress} }}
  - {{ id: more, kind: "bpmn:exclusiveGateway", name: More? }}
  - {{ id: end, kind: "bpmn:endEvent" }}
edges:
  - {{ from: start, to: fix }}
  - {{ from: fix, to: more }}
  - {{ id: again, from: more, to: fix, condition: "fix.more" }}
  - {{ id: done, from: more, to: end }}
"#
    )
}

fn fix(app: &App, output: Value) -> bool {
    let job = run(app, "job_claim", json!({ "worker": "w" }))["job"].clone();
    if job.is_null() {
        return false;
    }
    run(app, "job_complete", json!({ "job_id": job["id"], "token": job["token"], "exit_code": 0, "output": output }));
    true
}

#[test]
fn a_paused_loop_and_an_end_with_units_left_unresolved_are_let_past() {
    let policy =
        "{ measure: fix.accepted, direction: increase, unresolved: fix.unresolved, eligible: fix.eligible, ceiling: 100 }";
    let r = start(&looped(policy), json!({}));
    allow(&r);
    assert!(fix(&r.app, json!({ "accepted": ["u1"], "unresolved": ["u2", "u3"], "eligible": ["u2", "u3"], "more": true })));
    assert!(fix(&r.app, json!({ "accepted": ["u1", "u2"], "unresolved": ["u3"], "eligible": [], "more": false })));
    // Stopped: no eligible work is left, and u3 is unresolved.
    let options = run(&r.app, "bypass_options", json!({ "item_id": r.item }));
    let step = options["holding"].as_array().unwrap().iter().find(|s| s["node_id"] == "fix").unwrap().clone();
    assert_eq!(step["kind"], "progress", "{options}");
    let id = request(&r, "fix", "cli");
    run(&r.app, "bypass_confirm", json!({ "bypass_id": id, "typed": "Fix the next issue", "actor": "ann" }));
    let approved = run(&r.app, "bypass_approve", json!({ "bypass_id": id, "actor": "ann" }));
    // Out of the loop, and the end it reached is not held for u3 either: the same mark is waived.
    assert_eq!(approved["item_status"], "completed", "{approved}");
    // The process is not strict: no gate of its own, yet the bypass shows in the run and counts.
    let view = run(&r.app, "item_get", json!({ "item_id": r.item }));
    assert_eq!(view["gates"]["bypasses"][0]["state"], "approved", "{}", view["gates"]);
    let report = run(&r.app, "report_campaign", json!({ "project_id": r.project }));
    let counts = &report["groups"][0]["counts"];
    assert_eq!(counts["obligations.bypassed"], 1, "{counts}");
    assert_eq!(counts["runs.acceptance.bypassed"], 1, "{counts}");
    assert!(counts.get("runs.acceptance.no_obligations").is_none(), "{counts}");
    let progress = run(&r.app, "item_progress", json!({ "item_id": r.item }))["loops"][0].clone();
    let last = progress["marks"].as_array().unwrap().iter().find(|m| m["kind"] == "iteration").unwrap().clone();
    assert_eq!(last["units"], json!(["u1", "u2"]), "what was done stays as it was");

    // A loop stopped for want of progress goes on once; its next stop needs a bypass of its own.
    let r = start(&looped("{ measure: fix.remaining, state: [fix.remaining], allowance: 1, ceiling: 100 }"), json!({}));
    allow(&r);
    for _ in 0..3 {
        assert!(fix(&r.app, json!({ "remaining": 5, "more": true })));
    }
    assert!(!fix(&r.app, json!({})), "paused");
    let id = request(&r, "fix", "cli");
    run(&r.app, "bypass_confirm", json!({ "bypass_id": id, "typed": "Fix the next issue", "actor": "ann" }));
    run(&r.app, "bypass_approve", json!({ "bypass_id": id, "actor": "ann" }));
    assert!(fix(&r.app, json!({ "remaining": 5, "more": true })), "let past its stop");
    assert!(!fix(&r.app, json!({})), "the loop went round: the bypass no longer holds");
}

#[test]
fn a_bypass_in_a_called_run_shows_in_the_run_that_called_it() {
    let app = App::temporary().unwrap();
    let child = run(&app, "process_create", json!({ "source": source(CHECKED) }));
    let parent = run(
        &app,
        "process_create",
        json!({ "source": r#"
name: Caller
nodes:
  - { id: start, kind: "bpmn:startEvent" }
  - { id: call, kind: "bpmn:callActivity", name: Run the checks, data: { called_process: Checked } }
  - { id: end, kind: "bpmn:endEvent" }
edges:
  - { from: start, to: call }
  - { from: call, to: end }
"# }),
    );
    let project = parent["project_id"].as_str().unwrap().to_string();
    run(&app, "bypass_configure", json!({ "project_id": project, "bypass": "allowed", "actor": "ann" }));
    let top = run(&app, "item_create", json!({ "process_id": parent["id"], "name": "top", "variables": { "baseline": "b1" } }));
    let c = claim(&app, "check");
    complete(&app, &c, "fail");
    let called = run(&app, "item_list", json!({ "process_id": child["id"] }));
    let called_id = called["items"][0]["id"].as_str().unwrap().to_string();
    let b = run(&app, "bypass_request", json!({ "item_id": called_id, "node_id": "check", "reason": "by hand", "actor": "ann" }));
    run(&app, "bypass_confirm", json!({ "bypass_id": b["id"], "typed": "Check the build", "actor": "ann" }));
    run(&app, "bypass_approve", json!({ "bypass_id": b["id"], "actor": "ann" }));
    let v = claim(&app, "verify");
    complete(&app, &v, "pass");
    assert_eq!(run(&app, "item_get", json!({ "item_id": top["id"] }))["status"], "completed");
    let report = run(&app, "report_campaign", json!({ "project_id": project }));
    let groups = report["groups"].as_array().unwrap();
    let caller = groups.iter().find(|g| g["key"]["process_name"] == "Caller").unwrap_or_else(|| panic!("{report}"));
    // The caller had no obligation of its own: without the bypass inside, it would say so.
    assert_eq!(caller["counts"]["obligations.bypassed_inside"], 1, "{caller}");
    assert_eq!(caller["counts"]["runs.acceptance.bypassed"], 1, "{caller}");
    assert_eq!(caller["counts"]["runs.acceptance.no_obligations"].as_i64().unwrap_or(0), 0, "{caller}");
    let called_group = groups.iter().find(|g| g["key"]["process_name"] == "Checked").unwrap();
    assert_eq!(called_group["counts"]["obligations.bypassed"], 1, "{called_group}");
    proof_holds(&app, top["id"].as_str().unwrap());
}

#[test]
fn a_run_with_a_bypass_is_archived_not_deleted_and_rules_go_with_their_process() {
    // A loop's bypass leaves no receipt: the bypass alone keeps the run.
    let r = start(&looped("{ measure: fix.remaining, state: [fix.remaining], allowance: 1, ceiling: 100 }"), json!({}));
    allow(&r);
    for _ in 0..3 {
        assert!(fix(&r.app, json!({ "remaining": 5, "more": true })));
    }
    let id = request(&r, "fix", "cli");
    run(&r.app, "bypass_refuse", json!({ "bypass_id": id, "actor": "ann" }));
    let gone = run(&r.app, "item_delete", json!({ "item_id": r.item }));
    assert_eq!(gone["archived"], r.item.as_str(), "even a refused request is kept: {gone}");
    assert_eq!(run(&r.app, "item_gates", json!({ "item_id": r.item }))["bypasses"][0]["state"], "refused");
    let gone = run(&r.app, "process_delete", json!({ "process_id": r.process, "force": true }));
    assert_eq!(gone["archived"], r.process.as_str(), "{gone}");

    // A process with a rule and no history is deleted, its rule with it.
    let app = &r.app;
    let p = run(
        app,
        "process_create",
        json!({ "project_id": r.project, "source": source(CHECKED).replace("name: Checked", "name: Other") }),
    );
    run(app, "bypass_rule", json!({ "process_id": p["id"], "allowed": true, "actor": "ann" }));
    run(app, "bypass_rule", json!({ "process_id": p["id"], "node_id": "check", "allowed": false, "actor": "ann" }));
    assert_eq!(run(app, "bypass_settings", json!({ "project_id": r.project }))["rules"].as_array().unwrap().len(), 2);
    assert!(run(app, "process_delete", json!({ "process_id": p["id"] }))["deleted"].is_string());
    assert_eq!(run(app, "bypass_settings", json!({ "project_id": r.project }))["rules"].as_array().unwrap().len(), 0);
}

#[test]
fn what_was_let_past_a_bypass_goes_stale_when_the_bypass_no_longer_holds() {
    let r = failed_check();
    allow(&r);
    let id = request(&r, "check", "cli");
    run(&r.app, "bypass_confirm", json!({ "bypass_id": id, "typed": "Check the build", "actor": "ann" }));
    run(&r.app, "bypass_approve", json!({ "bypass_id": id, "actor": "ann" }));
    let v = claim(&r.app, "verify");
    complete(&r.app, &v, "pass");
    assert_eq!(gate(&r, "verify")["state"], "accepted");
    // The check's input is replaced: its result goes stale, the bypass with it, and so does what
    // the bypass let through.
    run(&r.app, "item_update", json!({ "item_id": r.item, "variables": { "baseline": "b2" } }));
    let verify = gate(&r, "verify");
    assert_eq!(verify["state"], "stale", "{verify}");
    assert!(verify["cause"].as_str().unwrap().contains("stale"), "{verify}");
    assert_eq!(gate(&r, "check")["state"], "stale");
    // Run again: the stale result is superseded. The proof of a run with stale and superseded
    // results holds whole. It says the bypass was approved with no key asked for.
    let checked = proof_holds(&r.app, &r.item);
    assert!(
        checked.notes.iter().any(|n| n.contains("1 bypass approved while touches of people's keys were not asked for")),
        "{:?}",
        checked.notes
    );
    let r = failed_check();
    run(&r.app, "item_revalidate", json!({ "item_id": r.item, "node_id": "check", "reason": "run it again" }));
    let c = claim(&r.app, "check");
    complete(&r.app, &c, "pass");
    run(&r.app, "item_update", json!({ "item_id": r.item, "variables": { "baseline": "b2" } }));
    run(&r.app, "item_revalidate", json!({ "item_id": r.item, "node_id": "check", "reason": "new baseline" }));
    let c = claim(&r.app, "check");
    complete(&r.app, &c, "pass");
    let statuses = run(&r.app, "item_gates", json!({ "item_id": r.item }))["receipts"].to_string();
    assert!(statuses.contains("superseded") && statuses.contains("stale"), "{statuses}");
    proof_holds(&r.app, &r.item);
}

#[test]
fn a_reason_or_note_is_short_enough_to_be_kept_and_proven_in_full() {
    let r = failed_check();
    allow(&r);
    let long = "x".repeat(5000);
    let e = fails(&r.app, "bypass_request", json!({ "item_id": r.item, "node_id": "check", "reason": long }));
    assert!(e.contains("longer than 2000"), "{e}");
    let reason = "y".repeat(2000);
    let id =
        run(&r.app, "bypass_request", json!({ "item_id": r.item, "node_id": "check", "reason": reason, "actor": "ann" }))["id"]
            .as_str()
            .unwrap()
            .to_string();
    assert!(
        fails(&r.app, "bypass_refuse", json!({ "bypass_id": id, "actor": "ann", "note": long })).contains("longer than 2000")
    );
    let proof = run(&r.app, "item_proof", json!({ "item_id": r.item }));
    let verified = tracegate::journal::verify_bundle(&proof, &[]);
    assert!(verified.problems.is_empty(), "{:?}", verified.problems);
}

/// A step can hold a run back in two ways at once: its proof and its loop's check. A bypass of one
/// is not a bypass of the other.
#[test]
fn a_bypass_of_a_loop_s_check_is_not_one_of_the_same_step_s_proof() {
    let r = start(
        r#"
name: Strict fixing
nodes:
  - { id: start, kind: "bpmn:startEvent" }
  - id: fix
    kind: "bpmn:task"
    name: Fix
    run: { command: ./fix, allow_failure: true, result: CONTRACT }
    data: { mandatory: { accept: [pass] }, progress: { measure: fix.data.remaining, state: [fix.data.remaining], ceiling: 100 } }
  - { id: more, kind: "bpmn:exclusiveGateway" }
  - { id: end, kind: "bpmn:endEvent", data: { requires: [fix] } }
edges:
  - { from: start, to: fix }
  - { from: fix, to: more }
  - { id: again, from: more, to: fix, condition: "fix.data.more" }
  - { id: done, from: more, to: end }
"#,
        json!({}),
    );
    allow(&r);
    let job = claim(&r.app, "fix");
    run(
        &r.app,
        "job_complete",
        json!({ "job_id": job["id"], "token": job["token"], "exit_code": 1,
                "result": { "tracegate_result": 1, "operation_id": job["operation_id"], "attempt_id": job["attempt_id"],
                            "definition_digest": job["definition_digest"], "outcome": "fail",
                            "data": { "remaining": 1, "more": false }, "evidence": [] } }),
    );
    // At the end: the step's result is refused, and one unit is left unresolved.
    let ways = |r: &Run| -> Vec<String> {
        let options = run(&r.app, "bypass_options", json!({ "item_id": r.item }));
        let mut k: Vec<String> = options["holding"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|s| s["node_id"] == "fix")
            .map(|s| s["kind"].as_str().unwrap().to_string())
            .collect();
        k.sort();
        k
    };
    assert_eq!(ways(&r), ["action", "progress"]);
    let ask = |kind: Option<&str>| {
        let mut input = json!({ "item_id": r.item, "node_id": "fix", "reason": "the last unit is out of scope", "actor": "ann" });
        if let Some(k) = kind {
            input["kind"] = json!(k);
        }
        r.app.run("bypass_request", input, "cli").map_err(|e| e.to_string())
    };
    assert!(ask(None).unwrap_err().contains("two ways"), "which one must be said");
    let id = ask(Some("progress")).unwrap()["id"].as_str().unwrap().to_string();
    // One request of each kind may be pending at once.
    let other = ask(Some("action")).unwrap()["id"].as_str().unwrap().to_string();
    run(&r.app, "bypass_withdraw", json!({ "bypass_id": other, "actor": "ann" }));
    run(&r.app, "bypass_confirm", json!({ "bypass_id": id, "typed": "Fix", "actor": "ann" }));
    run(&r.app, "bypass_approve", json!({ "bypass_id": id, "actor": "ann" }));
    // The unit is let past; the refused result still holds the end.
    assert_eq!(status(&r), "in_progress");
    assert_eq!(ways(&r), ["action"]);
    assert_eq!(gate(&r, "fix")["state"], "rejected");
    let id = ask(Some("action")).unwrap()["id"].as_str().unwrap().to_string();
    run(&r.app, "bypass_confirm", json!({ "bypass_id": id, "typed": "Fix", "actor": "ann" }));
    run(&r.app, "bypass_approve", json!({ "bypass_id": id, "actor": "ann" }));
    assert_eq!(status(&r), "completed");
    assert_eq!(gate(&r, "fix")["state"], "bypassed");
}

/// The call itself, in the run that made it: closed by hand, its called run proves nothing, so the
/// caller's end owes its proof until the call step is bypassed.
#[test]
fn a_call_step_cut_off_is_bypassed_in_the_run_that_made_it() {
    let app = App::temporary().unwrap();
    run(&app, "process_create", json!({ "source": source(CHECKED) }));
    let caller = run(
        &app,
        "process_create",
        json!({ "source": source(r#"
name: Caller
nodes:
  - { id: start, kind: "bpmn:startEvent" }
  - id: precheck
    kind: "bpmn:task"
    name: Precheck
    run: { command: ./precheck, allow_failure: true, result: CONTRACT }
    data: { mandatory: { accept: [pass] } }
  - { id: call, kind: "bpmn:callActivity", name: Run the checks, data: { called_process: Checked } }
  - { id: end, kind: "bpmn:endEvent" }
edges:
  - { from: start, to: precheck }
  - { from: precheck, to: call }
  - { from: call, to: end }
"#) }),
    );
    let project = caller["project_id"].as_str().unwrap().to_string();
    run(&app, "bypass_configure", json!({ "project_id": project, "bypass": "allowed", "actor": "ann" }));
    let top =
        run(&app, "item_create", json!({ "process_id": caller["id"], "name": "top", "variables": { "baseline": "b1" } }))["id"]
            .as_str()
            .unwrap()
            .to_string();
    let p = claim(&app, "precheck");
    complete(&app, &p, "pass");
    // Inside, the check fails and is bypassed; then the call is closed by hand before the run it
    // called ends.
    let c = claim(&app, "check");
    complete(&app, &c, "fail");
    let child = run(&app, "item_list", json!({ "process_id": app_process(&app, "Checked") }))["items"][0]["id"]
        .as_str()
        .unwrap()
        .to_string();
    let inner = run(&app, "bypass_request", json!({ "item_id": child, "node_id": "check", "reason": "by hand", "actor": "ann" }));
    run(&app, "bypass_confirm", json!({ "bypass_id": inner["id"], "typed": "Check the build", "actor": "ann" }));
    run(&app, "bypass_approve", json!({ "bypass_id": inner["id"], "actor": "ann" }));
    run(&app, "state_close", json!({ "item_id": top, "node_id": "call" }));
    let status = |id: &str| run(&app, "item_get", json!({ "item_id": id }))["status"].as_str().unwrap().to_string();
    assert_eq!(status(&top), "in_progress", "the called run was cut off: it proves nothing");
    let options = run(&app, "bypass_options", json!({ "item_id": top }));
    // Nothing else lets it through: looking again (a variable changed) still finds the call cut off.
    run(&app, "item_update", json!({ "item_id": top, "variables": { "note": "looked again" } }));
    assert_eq!(status(&top), "in_progress", "a cut-off call is not forgotten when the run is looked at again");
    assert!(options["holding"].as_array().unwrap().iter().any(|s| s["node_id"] == "call"), "{options}");
    let b =
        run(&app, "bypass_request", json!({ "item_id": top, "node_id": "call", "reason": "checked by hand", "actor": "ann" }));
    run(&app, "bypass_confirm", json!({ "bypass_id": b["id"], "typed": "Run the checks", "actor": "ann" }));
    run(&app, "bypass_approve", json!({ "bypass_id": b["id"], "actor": "ann" }));
    assert_eq!(status(&top), "completed");
    let report = run(&app, "report_campaign", json!({ "project_id": project }));
    let group = report["groups"].as_array().unwrap().iter().find(|g| g["key"]["process_name"] == "Caller").unwrap().clone();
    assert_eq!(group["counts"]["obligations.bypassed"], 1, "{group}");
    assert_eq!(group["counts"]["runs.acceptance.bypassed"], 1, "{group}");
    // The run it called, cut off from it, is still found: its bypass counts as inside.
    assert_eq!(group["counts"]["obligations.bypassed_inside"], 1, "{group}");
    proof_holds(&app, &top);
}

/// A step still under way (a command failing, a request outside never answered) holds nothing
/// back yet: a person closes it by hand, which proves nothing, then bypasses what that leaves.
#[test]
fn a_step_that_never_returns_a_result_is_closed_by_hand_then_bypassed() {
    // A command that fails: an exit code its contract does not name.
    let r = start(CHECKED, json!({ "baseline": "b1" }));
    allow(&r);
    let c = claim(&r.app, "check");
    run(&r.app, "job_complete", json!({ "job_id": c["id"], "token": c["token"], "exit_code": 7 }));
    let ask = |r: &Run, node: &str| {
        r.app
            .run(
                "bypass_request",
                json!({ "item_id": r.item, "node_id": node, "reason": "the checker is broken", "actor": "ann" }),
                "cli",
            )
            .map_err(|e| e.to_string())
    };
    let e = ask(&r, "check").unwrap_err();
    assert!(e.contains("close it by hand first"), "{e}");
    run(&r.app, "state_close", json!({ "item_id": r.item, "node_id": "check" }));
    let id = ask(&r, "check").unwrap()["id"].as_str().unwrap().to_string();
    run(&r.app, "bypass_confirm", json!({ "bypass_id": id, "typed": "Check the build", "actor": "ann" }));
    run(&r.app, "bypass_approve", json!({ "bypass_id": id, "actor": "ann" }));
    let v = claim(&r.app, "verify");
    complete(&r.app, &v, "pass");
    assert_eq!(status(&r), "completed");

    // A request outside that is never answered.
    let r = start(
        r#"
name: Signed
nodes:
  - { id: start, kind: "bpmn:startEvent" }
  - { id: sign, kind: "bpmn:task", name: Sign off, data: { mandatory: { accept: [done] }, external: { type: sign, result: { version: 1, outcomes: { done: {} } } } } }
  - { id: end, kind: "bpmn:endEvent" }
edges:
  - { from: start, to: sign }
  - { from: sign, to: end }
"#,
        json!({}),
    );
    allow(&r);
    assert!(ask(&r, "sign").unwrap_err().contains("close it by hand first"));
    run(&r.app, "state_close", json!({ "item_id": r.item, "node_id": "sign" }));
    assert_eq!(status(&r), "in_progress");
    let id = ask(&r, "sign").unwrap()["id"].as_str().unwrap().to_string();
    run(&r.app, "bypass_confirm", json!({ "bypass_id": id, "typed": "Sign off", "actor": "ann" }));
    run(&r.app, "bypass_approve", json!({ "bypass_id": id, "actor": "ann" }));
    assert_eq!(status(&r), "completed");
}

/// A reason that looks like a credential is not repeated in the run's proof, and the proof still holds.
#[test]
fn a_reason_with_a_secret_is_withheld_from_the_proof_which_still_holds() {
    let r = failed_check();
    allow(&r);
    let b = run(
        &r.app,
        "bypass_request",
        json!({ "item_id": r.item, "node_id": "check", "reason": "signed on paper, see AKIAABCDEFGHIJKLMNOP", "actor": "ann" }),
    );
    run(&r.app, "bypass_confirm", json!({ "bypass_id": b["id"], "typed": "Check the build", "actor": "ann" }));
    run(&r.app, "bypass_approve", json!({ "bypass_id": b["id"], "actor": "ann" }));
    let proof = run(&r.app, "item_proof", json!({ "item_id": r.item }));
    assert!(!proof.to_string().contains("AKIAABCDEFGHIJKLMNOP"), "the secret is not in the proof");
    assert!(proof["bypasses"][0]["reason_withheld"].is_string(), "{}", proof["bypasses"]);
    let checked = tracegate::journal::verify_bundle(&proof, &[]);
    assert!(checked.problems.is_empty(), "{:?}", checked.problems);
    assert!(checked.notes.iter().any(|n| n.contains("given by hash only")), "{:?}", checked.notes);
}

/// The proof of a run holds whole: nothing its journal recorded is said to be left out.
fn proof_holds(app: &App, item: &str) -> tracegate::journal::Report {
    let proof = run(app, "item_proof", json!({ "item_id": item }));
    let checked = tracegate::journal::verify_bundle(&proof, &[]);
    assert!(checked.problems.is_empty(), "{:?}", checked.problems);
    checked
}

fn app_process(app: &App, name: &str) -> String {
    let list = run(app, "process_list", json!({}));
    let all = list["processes"].as_array().or_else(|| list.as_array()).unwrap().clone();
    all.iter().find(|p| p["name"] == name).unwrap()["id"].as_str().unwrap().to_string()
}

#[test]
fn with_touches_asked_for_who_touched_acts_and_another_person_is_another_key_holder() {
    let r = failed_check();
    r.app.set_web_origin(keys::ORIGIN);
    allow(&r);
    run(&r.app, "bypass_configure", json!({ "project_id": r.project, "approval": "another_person", "actor": "ann" }));
    for (name, role) in [("Ann", "owner"), ("Bob", "approver"), ("Carl", "member")] {
        run(&r.app, "bypass_people", json!({ "name": name, "role": role, "actor": "ann" }));
    }
    let (ann, bob, carl) = (SoftKey::new(), SoftKey::new(), SoftKey::new());
    keys::first(&r.app, "Ann", &ann);
    keys::add_with(&r.app, "Bob", &bob, &ann);
    keys::add_with(&r.app, "Carl", &carl, &ann);
    keys::touched(&r.app, &ann, "person_keys_policy", json!({ "policy": "bypass" })).unwrap();

    // An agent still asks, with no touch: asking moves nothing.
    let id = request(&r, "check", "mcp");
    let confirm = json!({ "bypass_id": id, "typed": "Check the build", "actor": "bob" });
    assert!(matches!(r.app.run("bypass_confirm", confirm.clone(), "rest"), Err(tracegate::error::AppError::StepUp(..))));
    // Ann touches her key, though the call names Bob: Ann confirmed it.
    let confirmed = keys::touched(&r.app, &ann, "bypass_confirm", confirm).unwrap();
    assert_eq!(confirmed["confirmed_by"], "Ann");
    assert!(confirmed["confirmed_touch"].is_string());
    // Ann's key does not approve it, whatever name the call gives; nor a member's.
    let approve = |key: &SoftKey, name: &str| {
        keys::touched(&r.app, key, "bypass_approve", json!({ "bypass_id": id, "actor": name, "note": "seen" }))
    };
    assert!(approve(&ann, "Bob").unwrap_err().contains("another person"));
    assert!(approve(&carl, "Bob").unwrap_err().contains("does not hold the owner or approver role"));
    no_job(&r.app);
    // Bob's key does, naming whoever: Bob approved it.
    let approved = approve(&bob, "Ann").unwrap();
    assert_eq!(approved["decided_by"], "Bob");
    assert_eq!(approved["key_policy"], "bypass");
    assert!(approved["decided_touch"].is_string());
    claim(&r.app, "verify");

    // Each touch is kept with the run it was about, and journaled with it.
    let conn = r.app.db.lock().unwrap();
    let about_run: Vec<(String, String)> = conn
        .prepare("SELECT op, person_name FROM step_ups WHERE item_id = ?1 ORDER BY at, rowid")
        .unwrap()
        .query_map([&r.item], |row| Ok((row.get(0)?, row.get(1)?)))
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap();
    assert_eq!(about_run, vec![("bypass_confirm".to_string(), "Ann".to_string()), ("bypass_approve".into(), "Bob".into())]);
    let journaled: i64 = conn
        .query_row("SELECT COUNT(*) FROM journal WHERE item_id = ?1 AND subject LIKE 'step_ups:%'", [&r.item], |row| row.get(0))
        .unwrap();
    assert_eq!(journaled, 2);
    // Refused touches leave nothing: a touch is kept only with what it let happen.
    let all: i64 = conn.query_row("SELECT COUNT(*) FROM step_ups WHERE op = 'bypass_approve'", [], |row| row.get(0)).unwrap();
    assert_eq!(all, 1);
    let audited: String = conn
        .query_row("SELECT actor FROM journal WHERE op = 'bypass_approve' AND kind = 'op' ORDER BY seq DESC LIMIT 1", [], |row| {
            row.get(0)
        })
        .unwrap();
    assert_eq!(audited, "Bob", "the audit record names who touched, not the name the call gave");
    drop(conn);
    proof_holds(&r.app, &r.item);
}

/// A run whose bypass Ann confirmed and Bob approved, each with their key; Bob's key let in by Ann's.
fn keyed_bypass() -> (Run, SoftKey, SoftKey) {
    let r = failed_check();
    r.app.set_web_origin(keys::ORIGIN);
    allow(&r);
    run(&r.app, "bypass_configure", json!({ "project_id": r.project, "approval": "another_person", "actor": "ann" }));
    for (name, role) in [("Ann", "owner"), ("Bob", "approver")] {
        run(&r.app, "bypass_people", json!({ "name": name, "role": role, "actor": "ann" }));
    }
    let (ann, bob) = (SoftKey::new(), SoftKey::new());
    keys::first(&r.app, "Ann", &ann);
    keys::add_with(&r.app, "Bob", &bob, &ann);
    keys::touched(&r.app, &ann, "person_keys_policy", json!({ "policy": "bypass" })).unwrap();
    let id = request(&r, "check", "mcp");
    keys::touched(&r.app, &ann, "bypass_confirm", json!({ "bypass_id": id, "typed": "Check the build" })).unwrap();
    keys::touched(&r.app, &bob, "bypass_approve", json!({ "bypass_id": id, "note": "seen" })).unwrap();
    (r, ann, bob)
}

#[test]
fn the_proof_carries_each_touch_and_verify_checks_it_offline_back_to_the_first_key() {
    let (r, ann, _bob) = keyed_bypass();
    let proof = run(&r.app, "item_proof", json!({ "item_id": r.item }));
    let checked = tracegate::journal::verify_bundle(&proof, &[]);
    assert!(checked.problems.is_empty(), "{:?}", checked.problems);
    // The touches' journal entries are in it, whole: they are checked, not merely listed.
    assert_eq!(proof["withheld"], 0);
    let bodies = proof["chain"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| e["body"].as_str().is_some_and(|b| b.contains("\"step_ups:")))
        .count();
    assert!(bodies >= 2, "{bodies}");
    assert_eq!(proof["touches"].as_array().unwrap().len(), 2);
    assert_eq!(proof["keys"].as_array().unwrap().len(), 2, "Ann's and Bob's");
    assert_eq!(proof["endorsements"].as_array().unwrap().len(), 1, "Ann's touch that let Bob's key in");
    // It names the key everything goes back to, Ann's, to compare with the fingerprint she keeps.
    let ann_fp = tracegate::webauthn::fingerprint(&ann.spki());
    let note = checked.notes.iter().find(|n| n.contains("2 touches of people's keys checked")).expect("the touches are noted");
    assert!(note.contains(&format!("Ann: {ann_fp} (added on the desktop's session")), "{note}");
    assert!(!checked.notes.iter().any(|n| n.contains("not asked for")), "{:?}", checked.notes);

    // Changed in any of these ways, it does not hold.
    let fails = |change: &dyn Fn(&mut Value), expected: &str| {
        let mut p = proof.clone();
        change(&mut p);
        let problems = tracegate::journal::verify_bundle(&p, &[]).problems;
        assert!(problems.iter().any(|x| x.contains(expected)), "expected {expected:?} in {problems:?}");
    };
    let flip = |v: &mut Value| {
        let s = v.as_str().unwrap();
        let last = if s.ends_with('0') { '1' } else { '0' };
        *v = json!(format!("{}{last}", &s[..s.len() - 1]));
    };
    let approve_touch = |p: &Value| p["touches"].as_array().unwrap().iter().position(|t| t["op"] == "bypass_approve").unwrap();
    // Bob's signature, a byte changed.
    fails(
        &|p| {
            let i = approve_touch(p);
            flip(&mut p["touches"][i]["signature"])
        },
        "its signature does not hold",
    );
    // Ann's touch that let Bob's key in, a byte changed: that chain is the workspace's, checked by
    // its signatures alone.
    fails(&|p| flip(&mut p["endorsements"][0]["signature"]), "the touch it came in with: its signature does not hold");
    // Bob's key said to be another person's.
    fails(
        &|p| {
            let k = p["keys"].as_array().unwrap().iter().position(|k| k["person_name"] == "Bob").unwrap();
            p["keys"][k]["person_name"] = json!("Carl");
        },
        "the touch it came in with names another person",
    );
    // Another key put in place of Bob's.
    let other = SoftKey::new();
    fails(
        &|p| {
            let k = p["keys"].as_array().unwrap().iter().position(|k| k["person_name"] == "Bob").unwrap();
            p["keys"][k]["public_key"] = json!(soft_key::hex(&other.spki()));
            p["keys"][k]["fingerprint"] = json!(tracegate::webauthn::fingerprint(&other.spki()));
        },
        "the touch it came in with is for another key",
    );
    // The approval said to have been made with the confirming touch.
    fails(
        &|p| {
            let confirm = p["bypasses"][0]["confirmed_touch"].clone();
            p["bypasses"][0]["decided_touch"] = confirm;
        },
        "the touch it was approved with is for bypass_confirm",
    );
    // Touches said not to have been asked for.
    fails(&|p| p["bypasses"][0]["key_policy"] = json!("off"), "its key_policy differs from what its journal recorded");
    // Bob's touch left out.
    fails(
        &|p| {
            let i = approve_touch(p);
            p["touches"].as_array_mut().unwrap().remove(i);
        },
        "the touch it was approved with",
    );
    // The key that let Bob's in, left out.
    fails(&|p| p["endorsements"] = json!([]), "which the proof does not give");
}

/// A limit, kept in sight: entries given by hash only (withheld, as for a reason that looks like a
/// credential) cannot be compared, so a proof whose bypass entries are withheld does not show an
/// edit of who decided it. It says so, and points to the workspace.
#[test]
fn a_bypass_whose_entries_are_withheld_is_said_to_be_unchecked() {
    let (r, _ann, _bob) = keyed_bypass();
    let mut p = run(&r.app, "item_proof", json!({ "item_id": r.item }));
    for e in p["chain"].as_array_mut().unwrap() {
        if e["body"].as_str().is_some_and(|b| b.contains("\"subject\":\"bypasses:") || b.contains("\"subject\":\"step_ups:")) {
            e.as_object_mut().unwrap().remove("body");
            e["withheld"] = json!(tracegate::journal::WITHHELD);
        }
    }
    p["bypasses"][0]["decided_by"] = json!("Mallory");
    p["bypasses"][0]["key_policy"] = json!("off");
    p["bypasses"][0]["decided_touch"] = Value::Null;
    p["bypasses"][0]["confirmed_touch"] = Value::Null;
    p["touches"] = json!([]);
    let checked = tracegate::journal::verify_bundle(&p, &[]);
    assert!(checked.problems.is_empty(), "{:?}", checked.problems);
    assert!(
        checked.notes.iter().any(|n| n.contains("nor who confirmed and decided it") && n.contains("verify the workspace itself")),
        "{:?}",
        checked.notes
    );
}

/// Keys change around the touches: Ann confirms with a key she added with a recovery code, and Bob
/// removes his after approving. The proof still holds, and names both keys that came in without a
/// touch: Ann's first (which let Bob's in) and her recovered one.
#[test]
fn a_proof_holds_after_its_keys_change_and_names_each_root() {
    let r = failed_check();
    r.app.set_web_origin(keys::ORIGIN);
    allow(&r);
    run(&r.app, "bypass_configure", json!({ "project_id": r.project, "approval": "another_person", "actor": "ann" }));
    for (name, role) in [("Ann", "owner"), ("Bob", "approver")] {
        run(&r.app, "bypass_people", json!({ "name": name, "role": role, "actor": "ann" }));
    }
    let (ann, bob, ann_again) = (SoftKey::new(), SoftKey::new(), SoftKey::new());
    keys::first(&r.app, "Ann", &ann);
    keys::add_with(&r.app, "Bob", &bob, &ann);
    let codes = keys::touched(&r.app, &ann, "person_recovery_codes", json!({ "person": "Ann" })).unwrap();
    let mut recover = keys::made_now(&r.app, "Ann", &ann_again);
    recover["recovery_secret"] = codes["codes"][0].clone();
    recover.as_object_mut().unwrap().remove("actor");
    r.app.run("person_recover", recover, "rest").unwrap();
    keys::touched(&r.app, &ann_again, "person_keys_policy", json!({ "policy": "bypass" })).unwrap();
    let id = request(&r, "check", "mcp");
    keys::touched(&r.app, &ann_again, "bypass_confirm", json!({ "bypass_id": id, "typed": "Check the build" })).unwrap();
    keys::touched(&r.app, &bob, "bypass_approve", json!({ "bypass_id": id })).unwrap();
    let bob_key =
        run(&r.app, "person_keys", json!({}))["keys"].as_array().unwrap().iter().find(|k| k["person"] == "Bob").unwrap()["id"]
            .clone();
    keys::touched(&r.app, &bob, "person_key_remove", json!({ "key_id": bob_key })).unwrap();

    let checked = proof_holds(&r.app, &r.item);
    let note = checked.notes.iter().find(|n| n.contains("touches of people's keys checked")).expect("the touches are noted");
    let fp = |k: &SoftKey| tracegate::webauthn::fingerprint(&k.spki());
    assert!(note.contains(&format!("Ann: {} (added on the desktop's session", fp(&ann))), "{note}");
    assert!(note.contains(&format!("Ann: {} (added with a recovery code)", fp(&ann_again))), "{note}");
}

/// `verify` on a workspace checks the touches too: every signature, every key back to one that
/// came in without a touch, every bypass against its touches.
#[test]
fn verify_on_a_workspace_checks_the_signatures_of_its_touches() {
    let (r, ann, _bob) = keyed_bypass();
    let dir = std::env::temp_dir().join(format!("tracegate-verify-{}", uuid::Uuid::new_v4().simple()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("copy.db");
    r.app.db.lock().unwrap().execute("VACUUM INTO ?1", [path.to_string_lossy().as_ref()]).unwrap();
    let report = tracegate::journal::verify_db(&path, &[]).unwrap();
    assert!(report.problems.is_empty(), "{:?}", report.problems);
    let note = report.notes.iter().find(|n| n.contains("touches of people's keys checked")).expect("the touches are noted");
    assert!(note.contains(&tracegate::webauthn::fingerprint(&ann.spki())), "{note}");
    // Bob's signature changed in the copy.
    let copy = rusqlite::Connection::open(&path).unwrap();
    let signature: String =
        copy.query_row("SELECT signature FROM step_ups WHERE op = 'bypass_approve'", [], |row| row.get(0)).unwrap();
    let changed = format!("{}{}", &signature[..signature.len() - 1], if signature.ends_with('0') { '1' } else { '0' });
    copy.execute("UPDATE step_ups SET signature = ?1 WHERE op = 'bypass_approve'", [&changed]).unwrap();
    drop(copy);
    let problems = tracegate::journal::verify_db(&path, &[]).unwrap().problems;
    assert!(problems.iter().any(|p| p.contains("(bypass_approve): its signature does not hold")), "{problems:?}");
    let _ = std::fs::remove_dir_all(&dir);
}
