//! Evidence is immutable and outlives cleanup: what an accepted result, a failed attempt or a
//! reconciliation cited is kept for good, with the item and the document it names; stored content
//! goes only when nothing refers to it, and only by collection, which can be dry-run first.

use std::time::{Duration, SystemTime};

use serde_json::{Value, json};
use tracegate::blobstore::GRACE;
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
      retries: 1
      result:
        version: 1
        outcomes:
          proven: { exit_codes: [0], evidence: [report] }
  - { id: end, kind: "bpmn:endEvent" }
edges:
  - { from: start, to: check }
  - { from: check, to: end }
"#;

const STRICT: [&str; 2] = ["result_contract", "protected"];

fn setup(app: &App) -> (String, String) {
    let p = run(app, "process_create", json!({ "source": CHECKED }));
    let item = run(app, "item_create", json!({ "process_id": p["id"], "name": "x" }));
    (p["id"].as_str().unwrap().to_string(), item["id"].as_str().unwrap().to_string())
}

fn claim(app: &App) -> Value {
    run(app, "job_claim", json!({ "worker": "w", "capabilities": STRICT }))["job"].clone()
}

fn upload(app: &App, job: &Value, name: &str, text: &str) -> Value {
    run(app, "document_add", json!({ "job_id": job["id"], "token": job["token"], "name": name, "text": text }))
}

fn prove(app: &App, job: &Value, doc: &Value) {
    let result = json!({ "tracegate_result": 1, "operation_id": job["operation_id"], "attempt_id": job["attempt_id"],
                         "outcome": "proven", "data": {}, "evidence": [{ "role": "report", "document_id": doc["id"] }] });
    let answer =
        run(app, "job_complete", json!({ "job_id": job["id"], "token": job["token"], "exit_code": 0, "result": result }));
    assert_eq!(answer["job"]["status"], "succeeded", "{answer}");
}

/// Makes every stored blob look older than the grace period collection leaves new content.
fn age_blobs(app: &App) {
    let old = SystemTime::now() - GRACE - Duration::from_secs(60);
    for (sha, _, _) in app.blobs.list().unwrap() {
        let f = std::fs::File::options().write(true).open(app.blobs.path(&sha)).unwrap();
        f.set_modified(old).unwrap();
    }
}

#[test]
fn neither_direct_deletion_nor_parent_cleanup_removes_referenced_evidence() {
    let app = App::temporary().unwrap();
    let (process_id, item_id) = setup(&app);
    let job = claim(&app);
    let doc = upload(&app, &job, "report.md", "the report");
    prove(&app, &job, &doc);
    let sha = doc["sha256"].as_str().unwrap().to_string();

    let kept = run(&app, "evidence_list", json!({ "item_id": item_id }))["evidence"].clone();
    assert_eq!(kept.as_array().unwrap().len(), 1, "{kept}");
    let e = &kept[0];
    assert_eq!((e["kind"].as_str(), e["role"].as_str(), e["verified"].as_str()), (Some("result"), Some("report"), Some("bytes")));
    assert_eq!(e["document_id"], doc["id"]);
    assert_eq!(e["sha256"], json!(sha));
    assert_eq!(e["job_id"], job["id"]);
    assert_eq!(e["attempt_id"], job["attempt_id"]);
    assert_eq!(e["operation_id"], job["operation_id"]);
    assert_eq!(e["outcome"], "proven");
    assert!(e["visit_id"].is_string() && e["node_id"] == "check" && e["project_id"].is_string(), "{e}");

    // Direct deletion of the document: refused.
    let why = fails(&app, "document_delete", json!({ "document_id": doc["id"] }));
    assert!(why.contains("cited as evidence"), "{why}");

    // Not even by changing the record underneath.
    let conn = app.db.lock().unwrap();
    let err = conn.execute("DELETE FROM evidence", []).unwrap_err().to_string();
    assert!(err.contains("never deleted"), "{err}");
    let err = conn.execute("UPDATE evidence SET sha256 = 'x'", []).unwrap_err().to_string();
    assert!(err.contains("never changed"), "{err}");
    // A cascade from the item is stopped too.
    assert!(conn.execute("DELETE FROM items WHERE id = ?1", [&item_id]).is_err());
    drop(conn);

    // Collection, dry-run or not, leaves it.
    age_blobs(&app);
    let dry = run(&app, "storage_collect", json!({}));
    assert_eq!(dry["dry_run"], true);
    assert_eq!(dry["blobs"], json!([]), "{dry}");
    let done = run(&app, "storage_collect", json!({ "dry_run": false }));
    assert_eq!(done["blobs"], json!([]), "{done}");
    assert!(app.blobs.exists(&sha));
    assert_eq!(app.blobs.verify(&sha).unwrap(), 10);

    // Deleting the item archives it instead: kept, out of lists, its evidence and content there.
    let answer = run(&app, "item_delete", json!({ "item_id": item_id }));
    assert_eq!(answer["archived"], json!(item_id), "{answer}");
    assert!(run(&app, "item_get", json!({ "item_id": item_id }))["archived_at"].is_string());
    assert_eq!(run(&app, "item_list", json!({ "process_id": process_id }))["items"], json!([]));
    let listed = run(&app, "item_list", json!({ "process_id": process_id, "include_archived": true }));
    assert_eq!(listed["items"].as_array().unwrap().len(), 1);

    // So does deleting its process, even forced, in any project (the default one included).
    let answer = run(&app, "process_delete", json!({ "process_id": process_id, "force": true }));
    assert_eq!(answer["archived"], json!(process_id), "{answer}");
    assert!(run(&app, "process_get", json!({ "process_id": process_id }))["archived_at"].is_string());
    let names: Vec<Value> =
        run(&app, "process_list", json!({}))["processes"].as_array().unwrap().iter().map(|p| p["id"].clone()).collect();
    assert!(!names.contains(&json!(process_id)));
    assert!(app.blobs.exists(&sha));
    assert_eq!(run(&app, "evidence_list", json!({ "process_id": process_id }))["evidence"].as_array().unwrap().len(), 1);
    assert_eq!(run(&app, "document_read", json!({ "document_id": doc["id"] }))["content"], "the report");
}

#[test]
fn what_a_failed_attempt_uploaded_is_kept_as_its_evidence() {
    let app = App::temporary().unwrap();
    let (_, item_id) = setup(&app);
    let job = claim(&app);
    let log = upload(&app, &job, "crash.log", "segfault");
    run(&app, "job_fail", json!({ "job_id": job["id"], "token": job["token"], "error": "it crashed" }));
    let kept = run(&app, "evidence_list", json!({ "item_id": item_id }))["evidence"].clone();
    assert_eq!(kept[0]["kind"], "failed_attempt", "{kept}");
    assert_eq!(kept[0]["document_id"], log["id"]);
    assert_eq!(kept[0]["attempt_id"], job["attempt_id"]);
    assert!(fails(&app, "document_delete", json!({ "document_id": log["id"] })).contains("cited as evidence"));
    // The run's proof lists it, and holds whole.
    let proof = run(&app, "item_proof", json!({ "item_id": item_id }));
    assert_eq!(proof["evidence"].as_array().unwrap().len(), 1, "{}", proof["evidence"]);
    let checked = tracegate::journal::verify_bundle(&proof, &[]);
    assert!(checked.problems.is_empty(), "{:?}", checked.problems);
}

#[test]
fn unreferenced_content_goes_only_by_collection_after_its_grace_and_a_dry_run_first() {
    let app = App::temporary().unwrap();
    let (process_id, item_id) = setup(&app);
    // A plain note-like document: not evidence. Two documents of the same content share it.
    let a = run(&app, "document_add", json!({ "item_id": item_id, "name": "a.txt", "text": "same" }));
    let b = run(&app, "document_add", json!({ "item_id": item_id, "name": "b.txt", "text": "same" }));
    assert_eq!(a["sha256"], b["sha256"]);
    let sha = a["sha256"].as_str().unwrap().to_string();
    assert_eq!(app.blobs.list().unwrap().len(), 1);

    // Deleting one leaves the content for the other; deleting both leaves it to collection.
    run(&app, "document_delete", json!({ "document_id": a["id"] }));
    assert!(app.blobs.exists(&sha));
    run(&app, "document_delete", json!({ "document_id": b["id"] }));
    assert!(app.blobs.exists(&sha), "deletion does not remove content; collection does");

    // Young content is left alone: a document may be about to refer to it.
    let report = run(&app, "storage_collect", json!({ "dry_run": false }));
    assert_eq!(report["blobs"], json!([]), "{report}");
    assert!(app.blobs.exists(&sha));

    age_blobs(&app);
    let usage = run(&app, "storage_usage", json!({}));
    assert_eq!(usage["unreferenced"]["blobs"], 1, "{usage}");
    let dry = run(&app, "storage_collect", json!({}));
    assert_eq!(dry["blobs"][0]["sha256"], json!(sha), "{dry}");
    assert!(app.blobs.exists(&sha), "a dry run removes nothing");
    let done = run(&app, "storage_collect", json!({ "dry_run": false }));
    assert_eq!(done["blobs"][0]["sha256"], json!(sha));
    assert!(!app.blobs.exists(&sha));

    // A process without evidence can still be deleted, and its content goes the same way.
    run(&app, "document_add", json!({ "item_id": item_id, "name": "c.txt", "text": "other" }));
    run(&app, "process_delete", json!({ "process_id": process_id, "force": true }));
    assert_eq!(app.blobs.list().unwrap().len(), 1, "kept until collected");
}

#[test]
fn content_stored_again_while_unreferenced_gets_a_new_grace_period() {
    let app = App::temporary().unwrap();
    let (_, item_id) = setup(&app);
    let a = run(&app, "document_add", json!({ "item_id": item_id, "name": "a.txt", "text": "again" }));
    run(&app, "document_delete", json!({ "document_id": a["id"] }));
    age_blobs(&app);
    // The same bytes arrive again (an upload finished, its document not recorded yet).
    let blob = tracegate::blobstore::put_bytes(app.blobs.as_ref(), b"again").unwrap();
    assert!(!blob.new);
    let report = run(&app, "storage_collect", json!({ "dry_run": false }));
    assert_eq!(report["blobs"], json!([]), "{report}");
    run(&app, "document_add", json!({ "item_id": item_id, "name": "b.txt", "blob_sha256": blob.sha256 }));
}

#[test]
fn the_reconciliation_of_a_protected_command_keeps_its_evidence() {
    let app = App::temporary().unwrap();
    let source = CHECKED.replace("retries: 1", "retries: 0\n      protected: true");
    let p = run(&app, "process_create", json!({ "source": source }));
    let item = run(&app, "item_create", json!({ "process_id": p["id"], "name": "x" }));
    let item_id = item["id"].as_str().unwrap();
    let job = claim(&app);
    // The worker is lost while the protected command runs: the job is in doubt.
    run(&app, "job_fail", json!({ "job_id": job["id"], "token": job["token"], "error": "lost" }));
    let found = run(&app, "document_add", json!({ "item_id": item_id, "name": "found.txt", "text": "it ran" }));
    run(
        &app,
        "job_reconcile",
        json!({ "job_id": job["id"], "action": "block", "actor": "ana", "reason": "checking",
                "operation_id": job["operation_id"],
                "evidence": [{ "role": "observation", "document_id": found["id"] }] }),
    );
    let kept = run(&app, "evidence_list", json!({ "item_id": item_id }))["evidence"].clone();
    let reconciled: Vec<&Value> = kept.as_array().unwrap().iter().filter(|e| e["kind"] == "reconciliation").collect();
    assert_eq!(reconciled.len(), 1, "{kept}");
    assert_eq!(reconciled[0]["actor"], "ana");
    assert!(fails(&app, "document_delete", json!({ "document_id": found["id"] })).contains("cited as evidence"));
}

#[test]
fn content_kept_the_earlier_way_moves_to_content_addressed_storage() {
    let dir = std::env::temp_dir().join(format!("tg-flat-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let (doc_id, sha) = {
        let app = App::open(&dir).unwrap();
        let (_, item_id) = setup(&app);
        let doc = run(&app, "document_add", json!({ "item_id": item_id, "name": "a.txt", "text": "flat" }));
        let sha = doc["sha256"].as_str().unwrap().to_string();
        // As an earlier build kept it: by document id.
        std::fs::rename(app.blobs.path(&sha), dir.join("blobs").join(doc["id"].as_str().unwrap())).unwrap();
        (doc["id"].as_str().unwrap().to_string(), sha)
    };
    let app = App::open(&dir).unwrap();
    assert!(app.blobs.exists(&sha));
    assert!(!dir.join("blobs").join(&doc_id).exists());
    let read = run(&app, "document_read", json!({ "document_id": doc_id }));
    assert_eq!(read["content"], "flat");
    drop(app);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_backup_holds_the_database_and_the_content_it_refers_to_and_opens_as_the_workspace() {
    let dir = std::env::temp_dir().join(format!("tg-backup-src-{}", std::process::id()));
    let target = std::env::temp_dir().join(format!("tg-backup-copy-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let _ = std::fs::remove_dir_all(&target);
    let (item_id, doc_id) = {
        let app = App::open(&dir).unwrap();
        let (_, item_id) = setup(&app);
        let job = claim(&app);
        let doc = upload(&app, &job, "report.md", "backed up");
        prove(&app, &job, &doc);
        // Unreferenced content is not part of the copy.
        tracegate::blobstore::put_bytes(app.blobs.as_ref(), b"loose").unwrap();

        let why = fails(&app, "workspace_backup", json!({ "target": "relative/path" }));
        assert!(why.contains("absolute"), "{why}");
        let report = run(&app, "workspace_backup", json!({ "target": target.to_str().unwrap() }));
        assert_eq!(report["complete"], true, "{report}");
        assert_eq!(report["blobs"], 1, "{report}");
        let why = fails(&app, "workspace_backup", json!({ "target": target.to_str().unwrap() }));
        assert!(why.contains("new or empty"), "{why}");
        (item_id, doc["id"].as_str().unwrap().to_string())
    };
    // Restored: the copy opens as the same workspace, with its evidence and content intact.
    let restored = App::open(&target).unwrap();
    assert_eq!(std::fs::read(dir.join("workspace.json")).unwrap(), std::fs::read(target.join("workspace.json")).unwrap());
    let kept = run(&restored, "evidence_list", json!({ "item_id": item_id }))["evidence"].clone();
    assert_eq!(kept.as_array().unwrap().len(), 1, "{kept}");
    assert_eq!(run(&restored, "document_read", json!({ "document_id": doc_id }))["content"], "backed up");
    assert_eq!(run(&restored, "storage_verify", json!({}))["intact"], true);
    assert_eq!(restored.blobs.list().unwrap().len(), 1);
    drop(restored);
    let _ = std::fs::remove_dir_all(&dir);
    let _ = std::fs::remove_dir_all(&target);
}

#[test]
fn deleting_a_parent_whose_called_child_holds_evidence_keeps_the_child() {
    let app = App::temporary().unwrap();
    let (child_process, _) = setup(&app);
    let caller = run(
        &app,
        "process_create",
        json!({ "source": "name: Caller\nnodes:\n  - { id: call, kind: \"bpmn:callActivity\", name: Call, data: { called_process: Checked } }\n" }),
    );
    let parent = run(&app, "item_create", json!({ "process_id": caller["id"], "name": "parent" }));
    // Two jobs wait: the setup's item and the called child; prove the child's.
    let mut job = claim(&app);
    let children = run(&app, "item_list", json!({ "process_id": child_process }))["items"].clone();
    let child = children.as_array().unwrap().iter().find(|i| i["name"] != "x").cloned().expect("a called child");
    while job["item"]["id"] != child["id"] {
        prove(&app, &job, &upload(&app, &job, "r.md", "first"));
        job = claim(&app);
    }
    let doc = upload(&app, &job, "child.md", "child report");
    prove(&app, &job, &doc);

    // The parent has no evidence of its own: it is deleted; its child stays, with its evidence.
    let answer = run(&app, "item_delete", json!({ "item_id": parent["id"] }));
    assert_eq!(answer["deleted"], parent["id"], "{answer}");
    assert!(run(&app, "item_get", json!({ "item_id": child["id"] }))["id"].is_string());
    let kept = run(&app, "evidence_list", json!({ "item_id": child["id"] }))["evidence"].clone();
    assert_eq!(kept[0]["document_id"], doc["id"]);
    // The calling process goes; the called one, holding evidence, is archived.
    assert!(run(&app, "process_delete", json!({ "process_id": caller["id"], "force": true }))["deleted"].is_string());
    assert!(run(&app, "process_delete", json!({ "process_id": child_process, "force": true }))["archived"].is_string());
}
