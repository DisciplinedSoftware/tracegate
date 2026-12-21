//! The Claude chat: a tool loop on the Messages API, run here, over Tracegate's public operations.
//!
//! The loop is ours rather than a hosted agent's (Managed Agents is the usual default for an agent
//! on Claude): the tools are operations on the person's own workspace, which only this desktop can
//! run, and each change waits for the person's approval in the middle of the loop.
//!
//! Credentials are the Claude API's own: a sign-in with `ant auth login` (looked up by the SDK in
//! the `ant` CLI's profile store), or `ANTHROPIC_API_KEY`. Tracegate keeps none.

use std::sync::Mutex;

use anthropic::types::beta::AnthropicBeta;
use anthropic::types::beta::messages::{
    BetaCacheControl, BetaEffortLevel, BetaFallbacksParam, BetaMessage, BetaMessageParam, BetaOutputConfig, BetaStopReason,
    BetaTextBlockParam, BetaThinkingConfigAdaptive, BetaTool, BetaToolInputSchema, BetaToolResultBlockParam, MessageCreateParams,
    MessageCreateSystem,
};
use anthropic::types::messages::Model as ModelId;
use serde_json::{Value, json};

use crate::session::{Backend, BoxFuture, ChatSession, Event, Provider, ProviderStatus, Turn};
use crate::tools;

/// The model the chat asks.
pub const MODEL: &str = "claude-opus-5-5";
/// How many model calls one turn may make before it stops and says so.
pub const MAX_STEPS: usize = 40;
const MAX_TOKENS: i64 = 32_000;

/// What the model is sent next.
#[derive(Clone, Debug, PartialEq)]
pub enum Input {
    /// What the person said, and what they have on screen when that is news to the model.
    User(Turn),
    /// The results of the tool calls of its last reply: id, whether it worked, the output.
    ToolResults(Vec<(String, bool, String)>),
}

/// Why the model stopped.
#[derive(Clone, Debug, PartialEq)]
pub enum Stop {
    EndTurn,
    ToolUse,
    /// The answer was cut short: its tool calls may be incomplete, so none is run.
    MaxTokens,
    /// Declined by a safety classifier (after any fallback model also declined).
    Refusal(Option<String>),
    Other(String),
}

/// One reply of the model.
#[derive(Clone, Debug, PartialEq)]
pub struct Reply {
    pub text: String,
    /// Tool calls: id, tool name, input.
    pub calls: Vec<(String, String, Value)>,
    pub stop: Stop,
    /// Said to the person, such as which model answered after a fallback.
    pub notices: Vec<String>,
}

/// The model side of the loop: keeps its own conversation and appends to it only.
pub trait Model: Send + Sync {
    /// Sends `input` and returns the reply; `delta` receives the answer's text as it comes.
    fn next<'a>(&'a self, input: Input, delta: &'a (dyn Fn(&str) + Send + Sync)) -> BoxFuture<'a, anyhow::Result<Reply>>;
}

/// Runs a turn: the model answers, its tool calls run (changes after the person allows them),
/// their results go back, until it stops calling tools.
pub async fn run_turn(model: &dyn Model, chat: &ChatSession, turn: Turn) -> anyhow::Result<()> {
    let delta = |piece: &str| chat.emit(Event::Text { text: piece.to_string() });
    let mut input = Input::User(turn);
    for step in 1..=MAX_STEPS {
        let reply = model.next(input, &delta).await?;
        for notice in &reply.notices {
            chat.emit(Event::Notice { text: notice.clone() });
        }
        match reply.stop {
            // The last step's calls are not run: the model is told so with what the person says next.
            Stop::ToolUse if step == MAX_STEPS => break,
            Stop::ToolUse if !reply.calls.is_empty() => {
                let mut results = Vec::new();
                for (id, name, call_input) in reply.calls {
                    let (ok, output) = chat.call_tool(&id, &name, call_input).await;
                    results.push((id, ok, output));
                }
                input = Input::ToolResults(results);
            }
            Stop::MaxTokens => {
                chat.emit(Event::Notice { text: "The answer was cut short; nothing it was about to do was run.".into() });
                return Ok(());
            }
            Stop::Refusal(explanation) => {
                let why = explanation.map(|e| format!(": {e}")).unwrap_or_default();
                chat.emit(Event::Notice { text: format!("Claude declined to answer this{why}") });
                return Ok(());
            }
            _ => return Ok(()),
        }
    }
    chat.emit(Event::Notice { text: format!("Stopped after {MAX_STEPS} steps; say how to go on.") });
    Ok(())
}

/// A conversation with a model.
pub struct ClaudeBackend<M: Model> {
    model: M,
}

impl<M: Model> ClaudeBackend<M> {
    pub fn new(model: M) -> Self {
        ClaudeBackend { model }
    }
}

impl<M: Model> Backend for ClaudeBackend<M> {
    fn send<'a>(&'a self, chat: &'a ChatSession, turn: Turn) -> BoxFuture<'a, anyhow::Result<()>> {
        Box::pin(run_turn(&self.model, chat, turn))
    }
}

/// Claude on the Messages API, with the person's own credentials.
pub struct ClaudeProvider;

impl Provider for ClaudeProvider {
    fn name(&self) -> &'static str {
        "claude"
    }

    fn status(&self) -> ProviderStatus {
        let (available, detail) = match anthropic::Client::from_env() {
            Ok(_) => (true, format!("{MODEL}, with your Claude API sign-in")),
            Err(e) => (
                false,
                format!(
                    "not signed in to the Claude API ({e}). Run `ant auth login` (or set ANTHROPIC_API_KEY), then start Tracegate again."
                ),
            ),
        };
        ProviderStatus { name: "claude", title: "Claude", available, detail }
    }

    fn open<'a>(&'a self, _id: &'a str) -> BoxFuture<'a, anyhow::Result<Box<dyn Backend>>> {
        Box::pin(async {
            let client = anthropic::Client::from_env().map_err(|e| anyhow::anyhow!("Claude API: {e}"))?;
            Ok(Box::new(ClaudeBackend::new(ClaudeModel::new(client)?)) as Box<dyn Backend>)
        })
    }
}

/// The Messages API: streamed, adaptive thinking, server-side fallback on a refusal.
pub struct ClaudeModel {
    client: anthropic::Client,
    tools: Vec<BetaTool>,
    /// The briefing: the same in every request of every conversation, so that it can be cached
    /// with the tools. What changes (the view) goes in the conversation instead.
    system: String,
    /// The conversation, appended to only.
    history: Mutex<Vec<BetaMessageParam>>,
    /// Calls of the last reply that got no result (the turn stopped before running them): each
    /// gets one, ahead of what the person says next, for the API takes no call left unanswered.
    unanswered: Mutex<Vec<String>>,
}

impl ClaudeModel {
    pub fn new(client: anthropic::Client) -> anyhow::Result<ClaudeModel> {
        let mut defined = Vec::new();
        for tool in tools::catalog() {
            let schema = BetaToolInputSchema::try_from(tool.schema.clone())
                .map_err(|e| anyhow::anyhow!("the schema of {}: {e}", tool.name))?;
            defined.push(BetaTool::new(tool.name, schema).description(tool.description).eager_input_streaming(true));
        }
        Ok(ClaudeModel {
            client,
            tools: defined,
            system: tools::briefing(),
            history: Mutex::new(Vec::new()),
            unanswered: Mutex::new(Vec::new()),
        })
    }

    fn params(&self, messages: Vec<BetaMessageParam>) -> MessageCreateParams {
        let mut params = MessageCreateParams::new(ModelId::ClaudeOpus5_5, messages, MAX_TOKENS)
            .system(MessageCreateSystem::Blocks(vec![
                BetaTextBlockParam::new(self.system.clone()).cache_control(BetaCacheControl::ephemeral()),
            ]))
            .thinking(BetaThinkingConfigAdaptive::new())
            .output_config(BetaOutputConfig::new().effort(BetaEffortLevel::High))
            .fallbacks(BetaFallbacksParam::Default)
            .add_beta(AnthropicBeta::ServerSideFallback2026_07_01);
        for tool in &self.tools {
            params = params.add_tool(tool.clone());
        }
        params
    }
}

impl Model for ClaudeModel {
    fn next<'a>(&'a self, input: Input, delta: &'a (dyn Fn(&str) + Send + Sync)) -> BoxFuture<'a, anyhow::Result<Reply>> {
        Box::pin(async move {
            let unanswered = std::mem::take(&mut *self.unanswered.lock().unwrap());
            let message = match input {
                Input::User(Turn { text, view: None }) if unanswered.is_empty() => BetaMessageParam::user(text),
                Input::User(Turn { text, view }) => {
                    let mut content: Vec<Value> = unanswered
                        .iter()
                        .map(|id| {
                            json!({ "type": "tool_result", "tool_use_id": id, "is_error": true,
                                    "content": "Not run: the turn stopped before this call." })
                        })
                        .collect();
                    // The view is a block of its own, ahead of what the person said. It stays in
                    // the conversation as sent: a later view is added, none is replaced.
                    content.extend(view.map(|view| json!({ "type": "text", "text": view })));
                    content.push(json!({ "type": "text", "text": text }));
                    BetaMessageParam::try_from(json!({ "role": "user", "content": content }))?
                }
                Input::ToolResults(results) => BetaMessageParam::user(
                    results
                        .into_iter()
                        .map(|(id, ok, output)| {
                            let block = BetaToolResultBlockParam::new(id).content(output);
                            if ok { block } else { block.is_error(true) }
                        })
                        .collect::<Vec<_>>(),
                ),
            };
            let messages = {
                let mut history = self.history.lock().unwrap();
                history.push(message);
                history.clone()
            };
            let mut stream = self.client.beta().messages().create_stream(self.params(messages)).accumulate().await?;
            while let Some(event) = stream.try_next().await? {
                if let Some(text) = event.text_delta() {
                    delta(text);
                }
            }
            let reply = stream.final_message().await?;
            let notices = fallback_notices(&reply);
            let stop = match &reply.stop_reason {
                Some(BetaStopReason::EndTurn) => Stop::EndTurn,
                Some(BetaStopReason::ToolUse) => Stop::ToolUse,
                Some(BetaStopReason::MaxTokens) => Stop::MaxTokens,
                Some(BetaStopReason::Refusal) => Stop::Refusal(refusal_explanation(&reply)),
                other => Stop::Other(format!("{other:?}")),
            };
            let calls = if stop == Stop::ToolUse {
                reply.tool_uses().map(|c| (c.id.clone(), c.name.clone(), c.input.clone())).collect()
            } else {
                Vec::new()
            };
            let text = reply.text();
            let kept = for_history(&reply, stop == Stop::MaxTokens)?;
            *self.unanswered.lock().unwrap() = kept.1;
            self.history.lock().unwrap().push(kept.0);
            Ok(Reply { text, calls, stop, notices })
        })
    }
}

/// The reply as it goes back into the conversation, and the ids of the tool calls it keeps.
///
/// Every block is kept except what the API refuses in a request: the thinking and the tool calls
/// of a model that declined (before the last `fallback` block), empty text, and the tool calls of
/// an answer `max_tokens` cut short (none of them ran, and the last may be unfinished).
fn for_history(reply: &BetaMessage, cut: bool) -> anyhow::Result<(BetaMessageParam, Vec<String>)> {
    let raw = serde_json::to_value(reply)?;
    let blocks = raw["content"].as_array().cloned().unwrap_or_default();
    let last_fallback = blocks.iter().rposition(|b| b["type"] == "fallback");
    let mut kept: Vec<Value> = blocks
        .into_iter()
        .enumerate()
        .filter(|(i, b)| {
            let kind = b["type"].as_str().unwrap_or_default();
            let before = last_fallback.is_some_and(|f| *i < f);
            let declined = before && matches!(kind, "thinking" | "redacted_thinking" | "connector_text" | "tool_use");
            let empty = kind == "text" && b["text"].as_str().is_none_or(str::is_empty);
            !(declined || empty || (cut && kind == "tool_use"))
        })
        .map(|(_, b)| b)
        .collect();
    if kept.is_empty() {
        kept.push(json!({ "type": "text", "text": "(no answer)" }));
    }
    let calls = kept.iter().filter(|b| b["type"] == "tool_use").filter_map(|b| b["id"].as_str().map(str::to_string)).collect();
    Ok((BetaMessageParam::try_from(json!({ "role": "assistant", "content": kept }))?, calls))
}

fn refusal_explanation(reply: &BetaMessage) -> Option<String> {
    let raw = serde_json::to_value(reply).ok()?;
    raw["stop_details"]["explanation"].as_str().map(str::to_string)
}

/// Says when a fallback model answered instead of the one asked.
fn fallback_notices(reply: &BetaMessage) -> Vec<String> {
    let Ok(raw) = serde_json::to_value(reply) else { return Vec::new() };
    raw["content"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|b| b["type"] == "fallback")
        .map(|b| {
            format!(
                "{} declined this; {} answered instead.",
                b["from"]["model"].as_str().unwrap_or("The model"),
                b["to"]["model"].as_str().unwrap_or("another model")
            )
        })
        .collect()
}
