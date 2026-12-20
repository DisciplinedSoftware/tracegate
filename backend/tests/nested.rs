//! A nested process from authoring to what readers see (plan, slice H): an exclusive alternative,
//! a sub-process with an interrupting boundary event, a parallel fork and join, and a repeated
//! child (a multi-instance call activity). It round-trips through YAML, JSON and BPMN, runs pinned,
//! is edited while its items keep their history, and its history is read one scope at a time, on
//! the desktop and in a published revision.

use std::collections::BTreeSet;
use std::sync::Arc;

use serde_json::{Value, json};
use tracegate::db::App;
use tracegate::publish::{secrets, send};
use tracegate_share::{Config, Share};

fn run(app: &App, op: &str, input: Value) -> Value {
    app.run(op, input.clone(), "cli").unwrap_or_else(|e| panic!("{op} {input} failed: {e}"))
}

const UNIT: &str = r#"
name: Unit check
nodes:
  - { id: u_start, kind: "bpmn:startEvent" }
  - { id: test, kind: "bpmn:task", name: Test the unit, data: { task_type: user } }
  - { id: u_end, kind: "bpmn:endEvent" }
edges:
  - { from: u_start, to: test }
  - { from: test, to: u_end }
"#;

const TRAIN: &str = r#"
name: Release train
nodes:
  - { id: start, kind: "bpmn:startEvent" }
  - { id: prepare, kind: "bpmn:task", name: Prepare, data: { task_type: user } }
  - { id: route, kind: "bpmn:exclusiveGateway", name: Which review? }
  - { id: quick, kind: "bpmn:task", name: Quick check, data: { task_type: user } }
  - { id: review, kind: "bpmn:subProcess", name: Full review }
  - { id: r_start, kind: "bpmn:startEvent", parent: review }
  - { id: read, kind: "bpmn:task", name: Read the change, parent: review, data: { task_type: user } }
  - { id: r_end, kind: "bpmn:endEvent", parent: review }
  - { id: withdrawn, kind: "bpmn:boundaryEvent", name: Withdrawn, attached_to: review, data: { event_type: message, message: withdrawn } }
  - { id: tidy, kind: "bpmn:task", name: Tidy up, data: { task_type: user } }
  - { id: stopped, kind: "bpmn:endEvent", name: Stopped }
  - { id: merge, kind: "bpmn:exclusiveGateway" }
  - { id: fork, kind: "bpmn:parallelGateway" }
  - { id: notes, kind: "bpmn:task", name: Write notes, data: { task_type: user } }
  - { id: units, kind: "bpmn:callActivity", name: Check each unit, data: { called_process: Unit check, multi_instance: { collection: units, element: unit } } }
  - { id: join, kind: "bpmn:parallelGateway" }
  - { id: end, kind: "bpmn:endEvent" }
edges:
  - { from: start, to: prepare }
  - { from: prepare, to: route }
  - { id: to_quick, from: route, to: quick, name: quick, condition: "route = 'quick'" }
  - { id: to_review, from: route, to: review, name: full }
  - { from: r_start, to: read }
  - { from: read, to: r_end }
  - { from: withdrawn, to: tidy }
  - { from: tidy, to: stopped }
  - { from: quick, to: merge }
  - { from: review, to: merge }
  - { from: merge, to: fork }
  - { from: fork, to: notes }
  - { from: fork, to: units }
  - { from: notes, to: join }
  - { from: units, to: join }
  - { from: join, to: end }
"#;

/// What a diagram means, without where it is drawn: nodes and flows by what they connect.
fn meaning(graph: &Value) -> (BTreeSet<String>, BTreeSet<String>) {
    let s = |v: &Value| v.as_str().unwrap_or("").to_string();
    let nodes = graph["nodes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|n| {
            format!("{} {} [{}] in={} on={}", s(&n["id"]), s(&n["kind"]), s(&n["name"]), s(&n["parent"]), s(&n["attached_to"]))
        })
        .collect();
    let edges = graph["edges"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| e["kind"].as_str().unwrap_or("bpmn:sequenceFlow") == "bpmn:sequenceFlow")
        .map(|e| format!("{}->{} [{}] if {}", s(&e["source"]), s(&e["target"]), s(&e["name"]), s(&e["condition"])))
        .collect();
    (nodes, edges)
}

fn names(visits: &Value) -> Vec<String> {
    visits.as_array().unwrap().iter().map(|v| v["node_id"].as_str().unwrap().to_string()).collect()
}

fn close(app: &App, item: &str, node: &str) {
    run(app, "state_close", json!({ "item_id": item, "node_id": node, "actor": "pl" }));
}

#[test]
fn a_nested_process_round_trips_runs_pinned_and_is_read_one_scope_at_a_time() {
    // One store for the whole test binary: it is global, and tests run side by side (each keeps its
    // credential under its own service's address).
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| secrets::use_store(Arc::new(secrets::MemoryStore::default())));
    let dir = std::env::temp_dir().join(format!("tg-nested-{}", uuid::Uuid::new_v4().simple()));
    let app = App::open(&dir).unwrap();
    let project = run(&app, "project_create", json!({ "name": "Nested" }))["id"].as_str().unwrap().to_string();
    let unit = run(&app, "process_create", json!({ "project_id": project, "source": UNIT }))["id"].as_str().unwrap().to_string();
    let created = run(&app, "process_create", json!({ "project_id": project, "source": TRAIN }));
    assert_eq!(created["warnings"], json!([]), "{}", created["warnings"]);
    let train = created["id"].as_str().unwrap().to_string();
    let original = meaning(&created["graph"]);

    // Authored once, it means the same after each format.
    for format in ["yaml", "json", "bpmn"] {
        let exported = run(&app, "process_export", json!({ "process_id": train, "format": format }));
        let copy = run(
            &app,
            "process_create",
            json!({ "project_id": project, "name": format!("Copy {format}"), "source": exported["source"], "format": format }),
        );
        assert_eq!(meaning(&copy["graph"]), original, "{format} changed what the process means");
        run(&app, "process_delete", json!({ "process_id": copy["id"] }));
    }

    // Run, pinned to the definitions as they are now.
    let item = run(
        &app,
        "item_create",
        json!({ "process_id": train, "name": "4.2", "pin": true, "variables": { "route": "full", "units": ["io", "mesh", "solver"] } }),
    )["id"]
        .as_str()
        .unwrap()
        .to_string();
    close(&app, &item, "prepare");
    close(&app, &item, "read");
    close(&app, &item, "notes");
    let view = run(&app, "item_get", json!({ "item_id": item }));
    let children: Vec<String> =
        view["tracking"]["children"].as_array().unwrap().iter().map(|c| c["item_id"].as_str().unwrap().to_string()).collect();
    assert_eq!(children.len(), 3, "{}", view["tracking"]["children"]);
    for child in &children {
        close(&app, child, "test");
    }
    let done = run(&app, "item_get", json!({ "item_id": item }));
    assert_eq!(done["status"], "completed", "{}", done["tracking"]);

    // The live definitions change: a step goes, another is renamed, the called process too.
    let edited = TRAIN
        .replace("  - { id: notes, kind: \"bpmn:task\", name: Write notes, data: { task_type: user } }\n", "")
        .replace("  - { from: fork, to: notes }\n", "")
        .replace("  - { from: notes, to: join }\n", "  - { from: fork, to: join }\n")
        .replace("Read the change", "Read it");
    run(&app, "process_import", json!({ "process_id": train, "source": edited }));
    run(&app, "process_import", json!({ "process_id": unit, "source": UNIT.replace("Test the unit", "Test it") }));
    let live = run(&app, "process_get", json!({ "process_id": train }));
    assert!(!meaning(&live["graph"]).0.iter().any(|n| n.starts_with("notes ")));

    // The item, and each child, still show what they ran on, and their own history.
    let pinned = run(&app, "item_get", json!({ "item_id": item }));
    assert_eq!(meaning(&pinned["snapshot"]["graph"]), original, "the pinned diagram is the one it ran on");
    let history = run(&app, "item_history", json!({ "item_id": item }));
    let visited = names(&history["visits"]);
    assert!(visited.contains(&"notes".to_string()) && visited.contains(&"read".to_string()));
    let read = history["visits"].as_array().unwrap().iter().find(|v| v["node_id"] == "read").unwrap();
    assert_eq!(read["node_name"], "Read the change");
    let child = run(&app, "item_get", json!({ "item_id": children[0] }));
    let test = child["snapshot"]["graph"]["nodes"].as_array().unwrap().iter().find(|n| n["id"] == "test").unwrap().clone();
    assert_eq!(test["name"], "Test the unit");

    // Read one scope at a time: the top level holds no inner state, a scope only its own.
    let top = run(&app, "item_trace", json!({ "item_id": item }));
    let top_nodes = names(&top["visits"]);
    // A parallel join is entered once per branch that reaches it.
    assert_eq!(top_nodes, ["start", "prepare", "route", "review", "merge", "fork", "notes", "units", "join", "join", "end"]);
    let review = top["visits"].as_array().unwrap().iter().find(|v| v["node_id"] == "review").unwrap().clone();
    assert_eq!(review["inside"], 3);
    let units = top["visits"].as_array().unwrap().iter().find(|v| v["node_id"] == "units").unwrap().clone();
    assert_eq!(units["inside"], 3);
    let inner = run(&app, "item_trace", json!({ "item_id": item, "scope_id": review["id"] }));
    assert_eq!(names(&inner["visits"]), ["r_start", "read", "r_end"]);
    let runs = run(&app, "item_trace", json!({ "item_id": item, "scope_id": units["id"] }));
    let called: BTreeSet<String> =
        runs["visits"].as_array().unwrap().iter().map(|v| v["child_item"].as_str().unwrap().to_string()).collect();
    assert_eq!(called, children.iter().cloned().collect(), "each run names the child item it called");
    // In pages, none repeated, none left out.
    let first = run(&app, "item_trace", json!({ "item_id": item, "limit": 4 }));
    assert_eq!(names(&first["visits"]), ["start", "prepare", "route", "review"]);
    let next = run(&app, "item_trace", json!({ "item_id": item, "limit": 4, "after_seq": first["next_after_seq"] }));
    assert_eq!(names(&next["visits"]), ["merge", "fork", "notes", "units"]);
    let last = run(&app, "item_trace", json!({ "item_id": item, "limit": 4, "after_seq": next["next_after_seq"] }));
    assert_eq!(names(&last["visits"]), ["join", "join", "end"]);
    assert!(last["next_after_seq"].is_null());
    // A link to one state opens the page that holds it, and reads back toward the start from there.
    let end_visit = last["visits"][2]["id"].clone();
    let at = run(&app, "item_trace", json!({ "item_id": item, "limit": 4, "at_visit": end_visit }));
    assert_eq!(names(&at["visits"]), ["join", "join", "end"], "the page of the state, not the first page");
    assert_eq!(at["first_index"], 8);
    assert_eq!(at["has_previous"], true);
    let back = run(&app, "item_trace", json!({ "item_id": item, "limit": 4, "after_seq": at["previous_after_seq"] }));
    assert_eq!(names(&back["visits"]), ["merge", "fork", "notes", "units"]);
    assert_eq!(back["next_after_seq"], next["next_after_seq"]);
    assert_eq!(back["has_previous"], true);
    assert!(back["previous_after_seq"].is_null(), "the page before it starts the list");
    let front = run(&app, "item_trace", json!({ "item_id": item, "limit": 4, "after_seq": back["previous_after_seq"] }));
    assert_eq!(names(&front["visits"]), ["start", "prepare", "route", "review"]);
    assert_eq!(front["has_previous"], false);
    let first_visit = first["visits"][0]["id"].clone();
    assert_eq!(run(&app, "item_trace", json!({ "item_id": item, "limit": 4, "at_visit": first_visit }))["first_index"], 0);
    // Inside a scope; a state of another scope is not found there.
    let third_run = runs["visits"][2]["id"].clone();
    let in_runs = run(&app, "item_trace", json!({ "item_id": item, "scope_id": units["id"], "limit": 2, "at_visit": third_run }));
    assert_eq!(in_runs["visits"][0]["id"], third_run);
    assert_eq!(in_runs["first_index"], 2);
    let elsewhere = app.run("item_trace", json!({ "item_id": item, "at_visit": third_run }), "cli").unwrap_err().to_string();
    assert!(elsewhere.contains("not found"), "{elsewhere}");

    // Published: the pinned diagram once, and the history in scopes that are read on their own.
    let svc_dir = dir.join("service");
    let share =
        Arc::new(Share::open(Config { data_dir: svc_dir, max_bytes: None, viewer_dir: None, secure_cookies: false }).unwrap());
    let (_, credential) = share.add_publisher("desk").unwrap();
    let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();
    let listener = runtime.block_on(tokio::net::TcpListener::bind("127.0.0.1:0")).unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let router = tracegate_share::router(share.clone());
    runtime.spawn(async move { axum::serve(listener, router).await.unwrap() });
    run(&app, "share_configure", json!({ "project_id": project, "service_url": base, "credential": credential }));
    run(&app, "share_publish_now", json!({ "project_id": project }));
    assert_eq!(send::step(&app, send::now()).committed.len(), 1);
    let link = run(&app, "share_link_create", json!({ "project_id": project }));
    let token = link["address"].as_str().unwrap().split_once('#').unwrap().1.to_string();
    let viewer: ureq::Agent = ureq::Agent::config_builder().http_status_as_error(false).build().into();
    assert_eq!(viewer.post(format!("{base}/api/view/session")).send_json(json!({ "token": token })).unwrap().status(), 200);
    let get = |path: &str| -> Value {
        let mut r = viewer.get(format!("{base}/api/view/projects/{project}{path}")).call().unwrap();
        assert_eq!(r.status(), 200, "{path}");
        serde_json::from_slice(&r.body_mut().read_to_vec().unwrap()).unwrap()
    };
    let manifest = get("/revisions/1");
    let entries: Vec<Value> =
        manifest["sections"].as_object().unwrap().values().flat_map(|v| v.as_array().unwrap().clone()).collect();
    let record = |id: &str| -> Value {
        let e = entries.iter().find(|e| e["id"] == id).unwrap_or_else(|| panic!("no record {id}"));
        get(&format!("/revisions/1/records/{}", e["sha256"].as_str().unwrap()))
    };
    let state = record(&format!("item:{item}/state"));
    assert!(state["snapshot"].get("graph").is_none(), "the diagram is not repeated in each item");
    let pinned_id = state["snapshot"]["graph_record"].as_str().unwrap().to_string();
    let pinned_record = record(&pinned_id);
    assert_eq!(meaning(&pinned_record["graph"]), original, "the published diagram of the item is the one it ran on");
    assert!(!pinned_record["drawing"]["lines"].as_object().unwrap().is_empty());
    let child_state = record(&format!("item:{}/state", children[0]));
    let child_graph = record(child_state["snapshot"]["graph_record"].as_str().unwrap());
    assert!(child_graph["graph"].to_string().contains("Test the unit"));
    // The children share one pinned diagram.
    let pinned_records = entries.iter().filter(|e| e["id"].as_str().unwrap().starts_with("pinned:")).count();
    assert_eq!(pinned_records, 2, "one per distinct pinned diagram");

    let top_record = record(&format!("trace:{item}:top:0"));
    assert_eq!(names(&top_record["visits"]), top_nodes);
    assert!(!top_record.to_string().contains("\"r_start\""), "the top level holds no inner state");
    let inner_record = record(&format!("trace:{item}:{}:0", review["id"].as_str().unwrap()));
    assert_eq!(names(&inner_record["visits"]), ["r_start", "read", "r_end"]);
    // Which record holds each state: a published link opens that page without the ones before it.
    let index = record(&format!("trace:{item}:index"));
    assert_eq!(index["pages"][end_visit.as_str().unwrap()], format!("trace:{item}:top:0"));
    assert_eq!(index["pages"][third_run.as_str().unwrap()], format!("trace:{item}:{}:0", units["id"].as_str().unwrap()));
    assert!(top_record["previous"].is_null());
    let history_record = record(&format!("item:{item}/history"));
    assert!(history_record.get("visits").is_none(), "visits are read in scopes, not all at once");
    assert_eq!(history_record["trace"], format!("trace:{item}:top:0"));

    drop(app);
    let _ = std::fs::remove_dir_all(&dir);
}
