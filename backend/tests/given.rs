//! Commands are given the artifacts of earlier steps as files: what their step `uses` is frozen in
//! the job when it is queued, put in the job's folder by the worker and checked against its
//! SHA-256 before the command starts.
#![cfg(unix)]

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use serde_json::{Value, json};
use tracegate::db::App;
use tracegate::worker::{self, Client, WorkerOptions};

fn run(app: &App, op: &str, input: Value) -> Value {
    app.run(op, input.clone(), "cli").unwrap_or_else(|e| panic!("{op} {input} failed: {e}"))
}

fn item(app: &App, id: &str) -> Value {
    run(app, "item_get", json!({ "item_id": id }))
}

/// A design written by a person and handed in, then read by a command; a second artifact is a link.
const READ: &str = r#"
name: Design read by a command
nodes:
  - { id: start, kind: "bpmn:startEvent" }
  - id: write
    kind: "bpmn:task"
    name: Write the design
    data:
      asks:
        - { name: design, description: "The design" }
        - { name: ticket, description: "Where it is tracked", required: false }
  - id: check
    kind: "bpmn:task"
    name: Read the design
    data: { uses: [design, ticket, never_handed_in] }
    run:
      command: COMMAND
      retries: 0
  - { id: more, kind: "bpmn:task", name: More, data: { asks: [{ name: never_handed_in, required: false }] } }
edges:
  - { from: start, to: write }
  - { from: write, to: check }
  - { from: check, to: more }
"#;

/// Runs one worker until every job has ended.
fn work(app: &Arc<App>) {
    let stop = Arc::new(AtomicBool::new(false));
    let options = WorkerOptions {
        name: "reader".into(),
        pools: vec!["default".into()],
        workdir: app.data_dir.join("work"),
        poll: std::time::Duration::from_millis(20),
        lease_seconds: 30.0,
    };
    let threads = worker::spawn(Arc::new(Client::local(app.clone())), options, 1, stop.clone());
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    let done = || {
        run(app, "job_list", json!({}))["jobs"]
            .as_array()
            .unwrap()
            .iter()
            .all(|j| j["status"] == "succeeded" || j["status"] == "failed")
    };
    while !done() {
        assert!(std::time::Instant::now() < deadline, "the jobs did not end");
        std::thread::sleep(std::time::Duration::from_millis(25));
    }
    stop.store(true, Ordering::Relaxed);
    for t in threads {
        t.join().unwrap();
    }
}

fn handed(app: &App, source: &str, name: &str) -> (String, Value) {
    let p = run(app, "process_create", json!({ "source": source }));
    assert!(p["warnings"].as_array().is_none_or(|w| w.is_empty()), "{}", p["warnings"]);
    let id = run(app, "item_create", json!({ "process_id": p["id"], "name": "change 9" }))["id"].as_str().unwrap().to_string();
    let doc = run(app, "document_add", json!({ "item_id": id, "ask": "design", "name": name, "text": "the design\n" }));
    (id, doc)
}

#[test]
fn a_command_reads_as_files_the_artifacts_its_step_uses() {
    let app = Arc::new(App::temporary().unwrap());
    // What the command saw goes to its output: the file's content, where it was, and the list.
    let command = r#"printf '{"text":"%s","path":"%s","dir":"%s","listed":%s}' "$(cat "$TG_GIVEN_DESIGN")" "$TG_GIVEN_DESIGN" "$TG_GIVEN" "$(cat "$TG_ALL_GIVEN")" > "$TG_OUTPUT"; test -z "$TG_GIVEN_TICKET""#;
    let source = READ.replace("COMMAND", &format!("'{}'", command.replace('\'', "''")));
    // A name with what a path is made of is a file name all the same, inside the job's folder.
    let (id, doc) = handed(&app, &source, "../my design (v2).md");
    run(&app, "document_add", json!({ "item_id": id, "ask": "ticket", "name": "ticket", "url": "https://example.test/t/9" }));
    run(&app, "state_close", json!({ "item_id": id, "node_id": "write" }));

    // The job says which bytes it is given, before any worker has it.
    let queued = run(&app, "job_list", json!({ "item_id": id }))["jobs"][0].clone();
    let job = run(&app, "job_get", json!({ "job_id": queued["id"] }));
    let given = job["spec"]["given"].as_array().unwrap_or_else(|| panic!("{job}")).clone();
    assert_eq!(given.len(), 2, "what was never handed in is not given: {given:?}");
    assert_eq!(given[0]["name"], "design");
    assert_eq!(given[0]["document_id"], doc["id"]);
    assert_eq!(given[0]["sha256"], doc["sha256"]);
    assert_eq!(given[0]["from"], "write");
    assert_eq!(given[1]["name"], "ticket");
    assert_eq!(given[1]["locator"], "https://example.test/t/9");
    assert!(given[1].get("sha256").is_none());

    work(&app);
    let view = item(&app, &id);
    let check = &view["variables"]["check"];
    assert_eq!(check["ok"], true, "{}", run(&app, "job_get", json!({ "job_id": queued["id"] })));
    assert_eq!(check["text"], "the design");
    let path = check["path"].as_str().unwrap();
    assert!(path.ends_with("/given/design/my_design__v2_.md"), "{path}");
    assert!(path.starts_with(check["dir"].as_str().unwrap()), "{path}");
    // The list has both: the file with where it is, the link with its address only.
    assert_eq!(check["listed"][0]["path"], path);
    assert_eq!(check["listed"][0]["sha256"], doc["sha256"]);
    assert_eq!(check["listed"][1]["locator"], "https://example.test/t/9");
    assert!(check["listed"][1].get("path").is_none());
    assert_eq!(view["tracking"]["actions"][0]["node_id"], "more");
}

#[test]
fn a_file_that_is_no_longer_the_one_handed_in_is_not_given_to_the_command() {
    let app = Arc::new(App::temporary().unwrap());
    let source = READ.replace("COMMAND", "'true'");
    let (id, doc) = handed(&app, &source, "design.md");
    run(&app, "state_close", json!({ "item_id": id, "node_id": "write" }));
    // The stored content is changed behind Tracegate's back.
    let stored = app.blobs.path(doc["sha256"].as_str().unwrap());
    let mut permissions = std::fs::metadata(&stored).unwrap().permissions();
    #[allow(clippy::permissions_set_readonly_false)]
    permissions.set_readonly(false);
    std::fs::set_permissions(&stored, permissions).unwrap();
    std::fs::write(&stored, "another design\n").unwrap();

    work(&app);
    let job = run(&app, "job_list", json!({ "item_id": id }))["jobs"][0].clone();
    assert_eq!(job["status"], "failed", "{job}");
    let error = job["error"].as_str().unwrap();
    assert!(error.contains("given as 'design' is not the one the job was queued with"), "{error}");
    assert_eq!(item(&app, &id)["tracking"]["actions"][0]["node_id"], "check", "the command did not run");
}

#[test]
fn a_command_prepared_again_is_told_again_which_file_it_is_given() {
    let app = App::temporary().unwrap();
    let source = READ.replace("COMMAND", "'false'");
    let (id, first) = handed(&app, &source, "design.md");
    run(&app, "state_close", json!({ "item_id": id, "node_id": "write" }));
    let job = run(&app, "job_claim", json!({ "worker": "w" }))["job"].clone();
    assert_eq!(job["spec"]["given"][0]["sha256"], first["sha256"], "the worker is told which bytes");
    run(&app, "job_fail", json!({ "job_id": job["id"], "token": job["token"], "error": "exit code 1", "log": "" }));
    // A person asks for another run: the command is prepared again, and with it what it is given.
    run(&app, "job_retry", json!({ "job_id": job["id"] }));
    let again = run(&app, "job_get", json!({ "job_id": job["id"] }));
    assert_eq!(again["status"], "queued");
    assert_eq!(again["spec"]["given"][0]["document_id"], first["id"]);
}

/// A report a person hands in and a command checks: the step waits to be started, and a report
/// that does not pass sends the run back to it.
const CHECKED: &str = r#"
name: Report checked by a command
nodes:
  - { id: start, kind: "bpmn:startEvent" }
  - id: check
    kind: "bpmn:task"
    name: Hand in the report
    description: Hand in the report; it is checked for the word valid.
    trigger: manual
    data:
      asks:
        - { name: report, description: "The report" }
    run:
      command: 'grep -q valid "$TG_GIVEN_REPORT"'
      retries: 0
      ALLOW
  - { id: passed, kind: "bpmn:exclusiveGateway", name: Passed? }
  - { id: end, kind: "bpmn:endEvent" }
edges:
  - { from: start, to: check }
  - { from: check, to: passed }
  - { from: passed, to: end, name: "yes", condition: check.ok }
  - { from: passed, to: check, name: "no", condition: "not check.ok" }
"#;

fn fails(app: &App, op: &str, input: Value) -> String {
    match app.run(op, input.clone(), "cli") {
        Ok(v) => panic!("{op} {input} should have failed, gave {v}"),
        Err(e) => e.to_string(),
    }
}

fn report(app: &App, id: &str, text: &str) -> Value {
    run(app, "document_add", json!({ "item_id": id, "ask": "report", "name": "report.txt", "text": text, "author": "ann" }))
}

#[test]
fn a_command_checks_what_is_handed_in_and_a_refusal_asks_for_it_again() {
    let app = Arc::new(App::temporary().unwrap());
    let p = run(&app, "process_create", json!({ "source": CHECKED.replace("ALLOW", "allow_failure: true") }));
    assert!(p["warnings"].as_array().is_none_or(|w| w.is_empty()), "{}", p["warnings"]);
    let id = run(&app, "item_create", json!({ "process_id": p["id"], "name": "r1" }))["id"].as_str().unwrap().to_string();

    // The step waits to be started and says what it asks for; nothing goes by itself yet.
    let view = item(&app, &id);
    let a = &view["tracking"]["actions"][0];
    assert_eq!(a["action"], "start", "{a}");
    assert_eq!(a["asks"][0]["name"], "report");
    assert_eq!(view["tracking"]["automated"], false);
    let refused = fails(&app, "state_start", json!({ "item_id": id, "node_id": "check" }));
    assert!(refused.contains("asks for 'report' (The report) before its command runs"), "{refused}");
    // A command reads a file, not an address.
    let refused =
        fails(&app, "document_add", json!({ "item_id": id, "ask": "report", "name": "r", "url": "https://example.test/r" }));
    assert!(refused.contains("hand in a file, which the command is given, not a link"), "{refused}");

    // A report that does not pass: the command says so, and the run is back at the step, which asks anew.
    report(&app, &id, "draft\n");
    run(&app, "state_start", json!({ "item_id": id, "node_id": "check", "actor": "ann" }));
    // While the command has it, nothing is handed in or taken back.
    let refused = fails(&app, "document_add", json!({ "item_id": id, "ask": "report", "name": "late.txt", "text": "valid" }));
    assert!(refused.contains("is being checked by its command"), "{refused}");
    work(&app);
    let view = item(&app, &id);
    assert_eq!(view["variables"]["check"]["ok"], false);
    let a = &view["tracking"]["actions"][0];
    assert_eq!((a["node_id"].as_str(), a["action"].as_str()), (Some("check"), Some("start")), "{a}");
    assert_eq!(a["asks"][0]["documents"], json!([]), "a new stay asks anew");
    let refused = fails(&app, "state_start", json!({ "item_id": id, "node_id": "check" }));
    assert!(refused.contains("before its command runs"), "{refused}");

    // One that passes: the run goes on, and the step says which bytes its command was given.
    let good = report(&app, &id, "valid\n");
    run(&app, "state_start", json!({ "item_id": id, "node_id": "check" }));
    work(&app);
    let view = item(&app, &id);
    assert_eq!(view["status"], "completed", "{}", view["tracking"]);
    let check = &view["variables"]["check"];
    assert_eq!(check["ok"], true);
    assert_eq!(
        check["handed"],
        json!([{ "role": "report", "document_id": good["id"], "sha256": good["sha256"],
                                         "name": "report.txt", "verified": "bytes" }])
    );
}

#[test]
fn a_failed_check_takes_another_file_and_runs_again_on_it() {
    let app = Arc::new(App::temporary().unwrap());
    let p = run(&app, "process_create", json!({ "source": CHECKED.replace("ALLOW", "allow_failure: false") }));
    let id = run(&app, "item_create", json!({ "process_id": p["id"], "name": "r2" }))["id"].as_str().unwrap().to_string();
    let draft = report(&app, &id, "draft\n");
    run(&app, "state_start", json!({ "item_id": id, "node_id": "check" }));
    // Queued: what the command was given stays as it is, and the run has something going by itself.
    let refused = fails(&app, "document_delete", json!({ "document_id": draft["id"] }));
    assert!(refused.contains("is being checked by its command"), "{refused}");
    assert_eq!(item(&app, &id)["tracking"]["automated"], true);
    work(&app);
    let job = run(&app, "job_list", json!({ "item_id": id }))["jobs"][0].clone();
    assert_eq!(job["status"], "failed", "{job}");
    let view = item(&app, &id);
    assert_eq!(view["tracking"]["actions"][0]["node_id"], "check");
    assert_eq!(view["tracking"]["automated"], false, "a failed command waits for a person: nothing to pause");
    assert!(view["variables"].get("check").is_none(), "a failed command leaves no result");

    // The step is still open, its command ended: another file is taken, and the command run again on it.
    let good = report(&app, &id, "valid\n");
    run(&app, "job_retry", json!({ "job_id": job["id"] }));
    let again = run(&app, "job_get", json!({ "job_id": job["id"] }));
    let given = again["spec"]["given"].as_array().unwrap();
    assert_eq!(given.len(), 2, "both hand-ins of the stay: {given:?}");
    assert_eq!(given[1]["document_id"], good["id"], "the latest is the one $TG_GIVEN_REPORT names");
    work(&app);
    let view = item(&app, &id);
    assert_eq!(view["status"], "completed", "{}", view["tracking"]);
    assert_eq!(view["variables"]["check"]["handed"].as_array().unwrap().len(), 2);
}

#[test]
fn what_a_command_cannot_be_asked_for_is_refused_when_the_process_is_saved() {
    let app = App::temporary().unwrap();
    let refused = |source: String| fails(&app, "process_create", json!({ "source": source }));
    let base = CHECKED.replace("ALLOW", "allow_failure: true");
    // Without waiting to be started, the command would run before anything is handed in.
    let e = refused(base.replace("    trigger: manual\n", ""));
    assert!(e.contains("or a command that waits to be started by hand (trigger: manual)"), "{e}");
    // A command is given files: it reads no tick and no answer.
    let e = refused(base.replace(
        "- { name: report, description: \"The report\" }",
        "- { name: read, type: confirm, description: \"I read it\" }",
    ));
    assert!(e.contains("asks to confirm 'read', but a command closes it"), "{e}");
    // One name cannot be both what is handed in and what the command's result leaves.
    let e =
        refused(base.replace(
            "allow_failure: true",
            "result: { version: 1, outcomes: { fine: { exit_codes: [0], evidence: [report] } } }",
        ));
    assert!(e.contains("asks for 'report' and its command's result names evidence of that role too"), "{e}");
    // Each run of a repeated step would need its own.
    let e = refused(base.replace(
        "    data:\n      asks:",
        "    data:\n      multi_instance: { collection: modules, element: module }\n      asks:",
    ));
    assert!(e.contains("and repeats"), "{e}");
}

#[test]
fn a_failed_check_is_not_run_again_on_nothing() {
    let app = App::temporary().unwrap();
    let p = run(&app, "process_create", json!({ "source": CHECKED.replace("ALLOW", "allow_failure: false") }));
    let id = run(&app, "item_create", json!({ "process_id": p["id"], "name": "r3" }))["id"].as_str().unwrap().to_string();
    let draft = report(&app, &id, "draft\n");
    run(&app, "state_start", json!({ "item_id": id, "node_id": "check" }));
    let job = run(&app, "job_claim", json!({ "worker": "w" }))["job"].clone();
    run(&app, "job_fail", json!({ "job_id": job["id"], "token": job["token"], "error": "exit code 1", "log": "" }));
    // The refused file is taken back, and nothing is handed in instead.
    run(&app, "document_delete", json!({ "document_id": draft["id"] }));
    let refused = fails(&app, "job_retry", json!({ "job_id": job["id"] }));
    assert!(refused.contains("asks for 'report' (The report) before its command runs"), "{refused}");
    assert_eq!(run(&app, "job_get", json!({ "job_id": job["id"] }))["status"], "failed");
}

#[test]
fn a_result_contract_and_a_protected_command_keep_what_they_were_given() {
    let app = App::temporary().unwrap();
    // The check reports an outcome of a contract; what it was handed is kept beside it.
    let source = CHECKED
        .replace("ALLOW", "result: { version: 1, outcomes: { complete: { exit_codes: [0] }, lacking: { exit_codes: [1] } } }");
    let source = source
        .replace("condition: check.ok", "condition: check.outcome = \"complete\"")
        .replace("condition: \"not check.ok\"", "condition: check.outcome = \"lacking\"");
    let p = run(&app, "process_create", json!({ "source": source }));
    assert!(p["warnings"].as_array().is_none_or(|w| w.is_empty()), "{}", p["warnings"]);
    let id = run(&app, "item_create", json!({ "process_id": p["id"], "name": "r4" }))["id"].as_str().unwrap().to_string();
    let good = report(&app, &id, "valid\n");
    run(&app, "state_start", json!({ "item_id": id, "node_id": "check" }));
    let job = run(&app, "job_claim", json!({ "worker": "w", "capabilities": ["result_contract"] }))["job"].clone();
    assert_eq!(job["spec"]["given"][0]["handed"], true);
    run(
        &app,
        "job_complete",
        json!({ "job_id": job["id"], "token": job["token"], "exit_code": 0,
                "result": { "tracegate_result": 1, "operation_id": job["operation_id"], "outcome": "complete",
                            // What the command says it was handed is not what is kept.
                            "data": { "handed": "nothing" }, "evidence": [] } }),
    );
    let view = item(&app, &id);
    assert_eq!(view["status"], "completed", "{}", view["tracking"]);
    let check = &view["variables"]["check"];
    assert_eq!(check["outcome"], "complete");
    assert_eq!(check["handed"][0]["document_id"], good["id"], "{check}");
    assert_eq!(check["handed"][0]["sha256"], good["sha256"]);

    // A protected command is frozen with what it is given: its fingerprint covers the files.
    let protected = READ.replace(
        "command: COMMAND",
        "command: ./deploy\n      protected: true\n      result: { version: 1, outcomes: { done: { exit_codes: [0] } } }",
    );
    let (id, doc) = handed(&app, &protected, "design.md");
    run(&app, "state_close", json!({ "item_id": id, "node_id": "write" }));
    let queued = run(&app, "job_list", json!({ "item_id": id }))["jobs"][0].clone();
    let job = run(&app, "job_get", json!({ "job_id": queued["id"] }));
    assert_eq!(job["spec"]["protected"], true, "{job}");
    assert_eq!(job["spec"]["given"][0]["sha256"], doc["sha256"]);
    assert!(job["fingerprint"].as_str().is_some_and(|f| f.len() == 64), "{job}");
}

#[test]
fn closing_a_checked_step_by_hand_is_a_persons_word_and_says_so() {
    let app = App::temporary().unwrap();
    let p = run(&app, "process_create", json!({ "source": CHECKED.replace("ALLOW", "allow_failure: false") }));
    let id = run(&app, "item_create", json!({ "process_id": p["id"], "name": "r5" }))["id"].as_str().unwrap().to_string();
    // Not before it is started, and not without what it asks for.
    let refused = fails(&app, "state_close", json!({ "item_id": id, "node_id": "check" }));
    assert!(refused.contains("has not been started yet"), "{refused}");
    report(&app, &id, "draft\n");
    run(&app, "state_start", json!({ "item_id": id, "node_id": "check" }));
    let job = run(&app, "job_claim", json!({ "worker": "w" }))["job"].clone();
    run(&app, "job_fail", json!({ "job_id": job["id"], "token": job["token"], "error": "exit code 1", "log": "" }));
    // The command refused the file. A person who closes the step all the same passes it on their
    // own word: the result says it was by hand and by whom, not that the command accepted it.
    let closed = run(&app, "state_close", json!({ "item_id": id, "node_id": "check", "actor": "ann" }));
    let check = &closed["variables"]["check"];
    assert_eq!(check["manual"], true, "{check}");
    assert_eq!(check["actor"], "ann");
    assert_eq!(check["ok"], true);
    assert!(check.get("handed").is_none(), "no command was given these and accepted them: {check}");
    assert_eq!(check["evidence"][0]["role"], "report", "what was handed in is still on record");
}

#[test]
fn an_artifact_called_list_does_not_take_the_place_of_the_list_of_all() {
    let app = Arc::new(App::temporary().unwrap());
    let command = r#"printf '{"text":"%s","all":%s}' "$(cat "$TG_GIVEN_LIST")" "$(cat "$TG_ALL_GIVEN")" > "$TG_OUTPUT""#;
    let source = r#"
name: A list handed in
nodes:
  - { id: start, kind: "bpmn:startEvent" }
  - { id: write, kind: "bpmn:task", name: Write the list, data: { asks: [{ name: list }] } }
  - id: read
    kind: "bpmn:task"
    name: Read the list
    data: { uses: [list] }
    run: { command: COMMAND, retries: 0 }
edges:
  - { from: start, to: write }
  - { from: write, to: read }
"#
    .replace("COMMAND", &format!("'{}'", command.replace('\'', "''")));
    let p = run(&app, "process_create", json!({ "source": source }));
    let id = run(&app, "item_create", json!({ "process_id": p["id"], "name": "l1" }))["id"].as_str().unwrap().to_string();
    run(&app, "document_add", json!({ "item_id": id, "ask": "list", "name": "list.txt", "text": "one two" }));
    run(&app, "state_close", json!({ "item_id": id, "node_id": "write" }));
    work(&app);
    let read = item(&app, &id)["variables"]["read"].clone();
    assert_eq!(read["ok"], true, "{read}");
    assert_eq!(read["text"], "one two", "TG_GIVEN_LIST is the artifact called list");
    assert_eq!(read["all"][0]["name"], "list", "TG_ALL_GIVEN is the list of everything given");
}
