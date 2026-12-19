//! The journal is the proof of what was done: every change of state is in it, nothing in it can be
//! changed or removed through the store, and a copy of the store or a run's proof bundle that was
//! edited, cut, reordered or added to no longer verifies, and verify says where.

use std::path::{Path, PathBuf};

use rusqlite::Connection;
use serde_json::{Value, json};
use tracegate::db::App;
use tracegate::journal::{self, Head};

fn run(app: &App, op: &str, input: Value) -> Value {
    app.run(op, input.clone(), "cli").unwrap_or_else(|e| panic!("{op} {input} failed: {e}"))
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
    data: { mandatory: { accept: [proven] } }
  - { id: review, kind: "bpmn:task", name: Review }
  - { id: end, kind: "bpmn:endEvent" }
edges:
  - { from: start, to: check }
  - { from: check, to: review }
  - { from: review, to: end }
"#;

const STRICT: [&str; 2] = ["result_contract", "protected"];

/// A run that went through a command with a proven result (evidence, a receipt, an attempt), a
/// first failed attempt, and a person's step: every kind of change the proof is about.
fn scenario(app: &App) -> (String, String) {
    let project = run(app, "project_create", json!({ "name": "Proof" }));
    let p = run(app, "process_create", json!({ "source": CHECKED, "project_id": project["id"] }));
    let item = run(app, "item_create", json!({ "process_id": p["id"], "name": "x" }));
    let item_id = item["id"].as_str().unwrap().to_string();
    // A failed attempt first, then a proven one.
    let job = run(app, "job_claim", json!({ "worker": "w", "capabilities": STRICT }))["job"].clone();
    run(app, "job_complete", json!({ "job_id": job["id"], "token": job["token"], "exit_code": 2 }));
    let job = run(app, "job_claim", json!({ "worker": "w", "capabilities": STRICT }))["job"].clone();
    assert!(job.is_object(), "the command was queued again after it failed");
    let doc =
        run(app, "document_add", json!({ "job_id": job["id"], "token": job["token"], "name": "report.md", "text": "all good" }));
    let result = json!({ "tracegate_result": 1, "operation_id": job["operation_id"], "attempt_id": job["attempt_id"], "definition_digest": job["definition_digest"],
                         "outcome": "proven", "data": {}, "evidence": [{ "role": "report", "document_id": doc["id"] }] });
    let done = run(app, "job_complete", json!({ "job_id": job["id"], "token": job["token"], "exit_code": 0, "result": result }));
    assert_eq!(done["job"]["status"], "succeeded", "{done}");
    run(app, "item_advance", json!({ "item_id": item_id, "actor": "ana" }));
    (project["id"].as_str().unwrap().to_string(), item_id)
}

/// A copy of the store, as one moment, with the journal's own guards removed: what someone with the
/// file could do to it.
fn copy(app: &App, dir: &Path) -> PathBuf {
    let path = dir.join(format!("copy-{}.db", uuid::Uuid::new_v4().simple()));
    app.db.lock().unwrap().execute("VACUUM INTO ?1", [path.to_string_lossy().as_ref()]).unwrap();
    let conn = Connection::open(&path).unwrap();
    let triggers: Vec<String> = conn
        .prepare("SELECT name FROM sqlite_master WHERE type = 'trigger'")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    for t in triggers {
        conn.execute_batch(&format!("DROP TRIGGER \"{t}\"")).unwrap();
    }
    path
}

fn verify_db(path: &Path, heads: &[Head]) -> Vec<String> {
    journal::verify_db(path, heads).unwrap().problems
}

fn tempdir() -> PathBuf {
    let d = std::env::temp_dir().join(format!("tracegate-journal-{}", uuid::Uuid::new_v4().simple()));
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn one(problems: &[String], needle: &str) {
    assert!(problems.iter().any(|p| p.contains(needle)), "verify should have said \"{needle}\", it said: {problems:#?}");
}

#[test]
fn every_change_of_state_has_its_entry_and_the_audit_log_is_the_journals_operations() {
    let app = App::temporary().unwrap();
    let (project, item) = scenario(&app);
    let conn = app.db.lock().unwrap();
    for (table, key) in [
        ("visits", "id"),
        ("job_attempts", "attempt_id"),
        ("receipts", "id"),
        ("evidence", "id"),
        ("jobs", "id"),
        ("items", "id"),
        ("snapshots", "id"),
    ] {
        let missing: Vec<String> = conn
            .prepare(&format!("SELECT {key} FROM {table} WHERE '{table}:' || {key} NOT IN (SELECT subject FROM journal)"))
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        assert!(missing.is_empty(), "{table} rows with no journal entry: {missing:?}");
        let n: i64 = conn.query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |r| r.get(0)).unwrap();
        assert!(n > 0, "the scenario writes {table}");
        // Each is the run's, in its project's chain: a proof of the run carries it.
        let elsewhere: Vec<(String, Option<String>, String)> = conn
            .prepare(&format!(
                "SELECT subject, item_id, project_id FROM journal WHERE subject LIKE '{table}:%' AND (item_id IS NOT ?1 OR project_id != ?2)"
            ))
            .unwrap()
            .query_map([&item, &project], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        assert!(elsewhere.is_empty(), "{table} entries not bound to the run: {elsewhere:?}");
    }
    // The keys workers report with are never in it.
    let tokens: Vec<String> = conn
        .prepare("SELECT token FROM jobs WHERE token IS NOT NULL AND token != '' UNION SELECT token FROM job_attempts WHERE token IS NOT NULL AND token != ''")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert!(!tokens.is_empty(), "the scenario's jobs had tokens");
    for t in &tokens {
        let found: i64 = conn.query_row("SELECT COUNT(*) FROM journal WHERE instr(body, ?1) > 0", [t], |r| r.get(0)).unwrap();
        assert_eq!(found, 0, "a worker's token is in the journal");
    }
    // Each attempt's state: claimed, then its end.
    let attempt_entries: i64 =
        conn.query_row("SELECT COUNT(*) FROM journal WHERE subject LIKE 'job_attempts:%'", [], |r| r.get(0)).unwrap();
    assert!(attempt_entries >= 4, "two attempts, each started and ended: {attempt_entries}");
    // The entries about the run carry its project; the chain of the project holds them.
    let foreign: i64 = conn
        .query_row("SELECT COUNT(*) FROM journal WHERE item_id = ?1 AND project_id != ?2", [&item, &project], |r| r.get(0))
        .unwrap();
    assert_eq!(foreign, 0);
    // The audit log is the journal's operations, in the order they were done.
    let ops: Vec<String> = conn
        .prepare("SELECT op FROM audit_log WHERE item_id = ?1 ORDER BY id")
        .unwrap()
        .query_map([&item], |r| r.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert_eq!(ops.first().map(String::as_str), Some("item_create"), "{ops:?}");
    assert!(ops.contains(&"item_advance".to_string()), "{ops:?}");
    // Nothing waits to be written once an operation is done.
    let pending: i64 = conn.query_row("SELECT COUNT(*) FROM journal_pending", [], |r| r.get(0)).unwrap();
    assert_eq!(pending, 0);
    drop(conn);
    // The store as it is verifies.
    let dir = tempdir();
    let path = dir.join("as-is.db");
    app.db.lock().unwrap().execute("VACUUM INTO ?1", [path.to_string_lossy().as_ref()]).unwrap();
    let report = journal::verify_db(&path, &[]).unwrap();
    assert!(report.ok(), "{:#?}", report.problems);
    assert!(report.rows > 10, "rows were checked against the journal: {}", report.rows);
}

#[test]
fn the_store_refuses_to_change_or_remove_an_entry() {
    let app = App::temporary().unwrap();
    scenario(&app);
    let conn = app.db.lock().unwrap();
    let e = conn.execute("UPDATE journal SET actor = 'someone else' WHERE seq = 5", []).unwrap_err();
    assert!(e.to_string().contains("never changed"), "{e}");
    let e = conn.execute("DELETE FROM journal WHERE seq = 5", []).unwrap_err();
    assert!(e.to_string().contains("never deleted"), "{e}");
    let e = conn.execute("DELETE FROM audit_log", []).unwrap_err();
    assert!(e.to_string().contains("view"), "{e}");
}

#[test]
fn a_copy_of_the_store_edited_cut_reordered_or_added_to_fails_and_says_where() {
    let app = App::temporary().unwrap();
    let (project, _item) = scenario(&app);
    let dir = tempdir();
    let middle: i64 = {
        let conn = app.db.lock().unwrap();
        conn.query_row("SELECT n FROM journal WHERE project_id = ?1 AND kind = 'receipts.insert'", [&project], |r| r.get(0))
            .unwrap()
    };

    // An entry's content changed (who did it), its hash left.
    let path = copy(&app, &dir);
    let conn = Connection::open(&path).unwrap();
    conn.execute(
        "UPDATE journal SET body = replace(body, '\"actor\":\"ana\"', '\"actor\":\"bob\"'), actor = 'bob' WHERE op = 'item_advance'",
        [],
    )
    .unwrap();
    let n: i64 = conn.query_row("SELECT n FROM journal WHERE op = 'item_advance'", [], |r| r.get(0)).unwrap();
    drop(conn);
    one(&verify_db(&path, &[]), &format!("entry {n} (seq"));
    one(&verify_db(&path, &[]), "was changed: its content does not match its hash");

    // A column changed without its content (who the audit log shows).
    let path = copy(&app, &dir);
    Connection::open(&path).unwrap().execute("UPDATE journal SET actor = 'bob' WHERE op = 'item_advance'", []).unwrap();
    one(&verify_db(&path, &[]), "its actor column says otherwise than its content");

    // An entry removed from the middle.
    let path = copy(&app, &dir);
    Connection::open(&path)
        .unwrap()
        .execute("DELETE FROM journal WHERE project_id = ?1 AND n = ?2", rusqlite::params![project, middle])
        .unwrap();
    let problems = verify_db(&path, &[]);
    one(&problems, &format!("entry {} (", middle + 1));
    one(&problems, &format!("comes where entry {middle} should"));
    // ... and its row has no entry any more.
    one(&problems, "the row has no entry in the journal");

    // Two entries swapped (their places in the chain).
    let path = copy(&app, &dir);
    {
        let conn = Connection::open(&path).unwrap();
        conn.execute_batch(&format!(
            "UPDATE journal SET n = -1 WHERE project_id = '{project}' AND n = {a};
             UPDATE journal SET n = {a} WHERE project_id = '{project}' AND n = {b};
             UPDATE journal SET n = {b} WHERE project_id = '{project}' AND n = -1;",
            a = middle,
            b = middle + 1
        ))
        .unwrap();
    }
    one(&verify_db(&path, &[]), &format!("entry {middle} ("));

    // An entry added, chained properly to the one before it, the ones after left as they were.
    let path = copy(&app, &dir);
    {
        let conn = Connection::open(&path).unwrap();
        let (prev, at): (String, String) = conn
            .query_row("SELECT hash, at FROM journal WHERE project_id = ?1 AND n = ?2", rusqlite::params![project, middle], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })
            .unwrap();
        conn.execute("UPDATE journal SET n = n + 1000000 WHERE project_id = ?1 AND n > ?2", rusqlite::params![project, middle])
            .unwrap();
        conn.execute("UPDATE journal SET n = n - 999999 WHERE project_id = ?1 AND n > 1000000", [&project]).unwrap();
        let body = format!("{{\"at\":\"{at}\",\"kind\":\"note\"}}");
        let body_hash = journal::sha256_hex(body.as_bytes());
        let hash = journal::chain_hash(&prev, "", &body_hash);
        conn.execute(
            "INSERT INTO journal (project_id, n, at, kind, body, body_hash, prev, hash) VALUES (?1, ?2, ?3, 'note', ?4, ?5, ?6, ?7)",
            rusqlite::params![project, middle + 1, at, body, body_hash, prev, hash],
        )
        .unwrap();
    }
    one(&verify_db(&path, &[]), &format!("entry {} (", middle + 2));

    // A state row deleted behind the journal's back: the failed attempt.
    let path = copy(&app, &dir);
    let failed: String = Connection::open(&path)
        .unwrap()
        .query_row("SELECT attempt_id FROM job_attempts WHERE status != 'succeeded' ORDER BY started_at LIMIT 1", [], |r| {
            r.get(0)
        })
        .unwrap();
    Connection::open(&path).unwrap().execute("DELETE FROM job_attempts WHERE attempt_id = ?1", [&failed]).unwrap();
    one(&verify_db(&path, &[]), &format!("job_attempts:{failed}: the row is gone, but the journal does not record its deletion"));

    // Entries taken away from the run (which a proof of it would then give by hash only).
    let path = copy(&app, &dir);
    Connection::open(&path)
        .unwrap()
        .execute("UPDATE journal SET item_id = NULL WHERE subject = ?1", [format!("job_attempts:{failed}")])
        .unwrap();
    let problems = verify_db(&path, &[]);
    one(&problems, "its item_id column says otherwise than its content");
    one(&problems, "does not hash to what it says");

    // A state row changed behind the journal's back.
    let path = copy(&app, &dir);
    Connection::open(&path).unwrap().execute("UPDATE receipts SET outcome = 'forged'", []).unwrap();
    one(&verify_db(&path, &[]), "it was changed outside Tracegate");

    // The journal cut at its end, or rewritten and hashed again: only a head kept elsewhere shows it.
    let head = {
        let conn = app.db.lock().unwrap();
        journal::head(&conn, &project).unwrap().unwrap()
    };
    let path = copy(&app, &dir);
    Connection::open(&path)
        .unwrap()
        .execute("DELETE FROM journal WHERE project_id = ?1 AND n = ?2", rusqlite::params![project, head.n as i64])
        .unwrap();
    let only_chain = journal::verify_db(&path, &[]).unwrap().problems;
    assert!(
        only_chain.iter().all(|p| !p.contains("removed from its end")),
        "the chain alone cannot see a cut end: {only_chain:#?}"
    );
    one(&verify_db(&path, std::slice::from_ref(&head)), "entries were removed from its end");
}

#[test]
fn a_proof_bundle_verifies_and_an_edited_cut_reordered_or_added_to_one_does_not() {
    let app = App::temporary().unwrap();
    let (project, item) = scenario(&app);
    // Another run of the same project: its entries are in the chain by hash only.
    let other = run(&app, "item_create", json!({ "process_id": app_process(&app, &item), "name": "y" }));
    let bundle = run(&app, "item_proof", json!({ "item_id": item }));
    assert_eq!(bundle["project_id"], project.as_str());
    let chain = bundle["chain"].as_array().unwrap();
    let about = chain.iter().filter(|e| e["body"].is_string()).count();
    assert!(about > 10 && about < chain.len(), "{about} of {} with their content", chain.len());
    assert!(
        chain.iter().filter_map(|e| e["body"].as_str()).all(|b| !b.contains(other["id"].as_str().unwrap())),
        "the other run's content is not in the bundle"
    );
    assert!(!bundle["evidence"].as_array().unwrap().is_empty());
    assert!(!bundle["receipts"].as_array().unwrap().is_empty());
    let ok = journal::verify_bundle(&bundle, &[]);
    assert!(ok.ok(), "{:#?}", ok.problems);
    let head = Head {
        project_id: project.clone(),
        n: bundle["head"]["n"].as_u64().unwrap(),
        hash: bundle["head"]["hash"].as_str().unwrap().into(),
        revision: Some(1),
    };
    assert!(journal::verify_bundle(&bundle, std::slice::from_ref(&head)).ok());

    let with_content = chain.iter().position(|e| e["body"].as_str().is_some_and(|b| b.contains("\"actor\":\"ana\""))).unwrap();
    let n = chain[with_content]["n"].as_i64().unwrap();
    let edit = |f: &dyn Fn(&mut Vec<Value>)| {
        let mut b = bundle.clone();
        let mut c = b["chain"].as_array().unwrap().clone();
        f(&mut c);
        b["chain"] = Value::Array(c);
        journal::verify_bundle(&b, std::slice::from_ref(&head)).problems
    };

    // Edited.
    let p = edit(&|c| {
        let body = c[with_content]["body"].as_str().unwrap().replace("\"actor\":\"ana\"", "\"actor\":\"bob\"");
        c[with_content]["body"] = json!(body);
    });
    one(&p, &format!("entry {n} (the bundle's entry #{})", with_content + 1));
    one(&p, "was changed");

    // Removed from the middle.
    let p = edit(&|c| {
        c.remove(with_content);
    });
    one(&p, &format!("entry {} (", n + 1));
    one(&p, &format!("comes where entry {n} should"));

    // Two swapped.
    let p = edit(&|c| c.swap(with_content, with_content + 1));
    one(&p, &format!("entry {} (the bundle's entry #{})", n + 1, with_content + 1));

    // One added.
    let p = edit(&|c| {
        let prev = c[with_content]["hash"].as_str().unwrap().to_string();
        let body = "{\"kind\":\"note\"}".to_string();
        let body_hash = journal::sha256_hex(body.as_bytes());
        let added =
            json!({ "n": n + 1, "body": body, "body_hash": body_hash, "hash": journal::chain_hash(&prev, "", &body_hash) });
        c.insert(with_content + 1, added);
    });
    one(&p, &format!("entry {} (the bundle's entry #{})", n + 1, with_content + 3));

    // Cut at its end: its own head says so; with the head replaced too, only the published one does.
    let p = edit(&|c| {
        c.pop();
    });
    one(&p, "the bundle's head is not the end of its chain");
    let mut cut = bundle.clone();
    let mut c = cut["chain"].as_array().unwrap().clone();
    c.pop();
    cut["head"] = json!({ "project_id": project, "n": c.last().unwrap()["n"], "hash": c.last().unwrap()["hash"] });
    cut["chain"] = Value::Array(c);
    assert!(journal::verify_bundle(&cut, &[]).ok(), "without a published head, a cut end is not seen");
    one(&journal::verify_bundle(&cut, std::slice::from_ref(&head)).problems, "entries were removed from its end");

    // An entry about the run without its content.
    let p = edit(&|c| {
        c[with_content].as_object_mut().unwrap().remove("body");
    });
    one(
        &p,
        &format!("entry {n} (the bundle's entry #{}) is about this run, but its content is not in the bundle", with_content + 1),
    );

    // The definitions it ran on, said otherwise.
    let mut b = bundle.clone();
    assert!(b["definitions"][0]["digest"].is_string(), "the run is pinned: {}", b["definitions"]);
    b["definitions"][0]["digest"] = json!("0".repeat(64));
    one(&journal::verify_bundle(&b, &[]).problems, "the digest of its definitions differs from what its journal recorded");

    // Evidence listed that the journal does not record.
    let mut b = bundle.clone();
    b["evidence"][0]["sha256"] = json!("0".repeat(64));
    one(&journal::verify_bundle(&b, &[]).problems, "its sha256 differs from what its journal recorded");
}

fn app_process(app: &App, item: &str) -> String {
    run(app, "item_get", json!({ "item_id": item }))["process_id"].as_str().unwrap().to_string()
}

#[test]
fn a_store_made_before_the_journal_keeps_its_audit_log_and_records_its_rows_once() {
    let dir = tempdir();
    // A store as it was before the journal: the audit log a table, a project the journal never saw.
    drop(App::open(&dir).unwrap());
    {
        let conn = Connection::open(dir.join("tracegate.db")).unwrap();
        let triggers: Vec<String> = conn
            .prepare("SELECT name FROM sqlite_master WHERE type = 'trigger' AND name LIKE 'journal%'")
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        for t in triggers {
            conn.execute_batch(&format!("DROP TRIGGER \"{t}\"")).unwrap();
        }
        conn.execute_batch(
            "DROP VIEW audit_log; DROP TABLE journal; DROP TABLE journal_pending;
             CREATE TABLE audit_log (id INTEGER PRIMARY KEY AUTOINCREMENT, at TEXT NOT NULL, op TEXT NOT NULL, source TEXT NOT NULL,
               actor TEXT NOT NULL DEFAULT '', process_id TEXT, item_id TEXT, detail TEXT NOT NULL DEFAULT '{}');
             INSERT INTO audit_log (id, at, op, source, actor, detail) VALUES (7, '2026-01-01T00:00:00.000Z', 'process_create', 'ui', 'ana', '{\"name\":\"Old\"}');
             INSERT INTO audit_log (id, at, op, source, actor, detail) VALUES (9, '2026-01-02T00:00:00.000Z', 'process_update', 'ui', 'ana', '{}');
             INSERT INTO projects (id, name, created_at, updated_at) VALUES ('prj_old', 'Old', '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z');",
        )
        .unwrap();
    }
    let app = App::open(&dir).unwrap();
    let conn = app.db.lock().unwrap();
    let kept: Vec<(i64, String)> = conn
        .prepare("SELECT id, op FROM audit_log ORDER BY id")
        .unwrap()
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert_eq!(&kept[..2], &[(7, "process_create".to_string()), (9, "process_update".to_string())]);
    let started: i64 = conn.query_row("SELECT COUNT(*) FROM journal WHERE kind = 'journal.started'", [], |r| r.get(0)).unwrap();
    assert_eq!(started, 1);
    drop(conn);
    drop(app);
    // Opened again: nothing recorded twice.
    let app = App::open(&dir).unwrap();
    let conn = app.db.lock().unwrap();
    let started: i64 = conn.query_row("SELECT COUNT(*) FROM journal WHERE kind = 'journal.started'", [], |r| r.get(0)).unwrap();
    assert_eq!(started, 1);
    let existing: i64 = conn
        .query_row("SELECT COUNT(*) FROM journal WHERE subject = 'projects:prj_old' AND kind = 'projects.existing'", [], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(existing, 1, "the project made before the journal is recorded once, as it was");
    drop(conn);
    let report = journal::verify_db(&dir.join("tracegate.db"), &[]).unwrap();
    assert!(report.ok(), "{:#?}", report.problems);
}

#[test]
fn a_row_deleted_and_another_written_in_its_place_in_one_transaction_are_two_entries() {
    let conn = Connection::open_in_memory().unwrap();
    conn.execute_batch(
        "CREATE TABLE processes (id TEXT PRIMARY KEY, project_id TEXT);
         CREATE TABLE items (id TEXT PRIMARY KEY, process_id TEXT, snapshot_id TEXT, parent_item_id TEXT);
         CREATE TABLE holds (id TEXT PRIMARY KEY, item_id TEXT, key TEXT NOT NULL);",
    )
    .unwrap();
    journal::install(&conn).unwrap();
    conn.execute("INSERT INTO holds (id, item_id, key) VALUES ('h1', 'i1', 'name:a')", []).unwrap();
    journal::drain(&conn).unwrap();
    // The last row deleted, then a new one: SQLite gives the new one the same rowid.
    let tx = conn.unchecked_transaction().unwrap();
    let before: i64 = tx.query_row("SELECT rowid FROM holds WHERE id = 'h1'", [], |r| r.get(0)).unwrap();
    tx.execute("DELETE FROM holds WHERE id = 'h1'", []).unwrap();
    tx.execute("INSERT INTO holds (id, item_id, key) VALUES ('h2', 'i1', 'name:b')", []).unwrap();
    let after: i64 = tx.query_row("SELECT rowid FROM holds WHERE id = 'h2'", [], |r| r.get(0)).unwrap();
    assert_eq!(before, after, "the case under test: the same rowid");
    journal::drain(&tx).unwrap();
    tx.commit().unwrap();
    let kinds: Vec<(String, String)> = conn
        .prepare("SELECT kind, subject FROM journal WHERE subject LIKE 'holds:%' ORDER BY seq")
        .unwrap()
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    let kinds: Vec<(&str, &str)> = kinds.iter().map(|(k, s)| (k.as_str(), s.as_str())).collect();
    assert_eq!(kinds, [("holds.insert", "holds:h1"), ("holds.delete", "holds:h1"), ("holds.insert", "holds:h2")]);
}

#[test]
fn a_column_added_by_a_later_version_does_not_make_older_rows_look_changed() {
    let dir = tempdir();
    let app = App::open(&dir).unwrap();
    let (_, item) = scenario(&app);
    drop(app);
    // A later version adds a column to a journaled table.
    Connection::open(dir.join("tracegate.db"))
        .unwrap()
        .execute_batch("ALTER TABLE items ADD COLUMN priority INTEGER NOT NULL DEFAULT 3")
        .unwrap();
    let app = App::open(&dir).unwrap();
    drop(app);
    let report = journal::verify_db(&dir.join("tracegate.db"), &[]).unwrap();
    assert!(report.ok(), "{:#?}", report.problems);
    // What the journal did record of those rows is still checked.
    Connection::open(dir.join("tracegate.db"))
        .unwrap()
        .execute("UPDATE items SET name = 'renamed' WHERE id = ?1", [&item])
        .unwrap();
    one(
        &verify_db(&dir.join("tracegate.db"), &[]),
        &format!("items:{item}: the row differs from what the journal last recorded of it"),
    );
    // And the new column is journaled from then on.
    let app = App::open(&dir).unwrap();
    let conn = app.db.lock().unwrap();
    conn.execute("UPDATE items SET priority = 1 WHERE id = ?1", [&item]).unwrap();
    journal::drain(&conn).unwrap();
    let last: String = conn
        .query_row("SELECT body FROM journal WHERE subject = ?1 ORDER BY seq DESC LIMIT 1", [format!("items:{item}")], |r| {
            r.get(0)
        })
        .unwrap();
    assert!(last.contains("\"priority\":1"), "{last}");
}

#[test]
fn a_proof_gives_by_hash_only_what_looks_like_a_credential_and_says_so() {
    let app = App::temporary().unwrap();
    let project = run(&app, "project_create", json!({ "name": "Keys" }));
    let p = run(&app, "process_create", json!({ "source": CHECKED, "project_id": project["id"] }));
    let key = "AKIAABCDEFGHIJKLMNOP";
    let item = run(&app, "item_create", json!({ "process_id": p["id"], "name": "x", "variables": { "aws_key": key } }));
    let bundle = run(&app, "item_proof", json!({ "item_id": item["id"] }));
    assert!(!bundle.to_string().contains(key), "the key is not handed over");
    let withheld = bundle["chain"].as_array().unwrap().iter().filter(|e| e["withheld"].is_string()).count();
    assert!(withheld >= 1);
    assert_eq!(bundle["withheld"], withheld);
    let report = journal::verify_bundle(&bundle, &[]);
    assert!(report.ok(), "{:#?}", report.problems);
    assert!(report.notes.iter().any(|n| n.contains("by hash only")), "{:?}", report.notes);
    // A run with nothing of the kind withholds nothing (digests and ids are no credentials).
    let (_, plain) = scenario(&app);
    assert_eq!(run(&app, "item_proof", json!({ "item_id": plain }))["withheld"], 0);
}

#[test]
fn a_json_text_written_by_a_json_function_is_recorded_as_the_text_it_is() {
    let path = tempdir().join("meta.db");
    let conn = Connection::open(&path).unwrap();
    conn.execute_batch(
        "CREATE TABLE processes (id TEXT PRIMARY KEY, project_id TEXT);
         CREATE TABLE items (id TEXT PRIMARY KEY, process_id TEXT, snapshot_id TEXT, parent_item_id TEXT);
         CREATE TABLE visits (id TEXT PRIMARY KEY, item_id TEXT, meta TEXT NOT NULL DEFAULT '{}');",
    )
    .unwrap();
    journal::install(&conn).unwrap();
    // As the engine does: the value comes from a JSON function, its keys in their own order.
    conn.execute(
        "INSERT INTO visits (id, item_id, meta) VALUES ('v1', 'i1', json_object('scope', 'sub', 'event_sub', json('true')))",
        [],
    )
    .unwrap();
    conn.execute("UPDATE visits SET meta = json_set(meta, '$.stepped_in', 'now') WHERE id = 'v1'", []).unwrap();
    journal::drain(&conn).unwrap();
    drop(conn);
    let report = journal::verify_db(&path, &[]).unwrap();
    assert!(report.ok(), "{:#?}", report.problems);
}

#[test]
fn a_long_text_kept_in_full_and_changed_is_found_and_refused() {
    let app = App::temporary().unwrap();
    let project = run(&app, "project_create", json!({ "name": "Long" }));
    let notes = "n".repeat(6000);
    let p = run(
        &app,
        "process_create",
        json!({ "project_id": project["id"], "source": format!("name: Long\nnodes:\n  - {{ id: s, kind: \"bpmn:startEvent\", data: {{ notes: \"{notes}\" }} }}\n") }),
    );
    std::thread::sleep(std::time::Duration::from_millis(20));
    let moment = tracegate::db::now();
    std::thread::sleep(std::time::Duration::from_millis(20));
    // As it was: the report of then is made from the text kept in full.
    run(&app, "report_process", json!({ "process_id": p["id"], "as_of": moment }));

    // The kept text changed behind Tracegate's back: verify finds it, and no report is made from it.
    let dir = tempdir();
    let path = copy(&app, &dir);
    let conn = Connection::open(&path).unwrap();
    assert_eq!(conn.execute("UPDATE journal_texts SET text = replace(text, 'nnnn', 'mmmm')", []).unwrap(), 1);
    drop(conn);
    one(&verify_db(&path, &[]), "is not that text: it was changed");
    {
        let conn = app.db.lock().unwrap();
        conn.execute_batch("DROP TRIGGER journal_texts_fixed; UPDATE journal_texts SET text = replace(text, 'nnnn', 'mmmm')")
            .unwrap();
    }
    // (Another moment: the store of the first is kept as it was rebuilt.)
    std::thread::sleep(std::time::Duration::from_millis(20));
    let later = tracegate::db::now();
    std::thread::sleep(std::time::Duration::from_millis(20));
    let refused = app.run("report_process", json!({ "process_id": p["id"], "as_of": later }), "cli").unwrap_err();
    assert!(refused.to_string().contains("is not that text"), "{refused}");
}
