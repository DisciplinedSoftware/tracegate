//! Conversations, what they show, and the person's say over every change.

use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use serde::Serialize;
use serde_json::{Value, json};
use tokio::sync::{broadcast, oneshot};
use tracegate::ops::Runner;

use crate::tools;
use crate::view::{self, View};

pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// The audit source of every operation a chat runs.
pub const SOURCE: &str = "chat";

/// What a conversation shows, in order. Sent to the browser as it happens, and kept so that a
/// page opened later sees the whole conversation.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Event {
    /// What the person said.
    User {
        text: String,
    },
    /// A piece of the model's answer.
    Text {
        text: String,
    },
    /// The model calls a tool.
    ToolCall {
        id: String,
        name: String,
        input: Value,
        changes: bool,
    },
    /// A change waits for the person: allow or decline it with this id.
    Approval {
        id: String,
        call_id: String,
        name: String,
        input: Value,
    },
    /// The person's answer to an approval (or none: the conversation was closed).
    Decided {
        id: String,
        allowed: bool,
    },
    /// What a tool call gave back.
    ToolResult {
        id: String,
        name: String,
        ok: bool,
        output: String,
    },
    /// Something the person should know: a refusal, an answer cut short, a fallback model.
    Notice {
        text: String,
    },
    Error {
        message: String,
    },
    /// The model has finished this turn.
    Done,
}

/// What the model is given at the start of a turn.
#[derive(Clone, Debug, PartialEq)]
pub struct Turn {
    /// What the person said.
    pub text: String,
    /// What they have on screen, in words (see [`view::describe`]): given when it is not what the
    /// model was last told in this conversation. It is for the model only, never shown as said.
    pub view: Option<String>,
}

/// One provider's side of a conversation.
pub trait Backend: Send + Sync {
    /// Takes what the person said and answers it, calling tools through `chat.call_tool` (or
    /// asking `chat.allowed` for changes made by the provider's own tool calls).
    fn send<'a>(&'a self, chat: &'a ChatSession, turn: Turn) -> BoxFuture<'a, anyhow::Result<()>>;
    /// Ends the conversation: stops what the provider runs for it.
    fn close(&self) {}
}

/// Whether a provider can be used, and if not, what the person can do about it.
#[derive(Clone, Debug, Serialize)]
pub struct ProviderStatus {
    pub name: &'static str,
    pub title: &'static str,
    pub available: bool,
    pub detail: String,
}

/// A kind of chat: Claude, GitHub Copilot, or a fake one in tests.
pub trait Provider: Send + Sync {
    fn name(&self) -> &'static str;
    fn status(&self) -> ProviderStatus;
    /// Starts the conversation `id`.
    fn open<'a>(&'a self, id: &'a str) -> BoxFuture<'a, anyhow::Result<Box<dyn Backend>>>;
}

pub struct ChatSession {
    pub id: String,
    pub provider: &'static str,
    runner: Arc<dyn Runner>,
    backend: Box<dyn Backend>,
    log: Mutex<Vec<Event>>,
    events: broadcast::Sender<Event>,
    approvals: Mutex<HashMap<String, oneshot::Sender<bool>>>,
    allow_changes: AtomicBool,
    busy: AtomicBool,
    /// The view the model was last told, as it was told.
    told: Mutex<Option<String>>,
}

impl ChatSession {
    fn new(id: String, provider: &'static str, runner: Arc<dyn Runner>, backend: Box<dyn Backend>) -> ChatSession {
        ChatSession {
            id,
            provider,
            runner,
            backend,
            log: Mutex::new(Vec::new()),
            events: broadcast::channel(1024).0,
            approvals: Mutex::new(HashMap::new()),
            allow_changes: AtomicBool::new(false),
            busy: AtomicBool::new(false),
            told: Mutex::new(None),
        }
    }

    pub fn emit(&self, event: Event) {
        // Kept and sent under one lock, so that a subscriber sees each event once and in order.
        let mut log = self.log.lock().unwrap();
        log.push(event.clone());
        let _ = self.events.send(event);
    }

    /// The conversation so far, and what comes next.
    pub fn subscribe(&self) -> (Vec<Event>, broadcast::Receiver<Event>) {
        let log = self.log.lock().unwrap();
        (log.clone(), self.events.subscribe())
    }

    pub fn events(&self) -> Vec<Event> {
        self.log.lock().unwrap().clone()
    }

    pub fn allows_changes(&self) -> bool {
        self.allow_changes.load(Ordering::SeqCst)
    }

    pub fn set_allow_changes(&self, allow: bool) {
        self.allow_changes.store(allow, Ordering::SeqCst);
    }

    pub fn busy(&self) -> bool {
        self.busy.load(Ordering::SeqCst)
    }

    /// Whether the person allows a change: at once when they let this conversation make changes,
    /// otherwise when they answer the approval it shows. No answer (the conversation is closed)
    /// is a no.
    pub async fn allowed(&self, call_id: &str, name: &str, input: &Value) -> bool {
        if self.allows_changes() {
            return true;
        }
        self.ask(call_id, name, input).await
    }

    /// Asks the person, whatever this conversation may do on its own: for what is not a
    /// Tracegate operation (an outside agent's own tools).
    pub async fn ask(&self, call_id: &str, name: &str, input: &Value) -> bool {
        let id = format!("ap_{}", uuid::Uuid::new_v4().simple());
        let (send, answer) = oneshot::channel();
        self.approvals.lock().unwrap().insert(id.clone(), send);
        self.emit(Event::Approval { id: id.clone(), call_id: call_id.into(), name: name.into(), input: input.clone() });
        let allowed = answer.await.unwrap_or(false);
        self.emit(Event::Decided { id, allowed });
        allowed
    }

    /// The person's answer to an approval. False when there is no such approval waiting.
    pub fn decide(&self, approval_id: &str, allow: bool) -> bool {
        match self.approvals.lock().unwrap().remove(approval_id) {
            Some(send) => send.send(allow).is_ok(),
            None => false,
        }
    }

    /// Runs one tool call for the model: a public operation, as the source `chat`, after the
    /// person allowed it when it changes something. Returns whether it worked, and what to tell
    /// the model.
    pub async fn call_tool(&self, call_id: &str, name: &str, input: Value) -> (bool, String) {
        let Some(tool) = tools::lookup(name) else {
            let output = format!("there is no tool '{name}'");
            self.emit(Event::ToolCall { id: call_id.into(), name: name.into(), input, changes: false });
            self.emit(Event::ToolResult { id: call_id.into(), name: name.into(), ok: false, output: output.clone() });
            return (false, output);
        };
        self.emit(Event::ToolCall { id: call_id.into(), name: name.into(), input: input.clone(), changes: tool.changes });
        // A streamed input that was cut off can still parse: it must at least have what the
        // operation requires (each operation checks the rest when it reads its input).
        if let Err(problem) = tools::check_input(&tool, &input) {
            self.emit(Event::ToolResult { id: call_id.into(), name: name.into(), ok: false, output: problem.clone() });
            return (false, problem);
        }
        if tool.changes && !self.allowed(call_id, name, &input).await {
            let output = "The person declined this change. Nothing was changed.".to_string();
            self.emit(Event::ToolResult { id: call_id.into(), name: name.into(), ok: false, output: output.clone() });
            return (false, output);
        }
        let runner = self.runner.clone();
        let op = tool.name;
        let result = tokio::task::spawn_blocking(move || runner.call(op, input, SOURCE)).await;
        let (ok, output) = match result {
            Ok(Ok(value)) => (true, value.to_string()),
            Ok(Err(e)) => (false, e.to_string()),
            Err(e) => (false, format!("the operation stopped: {e}")),
        };
        self.emit(Event::ToolResult { id: call_id.into(), name: name.into(), ok, output: summary(&output) });
        (ok, output)
    }

    /// What the person has on screen, read now, when it is news to the model: nothing when the
    /// browser named nothing, or when the model was told the very same at an earlier turn.
    async fn look(&self, view: Option<View>) -> Option<String> {
        let view = view?;
        let runner = self.runner.clone();
        // Reading operations, as the chat's own: they leave no audit record, as no reading does.
        let seen = tokio::task::spawn_blocking(move || view::describe(runner.as_ref(), &view)).await.ok().flatten()?;
        (self.told.lock().unwrap().as_deref() != Some(seen.as_str())).then_some(seen)
    }

    fn close(&self) {
        // Pending approvals are declined: their senders are dropped.
        self.approvals.lock().unwrap().clear();
        self.backend.close();
    }
}

/// What the page shows of a tool's output: the start of it.
fn summary(output: &str) -> String {
    const SHOWN: usize = 2000;
    if output.len() <= SHOWN {
        return output.to_string();
    }
    let mut end = SHOWN;
    while !output.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}… ({} bytes)", &output[..end], output.len())
}

/// The conversations of this desktop, and the providers it offers.
pub struct Chats {
    runner: Arc<dyn Runner>,
    providers: Vec<Arc<dyn Provider>>,
    sessions: Mutex<HashMap<String, Arc<ChatSession>>>,
}

impl Chats {
    pub fn new(runner: Arc<dyn Runner>, providers: Vec<Arc<dyn Provider>>) -> Chats {
        Chats { runner, providers, sessions: Mutex::new(HashMap::new()) }
    }

    pub fn providers(&self) -> Vec<ProviderStatus> {
        self.providers.iter().map(|p| p.status()).collect()
    }

    pub async fn start(&self, provider: &str) -> anyhow::Result<Arc<ChatSession>> {
        let Some(found) = self.providers.iter().find(|p| p.name() == provider) else {
            anyhow::bail!("no chat provider '{provider}'");
        };
        let status = found.status();
        if !status.available {
            anyhow::bail!("{} is not available: {}", status.title, status.detail);
        }
        let id = format!("chat_{}", uuid::Uuid::new_v4().simple());
        let backend = found.open(&id).await?;
        let session = Arc::new(ChatSession::new(id, found.name(), self.runner.clone(), backend));
        self.sessions.lock().unwrap().insert(session.id.clone(), session.clone());
        Ok(session)
    }

    pub fn get(&self, id: &str) -> Option<Arc<ChatSession>> {
        self.sessions.lock().unwrap().get(id).cloned()
    }

    /// Starts a turn: what the person said goes to the model, which answers in the events. With
    /// it goes what they have on screen (`view`), read at this moment; only what they said is
    /// shown as theirs. Refused while the previous turn is still going.
    pub fn send(&self, session: &Arc<ChatSession>, text: String, view: Option<View>) -> anyhow::Result<()> {
        if session.busy.swap(true, Ordering::SeqCst) {
            anyhow::bail!("the previous answer is not finished yet");
        }
        let session = session.clone();
        tokio::spawn(async move {
            session.emit(Event::User { text: text.clone() });
            let seen = session.look(view).await;
            match session.backend.send(&session, Turn { text, view: seen.clone() }).await {
                // A turn that failed may not have reached the model: it is told again next time.
                Ok(()) => {
                    if let Some(seen) = seen {
                        *session.told.lock().unwrap() = Some(seen);
                    }
                }
                Err(e) => {
                    tracing::warn!("chat {}: {e:#}", session.id);
                    session.emit(Event::Error { message: format!("{e:#}") });
                }
            }
            session.emit(Event::Done);
            session.busy.store(false, Ordering::SeqCst);
        });
        Ok(())
    }

    pub fn close(&self, id: &str) -> bool {
        match self.sessions.lock().unwrap().remove(id) {
            Some(session) => {
                session.close();
                true
            }
            None => false,
        }
    }

    pub fn close_all(&self) {
        for (_, session) in self.sessions.lock().unwrap().drain() {
            session.close();
        }
    }

    pub fn describe(&self, session: &ChatSession) -> Value {
        json!({
            "id": session.id, "provider": session.provider,
            "allow_changes": session.allows_changes(), "busy": session.busy(),
        })
    }
}
