//! The GitHub Copilot chat: the person's own Copilot CLI, run as an Agent Client Protocol server
//! (`copilot --acp`: JSON-RPC 2.0, one message per line, over its standard input and output).
//!
//! Each conversation gets Tracegate as an MCP server: `tracegate mcp --chat <conversation>`, which
//! reaches this running desktop through the workspace's owner file (no token is handed to Copilot)
//! and runs every call through the conversation: a change waits for the person's approval there,
//! whatever Copilot itself asks, and is recorded as the chat's. Copilot's own shell, file-writing
//! and web tools are denied.
//!
//! The protocol has no system prompt, and Copilot runs without custom instructions. So what it is
//! to know of Tracegate (`tools::briefing`) comes ahead of the first thing the person says, and
//! what the person has on screen ahead of what they say whenever it changed; what they said is
//! always last.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Duration;

use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::sync::{Mutex, mpsc, oneshot};

use crate::session::{Backend, BoxFuture, ChatSession, Event, Provider, ProviderStatus, Turn};
use crate::tools;

/// The name Copilot knows Tracegate's MCP server by.
pub const SERVER: &str = "tracegate";
const PROTOCOL_VERSION: u64 = 1;
/// The briefing is told between these two lines.
pub const BRIEFING_OPEN: &str = "<tracegate_briefing>";
pub const BRIEFING_CLOSE: &str = "</tracegate_briefing>";
/// JSON-RPC error of an ACP agent that wants a sign-in first.
const AUTH_REQUIRED: i64 = -32000;
const SETUP_TIMEOUT: Duration = Duration::from_secs(60);

/// How Copilot reaches Tracegate: a program it starts, speaking MCP on standard input and output.
/// The conversation is added as `--chat <id>`.
#[derive(Clone, Debug)]
pub struct McpCommand {
    pub command: PathBuf,
    pub args: Vec<String>,
}

pub struct CopilotProvider {
    program: Option<PathBuf>,
    mcp: McpCommand,
    /// Where each conversation's Copilot works, in a new empty folder of its own: away from the
    /// workspace (its database, its owner file), so that Copilot's file tools see nothing.
    scratch: PathBuf,
}

impl CopilotProvider {
    /// `program` is the Copilot CLI; without one, it is looked up as `copilot` on PATH.
    pub fn new(program: Option<PathBuf>, mcp: McpCommand, cwd: PathBuf) -> CopilotProvider {
        let program = program.or_else(|| tracegate::ops::report::find_program("copilot"));
        Self::with_program(program, mcp, cwd)
    }

    /// The Copilot CLI is `program`, or there is none: nothing is looked up.
    pub fn with_program(program: Option<PathBuf>, mcp: McpCommand, cwd: PathBuf) -> CopilotProvider {
        CopilotProvider { program, mcp, scratch: cwd }
    }

    /// The arguments Copilot runs with: an ACP server whose own tools cannot change this computer.
    /// Tracegate's tools need no approval from Copilot: Tracegate asks the person itself.
    pub fn arguments() -> Vec<String> {
        [
            "--acp",
            "--no-custom-instructions",
            "--disable-builtin-mcps",
            "--no-ask-user",
            "--deny-tool=shell",
            "--deny-tool=write",
            "--deny-tool=url",
            "--allow-tool=tracegate",
        ]
        .map(String::from)
        .into()
    }
}

impl Provider for CopilotProvider {
    fn name(&self) -> &'static str {
        "copilot"
    }

    fn status(&self) -> ProviderStatus {
        let (available, detail) = match &self.program {
            Some(path) if !path.is_file() => {
                (false, format!("there is no GitHub Copilot CLI at {}. Install it, run `copilot login`, then start Tracegate again.", path.display()))
            }
            Some(path) => (true, format!("GitHub Copilot CLI at {}; if it asks, sign in with `copilot login`", path.display())),
            None => (
                false,
                "the GitHub Copilot CLI is not installed (no `copilot` on PATH). Install it, run `copilot login`, then start Tracegate again."
                    .into(),
            ),
        };
        ProviderStatus { name: "copilot", title: "GitHub Copilot", available, detail }
    }

    fn open<'a>(&'a self, id: &'a str) -> BoxFuture<'a, anyhow::Result<Box<dyn Backend>>> {
        Box::pin(async move {
            let program = self.program.clone().ok_or_else(|| anyhow::anyhow!("the GitHub Copilot CLI is not installed"))?;
            let cwd = self.scratch.join(id);
            std::fs::create_dir_all(&cwd)?;
            let mut command = tokio::process::Command::new(&program);
            // On Windows, no console window of its own (the app has none to share).
            #[cfg(windows)]
            command.creation_flags(0x0800_0000);
            let mut child = command
                .args(Self::arguments())
                .current_dir(&cwd)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .kill_on_drop(true)
                .spawn()
                .map_err(|e| anyhow::anyhow!("cannot start {}: {e}", program.display()))?;
            let (stdin, stdout, stderr) =
                (child.stdin.take().unwrap(), child.stdout.take().unwrap(), child.stderr.take().unwrap());
            tokio::spawn(async move {
                let mut lines = BufReader::new(stderr).lines();
                while let Ok(Some(line)) = lines.next_line().await {
                    tracing::debug!("copilot: {line}");
                }
            });
            let backend = AcpBackend::connect(stdout, stdin, &cwd, mcp_servers(&self.mcp, id)).await?;
            *backend.child.lock().await = Some(child);
            *backend.folder.lock().await = Some(cwd);
            Ok(Box::new(backend) as Box<dyn Backend>)
        })
    }
}

/// Tracegate, as an ACP `session/new` names an MCP server started over standard input and output,
/// for the conversation `id`.
pub fn mcp_servers(mcp: &McpCommand, id: &str) -> Value {
    let mut args = mcp.args.clone();
    args.extend(["--chat".to_string(), id.to_string()]);
    json!([{ "name": SERVER, "command": mcp.command, "args": args, "env": [] }])
}

/// What the agent sends without being asked: notifications, and requests to answer.
enum Incoming {
    Notification { method: String, params: Value },
    Request { id: Value, method: String, params: Value },
}

type Pending = Arc<std::sync::Mutex<HashMap<u64, oneshot::Sender<Result<Value, RpcError>>>>>;

#[derive(Debug)]
pub struct RpcError {
    pub code: i64,
    pub message: String,
}

/// One ACP agent, one session.
pub struct AcpBackend {
    writer: Arc<Mutex<Box<dyn AsyncWrite + Unpin + Send>>>,
    pending: Pending,
    next_id: AtomicU64,
    incoming: Mutex<mpsc::UnboundedReceiver<Incoming>>,
    session_id: String,
    /// Whether the agent was sent the briefing: it goes with the first prompt that reaches it.
    briefed: AtomicBool,
    child: Mutex<Option<tokio::process::Child>>,
    /// The conversation's own folder, removed when it ends.
    folder: Mutex<Option<PathBuf>>,
}

impl AcpBackend {
    /// Starts a session with the agent on `reader`/`writer`, with `mcp_servers` attached.
    pub async fn connect(
        reader: impl AsyncRead + Unpin + Send + 'static,
        writer: impl AsyncWrite + Unpin + Send + 'static,
        cwd: &Path,
        mcp_servers: Value,
    ) -> anyhow::Result<AcpBackend> {
        let pending: Pending = Default::default();
        let (send, incoming) = mpsc::unbounded_channel();
        tokio::spawn(read_loop(BufReader::new(reader), pending.clone(), send));
        let mut backend = AcpBackend {
            writer: Arc::new(Mutex::new(Box::new(writer))),
            pending,
            next_id: AtomicU64::new(1),
            incoming: Mutex::new(incoming),
            session_id: String::new(),
            briefed: AtomicBool::new(false),
            child: Mutex::new(None),
            folder: Mutex::new(None),
        };
        let init = json!({
            "protocolVersion": PROTOCOL_VERSION,
            "clientCapabilities": { "fs": { "readTextFile": false, "writeTextFile": false }, "terminal": false },
            "clientInfo": { "name": "tracegate", "version": env!("CARGO_PKG_VERSION") },
        });
        let ready = async {
            backend.request("initialize", init).await.map_err(explain)?;
            let cwd = std::path::absolute(cwd)?;
            let session =
                backend.request("session/new", json!({ "cwd": cwd, "mcpServers": mcp_servers })).await.map_err(explain)?;
            session["sessionId"].as_str().map(str::to_string).ok_or_else(|| anyhow::anyhow!("Copilot gave no session id"))
        };
        backend.session_id = tokio::time::timeout(SETUP_TIMEOUT, ready)
            .await
            .map_err(|_| anyhow::anyhow!("Copilot did not start a conversation within {} seconds", SETUP_TIMEOUT.as_secs()))??;
        Ok(backend)
    }

    async fn write(&self, message: Value) -> anyhow::Result<()> {
        let mut line = serde_json::to_vec(&message)?;
        line.push(b'\n');
        let mut writer = self.writer.lock().await;
        writer.write_all(&line).await?;
        writer.flush().await?;
        Ok(())
    }

    fn start_request(&self, method: &str, params: Value) -> (Value, oneshot::Receiver<Result<Value, RpcError>>) {
        let id = self.next_id.fetch_add(1, Ordering::SeqCst);
        let (send, answer) = oneshot::channel();
        self.pending.lock().unwrap().insert(id, send);
        (json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }), answer)
    }

    async fn request(&self, method: &str, params: Value) -> Result<Value, RpcError> {
        let (message, answer) = self.start_request(method, params);
        self.write(message).await.map_err(|e| RpcError { code: -1, message: e.to_string() })?;
        answer.await.unwrap_or_else(|_| Err(RpcError { code: -1, message: "Copilot stopped".into() }))
    }

    async fn respond(&self, id: Value, result: Value) -> anyhow::Result<()> {
        self.write(json!({ "jsonrpc": "2.0", "id": id, "result": result })).await
    }

    async fn turn(&self, chat: &ChatSession, turn: Turn) -> anyhow::Result<()> {
        let mut incoming = self.incoming.lock().await;
        let briefing = (!self.briefed.load(Ordering::SeqCst)).then(tools::briefing);
        let text = prompt_text(briefing.as_deref(), turn.view.as_deref(), &turn.text);
        let prompt = json!({ "sessionId": self.session_id, "prompt": [{ "type": "text", "text": text }] });
        let (message, mut answer) = self.start_request("session/prompt", prompt);
        self.write(message).await?;
        let outcome = loop {
            tokio::select! {
                biased;
                Some(next) = incoming.recv() => self.handle(chat, next).await?,
                done = &mut answer => break done.unwrap_or_else(|_| Err(RpcError { code: -1, message: "Copilot stopped".into() })),
            }
        };
        // What came with the answer.
        while let Ok(next) = incoming.try_recv() {
            self.handle(chat, next).await?;
        }
        let result = outcome.map_err(explain)?;
        // The prompt was taken: the agent has the briefing. A prompt that failed is briefed again.
        self.briefed.store(true, Ordering::SeqCst);
        match result["stopReason"].as_str() {
            Some("refusal") => chat.emit(Event::Notice { text: "Copilot declined to answer this.".into() }),
            Some("max_tokens") => chat.emit(Event::Notice { text: "Copilot's answer was cut short.".into() }),
            Some("max_turn_requests") => {
                chat.emit(Event::Notice { text: "Copilot stopped after too many steps; say how to go on.".into() })
            }
            Some("cancelled") => chat.emit(Event::Notice { text: "Copilot stopped.".into() }),
            _ => {}
        }
        Ok(())
    }

    async fn handle(&self, chat: &ChatSession, incoming: Incoming) -> anyhow::Result<()> {
        match incoming {
            Incoming::Notification { method, params } if method == "session/update" => {
                show_update(chat, &params["update"]);
                Ok(())
            }
            Incoming::Notification { .. } => Ok(()),
            Incoming::Request { id, method, params } if method == "session/request_permission" => {
                let outcome = self.permission(chat, &params).await;
                self.respond(id, json!({ "outcome": outcome })).await
            }
            Incoming::Request { id, method, .. } => {
                // Nothing else was offered (no files, no terminal).
                let error = json!({ "code": -32601, "message": format!("Tracegate does not offer {method}") });
                self.write(json!({ "jsonrpc": "2.0", "id": id, "error": error })).await
            }
        }
    }

    /// Answers Copilot's request to run a tool by asking the person. Tracegate's own tools need no
    /// request (Copilot runs with `--allow-tool=tracegate`, and their calls wait in Tracegate), so
    /// what comes here is one of Copilot's other tools, whatever its title says: it is never allowed
    /// without the person, even when they let this conversation make changes on its own.
    async fn permission(&self, chat: &ChatSession, params: &Value) -> Value {
        let call = &params["toolCall"];
        let call_id = call["toolCallId"].as_str().unwrap_or_default();
        let title = call["title"].as_str().unwrap_or("a tool");
        let input = call.get("rawInput").cloned().unwrap_or(Value::Null);
        let allowed = chat.ask(call_id, &format!("Copilot: {title}"), &input).await;
        let options = params["options"].as_array().cloned().unwrap_or_default();
        let wanted: &[&str] = if allowed { &["allow_once", "allow_always"] } else { &["reject_once", "reject_always"] };
        let chosen = wanted.iter().find_map(|kind| options.iter().find(|o| o["kind"] == *kind));
        match chosen.and_then(|o| o["optionId"].as_str()) {
            Some(option) => json!({ "outcome": "selected", "optionId": option }),
            None => json!({ "outcome": "cancelled" }),
        }
    }
}

impl Backend for AcpBackend {
    fn send<'a>(&'a self, chat: &'a ChatSession, turn: Turn) -> BoxFuture<'a, anyhow::Result<()>> {
        Box::pin(self.turn(chat, turn))
    }

    fn close(&self) {
        if let Ok(mut child) = self.child.try_lock()
            && let Some(child) = child.as_mut()
        {
            let _ = child.start_kill();
        }
        if let Ok(mut folder) = self.folder.try_lock()
            && let Some(folder) = folder.take()
        {
            let _ = std::fs::remove_dir_all(folder);
        }
    }
}

/// One prompt for the agent: the briefing when it has none yet, the view when it is news, then
/// what the person said, which is always the end of it.
pub fn prompt_text(briefing: Option<&str>, view: Option<&str>, said: &str) -> String {
    let mut text = String::new();
    if let Some(briefing) = briefing {
        text.push_str(&format!("{BRIEFING_OPEN}\n{briefing}\n{BRIEFING_CLOSE}\n\n"));
    }
    if let Some(view) = view {
        text.push_str(&format!("{view}\n\n"));
    }
    text.push_str(said);
    text
}

/// The Tracegate operation a tool call's title names, as Copilot shows MCP tools
/// (`tracegate-process_get`, `tracegate/process_get`, `process_get`…).
fn operation_in(title: &str) -> Option<tools::ToolDef> {
    title.split(|c: char| !(c.is_ascii_alphanumeric() || c == '_')).filter(|word| !word.is_empty()).find_map(tools::lookup)
}

fn text_of(content: &Value) -> String {
    match content {
        Value::Array(items) => items.iter().map(text_of).collect::<Vec<_>>().join(""),
        Value::Object(_) if content["type"] == "content" => text_of(&content["content"]),
        Value::Object(_) => content["text"].as_str().unwrap_or_default().to_string(),
        _ => String::new(),
    }
}

fn show_update(chat: &ChatSession, update: &Value) {
    match update["sessionUpdate"].as_str() {
        Some("agent_message_chunk") => {
            let text = text_of(&update["content"]);
            if !text.is_empty() {
                chat.emit(Event::Text { text });
            }
        }
        // Tracegate's own tools are shown when their calls reach it; Copilot's other tools here.
        Some("tool_call") if operation_in(update["title"].as_str().unwrap_or_default()).is_none() => {
            chat.emit(Event::ToolCall {
                id: update["toolCallId"].as_str().unwrap_or_default().into(),
                name: update["title"].as_str().unwrap_or("tool").to_string(),
                input: update.get("rawInput").cloned().unwrap_or(Value::Null),
                changes: true,
            });
        }
        Some("tool_call_update")
            if matches!(update["status"].as_str(), Some("completed" | "failed"))
                && operation_in(update["title"].as_str().unwrap_or_default()).is_none()
                && update.get("title").is_some() =>
        {
            chat.emit(Event::ToolResult {
                id: update["toolCallId"].as_str().unwrap_or_default().into(),
                name: update["title"].as_str().unwrap_or_default().to_string(),
                ok: update["status"] == "completed",
                output: text_of(&update["content"]),
            });
        }
        _ => {}
    }
}

fn explain(e: RpcError) -> anyhow::Error {
    if e.code == AUTH_REQUIRED {
        anyhow::anyhow!("GitHub Copilot wants you to sign in: run `copilot login` in a terminal, then start a new conversation")
    } else {
        anyhow::anyhow!("Copilot: {} ({})", e.message, e.code)
    }
}

async fn read_loop(reader: impl tokio::io::AsyncBufRead + Unpin, pending: Pending, incoming: mpsc::UnboundedSender<Incoming>) {
    let mut lines = reader.lines();
    while let Ok(Some(line)) = lines.next_line().await {
        let Ok(message) = serde_json::from_str::<Value>(&line) else {
            tracing::debug!("copilot sent something that is not JSON: {line}");
            continue;
        };
        let method = message["method"].as_str().map(str::to_string);
        match (method, message.get("id")) {
            (Some(method), Some(id)) if !id.is_null() => {
                let _ = incoming.send(Incoming::Request { id: id.clone(), method, params: message["params"].clone() });
            }
            (Some(method), _) => {
                let _ = incoming.send(Incoming::Notification { method, params: message["params"].clone() });
            }
            (None, Some(id)) => {
                let Some(id) = id.as_u64() else { continue };
                let Some(waiting) = pending.lock().unwrap().remove(&id) else { continue };
                let answer = match message.get("error") {
                    Some(error) => Err(RpcError {
                        code: error["code"].as_i64().unwrap_or(-1),
                        message: error["message"].as_str().unwrap_or("error").to_string(),
                    }),
                    None => Ok(message["result"].clone()),
                };
                let _ = waiting.send(answer);
            }
            _ => {}
        }
    }
    // The agent is gone: nobody will answer what is still asked.
    pending.lock().unwrap().clear();
}
