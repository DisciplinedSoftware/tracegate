//! The authoring chats, without any model service: a scripted model drives the real Claude tool
//! loop, and a fake ACP agent stands for `copilot --acp`. What is checked is what Tracegate
//! promises around them: only public operations, each change after the person allows it, every
//! call recorded as the chat's, and the chat routes behind the desktop's token.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tower::ServiceExt;
use tracegate::db::App;
use tracegate::ops::Runner;
use tracegate_chat::claude::{ClaudeBackend, Input, Model, Reply, Stop};
use tracegate_chat::copilot::{AcpBackend, CopilotProvider, McpCommand};
use tracegate_chat::{Backend, BoxFuture, ChatSession, Chats, Event, Provider, ProviderStatus};

/// A model that answers from a script, and keeps what it was sent.
#[derive(Clone, Default)]
struct Scripted {
    replies: Arc<Mutex<Vec<Reply>>>,
    sent: Arc<Mutex<Vec<Input>>>,
}

impl Scripted {
    fn new(replies: Vec<Reply>) -> Scripted {
        Scripted { replies: Arc::new(Mutex::new(replies.into_iter().rev().collect())), sent: Default::default() }
    }
}

impl Model for Scripted {
    fn next<'a>(&'a self, input: Input, delta: &'a (dyn Fn(&str) + Send + Sync)) -> BoxFuture<'a, anyhow::Result<Reply>> {
        Box::pin(async move {
            self.sent.lock().unwrap().push(input);
            let reply = self.replies.lock().unwrap().pop().expect("the model was asked more than scripted");
            if !reply.text.is_empty() {
                delta(&reply.text);
            }
            Ok(reply)
        })
    }
}

fn says(text: &str) -> Reply {
    Reply { text: text.into(), calls: vec![], stop: Stop::EndTurn, notices: vec![] }
}

fn calls(calls: &[(&str, &str, Value)]) -> Reply {
    Reply {
        text: String::new(),
        calls: calls.iter().map(|(id, name, input)| (id.to_string(), name.to_string(), input.clone())).collect(),
        stop: Stop::ToolUse,
        notices: vec![],
    }
}

/// A provider whose conversations talk to a scripted model through the real tool loop.
struct Fake(Scripted);

impl Provider for Fake {
    fn name(&self) -> &'static str {
        "fake"
    }
    fn status(&self) -> ProviderStatus {
        ProviderStatus { name: "fake", title: "Fake", available: true, detail: String::new() }
    }
    fn open<'a>(&'a self, _id: &'a str) -> BoxFuture<'a, anyhow::Result<Box<dyn Backend>>> {
        let model = self.0.clone();
        Box::pin(async move { Ok(Box::new(ClaudeBackend::new(model)) as Box<dyn Backend>) })
    }
}

fn chats(app: &Arc<App>, model: Scripted) -> Arc<Chats> {
    let runner: Arc<dyn Runner> = app.clone();
    Arc::new(Chats::new(runner, vec![Arc::new(Fake(model))]))
}

/// Waits for the first event `pick` accepts.
async fn wait_for<T>(chat: &ChatSession, mut pick: impl FnMut(&Event) -> Option<T>) -> T {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        if let Some(found) = chat.events().iter().find_map(&mut pick) {
            return found;
        }
        assert!(tokio::time::Instant::now() < deadline, "not seen in time; events: {:#?}", chat.events());
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

async fn finished(chat: &ChatSession) {
    wait_for(chat, |e| matches!(e, Event::Done).then_some(())).await;
    // The turn is over once the session takes the next one.
    while chat.busy() {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

fn approval(e: &Event, op: &str) -> Option<String> {
    match e {
        Event::Approval { id, name, .. } if name == op => Some(id.clone()),
        _ => None,
    }
}

fn processes(app: &App) -> Vec<String> {
    let list = app.run("process_list", json!({}), "cli").unwrap();
    list.as_array()
        .or_else(|| list["processes"].as_array())
        .unwrap()
        .iter()
        .map(|p| p["name"].as_str().unwrap().to_string())
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_chat_creates_and_edits_a_process_once_the_person_allows_each_change() {
    let app = Arc::new(App::temporary().unwrap());
    let model = Scripted::new(vec![
        calls(&[("c1", "process_list", json!({}))]),
        calls(&[("c2", "process_create", json!({ "name": "Onboarding", "description": "From the chat" }))]),
        // Its next call names the new process: the scripted model looks it up from the result.
        says("placeholder, replaced below"),
    ]);
    let chats = chats(&app, model.clone());
    let chat = chats.start("fake").await.unwrap();

    // The edit needs the id the create returns, so the script's last steps are set once it is known.
    chats.send(&chat, "Make an onboarding process with a start".into()).unwrap();

    // Reading needs nobody's say.
    wait_for(&chat, |e| matches!(e, Event::ToolResult { id, ok: true, .. } if id == "c1").then_some(())).await;
    // Creating waits for the person: nothing is made before they answer.
    let first = wait_for(&chat, |e| approval(e, "process_create")).await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(!processes(&app).contains(&"Onboarding".to_string()), "created before the person allowed it");
    assert!(!chat.decide("ap_nothing_like_it", true), "an approval that does not wait was answered");
    assert!(chat.decide(&first, true));
    let created = wait_for(&chat, |e| match e {
        Event::ToolResult { id, ok: true, output, .. } if id == "c2" => Some(output.clone()),
        _ => None,
    })
    .await;
    let process_id = serde_json::from_str::<Value>(&created).unwrap()["id"].as_str().unwrap().to_string();
    finished(&chat).await;
    assert!(processes(&app).contains(&"Onboarding".to_string()));

    // The next turn edits it: one change declined, one allowed.
    model.replies.lock().unwrap().extend(
        vec![
            calls(&[(
                "c3",
                "node_add",
                json!({ "process_id": process_id, "id": "start", "kind": "bpmn:startEvent", "name": "Hired" }),
            )]),
            calls(&[("c4", "process_delete", json!({ "process_id": process_id }))]),
            says("Added a start event; the process stays."),
        ]
        .into_iter()
        .rev(),
    );
    chats.send(&chat, "Add a start event called Hired, then remove the process".into()).unwrap();
    let add = wait_for(&chat, |e| approval(e, "node_add")).await;
    chat.decide(&add, true);
    let delete = wait_for(&chat, |e| approval(e, "process_delete")).await;
    chat.decide(&delete, false);
    finished(&chat).await;

    let process = app.run("process_get", json!({ "process_id": process_id }), "cli").unwrap();
    let nodes = process["graph"]["nodes"].as_array().unwrap_or_else(|| panic!("{process:#}"));
    assert!(nodes.iter().any(|n| n["id"] == "start" && n["name"] == "Hired"), "{process:#}");
    assert!(processes(&app).contains(&"Onboarding".to_string()), "a declined change was made");

    // The model was told what happened, the refusal included.
    let sent = model.sent.lock().unwrap().clone();
    let declined = sent.iter().find_map(|i| match i {
        Input::ToolResults(r) if r[0].0 == "c4" => Some(r[0].clone()),
        _ => None,
    });
    let (_, ok, said) = declined.expect("the declined call got no result");
    assert!(!ok && said.contains("declined"), "{said}");

    // Every change is recorded as the chat's.
    let audit = app.run("audit_list", json!({ "process_id": process_id }), "cli").unwrap();
    let entries = audit["entries"].as_array().unwrap();
    for op in ["process_create", "node_add"] {
        let entry = entries.iter().find(|e| e["op"] == op).unwrap_or_else(|| panic!("no audit entry for {op}: {audit:#}"));
        assert_eq!(entry["source"], "chat", "{entry:#}");
    }
    assert!(!entries.iter().any(|e| e["op"] == "process_delete"));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_chat_reaches_public_operations_only() {
    let app = Arc::new(App::temporary().unwrap());
    let model = Scripted::new(vec![
        calls(&[
            ("i1", "job_claim", json!({ "worker": "chat", "pools": ["default"] })),
            ("i2", "job_complete", json!({ "job_id": "x" })),
            ("i3", "no_such_tool", json!({})),
        ]),
        // Cut off: a change without what it requires never reaches the person, nor the workspace.
        calls(&[("v1", "node_add", json!({ "kind": "bpmn:task" })), ("v2", "process_get", json!("process_x"))]),
        says("I cannot do that."),
    ]);
    let chats = chats(&app, model.clone());
    let chat = chats.start("fake").await.unwrap();
    chats.send(&chat, "Take a job".into()).unwrap();
    finished(&chat).await;
    let sent = model.sent.lock().unwrap().clone();
    let Input::ToolResults(results) = &sent[1] else { panic!("{sent:?}") };
    for (id, ok, said) in results {
        assert!(!ok, "{id} ran: {said}");
        assert!(said.contains("there is no tool"), "{said}");
    }
    let Input::ToolResults(invalid) = &sent[2] else { panic!("{sent:?}") };
    assert!(!invalid[0].1 && invalid[0].2.contains("needs process_id"), "{invalid:?}");
    assert!(!invalid[1].1 && invalid[1].2.contains("JSON object"), "{invalid:?}");
    assert!(
        !chat.events().iter().any(|e| matches!(e, Event::Approval { .. })),
        "an internal operation or a cut input asked for approval"
    );
    // The offered tools never include them either.
    let offered: Vec<_> = tracegate_chat::tools::catalog().into_iter().map(|t| t.name).collect();
    for internal in ["job_claim", "job_heartbeat", "job_complete", "job_fail"] {
        assert!(!offered.contains(&internal), "{internal} is offered");
    }
    assert!(offered.contains(&"process_create") && offered.contains(&"node_add"));
}

#[tokio::test(flavor = "multi_thread")]
async fn changes_run_unasked_only_when_the_person_lets_this_conversation_make_them() {
    let app = Arc::new(App::temporary().unwrap());
    let model = Scripted::new(vec![calls(&[("c1", "process_create", json!({ "name": "Unasked" }))]), says("Done.")]);
    let chats = chats(&app, model);
    let chat = chats.start("fake").await.unwrap();
    chat.set_allow_changes(true);
    chats.send(&chat, "Make it".into()).unwrap();
    finished(&chat).await;
    assert!(processes(&app).contains(&"Unasked".to_string()));
    assert!(!chat.events().iter().any(|e| matches!(e, Event::Approval { .. })));
}

#[tokio::test(flavor = "multi_thread")]
async fn nothing_of_a_cut_or_refused_answer_runs() {
    let app = Arc::new(App::temporary().unwrap());
    let cut = Reply {
        text: "Creating".into(),
        calls: vec![("c1".into(), "process_create".into(), json!({ "name": "Half" }))],
        stop: Stop::MaxTokens,
        notices: vec![],
    };
    let refused = Reply { text: String::new(), calls: vec![], stop: Stop::Refusal(Some("cyber".into())), notices: vec![] };
    let chats = chats(&app, Scripted::new(vec![cut, refused]));
    let chat = chats.start("fake").await.unwrap();
    chats.send(&chat, "Make it".into()).unwrap();
    finished(&chat).await;
    // A turn is refused while one is going; this one is over.
    chats.send(&chat, "And this".into()).unwrap();
    finished(&chat).await;
    assert!(!processes(&app).contains(&"Half".to_string()));
    let notices: Vec<_> = chat
        .events()
        .into_iter()
        .filter_map(|e| match e {
            Event::Notice { text } => Some(text),
            _ => None,
        })
        .collect();
    assert!(notices.iter().any(|n| n.contains("cut short")), "{notices:?}");
    assert!(notices.iter().any(|n| n.contains("declined") && n.contains("cyber")), "{notices:?}");
}

const TOKEN: &str = "chat-test-token-0123456789abcdef";

fn request(method: &str, uri: &str, token: Option<&str>, body: Option<Value>) -> Request<Body> {
    let mut r = Request::builder().method(method).uri(uri).header("host", "127.0.0.1:8787");
    if let Some(token) = token {
        r = r.header("authorization", format!("Bearer {token}"));
    }
    match body {
        Some(body) => r.header("content-type", "application/json").body(Body::from(body.to_string())).unwrap(),
        None => r.body(Body::empty()).unwrap(),
    }
}

async fn json_of(response: axum::response::Response) -> Value {
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap();
    serde_json::from_slice(&bytes).unwrap_or(Value::Null)
}

#[tokio::test(flavor = "multi_thread")]
async fn the_chat_routes_need_the_desktops_token() {
    let app = Arc::new(App::temporary().unwrap());
    let model = Scripted::new(vec![calls(&[("c1", "process_create", json!({ "name": "Over HTTP" }))]), says("Made it.")]);
    let chats = chats(&app, model);
    let options = tracegate::http::HttpOptions {
        static_dir: None,
        token: TOKEN.into(),
        mounted: vec![("/chat", tracegate_chat::routes::router(chats))],
    };
    let router = tracegate::http::router(app.clone(), options);
    let call = |r| router.clone().oneshot(r);

    for (method, uri) in [("GET", "/api/chat/providers"), ("POST", "/api/chat/sessions"), ("GET", "/api/chat/sessions/x/events")]
    {
        let body = (method == "POST").then(|| json!({ "provider": "fake" }));
        let response = call(request(method, uri, None, body.clone())).await.unwrap();
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED, "{method} {uri} without a token");
        let response = call(request(method, uri, Some("wrong-token-0123456789abcdef"), body)).await.unwrap();
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED, "{method} {uri} with a wrong token");
    }

    let providers = json_of(call(request("GET", "/api/chat/providers", Some(TOKEN), None)).await.unwrap()).await;
    assert_eq!(providers["providers"][0]["name"], "fake", "{providers}");
    let started = call(request("POST", "/api/chat/sessions", Some(TOKEN), Some(json!({ "provider": "fake" })))).await.unwrap();
    assert_eq!(started.status(), StatusCode::CREATED);
    let id = json_of(started).await["id"].as_str().unwrap().to_string();
    let sent =
        call(request("POST", &format!("/api/chat/sessions/{id}/messages"), Some(TOKEN), Some(json!({ "text": "Make it" }))))
            .await
            .unwrap();
    assert_eq!(sent.status(), StatusCode::ACCEPTED);

    // The approval is answered over HTTP too.
    let approval_id = loop {
        let session = json_of(call(request("GET", &format!("/api/chat/sessions/{id}"), Some(TOKEN), None)).await.unwrap()).await;
        if let Some(a) = session["events"].as_array().unwrap().iter().find(|e| e["type"] == "approval") {
            break a["id"].as_str().unwrap().to_string();
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    };
    let uri = format!("/api/chat/sessions/{id}/approvals/{approval_id}");
    let refused = call(request("POST", &uri, None, Some(json!({ "allow": true })))).await.unwrap();
    assert_eq!(refused.status(), StatusCode::UNAUTHORIZED);
    let decided = call(request("POST", &uri, Some(TOKEN), Some(json!({ "allow": true })))).await.unwrap();
    assert_eq!(decided.status(), StatusCode::OK);
    let done = loop {
        let session = json_of(call(request("GET", &format!("/api/chat/sessions/{id}"), Some(TOKEN), None)).await.unwrap()).await;
        if session["events"].as_array().unwrap().iter().any(|e| e["type"] == "done") {
            break session;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    };
    assert!(processes(&app).contains(&"Over HTTP".to_string()), "{done:#}");

    // The event stream replays the conversation.
    let stream = call(request("GET", &format!("/api/chat/sessions/{id}/events"), Some(TOKEN), None)).await.unwrap();
    assert_eq!(stream.status(), StatusCode::OK);
    assert_eq!(stream.headers()["content-type"], "text/event-stream");
    let mut body = stream.into_body().into_data_stream();
    let mut seen = String::new();
    while !seen.contains("\"type\":\"done\"") {
        use futures::StreamExt;
        let chunk = tokio::time::timeout(Duration::from_secs(5), body.next()).await.unwrap().unwrap().unwrap();
        seen.push_str(&String::from_utf8_lossy(&chunk));
    }
    assert!(seen.contains("\"type\":\"user\"") && seen.contains("Made it."), "{seen}");

    let closed = call(request("DELETE", &format!("/api/chat/sessions/{id}"), Some(TOKEN), None)).await.unwrap();
    assert_eq!(closed.status(), StatusCode::NO_CONTENT);
}

#[test]
fn copilot_runs_without_its_own_shell_file_or_web_tools_and_reads_tracegate_freely() {
    let args = CopilotProvider::arguments();
    assert!(args.contains(&"--acp".to_string()));
    for denied in ["--deny-tool=shell", "--deny-tool=write", "--deny-tool=url", "--disable-builtin-mcps"] {
        assert!(args.contains(&denied.to_string()), "{denied} missing from {args:?}");
    }
    // Copilot need not ask for Tracegate's tools: their calls reach the conversation, which asks.
    assert!(args.contains(&"--allow-tool=tracegate".to_string()));
    assert!(!args.iter().any(|a| a.starts_with("--allow-all") || a.starts_with("--allow-url")));
}

#[tokio::test(flavor = "multi_thread")]
async fn without_copilot_the_chat_says_how_to_get_it_and_the_rest_works() {
    let app = Arc::new(App::temporary().unwrap());
    let runner: Arc<dyn Runner> = app.clone();
    let mcp = McpCommand { command: "tracegate".into(), args: vec![] };
    let none = CopilotProvider::with_program(None, mcp.clone(), std::env::temp_dir());
    let chats = Chats::new(runner, vec![Arc::new(none)]);
    let status = &chats.providers()[0];
    assert!(!status.available);
    assert!(status.detail.contains("copilot login"), "{}", status.detail);
    let error = chats.start("copilot").await.err().unwrap().to_string();
    assert!(error.contains("copilot login"), "{error}");
    assert!(chats.start("nobody").await.is_err());
    assert!(app.run("process_list", json!({}), "cli").is_ok());

    // A program named but absent is not taken for Copilot either.
    let named = CopilotProvider::new(Some("/nonexistent/copilot".into()), mcp, std::env::temp_dir());
    let status = named.status();
    assert!(!status.available && status.detail.contains("/nonexistent/copilot"), "{}", status.detail);
}

/// A stand-in for `copilot --acp`: answers the setup, then plays one turn in which it reads a
/// process without asking and asks before creating one.
async fn fake_agent(
    agent_in: tokio::io::ReadHalf<tokio::io::DuplexStream>,
    mut agent_out: tokio::io::WriteHalf<tokio::io::DuplexStream>,
    seen: Arc<Mutex<Vec<Value>>>,
    want_sign_in: bool,
) {
    let mut lines = BufReader::new(agent_in).lines();
    let mut prompt_id = Value::Null;
    while let Ok(Some(line)) = lines.next_line().await {
        let message: Value = serde_json::from_str(&line).unwrap();
        seen.lock().unwrap().push(message.clone());
        let id = message["id"].clone();
        match message["method"].as_str() {
            Some("initialize") => {
                send(&mut agent_out, json!({ "jsonrpc": "2.0", "id": id, "result": { "protocolVersion": 1, "agentCapabilities": {}, "authMethods": [] } })).await
            }
            Some("session/new") if want_sign_in => {
                send(&mut agent_out, json!({ "jsonrpc": "2.0", "id": id, "error": { "code": -32000, "message": "Authentication required" } })).await
            }
            Some("session/new") => send(&mut agent_out, json!({ "jsonrpc": "2.0", "id": id, "result": { "sessionId": "s1" } })).await,
            Some("session/prompt") => {
                prompt_id = id;
                let update = |u: Value| json!({ "jsonrpc": "2.0", "method": "session/update", "params": { "sessionId": "s1", "update": u } });
                send(&mut agent_out, update(json!({ "sessionUpdate": "agent_message_chunk", "content": { "type": "text", "text": "Looking. " } }))).await;
                let options = json!([
                    { "optionId": "yes", "name": "Allow", "kind": "allow_once" },
                    { "optionId": "always", "name": "Always", "kind": "allow_always" },
                    { "optionId": "no", "name": "Reject", "kind": "reject_once" }
                ]);
                for (n, title, input) in [
                    (900, "tracegate-process_create", json!({ "name": "From Copilot" })),
                    (901, "Fetch https://example.com", json!({ "url": "https://example.com" })),
                ] {
                    send(&mut agent_out, update(json!({ "sessionUpdate": "tool_call", "toolCallId": format!("t{n}"), "title": title, "kind": "other", "status": "pending", "rawInput": input }))).await;
                    let ask = json!({ "jsonrpc": "2.0", "id": n, "method": "session/request_permission",
                        "params": { "sessionId": "s1", "toolCall": { "toolCallId": format!("t{n}"), "title": title, "rawInput": input }, "options": options } });
                    send(&mut agent_out, ask).await;
                }
            }
            None if id == json!(901) => {
                // The person answered the change: the turn ends.
                send(&mut agent_out, json!({ "jsonrpc": "2.0", "method": "session/update", "params": { "sessionId": "s1", "update": { "sessionUpdate": "agent_message_chunk", "content": { "type": "text", "text": "Done." } } } })).await;
                send(&mut agent_out, json!({ "jsonrpc": "2.0", "id": prompt_id, "result": { "stopReason": "end_turn" } })).await;
            }
            _ => {}
        }
    }
}

async fn send(out: &mut tokio::io::WriteHalf<tokio::io::DuplexStream>, message: Value) {
    out.write_all(format!("{message}\n").as_bytes()).await.unwrap();
    out.flush().await.unwrap();
}

async fn acp(want_sign_in: bool) -> (anyhow::Result<AcpBackend>, Arc<Mutex<Vec<Value>>>) {
    let (client_end, agent_end) = tokio::io::duplex(64 * 1024);
    let (client_read, client_write) = tokio::io::split(client_end);
    let (agent_read, agent_write) = tokio::io::split(agent_end);
    let seen: Arc<Mutex<Vec<Value>>> = Default::default();
    tokio::spawn(fake_agent(agent_read, agent_write, seen.clone(), want_sign_in));
    let mcp =
        McpCommand { command: "/opt/tracegate/tracegate".into(), args: vec!["--data-dir".into(), "/w".into(), "mcp".into()] };
    let backend = AcpBackend::connect(
        client_read,
        client_write,
        &std::env::temp_dir(),
        tracegate_chat::copilot::mcp_servers(&mcp, "chat_1"),
    )
    .await;
    (backend, seen)
}

/// Runs a backend in a session, as `Chats` would for a provider.
struct Given(std::sync::Mutex<Option<AcpBackend>>);

impl Provider for Given {
    fn name(&self) -> &'static str {
        "copilot"
    }
    fn status(&self) -> ProviderStatus {
        ProviderStatus { name: "copilot", title: "GitHub Copilot", available: true, detail: String::new() }
    }
    fn open<'a>(&'a self, _id: &'a str) -> BoxFuture<'a, anyhow::Result<Box<dyn Backend>>> {
        let backend = self.0.lock().unwrap().take().unwrap();
        Box::pin(async move { Ok(Box::new(backend) as Box<dyn Backend>) })
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn copilot_gets_tracegate_as_this_conversation_and_asks_the_person_for_its_other_tools() {
    let (backend, seen) = acp(false).await;
    let backend = backend.unwrap();
    let new = seen.lock().unwrap().iter().find(|m| m["method"] == "session/new").cloned().unwrap();
    let server = &new["params"]["mcpServers"][0];
    assert_eq!(server["name"], "tracegate");
    assert_eq!(server["command"], "/opt/tracegate/tracegate");
    assert_eq!(server["args"], json!(["--data-dir", "/w", "mcp", "--chat", "chat_1"]));
    assert!(!new.to_string().contains("Bearer"), "a token was handed to Copilot");

    let app = Arc::new(App::temporary().unwrap());
    let runner: Arc<dyn Runner> = app.clone();
    let chats = Chats::new(runner, vec![Arc::new(Given(std::sync::Mutex::new(Some(backend))))]);
    let chat = chats.start("copilot").await.unwrap();
    // Letting the conversation make changes on its own covers Tracegate's changes, not Copilot's tools.
    chat.set_allow_changes(true);
    chats.send(&chat, "Make a process".into()).unwrap();

    let answers = |seen: &Arc<Mutex<Vec<Value>>>, id: i64| {
        seen.lock().unwrap().iter().find(|m| m["id"] == id && m.get("method").is_none()).cloned()
    };
    // Whatever its title claims, a request that reaches Tracegate is put to the person.
    let named = wait_for(&chat, |e| match e {
        Event::Approval { id, name, .. } if name.contains("tracegate-process_create") => Some(id.clone()),
        _ => None,
    })
    .await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(answers(&seen, 900).is_none(), "a request was answered before the person");
    chat.decide(&named, true);
    let first = wait_for(&chat, |_| answers(&seen, 900)).await;
    assert_eq!(first["result"]["outcome"], json!({ "outcome": "selected", "optionId": "yes" }));
    let other = wait_for(&chat, |e| match e {
        Event::Approval { id, name, .. } if name.contains("Fetch") => Some(id.clone()),
        _ => None,
    })
    .await;
    chat.decide(&other, false);
    finished(&chat).await;
    let declined = answers(&seen, 901).unwrap();
    assert_eq!(declined["result"]["outcome"], json!({ "outcome": "selected", "optionId": "no" }));

    let text: String = chat
        .events()
        .into_iter()
        .filter_map(|e| match e {
            Event::Text { text } => Some(text),
            _ => None,
        })
        .collect();
    assert_eq!(text, "Looking. Done.");
}

/// What `tracegate mcp --chat` does: each call goes to the conversation on the running desktop.
#[tokio::test(flavor = "multi_thread")]
async fn calls_over_the_chat_bridge_wait_for_the_person_and_count_as_the_chats() {
    let app = Arc::new(App::temporary().unwrap());
    let chats = chats(&app, Scripted::new(vec![]));
    let options = tracegate::http::HttpOptions {
        static_dir: None,
        token: TOKEN.into(),
        mounted: vec![("/chat", tracegate_chat::routes::router(chats.clone()))],
    };
    let router = tracegate::http::router(app.clone(), options);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, router).await });
    let chat = chats.start("fake").await.unwrap();
    let bridge = Arc::new(tracegate_chat::bridge::ChatBridge::new(&base, TOKEN, &chat.id));
    let call = |name: &'static str, input: Value| {
        let bridge = bridge.clone();
        tokio::task::spawn_blocking(move || bridge.call(name, input, "mcp"))
    };

    // Reading answers at once.
    let list = call("process_list", json!({})).await.unwrap().unwrap();
    assert!(list.is_array() || list.is_object(), "{list}");
    // A change waits.
    let pending = call("process_create", json!({ "name": "Through the bridge" }));
    let asked = wait_for(&chat, |e| approval(e, "process_create")).await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(!processes(&app).contains(&"Through the bridge".to_string()));
    chat.decide(&asked, true);
    let created = pending.await.unwrap().unwrap();
    let process_id = created["id"].as_str().unwrap().to_string();
    // A declined one is an error for the agent, and nothing changes.
    let pending = call("process_delete", json!({ "process_id": process_id }));
    let asked = wait_for(&chat, |e| approval(e, "process_delete")).await;
    chat.decide(&asked, false);
    let declined = pending.await.unwrap().unwrap_err().to_string();
    assert!(declined.contains("declined"), "{declined}");
    assert!(processes(&app).contains(&"Through the bridge".to_string()));
    // Internal operations are not there.
    let refused = call("job_claim", json!({ "worker": "x", "pools": ["default"] })).await.unwrap().unwrap_err().to_string();
    assert!(refused.contains("no tool"), "{refused}");

    let audit = app.run("audit_list", json!({ "process_id": process_id }), "cli").unwrap();
    let created = audit["entries"].as_array().unwrap().iter().find(|e| e["op"] == "process_create").cloned().unwrap();
    assert_eq!(created["source"], "chat");

    // A closed conversation takes no more calls; a wrong token none at all.
    chats.close(&chat.id);
    let closed = call("process_list", json!({})).await.unwrap().unwrap_err().to_string();
    assert!(closed.contains("closed"), "{closed}");
    let other = tracegate_chat::bridge::ChatBridge::new(&base, "wrong-token-0123456789abcdef", "chat_x");
    let unauthorized = tokio::task::spawn_blocking(move || other.call("process_list", json!({}), "mcp")).await.unwrap();
    assert!(unauthorized.is_err());
}

#[tokio::test(flavor = "multi_thread")]
async fn copilot_without_a_sign_in_says_how_to_sign_in() {
    let (backend, _) = acp(true).await;
    let error = backend.err().expect("a conversation started without a sign-in").to_string();
    assert!(error.contains("copilot login"), "{error}");
}
