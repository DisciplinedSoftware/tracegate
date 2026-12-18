//! A store written by an earlier version is upgraded in place, twice without harm, and its open
//! work carries on with the behaviour it had: live definitions, ordinary retries and commands.

use serde_json::{Value, json};
use tracegate::db::App;

fn run(app: &App, op: &str, input: Value) -> Value {
    app.run(op, input.clone(), "cli").unwrap_or_else(|e| panic!("{op} {input} failed: {e}"))
}

struct Dir(std::path::PathBuf);
impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// A data directory holding the store of `tests/fixtures/store-0.1.0-dea3290.sql`.
fn legacy_store() -> Dir {
    let dir = std::env::temp_dir().join(format!("tracegate-legacy-{}", uuid::Uuid::new_v4().simple()));
    std::fs::create_dir_all(dir.join("blobs")).unwrap();
    let sql = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/store-0.1.0-dea3290.sql")).unwrap();
    let conn = rusqlite::Connection::open(dir.join("tracegate.db")).unwrap();
    conn.execute_batch(&sql).unwrap();
    Dir(dir)
}

fn item_named(app: &App, name: &str) -> Value {
    let items = run(app, "item_list", json!({}));
    let id =
        items["items"].as_array().unwrap().iter().find(|i| i["name"] == name).unwrap_or_else(|| panic!("no item {name}"))["id"]
            .clone();
    run(app, "item_get", json!({ "item_id": id }))
}

fn current(item: &Value) -> Vec<String> {
    item["tracking"]["current"].as_array().unwrap().iter().map(|v| v["node_id"].as_str().unwrap().to_string()).collect()
}

fn columns(app: &App, table: &str) -> Vec<String> {
    let conn = app.db.lock().unwrap();
    let mut stmt = conn.prepare("SELECT name FROM pragma_table_info(?1) ORDER BY cid").unwrap();
    stmt.query_map([table], |r| r.get(0)).unwrap().collect::<rusqlite::Result<_>>().unwrap()
}

#[test]
fn a_store_of_version_0_1_0_is_upgraded_and_its_open_work_resumes() {
    let dir = legacy_store();
    // Opening upgrades; opening again finds nothing left to do and changes nothing.
    let first = {
        let app = App::open(&dir.0).unwrap();
        ["items", "processes", "jobs", "documents"].map(|t| columns(&app, t))
    };
    let app = App::open(&dir.0).unwrap();
    assert_eq!(first, ["items", "processes", "jobs", "documents"].map(|t| columns(&app, t)));
    assert!(first[0].contains(&"snapshot_id".to_string()));

    // Nothing was pinned or protected by the upgrade.
    for item in run(&app, "item_list", json!({}))["items"].as_array().unwrap() {
        assert!(item["snapshot_id"].is_null(), "{item}");
    }
    let process = &run(&app, "process_list", json!({}))["processes"];
    assert!(process.as_array().unwrap().iter().all(|p| p["pin_items"] == false), "{process}");

    // The manual action closes as before.
    let review = item_named(&app, "at-review");
    assert_eq!(current(&review), ["review"]);
    let moved = run(&app, "state_close", json!({ "item_id": review["id"], "actor": "t" }));
    assert_eq!(current(&moved), ["build"]);

    // The job that was running under the old version still reports with its old token... the
    // fixture does not keep tokens in clear, so the lease is taken back as before instead.
    {
        let conn = app.db.lock().unwrap();
        conn.execute("UPDATE jobs SET lease_until = '2000-01-01T00:00:00.000Z' WHERE status = 'running'", []).unwrap();
    }
    app.tick().unwrap();
    let jobs = run(&app, "job_list", json!({ "status": "queued" }))["jobs"].as_array().unwrap().len();
    assert_eq!(jobs, 3, "the queued job, the lost one requeued without using up a retry, and the new one");
    // An old command job runs to completion with its old spec and a worker of today.
    let mut done = 0;
    loop {
        let job =
            run(&app, "job_claim", json!({ "worker": "today", "capabilities": ["result_contract", "protected"] }))["job"].clone();
        if job.is_null() {
            break;
        }
        assert_eq!(job["spec"]["command"], "echo built");
        run(&app, "job_complete", json!({ "job_id": job["id"], "token": job["token"], "exit_code": 0 }));
        done += 1;
    }
    assert_eq!(done, 3);
    let running = item_named(&app, "at-build-running");
    assert_eq!(current(&running), ["wait"]);
    assert_eq!(running["variables"]["build"]["ok"], true);

    // The message waits and the call activity resume.
    let sent = run(&app, "message_publish", json!({ "name": "go", "key": "at-message" }));
    assert_eq!(sent["delivered"], true, "{sent}");
    assert_eq!(current(&item_named(&app, "at-message")), ["call"]);
    let child = item_named(&app, "at-call / Call child");
    assert_eq!(current(&child), ["child_task"]);
    run(&app, "state_close", json!({ "item_id": child["id"], "actor": "t" }));
    let parent = item_named(&app, "at-call");
    assert_eq!(parent["status"], "completed");

    // Old items can be pinned from now on, next to the live ones.
    let pid = parent["process_id"].clone();
    let pinned = run(&app, "item_create", json!({ "process_id": pid, "name": "new pinned", "pin": true }));
    assert!(pinned["snapshot"]["digest"].is_string());
    // The imported DMN file survived the upgrade.
    assert_eq!(run(&app, "decision_list", json!({}))["decisions"].as_array().unwrap().len(), 1);
}
