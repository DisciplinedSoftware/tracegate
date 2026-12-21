//! Steps that ask a person for artifacts: named files or links handed in before the step is closed,
//! kept with the run, and shown to the later steps that use them.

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

/// An action that tells a person what to do and asks for what a later gate looks at; the gate asks
/// for something of its own, and can send the item back.
const REVIEW: &str = r#"
name: Design review
nodes:
  - { id: start, kind: "bpmn:startEvent" }
  - id: write
    kind: "bpmn:task"
    name: Write the design
    description: Write the design document for the change and export it.
    data:
      asks:
        - { name: design, description: "The design document, as Markdown or PDF" }
        - { name: sketch, description: "A drawing, if there is one", required: false }
  - id: approve
    kind: "bpmn:exclusiveGateway"
    name: Approved?
    description: Hold the review meeting, then decide.
    data:
      uses: [design, sketch]
      asks: [{ name: minutes, description: "The minutes of the review meeting" }]
  - { id: build, kind: "bpmn:task", name: Build it, data: { uses: [design, minutes] } }
  - { id: end, kind: "bpmn:endEvent" }
edges:
  - { from: start, to: write }
  - { from: write, to: approve }
  - { from: approve, to: build, name: "yes" }
  - { from: approve, to: write, name: "no" }
  - { from: build, to: end }
"#;

fn setup() -> (App, String) {
    let app = App::temporary().unwrap();
    let p = run(&app, "process_create", json!({ "source": REVIEW }));
    assert!(p["warnings"].as_array().is_none_or(|w| w.is_empty()), "{}", p["warnings"]);
    let id = run(&app, "item_create", json!({ "process_id": p["id"], "name": "change 7" }))["id"].as_str().unwrap().to_string();
    (app, id)
}

fn item(app: &App, id: &str) -> Value {
    run(app, "item_get", json!({ "item_id": id }))
}

fn action(app: &App, id: &str) -> Value {
    item(app, id)["tracking"]["actions"][0].clone()
}

fn hand_in(app: &App, id: &str, ask: &str, name: &str, text: &str) -> Value {
    run(app, "document_add", json!({ "item_id": id, "ask": ask, "name": name, "text": text, "author": "ann" }))
}

#[test]
fn a_step_tells_what_to_do_and_is_not_closed_before_what_it_asks_for_is_handed_in() {
    let (app, id) = setup();
    let a = action(&app, &id);
    assert_eq!(a["node_id"], "write");
    assert_eq!(a["description"], "Write the design document for the change and export it.");
    assert_eq!(a["performer"], "person");
    let asks = a["asks"].as_array().unwrap();
    assert_eq!(asks.len(), 2);
    assert_eq!((asks[0]["name"].as_str(), asks[0]["required"].as_bool()), (Some("design"), Some(true)));
    assert_eq!((asks[1]["name"].as_str(), asks[1]["required"].as_bool()), (Some("sketch"), Some(false)));
    assert!(asks[0]["documents"].as_array().unwrap().is_empty());

    // Whoever closes it, by whatever way: refused until the required artifact is there.
    for source in ["rest", "mcp", "chat"] {
        let refused = app.run("state_close", json!({ "item_id": id, "node_id": "write" }), source).unwrap_err().to_string();
        assert!(refused.contains("'Write the design' asks for 'design' (The design document, as Markdown or PDF)"), "{refused}");
        assert!(refused.contains("document_add"), "{refused}");
    }

    // A document that is merely attached to the step is not a hand-in.
    run(&app, "document_add", json!({ "item_id": id, "node_id": "write", "name": "notes.md", "text": "scratch" }));
    fails(&app, "state_close", json!({ "item_id": id, "node_id": "write" }));

    let doc = hand_in(&app, &id, "design", "design.md", "# Design\nTwo services.");
    assert_eq!(doc["ask"], "design");
    assert_eq!(doc["node_id"], "write");
    assert!(doc["visit_id"].is_string(), "tied to this stay in the step");
    assert_eq!(action(&app, &id)["asks"][0]["documents"][0]["name"], "design.md");

    // What is not asked for here cannot be handed in here.
    let refused = fails(&app, "document_add", json!({ "item_id": id, "ask": "minutes", "name": "m.md", "text": "x" }));
    assert!(refused.contains("no open step of 'change 7' asks for 'minutes'"), "{refused}");
    let refused = fails(&app, "document_add", json!({ "ask": "design", "name": "d.md", "text": "x" }));
    assert!(refused.contains("ask needs item_id"), "{refused}");

    // The optional one is not needed. Closed, the step's result names what was handed in.
    let moved = run(&app, "state_close", json!({ "item_id": id, "node_id": "write", "actor": "ann" }));
    let evidence = moved["variables"]["write"]["evidence"].as_array().unwrap().clone();
    assert_eq!(evidence.len(), 1, "{evidence:?}");
    assert_eq!(evidence[0]["role"], "design");
    assert_eq!(evidence[0]["document_id"], doc["id"]);
    assert_eq!(evidence[0]["sha256"], doc["sha256"]);
    assert_eq!(evidence[0]["verified"], "bytes");
    assert_eq!(moved["artifacts"][0]["ask"], "design");
    assert_eq!(moved["artifacts"][0]["node_name"], "Write the design");

    // What a closed step was closed with stays.
    let refused = fails(&app, "document_delete", json!({ "document_id": doc["id"] }));
    assert!(refused.contains("part of the run's record"), "{refused}");
}

#[test]
fn a_gate_asks_too_and_later_steps_are_shown_what_was_handed_in_before() {
    let (app, id) = setup();
    let first = hand_in(&app, &id, "design", "design.md", "v1");
    run(&app, "state_close", json!({ "item_id": id, "node_id": "write" }));

    let gate = action(&app, &id);
    assert_eq!(gate["node_id"], "approve");
    assert_eq!(gate["choose"], "one");
    assert_eq!(gate["asks"][0]["name"], "minutes");
    let uses = gate["uses"].as_array().unwrap();
    assert_eq!((uses[0]["name"].as_str(), uses[0]["document"]["id"].as_str()), (Some("design"), first["id"].as_str()));
    assert_eq!(uses[0]["document"]["node_name"], "Write the design");
    assert!(uses[1]["document"].is_null(), "no sketch was handed in: {}", uses[1]);

    // The gate is not decided before its own artifact is there; a link will do.
    let refused = fails(&app, "state_close", json!({ "item_id": id, "node_id": "approve", "outcome": "no" }));
    assert!(refused.contains("asks for 'minutes'"), "{refused}");
    run(
        &app,
        "document_add",
        json!({ "item_id": id, "ask": "minutes", "url": "https://wiki.example.org/review/7", "name": "Minutes" }),
    );
    let back = run(&app, "state_close", json!({ "item_id": id, "node_id": "approve", "outcome": "no" }));
    assert_eq!(back["variables"]["approve"]["evidence"][0]["verified"], "citation");
    assert_eq!(back["variables"]["approve"]["evidence"][0]["locator"], "https://wiki.example.org/review/7");

    // Sent back: this stay asks anew, and a second design replaces the first for those who use it.
    let again = action(&app, &id);
    assert_eq!(again["node_id"], "write");
    assert!(again["asks"][0]["documents"].as_array().unwrap().is_empty(), "the earlier stay's hand-in does not count");
    fails(&app, "state_close", json!({ "item_id": id, "node_id": "write" }));
    let second = hand_in(&app, &id, "design", "design-v2.md", "v2");
    hand_in(&app, &id, "sketch", "sketch.svg", "<svg/>");
    run(&app, "state_close", json!({ "item_id": id, "node_id": "write" }));
    let gate = action(&app, &id);
    assert_eq!(gate["uses"][0]["document"]["id"], second["id"]);
    assert_eq!(gate["uses"][1]["document"]["name"], "sketch.svg");
    assert!(gate["asks"][0]["documents"].as_array().unwrap().is_empty());
    hand_in(&app, &id, "minutes", "minutes.md", "approved");
    let on = run(&app, "state_close", json!({ "item_id": id, "node_id": "approve", "outcome": "yes" }));
    assert_eq!(on["variables"]["write"]["evidence"].as_array().unwrap().len(), 2, "the design and the sketch of the last stay");

    let build = action(&app, &id);
    assert_eq!(build["node_id"], "build");
    assert_eq!(build["uses"][0]["document"]["name"], "design-v2.md");
    assert_eq!(build["uses"][1]["document"]["name"], "minutes.md");
    let ended = run(&app, "state_close", json!({ "item_id": id, "node_id": "build" }));
    assert_eq!(ended["status"], "completed");
    assert_eq!(ended["artifacts"].as_array().unwrap().len(), 5, "every hand-in is kept: {}", ended["artifacts"]);
}

#[test]
fn what_a_command_leaves_as_evidence_serves_a_later_step_under_the_same_name() {
    let app = App::temporary().unwrap();
    // The step that a person did in the process above, done by a command: the same name, as a role.
    let p = run(
        &app,
        "process_create",
        json!({ "source": r#"
name: Automated design
nodes:
  - { id: start, kind: "bpmn:startEvent" }
  - id: write
    kind: "bpmn:task"
    name: Generate the design
    run:
      command: ./generate
      result: { version: 1, outcomes: { done: { exit_codes: [0], evidence: [design] } } }
  - { id: approve, kind: "bpmn:task", name: Approve, data: { uses: [design] } }
edges:
  - { from: start, to: write }
  - { from: write, to: approve }
"# }),
    );
    let id = run(&app, "item_create", json!({ "process_id": p["id"], "name": "change 8" }))["id"].as_str().unwrap().to_string();
    let job = run(&app, "job_claim", json!({ "worker": "w", "capabilities": ["result_contract"] }))["job"].clone();
    let doc = run(
        &app,
        "document_add",
        json!({ "job_id": job["id"], "token": job["token"], "name": "design.md", "text": "generated" }),
    );
    run(
        &app,
        "job_complete",
        json!({ "job_id": job["id"], "token": job["token"], "exit_code": 0,
                "result": { "tracegate_result": 1, "operation_id": job["operation_id"], "outcome": "done", "data": {},
                            "evidence": [{ "role": "design", "document_id": doc["id"] }] } }),
    );
    let view = item(&app, &id);
    let approve = &view["tracking"]["actions"][0];
    assert_eq!(approve["node_id"], "approve", "{view}");
    assert_eq!(approve["uses"][0]["document"]["id"], doc["id"]);
    assert_eq!(view["variables"]["write"]["evidence"][0]["role"], "design", "the same shape a hand-in leaves");
}

/// A step that asks the person to confirm statements and to type an answer, beside an artifact.
const CHECKED: &str = r#"
name: Release check
nodes:
  - { id: start, kind: "bpmn:startEvent" }
  - id: ready
    kind: "bpmn:exclusiveGateway"
    name: Ready to release?
    description: Go through the list, then decide.
    data:
      asks:
        - { name: tests_pass, type: confirm, description: "The tests pass on the release branch" }
        - { name: notes_sent, type: confirm, description: "The release notes were sent", required: false }
        - { name: version, type: text, description: "The version being released" }
        - { name: comment, type: text, required: false }
        - { name: changelog, description: "The changelog" }
  - { id: release, kind: "bpmn:task", name: Release }
  - { id: fix, kind: "bpmn:task", name: Fix }
  - { id: end, kind: "bpmn:endEvent" }
edges:
  - { from: start, to: ready }
  - { from: ready, to: release, name: "yes" }
  - { from: ready, to: fix, name: "no" }
  - { from: release, to: end }
  - { from: fix, to: ready }
"#;

#[test]
fn a_step_asks_to_confirm_and_to_answer_and_is_not_closed_before() {
    let app = App::temporary().unwrap();
    let p = run(&app, "process_create", json!({ "source": CHECKED }));
    assert!(p["warnings"].as_array().is_none_or(|w| w.is_empty()), "{}", p["warnings"]);
    let id = run(&app, "item_create", json!({ "process_id": p["id"], "name": "v2" }))["id"].as_str().unwrap().to_string();
    let a = action(&app, &id);
    let kinds: Vec<&str> = a["asks"].as_array().unwrap().iter().map(|k| k["type"].as_str().unwrap()).collect();
    assert_eq!(kinds, ["confirm", "confirm", "text", "text", "artifact"]);
    hand_in(&app, &id, "changelog", "CHANGELOG.md", "## 2.0");

    // A statement or an answer is not a document.
    let refused = fails(&app, "document_add", json!({ "item_id": id, "ask": "tests_pass", "name": "x.md", "text": "x" }));
    assert!(refused.contains("no open step of 'v2' asks for 'tests_pass'"), "{refused}");

    // Whoever closes it: refused until what is required is confirmed and answered.
    let close =
        |answers: Value| json!({ "item_id": id, "node_id": "ready", "outcome": "yes", "actor": "ann", "answers": answers });
    for source in ["rest", "mcp", "chat"] {
        let refused = app
            .run("state_close", json!({ "item_id": id, "node_id": "ready", "outcome": "yes" }), source)
            .unwrap_err()
            .to_string();
        assert!(refused.contains("asks to confirm 'tests_pass' (The tests pass on the release branch)"), "{source}: {refused}");
    }
    let refused = fails(&app, "state_close", close(json!({ "tests_pass": false, "version": "2.0" })));
    assert!(refused.contains("asks to confirm 'tests_pass'"), "{refused}");
    let refused = fails(&app, "state_close", close(json!({ "tests_pass": true })));
    assert!(refused.contains("asks for 'version' (The version being released)"), "{refused}");
    let refused = fails(&app, "state_close", close(json!({ "tests_pass": true, "version": "  " })));
    assert!(refused.contains("asks for 'version'"), "{refused}");
    // Not what it asks, or not in the form it asks it.
    let refused = fails(&app, "state_close", close(json!({ "tests_pass": true, "version": "2.0", "shipped": true })));
    assert!(refused.contains("does not ask to confirm or answer 'shipped'"), "{refused}");
    let refused = fails(&app, "state_close", close(json!({ "tests_pass": true, "version": "2.0", "changelog": true })));
    assert!(refused.contains("it is an artifact"), "{refused}");
    let refused = fails(&app, "state_close", close(json!({ "tests_pass": "yes", "version": "2.0" })));
    assert!(refused.contains("confirmed with true"), "{refused}");
    let refused = fails(&app, "state_close", close(json!({ "tests_pass": true, "version": 2 })));
    assert!(refused.contains("is a text"), "{refused}");
    assert_eq!(action(&app, &id)["node_id"], "ready", "nothing moved");

    // The optional ones are left out. What was confirmed and answered is the step's, beside its evidence.
    let moved = run(&app, "state_close", close(json!({ "tests_pass": true, "version": " 2.0 " })));
    assert_eq!(moved["variables"]["ready"]["answers"], json!({ "tests_pass": true, "version": "2.0" }));
    assert_eq!(moved["variables"]["ready"]["evidence"][0]["role"], "changelog");
    assert_eq!(action(&app, &id)["node_id"], "release");
    // The history says what was confirmed, and by whom.
    let history = run(&app, "item_history", json!({ "item_id": id }));
    let closed =
        history["events"].as_array().unwrap().iter().find(|e| e["kind"] == "closed" && e["node_id"] == "ready").unwrap().clone();
    assert!(closed["text"].as_str().unwrap().contains("confirmed 'tests_pass'"), "{closed}");
    assert!(closed["text"].as_str().unwrap().contains("'version' = \"2.0\""), "{closed}");
    assert_eq!(closed["actor"], "ann");

    // Each stay asks anew: sent back, the list is gone through again.
    let again = run(&app, "item_create", json!({ "process_id": p["id"], "name": "v3" }))["id"].as_str().unwrap().to_string();
    hand_in(&app, &again, "changelog", "CHANGELOG.md", "## 3.0");
    run(
        &app,
        "state_close",
        json!({ "item_id": again, "node_id": "ready", "outcome": "no",
                "answers": { "tests_pass": true, "version": "3.0", "notes_sent": true, "comment": "not yet" } }),
    );
    run(&app, "state_close", json!({ "item_id": again, "node_id": "fix" }));
    hand_in(&app, &again, "changelog", "CHANGELOG.md", "## 3.0.1");
    let refused = fails(&app, "state_close", json!({ "item_id": again, "node_id": "ready", "outcome": "yes" }));
    assert!(refused.contains("asks to confirm 'tests_pass'"), "{refused}");
    // What the second stay leaves is its own: the optional tick and remark of the first are not
    // read as given again, nor is the first changelog.
    let second = run(
        &app,
        "state_close",
        json!({ "item_id": again, "node_id": "ready", "outcome": "yes", "answers": { "tests_pass": true, "version": "3.0.1" } }),
    );
    assert_eq!(second["variables"]["ready"]["answers"], json!({ "tests_pass": true, "version": "3.0.1" }));
    let evidence = second["variables"]["ready"]["evidence"].as_array().unwrap();
    assert_eq!(evidence.len(), 1, "{evidence:?}");
}

#[test]
fn a_stay_that_is_given_nothing_does_not_keep_what_an_earlier_stay_was_given() {
    let app = App::temporary().unwrap();
    let source = r#"
name: Notes
nodes:
  - { id: start, kind: "bpmn:startEvent", name: Start }
  - id: note
    kind: bpmn:task
    name: Take a note
    data:
      asks:
        - { name: seen, type: confirm, description: "The log was read", required: false }
        - { name: extra, description: "Anything else", required: false }
  - { id: enough, kind: "bpmn:exclusiveGateway", name: Enough? }
  - { id: end, kind: "bpmn:endEvent", name: End }
edges:
  - { from: start, to: note }
  - { from: note, to: enough }
  - { from: enough, to: end, name: "yes" }
  - { from: enough, to: note, name: "no" }
"#;
    let p = run(&app, "process_create", json!({ "source": source }));
    let id = run(&app, "item_create", json!({ "process_id": p["id"], "name": "n1" }))["id"].as_str().unwrap().to_string();
    hand_in(&app, &id, "extra", "extra.txt", "more");
    let first = run(&app, "state_close", json!({ "item_id": id, "node_id": "note", "answers": { "seen": true } }));
    assert_eq!(first["variables"]["note"]["answers"], json!({ "seen": true }));
    assert_eq!(first["variables"]["note"]["evidence"][0]["role"], "extra");
    run(&app, "state_close", json!({ "item_id": id, "node_id": "enough", "outcome": "no" }));
    // The second time nothing is ticked and nothing handed in: a condition reading note.answers.seen
    // must not find the tick of the first time.
    let second = run(&app, "state_close", json!({ "item_id": id, "node_id": "note" }));
    assert!(second["variables"]["note"].get("answers").is_none(), "{}", second["variables"]["note"]);
    assert!(second["variables"]["note"].get("evidence").is_none(), "{}", second["variables"]["note"]);
}

#[test]
fn a_statement_without_its_words_and_a_confirmation_shown_as_an_artifact_are_refused() {
    let no_words = CHECKED.replace("type: confirm, description: \"The tests pass on the release branch\"", "type: confirm");
    let e = refused(&no_words);
    assert!(e.contains("asks to confirm 'tests_pass' without saying what"), "{e}");
    let shown = CHECKED.replace("name: Release }", "name: Release, data: { uses: [tests_pass] } }");
    let e = refused(&shown);
    assert!(e.contains("uses the artifact 'tests_pass', which no step of this process asks for"), "{e}");
    let odd = CHECKED.replace("type: text, required: false", "type: number");
    assert!(refused(&odd).contains("cannot be read"), "{}", refused(&odd));
}

fn refused(source: &str) -> String {
    let app = App::temporary().unwrap();
    match app.run("process_create", json!({ "source": source }), "cli") {
        Ok(v) => panic!("should have been refused, gave {v}"),
        Err(e) => e.to_string(),
    }
}

#[test]
fn what_cannot_work_is_refused_when_the_process_is_saved() {
    let step = |data: &str| format!("name: P\nnodes:\n  - {{ id: a, kind: \"bpmn:task\", name: A, {data} }}\n");
    let why = refused(&step("data: { asks: [{ name: \"Design Doc\" }] }"));
    assert!(why.contains("not an artifact name"), "{why}");
    let why = refused(&step("data: { asks: [{ name: design }, { name: design }] }"));
    assert!(why.contains("asks for 'design' twice"), "{why}");
    let why = refused(&step("data: { asks: [{ name: design, need: yes }] }"));
    assert!(why.contains("cannot be read"), "{why}");
    let why = refused(&step("run: { command: ./x }, data: { asks: [{ name: design }] }"));
    assert!(why.contains("no person closes it (it is done by a worker)"), "{why}");
    let why = refused(&step("data: { uses: [desing] }"));
    assert!(why.contains("uses the artifact 'desing', which no step of this process asks for"), "{why}");
    // A gate its conditions decide has nobody to ask.
    let why = refused(
        "name: P\nnodes:\n  - { id: g, kind: \"bpmn:exclusiveGateway\", name: G, data: { asks: [{ name: proof }] } }\n  - { id: a, kind: \"bpmn:task\" }\n  - { id: b, kind: \"bpmn:task\" }\nedges:\n  - { from: g, to: a, condition: \"x > 1\" }\n  - { from: g, to: b }\n",
    );
    assert!(why.contains("no person closes it"), "{why}");
}

#[test]
fn hand_ins_are_journaled_and_a_store_made_before_them_takes_them() {
    let dir = std::env::temp_dir().join(format!("tracegate-asks-{}", uuid::Uuid::new_v4().simple()));
    let process = {
        let app = App::open(&dir).unwrap();
        run(&app, "process_create", json!({ "source": REVIEW }))["id"].as_str().unwrap().to_string()
    };
    {
        // As an earlier version left it: documents without the column.
        let conn = rusqlite::Connection::open(dir.join("tracegate.db")).unwrap();
        conn.execute_batch(
            "DROP TRIGGER journal_documents_ins; DROP TRIGGER journal_documents_upd; DROP TRIGGER journal_documents_del;
             ALTER TABLE documents DROP COLUMN ask;",
        )
        .unwrap();
    }
    {
        let app = App::open(&dir).unwrap();
        let id =
            run(&app, "item_create", json!({ "process_id": process, "name": "change 9" }))["id"].as_str().unwrap().to_string();
        hand_in(&app, &id, "design", "design.md", "v1");
        run(&app, "state_close", json!({ "item_id": id, "node_id": "write" }));
        let proof = run(&app, "item_proof", json!({ "item_id": id })).to_string();
        assert!(
            proof.contains("\\\"ask\\\":\\\"design\\\"") || proof.contains("\"ask\":\"design\""),
            "the hand-in is in the run's proof"
        );
    }
    let report = tracegate::journal::verify_db(&dir.join("tracegate.db"), &[]).unwrap();
    assert!(report.ok(), "{:?}", report.problems);
    let _ = std::fs::remove_dir_all(&dir);
}
