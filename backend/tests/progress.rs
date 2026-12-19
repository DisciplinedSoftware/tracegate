//! Progress checks of loops: a loop goes on while it makes progress, however long, and pauses with
//! the right reason when it does not; only a recorded correction or new inputs let it go on.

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

fn setup(progress: &str, vars: Value) -> (App, String) {
    let app = App::temporary().unwrap();
    let id = start(&app, progress, vars);
    (app, id)
}

fn start(app: &App, progress: &str, vars: Value) -> String {
    let p = run(app, "process_create", json!({ "source": looped(progress) }));
    run(app, "item_create", json!({ "process_id": p["id"], "name": "loop", "variables": vars }))["id"]
        .as_str()
        .unwrap()
        .to_string()
}

fn claim(app: &App) -> Value {
    run(app, "job_claim", json!({ "worker": "w" }))["job"].clone()
}

/// One run of `fix` that reports `output`; `true` when there was a run to do.
fn fix(app: &App, output: Value) -> bool {
    let job = claim(app);
    if job.is_null() {
        return false;
    }
    assert_eq!(job["node"]["id"], "fix", "{job}");
    run(app, "job_complete", json!({ "job_id": job["id"], "token": job["token"], "exit_code": 0, "output": output }));
    true
}

fn progress(app: &App, id: &str) -> Value {
    run(app, "item_progress", json!({ "item_id": id }))["loops"][0].clone()
}

fn paused_code(app: &App, id: &str) -> String {
    progress(app, id)["paused"]["code"].as_str().unwrap_or("").to_string()
}

fn iterations(app: &App, id: &str) -> usize {
    progress(app, id)["marks"].as_array().unwrap().iter().filter(|m| m["kind"] == "iteration").count()
}

const BASIC: &str = "{ measure: fix.remaining, state: [fix.remaining], allowance: 1, ceiling: 100 }";

#[test]
fn a_thousand_issues_in_a_loop_of_command_external_action_and_scripted_gate_go_through() {
    let app = App::temporary().unwrap();
    let source = r#"
name: Campaign
nodes:
  - { id: start, kind: "bpmn:startEvent" }
  - id: fix
    kind: "bpmn:task"
    name: Fix the next issue
    run: { command: ./fix }
    data: { progress: { scope: "${campaign}", measure: fix.remaining, state: [fix.remaining], ceiling: 5000 } }
  - id: test
    kind: "bpmn:task"
    name: Test it
    data: { external: { type: tests, result: { version: 1, outcomes: { pass: {} } } } }
  - { id: more, kind: "bpmn:exclusiveGateway", name: More? }
  - { id: end, kind: "bpmn:endEvent" }
edges:
  - { from: start, to: fix }
  - { from: fix, to: test }
  - { from: test, to: more }
  - { id: again, name: again, from: more, to: fix, condition: "fix.remaining > 0", data: { language: python } }
  - { id: done, name: done, from: more, to: end }
"#;
    let p = run(&app, "process_create", json!({ "source": source }));
    let id = run(&app, "item_create", json!({ "process_id": p["id"], "name": "big", "variables": { "campaign": "c1" } }))["id"]
        .as_str()
        .unwrap()
        .to_string();
    let issues = 1001;
    for left in (0..issues).rev() {
        let job = claim(&app);
        assert_eq!(job["node"]["id"], "fix", "at {left}: {}", run(&app, "item_get", json!({ "item_id": id }))["tracking"]);
        run(
            &app,
            "job_complete",
            json!({ "job_id": job["id"], "token": job["token"], "exit_code": 0, "output": { "remaining": left } }),
        );
        let r = run(&app, "external_claim", json!({ "owner": "t", "types": ["tests"] }))["request"].clone();
        assert!(!r.is_null(), "at {left}");
        run(
            &app,
            "external_submit",
            json!({ "request_id": r["id"], "token": r["token"], "operation_id": r["operation_id"],
                    "result": { "tracegate_result": 1, "operation_id": r["operation_id"], "outcome": "pass", "data": {} } }),
        );
        let gate = claim(&app);
        assert_eq!(gate["node"]["id"], "more", "at {left}: {gate}");
        run(
            &app,
            "job_complete",
            json!({ "job_id": gate["id"], "token": gate["token"], "exit_code": 0, "output": { "again": left > 0 } }),
        );
    }
    assert_eq!(run(&app, "item_get", json!({ "item_id": id }))["status"], "completed");
    assert_eq!(progress(&app, &id)["runs"], issues);
    assert!(progress(&app, &id)["paused"].is_null());
}

#[test]
fn without_a_progress_check_the_ordinary_limit_still_stops_the_loop() {
    let app = App::temporary().unwrap();
    let source = looped("{}").replace("    data: { progress: {} }\n", "");
    let p = run(&app, "process_create", json!({ "source": source }));
    let id = run(&app, "item_create", json!({ "process_id": p["id"], "name": "plain", "variables": {} }))["id"]
        .as_str()
        .unwrap()
        .to_string();
    for left in (10..15).rev() {
        assert!(fix(&app, json!({ "remaining": left, "more": true })));
    }
    assert!(!fix(&app, json!({})), "the sixth run in a row is not handed out");
    let jobs = run(&app, "job_list", json!({ "item_id": id }))["jobs"].clone();
    assert!(jobs.to_string().contains("already ran 5 times in a row"), "{jobs}");
}

#[test]
fn a_stalled_loop_pauses_and_nothing_but_a_correction_lets_it_go_on() {
    let (app, id) = setup(BASIC, json!({}));
    assert!(fix(&app, json!({ "remaining": 5, "more": true })));
    assert!(fix(&app, json!({ "remaining": 5, "more": true })), "one run without progress is allowed");
    assert!(fix(&app, json!({ "remaining": 5, "more": true })));
    assert!(!fix(&app, json!({})), "the third run in a row without change is not handed out");
    assert_eq!(paused_code(&app, &id), "repeated");
    let now = run(&app, "item_get", json!({ "item_id": id }));
    assert!(now.to_string().contains("Paused by its progress check"), "{}", now["tracking"]);
    let before = iterations(&app, &id);

    // Checking again, or closing the paused state by hand to go round once more, lifts nothing.
    run(&app, "item_advance", json!({ "item_id": id }));
    assert!(!fix(&app, json!({})));
    run(&app, "state_close", json!({ "item_id": id, "node_id": "fix" }));
    run(&app, "state_close", json!({ "item_id": id, "node_id": "more", "outcome": "again" }));
    assert!(!fix(&app, json!({})), "back at the action: still paused");
    assert_eq!(iterations(&app, &id), before, "a run closed by hand is no measurement");
    assert_eq!(paused_code(&app, &id), "repeated");

    // A correction, with a reason, does.
    assert!(fails(&app, "progress_resume", json!({ "item_id": id, "node_id": "fix", "reason": " " })).contains("reason"));
    run(
        &app,
        "progress_resume",
        json!({ "item_id": id, "node_id": "fix", "reason": "the fixer was pointed at the wrong branch", "actor": "ann" }),
    );
    assert!(progress(&app, &id)["paused"].is_null());
    let t = run(&app, "item_get", json!({ "item_id": id }));
    assert!(fix(&app, json!({ "remaining": 0, "more": false })), "{} {}", t["tracking"], t["status"]);
    assert_eq!(run(&app, "item_get", json!({ "item_id": id }))["status"], "completed");
    let marks = progress(&app, &id)["marks"].clone();
    assert!(marks.to_string().contains("the fixer was pointed at the wrong branch"), "{marks}");
    assert!(marks.as_array().unwrap().iter().any(|m| m["code"] == "repeated"), "the failure stays on record");
    assert!(fails(&app, "progress_resume", json!({ "item_id": id, "node_id": "fix", "reason": "again" })).contains("not paused"));
}

#[test]
fn going_round_in_circles_is_an_oscillation() {
    let (app, id) = setup(BASIC, json!({}));
    assert!(fix(&app, json!({ "remaining": 5, "more": true })));
    assert!(fix(&app, json!({ "remaining": 4, "more": true })));
    assert!(fix(&app, json!({ "remaining": 5, "more": true })));
    assert!(!fix(&app, json!({})));
    assert_eq!(paused_code(&app, &id), "oscillation");
}

#[test]
fn a_change_in_what_is_not_the_state_or_a_flat_measure_is_not_progress() {
    // Only a timestamp changes: the state is the same.
    let (app, id) = setup("{ measure: fix.remaining, state: [fix.remaining], ceiling: 100 }", json!({}));
    assert!(fix(&app, json!({ "remaining": 5, "more": true, "updated_at": "2026-12-18T10:00:00Z", "attempt": "a1" })));
    assert!(fix(&app, json!({ "remaining": 5, "more": true, "updated_at": "2026-12-18T10:05:00Z", "attempt": "a2" })));
    assert!(!fix(&app, json!({})));
    assert_eq!(paused_code(&app, &id), "repeated");
    assert!(progress(&app, &id)["paused"]["detail"].as_str().unwrap().contains("timestamps"));

    // The declared state changes, but what it measures does not go down: a new digest is not progress.
    let (app, id) = setup("{ measure: fix.remaining, state: [fix.remaining, fix.notes], allowance: 1, ceiling: 100 }", json!({}));
    assert!(fix(&app, json!({ "remaining": 5, "notes": "tried a", "more": true })));
    assert!(fix(&app, json!({ "remaining": 5, "notes": "tried b", "more": true })));
    assert!(fix(&app, json!({ "remaining": 6, "notes": "tried c", "more": true })));
    assert!(!fix(&app, json!({})));
    assert_eq!(paused_code(&app, &id), "no_progress");

    // No measure at all.
    let (app, id) = setup(BASIC, json!({}));
    assert!(fix(&app, json!({ "more": true })));
    assert!(!fix(&app, json!({})));
    assert_eq!(paused_code(&app, &id), "missing_measure");
}

#[test]
fn an_outstanding_refusal_is_neither_eligible_work_nor_done() {
    let policy =
        "{ measure: fix.accepted, direction: increase, unresolved: fix.unresolved, eligible: fix.eligible, ceiling: 100 }";
    let (app, id) = setup(policy, json!({}));
    assert!(fix(&app, json!({ "accepted": ["u1"], "unresolved": ["u2", "u3"], "eligible": ["u2", "u3"], "more": true })));
    assert!(fix(&app, json!({ "accepted": ["u1", "u2"], "unresolved": ["u3"], "eligible": ["u3"], "more": true })));
    // u3 is refused: nothing more can be done for it, and it is not done.
    assert!(fix(&app, json!({ "accepted": ["u1", "u2"], "unresolved": ["u3"], "eligible": [], "more": true })));
    assert!(!fix(&app, json!({})));
    assert_eq!(paused_code(&app, &id), "no_eligible_work");
    assert!(progress(&app, &id)["paused"]["detail"].as_str().unwrap().contains("u3"));

    // Taken out of the loop by hand, it still does not end: the partial success is kept, not completed.
    run(&app, "state_close", json!({ "item_id": id, "node_id": "fix" }));
    run(&app, "state_close", json!({ "item_id": id, "node_id": "more", "outcome": "done" }));
    let now = run(&app, "item_get", json!({ "item_id": id }));
    assert_ne!(now["status"], "completed");
    let gates = run(&app, "item_gates", json!({ "item_id": id }));
    assert!(gates["held"].to_string().contains("leaves 1 unresolved (u3)"), "{gates} {} {}", now["tracking"], now["status"]);
    let accepted =
        progress(&app, &id)["marks"].as_array().unwrap().iter().find(|m| m["kind"] == "iteration").unwrap()["units"].clone();
    assert_eq!(accepted, json!(["u1", "u2"]));

    // The same loop ends once nothing is left unresolved.
    let (app, id) = setup(policy, json!({}));
    assert!(fix(&app, json!({ "accepted": ["u1"], "unresolved": ["u2"], "eligible": ["u2"], "more": true })));
    assert!(fix(&app, json!({ "accepted": ["u1", "u2"], "unresolved": [], "eligible": [], "more": false })));
    assert_eq!(run(&app, "item_get", json!({ "item_id": id }))["status"], "completed");
}

#[test]
fn neither_a_restart_nor_a_new_item_nor_a_retried_delivery_resets_the_check() {
    let dir = std::env::temp_dir().join(format!("tg-progress-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let policy = "{ scope: \"${campaign}\", measure: fix.remaining, state: [fix.remaining], allowance: 2, ceiling: 100 }";
    let id = {
        let app = App::open(&dir).unwrap();
        let id = start(&app, policy, json!({ "campaign": "spring" }));
        assert!(fix(&app, json!({ "remaining": 5, "more": true })));
        assert!(fix(&app, json!({ "remaining": 5, "more": true })));
        // A delivery lost and handed out again is the same run: measured once.
        let lost = run(&app, "job_claim", json!({ "worker": "w", "lease_seconds": 0 }))["job"].clone();
        std::thread::sleep(std::time::Duration::from_millis(20));
        let again = claim(&app);
        assert_eq!(again["id"], lost["id"]);
        run(
            &app,
            "job_complete",
            json!({ "job_id": again["id"], "token": again["token"], "exit_code": 0, "output": { "remaining": 5, "more": true } }),
        );
        assert_eq!(iterations(&app, &id), 3);
        id
    };
    let app = App::open(&dir).unwrap();
    assert!(
        fix(&app, json!({ "remaining": 5, "more": true })),
        "the count goes on where it was: three runs without change so far"
    );
    assert!(!fix(&app, json!({})));
    assert_eq!(paused_code(&app, &id), "repeated");
    // Another item of the same campaign finds the loop paused, and so does one after the first is gone.
    let process_id = run(&app, "item_get", json!({ "item_id": id }))["process_id"].clone();
    run(&app, "item_delete", json!({ "item_id": id }));
    let other = run(
        &app,
        "item_create",
        json!({ "process_id": process_id, "name": "again", "variables": { "campaign": "spring" } }),
    )["id"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(!fix(&app, json!({})), "the campaign's loop stays paused");
    assert_eq!(paused_code(&app, &other), "repeated");
    // A different campaign is a different scope.
    let fresh = run(
        &app,
        "item_create",
        json!({ "process_id": process_id, "name": "autumn", "variables": { "campaign": "autumn" } }),
    )["id"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(fix(&app, json!({ "remaining": 0, "more": false })));
    assert_eq!(run(&app, "item_get", json!({ "item_id": fresh }))["status"], "completed");
    drop(app);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn new_inputs_from_outside_start_a_new_epoch_but_the_loop_cannot_renew_its_own() {
    let policy = "{ measure: fix.remaining, state: [fix.remaining], inputs: [reference, fix.reference], ceiling: 100 }";
    let (app, id) = setup(policy, json!({ "reference": "r1" }));
    // The loop changes an input itself each time: that is no new epoch.
    assert!(fix(&app, json!({ "remaining": 5, "reference": "x1", "more": true })));
    assert!(fix(&app, json!({ "remaining": 5, "reference": "x2", "more": true })));
    assert!(!fix(&app, json!({})));
    assert_eq!(paused_code(&app, &id), "repeated");
    // A person changes the reference: a new epoch, and the loop goes on by itself.
    run(&app, "item_update", json!({ "item_id": id, "variables": { "reference": "r2" } }));
    assert!(progress(&app, &id)["paused"].is_null());
    assert!(fix(&app, json!({ "remaining": 0, "reference": "x2", "more": false })));
    assert_eq!(run(&app, "item_get", json!({ "item_id": id }))["status"], "completed");
    let marks = progress(&app, &id)["marks"].clone();
    assert!(marks.as_array().unwrap().iter().any(|m| m["kind"] == "epoch"), "{marks}");
    assert!(marks.as_array().unwrap().iter().any(|m| m["code"] == "repeated"), "the earlier epoch's failure is kept");
}

#[test]
fn the_ceiling_holds_whatever_the_progress_and_only_a_higher_one_goes_past_it() {
    let (app, id) = setup("{ measure: fix.remaining, ceiling: 3 }", json!({}));
    assert!(fix(&app, json!({ "remaining": 10, "more": true })));
    assert!(fix(&app, json!({ "remaining": 9, "more": true })));
    assert!(fix(&app, json!({ "remaining": 8, "more": true })));
    assert!(!fix(&app, json!({})));
    assert_eq!(paused_code(&app, &id), "exhausted");
    assert!(
        fails(&app, "progress_resume", json!({ "item_id": id, "node_id": "fix", "reason": "more please" }))
            .contains("higher ceiling")
    );
    assert!(
        fails(&app, "progress_resume", json!({ "item_id": id, "node_id": "fix", "reason": "more please", "ceiling": 3 }))
            .contains("higher ceiling")
    );
    run(
        &app,
        "progress_resume",
        json!({ "item_id": id, "node_id": "fix", "reason": "the campaign is bigger than planned", "ceiling": 5 }),
    );
    assert!(fix(&app, json!({ "remaining": 0, "more": false })));
    assert_eq!(run(&app, "item_get", json!({ "item_id": id }))["status"], "completed");
    assert_eq!(progress(&app, &id)["ceiling"], 5);
}

#[test]
fn a_progress_check_that_could_not_work_is_refused() {
    let app = App::temporary().unwrap();
    for (policy, expected) in [
        ("{ measure: fix.remaining }", "cannot be read"),
        ("{ measure: fix.remaining, ceiling: 0 }", "ceiling of 0"),
        ("{ measure: fix.remaining, ceiling: 3, allowance: 3 }", "not below its ceiling"),
        ("{ measure: \"fix remaining\", ceiling: 3 }", "not a variable"),
        ("{ measure: fix.remaining, ceiling: 3, inputs: [fix.remaining] }", "both as an input"),
        ("{ measure: fix.remaining, ceiling: 3, direction: sideways }", "cannot be read"),
    ] {
        let refused = fails(&app, "process_create", json!({ "source": looped(policy) }));
        assert!(refused.contains(expected), "{policy}: {refused}");
    }
    let straight = looped("{ measure: fix.remaining, ceiling: 3 }")
        .replace("  - { id: again, from: more, to: fix, condition: \"fix.more\" }\n", "");
    assert!(fails(&app, "process_create", json!({ "source": straight })).contains("no flow brings back"));
    let on_gate = looped("{}").replace("    data: { progress: {} }\n", "").replace(
        "{ id: more, kind: \"bpmn:exclusiveGateway\", name: More? }",
        "{ id: more, kind: \"bpmn:exclusiveGateway\", name: More?, data: { progress: { measure: fix.remaining, ceiling: 3 } } }",
    );
    assert!(fails(&app, "process_create", json!({ "source": on_gate })).contains("does no work"));
}
