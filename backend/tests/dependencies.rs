//! What the processes need from this machine, reported locally (`report_dependencies`): the
//! interpreters of scripts and scripted conditions, the directories commands are written to run
//! in, and the pools their actions use. Nothing here depends on a network or a sharing server.

use serde_json::{Value, json};
use tracegate::db::App;

fn run(app: &App, op: &str, input: Value) -> Value {
    app.run(op, input.clone(), "cli").unwrap_or_else(|e| panic!("{op} {input} failed: {e}"))
}

fn find<'a>(report: &'a Value, kind: &str, name: &str) -> &'a Value {
    report["dependencies"]
        .as_array()
        .unwrap()
        .iter()
        .find(|d| d["kind"] == kind && d["name"] == name)
        .unwrap_or_else(|| panic!("no {kind} '{name}' in {report:#}"))
}

fn names(report: &Value) -> Vec<String> {
    report["dependencies"]
        .as_array()
        .unwrap()
        .iter()
        .map(|d| format!("{}:{}", d["kind"].as_str().unwrap(), d["name"].as_str().unwrap()))
        .collect()
}

const NEEDS: &str = r#"
name: Needs things
nodes:
  - { id: start, kind: "bpmn:startEvent" }
  - id: calc
    kind: bpmn:task
    name: Calculate
    data: { task_type: script, script: "print(1)", script_format: python, interpreter: tracegate-no-such-interpreter }
  - id: build
    kind: bpmn:task
    name: Build
    run: { command: "make", dir: "/tracegate-no-such-directory/checkout", pool: farm }
  - id: shell
    kind: bpmn:task
    name: Shell step
    data: { task_type: script, script: "echo hi", script_format: sh }
  - { id: gate, kind: "bpmn:exclusiveGateway", name: "Good?" }
  - { id: end, kind: "bpmn:endEvent" }
edges:
  - { from: start, to: calc }
  - { from: calc, to: build }
  - { from: build, to: shell }
  - { from: shell, to: gate }
  - { from: gate, to: end, condition: "calc.ok", data: { language: tracegate-no-such-language } }
  - { from: gate, to: calc }
"#;

#[test]
fn what_the_processes_need_from_this_machine_is_reported_locally() {
    let app = App::temporary().unwrap();
    // The desktop's worker, serving `default`, has asked for work (what makes it online).
    app.run("job_claim", json!({ "worker": "desktop", "pools": ["default"] }), "worker").unwrap();

    let process = run(&app, "process_create", json!({ "source": NEEDS }));
    let report = run(&app, "report_dependencies", json!({}));

    let interpreter = find(&report, "program", "tracegate-no-such-interpreter");
    assert_eq!(interpreter["available"], false);
    assert!(interpreter["detail"].as_str().unwrap().contains("not on the PATH"), "{interpreter}");
    assert_eq!(interpreter["needed_by"][0]["process_id"], process["id"]);
    assert_eq!(interpreter["needed_by"][0]["node_name"], "Calculate");
    assert_eq!(interpreter["needed_by"][0]["what"], "runs a script");

    let language = find(&report, "program", "tracegate-no-such-language");
    assert_eq!(language["available"], false);
    assert_eq!(language["needed_by"][0]["node_name"], "Good?", "a flow's condition is the gate's need");

    let directory = find(&report, "directory", "/tracegate-no-such-directory/checkout");
    assert_eq!(directory["available"], false);

    let farm = find(&report, "pool", "farm");
    assert_eq!(farm["available"], false);
    assert!(farm["detail"].as_str().unwrap().contains("--pool"), "{farm}");
    assert_eq!(find(&report, "pool", "default")["available"], true, "the desktop's worker serves it");

    #[cfg(unix)]
    {
        let sh = find(&report, "program", "sh");
        assert_eq!(sh["available"], true);
        assert!(sh["detail"].as_str().unwrap().ends_with("/sh"), "{sh}");
    }
    assert_eq!(report["unavailable"], 4, "{report:#}");

    // Only what can run counts: not a template, not an archived project, not another project when
    // one is asked for.
    run(
        &app,
        "process_create",
        json!({ "is_template": true, "source": "name: T\nnodes:\n  - { id: a, kind: \"bpmn:task\", run: { command: x, pool: template-pool } }\n" }),
    );
    let shelved = run(&app, "project_create", json!({ "name": "Shelved" }));
    run(
        &app,
        "process_create",
        json!({ "project_id": shelved["id"], "source": "name: S\nnodes:\n  - { id: a, kind: \"bpmn:task\", run: { command: x, pool: shelved-pool } }\n" }),
    );
    assert!(names(&run(&app, "report_dependencies", json!({}))).contains(&"pool:shelved-pool".to_string()));
    run(&app, "project_update", json!({ "project_id": shelved["id"], "archived": true }));
    let report = run(&app, "report_dependencies", json!({}));
    assert!(!names(&report).iter().any(|n| n == "pool:template-pool" || n == "pool:shelved-pool"), "{report:#}");

    let other = run(&app, "project_create", json!({ "name": "Other" }));
    let report = run(&app, "report_dependencies", json!({ "project_id": other["id"] }));
    assert_eq!(report["dependencies"], json!([]));
    assert_eq!(report["unavailable"], 0);

    // A worker that serves every pool makes `farm` available.
    app.run("job_claim", json!({ "worker": "desktop-2", "pools": ["*"] }), "worker").unwrap();
    assert_eq!(find(&run(&app, "report_dependencies", json!({})), "pool", "farm")["available"], true);
}
