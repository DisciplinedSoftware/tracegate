//! An external request outlives the server and a wait far longer than any command may run,
//! without a worker, and is driven through REST and MCP interchangeably.
//!
//! This file holds a single test: it moves the clock of its whole process on.

use std::path::Path;
use std::sync::Arc;

use serde_json::{Value, json};
use tracegate::db::App;
use tracegate::http::{HttpOptions, router};

const TOKEN: &str = "a-test-token-of-this-run-0123456789";

/// A server on a free local port, for as long as it is kept.
struct Server {
    runtime: tokio::runtime::Runtime,
    base: String,
}

impl Server {
    fn start(app: Arc<App>) -> Server {
        let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();
        let listener = runtime.block_on(tokio::net::TcpListener::bind("127.0.0.1:0")).unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let app_router = router(app, HttpOptions { static_dir: None, token: TOKEN.into(), mounted: vec![] });
        runtime.spawn(async move { axum::serve(listener, app_router).await });
        Server { runtime, base }
    }

    fn stop(self) {
        self.runtime.shutdown_timeout(std::time::Duration::from_secs(5));
    }

    fn rest(&self, method: &str, path: &str, body: Value) -> Value {
        let url = format!("{}/api{path}", self.base);
        let mut response = match method {
            "GET" => ureq::get(&url).header("authorization", format!("Bearer {TOKEN}")).call(),
            _ => ureq::post(&url).header("authorization", format!("Bearer {TOKEN}")).send_json(body),
        }
        .unwrap_or_else(|e| panic!("{method} {path}: {e}"));
        response.body_mut().read_json().unwrap()
    }
}

/// A client of the MCP endpoint (streamable HTTP), with its session.
struct Mcp {
    url: String,
    session: String,
    next: u64,
}

fn mcp_post(url: &str, session: Option<&str>, body: Value) -> (Option<String>, Option<Value>) {
    let mut request = ureq::post(url)
        .header("Accept", "application/json, text/event-stream")
        .header("Content-Type", "application/json")
        .header("authorization", format!("Bearer {TOKEN}"));
    if let Some(s) = session {
        request = request.header("Mcp-Session-Id", s);
    }
    let mut response = request.send(body.to_string()).unwrap_or_else(|e| panic!("MCP {body}: {e}"));
    let session = response.headers().get("mcp-session-id").and_then(|v| v.to_str().ok()).map(str::to_string);
    let text = response.body_mut().read_to_string().unwrap();
    // A JSON body, or server-sent events whose data lines carry the JSON-RPC message.
    let message = serde_json::from_str::<Value>(&text).ok().or_else(|| {
        text.lines()
            .filter_map(|l| l.strip_prefix("data:"))
            .filter_map(|d| serde_json::from_str::<Value>(d.trim()).ok())
            .find(|m| m.get("id").is_some())
    });
    (session, message)
}

impl Mcp {
    fn connect(server: &Server) -> Mcp {
        let url = format!("{}/mcp", server.base);
        let (session, answer) = mcp_post(
            &url,
            None,
            json!({ "jsonrpc": "2.0", "id": 0, "method": "initialize", "params": {
                "protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": { "name": "test", "version": "0" } } }),
        );
        assert_eq!(answer.unwrap()["result"]["serverInfo"]["name"], "tracegate");
        let session = session.expect("an MCP session id");
        mcp_post(&url, Some(&session), json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }));
        Mcp { url, session, next: 1 }
    }

    fn call(&mut self, tool: &str, arguments: Value) -> Value {
        self.next += 1;
        let (_, answer) = mcp_post(
            &self.url,
            Some(&self.session),
            json!({ "jsonrpc": "2.0", "id": self.next, "method": "tools/call", "params": { "name": tool, "arguments": arguments } }),
        );
        let result = answer.unwrap()["result"].clone();
        assert_ne!(result["isError"], true, "{tool}: {result}");
        result["structuredContent"].clone()
    }
}

const PROCESS: &str = r#"
name: Overnight
nodes:
  - { id: start, kind: "bpmn:startEvent" }
  - { id: split, kind: "bpmn:parallelGateway" }
  - id: batch
    kind: "bpmn:task"
    name: Overnight batch
    data:
      external:
        type: batch
        input: { suite: suite }
        result: { version: 1, outcomes: { proven: {}, unproven: {} } }
  - { id: local, kind: "bpmn:task", name: Local check, run: { command: "true", timeout: 1m } }
  - { id: join, kind: "bpmn:parallelGateway" }
  - { id: end, kind: "bpmn:endEvent" }
edges:
  - { from: start, to: split }
  - { from: split, to: batch }
  - { from: split, to: local }
  - { from: batch, to: join }
  - { from: local, to: join }
  - { from: join, to: end }
"#;

fn open(dir: &Path) -> Arc<App> {
    Arc::new(App::open(dir).unwrap())
}

#[test]
fn an_external_request_survives_a_restart_and_a_long_wait_without_a_worker() {
    let dir = std::env::temp_dir().join(format!("tracegate-ext-{}", uuid::Uuid::new_v4().simple()));
    let (item_id, request) = {
        let app = open(&dir);
        let server = Server::start(app.clone());
        let p = server.rest("POST", "/processes", json!({ "source": PROCESS }));
        let item =
            server.rest("POST", "/items", json!({ "process_id": p["id"], "name": "night-1", "variables": { "suite": "full" } }));
        let item_id = item["id"].as_str().unwrap().to_string();
        // The responder takes it over MCP and acknowledges over REST.
        let mut mcp = Mcp::connect(&server);
        let request = mcp.call("external_claim", json!({ "owner": "scheduler", "types": ["batch"] }))["request"].clone();
        assert_eq!(request["input"], json!({ "suite": "full" }));
        let ack = server.rest(
            "POST",
            &format!("/external-requests/{}/acknowledge", request["id"].as_str().unwrap()),
            json!({ "token": request["token"], "external_run_id": "nightly-4411" }),
        );
        assert_eq!(ack["request"]["status"], "running");
        // The local command runs and ends as usual; the request does not hold a worker meanwhile.
        let job = app
            .run("job_claim", json!({ "worker": "w", "capabilities": ["result_contract", "protected"] }), "cli")
            .unwrap()["job"]
            .clone();
        app.run("job_complete", json!({ "job_id": job["id"], "token": job["token"], "exit_code": 0 }), "cli").unwrap();
        let workers = server.rest("GET", "/workers", json!({}));
        assert!(
            workers["workers"].as_array().unwrap().iter().all(|w| w["jobs"].as_array().is_none_or(|j| j.is_empty())),
            "{workers}"
        );
        server.stop();
        (item_id, request)
    };

    // Three days later — far past any lease and the default command time limit — on a new server.
    tracegate::db::advance_clock_for_tests(3.0 * 24.0 * 3600.0);
    assert!(tracegate::db::clock() - chrono::Utc::now() > chrono::Duration::days(2), "the clock moved on");
    let app = open(&dir);
    for _ in 0..3 {
        app.tick().unwrap();
    }
    let server = Server::start(app.clone());
    let found =
        server.rest("GET", &format!("/external-requests?operation_id={}", request["operation_id"].as_str().unwrap()), json!({}));
    let kept = &found["requests"][0];
    assert_eq!(kept["status"], "running");
    assert_eq!(kept["external_run_id"], "nightly-4411");
    assert_eq!(kept["owner"], "scheduler");
    let item = server.rest("GET", &format!("/items/{item_id}"), json!({}));
    assert_eq!(item["status"], "in_progress");
    let names: Vec<&str> =
        item["tracking"]["current"].as_array().unwrap().iter().map(|v| v["node_id"].as_str().unwrap()).collect();
    assert!(names.contains(&"batch"), "{names:?}");
    assert!(app.run("job_claim", json!({ "worker": "w2" }), "cli").unwrap()["job"].is_null());
    let jobs = server.rest("GET", &format!("/jobs?item_id={item_id}"), json!({}));
    assert!(jobs["jobs"].as_array().unwrap().iter().all(|j| j["status"] == "succeeded"), "{jobs}");

    // The result comes in over MCP; replayed over REST it gets the same receipt.
    let mut mcp = Mcp::connect(&server);
    let submit = json!({ "request_id": request["id"], "token": request["token"], "operation_id": request["operation_id"],
        "result": { "tracegate_result": 1, "operation_id": request["operation_id"], "outcome": "unproven", "data": { "failures": 2 } } });
    let answer = mcp.call("external_submit", submit.clone());
    assert_eq!(answer["accepted"], true, "{answer}");
    let replay = server.rest("POST", &format!("/external-requests/{}/submit", request["id"].as_str().unwrap()), submit);
    assert_eq!(replay["duplicate"], true);
    assert_eq!(replay["request"], answer["request"]);
    let item = server.rest("GET", &format!("/items/{item_id}"), json!({}));
    assert_eq!(item["status"], "completed");
    assert_eq!(item["variables"]["batch"]["outcome"], "unproven");
    assert_eq!(item["variables"]["batch"]["data"]["failures"], 2);
    server.stop();
    drop(app);
    let _ = std::fs::remove_dir_all(&dir);
}
