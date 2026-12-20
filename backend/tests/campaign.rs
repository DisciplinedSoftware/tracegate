//! Campaign reporting (plan, slice I): a campaign with a retried command, two parallel branches, an
//! alternative not taken, a replaced baseline and called child runs is counted once, the same on
//! the desktop and in the published revision; an empty campaign and a process with no obligations
//! report their denominators as empty, and open runs as unknown, never as 100%.

use std::sync::Arc;

use serde_json::{Value, json};
use tracegate::db::App;
use tracegate::publish::{secrets, send};
use tracegate_share::{Config, Share};

fn run(app: &App, op: &str, input: Value) -> Value {
    app.run(op, input.clone(), "cli").unwrap_or_else(|e| panic!("{op} {input} failed: {e}"))
}

const CONTRACT: &str = "{ version: 1, outcomes: { pass: { exit_codes: [0] }, fail: { exit_codes: [1] } } }";

const UNIT: &str = r#"
name: Unit
nodes:
  - { id: u_start, kind: "bpmn:startEvent" }
  - id: test
    kind: "bpmn:task"
    run: { command: ./test, allow_failure: true, result: CONTRACT }
    data: { mandatory: { accept: [pass] } }
  - { id: u_end, kind: "bpmn:endEvent" }
edges:
  - { from: u_start, to: test }
  - { from: test, to: u_end }
"#;

/// Two branches in parallel, each a mandatory check on its own baseline (check_a is retried once);
/// then an exclusive choice between a mandatory audit and a call of Unit once per unit.
const TRAIN: &str = r#"
name: Train
nodes:
  - { id: start, kind: "bpmn:startEvent" }
  - { id: fork, kind: "bpmn:parallelGateway" }
  - id: check_a
    kind: "bpmn:task"
    run: { command: ./check a, allow_failure: true, retries: 1, result: CONTRACT }
    data: { mandatory: { accept: [pass], inputs: [baseline_a] } }
  - id: check_b
    kind: "bpmn:task"
    run: { command: ./check b, allow_failure: true, result: CONTRACT }
    data: { mandatory: { accept: [pass], inputs: [baseline_b] } }
  - { id: join, kind: "bpmn:parallelGateway" }
  - { id: route, kind: "bpmn:exclusiveGateway" }
  - id: audit
    kind: "bpmn:task"
    run: { command: ./audit, allow_failure: true, result: CONTRACT }
    data: { mandatory: { accept: [pass] } }
  - { id: units, kind: "bpmn:callActivity", data: { called_process: Unit, multi_instance: { collection: units, element: unit } } }
  - { id: end, kind: "bpmn:endEvent" }
edges:
  - { from: start, to: fork }
  - { from: fork, to: check_a }
  - { from: fork, to: check_b }
  - { from: check_a, to: join }
  - { from: check_b, to: join }
  - { from: join, to: route }
  - { id: to_audit, from: route, to: audit, condition: "route = 'full'" }
  - { id: to_units, from: route, to: units }
  - { from: audit, to: end }
  - { from: units, to: end }
"#;

fn claim(app: &App) -> Value {
    let job = run(app, "job_claim", json!({ "worker": "w", "capabilities": ["result_contract"] }))["job"].clone();
    assert!(job.is_object(), "a job is queued");
    job
}

fn claim_at(app: &App, node: &str) -> Value {
    let job = claim(app);
    assert_eq!(job["node"]["id"], node, "{job}");
    job
}

fn pass(app: &App, job: &Value) {
    pass_with(app, job, json!([]));
}

fn pass_with(app: &App, job: &Value, evidence: Value) {
    run(
        app,
        "job_complete",
        json!({ "job_id": job["id"], "token": job["token"], "exit_code": 0,
                "result": { "tracegate_result": 1, "operation_id": job["operation_id"], "attempt_id": job["attempt_id"],
                            "definition_digest": job["definition_digest"], "outcome": "pass", "data": {}, "evidence": evidence } }),
    );
}

fn count(group: &Value, key: &str) -> i64 {
    group["counts"][key].as_i64().unwrap_or(0)
}

fn group<'a>(report: &'a Value, process: &str, epoch: &str) -> &'a Value {
    report["groups"]
        .as_array()
        .unwrap()
        .iter()
        .find(|g| g["key"]["process_name"] == process && g["key"]["epoch"] == epoch)
        .unwrap_or_else(|| panic!("no group {process} / {epoch} in {}", report["groups"]))
}

/// The numbers of a report, without what they are made of: what must be the same everywhere.
fn numbers(report: &Value) -> Value {
    let strip = |g: &Value| {
        json!({ "key": g["key"], "counts": g["counts"], "coverage": g["coverage"], "remaining": g["remaining"],
                                     "outcomes": g["outcomes"], "time": g["time"] })
    };
    json!({ "totals": strip(&report["totals"]), "groups": report["groups"].as_array().unwrap().iter().map(strip).collect::<Vec<_>>() })
}

#[test]
fn a_campaign_is_counted_once_the_same_locally_and_published() {
    // One store for the whole test binary: it is global, and tests run side by side (each keeps its
    // credential under its own service's address).
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| secrets::use_store(Arc::new(secrets::MemoryStore::default())));
    let dir = std::env::temp_dir().join(format!("tg-campaign-{}", uuid::Uuid::new_v4().simple()));
    let app = App::open(&dir).unwrap();
    let project = run(&app, "project_create", json!({ "name": "Campaigns" }))["id"].as_str().unwrap().to_string();
    let campaign =
        run(&app, "campaign_create", json!({ "project_id": project, "name": "Spring" }))["id"].as_str().unwrap().to_string();
    let empty =
        run(&app, "campaign_create", json!({ "project_id": project, "name": "Empty" }))["id"].as_str().unwrap().to_string();
    run(&app, "process_create", json!({ "project_id": project, "source": UNIT.replace("CONTRACT", CONTRACT) }));
    let train =
        run(&app, "process_create", json!({ "project_id": project, "source": TRAIN.replace("CONTRACT", CONTRACT) }))["id"]
            .as_str()
            .unwrap()
            .to_string();

    // r1: check_a fails once and passes on its retry; check_b's baseline is replaced while it runs,
    // its late result is stale and it is run again; the quick route calls Unit for two units.
    let r1 = run(
        &app,
        "item_create",
        json!({ "process_id": train, "name": "r1", "campaign_id": campaign,
                "variables": { "baseline_a": "a1", "baseline_b": "b1", "route": "quick", "units": ["u1", "u2"] } }),
    )["id"]
        .as_str()
        .unwrap()
        .to_string();
    let mut a = claim(&app);
    let mut b = claim(&app);
    if a["node"]["id"] == "check_b" {
        std::mem::swap(&mut a, &mut b);
    }
    run(&app, "job_fail", json!({ "job_id": a["id"], "token": a["token"], "error": "it crashed" }));
    let a2 = claim_at(&app, "check_a");
    assert_eq!(a2["attempt"], 2, "{a2}");
    pass(&app, &a2);
    run(&app, "item_update", json!({ "item_id": r1, "variables": { "baseline_b": "b2" } }));
    pass(&app, &b);
    run(&app, "item_revalidate", json!({ "item_id": r1, "node_id": "check_b", "reason": "baseline b2" }));
    let b2 = claim_at(&app, "check_b");
    pass(&app, &b2);
    for _ in 0..2 {
        let t = claim_at(&app, "test");
        pass(&app, &t);
    }
    assert_eq!(run(&app, "item_get", json!({ "item_id": r1 }))["status"], "completed");

    // r3: passes everything, one unit; then its baseline_a is replaced: its check is stale now.
    let r3 = run(
        &app,
        "item_create",
        json!({ "process_id": train, "name": "r3", "campaign_id": campaign,
                "variables": { "baseline_a": "a1", "baseline_b": "b1", "route": "quick", "units": ["u3"] } }),
    )["id"]
        .as_str()
        .unwrap()
        .to_string();
    // Its results cite a trace kept elsewhere: evidence cited, not held.
    let cited = json!([{ "role": "trace", "locator": "s3://bucket/run/42.tar", "sha256": "ab".repeat(32) }]);
    for _ in 0..3 {
        let j = claim(&app);
        pass_with(&app, &j, cited.clone());
    }
    assert_eq!(run(&app, "item_get", json!({ "item_id": r3 }))["status"], "completed");
    run(&app, "item_update", json!({ "item_id": r3, "variables": { "baseline_a": "a2" } }));

    // r2: just started, on the full route: its checks are queued and the audit is still ahead.
    run(
        &app,
        "item_create",
        json!({ "process_id": train, "name": "r2", "campaign_id": campaign,
                "variables": { "baseline_a": "a1", "baseline_b": "b1", "route": "full", "units": [] } }),
    );

    let report = run(&app, "report_campaign", json!({ "campaign_id": campaign }));
    let done = group(&report, "Train", "baseline_a v1, baseline_b v2");
    let open = group(&report, "Train", "baseline_a v1, baseline_b v1");
    let units = group(&report, "Unit", "initial");
    let stale = group(&report, "Train", "baseline_a v2, baseline_b v1");

    // r3: finished, but one of its results rests on a replaced baseline.
    assert_eq!(count(stale, "runs.status.completed"), 1);
    assert_eq!(count(stale, "runs.acceptance.stale"), 1);
    assert_eq!(count(stale, "runs.acceptance.accepted"), 0);
    assert_eq!(count(stale, "obligations.stale"), 1);
    assert_eq!(count(stale, "obligations.accepted"), 1);
    assert_eq!(stale["coverage"]["value"], 0.5);
    assert_eq!(count(stale, "evidence.citation"), 1, "the accepted one cites its trace");
    assert_eq!(count(stale, "evidence.none"), 0);

    // r1: two obligations accepted (the current receipts), the audit not taken is excluded; the
    // stale receipt is history; the retry and the run again are attempts, not more obligations.
    assert_eq!(count(done, "runs.total"), 1);
    assert_eq!(count(done, "runs.top_level"), 1);
    assert_eq!(count(done, "runs.status.completed"), 1);
    assert_eq!(count(done, "runs.acceptance.accepted"), 1);
    assert_eq!(count(done, "obligations.accepted"), 2);
    assert_eq!(count(done, "obligations.excluded"), 1);
    assert_eq!(count(done, "obligations.undecided"), 0);
    assert_eq!(count(done, "receipts.historical"), 1);
    assert_eq!(done["coverage"]["denominator"], json!({ "kind": "known", "value": 2, "why": "" }));
    assert_eq!(done["coverage"]["value"], 1.0);
    assert_eq!(count(done, "iterations.attempts"), 4, "check_a twice, check_b twice");
    assert_eq!(count(done, "iterations.retries"), 1);
    assert_eq!(count(done, "iterations.failed_attempts"), 1);
    assert_eq!(count(done, "iterations.rework_entries"), 0, "a join entered once per branch is not rework");
    assert_eq!(count(done, "evidence.none"), 2);
    assert_eq!(done["outcomes"]["historical"], json!({ "pass": 1 }));

    // r2: its checks pending, the audit undecided: the denominator is not known.
    assert_eq!(count(open, "runs.status.in_progress"), 1);
    assert_eq!(count(open, "runs.acceptance.pending"), 1);
    assert_eq!(count(open, "obligations.pending"), 2);
    assert_eq!(count(open, "obligations.undecided"), 1);
    assert_eq!(open["coverage"]["denominator"]["kind"], "at_least");
    assert_eq!(open["coverage"]["value"], Value::Null, "unknown is not 0% nor 100%");

    // The child runs, in their own process's group, once each.
    assert_eq!(count(units, "runs.total"), 3);
    assert_eq!(count(units, "runs.child"), 3);
    assert_eq!(count(units, "runs.top_level"), 0);
    assert_eq!(count(units, "obligations.accepted"), 3);
    assert_eq!(count(units, "evidence.citation"), 1, "u3's test, and not r1's: evidence is the receipt's own");
    assert_eq!(count(units, "evidence.none"), 2);

    // Totals: six runs (three of them children), never more.
    let t = &report["totals"];
    assert_eq!(count(t, "runs.total"), 6);
    assert_eq!(count(t, "runs.top_level"), 3);
    assert_eq!(count(t, "runs.child"), 3);
    assert_eq!(count(t, "obligations.accepted"), 6);
    assert_eq!(
        t["coverage"]["denominator"],
        json!({ "kind": "at_least", "value": 10,
        "why": "1 obligation(s) of unfinished runs may or may not be reached" })
    );
    assert!(t.get("contributors").is_none());

    // Every count says what it is made of.
    let made_of = &done["contributors"]["obligations.accepted"];
    assert_eq!(made_of.as_array().unwrap().len(), 2);
    assert!(made_of.as_array().unwrap().iter().all(|c| c["item_id"] == r1.as_str() && c["receipt_id"].is_string()));
    assert_eq!(done["contributors"]["iterations.retries"][0]["node_id"], "check_a");
    // Down to the state: the path of states to the visit that holds the receipt, and to an attempt.
    let state = made_of[0]["visit_path"].as_str().unwrap();
    assert!(state.starts_with("vis_") && !state.contains('/'), "a top-level state: {state}");
    assert!(done["contributors"]["iterations.retries"][0]["visit_path"].is_string());
    let inner = units["contributors"]["obligations.accepted"][0]["visit_path"].as_str().unwrap();
    assert!(inner.starts_with("vis_"), "{inner}");
    assert!(report["definitions"]["coverage"]["denominator"].is_string());

    // An empty campaign, and a project of runs with no obligations: empty, not 100%.
    let none = run(&app, "report_campaign", json!({ "campaign_id": empty }));
    assert_eq!(none["groups"], json!([]));
    assert_eq!(none["totals"]["coverage"]["denominator"], json!({ "kind": "empty", "value": 0, "why": "no runs" }));
    let plain_project = run(&app, "project_create", json!({ "name": "Plain" }))["id"].as_str().unwrap().to_string();
    let plain = run(
        &app,
        "process_create",
        json!({ "project_id": plain_project, "source": "name: Plain\nnodes:\n  - { id: s, kind: \"bpmn:startEvent\" }\n  - { id: t, kind: \"bpmn:task\", data: { task_type: user } }\n  - { id: e, kind: \"bpmn:endEvent\" }\nedges:\n  - { from: s, to: t }\n  - { from: t, to: e }\n" }),
    )["id"]
        .as_str()
        .unwrap()
        .to_string();
    let p1 = run(&app, "item_create", json!({ "process_id": plain, "name": "p1" }))["id"].as_str().unwrap().to_string();
    run(&app, "state_close", json!({ "item_id": p1, "node_id": "t" }));
    let plain_report = run(&app, "report_campaign", json!({ "project_id": plain_project }));
    assert_eq!(count(&plain_report["totals"], "runs.acceptance.no_obligations"), 1);
    assert_eq!(count(&plain_report["totals"], "runs.acceptance.accepted"), 0, "nothing to accept is not accepted");
    assert_eq!(plain_report["totals"]["coverage"]["denominator"]["kind"], "empty");
    assert_eq!(plain_report["totals"]["coverage"]["value"], Value::Null);

    // r3 deleted: its receipts keep it, archived. It is still counted, in its own figure too, and
    // marked wherever it is listed; the report can leave it out.
    let gone = run(&app, "item_delete", json!({ "item_id": r3 }));
    assert_eq!(gone["archived"], json!(r3), "{gone}");
    let with = run(&app, "report_campaign", json!({ "campaign_id": campaign }));
    assert_eq!(count(&with["totals"], "runs.total"), 6, "{}", with["totals"]["counts"]);
    assert_eq!(count(&with["totals"], "runs.archived"), 2, "r3 and the unit it called");
    let listed: Vec<&Value> = with["groups"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|g| g["contributors"].as_object().unwrap().values())
        .flat_map(|list| list.as_array().unwrap())
        .filter(|c| c["item_id"] == json!(r3))
        .collect();
    assert!(listed.len() > 3, "r3 is listed under several figures");
    assert!(listed.iter().all(|c| c["archived"] == json!(true)), "and marked archived in each: {listed:?}");
    let without = run(&app, "report_campaign", json!({ "campaign_id": campaign, "archived": false }));
    assert_eq!(without["scope"]["archived"], false);
    assert_eq!(count(&without["totals"], "runs.archived"), 0);
    assert_eq!(count(&without["totals"], "runs.total"), 4, "r1, r2 and r1's two units");
    assert!(!without.to_string().contains(&format!("\"{r3}\"")), "r3 is left out");
    let put_away: Vec<String> = with["groups"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|g| g["contributors"]["runs.archived"].as_array().cloned().unwrap_or_default())
        .map(|c| c["item_id"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(put_away.len(), 2);
    let unit = put_away.iter().find(|id| **id != r3).unwrap();
    assert_eq!(run(&app, "item_get", json!({ "item_id": unit }))["parent_item_id"], json!(r3));
    assert!(!without.to_string().contains(&format!("\"{unit}\"")), "and so is the unit it called");

    // Published: the same numbers, at the moment the revision was taken; no other project's runs.
    let share = Arc::new(
        Share::open(Config { data_dir: dir.join("service"), max_bytes: None, viewer_dir: None, secure_cookies: false }).unwrap(),
    );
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
    let published = record(&format!("report:campaign:{campaign}"));
    let taken_at = record("publication")["taken_at"].as_str().unwrap().to_string();
    assert_eq!(published["as_of"], taken_at.as_str(), "open intervals are counted to when the revision was taken");
    let local = run(&app, "report_campaign", json!({ "campaign_id": campaign, "as_of": taken_at }));
    assert_eq!(numbers(&published), numbers(&local), "the published numbers are the desktop's");
    assert_eq!(numbers(&published)["totals"]["counts"]["runs.total"], 6);
    let index = record("index");
    let listed: Vec<&str> = index["campaigns"].as_array().unwrap().iter().map(|c| c["name"].as_str().unwrap()).collect();
    assert_eq!(listed, ["Empty", "Spring"]);
    let all = record("report:campaign:all");
    assert_eq!(count(&all["totals"], "runs.total"), 6, "the project's runs only");
    // And without the archived runs, as the desktop gives it.
    let published_without = record(&format!("report:campaign:{campaign}/without-archived"));
    let local_without = run(&app, "report_campaign", json!({ "campaign_id": campaign, "as_of": taken_at, "archived": false }));
    assert_eq!(numbers(&published_without), numbers(&local_without));
    assert_eq!(count(&published["totals"], "runs.archived"), 2);
    assert_eq!(count(&published_without["totals"], "runs.archived"), 0);
    assert!(record("report:campaign:all/without-archived")["scope"]["archived"] == json!(false));
    let everything =
        serde_json::to_string(&entries.iter().map(|e| record(e["id"].as_str().unwrap())).collect::<Vec<_>>()).unwrap();
    assert!(!everything.contains(&p1), "nothing of another project is published");
    assert!(!everything.contains(&plain_project));

    // Across projects, on the service: the reports of the projects this reader may read, merged.
    let merged = |agent: &ureq::Agent, query: &str| -> (u16, Value) {
        let mut r = agent.get(format!("{base}/api/view/reports/campaign{query}")).call().unwrap();
        let status = r.status().as_u16();
        (status, serde_json::from_slice(&r.body_mut().read_to_vec().unwrap()).unwrap_or(Value::Null))
    };
    let projects_of = |m: &Value| -> Vec<String> {
        m["scope"]["projects"].as_array().unwrap().iter().map(|p| p["project_id"].as_str().unwrap().to_string()).collect()
    };
    // Without the moments: the projects were published one after the other, with a run still open.
    let figures = |m: &Value| {
        let mut n = numbers(m);
        n["totals"].as_object_mut().unwrap().remove("time");
        for g in n["groups"].as_array_mut().unwrap() {
            g.as_object_mut().unwrap().remove("time");
        }
        n
    };
    let (status, one) = merged(&viewer, "");
    assert_eq!(status, 200, "{one}");
    assert_eq!(projects_of(&one), std::slice::from_ref(&project), "one link, one project");
    assert_eq!(numbers(&one)["totals"], numbers(&all)["totals"], "one project's merge is its own report");
    assert_eq!(one["scope"]["projects"][0]["project_name"], "Campaigns");
    assert_eq!(one["scope"]["projects"][0]["revision"], 1);
    assert_eq!(one["scope"]["projects"][0]["as_of"], json!(taken_at));

    run(&app, "share_configure", json!({ "project_id": plain_project, "service_url": base, "credential": credential }));
    run(&app, "share_publish_now", json!({ "project_id": plain_project }));
    assert_eq!(send::step(&app, send::now()).committed.len(), 1);
    let plain_link = run(&app, "share_link_create", json!({ "project_id": plain_project }));
    let plain_token = plain_link["address"].as_str().unwrap().split_once('#').unwrap().1.to_string();
    assert_eq!(viewer.post(format!("{base}/api/view/session")).send_json(json!({ "token": plain_token })).unwrap().status(), 200);
    let mut ids = vec![project.clone(), plain_project.clone()];
    ids.sort();
    let (_, both) = merged(&viewer, "");
    assert_eq!(projects_of(&both), ids, "two links, two projects");
    // The desktop's whole workspace, merged the same way: the same figures.
    let workspace = run(&app, "report_campaign", json!({}));
    assert_eq!(projects_of(&workspace), ids);
    assert_eq!(figures(&both), figures(&workspace), "the service merges as the desktop does");
    assert_eq!(count(&both["totals"], "runs.total"), 6 + 1);
    assert_eq!(both["totals"]["time"]["first_start"], workspace["totals"]["time"]["first_start"]);
    assert_eq!(both["totals"]["time"]["open_runs"], workspace["totals"]["time"]["open_runs"]);
    let (_, both_without) = merged(&viewer, "?archived=0");
    assert_eq!(both_without["scope"]["archived"], false);
    assert_eq!(figures(&both_without), figures(&run(&app, "report_campaign", json!({ "archived": false }))));
    // Kept: asked again, the same merge (made at the same moment), until a project publishes again.
    let db = rusqlite::Connection::open(dir.join("service").join("share.db")).unwrap();
    let kept =
        |db: &rusqlite::Connection| -> i64 { db.query_row("SELECT COUNT(*) FROM merged_reports", [], |r| r.get(0)).unwrap() };
    assert_eq!(kept(&db), 3, "one project; two; two without archived runs");
    assert_eq!(merged(&viewer, "").1["as_of"], both["as_of"]);
    assert_eq!(kept(&db), 3);
    // A service whose projects were published before it kept reports fills them in when it starts.
    db.execute("DELETE FROM reports", []).unwrap();
    let config = || Config { data_dir: dir.join("service"), max_bytes: None, viewer_dir: None, secure_cookies: false };
    drop(Share::open(config()).unwrap());
    let rows: i64 = db.query_row("SELECT COUNT(*) FROM reports", [], |r| r.get(0)).unwrap();
    assert_eq!(rows, 4, "two projects, each with and without archived runs");

    // The desktop's merge is the merge of its projects' reports at one moment, to the second.
    let at = tracegate::db::now();
    let reports: Vec<(String, Value)> =
        ids.iter().map(|p| (p.clone(), run(&app, "report_campaign", json!({ "project_id": p, "as_of": at })))).collect();
    let names = |p: &str| if *p == project { "Campaigns" } else { "Plain" };
    let parts: Vec<tracegate_types::report::Part> = reports
        .iter()
        .map(|(p, r)| tracegate_types::report::Part { project_id: p, project_name: names(p), revision: None, report: r })
        .collect();
    let by_hand = tracegate_types::report::merge(&parts);
    let at_once = run(&app, "report_campaign", json!({ "as_of": at }));
    assert_eq!(numbers(&by_hand), numbers(&at_once));
    assert_eq!(by_hand["scope"]["projects"], at_once["scope"]["projects"]);
    let elapsed = |r: &Value| r["totals"]["time"]["elapsed_seconds"].as_f64().unwrap();
    let longest = reports.iter().map(|(_, r)| elapsed(r)).fold(0.0, f64::max);
    assert!(elapsed(&at_once) >= longest, "elapsed is from the first start to the last end, not a sum");
    assert!(elapsed(&at_once) < reports.iter().map(|(_, r)| elapsed(r)).sum::<f64>());

    // Who may read: no credential instead of a link; a revoked link, an ended session or a
    // withdrawn project drops its project at the next request; with none left, nothing.
    let publisher_like = viewer
        .get(format!("{base}/api/view/reports/campaign"))
        .header("Authorization", format!("Bearer {credential}"))
        .call()
        .unwrap();
    assert_eq!(publisher_like.status(), 401);
    run(&app, "share_link_revoke", json!({ "project_id": plain_project, "link_id": plain_link["id"] }));
    let (_, after_revoke) = merged(&viewer, "");
    assert_eq!(projects_of(&after_revoke), std::slice::from_ref(&project));
    assert!(!after_revoke.to_string().contains(&plain_project), "nothing of a project no longer readable");
    db.execute("UPDATE sessions SET expires_at = '2000-01-01T00:00:00.000Z' WHERE project_id = ?1", [&project]).unwrap();
    assert_eq!(merged(&viewer, "").0, 401, "no session holds");
    let stranger: ureq::Agent = ureq::Agent::config_builder().http_status_as_error(false).build().into();
    assert_eq!(merged(&stranger, "").0, 401, "no session at all");
    // A new session, then the project withdrawn.
    assert_eq!(viewer.post(format!("{base}/api/view/session")).send_json(json!({ "token": token })).unwrap().status(), 200);
    assert_eq!(projects_of(&merged(&viewer, "").1), std::slice::from_ref(&project));
    run(&app, "share_withdraw", json!({ "project_id": project }));
    send::step(&app, send::now());
    assert_eq!(merged(&viewer, "").0, 401);
    assert_eq!(
        db.query_row("SELECT COUNT(*) FROM reports WHERE project_id = ?1", [&project], |r| r.get::<_, i64>(0)).unwrap(),
        0
    );
    assert_eq!(kept(&db), 0, "the merges made with it are forgotten");
}

/// A mandatory action in an event sub-process can still happen while its run is open: it is
/// undecided then, and not applicable once the run has finished without its event.
#[test]
fn an_event_sub_process_keeps_its_obligation_undecided_while_the_run_is_open() {
    let app = App::temporary().unwrap();
    let source = r#"
name: Shelf
nodes:
  - { id: start, kind: "bpmn:startEvent" }
  - { id: sell, kind: "bpmn:task", name: Sell, data: { task_type: user } }
  - { id: end, kind: "bpmn:endEvent" }
  - { id: recall, kind: "bpmn:subProcess", name: Recall, data: { triggered_by_event: true } }
  - { id: recalled, kind: "bpmn:startEvent", parent: recall, data: { event_type: message, message: recall } }
  - id: pull
    kind: "bpmn:task"
    parent: recall
    run: { command: ./pull, allow_failure: true, result: CONTRACT }
    data: { mandatory: { accept: [pass] } }
  - { id: pulled, kind: "bpmn:endEvent", parent: recall }
edges:
  - { from: start, to: sell }
  - { from: sell, to: end }
  - { from: recalled, to: pull }
  - { from: pull, to: pulled }
"#
    .replace("CONTRACT", CONTRACT);
    let p = run(&app, "process_create", json!({ "source": source }))["id"].as_str().unwrap().to_string();
    let item = run(&app, "item_create", json!({ "process_id": p, "name": "s1" }))["id"].as_str().unwrap().to_string();
    let open = run(&app, "report_campaign", json!({ "process_id": p }));
    assert_eq!(count(&open["totals"], "obligations.undecided"), 1, "{}", open["totals"]["counts"]);
    assert_eq!(count(&open["totals"], "obligations.excluded"), 0);
    run(&app, "state_close", json!({ "item_id": item, "node_id": "sell" }));
    let done = run(&app, "report_campaign", json!({ "process_id": p }));
    assert_eq!(count(&done["totals"], "obligations.excluded"), 1, "{}", done["totals"]["counts"]);
    assert_eq!(done["totals"]["coverage"]["denominator"]["kind"], "empty");
}

/// Rounds of a loop with a progress check, what remains (a scope measured by two runs counted
/// once), and the waits there are now: for a lock, and outside.
#[test]
fn progress_remaining_and_waits_come_from_real_rows() {
    let app = App::temporary().unwrap();
    let project = run(&app, "project_create", json!({ "name": "Live" }))["id"].as_str().unwrap().to_string();
    let looped = r#"
name: Fixes
nodes:
  - { id: start, kind: "bpmn:startEvent" }
  - id: fix
    kind: "bpmn:task"
    name: Fix the next issue
    run: { command: ./fix }
    data: { progress: { scope: shared, ceiling: 100, allowance: 2, measure: fix.accepted, direction: increase, unresolved: fix.unresolved } }
  - { id: more, kind: "bpmn:exclusiveGateway" }
  - { id: end, kind: "bpmn:endEvent" }
edges:
  - { from: start, to: fix }
  - { from: fix, to: more }
  - { id: again, from: more, to: fix, condition: "fix.more" }
  - { id: done, from: more, to: end }
"#;
    let fixes =
        run(&app, "process_create", json!({ "project_id": project, "source": looped }))["id"].as_str().unwrap().to_string();
    let first = run(&app, "item_create", json!({ "process_id": fixes, "name": "f1" }))["id"].as_str().unwrap().to_string();
    let fix = |out: Value| {
        let job = run(&app, "job_claim", json!({ "worker": "w" }))["job"].clone();
        assert_eq!(job["node"]["id"], "fix", "{job}");
        run(&app, "job_complete", json!({ "job_id": job["id"], "token": job["token"], "exit_code": 0, "output": out }));
    };
    fix(json!({ "accepted": ["u1"], "unresolved": ["u2", "u3", "u4"], "more": true }));
    fix(json!({ "accepted": ["u1", "u2"], "unresolved": ["u3", "u4"], "more": true }));
    // A round that repeats the last one: no progress, within the allowance.
    fix(json!({ "accepted": ["u1", "u2"], "unresolved": ["u3", "u4"], "more": true }));
    // A second run measures the same scope.
    let second = run(&app, "item_create", json!({ "process_id": fixes, "name": "f2" }))["id"].as_str().unwrap().to_string();
    let mine = run(&app, "job_claim", json!({ "worker": "w" }))["job"].clone();
    let theirs = run(&app, "job_claim", json!({ "worker": "w" }))["job"].clone();
    assert_eq!(mine["item"]["id"], first.as_str(), "{mine}");
    assert_eq!(theirs["item"]["id"], second.as_str(), "{theirs}");
    run(
        &app,
        "job_complete",
        json!({ "job_id": mine["id"], "token": mine["token"], "exit_code": 0,
                                    "output": { "accepted": ["u1", "u2", "u3"], "unresolved": ["u4"], "more": true } }),
    );
    // What remains is the scope's latest measure (the first run's, 1), not the sum over the
    // runs that measured it.
    let report = run(&app, "report_campaign", json!({ "project_id": project }));
    let g = group(&report, "Fixes", "initial");
    assert_eq!(g["remaining"], json!([{ "units": "fix.unresolved", "count": 1 }]), "{}", g["contributors"]["remaining"]);
    assert_eq!(g["contributors"]["remaining"][0]["item_id"], first.as_str());
    // The second run's round leaves nothing unresolved: finished, a round with progress. It ends;
    // the first run is still open, and the scope's latest measure, taken by the finished run, is 0.
    run(
        &app,
        "job_complete",
        json!({ "job_id": theirs["id"], "token": theirs["token"], "exit_code": 0,
                                    "output": { "accepted": ["u1", "u2", "u3", "u4"], "unresolved": [], "more": false } }),
    );
    assert_eq!(run(&app, "item_get", json!({ "item_id": second }))["status"], "completed");
    assert_eq!(run(&app, "item_get", json!({ "item_id": first }))["status"], "in_progress");
    let marks = run(&app, "item_progress", json!({ "item_id": first }));
    let report = run(&app, "report_campaign", json!({ "project_id": project }));
    let g = group(&report, "Fixes", "initial");
    let verdicts: Vec<&Value> =
        g["contributors"]["iterations.progress"].as_array().unwrap().iter().map(|c| &c["verdict"]).collect();
    assert!(verdicts.contains(&&json!("finished")), "{verdicts:?} {marks}");
    assert_eq!(count(g, "iterations.progress"), 4, "three rounds with progress and the finished one: {} {marks}", g["counts"]);
    assert_eq!(count(g, "iterations.no_progress"), 1, "the repeated round: {marks}");
    assert_eq!(g["remaining"], json!([{ "units": "fix.unresolved", "count": 0 }]), "{}", g["contributors"]["remaining"]);
    assert_eq!(g["contributors"]["remaining"][0]["item_id"], second.as_str());

    // Waits now: a writer behind another, and a request waiting outside.
    let locked = |name: &str| {
        let source = format!(
            "name: {name}\nnodes:\n  - {{ id: s, kind: \"bpmn:startEvent\" }}\n  - {{ id: w, kind: \"bpmn:task\", run: {{ command: ./w, resources: [{{ key: \"path:/data\", mode: write }}] }} }}\n  - {{ id: e, kind: \"bpmn:endEvent\" }}\nedges:\n  - {{ from: s, to: w }}\n  - {{ from: w, to: e }}\n"
        );
        run(&app, "process_create", json!({ "project_id": project, "source": source }))["id"].as_str().unwrap().to_string()
    };
    let writes = locked("Writes");
    let w1 = run(&app, "item_create", json!({ "process_id": writes, "name": "w1" }))["id"].as_str().unwrap().to_string();
    let w2 = run(&app, "item_create", json!({ "process_id": writes, "name": "w2" }))["id"].as_str().unwrap().to_string();
    // The loops' queued fixes go first; then w1 takes the lock and w2 waits for it.
    loop {
        let job = run(&app, "job_claim", json!({ "worker": "w" }))["job"].clone();
        assert!(job.is_object(), "w1's job is given out");
        if job["item"]["id"] == w1.as_str() {
            break;
        }
    }
    let asks = run(
        &app,
        "process_create",
        json!({ "project_id": project, "source": "name: Asks\nnodes:\n  - { id: s, kind: \"bpmn:startEvent\" }\n  - { id: ask, kind: \"bpmn:task\", data: { external: { type: review, result: { version: 1, outcomes: { ok: {} } } } } }\n  - { id: e, kind: \"bpmn:endEvent\" }\nedges:\n  - { from: s, to: ask }\n  - { from: ask, to: e }\n" }),
    )["id"]
        .as_str()
        .unwrap()
        .to_string();
    let a1 = run(&app, "item_create", json!({ "process_id": asks, "name": "a1" }))["id"].as_str().unwrap().to_string();
    let report = run(&app, "report_campaign", json!({ "project_id": project }));
    let w = group(&report, "Writes", "initial");
    assert_eq!(count(w, "waits.locks"), 1, "{}", w["counts"]);
    assert_eq!(w["contributors"]["waits.locks"][0]["item_id"], w2.as_str());
    assert!(
        w["contributors"]["waits.locks"][0]["reason"].to_string().contains("path:/data"),
        "{}",
        w["contributors"]["waits.locks"]
    );
    let a = group(&report, "Asks", "initial");
    assert_eq!(count(a, "waits.external"), 1, "{}", a["counts"]);
    assert_eq!(a["contributors"]["waits.external"][0]["item_id"], a1.as_str());
}
