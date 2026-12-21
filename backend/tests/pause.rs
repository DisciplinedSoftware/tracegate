//! Pause, resume and stop: a person's hand on a whole run. While a run is paused nothing of it is
//! handed out and no person moves it; what already happened outside is still taken. A stopped run
//! ends for good, as stopped, and claims nothing.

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

/// Two commands, a message to wait for, then a person's sign-off.
const BUILD: &str = r#"
name: Build
nodes:
  - { id: start, kind: "bpmn:startEvent" }
  - { id: compile, kind: "bpmn:task", name: Compile, run: { command: ./compile } }
  - { id: test, kind: "bpmn:task", name: Test, run: { command: ./test } }
  - { id: approved, kind: "bpmn:intermediateEvent", name: Approved, data: { event_type: message, message: approved } }
  - { id: sign, kind: "bpmn:task", name: Sign off }
  - { id: end, kind: "bpmn:endEvent" }
edges:
  - { from: start, to: compile }
  - { from: compile, to: test }
  - { from: test, to: approved }
  - { from: approved, to: sign }
  - { from: sign, to: end }
"#;

fn process(app: &App, source: &str) -> Value {
    let p = run(app, "process_create", json!({ "source": source }));
    assert!(p["warnings"].as_array().is_none_or(|w| w.is_empty()), "{}", p["warnings"]);
    p
}

fn start(app: &App, p: &Value, name: &str) -> String {
    run(app, "item_create", json!({ "process_id": p["id"], "name": name }))["id"].as_str().unwrap().to_string()
}

fn item(app: &App, id: &str) -> Value {
    run(app, "item_get", json!({ "item_id": id }))
}

fn current(app: &App, id: &str) -> Vec<String> {
    item(app, id)["tracking"]["current"].as_array().unwrap().iter().map(|v| v["node_id"].as_str().unwrap().to_string()).collect()
}

fn claim(app: &App) -> Value {
    run(app, "job_claim", json!({ "worker": "w", "capabilities": ["result_contract", "protected"] }))["job"].clone()
}

fn done(app: &App, job: &Value) {
    run(app, "job_complete", json!({ "job_id": job["id"], "token": job["token"], "exit_code": 0 }));
}

#[test]
fn a_paused_run_is_handed_nothing_and_moved_by_no_one_until_it_is_resumed() {
    let app = App::temporary().unwrap();
    let p = process(&app, BUILD);
    let a = start(&app, &p, "a");
    start(&app, &p, "b");
    // A command is queued for it: there is something to pause.
    assert_eq!(item(&app, &a)["tracking"]["automated"], true);
    let listed = run(&app, "item_list", json!({ "process_id": p["id"] }));
    assert!(listed["items"].as_array().unwrap().iter().all(|i| i["automated"] == true), "{listed}");

    let refused = fails(&app, "item_resume", json!({ "item_id": a }));
    assert!(refused.contains("is not paused"), "{refused}");
    let paused = run(&app, "item_pause", json!({ "item_id": a, "actor": "ann", "reason": "the build machine is being moved" }));
    assert_eq!(paused["paused"]["paused_by"], "ann");
    assert_eq!(paused["paused"]["reason"], "the build machine is being moved");
    assert_eq!(paused["paused"]["inherited"], false);
    assert_eq!(paused["status"], "in_progress", "a pause is not a status of its own");
    let refused = fails(&app, "item_pause", json!({ "item_id": a }));
    assert!(refused.contains("already paused"), "{refused}");

    // The other run goes on; the paused one's command stays queued.
    let job = claim(&app);
    assert_eq!(job["item"]["name"], "b");
    assert!(claim(&app).is_null(), "a's command must not be handed out");
    assert_eq!(item(&app, &a)["tracking"]["actions"][0]["job"]["status"], "queued");
    let listed = run(&app, "item_list", json!({ "process_id": p["id"] }));
    let row = |name: &str| listed["items"].as_array().unwrap().iter().find(|i| i["name"] == name).unwrap().clone();
    assert_eq!(row("a")["paused"]["paused_by"], "ann");
    assert!(row("b")["paused"].is_null());
    done(&app, &job);

    // Resumed, it is handed out; a pause that begins while a command runs lets it finish.
    let resumed = run(&app, "item_resume", json!({ "item_id": a, "actor": "bob" }));
    assert!(resumed["paused"].is_null());
    assert_eq!(resumed["pauses"][0]["resumed_by"], "bob");
    assert_eq!(resumed["pauses"][0]["ended"], "resumed");
    let compile = claim(&app);
    assert_eq!(
        (compile["item"]["name"].as_str(), compile["node"]["id"].as_str()),
        (Some("a"), Some("compile")),
        "it kept its place"
    );
    let b_test = claim(&app);
    assert_eq!((b_test["item"]["name"].as_str(), b_test["node"]["id"].as_str()), (Some("b"), Some("test")));
    run(&app, "item_pause", json!({ "item_id": a }));
    done(&app, &compile);
    assert_eq!(current(&app, &a), ["test"], "the result was taken and the run moved to what follows");
    assert_eq!(item(&app, &a)["variables"]["compile"]["ok"], true);
    assert!(claim(&app).is_null(), "what follows is not handed out");
    done(&app, &b_test);

    // No person moves it either: not by closing, not by asking for another look.
    let refused = fails(&app, "state_close", json!({ "item_id": a, "node_id": "test" }));
    assert!(refused.contains("is paused; resume it first"), "{refused}");
    let refused = fails(&app, "item_advance", json!({ "item_id": a }));
    assert!(refused.contains("is paused"), "{refused}");
    // So is letting a loop go on after a correction: it is a person moving the run too.
    let refused = fails(&app, "progress_resume", json!({ "item_id": a, "node_id": "test", "reason": "corrected" }));
    assert!(refused.contains("is paused"), "{refused}");

    // A message that arrives is a fact: it is taken, and the run rests at the step after it.
    run(&app, "item_resume", json!({ "item_id": a }));
    done(&app, &claim(&app));
    assert_eq!(current(&app, &a), ["approved"]);
    run(&app, "item_pause", json!({ "item_id": a }));
    assert_eq!(run(&app, "message_publish", json!({ "name": "approved", "item_id": a }))["received_by"]["item_name"], "a");
    assert_eq!(current(&app, &a), ["sign"]);
    let refused = fails(&app, "state_close", json!({ "item_id": a, "node_id": "sign" }));
    assert!(refused.contains("is paused"), "{refused}");
    let resumed = run(&app, "item_resume", json!({ "item_id": a }));
    // It waits for a person's sign-off and nothing else: nothing goes by itself.
    assert_eq!(resumed["tracking"]["automated"], false);
    let ended = run(&app, "state_close", json!({ "item_id": a, "node_id": "sign" }));
    assert_eq!(ended["status"], "completed");
    assert_eq!(ended["pauses"].as_array().unwrap().len(), 3, "every pause is kept, from when to when");
    assert!(ended["pauses"].as_array().unwrap().iter().all(|p| p["resumed_at"].is_string()));
    let refused = fails(&app, "item_pause", json!({ "item_id": a }));
    assert!(refused.contains("has ended"), "{refused}");
}

#[test]
fn a_pause_ends_with_a_run_that_ends_while_paused() {
    let app = App::temporary().unwrap();
    let p = process(&app, "name: One\nnodes:\n  - { id: only, kind: \"bpmn:task\", name: Only, run: { command: ./only } }\n");
    let a = start(&app, &p, "a");
    let job = claim(&app);
    run(&app, "item_pause", json!({ "item_id": a }));
    done(&app, &job);
    let ended = item(&app, &a);
    assert_eq!(ended["status"], "completed");
    assert!(ended["paused"].is_null());
    assert_eq!(ended["pauses"][0]["ended"], "run ended");
}

const CALLER: &str = r#"
name: Caller
nodes:
  - { id: start, kind: "bpmn:startEvent" }
  - { id: call, kind: "bpmn:callActivity", name: Call unit, data: { called_process: Unit } }
  - { id: after, kind: "bpmn:task", name: After }
  - { id: end, kind: "bpmn:endEvent" }
edges:
  - { from: start, to: call }
  - { from: call, to: after }
  - { from: after, to: end }
"#;

const UNIT: &str = r#"
name: Unit
nodes:
  - { id: start, kind: "bpmn:startEvent" }
  - { id: work, kind: "bpmn:task", name: Work, run: { command: ./work } }
  - { id: check, kind: "bpmn:task", name: Check }
  - { id: end, kind: "bpmn:endEvent" }
edges:
  - { from: start, to: work }
  - { from: work, to: check }
  - { from: check, to: end }
"#;

fn child_of(app: &App, id: &str) -> String {
    item(app, id)["tracking"]["children"][0]["item_id"].as_str().expect("a called run").to_string()
}

#[test]
fn the_runs_a_paused_run_called_are_paused_with_it() {
    let app = App::temporary().unwrap();
    process(&app, UNIT);
    let caller = process(&app, CALLER);
    let top = start(&app, &caller, "top");
    let child = child_of(&app, &top);

    run(&app, "item_pause", json!({ "item_id": top, "actor": "ann" }));
    let view = item(&app, &child);
    assert_eq!(view["paused"]["inherited"], true);
    assert_eq!(view["paused"]["item_name"], "top");
    assert!(claim(&app).is_null(), "the called run's command is not handed out");
    let refused = fails(&app, "item_resume", json!({ "item_id": child }));
    assert!(refused.contains("paused with the run that called it, 'top'"), "{refused}");

    // A pause of its own keeps the called run paused when its caller goes on.
    run(&app, "item_pause", json!({ "item_id": child }));
    run(&app, "item_resume", json!({ "item_id": top }));
    assert!(claim(&app).is_null());
    assert_eq!(item(&app, &child)["paused"]["inherited"], false);
    run(&app, "item_resume", json!({ "item_id": child }));
    let job = claim(&app);
    assert_eq!(job["node"]["id"], "work");
    done(&app, &job);
    assert_eq!(current(&app, &child), ["check"]);
}

#[test]
fn an_outside_request_of_a_paused_run_is_not_handed_out() {
    let app = App::temporary().unwrap();
    let p = process(
        &app,
        r#"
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
"#,
    );
    let a = start(&app, &p, "a");
    run(&app, "item_pause", json!({ "item_id": a }));
    let claim = |app: &App| run(app, "external_claim", json!({ "owner": "outside", "types": ["batch"] }))["request"].clone();
    assert!(claim(&app).is_null());
    run(&app, "item_resume", json!({ "item_id": a }));
    assert_eq!(claim(&app)["node_id"], "batch");
}

#[test]
fn a_stopped_run_ends_for_good_with_everything_it_had_open() {
    let app = App::temporary().unwrap();
    process(&app, UNIT);
    let caller = process(&app, CALLER);
    let top = start(&app, &caller, "top");
    let child = child_of(&app, &top);
    let job = claim(&app);
    assert_eq!(job["node"]["id"], "work");

    run(&app, "item_pause", json!({ "item_id": top }));
    let stopped = run(&app, "item_stop", json!({ "item_id": top, "actor": "ann", "reason": "the release was called off" }));
    assert_eq!(stopped["status"], "completed");
    assert_eq!(stopped["outcome"], "stopped");
    assert!(stopped["paused"].is_null(), "its pause ended with it");
    assert_eq!(stopped["pauses"][0]["ended"], "run ended");
    assert!(stopped["tracking"]["current"].as_array().unwrap().is_empty());
    let history = run(&app, "item_history", json!({ "item_id": top })).to_string();
    assert!(history.contains("The run was stopped by ann: the release was called off."), "{history}");

    // The run it called is cancelled, and the command that ran is taken from its worker.
    let called = item(&app, &child);
    assert_eq!((called["status"].as_str(), called["outcome"].as_str()), (Some("completed"), Some("stopped")));
    assert_eq!(run(&app, "job_get", json!({ "job_id": job["id"] }))["status"], "cancelled");
    let late = app.run("job_complete", json!({ "job_id": job["id"], "token": job["token"], "exit_code": 0 }), "cli");
    assert!(late.is_err() || late.unwrap()["accepted"] != json!(true), "a late result moves nothing");
    assert_eq!(item(&app, &top)["status"], "completed");

    // Stopped is final.
    for op in ["item_stop", "item_pause", "item_resume"] {
        let refused = fails(&app, op, json!({ "item_id": top }));
        assert!(refused.contains("ended") || refused.contains("not paused"), "{op}: {refused}");
    }
}

#[test]
fn stopping_a_called_run_tells_the_state_that_called_it() {
    let app = App::temporary().unwrap();
    process(&app, UNIT);
    let caller = process(&app, CALLER);
    let top = start(&app, &caller, "top");
    let child = child_of(&app, &top);
    run(&app, "item_stop", json!({ "item_id": child }));
    assert_eq!(item(&app, &child)["outcome"], "stopped");
    let top_view = item(&app, &top);
    assert_eq!(top_view["status"], "in_progress");
    let problem = top_view["tracking"]["actions"][0]["problem"].as_str().unwrap_or_default().to_string();
    assert!(problem.contains("did not finish: it was stopped"), "{top_view}");
}

#[test]
fn a_run_that_has_not_started_can_be_stopped_too() {
    let app = App::temporary().unwrap();
    let p = process(&app, UNIT);
    let id = run(&app, "item_create", json!({ "process_id": p["id"], "name": "later", "start": false }))["id"]
        .as_str()
        .unwrap()
        .to_string();
    let refused = fails(&app, "item_pause", json!({ "item_id": id }));
    assert!(refused.contains("has not started"), "{refused}");
    let stopped = run(&app, "item_stop", json!({ "item_id": id }));
    assert_eq!((stopped["status"].as_str(), stopped["outcome"].as_str()), (Some("completed"), Some("stopped")));
}

const CONTRACT: &str = "{ version: 1, outcomes: { pass: { exit_codes: [0] }, fail: { exit_codes: [1] } } }";

#[test]
fn a_stopped_run_of_a_strict_process_ends_and_proves_nothing() {
    let app = App::temporary().unwrap();
    let source = r#"
name: Release
nodes:
  - { id: start, kind: "bpmn:startEvent" }
  - id: check
    kind: "bpmn:task"
    run: { command: ./check, allow_failure: true, result: CONTRACT }
    data: { mandatory: { accept: [pass] } }
  - { id: release, kind: "bpmn:task", name: Release, data: { requires: [check] } }
  - { id: end, kind: "bpmn:endEvent" }
edges:
  - { from: start, to: check }
  - { from: check, to: release }
  - { from: release, to: end }
"#
    .replace("CONTRACT", CONTRACT);
    let p = process(&app, &source);
    let id = start(&app, &p, "r1");
    let job = claim(&app);
    assert_eq!(job["node"]["id"], "check");
    let stopped = run(&app, "item_stop", json!({ "item_id": id }));
    assert_eq!((stopped["status"].as_str(), stopped["outcome"].as_str()), (Some("completed"), Some("stopped")));
    let gate = stopped["gates"]["gates"].as_array().unwrap().iter().find(|g| g["node_id"] == "check").unwrap().clone();
    assert_ne!(gate["state"], "accepted", "{gate}");
    assert_eq!(gate["state"], "cancelled", "{gate}");
}

fn count(report: &Value, key: &str) -> i64 {
    report["totals"]["counts"][key].as_i64().unwrap_or(0)
}

/// A run stopped after its first mandatory check passed, with another still ahead: the report
/// does not take what it had proven for the whole. What the stop cut off is owed and never done.
#[test]
fn a_stopped_run_is_never_counted_as_accepted_for_what_it_had_proven_so_far() {
    let app = App::temporary().unwrap();
    let source = r#"
name: Release
nodes:
  - { id: start, kind: "bpmn:startEvent" }
  - id: check
    kind: "bpmn:task"
    run: { command: ./check, allow_failure: true, result: CONTRACT }
    data: { mandatory: { accept: [pass] } }
  - { id: review, kind: "bpmn:task", name: Review }
  - id: recheck
    kind: "bpmn:task"
    run: { command: ./recheck, allow_failure: true, result: CONTRACT }
    data: { mandatory: { accept: [pass] } }
  - { id: end, kind: "bpmn:endEvent" }
edges:
  - { from: start, to: check }
  - { from: check, to: review }
  - { from: review, to: recheck }
  - { from: recheck, to: end }
"#
    .replace("CONTRACT", CONTRACT);
    let p = process(&app, &source);
    let project = p["project_id"].clone();
    let passes = |job: &Value| {
        run(
            &app,
            "job_complete",
            json!({ "job_id": job["id"], "token": job["token"], "exit_code": 0,
                    "result": { "tracegate_result": 1, "operation_id": job["operation_id"], "attempt_id": job["attempt_id"],
                                "definition_digest": job["definition_digest"], "outcome": "pass", "data": {}, "evidence": [] } }),
        );
    };

    // Open, at the review: one obligation accepted, one still ahead and undecided.
    let id = start(&app, &p, "r1");
    passes(&claim(&app));
    assert_eq!(current(&app, &id), ["review"]);
    let open = run(&app, "report_campaign", json!({ "project_id": project }));
    assert_eq!(
        (count(&open, "obligations.accepted"), count(&open, "obligations.undecided")),
        (1, 1),
        "{}",
        open["totals"]["counts"]
    );

    // Stopped there: the recheck it never reached is owed, not left out as a path not taken.
    let stopped = run(&app, "item_stop", json!({ "item_id": id, "actor": "ann" }));
    assert_eq!(stopped["outcome"], "stopped");
    let report = run(&app, "report_campaign", json!({ "project_id": project }));
    let counts = &report["totals"]["counts"];
    assert_eq!(count(&report, "runs.acceptance.accepted"), 0, "{counts}");
    assert_eq!(count(&report, "runs.acceptance.partial"), 1, "{counts}");
    assert_eq!((count(&report, "obligations.accepted"), count(&report, "obligations.cancelled")), (1, 1), "{counts}");
    assert_eq!(count(&report, "obligations.excluded"), 0, "{counts}");
    assert_eq!(report["totals"]["coverage"]["denominator"]["value"], 2, "{}", report["totals"]["coverage"]);

    // A run that goes all the way is accepted, beside it.
    let whole = start(&app, &p, "r2");
    passes(&claim(&app));
    run(&app, "state_close", json!({ "item_id": whole, "node_id": "review" }));
    passes(&claim(&app));
    assert_eq!(item(&app, &whole)["status"], "completed");
    let report = run(&app, "report_campaign", json!({ "project_id": project }));
    assert_eq!(count(&report, "runs.acceptance.accepted"), 1, "{}", report["totals"]["counts"]);
    assert_eq!(count(&report, "runs.acceptance.partial"), 1);

    // One stopped before anything of it ran owes every mandatory step of its route.
    let early = start(&app, &p, "r3");
    run(&app, "item_stop", json!({ "item_id": early }));
    let report = run(&app, "report_campaign", json!({ "project_id": project }));
    assert_eq!(count(&report, "runs.acceptance.accepted"), 1, "{}", report["totals"]["counts"]);
    assert_eq!(count(&report, "obligations.cancelled"), 3, "{}", report["totals"]["counts"]);
}

#[test]
fn a_protected_command_that_ran_when_its_run_was_stopped_is_left_to_settle() {
    let app = App::temporary().unwrap();
    let p = process(
        &app,
        r#"
name: Payment
nodes:
  - { id: start, kind: "bpmn:startEvent" }
  - id: post
    kind: "bpmn:task"
    name: Post payment
    run: { command: ./post, protected: true, result: { version: 1, outcomes: { posted: { exit_codes: [0] } } } }
  - { id: end, kind: "bpmn:endEvent" }
edges:
  - { from: start, to: post }
  - { from: post, to: end }
"#,
    );
    let id = start(&app, &p, "pay");
    let job = claim(&app);
    assert_eq!(job["node"]["id"], "post");
    let stopped = run(&app, "item_stop", json!({ "item_id": id }));
    assert_eq!(stopped["outcome"], "stopped");
    let job = run(&app, "job_get", json!({ "job_id": job["id"] }));
    assert_eq!(job["recovery"], "unresolved", "it may have had its effect: a person reconciles it ({job})");
}

#[test]
fn pauses_and_stops_are_journaled_and_the_store_still_verifies() {
    let dir = std::env::temp_dir().join(format!("tracegate-pause-{}", uuid::Uuid::new_v4().simple()));
    {
        let app = App::open(&dir).unwrap();
        let p = process(&app, UNIT);
        let a = start(&app, &p, "a");
        run(&app, "item_pause", json!({ "item_id": a, "actor": "ann" }));
        run(&app, "item_resume", json!({ "item_id": a, "actor": "ann" }));
        run(&app, "item_stop", json!({ "item_id": a, "actor": "ann" }));
        let proof = run(&app, "item_proof", json!({ "item_id": a })).to_string();
        assert!(proof.contains("pauses:"), "the pause is in the run's proof");
    }
    let report = tracegate::journal::verify_db(&dir.join("tracegate.db"), &[]).unwrap();
    assert!(report.ok(), "{:?}", report.problems);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_store_made_before_pauses_existed_takes_them_when_it_is_opened() {
    let dir = std::env::temp_dir().join(format!("tracegate-pause-old-{}", uuid::Uuid::new_v4().simple()));
    let id = {
        let app = App::open(&dir).unwrap();
        let p = process(&app, UNIT);
        start(&app, &p, "a")
    };
    {
        // As an earlier version left it: no table of pauses, and nothing that journals one.
        let conn = rusqlite::Connection::open(dir.join("tracegate.db")).unwrap();
        conn.execute_batch(
            "DROP TRIGGER journal_pauses_ins; DROP TRIGGER journal_pauses_upd; DROP TRIGGER journal_pauses_del; DROP TABLE pauses;",
        )
        .unwrap();
    }
    {
        let app = App::open(&dir).unwrap();
        assert!(item(&app, &id)["paused"].is_null());
        assert_eq!(claim(&app)["node"]["id"], "work", "nothing is held back in a store without pauses");
        run(&app, "item_pause", json!({ "item_id": id }));
        run(&app, "item_resume", json!({ "item_id": id }));
        assert_eq!(item(&app, &id)["pauses"].as_array().unwrap().len(), 1);
    }
    let report = tracegate::journal::verify_db(&dir.join("tracegate.db"), &[]).unwrap();
    assert!(report.ok(), "{:?}", report.problems);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn the_strict_run_a_stopped_run_called_ends_with_it() {
    let app = App::temporary().unwrap();
    let strict = r#"
name: Unit
nodes:
  - { id: start, kind: "bpmn:startEvent" }
  - id: work
    kind: "bpmn:task"
    run: { command: ./check, allow_failure: true, result: CONTRACT }
    data: { mandatory: { accept: [pass] } }
  - { id: end, kind: "bpmn:endEvent" }
edges:
  - { from: start, to: work }
  - { from: work, to: end }
"#
    .replace("CONTRACT", CONTRACT);
    process(&app, &strict);
    let caller = process(&app, CALLER);
    let top = start(&app, &caller, "top");
    let child = child_of(&app, &top);
    assert_eq!(claim(&app)["node"]["id"], "work");
    run(&app, "item_stop", json!({ "item_id": top }));
    let called = item(&app, &child);
    assert_eq!(
        (called["status"].as_str(), called["outcome"].as_str()),
        (Some("completed"), Some("stopped")),
        "nothing is left in progress with nothing open: {called}"
    );
}
