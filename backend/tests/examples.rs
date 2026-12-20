//! The examples of result contracts, protected work and external actions run as their text says.
// Their commands are shell commands: the run is checked on Unix, and its helpers go unused elsewhere.
#![cfg_attr(not(unix), allow(unused))]

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use serde_json::{Value, json};
use tracegate::db::App;

fn run(app: &App, op: &str, input: Value) -> Value {
    app.run(op, input.clone(), "cli").unwrap_or_else(|e| panic!("{op} {input} failed: {e}"))
}

fn process_from(app: &App, template: &str, name: &str, pin: bool) -> Value {
    let templates = run(app, "template_list", json!({}));
    let t =
        templates["templates"].as_array().unwrap().iter().find(|t| t["name"] == template).unwrap_or_else(|| panic!("{template}"));
    let p = run(app, "process_create_from_template", json!({ "template_id": t["id"], "name": name }));
    assert!(p["warnings"].as_array().is_none_or(|w| w.is_empty()), "{template}: {}", p["warnings"]);
    if pin {
        run(app, "process_update", json!({ "process_id": p["id"], "pin_items": true }));
    }
    p
}

fn item(app: &App, id: &Value) -> Value {
    run(app, "item_get", json!({ "item_id": id }))
}

fn current(app: &App, id: &Value) -> Vec<String> {
    item(app, id)["tracking"]["current"].as_array().unwrap().iter().map(|v| v["node_id"].as_str().unwrap().to_string()).collect()
}

fn wait_for(app: &App, what: &str, done: &dyn Fn() -> bool) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    while !done() {
        assert!(std::time::Instant::now() < deadline, "timed out waiting for {what}");
        let _ = app.tick();
        std::thread::sleep(std::time::Duration::from_millis(25));
    }
}

#[cfg(unix)]
#[test]
fn the_examples_run_with_a_worker_and_a_responder() {
    use tracegate::worker::{self, Client, WorkerOptions};
    let app = Arc::new(App::temporary().unwrap());
    let added = tracegate::seed::seed(&app).unwrap();
    for name in ["Evidence check (example)", "Investigation and recheck (example)", "External batch (example)"] {
        assert!(added.iter().any(|a| a == name), "{name} seeded");
    }
    let stop = Arc::new(AtomicBool::new(false));
    let options = WorkerOptions {
        name: "examples".into(),
        pools: vec!["default".into()],
        workdir: app.data_dir.join("work"),
        poll: std::time::Duration::from_millis(20),
        lease_seconds: 30.0,
    };
    let threads = worker::spawn(Arc::new(Client::local(app.clone())), options, 2, stop.clone());

    // Evidence check, pinned: each declared outcome takes its own way.
    let p = process_from(&app, "Evidence check (example)", "Checks", true);
    let mut items = Vec::new();
    for (scenario, lands) in [("proven", "accept"), ("partial", "review"), ("blocked", "unblock"), ("unproven", "review")] {
        let it =
            run(&app, "item_create", json!({ "process_id": p["id"], "name": scenario, "variables": { "scenario": scenario } }));
        items.push((it["id"].clone(), scenario, lands));
    }
    for (id, scenario, lands) in &items {
        wait_for(&app, scenario, &|| current(&app, id) == [*lands]);
        let now = item(&app, id);
        assert_eq!(now["variables"]["check"]["outcome"], *scenario);
        assert!(now["snapshot"]["digest"].is_string(), "pinned");
        if *scenario != "blocked" {
            assert_eq!(now["variables"]["check"]["evidence"][0]["role"], "report");
        }
    }

    // Investigation and recheck: an unproven recheck sends it back once; then it is proven.
    let p = process_from(&app, "Investigation and recheck (example)", "Repairs", false);
    let it =
        run(&app, "item_create", json!({ "process_id": p["id"], "name": "repair-1", "variables": { "recheck": "unproven" } }));
    wait_for(&app, "the first recheck", &|| item(&app, &it["id"])["tracking"]["nodes"]["investigate"]["visits"] == 2);
    run(&app, "item_update", json!({ "item_id": it["id"], "variables": { "recheck": "proven" } }));
    wait_for(&app, "the repair to be proven", &|| item(&app, &it["id"])["status"] == "completed");
    let jobs = run(&app, "job_list", json!({ "item_id": it["id"] }))["jobs"].clone();
    let investigations: Vec<&Value> = jobs.as_array().unwrap().iter().filter(|j| j["node_id"] == "investigate").collect();
    assert!(investigations.iter().all(|j| j["spec"]["protected"] == true && j["fingerprint"].is_string()));
    assert_ne!(investigations[0]["operation_id"], investigations[1]["operation_id"], "each entry is its own operation");
    let other =
        run(&app, "item_create", json!({ "process_id": p["id"], "name": "repair-2", "variables": { "finding": "unknown" } }));
    wait_for(&app, "the escalation", &|| current(&app, &other["id"]) == ["escalate"]);
    assert_eq!(item(&app, &other["id"])["variables"]["investigate"]["outcome"], "investigation_required");

    // External batch: no worker takes it; a responder does.
    let p = process_from(&app, "External batch (example)", "Batches", false);
    let it = run(&app, "item_create", json!({ "process_id": p["id"], "name": "night-1", "variables": { "suite": "nightly" } }));
    let r = run(&app, "external_claim", json!({ "owner": "scheduler", "types": ["batch"] }))["request"].clone();
    assert_eq!(r["input"], json!({ "suite": "nightly" }));
    run(&app, "external_acknowledge", json!({ "request_id": r["id"], "token": r["token"], "external_run_id": "nightly-1" }));
    let report =
        run(&app, "document_add", json!({ "request_id": r["id"], "token": r["token"], "name": "report.md", "text": "40/40" }));
    let answer = run(
        &app,
        "external_submit",
        json!({ "request_id": r["id"], "token": r["token"], "operation_id": r["operation_id"],
        "result": { "tracegate_result": 1, "operation_id": r["operation_id"], "outcome": "proven", "data": {},
                    "evidence": [{ "role": "report", "document_id": report["id"] }] } }),
    );
    assert_eq!(answer["accepted"], true, "{answer}");
    assert_eq!(current(&app, &it["id"]), ["accept"]);

    stop.store(true, Ordering::Relaxed);
    for t in threads {
        t.join().unwrap();
    }
}

/// The manual port example is unchanged: same nodes, same flows as before this work.
#[test]
fn the_port_example_is_kept_as_it_was() {
    let source = include_str!("../../examples/codebase-port.yaml");
    let digest = tracegate::snapshot::sha256_hex(source.as_bytes());
    assert_eq!(digest, PORT_EXAMPLE_SHA256, "examples/codebase-port.yaml changed");
}

const PORT_EXAMPLE_SHA256: &str = "0a8879fce4ef484d26e4c4515336a25a08639af2515d1ec1ccce26a541285388";
