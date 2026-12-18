//! The publication service cannot run a workflow: the workflow runtime is not in its
//! dependency graph, and what it serves has no way to start, advance or claim anything.

use std::collections::BTreeSet;
use std::io::{BufRead, BufReader};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::Value;

/// The workspace members `package` depends on, directly or through other members.
fn members_reached(package: &str) -> BTreeSet<String> {
    let out = Command::new(env!("CARGO"))
        .args(["metadata", "--format-version", "1", "--no-deps", "--offline", "--manifest-path"])
        .arg(concat!(env!("CARGO_MANIFEST_DIR"), "/../Cargo.toml"))
        .output()
        .expect("cargo metadata runs");
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let metadata: Value = serde_json::from_slice(&out.stdout).unwrap();
    let packages = metadata["packages"].as_array().unwrap();
    let members: BTreeSet<&str> = packages.iter().map(|p| p["name"].as_str().unwrap()).collect();
    let mut reached = BTreeSet::new();
    let mut todo = vec![package.to_string()];
    while let Some(name) = todo.pop() {
        let p = packages.iter().find(|p| p["name"] == name.as_str()).unwrap();
        for dep in p["dependencies"].as_array().unwrap() {
            let dep_name = dep["name"].as_str().unwrap();
            // Every kind counts, dev and build too: nothing of the runtime may be compiled in.
            if members.contains(dep_name) && reached.insert(dep_name.to_string()) {
                todo.push(dep_name.to_string());
            }
        }
    }
    reached
}

#[test]
fn the_service_does_not_depend_on_the_workflow_runtime() {
    let reached = members_reached("tracegate-share");
    assert!(!reached.contains("tracegate"), "tracegate-share reaches the runtime: {reached:?}");
    assert!(!reached.contains("tracegate-desktop"), "{reached:?}");
    assert_eq!(reached, BTreeSet::from(["tracegate-types".to_string()]));
    // And the shared types stand alone.
    assert!(members_reached("tracegate-types").is_empty());
}

#[test]
fn the_service_offers_no_way_to_run_anything_and_keeps_away_from_workspaces() {
    let dir = std::env::temp_dir().join(format!("tracegate-share-{}", std::process::id()));
    let mut child = Command::new(env!("CARGO_BIN_EXE_tracegate-share"))
        .args(["--addr", "127.0.0.1:0", "--data-dir"])
        .arg(&dir)
        .env("NO_COLOR", "1")
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
    let until = Instant::now() + Duration::from_secs(20);
    let base = loop {
        assert!(Instant::now() < until, "the service did not start");
        let line = lines.next().expect("the service logs where it listens").unwrap();
        if let Some(at) = line.find("http://") {
            break line[at..].split(|c: char| c == ',' || c.is_whitespace()).next().unwrap().to_string();
        }
    };
    let agent: ureq::Agent = ureq::Agent::config_builder().http_status_as_error(false).build().into();
    let health: Value = agent.get(format!("{base}/api/health")).call().unwrap().body_mut().read_json().unwrap();
    assert_eq!(health["role"], "share");
    for (method, path) in [
        ("POST", "/api/items"),
        ("POST", "/api/processes"),
        ("POST", "/api/jobs/claim"),
        ("POST", "/api/messages"),
        ("POST", "/mcp"),
        ("GET", "/api/jobs"),
    ] {
        let status = match method {
            "GET" => agent.get(format!("{base}{path}")).call(),
            _ => agent.post(format!("{base}{path}")).send_json(serde_json::json!({})),
        }
        .unwrap()
        .status()
        .as_u16();
        assert!(matches!(status, 404 | 405), "{method} {path} answered {status}");
    }
    let _ = child.kill();
    let _ = child.wait();

    // It refuses to use a desktop's workspace as its own data.
    let workspace = dir.join("ws");
    std::fs::create_dir_all(&workspace).unwrap();
    std::fs::write(workspace.join("workspace.json"), "{}").unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_tracegate-share"))
        .args(["--addr", "127.0.0.1:0", "--data-dir"])
        .arg(&workspace)
        .output()
        .unwrap();
    assert!(!out.status.success());
    let _ = std::fs::remove_dir_all(&dir);
}
