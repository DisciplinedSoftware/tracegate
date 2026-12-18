//! Protected execution: a command with an effect outside Tracegate is never run again by itself
//! once it may have started; a person reconciles it with evidence.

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

struct Dir(std::path::PathBuf);
impl Dir {
    fn new() -> Dir {
        let d = std::env::temp_dir().join(format!("tracegate-prot-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&d).unwrap();
        Dir(d)
    }
}
impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// The mock side effect: a line per write in a ledger file, keyed by the operation id. With
/// `$DEDUPE` set it writes nothing for an operation it already holds, as a cooperating
/// downstream system would.
fn process(app: &App, ledger: &std::path::Path, extra: &str) -> Value {
    let command = format!(
        r#"if [ -n "$DEDUPE" ] && grep -q "$TG_OPERATION_ID" '{ledger}' 2>/dev/null; then :; else echo "$TG_OPERATION_ID $TG_VAR_AMOUNT" >> '{ledger}'; fi; sleep "${{PAUSE:-0}}"; printf '{{"tracegate_result":1,"operation_id":"%s","outcome":"posted","data":{{}}}}' "$TG_OPERATION_ID" > "$TG_OUTPUT""#,
        ledger = ledger.display()
    );
    let source = format!(
        r#"
name: Payment
nodes:
  - {{ id: start, kind: "bpmn:startEvent" }}
  - id: post
    kind: "bpmn:task"
    name: Post payment
    run:
      command: '{command}'
      retries: 2
      protected: true
      env: {{ DEDUPE: "${{dedupe}}", PAUSE: "${{pause}}" }}
      result:
        version: 1
        outcomes:
          posted: {{ exit_codes: [0] }}
          refused: {{ exit_codes: [2] }}
  - {{ id: after, kind: "bpmn:task", name: After }}
  - {{ id: end, kind: "bpmn:endEvent" }}
{extra}
edges:
  - {{ from: start, to: post }}
  - {{ from: post, to: after }}
  - {{ from: after, to: end }}
"#,
        command = command.replace('\'', "''")
    );
    run(app, "process_create", json!({ "source": source }))
}

#[cfg_attr(windows, allow(dead_code))]
fn ledger_lines(ledger: &std::path::Path) -> Vec<String> {
    std::fs::read_to_string(ledger).unwrap_or_default().lines().map(str::to_string).collect()
}

fn job(app: &App, item_id: &str) -> Value {
    let jobs = run(app, "job_list", json!({ "item_id": item_id }));
    run(app, "job_get", json!({ "job_id": jobs["jobs"][0]["id"] }))
}

fn current(app: &App, id: &str) -> Vec<String> {
    let item = run(app, "item_get", json!({ "item_id": id }));
    item["tracking"]["current"].as_array().unwrap().iter().map(|v| v["node_id"].as_str().unwrap().to_string()).collect()
}

fn expire_leases(app: &App) {
    {
        let conn = app.db.lock().unwrap();
        conn.execute("UPDATE jobs SET lease_until = '2000-01-01T00:00:00.000Z' WHERE status = 'running'", []).unwrap();
    }
    app.tick().unwrap();
}

const STRICT: [&str; 2] = ["result_contract", "protected"];

/// Runs the claimed job's command the way a worker would, without reporting anything back.
#[cfg(unix)]
fn perform(job: &Value) {
    let mut cmd = std::process::Command::new("sh");
    cmd.arg("-c").arg(job["spec"]["command"].as_str().unwrap());
    let out = std::env::temp_dir().join(format!("tg-out-{}", uuid::Uuid::new_v4().simple()));
    cmd.env("TG_OPERATION_ID", job["operation_id"].as_str().unwrap()).env("TG_OUTPUT", &out);
    for (k, v) in job["variables"].as_object().unwrap() {
        cmd.env(format!("TG_VAR_{}", k.to_uppercase()), v.as_str().map(str::to_string).unwrap_or(v.to_string()));
    }
    for (k, v) in job["spec"]["env"].as_object().unwrap() {
        cmd.env(k, v.as_str().unwrap());
    }
    assert!(cmd.status().unwrap().success());
    let _ = std::fs::remove_file(out);
}

/// The critical window: the side effect happened, then the worker was lost before it could say so.
/// Nothing runs the command again — not the lease expiring, not a restart, not a retry asked for,
/// not a worker that comes along — and the late report of the lost worker does not move the item.
#[cfg(unix)]
#[test]
fn a_write_followed_by_the_loss_of_its_worker_is_never_repeated() {
    let dir = Dir::new();
    let ledger = dir.0.join("ledger.txt");
    let data = dir.0.join("data");
    let (item_id, lost) = {
        let app = App::open(&data).unwrap();
        let p = process(&app, &ledger, "");
        let item = run(
            &app,
            "item_create",
            json!({ "process_id": p["id"], "name": "pay", "variables": { "amount": "100", "dedupe": "", "pause": "0" } }),
        );
        // The inputs are frozen when the job is queued: changing the variable changes nothing.
        run(&app, "item_update", json!({ "item_id": item["id"], "variables": { "amount": "999" } }));
        let lost = run(&app, "job_claim", json!({ "worker": "doomed", "capabilities": STRICT }))["job"].clone();
        assert_eq!(lost["variables"]["amount"], "100");
        assert_eq!(lost["fingerprint"].as_str().unwrap().len(), 64);
        perform(&lost); // the write happens ...
        // ... and the worker dies before it reports. Its lease runs out.
        expire_leases(&app);
        let j = job(&app, item["id"].as_str().unwrap());
        assert_eq!((j["status"].as_str(), j["recovery"].as_str()), (Some("failed"), Some("unresolved")));
        assert!(j["recovery_reason"].as_str().unwrap().contains("stopped reporting"));
        assert_eq!(j["attempts"][0]["status"], "lost");
        assert_eq!(j["recovery_actions"], json!(["confirm", "retry", "block"]));
        (item["id"].as_str().unwrap().to_string(), lost)
    };
    assert_eq!(ledger_lines(&ledger).len(), 1);

    // A restart changes nothing.
    let app = App::open(&data).unwrap();
    app.tick().unwrap();
    assert!(run(&app, "job_claim", json!({ "worker": "fresh", "capabilities": STRICT }))["job"].is_null());
    // Retrying or closing by hand is refused: only a reconciliation settles it.
    let j = job(&app, &item_id);
    let why = fails(&app, "job_retry", json!({ "job_id": j["id"] }));
    assert!(why.contains("reconcile it"), "{why}");
    let why = fails(&app, "state_close", json!({ "item_id": item_id, "actor": "impatient" }));
    assert!(why.contains("Reconcile the job"), "{why}");

    // The lost worker comes back and reports late: kept with its attempt, not accepted.
    let late = json!({ "job_id": lost["id"], "token": lost["token"], "exit_code": 0,
                       "result": { "tracegate_result": 1, "operation_id": lost["operation_id"], "outcome": "posted" } });
    let answer = run(&app, "job_complete", late.clone());
    assert_eq!((answer["accepted"].as_bool(), answer["recorded"].as_bool()), (Some(false), Some(true)), "{answer}");
    assert_eq!(current(&app, &item_id), ["post"]);
    let j = job(&app, &item_id);
    assert_eq!(j["attempts"][0]["report"]["result"]["outcome"], "posted");
    assert!(j["attempts"][0]["diagnostic"].as_str().unwrap().contains("Reported after"));
    assert_eq!(ledger_lines(&ledger).len(), 1, "no second write");

    // Confirming needs the evidence of what happened, and who says so.
    let evidence =
        run(&app, "document_add", json!({ "item_id": item_id, "name": "ledger.txt", "text": ledger_lines(&ledger).join("\n") }));
    let result = json!({ "tracegate_result": 1, "operation_id": j["operation_id"], "outcome": "posted", "data": { "line": 1 } });
    let why = fails(
        &app,
        "job_reconcile",
        json!({ "job_id": j["id"], "operation_id": j["operation_id"], "action": "confirm",
                                                    "actor": "", "reason": "x", "evidence": [{ "role": "ledger", "document_id": evidence["id"] }], "result": result }),
    );
    assert!(why.contains("actor and reason are required"), "{why}");
    let why = fails(
        &app,
        "job_reconcile",
        json!({ "job_id": j["id"], "operation_id": "op_wrong", "action": "confirm",
                                                    "actor": "ana", "reason": "x", "evidence": [], "result": result }),
    );
    assert!(why.contains("performs operation"), "{why}");
    let why = fails(
        &app,
        "job_reconcile",
        json!({ "job_id": j["id"], "operation_id": j["operation_id"], "action": "confirm",
                                                    "actor": "ana", "reason": "x", "evidence": [], "result": result }),
    );
    assert!(why.contains("needs evidence"), "{why}");
    let settled = run(
        &app,
        "job_reconcile",
        json!({ "job_id": j["id"], "operation_id": j["operation_id"], "action": "confirm",
        "actor": "ana", "reason": "The ledger holds the posting of this operation.",
        "evidence": [{ "role": "ledger", "document_id": evidence["id"] }], "result": result }),
    );
    assert_eq!((settled["status"].as_str(), settled["recovery"].as_str()), (Some("succeeded"), Some("confirmed")));
    assert_eq!(settled["recoveries"][0]["actor"], "ana");
    assert_eq!(current(&app, &item_id), ["after"]);
    let vars = run(&app, "item_get", json!({ "item_id": item_id }))["variables"].clone();
    assert_eq!(vars["post"]["outcome"], "posted");
    assert_eq!(vars["post"]["confirmed_by"], "ana");
    // A second decision on the same job is refused: it is settled.
    let why = fails(
        &app,
        "job_reconcile",
        json!({ "job_id": j["id"], "operation_id": j["operation_id"], "action": "retry",
        "actor": "bo", "reason": "x", "evidence": [{ "role": "ledger", "document_id": evidence["id"] }], "prior_finished": true }),
    );
    assert!(why.contains("cannot be reconciled"), "{why}");
    // And the late report, sent once more, still changes nothing.
    let again = run(&app, "job_complete", late);
    assert_eq!(again["accepted"], false);
    assert_eq!(ledger_lines(&ledger).len(), 1);
}

/// A person authorizes one more run after fencing the first: it runs with the inputs and the
/// operation id of the first, so the downstream system can tell it is the same operation.
#[cfg(unix)]
#[test]
fn an_authorized_retry_runs_the_frozen_inputs_once_under_the_same_operation() {
    let dir = Dir::new();
    let ledger = dir.0.join("ledger.txt");
    let app = App::temporary().unwrap();
    let p = process(&app, &ledger, "");
    let item = run(
        &app,
        "item_create",
        json!({ "process_id": p["id"], "name": "pay", "variables": { "amount": "100", "dedupe": "yes", "pause": "0" } }),
    );
    let id = item["id"].as_str().unwrap();
    let first = run(&app, "job_claim", json!({ "worker": "w1", "capabilities": STRICT }))["job"].clone();
    perform(&first);
    // The worker says it timed out: the command may have run.
    run(&app, "job_fail", json!({ "job_id": first["id"], "token": first["token"], "error": "timed out" }));
    let j = job(&app, id);
    assert_eq!(j["recovery"], "unresolved");
    run(&app, "item_update", json!({ "item_id": id, "variables": { "amount": "555" } }));
    let fence = run(&app, "document_add", json!({ "item_id": id, "name": "fence.txt", "text": "worker w1 decommissioned" }));
    let ask = |prior: Option<bool>| {
        json!({ "job_id": j["id"], "operation_id": j["operation_id"], "action": "retry", "actor": "ana",
                "reason": "w1 is gone; the system deduplicates by operation id",
                "evidence": [{ "role": "fence", "document_id": fence["id"] }], "prior_finished": prior })
    };
    let why = fails(&app, "job_reconcile", ask(None));
    assert!(why.contains("prior_finished"), "{why}");
    run(&app, "job_reconcile", ask(Some(true)));
    // Two workers ask at once: one gets it.
    let a = run(&app, "job_claim", json!({ "worker": "w2", "capabilities": STRICT }))["job"].clone();
    let b = run(&app, "job_claim", json!({ "worker": "w3", "capabilities": STRICT }))["job"].clone();
    assert!(a.is_object() && b.is_null());
    assert_eq!(a["operation_id"], first["operation_id"]);
    assert_eq!(a["variables"]["amount"], "100", "the frozen inputs, not the changed variable");
    assert_eq!(a["spec"], first["spec"]);
    perform(&a);
    let report = json!({ "job_id": a["id"], "token": a["token"], "exit_code": 0,
                         "result": { "tracegate_result": 1, "operation_id": a["operation_id"], "outcome": "posted" } });
    run(&app, "job_complete", report);
    assert_eq!(current(&app, id), ["after"]);
    assert_eq!(ledger_lines(&ledger), [format!("{} 100", first["operation_id"].as_str().unwrap())], "deduplicated downstream");
    // Only one more run was authorized: a failure of it would be in doubt again, not retried.
    let j = job(&app, id);
    assert_eq!(j["recovery"], "retry_authorized");
    assert_eq!(j["recoveries"].as_array().unwrap().len(), 1);
}

#[test]
fn a_failure_known_to_be_before_launch_is_retried_as_usual() {
    let dir = Dir::new();
    let app = App::temporary().unwrap();
    let p = process(&app, &dir.0.join("l"), "");
    let item = run(
        &app,
        "item_create",
        json!({ "process_id": p["id"], "name": "pay", "variables": { "amount": "1", "dedupe": "", "pause": "0" } }),
    );
    let first = run(&app, "job_claim", json!({ "worker": "w", "capabilities": STRICT }))["job"].clone();
    let answer = run(
        &app,
        "job_fail",
        json!({ "job_id": first["id"], "token": first["token"], "error": "no such dir", "launched": false }),
    );
    assert_eq!(answer["job"]["status"], "queued");
    assert_eq!(answer["job"]["recovery"], "");
    let second = run(&app, "job_claim", json!({ "worker": "w", "capabilities": STRICT }))["job"].clone();
    assert_eq!(second["attempt"], 2);
    // A command that exits with a code its contract does not know: it ran, what it did is unknown.
    let answer = run(
        &app,
        "job_complete",
        json!({ "job_id": second["id"], "token": second["token"], "exit_code": 7,
        "result": { "tracegate_result": 1, "operation_id": second["operation_id"], "outcome": "posted" } }),
    );
    assert_eq!((answer["job"]["status"].as_str(), answer["job"]["recovery"].as_str()), (Some("failed"), Some("unresolved")));
    let j = job(&app, item["id"].as_str().unwrap());
    assert_eq!(
        j["attempts"].as_array().unwrap().iter().map(|a| a["status"].as_str().unwrap()).collect::<Vec<_>>(),
        ["failed", "uncertain"]
    );
    // A declared refusal is a result like any other: no doubt there.
    let item2 = run(
        &app,
        "item_create",
        json!({ "process_id": p["id"], "name": "pay2", "variables": { "amount": "1", "dedupe": "", "pause": "0" } }),
    );
    let j2 = run(&app, "job_claim", json!({ "worker": "w", "capabilities": STRICT }))["job"].clone();
    run(
        &app,
        "job_complete",
        json!({ "job_id": j2["id"], "token": j2["token"], "exit_code": 2,
        "result": { "tracegate_result": 1, "operation_id": j2["operation_id"], "outcome": "refused" } }),
    );
    assert_eq!(current(&app, item2["id"].as_str().unwrap()), ["after"]);
}

#[test]
fn cancelling_or_interrupting_running_protected_work_keeps_an_unresolved_record() {
    let dir = Dir::new();
    let app = App::temporary().unwrap();
    let boundary = r#"  - { id: deadline, kind: "bpmn:boundaryEvent", attached_to: post, name: Deadline, data: { event_type: timer, duration: 1h } }
  - { id: late, kind: "bpmn:task", name: Late }"#;
    let p = process(&app, &dir.0.join("l"), boundary);
    let mut graph = p["graph"].clone();
    graph["edges"].as_array_mut().unwrap().push(json!({ "source": "deadline", "target": "late" }));
    run(&app, "process_update", json!({ "process_id": p["id"], "graph": graph }));
    let vars = json!({ "amount": "1", "dedupe": "", "pause": "0" });
    // Cancelled while running.
    let a = run(&app, "item_create", json!({ "process_id": p["id"], "name": "a", "variables": vars }));
    let ja = run(&app, "job_claim", json!({ "worker": "w", "capabilities": STRICT }))["job"].clone();
    run(&app, "job_cancel", json!({ "job_id": ja["id"], "actor": "ops" }));
    let j = job(&app, a["id"].as_str().unwrap());
    assert_eq!((j["status"].as_str(), j["recovery"].as_str()), (Some("cancelled"), Some("unresolved")));
    assert_eq!(j["attempts"][0]["status"], "withdrawn");
    // The worker's heartbeat says stop; a report after that is kept, not accepted.
    let beat = run(&app, "job_heartbeat", json!({ "job_id": ja["id"], "token": ja["token"] }));
    assert_eq!(beat["continue"], false);
    // A queued one is cancelled plainly: it never started.
    let b = run(&app, "item_create", json!({ "process_id": p["id"], "name": "b", "variables": vars }));
    let jb = job(&app, b["id"].as_str().unwrap());
    run(&app, "job_cancel", json!({ "job_id": jb["id"] }));
    assert_eq!(job(&app, b["id"].as_str().unwrap())["recovery"], "");

    // The boundary timer interrupts a running command: the item takes the timer's path, and the
    // record of the command stays unresolved; confirming it later records it without moving anything.
    let c = run(&app, "item_create", json!({ "process_id": p["id"], "name": "c", "variables": vars }));
    let cid = c["id"].as_str().unwrap();
    let jc = run(&app, "job_claim", json!({ "worker": "w", "capabilities": STRICT }))["job"].clone();
    {
        let conn = app.db.lock().unwrap();
        conn.execute("UPDATE jobs SET due_at = '2000-01-01T00:00:00.000Z' WHERE kind = 'timer' AND item_id = ?1", [cid]).unwrap();
    }
    app.tick().unwrap();
    assert_eq!(current(&app, cid), ["late"]);
    let j = job(&app, cid);
    let j = if j["kind"] == "command" { j } else { run(&app, "job_get", json!({ "job_id": jc["id"] })) };
    assert_eq!((j["status"].as_str(), j["recovery"].as_str()), (Some("cancelled"), Some("unresolved")));
    let proof = run(&app, "document_add", json!({ "item_id": cid, "name": "p.txt", "text": "posted" }));
    // A retry is refused: the state it would run for was interrupted.
    let why = fails(
        &app,
        "job_reconcile",
        json!({ "job_id": j["id"], "operation_id": j["operation_id"], "action": "retry",
        "actor": "ana", "reason": "try again", "evidence": [{ "role": "ledger", "document_id": proof["id"] }], "prior_finished": true }),
    );
    assert!(why.contains("no longer waiting"), "{why}");
    let settled = run(
        &app,
        "job_reconcile",
        json!({ "job_id": j["id"], "operation_id": j["operation_id"], "action": "confirm",
        "actor": "ana", "reason": "it did post", "evidence": [{ "role": "ledger", "document_id": proof["id"] }],
        "result": { "tracegate_result": 1, "operation_id": j["operation_id"], "outcome": "posted" } }),
    );
    assert_eq!(settled["recovery"], "confirmed");
    assert_eq!(current(&app, cid), ["late"], "the interrupted state stays interrupted");
}

/// Ordinary jobs keep their behaviour: a lost worker's job goes to the next one without using up a retry.
#[test]
fn ordinary_jobs_are_still_handed_out_again_when_their_worker_is_lost() {
    let app = App::temporary().unwrap();
    let p = run(
        &app,
        "process_create",
        json!({ "source": "name: P\nnodes:\n  - { id: a, kind: \"bpmn:task\", run: { command: x } }\n" }),
    );
    run(&app, "item_create", json!({ "process_id": p["id"], "name": "i" }));
    let first = run(&app, "job_claim", json!({ "worker": "one" }))["job"].clone();
    expire_leases(&app);
    let second = run(&app, "job_claim", json!({ "worker": "two" }))["job"].clone();
    assert_eq!(second["id"], first["id"]);
    assert_eq!(second["operation_id"], first["operation_id"]);
    let j = run(&app, "job_get", json!({ "job_id": first["id"] }));
    assert_eq!(j["attempts"][0]["status"], "lost");
    assert_eq!(j["recovery"], "");
}

/// A real worker that shuts down in the middle of a protected command says so at once.
#[cfg(unix)]
#[test]
fn a_worker_shutting_down_leaves_protected_work_unresolved() {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use tracegate::worker::{self, Client, WorkerOptions};

    let dir = Dir::new();
    let ledger = dir.0.join("ledger.txt");
    let app = Arc::new(App::temporary().unwrap());
    let p = process(&app, &ledger, "");
    let item = run(
        &app,
        "item_create",
        json!({ "process_id": p["id"], "name": "pay", "variables": { "amount": "5", "dedupe": "", "pause": "30" } }),
    );
    let id = item["id"].as_str().unwrap();
    let stop = Arc::new(AtomicBool::new(false));
    let options = WorkerOptions {
        name: "short-lived".into(),
        pools: vec!["default".into()],
        workdir: dir.0.join("work"),
        poll: std::time::Duration::from_millis(20),
        lease_seconds: 30.0,
    };
    let threads = worker::spawn(Arc::new(Client::Local(app.clone())), options, 1, stop.clone());
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
    while ledger_lines(&ledger).is_empty() {
        assert!(std::time::Instant::now() < deadline, "the command did not start");
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    stop.store(true, Ordering::Relaxed);
    for t in threads {
        t.join().unwrap();
    }
    let j = job(&app, id);
    assert_eq!((j["status"].as_str(), j["recovery"].as_str()), (Some("failed"), Some("unresolved")), "{j}");
    assert!(j["recovery_reason"].as_str().unwrap().contains("shutting down"));
    assert_eq!(ledger_lines(&ledger).len(), 1);
}
