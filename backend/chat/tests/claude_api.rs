//! What the Claude chat sends to the Messages API, and how it reads the answer back, against the
//! SDK's mock transport: no network, no account.

use std::sync::Arc;
use std::time::Duration;

use anthropic::transport::mock::MockHttpClient;
use serde_json::{Value, json};
use tracegate::db::App;
use tracegate::ops::Runner;
use tracegate_chat::claude::{ClaudeBackend, ClaudeModel};
use tracegate_chat::view::{CLOSE, OPEN};
use tracegate_chat::{Backend, BoxFuture, Chats, Event, Provider, ProviderStatus, View};

fn stream(content: Vec<Value>, stop: &str) -> Vec<(&'static str, Value)> {
    let mut events = vec![(
        "message_start",
        json!({ "type": "message_start", "message": {
            "id": "msg_1", "type": "message", "role": "assistant", "model": "claude-opus-5-5",
            "content": [], "stop_reason": null, "stop_sequence": null,
            "usage": { "input_tokens": 10, "output_tokens": 0 } } }),
    )];
    for (index, block) in content.into_iter().enumerate() {
        let (start, delta) = match block["type"].as_str().unwrap() {
            "text" => (json!({ "type": "text", "text": "" }), Some(json!({ "type": "text_delta", "text": block["text"] }))),
            "tool_use" => (
                json!({ "type": "tool_use", "id": block["id"], "name": block["name"], "input": {} }),
                Some(json!({ "type": "input_json_delta", "partial_json": block["input"].to_string() })),
            ),
            _ => (block.clone(), None),
        };
        events.push(("content_block_start", json!({ "type": "content_block_start", "index": index, "content_block": start })));
        if let Some(delta) = delta {
            events.push(("content_block_delta", json!({ "type": "content_block_delta", "index": index, "delta": delta })));
        }
        events.push(("content_block_stop", json!({ "type": "content_block_stop", "index": index })));
    }
    events.push((
        "message_delta",
        json!({ "type": "message_delta", "delta": { "stop_reason": stop, "stop_sequence": null }, "usage": { "output_tokens": 5 } }),
    ));
    events.push(("message_stop", json!({ "type": "message_stop" })));
    events
}

struct Mocked(MockHttpClient);

impl Provider for Mocked {
    fn name(&self) -> &'static str {
        "claude"
    }
    fn status(&self) -> ProviderStatus {
        ProviderStatus { name: "claude", title: "Claude", available: true, detail: String::new() }
    }
    fn open<'a>(&'a self, _id: &'a str) -> BoxFuture<'a, anyhow::Result<Box<dyn Backend>>> {
        let client = anthropic::Client::builder().api_key("test-key").max_retries(0).http_client(self.0.clone()).build().unwrap();
        Box::pin(async move { Ok(Box::new(ClaudeBackend::new(ClaudeModel::new(client)?)) as Box<dyn Backend>) })
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn the_claude_chat_asks_opus_with_tracegates_tools_and_carries_a_fallback_over() {
    let mock = MockHttpClient::new();
    // The first answer comes from a fallback model: what the declining model did before it is not sent back.
    mock.push_events(stream(
        vec![
            json!({ "type": "tool_use", "id": "toolu_declined", "name": "process_delete", "input": { "process_id": "x" } }),
            json!({ "type": "fallback", "from": { "model": "claude-opus-5-5" }, "to": { "model": "claude-opus-4-8" }, "trigger": { "category": "cyber" } }),
            json!({ "type": "text", "text": "Creating it." }),
            json!({ "type": "tool_use", "id": "toolu_1", "name": "process_create", "input": { "name": "From Claude" } }),
        ],
        "tool_use",
    ));
    mock.push_events(stream(vec![json!({ "type": "text", "text": "Made it." })], "end_turn"));

    let app = Arc::new(App::temporary().unwrap());
    let runner: Arc<dyn Runner> = app.clone();
    let chats = Chats::new(runner, vec![Arc::new(Mocked(mock.clone()))]);
    let chat = chats.start("claude").await.unwrap();
    chat.set_allow_changes(true);
    chats.send(&chat, "Make a process called From Claude".into(), None).unwrap();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while !chat.events().contains(&Event::Done) {
        assert!(tokio::time::Instant::now() < deadline, "{:#?}", chat.events());
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let events = chat.events();
    assert!(!events.iter().any(|e| matches!(e, Event::Error { .. })), "{events:#?}");
    let list = app.run("process_list", json!({}), "cli").unwrap();
    assert!(list.to_string().contains("From Claude"), "{list}");
    assert!(
        !events.iter().any(|e| matches!(e, Event::ToolCall { name, .. } if name == "process_delete")),
        "the declined model's call ran"
    );
    assert!(
        events.iter().any(|e| matches!(e, Event::Notice { text } if text.contains("claude-opus-4-8"))),
        "the fallback was not told: {events:#?}"
    );
    let text: String =
        events.iter().filter_map(|e| if let Event::Text { text } = e { Some(text.as_str()) } else { None }).collect();
    assert_eq!(text, "Creating it.Made it.");

    let requests = mock.requests();
    assert_eq!(requests.len(), 2);
    let first = requests[0].json();
    assert_eq!(requests[0].uri.path(), "/v1/messages");
    assert_eq!(first["model"], "claude-opus-5-5");
    assert_eq!(first["stream"], true);
    assert_eq!(first["thinking"]["type"], "adaptive");
    assert_eq!(first["output_config"]["effort"], "high");
    assert_eq!(first["fallbacks"], "default");
    assert!(first.get("tool_choice").is_none(), "a tool was forced");
    assert!(requests[0].header("anthropic-beta").unwrap_or_default().contains("server-side-fallback-2026-07-01"));
    // The briefing: one block, marked so that it is cached together with the tools before it.
    assert_eq!(first["system"].as_array().map(Vec::len), Some(1), "{}", first["system"]);
    assert_eq!(first["system"][0]["text"], tracegate_chat::tools::briefing());
    assert_eq!(first["system"][0]["cache_control"], json!({ "type": "ephemeral" }));
    let tools: Vec<&str> = first["tools"].as_array().unwrap().iter().map(|t| t["name"].as_str().unwrap()).collect();
    assert!(tools.contains(&"process_create") && tools.contains(&"node_add"));
    assert!(
        !tools.iter().any(|t| t.starts_with("job_claim") || *t == "job_complete" || *t == "job_fail" || *t == "job_heartbeat")
    );
    assert!(first["tools"].as_array().unwrap().iter().all(|t| t["eager_input_streaming"] == true));

    // The second request carries the conversation, without what came before the fallback.
    let second = requests[1].json();
    let messages = second["messages"].as_array().unwrap();
    assert_eq!(messages.len(), 3, "{second:#}");
    let answer = messages[1]["content"].as_array().unwrap();
    let ids: Vec<&str> = answer.iter().filter_map(|b| b["id"].as_str()).collect();
    assert_eq!(ids, ["toolu_1"], "{answer:#?}");
    assert!(answer.iter().any(|b| b["type"] == "fallback"), "the fallback block must stay in place");
    let result = &messages[2]["content"][0];
    assert_eq!(result["type"], "tool_result");
    assert_eq!(result["tool_use_id"], "toolu_1");
    assert!(result.get("is_error").is_none_or(|e| e == false), "{result}");
}

async fn turn(chats: &Chats, chat: &Arc<tracegate_chat::ChatSession>, text: &str) {
    let before = chat.events().iter().filter(|e| **e == Event::Done).count();
    chats.send(chat, text.into(), None).unwrap();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while chat.events().iter().filter(|e| **e == Event::Done).count() == before || chat.busy() {
        assert!(tokio::time::Instant::now() < deadline, "{:#?}", chat.events());
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

/// Every tool call in the history has its result in the message after it, as the API requires.
fn every_call_answered(body: &Value) {
    let messages = body["messages"].as_array().unwrap();
    for (i, m) in messages.iter().enumerate() {
        let calls: Vec<&str> = m["content"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|b| b["type"] == "tool_use")
            .filter_map(|b| b["id"].as_str())
            .collect();
        if calls.is_empty() {
            continue;
        }
        let next = messages.get(i + 1).unwrap_or_else(|| panic!("a call is the last message: {body:#}"));
        let answered: Vec<&str> = next["content"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|b| b["type"] == "tool_result")
            .filter_map(|b| b["tool_use_id"].as_str())
            .collect();
        for call in calls {
            assert!(answered.contains(&call), "{call} is not answered in {next:#}");
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_conversation_goes_on_after_an_answer_cut_short() {
    let mock = MockHttpClient::new();
    mock.push_events(stream(
        vec![
            json!({ "type": "text", "text": "Creating" }),
            json!({ "type": "tool_use", "id": "toolu_cut", "name": "process_create", "input": { "name": "Half" } }),
        ],
        "max_tokens",
    ));
    mock.push_events(stream(vec![json!({ "type": "text", "text": "Shorter then." })], "end_turn"));
    let app = Arc::new(App::temporary().unwrap());
    let runner: Arc<dyn Runner> = app.clone();
    let chats = Chats::new(runner, vec![Arc::new(Mocked(mock.clone()))]);
    let chat = chats.start("claude").await.unwrap();
    chat.set_allow_changes(true);
    turn(&chats, &chat, "Make a big one").await;
    turn(&chats, &chat, "Make it shorter").await;
    assert!(!app.run("process_list", json!({}), "cli").unwrap().to_string().contains("Half"));
    let second = mock.requests()[1].json();
    every_call_answered(&second);
    assert!(!second.to_string().contains("toolu_cut"), "the cut call went back: {second:#}");
    assert!(!chat.events().iter().any(|e| matches!(e, Event::Error { .. })), "{:#?}", chat.events());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_conversation_goes_on_after_the_step_limit() {
    let mock = MockHttpClient::new();
    let steps = tracegate_chat::claude::MAX_STEPS;
    for n in 0..steps {
        mock.push_events(stream(
            vec![json!({ "type": "tool_use", "id": format!("toolu_{n}"), "name": "process_list", "input": {} })],
            "tool_use",
        ));
    }
    mock.push_events(stream(vec![json!({ "type": "text", "text": "Going on." })], "end_turn"));
    let app = Arc::new(App::temporary().unwrap());
    let runner: Arc<dyn Runner> = app.clone();
    let chats = Chats::new(runner, vec![Arc::new(Mocked(mock.clone()))]);
    let chat = chats.start("claude").await.unwrap();
    turn(&chats, &chat, "Keep reading").await;
    let ran = chat.events().iter().filter(|e| matches!(e, Event::ToolResult { .. })).count();
    assert_eq!(ran, steps - 1, "the last step's call ran");
    assert!(chat.events().iter().any(|e| matches!(e, Event::Notice { text } if text.contains("Stopped after"))));
    turn(&chats, &chat, "Go on").await;
    let next = mock.requests().last().unwrap().json();
    every_call_answered(&next);
    let last = next["messages"].as_array().unwrap().last().unwrap();
    assert_eq!(last["content"][0]["tool_use_id"], format!("toolu_{}", steps - 1));
    assert_eq!(last["content"][0]["is_error"], true);
    assert_eq!(last["content"].as_array().unwrap().last().unwrap()["text"], "Go on");
}

/// What changes from turn to turn goes in the conversation, after everything that was already
/// sent: the tools and the briefing stay the same bytes, and so does every earlier message.
#[tokio::test(flavor = "multi_thread")]
async fn the_view_goes_with_what_the_person_says_and_leaves_what_can_be_cached_alone() {
    let mock = MockHttpClient::new();
    for answer in ["It has no node yet.", "Still none.", "A page of lists."] {
        mock.push_events(stream(vec![json!({ "type": "text", "text": answer })], "end_turn"));
    }
    let app = Arc::new(App::temporary().unwrap());
    let project = app.run("project_create", json!({ "name": "Solver port" }), "cli").unwrap();
    let project_id = project["id"].as_str().unwrap().to_string();
    let process = app.run("process_create", json!({ "name": "Codebase port", "project_id": project_id }), "cli").unwrap();
    let runner: Arc<dyn Runner> = app.clone();
    let chats = Chats::new(runner, vec![Arc::new(Mocked(mock.clone()))]);
    let chat = chats.start("claude").await.unwrap();
    let say = async |text: &str, view: View| {
        let before = chat.events().iter().filter(|e| **e == Event::Done).count();
        chats.send(&chat, text.into(), Some(view)).unwrap();
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        while chat.events().iter().filter(|e| **e == Event::Done).count() == before || chat.busy() {
            assert!(tokio::time::Instant::now() < deadline, "{:#?}", chat.events());
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    };
    let on_process =
        View { project_id: Some(project_id.clone()), process_id: process["id"].as_str().map(str::to_string), ..View::default() };
    say("What is in this process?", on_process.clone()).await;
    say("And now?", on_process).await;
    say("Where am I?", View { project_id: Some(project_id), page: Some("Processes".into()), ..View::default() }).await;
    assert!(!chat.events().iter().any(|e| matches!(e, Event::Error { .. })), "{:#?}", chat.events());

    let requests: Vec<Value> = mock.requests().iter().map(|r| r.json()).collect();
    assert_eq!(requests.len(), 3);
    // The view is a block of the person's turn, ahead of what they said.
    let first = requests[0]["messages"][0]["content"].as_array().unwrap();
    assert_eq!(first.len(), 2, "{first:#?}");
    let told = first[0]["text"].as_str().unwrap();
    assert!(told.starts_with(OPEN) && told.ends_with(CLOSE) && told.contains("the process \"Codebase port\""), "{told}");
    assert_eq!(first[1], json!({ "type": "text", "text": "What is in this process?" }));
    // Unchanged, it is not sent again; changed, it is added, and the earlier one stays as it was sent.
    let messages = |n: usize| requests[n]["messages"].as_array().unwrap().clone();
    assert_eq!(messages(1).len(), 3);
    assert!(!messages(1)[2].to_string().contains("tracegate_view"), "{:#}", messages(1)[2]);
    let third = messages(2)[4]["content"].as_array().unwrap().clone();
    assert!(third[0]["text"].as_str().unwrap().contains("the page \"Processes\""), "{third:#?}");
    assert_eq!(third[1]["text"], "Where am I?");
    // Each request starts with the one before it, to the byte: nothing already sent is rewritten.
    assert_eq!(messages(1)[..1], messages(0)[..]);
    assert_eq!(messages(2)[..3], messages(1)[..]);
    for request in &requests {
        assert_eq!(request["system"], requests[0]["system"]);
        assert_eq!(request["tools"], requests[0]["tools"]);
        assert!(!request["system"].to_string().contains("Codebase port"), "the view is in the briefing");
    }
    // The page was shown only what the person said.
    assert!(!serde_json::to_string(&chat.events()).unwrap().contains("tracegate_view"));
}
