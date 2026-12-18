//! Slice A's acceptance: with no network and no sharing set up, a person authors a nested
//! workflow, runs it, stops the desktop during a wait, starts it again, finishes the run and
//! reads its history. Everything goes through the workspace on disk; nothing listens anywhere.
//!
//! This file holds a single test: it moves the clock of its whole process on.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use tracegate::db::App;
use tracegate::worker::{self, Client, WorkerOptions};

fn run(app: &App, op: &str, input: Value) -> Value {
    app.run(op, input.clone(), "cli").unwrap_or_else(|e| panic!("{op} {input} failed: {e}"))
}

fn current(app: &App, id: &str) -> Vec<String> {
    let item = run(app, "item_get", json!({ "item_id": id }));
    let mut out: Vec<String> =
        item["tracking"]["current"].as_array().unwrap().iter().map(|v| v["node_id"].as_str().unwrap().to_string()).collect();
    out.sort();
    out
}

fn wait_until(what: &str, mut done: impl FnMut() -> bool) {
    let until = Instant::now() + Duration::from_secs(30);
    while !done() {
        assert!(Instant::now() < until, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// The desktop's runtime, as the host runs it: the store, its clock and its workers.
struct Desktop {
    app: Arc<App>,
    stop: Arc<AtomicBool>,
    threads: Vec<std::thread::JoinHandle<()>>,
}

impl Desktop {
    fn start(dir: &std::path::Path) -> Desktop {
        let app = Arc::new(App::open(dir).expect("the workspace opens"));
        let stop = Arc::new(AtomicBool::new(false));
        let mut threads = worker::spawn(
            Arc::new(Client::local(app.clone())),
            WorkerOptions {
                name: "desktop".into(),
                pools: vec!["default".into()],
                workdir: dir.join("work"),
                poll: Duration::from_millis(50),
                lease_seconds: 60.0,
            },
            1,
            stop.clone(),
        );
        let (clock_app, clock_stop) = (app.clone(), stop.clone());
        threads.push(std::thread::spawn(move || {
            while !clock_stop.load(Ordering::Relaxed) {
                clock_app.tick().unwrap();
                std::thread::sleep(Duration::from_millis(50));
            }
        }));
        Desktop { app, stop, threads }
    }

    /// Stops it the way the host does: workers and clock first, then the store is let go.
    fn stop(self) {
        self.stop.store(true, Ordering::Relaxed);
        for t in self.threads {
            t.join().unwrap();
        }
        assert_eq!(Arc::strong_count(&self.app), 1, "nothing else holds the store");
    }
}

const CHECK: &str = r#"
name: Check one unit
nodes:
  - { id: start, kind: "bpmn:startEvent" }
  - { id: cool_down, kind: "bpmn:intermediateEvent", name: Cool down, data: { event_type: timer, duration: 2h } }
  - { id: measure, kind: "bpmn:task", name: Measure, run: { command: "echo measured" } }
  - { id: end, kind: "bpmn:endEvent" }
edges:
  - { from: start, to: cool_down }
  - { from: cool_down, to: measure }
  - { from: measure, to: end }
"#;

const RELEASE: &str = r#"
name: Release
nodes:
  - { id: start, kind: "bpmn:startEvent" }
  - { id: prepare, kind: "bpmn:subProcess", name: Prepare }
  - { id: s, kind: "bpmn:startEvent", parent: prepare }
  - { id: check, kind: "bpmn:callActivity", name: Check the unit, parent: prepare, data: { called_process: Check one unit } }
  - { id: e, kind: "bpmn:endEvent", parent: prepare }
  - { id: approve, kind: "bpmn:task", name: Approve }
  - { id: end, kind: "bpmn:endEvent" }
edges:
  - { from: start, to: prepare }
  - { from: s, to: check }
  - { from: check, to: e }
  - { from: prepare, to: approve }
  - { from: approve, to: end }
"#;

#[test]
fn a_nested_workflow_runs_offline_across_a_restart_during_a_wait() {
    // No sharing configuration exists and nothing is reachable: the network is never touched.
    let dir = std::env::temp_dir().join(format!("tracegate-offline-{}", uuid::Uuid::new_v4().simple()));
    let desktop = Desktop::start(&dir);
    let app = desktop.app.clone();
    let project = run(&app, "project_create", json!({ "name": "Releases" }))["id"].as_str().unwrap().to_string();
    run(&app, "process_create", json!({ "source": CHECK, "project_id": project }));
    let release = run(&app, "process_create", json!({ "source": RELEASE, "project_id": project }));
    let campaign = run(&app, "campaign_create", json!({ "project_id": project, "name": "December" }));
    let item = run(&app, "item_create", json!({ "process_id": release["id"], "name": "v1", "campaign_id": campaign["id"] }));
    let id = item["id"].as_str().unwrap().to_string();
    let child = item["tracking"]["children"][0]["item_id"].as_str().unwrap().to_string();
    // The child waits two hours; the parent waits in its sub-process for the child.
    assert_eq!(current(&app, &child), ["cool_down"]);
    assert_eq!(current(&app, &id), ["check"]);
    drop(app);

    // The desktop stops during the wait. Nothing of it runs any more: the store is free.
    desktop.stop();

    // Started again two hours and a bit later, it picks up where it was.
    tracegate::db::advance_clock_for_tests(2.0 * 3600.0 + 60.0);
    let desktop = Desktop::start(&dir);
    let app = desktop.app.clone();
    wait_until("the timer to fire and the command to run", || current(&app, &child).is_empty());
    let kid = run(&app, "item_get", json!({ "item_id": child }));
    assert_eq!(kid["status"], "completed");
    assert_eq!(kid["variables"]["measure"]["ok"], true, "{}", kid["variables"]);
    assert_eq!(current(&app, &id), ["approve"]);
    run(&app, "state_close", json!({ "item_id": id, "actor": "owner" }));
    let done = run(&app, "item_get", json!({ "item_id": id }));
    assert_eq!(done["status"], "completed");

    // Its history: every state it went through, in order, the child's too.
    let history = run(&app, "item_history", json!({ "item_id": id }));
    let visited: Vec<&str> = history["visits"].as_array().unwrap().iter().map(|v| v["node_id"].as_str().unwrap()).collect();
    assert_eq!(visited, ["start", "prepare", "s", "check", "e", "approve", "end"], "{history}");
    let kid_history = run(&app, "item_history", json!({ "item_id": child }));
    let visited: Vec<&str> = kid_history["visits"].as_array().unwrap().iter().map(|v| v["node_id"].as_str().unwrap()).collect();
    assert_eq!(visited, ["start", "cool_down", "measure", "end"]);
    let jobs = kid_history["jobs"].as_array().unwrap();
    assert!(jobs.iter().any(|j| j["node_id"] == "measure" && j["status"] == "succeeded"), "{jobs:?}");
    let overview = run(&app, "report_overview", json!({ "project_id": project }));
    assert_eq!(overview["summary"]["by_status"]["completed"], 2, "{}", overview["summary"]);
    drop(app);
    desktop.stop();
    let _ = std::fs::remove_dir_all(&dir);
}
