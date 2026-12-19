//! Resource locks and counted capacity, coordinated by one scheduler for every project, child item,
//! local worker and external responder of the workspace.

use std::sync::Arc;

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

/// A process with one command, in a project of its own, that needs `needs` while it runs.
fn process(app: &App, project: &str, name: &str, needs: &str) -> Value {
    let project = run(app, "project_create", json!({ "name": project }));
    let source = format!(
        "name: {name}\nnodes:\n  - {{ id: start, kind: \"bpmn:startEvent\" }}\n  - {{ id: work, kind: \"bpmn:task\", name: {name}, run: {{ command: ./work, {needs} }} }}\n  - {{ id: end, kind: \"bpmn:endEvent\" }}\nedges:\n  - {{ from: start, to: work }}\n  - {{ from: work, to: end }}\n"
    );
    run(app, "process_create", json!({ "source": source, "project_id": project["id"] }))
}

fn item(app: &App, p: &Value, name: &str, vars: Value) -> String {
    run(app, "item_create", json!({ "process_id": p["id"], "name": name, "variables": vars }))["id"].as_str().unwrap().to_string()
}

fn claim(app: &App) -> Value {
    run(app, "job_claim", json!({ "worker": "w" }))["job"].clone()
}

fn claimed_item(job: &Value) -> String {
    job["item"]["name"].as_str().unwrap_or("nothing").to_string()
}

fn done(app: &App, job: &Value) {
    run(app, "job_complete", json!({ "job_id": job["id"], "token": job["token"], "exit_code": 0 }));
}

fn status(app: &App) -> Value {
    run(app, "resource_status", json!({}))
}

#[test]
fn writers_exclude_each_other_readers_share_and_unrelated_work_goes_on() {
    let app = App::temporary().unwrap();
    let write = "resources: [{ key: \"path:${target}\", mode: write }]";
    let p1 = process(&app, "One", "Edit one", write);
    let p2 = process(&app, "Two", "Edit two", write);
    let p3 = process(&app, "Three", "Edit three", write);
    // The same target spelled two ways, and another one.
    item(&app, &p1, "a", json!({ "target": "/work/repo" }));
    item(&app, &p2, "b", json!({ "target": "/work/./src/../repo/" }));
    item(&app, &p3, "c", json!({ "target": "/work/other" }));

    let first = claim(&app);
    assert_eq!(claimed_item(&first), "a");
    assert_eq!(first["spec"]["claims"]["resources"][0]["key"], "path:/work/repo", "frozen in canonical form");
    let next = claim(&app);
    assert_eq!(claimed_item(&next), "c", "unrelated work goes on while b waits");
    assert!(claim(&app).is_null(), "b must not run beside a");

    let s = status(&app);
    assert_eq!(s["holds"].as_array().unwrap().len(), 2, "{s}");
    let waiting = &s["waiting"][0];
    assert_eq!(waiting["item_name"], "b");
    assert_eq!(waiting["position"], 1);
    assert!(waiting["waits_for"][0].as_str().unwrap().contains("path:/work/repo is held (write) by 'Edit one' of 'a'"), "{s}");

    done(&app, &first);
    assert_eq!(claimed_item(&claim(&app)), "b", "a let go when it ended");
    done(&app, &next);

    // Readers share; a writer waits for them, and a reader that came after the writer waits for it.
    let read = "resources: [{ key: \"baseline:${target}\", mode: read }]";
    let r = process(&app, "Readers", "Read", read);
    let w = process(&app, "Writers", "Write", "resources: [{ key: \"baseline:${target}\" }]");
    item(&app, &r, "r1", json!({ "target": "main" }));
    item(&app, &r, "r2", json!({ "target": "main" }));
    item(&app, &w, "w1", json!({ "target": "main" }));
    item(&app, &r, "r3", json!({ "target": "main" }));
    let r1 = claim(&app);
    let r2 = claim(&app);
    assert_eq!((claimed_item(&r1), claimed_item(&r2)), ("r1".into(), "r2".into()), "two readers at once");
    assert!(claim(&app).is_null(), "the writer waits for the readers, and r3 for the writer");
    let s = status(&app);
    let names: Vec<&str> = s["waiting"].as_array().unwrap().iter().map(|w| w["item_name"].as_str().unwrap()).collect();
    assert!(names.ends_with(&["w1", "r3"]), "{s}");
    assert!(s.to_string().contains("wanted first (write) by 'Write of w1'"), "{s}");
    done(&app, &r1);
    assert!(claim(&app).is_null(), "one reader still holds it");
    done(&app, &r2);
    let w1 = claim(&app);
    assert_eq!(claimed_item(&w1), "w1");
    assert!(claim(&app).is_null());
    done(&app, &w1);
    assert_eq!(claimed_item(&claim(&app)), "r3");
}

#[test]
fn one_capacity_limit_spans_projects_called_items_and_external_work() {
    let app = App::temporary().unwrap();
    run(&app, "capacity_set", json!({ "name": "farm", "slots": 2 }));
    let local = process(&app, "Local", "Simulate", "capacity: { farm: 1 }");
    run(
        &app,
        "process_create",
        json!({ "source": "name: Nested\nnodes:\n  - { id: start, kind: \"bpmn:startEvent\" }\n  - { id: inner, kind: \"bpmn:task\", name: Inner run, run: { command: ./inner, capacity: { farm: 1 } } }\n  - { id: end, kind: \"bpmn:endEvent\" }\nedges:\n  - { from: start, to: inner }\n  - { from: inner, to: end }\n" }),
    );
    let parent = run(
        &app,
        "process_create",
        json!({ "source": "name: Parent\nnodes:\n  - { id: start, kind: \"bpmn:startEvent\" }\n  - { id: call, kind: \"bpmn:callActivity\", data: { called_process: Nested } }\n  - { id: end, kind: \"bpmn:endEvent\" }\nedges:\n  - { from: start, to: call }\n  - { from: call, to: end }\n" }),
    );
    let outside = run(
        &app,
        "process_create",
        json!({ "source": "name: Outside\nnodes:\n  - { id: start, kind: \"bpmn:startEvent\" }\n  - id: batch\n    kind: \"bpmn:task\"\n    data: { external: { type: batch, capacity: { farm: 1 }, result: { version: 1, outcomes: { done: {} } } } }\n  - { id: end, kind: \"bpmn:endEvent\" }\nedges:\n  - { from: start, to: batch }\n  - { from: batch, to: end }\n" }),
    );
    item(&app, &local, "local", json!({}));
    item(&app, &outside, "outside", json!({}));
    let parent_id = item(&app, &parent, "parent", json!({}));

    let a = claim(&app);
    assert_eq!(claimed_item(&a), "local");
    let request = run(&app, "external_claim", json!({ "owner": "farm-scheduler", "types": ["batch"] }))["request"].clone();
    assert!(!request.is_null(), "the external request takes the second slot, with no worker");
    assert!(claim(&app).is_null(), "the called item's run waits: the farm is full");
    let s = status(&app);
    assert_eq!(s["capacity"][0], json!({ "name": "farm", "slots": 2, "in_use": 2 }));
    assert!(s["waiting"][0]["waits_for"][0].as_str().unwrap().contains("'farm' has 2 of 2 slots in use"), "{s}");

    // A lower limit stops nothing that runs; it holds back what comes next.
    let lowered = run(&app, "capacity_set", json!({ "name": "farm", "slots": 1 }));
    assert!(lowered["note"].as_str().unwrap().contains("running work goes on"), "{lowered}");
    run(
        &app,
        "external_submit",
        json!({ "request_id": request["id"], "token": request["token"], "operation_id": request["operation_id"],
                "result": { "tracegate_result": 1, "operation_id": request["operation_id"], "outcome": "done", "data": {} } }),
    );
    assert!(claim(&app).is_null(), "1 of 1 in use");
    done(&app, &a);
    let inner = claim(&app);
    assert_eq!(inner["node"]["id"], "inner", "the called item's run");
    done(&app, &inner);
    assert_eq!(run(&app, "item_get", json!({ "item_id": parent_id }))["status"], "completed");
    assert_eq!(status(&app)["capacity"][0]["in_use"], 0);
}

#[test]
fn a_writer_in_doubt_keeps_its_lock_across_a_restart() {
    let dir = std::env::temp_dir().join(format!("tg-locks-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let contract = "result: { version: 1, outcomes: { done: { exit_codes: [0] } } }";
    let (deploy_id, w2) = {
        let app = App::open(&dir).unwrap();
        let p = process(
            &app,
            "Deploys",
            "Deploy",
            &format!("protected: true, {contract}, resources: [{{ key: \"name:production\" }}]"),
        );
        let q = process(&app, "Migrations", "Migrate", "resources: [{ key: \"name:production\" }]");
        item(&app, &p, "deploy", json!({}));
        let w2 = item(&app, &q, "migrate", json!({}));
        let job = run(
            &app,
            "job_claim",
            json!({ "worker": "w", "lease_seconds": 0, "capabilities": ["result_contract", "protected"] }),
        )["job"]
            .clone();
        assert_eq!(claimed_item(&job), "deploy");
        (job["id"].as_str().unwrap().to_string(), w2)
        // The owner stops here, its worker with it, while the deploy may be running.
    };
    std::thread::sleep(std::time::Duration::from_millis(20));
    let app = App::open(&dir).unwrap();
    assert!(claim(&app).is_null(), "the migration must not run while the deploy is in doubt");
    let s = status(&app);
    let hold = s["holds"][0].clone();
    assert_eq!(hold["holder"], json!(deploy_id));
    assert!(hold["in_doubt"].as_str().unwrap().contains("stopped reporting"), "{s}");
    assert!(s["waiting"][0]["waits_for"][0].as_str().unwrap().contains("in doubt"), "{s}");

    // Released only on a person's word, with a reason.
    let refused = fails(&app, "hold_release", json!({ "hold_id": hold["id"], "reason": " " }));
    assert!(refused.contains("reason"), "{refused}");
    run(&app, "hold_release", json!({ "hold_id": hold["id"], "reason": "the deploy host shows no process", "actor": "ann" }));
    let next = claim(&app);
    assert_eq!(next["item"]["id"], json!(w2));
    assert!(fails(&app, "hold_release", json!({ "hold_id": status(&app)["holds"][0]["id"], "reason": "x" })).contains("running"));

    // An ordinary writer whose worker was lost runs again as the same operation, keeping its lock
    // in the meantime: nothing else writes in between.
    done(&app, &next);
    let q = process(&app, "Builds", "Build", "resources: [{ key: \"name:shared\" }]");
    item(&app, &q, "build", json!({}));
    let lost = run(&app, "job_claim", json!({ "worker": "w", "lease_seconds": 0 }))["job"].clone();
    item(&app, &q, "rival", json!({}));
    std::thread::sleep(std::time::Duration::from_millis(20));
    let again = claim(&app);
    assert_eq!(again["id"], lost["id"], "the same job, again, holding its lock");
    assert_eq!(again["operation_id"], lost["operation_id"]);
    assert_eq!(status(&app)["holds"][0]["generation"], 2);
    assert!(claim(&app).is_null(), "the rival waits");
    done(&app, &again);
    assert_eq!(claimed_item(&claim(&app)), "rival");
    drop(app);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn two_claimers_at_once_never_share_a_write_lock() {
    let app = Arc::new(App::temporary().unwrap());
    let p = process(&app, "Shared", "Write", "resources: [{ key: \"name:one\" }]");
    for n in 0..6 {
        item(&app, &p, &format!("i{n}"), json!({}));
    }
    let threads: Vec<_> = (0..4)
        .map(|t| {
            let app = app.clone();
            std::thread::spawn(move || run(&app, "job_claim", json!({ "worker": format!("w{t}") }))["job"].clone())
        })
        .collect();
    let got: Vec<Value> = threads.into_iter().map(|t| t.join().unwrap()).filter(|j| !j.is_null()).collect();
    assert_eq!(got.len(), 1, "{got:?}");
}

#[test]
fn needs_that_cannot_be_met_are_refused_early() {
    let app = App::temporary().unwrap();
    let base = |needs: &str| {
        format!(
            "name: Bad\nnodes:\n  - {{ id: start, kind: \"bpmn:startEvent\" }}\n  - {{ id: work, kind: \"bpmn:task\", run: {{ command: ./w, {needs} }} }}\nedges:\n  - {{ from: start, to: work }}\n"
        )
    };
    for (needs, expected) in [
        ("resources: [{ key: \"disk:/x\" }]", "use one of"),
        ("resources: [{ key: \"nothing\" }]", "has no kind"),
        ("resources: [{ key: \"path:/x\", mode: exclusive }]", "unknown variant"),
        ("capacity: { farm: 0 }", "0 slots"),
        ("capacity: { \"far m\": 1 }", "not a capacity pool name"),
    ] {
        let refused = fails(&app, "process_create", json!({ "source": base(needs) }));
        assert!(refused.contains(expected), "{needs}: {refused}");
    }
    let external = "name: Bad\nnodes:\n  - { id: x, kind: \"bpmn:task\", data: { external: { type: t, resources: [{ key: \"disk:/x\" }], result: { version: 1, outcomes: { done: {} } } } } }\n";
    assert!(fails(&app, "process_create", json!({ "source": external })).contains("use one of"));

    // What depends on the item is checked when the work is queued, and fails it there.
    run(&app, "capacity_set", json!({ "name": "farm", "slots": 2 }));
    for (needs, vars, expected) in [
        ("resources: [{ key: \"path:${dir}\" }]", json!({ "dir": "relative/dir" }), "not an absolute path"),
        ("resources: [{ key: \"path:${dir}\" }]", json!({}), "dir"),
        ("capacity: { gpu: 1 }", json!({}), "not set up"),
        ("capacity: { farm: 3 }", json!({}), "could never run"),
    ] {
        let p = run(
            &app,
            "process_create",
            json!({ "source": base(needs).replace("name: Bad", &format!("name: Bad {}", rand_name())) }),
        );
        let id = item(&app, &p, "x", vars);
        let job = &run(&app, "job_list", json!({ "item_id": id }))["jobs"][0];
        assert_eq!(job["status"], "failed", "{needs}: {job}");
        assert!(job["error"].as_str().unwrap().contains(expected), "{needs}: {job}");
    }
    assert!(claim(&app).is_null());
}

fn rand_name() -> String {
    tracegate::db::new_id("p")
}

fn hold_of(app: &App, holder: &Value) -> Value {
    status(app)["holds"].as_array().unwrap().iter().find(|h| h["holder"] == *holder).cloned().unwrap_or(Value::Null)
}

#[test]
fn work_taken_away_while_it_runs_holds_until_its_worker_says_it_stopped() {
    let app = App::temporary().unwrap();
    let p = process(&app, "Writers", "Write", "resources: [{ key: \"name:target\" }]");
    item(&app, &p, "first", json!({}));
    item(&app, &p, "rival", json!({}));
    let first = claim(&app);
    run(&app, "job_cancel", json!({ "job_id": first["id"], "actor": "ann" }));
    assert!(claim(&app).is_null(), "the cancelled command may still be running");
    let hold = hold_of(&app, &first["id"]);
    assert!(hold["in_doubt"].as_str().unwrap().contains("waiting for its worker"), "{hold}");
    // Someone else's word is not the worker's.
    assert_eq!(run(&app, "job_stopped", json!({ "job_id": first["id"], "token": "not-it" }))["released"], 0);
    assert_eq!(run(&app, "job_stopped", json!({ "job_id": first["id"], "token": first["token"] }))["released"], 1);
    let rival = claim(&app);
    assert_eq!(claimed_item(&rival), "rival");

    // The item of a running writer is deleted: nothing is left to say it stopped; a person decides.
    item(&app, &p, "third", json!({}));
    run(&app, "item_delete", json!({ "item_id": rival["item"]["id"] }));
    assert!(claim(&app).is_null(), "the deleted item's command may still be running");
    let hold = hold_of(&app, &rival["id"]);
    assert!(!hold.is_null(), "{}", status(&app));
    run(&app, "hold_release", json!({ "hold_id": hold["id"], "reason": "the worker host was checked", "actor": "ann" }));
    assert_eq!(claimed_item(&claim(&app)), "third");
}

#[test]
fn work_given_out_again_keeps_its_place_and_is_no_longer_in_doubt() {
    let app = App::temporary().unwrap();
    // B is older and waits for a pool nobody serves now; A runs, loses its worker and is given out again.
    let b = process(&app, "Gpu", "On the gpu", "pool: gpu, resources: [{ key: \"name:model\" }]");
    let a = process(&app, "Cpu", "On the cpu", "resources: [{ key: \"name:model\" }]");
    item(&app, &b, "b", json!({}));
    let a_id = item(&app, &a, "a", json!({}));
    let lost = run(&app, "job_claim", json!({ "worker": "w", "lease_seconds": 0 }))["job"].clone();
    assert_eq!(claimed_item(&lost), "a", "b is for another pool");
    std::thread::sleep(std::time::Duration::from_millis(20));
    let again = claim(&app);
    assert_eq!(again["id"], lost["id"], "a keeps its lock and is not stopped by b's place in the queue");
    let hold = hold_of(&app, &again["id"]);
    assert_eq!(hold["in_doubt"], "", "it runs and reports again");
    assert!(fails(&app, "hold_release", json!({ "hold_id": hold["id"], "reason": "x" })).contains("running"));
    run(&app, "job_fail", json!({ "job_id": again["id"], "token": again["token"], "error": "broke" }));
    assert!(hold_of(&app, &again["id"]).is_null() || status(&app)["holds"].as_array().unwrap().is_empty(), "{}", status(&app));
    assert_eq!(claimed_item(&run(&app, "job_claim", json!({ "worker": "g", "pools": ["gpu"] }))["job"]), "b");
    let _ = a_id;
}

#[test]
fn waiting_work_keeps_every_resource_it_needs_and_directories_cover_what_is_in_them() {
    let app = App::temporary().unwrap();
    let one = process(&app, "One", "Hold one", "resources: [{ key: \"name:one\" }]");
    let both = process(&app, "Both", "Both", "resources: [{ key: \"name:one\" }, { key: \"name:two\" }]");
    let two = process(&app, "Two", "Two", "resources: [{ key: \"name:two\" }]");
    item(&app, &one, "x", json!({}));
    item(&app, &both, "both", json!({}));
    item(&app, &two, "y", json!({}));
    let x = claim(&app);
    assert_eq!(claimed_item(&x), "x");
    assert!(claim(&app).is_null(), "y must not take 'two' from 'both', which waited longer");
    done(&app, &x);
    let both_job = claim(&app);
    assert_eq!(claimed_item(&both_job), "both");
    done(&app, &both_job);
    done(&app, &claim(&app));

    let dir = process(&app, "Dir", "Whole tree", "resources: [{ key: \"path:${p}\" }]");
    item(&app, &dir, "tree", json!({ "p": "/work" }));
    item(&app, &dir, "inside", json!({ "p": "/work/repo" }));
    item(&app, &dir, "beside", json!({ "p": "/workshop" }));
    let wt = process(&app, "Wt", "Worktree", "resources: [{ key: \"worktree:${p}\" }]");
    let tree = claim(&app);
    assert_eq!(claimed_item(&tree), "tree");
    assert_eq!(claimed_item(&claim(&app)), "beside", "/workshop is not inside /work");
    assert!(claim(&app).is_null(), "/work/repo is inside /work");
    done(&app, &tree);
    let inside = claim(&app);
    assert_eq!(claimed_item(&inside), "inside");
    item(&app, &wt, "same", json!({ "p": "/work/repo/" }));
    assert!(claim(&app).is_null(), "a worktree is the directory it is");
    done(&app, &inside);
    assert_eq!(claim(&app)["spec"]["claims"]["resources"][0]["key"], "path:/work/repo");
}

#[test]
fn a_protected_writer_cancelled_while_it_ran_holds_until_settled() {
    let app = App::temporary().unwrap();
    let contract = "result: { version: 1, outcomes: { done: { exit_codes: [0] } } }";
    let p = process(&app, "Deploys", "Deploy", &format!("protected: true, {contract}, resources: [{{ key: \"name:prod\" }}]"));
    item(&app, &p, "deploy", json!({}));
    item(&app, &p, "next", json!({}));
    let job = run(&app, "job_claim", json!({ "worker": "w", "capabilities": ["result_contract", "protected"] }))["job"].clone();
    run(&app, "job_cancel", json!({ "job_id": job["id"] }));
    run(&app, "job_stopped", json!({ "job_id": job["id"], "token": job["token"] }));
    assert!(run(&app, "job_claim", json!({ "worker": "w", "capabilities": ["result_contract", "protected"] }))["job"].is_null());
    assert!(hold_of(&app, &job["id"])["in_doubt"].as_str().unwrap().contains("not settled"), "{}", status(&app));
}

#[test]
fn work_that_can_never_run_holds_nothing_back() {
    let app = App::temporary().unwrap();
    run(&app, "capacity_set", json!({ "name": "farm", "slots": 3 }));
    let big = process(&app, "Big", "Big", "capacity: { farm: 3 }, resources: [{ key: \"name:model\" }]");
    let small = process(&app, "Small", "Small", "resources: [{ key: \"name:model\" }]");
    let blocker = process(&app, "Blocker", "Blocker", "capacity: { farm: 1 }");
    item(&app, &blocker, "first", json!({}));
    let big_id = item(&app, &big, "big", json!({}));
    let first = claim(&app);
    assert_eq!(claimed_item(&first), "first");
    // The big one waits for slots; then the limit goes below what it needs.
    run(&app, "capacity_set", json!({ "name": "farm", "slots": 2 }));
    item(&app, &small, "small", json!({}));
    assert_eq!(claimed_item(&claim(&app)), "small", "the big one, which can never run, holds back nothing");
    let s = run(&app, "resource_status", json!({ "item_id": big_id }));
    assert!(s["waiting"][0]["waits_for"][0].as_str().unwrap().contains("could never run"), "{s}");
}

#[test]
fn a_responder_still_at_work_keeps_its_lock_when_its_item_goes() {
    let app = App::temporary().unwrap();
    let source = |name: &str| {
        format!(
            "name: {name}\nnodes:\n  - {{ id: start, kind: \"bpmn:startEvent\" }}\n  - id: write\n    kind: \"bpmn:task\"\n    data: {{ external: {{ type: writes, resources: [{{ key: \"name:shared\" }}], result: {{ version: 1, outcomes: {{ done: {{}} }} }} }} }}\n  - {{ id: end, kind: \"bpmn:endEvent\" }}\nedges:\n  - {{ from: start, to: write }}\n  - {{ from: write, to: end }}\n"
        )
    };
    let outside = run(&app, "process_create", json!({ "source": source("Outside") }));
    let other = run(&app, "process_create", json!({ "source": source("Other") }));
    let gone = item(&app, &outside, "gone", json!({}));
    item(&app, &other, "next", json!({}));
    let taken = run(&app, "external_claim", json!({ "owner": "r1", "types": ["writes"] }))["request"].clone();
    assert!(!taken.is_null());
    // The item alone cannot go while its responder may be at work.
    assert!(fails(&app, "item_delete", json!({ "item_id": gone })).contains("a responder still holds"));
    // Its whole process can, by force: the lock stays, in doubt, for a person to release.
    run(&app, "process_delete", json!({ "process_id": outside["id"], "force": true }));
    assert!(
        run(&app, "external_claim", json!({ "owner": "r2", "types": ["writes"] }))["request"].is_null(),
        "r1 may still be writing"
    );
    let hold = hold_of(&app, &taken["id"]);
    assert!(hold["in_doubt"].as_str().unwrap_or_default().contains("deleted"), "{}", status(&app));
    run(&app, "hold_release", json!({ "hold_id": hold["id"], "reason": "r1 confirmed it stopped" }));
    assert!(!run(&app, "external_claim", json!({ "owner": "r2", "types": ["writes"] }))["request"].is_null());
}
