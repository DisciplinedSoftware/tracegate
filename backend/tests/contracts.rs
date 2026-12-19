//! Result contracts: a command declares the outcomes it may end with, what its exit codes mean and
//! the evidence each outcome needs; the engine lets the item move on only on a result that meets them.

use base64::Engine;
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

const CHECKED: &str = r#"
name: Checked
nodes:
  - { id: start, kind: "bpmn:startEvent" }
  - id: check
    kind: "bpmn:task"
    name: Check
    run:
      command: ./check.sh
      retries: RETRIES
      allow_failure: true
      result:
        version: 1
        outcomes:
          proven: { exit_codes: [0], evidence: [report] }
          partial: { exit_codes: [3], evidence: [report] }
          blocked: { exit_codes: [4] }
  - { id: route, kind: "bpmn:exclusiveGateway" }
  - { id: done, kind: "bpmn:task", name: Done }
  - { id: more, kind: "bpmn:task", name: More }
  - { id: stuck, kind: "bpmn:task", name: Stuck }
  - { id: end, kind: "bpmn:endEvent" }
edges:
  - { from: start, to: check }
  - { from: check, to: route }
  - { from: route, to: done, condition: "check.outcome = 'proven'" }
  - { from: route, to: more, condition: "check.outcome = 'partial'" }
  - { from: route, to: stuck }
  - { from: done, to: end }
  - { from: more, to: end }
  - { from: stuck, to: end }
"#;

fn setup(retries: u32) -> (App, String) {
    let app = App::temporary().unwrap();
    let p = run(&app, "process_create", json!({ "source": CHECKED.replace("RETRIES", &retries.to_string()) }));
    let item = run(&app, "item_create", json!({ "process_id": p["id"], "name": "x" }));
    (app, item["id"].as_str().unwrap().to_string())
}

const STRICT: [&str; 2] = ["result_contract", "protected"];

fn claim(app: &App) -> Value {
    run(app, "job_claim", json!({ "worker": "w", "capabilities": STRICT }))["job"].clone()
}

/// Uploads a file for the claimed attempt, as a worker does with what is in $TG_ARTIFACTS.
fn upload(app: &App, job: &Value, name: &str, content: &str) -> Value {
    run(
        app,
        "document_add",
        json!({ "job_id": job["id"], "token": job["token"], "name": name,
                "content_base64": base64::engine::general_purpose::STANDARD.encode(content) }),
    )
}

fn envelope(job: &Value, outcome: &str, evidence: Value) -> Value {
    json!({ "tracegate_result": 1, "operation_id": job["operation_id"], "attempt_id": job["attempt_id"],
            "outcome": outcome, "data": { "cases": 12 }, "evidence": evidence })
}

fn complete(app: &App, job: &Value, code: i64, result: Value) -> Value {
    run(app, "job_complete", json!({ "job_id": job["id"], "token": job["token"], "exit_code": code, "result": result }))
}

fn item(app: &App, id: &str) -> Value {
    run(app, "item_get", json!({ "item_id": id }))
}

fn current(app: &App, id: &str) -> Vec<String> {
    item(app, id)["tracking"]["current"].as_array().unwrap().iter().map(|v| v["node_id"].as_str().unwrap().to_string()).collect()
}

fn job_of(app: &App, id: &str) -> Value {
    let jobs = run(app, "job_list", json!({ "item_id": id }));
    run(app, "job_get", json!({ "job_id": jobs["jobs"][0]["id"] }))
}

#[test]
fn a_valid_result_moves_the_item_on_by_its_outcome() {
    let (app, id) = setup(0);
    let job = claim(&app);
    assert_eq!(job["spec"]["result"]["outcomes"]["proven"]["exit_codes"], json!([0]));
    assert!(job["operation_id"].as_str().unwrap().starts_with("op_"));
    let doc = upload(&app, &job, "report.md", "all twelve cases pass");
    let answer = complete(
        &app,
        &job,
        0,
        envelope(&job, "proven", json!([{ "role": "report", "document_id": doc["id"], "sha256": doc["sha256"] }])),
    );
    assert_eq!(answer["job"]["status"], "succeeded");
    assert_eq!(answer["job"]["outcome"], "proven");
    assert_eq!(current(&app, &id), ["done"]);
    let check = &item(&app, &id)["variables"]["check"];
    assert_eq!(check["outcome"], "proven");
    assert_eq!(check["data"]["cases"], 12);
    assert_eq!(check["evidence"][0]["document_id"], doc["id"]);
    assert_eq!(check["exit_code"], 0);
    assert_eq!(check["operation_id"], job["operation_id"]);
    // The attempt keeps what was reported, as it was received.
    let kept = job_of(&app, &id);
    assert_eq!(kept["attempts"][0]["status"], "completed");
    assert_eq!(kept["attempts"][0]["report"]["result"]["outcome"], "proven");
}

#[test]
fn a_declared_non_zero_outcome_is_routed_as_data() {
    let (app, id) = setup(0);
    let job = claim(&app);
    let doc = upload(&app, &job, "report.md", "7 of 12");
    // Exit code 3 means `partial`: a result, not a failure (and not because of allow_failure).
    complete(&app, &job, 3, envelope(&job, "partial", json!([{ "role": "report", "document_id": doc["id"] }])));
    assert_eq!(current(&app, &id), ["more"]);
    assert_eq!(item(&app, &id)["variables"]["check"]["ok"], false, "ok still says how the command exited");
    // An outcome that needs no evidence.
    let (app, id) = setup(0);
    let job = claim(&app);
    complete(&app, &job, 4, envelope(&job, "blocked", json!([])));
    assert_eq!(current(&app, &id), ["stuck"]);
}

/// Each of these results is refused, `allow_failure` notwithstanding; the attempt fails with the reason.
#[test]
fn results_that_break_the_contract_fail_the_attempt() {
    type Case = (&'static str, fn(&App, &Value) -> Value);
    let cases: Vec<Case> = vec![
        ("no result envelope was reported", |app, job| {
            run(app, "job_complete", json!({ "job_id": job["id"], "token": job["token"], "exit_code": 0 }))
        }),
        ("the worker found no usable result: $TG_OUTPUT is not valid JSON", |app, job| {
            run(
                app,
                "job_complete",
                json!({ "job_id": job["id"], "token": job["token"], "exit_code": 0,
                                              "result_problem": "$TG_OUTPUT is not valid JSON (EOF)" }),
            )
        }),
        ("version 2", |app, job| {
            let mut e = envelope(job, "blocked", json!([]));
            e["tracegate_result"] = json!(2);
            complete(app, job, 4, e)
        }),
        ("the exit code 0 means 'proven', but the result says 'blocked'", |app, job| {
            complete(app, job, 0, envelope(job, "blocked", json!([])))
        }),
        ("the exit code 1 is not declared", |app, job| complete(app, job, 1, envelope(job, "blocked", json!([])))),
        ("'unheard' is not one of the declared outcomes", |app, job| complete(app, job, 4, envelope(job, "unheard", json!([])))),
        ("requires evidence of the role 'report'", |app, job| complete(app, job, 0, envelope(job, "proven", json!([])))),
        ("answers operation 'op_other'", |app, job| {
            let mut e = envelope(job, "blocked", json!([]));
            e["operation_id"] = json!("op_other");
            complete(app, job, 4, e)
        }),
        ("the field 'exit_code'", |app, job| {
            let mut e = envelope(job, "blocked", json!([]));
            e["exit_code"] = json!(0);
            complete(app, job, 4, e)
        }),
        ("artifacts were not uploaded: report.md: too large", |app, job| {
            run(
                app,
                "job_complete",
                json!({ "job_id": job["id"], "token": job["token"], "exit_code": 4,
                "result": envelope(job, "blocked", json!([])), "upload_failures": ["report.md: too large"] }),
            )
        }),
        ("has the SHA-256", |app, job| {
            let doc = upload(app, job, "report.md", "x");
            complete(
                app,
                job,
                0,
                envelope(job, "proven", json!([{ "role": "report", "document_id": doc["id"], "sha256": "0".repeat(64) }])),
            )
        }),
        ("the artifact 'report.md' was not uploaded", |app, job| {
            complete(app, job, 0, envelope(job, "proven", json!([{ "role": "report", "artifact": "report.md" }])))
        }),
        ("needs the SHA-256 of what it points at", |app, job| {
            complete(app, job, 0, envelope(job, "proven", json!([{ "role": "report", "locator": "s3://bucket/r.md" }])))
        }),
    ];
    for (expected, act) in cases {
        let (app, id) = setup(0);
        let job = claim(&app);
        let answer = act(&app, &job);
        assert_eq!(answer["job"]["status"], "failed", "{expected}: {answer}");
        let error = answer["job"]["error"].as_str().unwrap();
        assert!(error.contains("does not meet its contract") && error.contains(expected), "{expected}: {error}");
        assert_eq!(current(&app, &id), ["check"], "{expected}");
        let kept = job_of(&app, &id);
        assert_eq!(kept["attempts"][0]["status"], "failed");
        assert!(kept["attempts"][0]["diagnostic"].as_str().unwrap().contains(expected), "{expected}");
    }
}

#[test]
fn evidence_from_an_earlier_attempt_or_another_item_is_refused() {
    let (app, _) = setup(1);
    let first = claim(&app);
    let old = upload(&app, &first, "report.md", "from attempt 1");
    complete(&app, &first, 1, envelope(&first, "blocked", json!([])));
    // The attempt failed and is retried: attempt 2 cannot promote what attempt 1 left.
    let second = claim(&app);
    assert_eq!(second["attempt"], 2);
    assert_eq!(second["operation_id"], first["operation_id"], "retries keep the operation id");
    assert_ne!(second["attempt_id"], first["attempt_id"]);
    let answer = complete(&app, &second, 0, envelope(&second, "proven", json!([{ "role": "report", "document_id": old["id"] }])));
    assert!(answer["job"]["error"].as_str().unwrap().contains("was not uploaded for this attempt"), "{answer}");
    // A result made for attempt 1 is not one of attempt 2.
    let (app, _) = setup(1);
    let first = claim(&app);
    complete(&app, &first, 1, envelope(&first, "blocked", json!([])));
    let second = claim(&app);
    let answer = complete(&app, &second, 4, envelope(&first, "blocked", json!([])));
    assert!(answer["job"]["error"].as_str().unwrap().contains("not to the current attempt"), "{answer}");
    // A document of another item.
    let (app, id) = setup(0);
    let other = run(&app, "item_create", json!({ "process_id": item(&app, &id)["process_id"], "name": "other", "start": false }));
    let foreign = run(&app, "document_add", json!({ "item_id": other["id"], "name": "r.md", "text": "x" }));
    let job = claim(&app);
    let answer = complete(&app, &job, 0, envelope(&job, "proven", json!([{ "role": "report", "document_id": foreign["id"] }])));
    assert!(answer["job"]["error"].as_str().unwrap().contains("does not belong to this item"), "{answer}");
}

#[test]
fn a_stored_document_whose_bytes_changed_is_not_evidence() {
    let (app, _) = setup(0);
    let job = claim(&app);
    let doc = upload(&app, &job, "report.md", "original");
    // The same length: only reading it again shows the change.
    std::fs::write(app.blobs.path(doc["sha256"].as_str().unwrap()), "Original").unwrap();
    let answer = complete(&app, &job, 0, envelope(&job, "proven", json!([{ "role": "report", "document_id": doc["id"] }])));
    assert!(answer["job"]["error"].as_str().unwrap().contains("no longer has its SHA-256"), "{answer}");
}

#[test]
fn a_citation_alone_does_not_meet_required_evidence_but_is_kept_beside_it() {
    // A locator with a digest is a claim about bytes Tracegate has not seen.
    let (app, _) = setup(0);
    let job = claim(&app);
    let sha = "ab".repeat(32);
    let cited = json!({ "role": "report", "locator": "s3://bucket/run/1.tar", "sha256": sha });
    let answer = complete(&app, &job, 0, envelope(&job, "proven", json!([cited])));
    assert!(answer["job"]["error"].as_str().unwrap().contains("only a citation was given"), "{answer}");
    // Beside verified evidence it is kept, marked as a citation.
    drop(app);
    let (app, id) = setup(0);
    let job = claim(&app);
    let doc = upload(&app, &job, "report.md", "the report");
    complete(&app, &job, 0, envelope(&job, "proven", json!([{ "role": "report", "document_id": doc["id"] }, cited])));
    assert_eq!(current(&app, &id), ["done"]);
    let evidence = &item(&app, &id)["variables"]["check"]["evidence"];
    assert_eq!(evidence[0]["verified"], "bytes");
    assert_eq!(evidence[1]["verified"], "citation");
    let kept = run(&app, "evidence_list", json!({ "item_id": id }))["evidence"].clone();
    assert_eq!(kept.as_array().unwrap().len(), 2, "{kept}");
    assert_eq!(kept[1]["locator"], "s3://bucket/run/1.tar");
    assert_eq!(kept[1]["verified"], "citation");
}

#[test]
fn a_file_locator_under_an_approved_folder_is_read_hashed_and_kept() {
    let root = std::env::temp_dir().join(format!("tg-evidence-{}", std::process::id()));
    std::fs::create_dir_all(&root).unwrap();
    let file = root.join("run 1.txt");
    std::fs::write(&file, "proof").unwrap();
    let sha = tracegate::snapshot::sha256_hex(b"proof");
    let locator = format!("file://{}", file.to_str().unwrap().replace(' ', "%20"));
    let cite = |locator: &str| json!([{ "role": "report", "locator": locator, "sha256": sha }]);

    // No folder approved: the attempt fails, with the reason on record.
    let (app, _) = setup(0);
    let job = claim(&app);
    let answer = complete(&app, &job, 0, envelope(&job, "proven", cite(&locator)));
    assert!(answer["job"]["error"].as_str().unwrap().contains("no evidence folder is approved"), "{answer}");

    // Approved: the content is stored and the evidence is verified bytes.
    let (app, id) = setup(0);
    app.evidence_roots.write().unwrap().push(root.clone());
    let job = claim(&app);
    let answer = complete(&app, &job, 0, envelope(&job, "proven", cite(&locator)));
    assert_eq!(current(&app, &id), ["done"], "{answer}");
    assert!(app.blobs.exists(&sha));
    let kept = run(&app, "evidence_list", json!({ "item_id": id }))["evidence"].clone();
    assert_eq!(kept[0]["verified"], "bytes");
    assert_eq!(kept[0]["size"], 5);

    // A caller cannot claim the file was read.
    let (app, _) = setup(0);
    let job = claim(&app);
    tracegate::blobstore::put_bytes(app.blobs.as_ref(), b"proof").unwrap();
    let claimed = json!([{ "role": "report", "locator": locator, "sha256": sha, "tracegate_read_sha256": sha }]);
    let answer = complete(&app, &job, 0, envelope(&job, "proven", claimed));
    assert!(answer["job"]["error"].as_str().unwrap().contains("was not read"), "{answer}");

    // Changed since it was cited.
    let (app, _) = setup(0);
    app.evidence_roots.write().unwrap().push(root.clone());
    let job = claim(&app);
    std::fs::write(&file, "edited").unwrap();
    let answer = complete(&app, &job, 0, envelope(&job, "proven", cite(&locator)));
    assert!(answer["job"]["error"].as_str().unwrap().contains("has changed"), "{answer}");

    // Outside the approved folders, even by way of `..`.
    let (app, _) = setup(0);
    app.evidence_roots.write().unwrap().push(root.clone());
    let job = claim(&app);
    let outside = std::env::temp_dir().join(format!("tg-outside-{}.txt", std::process::id()));
    std::fs::write(&outside, "proof").unwrap();
    let sneaky = format!("file://{}/../{}", root.to_str().unwrap(), outside.file_name().unwrap().to_str().unwrap());
    let answer = complete(&app, &job, 0, envelope(&job, "proven", cite(&sneaky)));
    assert!(answer["job"]["error"].as_str().unwrap().contains("not under an approved evidence folder"), "{answer}");
    let _ = std::fs::remove_dir_all(&root);
    let _ = std::fs::remove_file(&outside);
}

#[test]
fn the_digest_of_another_items_file_cited_by_locator_is_only_a_citation() {
    let (app, _) = setup(0);
    let other = run(&app, "document_add", json!({ "process_id": job_process(&app), "name": "x.md", "text": "elsewhere" }));
    let job = claim(&app);
    let cited = json!([{ "role": "report", "locator": "s3://bucket/x.md", "sha256": other["sha256"] }]);
    let answer = complete(&app, &job, 0, envelope(&job, "proven", cited));
    assert!(answer["job"]["error"].as_str().unwrap().contains("only a citation was given"), "{answer}");
}

fn job_process(app: &App) -> Value {
    run(app, "process_list", json!({}))["processes"][0]["id"].clone()
}

#[test]
fn an_identical_report_sent_again_gets_the_same_answer_and_a_different_one_is_refused() {
    let (app, _) = setup(0);
    let job = claim(&app);
    let result = envelope(&job, "blocked", json!([]));
    let first = complete(&app, &job, 4, result.clone());
    let again = complete(&app, &job, 4, result.clone());
    assert_eq!(again["duplicate"], true);
    assert_eq!(again["job"], first["job"]);
    let mut other = result.clone();
    other["data"] = json!({ "cases": 13 });
    let why = fails(&app, "job_complete", json!({ "job_id": job["id"], "token": job["token"], "exit_code": 4, "result": other }));
    assert!(why.contains("already reported differently"), "{why}");
    // Plain commands too: the lost answer to a report can be asked for again.
    let app = App::temporary().unwrap();
    let p = run(
        &app,
        "process_create",
        json!({ "source": "name: P\nnodes:\n  - { id: a, kind: \"bpmn:task\", run: { command: x } }\n" }),
    );
    run(&app, "item_create", json!({ "process_id": p["id"], "name": "i" }));
    let job = run(&app, "job_claim", json!({ "worker": "old" }))["job"].clone();
    let report = json!({ "job_id": job["id"], "token": job["token"], "exit_code": 0, "output": { "a": 1 } });
    let first = run(&app, "job_complete", report.clone());
    assert_eq!(run(&app, "job_complete", report)["job"], first["job"]);
}

#[test]
fn workers_that_do_not_support_contracts_are_not_given_such_jobs() {
    let (app, _) = setup(0);
    assert!(run(&app, "job_claim", json!({ "worker": "old" }))["job"].is_null());
    assert!(run(&app, "job_claim", json!({ "worker": "half", "capabilities": ["protected"] }))["job"].is_null());
    assert!(claim(&app).is_object());
}

#[test]
fn a_person_cannot_write_a_contract_result_by_closing_the_state() {
    let (app, id) = setup(0);
    let why =
        fails(&app, "state_close", json!({ "item_id": id, "actor": "p", "variables": { "check": { "outcome": "proven" } } }));
    assert!(why.contains("reports its result under its contract"), "{why}");
    // Closing it without writing its result is still possible: the gate then decides on what is known.
    run(&app, "state_close", json!({ "item_id": id, "actor": "p", "outcome": "route" }));
}

#[test]
fn contracts_are_checked_when_declared_and_kept_through_every_format() {
    let app = App::temporary().unwrap();
    for (bad, why) in [
        ("version: 2, outcomes: { ok: { exit_codes: [0] } }", "version is 2"),
        ("version: 1, outcomes: {}", "names no outcome"),
        ("version: 1, outcomes: { Proven: { exit_codes: [0] } }", "is not valid"),
        ("version: 1, outcomes: { a: { exit_codes: [0] }, b: { exit_codes: [0] } }", "means both"),
        ("version: 1, outcomes: { a: {} }", "lists no exit code"),
        ("version: 1, outcomes: { a: { exit_codes: [0], evidence: [Report] } }", "evidence role"),
    ] {
        let source =
            format!("name: Bad\nnodes:\n  - {{ id: a, kind: \"bpmn:task\", run: {{ command: x, result: {{ {bad} }} }} }}\n");
        let error = fails(&app, "process_create", json!({ "source": source }));
        assert!(error.contains(why), "{bad}: {error}");
    }
    let error = fails(
        &app,
        "process_create",
        json!({ "source": "name: P\nnodes:\n  - { id: a, kind: \"bpmn:task\", run: { command: x, protected: true } }\n" }),
    );
    assert!(error.contains("needs one"), "{error}");

    let p = run(&app, "process_create", json!({ "source": CHECKED.replace("RETRIES", "1") }));
    let original = p["graph"]["nodes"].as_array().unwrap().iter().find(|n| n["id"] == "check").unwrap()["run"].clone();
    assert_eq!(original["result"]["outcomes"]["partial"]["evidence"], json!(["report"]));
    for format in ["yaml", "json", "bpmn"] {
        let exported = run(&app, "process_export", json!({ "process_id": p["id"], "format": format }));
        let back = run(&app, "process_create", json!({ "source": exported["source"], "name": format!("Back {format}") }));
        let run_spec = back["graph"]["nodes"].as_array().unwrap().iter().find(|n| n["id"] == "check").unwrap()["run"].clone();
        assert_eq!(run_spec, original, "{format}");
    }
}

/// A real worker runs a command that writes an envelope and an artifact it cites by name.
#[cfg(unix)]
#[test]
fn a_worker_reports_the_envelope_and_the_artifacts_of_a_strict_command() {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use tracegate::worker::{self, Client, WorkerOptions};

    let app = Arc::new(App::temporary().unwrap());
    let command = r#"echo "12 cases" > "$TG_ARTIFACTS/report.md"; printf '{"tracegate_result":1,"operation_id":"%s","attempt_id":"%s","outcome":"partial","data":{"cases":12},"evidence":[{"role":"report","artifact":"report.md"}]}' "$TG_OPERATION_ID" "$TG_ATTEMPT_ID" > "$TG_OUTPUT"; exit 3"#;
    let source = CHECKED.replace("RETRIES", "0").replace("./check.sh", &format!("'{}'", command.replace('\'', "''")));
    let p = run(&app, "process_create", json!({ "source": source }));
    let id = run(&app, "item_create", json!({ "process_id": p["id"], "name": "x" }))["id"].as_str().unwrap().to_string();
    let bad = run(&app, "item_create", json!({ "process_id": p["id"], "name": "y", "start": false }));
    run(
        &app,
        "node_update",
        json!({ "process_id": p["id"], "node_id": "check", "run": {
        "command": "echo not json > \"$TG_OUTPUT\"", "result": { "version": 1, "outcomes": { "proven": { "exit_codes": [0] } } } } }),
    );
    run(&app, "item_start", json!({ "item_id": bad["id"] }));

    let stop = Arc::new(AtomicBool::new(false));
    let options = WorkerOptions {
        name: "strict".into(),
        pools: vec!["default".into()],
        workdir: app.data_dir.join("work"),
        poll: std::time::Duration::from_millis(20),
        lease_seconds: 30.0,
    };
    let threads = worker::spawn(Arc::new(Client::local(app.clone())), options, 1, stop.clone());
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    let done = || {
        run(&app, "job_list", json!({}))["jobs"]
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
    assert_eq!(current(&app, &id), ["more"]);
    let check = &item(&app, &id)["variables"]["check"];
    assert_eq!(check["outcome"], "partial");
    assert_eq!(check["evidence"][0]["name"], "report.md");
    let failed = job_of(&app, bad["id"].as_str().unwrap());
    assert_eq!(failed["status"], "failed");
    assert!(failed["error"].as_str().unwrap().contains("$TG_OUTPUT is not valid JSON"), "{}", failed["error"]);
}
