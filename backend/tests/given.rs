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
    let command = r#"printf '{"text":"%s","path":"%s","dir":"%s","listed":%s}' "$(cat "$TG_GIVEN_DESIGN")" "$TG_GIVEN_DESIGN" "$TG_GIVEN" "$(cat "$TG_GIVEN_LIST")" > "$TG_OUTPUT"; test -z "$TG_GIVEN_TICKET""#;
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
