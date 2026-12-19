//! A report as of an earlier moment is the report that was made then: during a campaign with a
//! retry, a stale result, a replaced baseline, called runs, a changed definition, an archived run,
//! waits, and a bypass pending then approved, the campaign, process and gate reports are taken at
//! ten moments; made again at the end with
//! `as_of`, each is equal to the one taken then, field for field. Alone in its file: it moves the
//! clock, which is the same for every test of a test program.

use serde_json::{Value, json};
use tracegate::db::{App, advance_clock_for_tests};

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

const TRAIN: &str = r#"
name: Train
nodes:
  - { id: start, kind: "bpmn:startEvent" }
  - { id: fork, kind: "bpmn:parallelGateway" }
  - id: check_a
    kind: "bpmn:task"
    name: CHECK_A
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
    data: { mandatory: { accept: [pass] }, notes: NOTES }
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

/// The Train process, its check A named `name`; with a long text in it, so that its definition is
/// kept by the journal in full apart from its entries.
fn train(name: &str) -> String {
    TRAIN.replace("CONTRACT", CONTRACT).replace("CHECK_A", name).replace("NOTES", &format!("\"{}\"", "x".repeat(6000)))
}

fn claim(app: &App) -> Value {
    let job = run(app, "job_claim", json!({ "worker": "w", "capabilities": ["result_contract"] }))["job"].clone();
    assert!(job.is_object(), "a job is queued");
    job
}

fn pass(app: &App, job: &Value) {
    run(
        app,
        "job_complete",
        json!({ "job_id": job["id"], "token": job["token"], "exit_code": 0,
                "result": { "tracegate_result": 1, "operation_id": job["operation_id"], "attempt_id": job["attempt_id"],
                            "definition_digest": job["definition_digest"], "outcome": "pass", "data": {}, "evidence": [] } }),
    );
}

fn id(v: Value) -> String {
    v["id"].as_str().unwrap().to_string()
}

/// One report taken: which, with what, what it said, and the moment it was of.
struct Taken {
    op: &'static str,
    input: Value,
    output: Value,
    moment: String,
}

#[test]
fn a_report_as_of_a_moment_is_the_report_that_was_made_then() {
    let app = App::temporary().unwrap();
    let project = id(run(&app, "project_create", json!({ "name": "Campaigns" })));
    let campaign = id(run(&app, "campaign_create", json!({ "project_id": project, "name": "Spring" })));
    let unit = id(run(&app, "process_create", json!({ "project_id": project, "source": UNIT.replace("CONTRACT", CONTRACT) })));
    let train_id = id(run(&app, "process_create", json!({ "project_id": project, "source": train("Check A") })));
    let bench = id(run(&app, "process_create", json!({ "project_id": project, "source": BENCH })));
    let batch = id(run(&app, "process_create", json!({ "project_id": project, "source": BATCH })));
    let gated = id(run(&app, "process_create", json!({ "project_id": project, "source": GATED.replace("CONTRACT", CONTRACT) })));
    let mut items: Vec<String> = Vec::new();
    let mut taken: Vec<Taken> = Vec::new();
    // Every report, now; then the clock moves on before the next change (less than a lease).
    let mut take = |app: &App, items: &[String]| {
        let mut reports: Vec<(&'static str, Value, &'static str)> = vec![
            ("report_campaign", json!({ "campaign_id": campaign }), "as_of"),
            ("report_campaign", json!({ "project_id": project }), "as_of"),
            ("report_process", json!({ "process_id": train_id }), "generated_at"),
            ("report_process", json!({ "process_id": unit }), "generated_at"),
        ];
        for item in items {
            reports.push(("item_gates", json!({ "item_id": item }), "-"));
        }
        // A gate report does not say when it was made: it is of the campaign report's moment, as
        // nothing changes in between.
        let mut first = String::new();
        for (op, input, field) in reports {
            let output = run(app, op, input.clone());
            let moment = match output[field].as_str() {
                Some(m) => m.to_string(),
                None => first.clone(),
            };
            if first.is_empty() {
                first = moment.clone();
            }
            taken.push(Taken { op, input, output, moment });
        }
        advance_clock_for_tests(2.0);
    };

    // 1. Nothing has run yet.
    take(&app, &items);

    // 2. r1 started; check A failed once and waits for its retry while check B runs.
    let r1 = id(run(
        &app,
        "item_create",
        json!({ "process_id": train_id, "name": "r1", "campaign_id": campaign,
                "variables": { "baseline_a": "a1", "baseline_b": "b1", "route": "quick", "units": ["u1", "u2"] } }),
    ));
    items.push(r1.clone());
    let mut a = claim(&app);
    let mut b = claim(&app);
    if a["node"]["id"] == "check_b" {
        std::mem::swap(&mut a, &mut b);
    }
    run(&app, "job_fail", json!({ "job_id": a["id"], "token": a["token"], "error": "it crashed" }));
    take(&app, &items);

    // 3. Check A passed on its retry; check B's baseline was replaced while it ran: its result is stale.
    let a2 = claim(&app);
    pass(&app, &a2);
    run(&app, "item_update", json!({ "item_id": r1, "variables": { "baseline_b": "b2" } }));
    pass(&app, &b);
    take(&app, &items);

    // 4. Check B run again on the new baseline, and the two units r1 called: r1 is done.
    run(&app, "item_revalidate", json!({ "item_id": r1, "node_id": "check_b", "reason": "baseline b2" }));
    let b2 = claim(&app);
    pass(&app, &b2);
    for _ in 0..2 {
        let t = claim(&app);
        pass(&app, &t);
    }
    assert_eq!(run(&app, "item_get", json!({ "item_id": r1 }))["status"], "completed");
    take(&app, &items);

    // 5. r3 passed everything, then its baseline A was replaced; the definition of Train changed;
    // r2 started on the full route.
    let r3 = id(run(
        &app,
        "item_create",
        json!({ "process_id": train_id, "name": "r3", "campaign_id": campaign,
                "variables": { "baseline_a": "a1", "baseline_b": "b1", "route": "quick", "units": ["u3"] } }),
    ));
    items.push(r3.clone());
    for _ in 0..3 {
        let j = claim(&app);
        pass(&app, &j);
    }
    run(&app, "item_update", json!({ "item_id": r3, "variables": { "baseline_a": "a2" } }));
    let mut graph = run(&app, "process_get", json!({ "process_id": train_id }))["graph"].clone();
    for node in graph["nodes"].as_array_mut().unwrap() {
        if node["id"] == "check_a" {
            node["name"] = json!("Check A, renamed");
        }
    }
    run(&app, "process_update", json!({ "process_id": train_id, "graph": graph }));
    let r2 = id(run(
        &app,
        "item_create",
        json!({ "process_id": train_id, "name": "r2", "campaign_id": campaign,
                "variables": { "baseline_a": "a1", "baseline_b": "b1", "route": "full", "units": [] } }),
    ));
    items.push(r2.clone());
    take(&app, &items);

    // 6. r3 deleted: its receipts keep it, archived.
    let gone = run(&app, "item_delete", json!({ "item_id": r3 }));
    assert_eq!(gone["archived"], json!(r3), "{gone}");
    take(&app, &items);

    // 7. Two runs need the bench: one has it, the other waits for its lock; a third waits for an
    // answer from outside.
    let b1 = id(run(&app, "item_create", json!({ "process_id": bench, "name": "b1" })));
    let b2 = id(run(&app, "item_create", json!({ "process_id": bench, "name": "b2" })));
    let a1 = id(run(&app, "item_create", json!({ "process_id": batch, "name": "a1" })));
    let holder = run(&app, "job_claim", json!({ "worker": "plain" }))["job"].clone();
    assert_eq!(holder["item"]["id"], json!(b1), "{holder}");
    take(&app, &items);

    // 8. The waits are over; r2, which had no result yet, is deleted for good.
    run(&app, "job_complete", json!({ "job_id": holder["id"], "token": holder["token"], "exit_code": 0 }));
    let next = run(&app, "job_claim", json!({ "worker": "plain" }))["job"].clone();
    assert_eq!(next["item"]["id"], json!(b2), "{next}");
    run(&app, "job_complete", json!({ "job_id": next["id"], "token": next["token"], "exit_code": 0 }));
    let r = run(&app, "external_claim", json!({ "owner": "o", "types": ["batch"] }))["request"].clone();
    run(
        &app,
        "external_submit",
        json!({ "request_id": r["id"], "token": r["token"], "operation_id": r["operation_id"],
                "result": { "tracegate_result": 1, "operation_id": r["operation_id"], "outcome": "done", "data": {}, "evidence": [] } }),
    );
    let gone = run(&app, "item_delete", json!({ "item_id": r2 }));
    assert!(gone.get("archived").is_none(), "deleted, not archived: {gone}");
    items.retain(|i| *i != r2);
    take(&app, &items);

    // 9. g1's check failed: its verification waits, blocked; a bypass of the check is asked for
    // and confirmed, not yet approved.
    run(&app, "bypass_configure", json!({ "project_id": project, "bypass": "allowed", "actor": "ann" }));
    let g1 = id(run(&app, "item_create", json!({ "process_id": gated, "name": "g1" })));
    items.push(g1.clone());
    let c = claim(&app);
    run(
        &app,
        "job_complete",
        json!({ "job_id": c["id"], "token": c["token"], "exit_code": 1,
                "result": { "tracegate_result": 1, "operation_id": c["operation_id"], "attempt_id": c["attempt_id"],
                            "definition_digest": c["definition_digest"], "outcome": "fail", "data": {}, "evidence": [] } }),
    );
    let asked =
        run(&app, "bypass_request", json!({ "item_id": g1, "node_id": "check", "reason": "checked by hand", "actor": "ann" }));
    run(&app, "bypass_confirm", json!({ "bypass_id": asked["id"], "typed": "Check", "actor": "ann" }));
    take(&app, &items);

    // 10. Approved: g1 went past the check, bypassed, and completed.
    run(&app, "bypass_approve", json!({ "bypass_id": asked["id"], "actor": "ann" }));
    let v = claim(&app);
    pass(&app, &v);
    assert_eq!(run(&app, "item_get", json!({ "item_id": g1 }))["status"], "completed");
    take(&app, &items);

    // Made again now, each as of its moment: the same report.
    assert!(taken.iter().map(|t| t.moment.clone()).collect::<std::collections::BTreeSet<_>>().len() >= 8);
    for t in &taken {
        let mut input = t.input.clone();
        input["as_of"] = json!(t.moment);
        let again = run(&app, t.op, input.clone());
        assert_eq!(again, t.output, "{} {input}: made again, it differs", t.op);
    }

    // What the moments show: the definition of then, a run made later left out, one archived later counted.
    let at = |k: usize| taken.iter().filter(|t| t.op == "report_campaign").nth(2 * k).unwrap().moment.clone();
    let then = run(&app, "report_process", json!({ "process_id": train_id, "as_of": at(1) }));
    assert!(then.to_string().contains("\"Check A\"") && !then.to_string().contains("renamed"), "{then}");
    let now = run(&app, "report_process", json!({ "process_id": train_id }));
    assert!(now.to_string().contains("Check A, renamed"), "{now}");
    // A run keeps the definition it started on, then and now.
    let pinned = run(&app, "item_gates", json!({ "item_id": r1 }));
    assert!(!pinned.to_string().contains("renamed"), "{pinned}");
    let early = run(&app, "report_campaign", json!({ "campaign_id": campaign, "as_of": at(1) }));
    assert_eq!(early["totals"]["counts"]["runs.total"], 1, "{}", early["totals"]["counts"]);
    let before_archive = run(&app, "report_campaign", json!({ "campaign_id": campaign, "as_of": at(4) }));
    assert_eq!(before_archive["totals"]["counts"]["runs.total"], 3 + 3, "r1, r3, r2 and the three units they called");
    assert!(before_archive["totals"]["counts"].get("runs.archived").is_none(), "r3 was not archived yet");
    let archived = run(&app, "report_campaign", json!({ "campaign_id": campaign, "as_of": at(5) }));
    assert_eq!(archived["totals"]["counts"]["runs.archived"], 2, "r3 and the unit it called: {}", archived["totals"]["counts"]);
    assert_eq!(archived["totals"]["counts"]["runs.total"], 3 + 3, "archived, still counted");
    // The waits open at moment 7, over at 8; r2, deleted since, was there at 7.
    let waiting = run(&app, "report_campaign", json!({ "project_id": project, "as_of": at(6) }));
    let counts = &waiting["totals"]["counts"];
    assert_eq!((counts["waits.locks"].as_i64(), counts["waits.external"].as_i64()), (Some(1), Some(1)), "{counts}");
    let lock = &waiting["groups"].as_array().unwrap().iter().find(|g| g["key"]["process_id"] == json!(bench)).unwrap()["contributors"]
        ["waits.locks"][0];
    assert_eq!(lock["item_id"], json!(b2));
    assert!(lock["reason"].as_str().unwrap().contains("name:bench is held (write)"), "{lock}");
    assert!(waiting.to_string().contains(&format!("\"{r2}\"")), "r2 is in the report of then");
    let over = run(&app, "report_campaign", json!({ "project_id": project, "as_of": at(7) }));
    assert!(over["totals"]["counts"].get("waits.locks").is_none_or(|n| n == 0), "{}", over["totals"]["counts"]);
    assert!(!over.to_string().contains(&format!("\"{r2}\"")), "r2 is gone from the report of now");
    let _ = a1;
    // Blocked with a bypass pending at 9; bypassed at 10, counted apart, never accepted.
    let gate_at = |k: usize| {
        let gates = run(&app, "item_gates", json!({ "item_id": g1, "as_of": at(k) }));
        let check = gates["gates"].as_array().unwrap().iter().find(|g| g["node_id"] == "check").unwrap().clone();
        (gates, check)
    };
    let (pending, check) = gate_at(8);
    assert_eq!(check["state"], "rejected", "{check}");
    assert_eq!(pending["bypasses"][0]["state"], "confirmed", "{pending}");
    assert_eq!(pending["gates"].as_array().unwrap().iter().find(|g| g["node_id"] == "verify").unwrap()["state"], "blocked");
    let (done, check) = gate_at(9);
    assert_eq!(check["state"], "bypassed", "{check}");
    assert_eq!(done["bypasses"][0]["state"], "approved");
    let counts =
        |k: usize| run(&app, "report_campaign", json!({ "project_id": project, "as_of": at(k) }))["totals"]["counts"].clone();
    assert!(counts(8).get("obligations.bypassed").is_none(), "{}", counts(8));
    assert_eq!(counts(9)["obligations.bypassed"], 1, "{}", counts(9));
    assert!(counts(7).get("obligations.bypassed").is_none());

    // A moment before the workspace was made is refused; one still to come is now; a wrong one says so.
    let refused = app.run("report_campaign", json!({ "campaign_id": campaign, "as_of": "2001-01-01T00:00:00Z" }), "cli");
    assert!(refused.unwrap_err().to_string().contains("before this workspace was made"));
    let future = run(&app, "report_campaign", json!({ "campaign_id": campaign, "as_of": "2999-01-01T00:00:00Z" }));
    assert_ne!(future["as_of"], "2999-01-01T00:00:00Z");
    let mut live = run(&app, "report_campaign", json!({ "campaign_id": campaign }));
    live["as_of"] = future["as_of"].clone();
    assert_eq!(numbers(&future), numbers(&live));
    let wrong = app.run("item_gates", json!({ "item_id": r1, "as_of": "yesterday" }), "cli");
    assert!(wrong.unwrap_err().to_string().contains("RFC 3339"));
}

const BENCH: &str = r#"
name: Bench
nodes:
  - { id: start, kind: "bpmn:startEvent" }
  - { id: work, kind: "bpmn:task", name: Use the bench, run: { command: ./work, resources: [{ key: "name:bench", mode: write }] } }
  - { id: end, kind: "bpmn:endEvent" }
edges:
  - { from: start, to: work }
  - { from: work, to: end }
"#;

const BATCH: &str = r#"
name: Batch
nodes:
  - { id: start, kind: "bpmn:startEvent" }
  - { id: batch, kind: "bpmn:task", name: Run batch, data: { external: { type: batch, result: { version: 1, outcomes: { done: {} } } } } }
  - { id: end, kind: "bpmn:endEvent" }
edges:
  - { from: start, to: batch }
  - { from: batch, to: end }
"#;

/// A check, and a verification that requires it.
const GATED: &str = r#"
name: Gated
nodes:
  - { id: start, kind: "bpmn:startEvent" }
  - { id: check, kind: "bpmn:task", name: Check, run: { command: ./check, allow_failure: true, result: CONTRACT }, data: { mandatory: { accept: [pass] } } }
  - { id: verify, kind: "bpmn:task", run: { command: ./verify, allow_failure: true, result: CONTRACT }, data: { mandatory: { accept: [pass] }, requires: [check] } }
  - { id: end, kind: "bpmn:endEvent" }
edges:
  - { from: start, to: check }
  - { from: check, to: verify }
  - { from: verify, to: end }
"#;

fn numbers(report: &Value) -> Value {
    json!({ "totals": report["totals"]["counts"], "groups": report["groups"].as_array().map(|g| g.len()) })
}
