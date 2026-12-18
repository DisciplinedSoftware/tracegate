//! The workspace store: what a data directory may hold, who may open it, and what it keeps
//! across a restart. Projects and campaigns scope what a process can reach.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde_json::{Value, json};
use tracegate::db::{App, StoreBusy, StoreIncompatible};

fn run(app: &App, op: &str, input: Value) -> Value {
    app.run(op, input.clone(), "cli").unwrap_or_else(|e| panic!("{op} {input} failed: {e}"))
}

fn fails(app: &App, op: &str, input: Value) -> String {
    app.run(op, input.clone(), "cli").err().unwrap_or_else(|| panic!("{op} {input} should fail")).to_string()
}

struct Dir(PathBuf);
impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn scratch(name: &str) -> Dir {
    Dir(std::env::temp_dir().join(format!("tracegate-{name}-{}", uuid::Uuid::new_v4().simple())))
}

/// Every file under `dir` with its bytes, to see that nothing changed.
fn contents(dir: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    let mut out = BTreeMap::new();
    let mut todo = vec![dir.to_path_buf()];
    while let Some(d) = todo.pop() {
        for entry in std::fs::read_dir(&d).unwrap().flatten() {
            let path = entry.path();
            if path.is_dir() {
                todo.push(path);
            } else {
                out.insert(path.strip_prefix(dir).unwrap().to_path_buf(), std::fs::read(&path).unwrap());
            }
        }
    }
    out
}

#[test]
fn the_store_of_an_earlier_tracegate_is_refused_and_left_untouched() {
    let dir = scratch("legacy");
    std::fs::create_dir_all(dir.0.join("blobs")).unwrap();
    std::fs::write(dir.0.join("blobs/doc_1"), b"evidence").unwrap();
    let sql = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/store-0.1.0-dea3290.sql")).unwrap();
    rusqlite::Connection::open(dir.0.join("tracegate.db")).unwrap().execute_batch(&sql).unwrap();
    let before = contents(&dir.0);

    let error = App::open(&dir.0).err().expect("an earlier store is not opened");
    let refused = error.downcast_ref::<StoreIncompatible>().expect("refused as incompatible");
    assert!(refused.reason.contains("earlier Tracegate"), "{error}");
    assert!(error.to_string().contains("Nothing in it was changed"), "{error}");
    assert_eq!(contents(&dir.0), before, "not a byte was written, not even a lock file");
}

#[test]
fn a_directory_of_something_else_or_of_a_newer_store_is_refused() {
    let other = scratch("other");
    std::fs::create_dir_all(&other.0).unwrap();
    std::fs::write(other.0.join("notes.txt"), "mine").unwrap();
    let error = App::open(&other.0).err().unwrap();
    assert!(error.downcast_ref::<StoreIncompatible>().is_some(), "{error}");
    assert_eq!(contents(&other.0).len(), 1);

    let newer = scratch("newer");
    std::fs::create_dir_all(&newer.0).unwrap();
    std::fs::write(
        newer.0.join("workspace.json"),
        r#"{"format":"tracegate-workspace","version":2,"workspace_id":"ws_x","created_at":"2030-01-01T00:00:00Z"}"#,
    )
    .unwrap();
    let error = App::open(&newer.0).err().unwrap();
    assert!(error.to_string().contains("store version 2"), "{error}");
}

#[test]
fn one_process_owns_a_workspace_and_its_data_outlives_it() {
    let dir = scratch("owner");
    let (workspace, process) = {
        let app = App::open(&dir.0).unwrap();
        // While it is open, nobody else opens it: not this process, not another one.
        let error = App::open(&dir.0).err().expect("a second owner is refused");
        assert!(error.downcast_ref::<StoreBusy>().is_some(), "{error}");
        let p =
            run(&app, "process_create", json!({ "source": "name: Kept\nnodes:\n  - { id: a, kind: \"bpmn:task\", name: A }\n" }));
        (app.workspace_id.clone(), p["id"].as_str().unwrap().to_string())
    };
    // Closed, it opens again: the same workspace, with what was made in it.
    let app = App::open(&dir.0).unwrap();
    assert_eq!(app.workspace_id, workspace);
    assert_eq!(run(&app, "process_get", json!({ "process_id": process }))["name"], "Kept");
    let marker: Value = serde_json::from_str(&std::fs::read_to_string(dir.0.join("workspace.json")).unwrap()).unwrap();
    assert_eq!((marker["format"].as_str(), marker["version"].as_u64()), (Some("tracegate-workspace"), Some(1)));
    assert_eq!(marker["workspace_id"], workspace.as_str());
}

const CHECK: &str = "name: Check\nnodes:\n  - { id: look, kind: \"bpmn:task\", name: Look }\n";
const CALLER: &str =
    "name: Release\nnodes:\n  - { id: check, kind: \"bpmn:callActivity\", name: Check it, data: { called_process: Check } }\n";

#[test]
fn processes_belong_to_projects_and_call_only_their_own() {
    let app = App::temporary().unwrap();
    let listed = run(&app, "project_list", json!({}));
    let first = listed["default_project_id"].as_str().unwrap().to_string();
    assert_eq!(listed["projects"][0]["name"], "First project");

    // Without a project, a process goes to the default one; templates belong to none.
    let check = run(&app, "process_create", json!({ "source": CHECK }));
    assert_eq!(check["project_id"], first.as_str());
    let template = run(&app, "process_create", json!({ "source": CHECK, "is_template": true }));
    assert!(template["project_id"].is_null());
    assert!(
        fails(&app, "process_create", json!({ "source": CHECK, "is_template": true, "project_id": first }))
            .contains("no project")
    );

    // Another project: its process calls `Check`, which exists only in the first project.
    let other = run(&app, "project_create", json!({ "name": "Other" }))["id"].as_str().unwrap().to_string();
    let caller = run(&app, "process_create", json!({ "source": CALLER, "project_id": other }));
    let item = run(&app, "item_create", json!({ "process_id": caller["id"], "name": "x" }));
    let problems = item["tracking"]["problems"].to_string();
    assert!(problems.contains("does not exist in this project"), "{problems}");
    // By id it is not found either.
    let by_id = CALLER.replace("called_process: Check", &format!("called_process: {}", check["id"].as_str().unwrap()));
    let caller = run(&app, "process_create", json!({ "source": by_id, "project_id": other, "name": "By id" }));
    let item = run(&app, "item_create", json!({ "process_id": caller["id"], "name": "y" }));
    assert!(item["tracking"]["problems"].to_string().contains("does not exist in this project"));
    // In the first project the same call works.
    let caller = run(&app, "process_create", json!({ "source": CALLER }));
    let item = run(&app, "item_create", json!({ "process_id": caller["id"], "name": "z" }));
    assert_eq!(item["tracking"]["problems"], json!([]));
    assert_eq!(item["tracking"]["actions"][0]["child"]["status"], "in_progress");

    // Lists and the overview report narrow to a project.
    let mine = run(&app, "process_list", json!({ "project_id": other }));
    assert_eq!(mine["processes"].as_array().unwrap().len(), 2);
    let overview = run(&app, "report_overview", json!({ "project_id": other }));
    assert_eq!(overview["items"].as_array().unwrap().len(), 2, "{overview}");

    // Renaming keeps the id; an archived project takes nothing new; the default one is not archived.
    let renamed = run(&app, "project_update", json!({ "project_id": other, "name": "Renamed" }));
    assert_eq!((renamed["id"].as_str(), renamed["name"].as_str()), (Some(other.as_str()), Some("Renamed")));
    run(&app, "project_update", json!({ "project_id": other, "archived": true }));
    assert!(fails(&app, "process_create", json!({ "source": CHECK, "project_id": other })).contains("archived"));
    assert!(fails(&app, "project_update", json!({ "project_id": first, "archived": true })).contains("default project"));
    assert_eq!(run(&app, "project_list", json!({}))["projects"].as_array().unwrap().len(), 1);
    assert_eq!(run(&app, "project_list", json!({ "include_archived": true }))["projects"].as_array().unwrap().len(), 2);
    // Its processes and their history are all still there.
    assert_eq!(run(&app, "project_get", json!({ "project_id": other }))["item_count"], 2);
}

#[test]
fn campaigns_group_runs_of_one_project_and_called_items_join_them() {
    let app = App::temporary().unwrap();
    let first = run(&app, "project_list", json!({}))["default_project_id"].as_str().unwrap().to_string();
    run(&app, "process_create", json!({ "source": CHECK }));
    let caller = run(&app, "process_create", json!({ "source": CALLER }));
    let campaign = run(&app, "campaign_create", json!({ "project_id": first, "name": "Autumn release" }));
    let item = run(&app, "item_create", json!({ "process_id": caller["id"], "name": "r1", "campaign_id": campaign["id"] }));
    let child = item["tracking"]["actions"][0]["child"]["item_id"].as_str().unwrap().to_string();
    let child_campaign: Option<String> =
        app.db.lock().unwrap().query_row("SELECT campaign_id FROM items WHERE id = ?1", [&child], |r| r.get(0)).unwrap();
    assert_eq!(child_campaign.as_deref(), campaign["id"].as_str(), "the called item is part of the campaign");
    let listed = run(&app, "campaign_list", json!({ "project_id": first }));
    assert_eq!(listed["campaigns"][0]["item_count"], 2);

    // A campaign of another project cannot hold this process's items.
    let other = run(&app, "project_create", json!({ "name": "Other" }))["id"].as_str().unwrap().to_string();
    let foreign = run(&app, "campaign_create", json!({ "project_id": other, "name": "Elsewhere" }));
    let error = fails(&app, "item_create", json!({ "process_id": caller["id"], "name": "r2", "campaign_id": foreign["id"] }));
    assert!(error.contains("another project"), "{error}");
    let renamed = run(&app, "campaign_update", json!({ "campaign_id": campaign["id"], "name": "Winter release" }));
    assert_eq!((renamed["id"].clone(), renamed["name"].clone()), (campaign["id"].clone(), json!("Winter release")));
}

const STRICT: [&str; 2] = ["result_contract", "protected"];

#[test]
fn work_running_when_the_owner_stopped_is_lost_at_once_on_the_next_start() {
    let dir = scratch("restart");
    let source = r#"
name: Restart
nodes:
  - { id: start, kind: "bpmn:startEvent" }
  - { id: plain, kind: "bpmn:task", name: Plain, run: { command: "true" } }
  - id: post
    kind: "bpmn:task"
    name: Post
    run:
      command: "true"
      protected: true
      result: { version: 1, outcomes: { posted: { exit_codes: [0] } } }
  - { id: end, kind: "bpmn:endEvent" }
edges:
  - { from: start, to: plain }
  - { from: plain, to: post }
  - { from: post, to: end }
"#;
    let (item, plain) = {
        let app = App::open(&dir.0).unwrap();
        let p = run(&app, "process_create", json!({ "source": source }));
        let item = run(&app, "item_create", json!({ "process_id": p["id"], "name": "x" }))["id"].as_str().unwrap().to_string();
        let job = run(&app, "job_claim", json!({ "worker": "desktop-1", "lease_seconds": 3600 }))["job"].clone();
        assert_eq!(job["node"]["id"], "plain");
        (item, job)
        // The owner stops with the command still running (a crash, a power cut).
    };
    let app = App::open(&dir.0).unwrap();
    // Its lease had an hour to go, but the process that ran it is gone: it is lost on the first tick.
    assert!(app.tick().unwrap() >= 1);
    let job = run(&app, "job_get", json!({ "job_id": plain["id"] }));
    assert_eq!(job["status"], "queued", "an ordinary command is queued again: {job}");
    // A report from the attempt of the stopped owner is refused: that attempt is fenced off.
    let late = app.run(
        "job_complete",
        json!({ "job_id": plain["id"], "token": plain["token"], "exit_code": 0, "output": {} }),
        "worker",
    );
    assert!(late.is_err(), "the old attempt cannot report");
    let again = run(&app, "job_claim", json!({ "worker": "desktop-1" }))["job"].clone();
    run(&app, "job_complete", json!({ "job_id": again["id"], "token": again["token"], "exit_code": 0, "output": {} }));

    // A protected command running at the stop is not run again by itself: it waits to be reconciled.
    let posted =
        run(&app, "job_claim", json!({ "worker": "desktop-1", "capabilities": STRICT, "lease_seconds": 3600 }))["job"].clone();
    assert_eq!(posted["node"]["id"], "post");
    drop(app);
    let app = App::open(&dir.0).unwrap();
    app.tick().unwrap();
    let job = run(&app, "job_get", json!({ "job_id": posted["id"] }));
    assert_eq!(job["recovery"], "unresolved", "{job}");
    assert!(run(&app, "job_claim", json!({ "worker": "desktop-1", "capabilities": STRICT }))["job"].is_null());
    let now = run(&app, "item_get", json!({ "item_id": item }));
    assert_eq!(now["tracking"]["current"][0]["node_id"], "post");
}
