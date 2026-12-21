//! `/api/chat`: mounted by the desktop inside its API, so behind the same guard and token.

use std::convert::Infallible;
use std::sync::Arc;

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::sse::{Event as SseEvent, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use futures::{Stream, StreamExt, stream};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio_stream::wrappers::BroadcastStream;

use crate::session::{Chats, Event};
use crate::view::View;

/// Errors look like the rest of the API's: `{"error": {"code", "message"}}`.
fn problem(status: StatusCode, message: impl Into<String>) -> Response {
    let code = match status {
        StatusCode::NOT_FOUND => "not_found",
        StatusCode::CONFLICT => "conflict",
        StatusCode::BAD_REQUEST => "invalid",
        _ => "error",
    };
    (status, Json(json!({ "error": { "code": code, "message": message.into() } }))).into_response()
}

fn not_found() -> Response {
    problem(StatusCode::NOT_FOUND, "no such conversation")
}

pub fn router(chats: Arc<Chats>) -> Router {
    Router::new()
        .route("/providers", get(providers))
        .route("/sessions", post(start))
        .route("/sessions/{id}", get(describe).patch(update).delete(close))
        .route("/sessions/{id}/messages", post(send))
        .route("/sessions/{id}/events", get(events))
        .route("/sessions/{id}/approvals/{approval}", post(decide))
        .route("/sessions/{id}/tools/{name}", post(tool))
        .fallback(|| async { problem(StatusCode::NOT_FOUND, "no such chat route") })
        .with_state(chats)
}

async fn providers(State(chats): State<Arc<Chats>>) -> Json<Value> {
    // A provider's status may look for a program or a sign-in on disk.
    let list = tokio::task::spawn_blocking(move || chats.providers()).await.unwrap_or_default();
    Json(json!({ "providers": list }))
}

#[derive(Deserialize)]
struct Start {
    provider: String,
}

async fn start(State(chats): State<Arc<Chats>>, Json(body): Json<Start>) -> Response {
    match chats.start(&body.provider).await {
        Ok(session) => (StatusCode::CREATED, Json(chats.describe(&session))).into_response(),
        Err(e) => problem(StatusCode::CONFLICT, format!("{e:#}")),
    }
}

async fn describe(State(chats): State<Arc<Chats>>, Path(id): Path<String>) -> Response {
    match chats.get(&id) {
        Some(session) => {
            let mut body = chats.describe(&session);
            body["events"] = json!(session.events());
            Json(body).into_response()
        }
        None => not_found(),
    }
}

#[derive(Deserialize)]
struct Update {
    allow_changes: bool,
}

async fn update(State(chats): State<Arc<Chats>>, Path(id): Path<String>, Json(body): Json<Update>) -> Response {
    match chats.get(&id) {
        Some(session) => {
            session.set_allow_changes(body.allow_changes);
            Json(chats.describe(&session)).into_response()
        }
        None => not_found(),
    }
}

async fn close(State(chats): State<Arc<Chats>>, Path(id): Path<String>) -> Response {
    if chats.close(&id) { StatusCode::NO_CONTENT.into_response() } else { not_found() }
}

#[derive(Deserialize)]
struct Message {
    text: String,
    /// What the person has on screen as they say it: the model is told, the conversation shows
    /// only `text`.
    #[serde(default)]
    view: Option<View>,
}

async fn send(State(chats): State<Arc<Chats>>, Path(id): Path<String>, Json(body): Json<Message>) -> Response {
    let Some(session) = chats.get(&id) else { return not_found() };
    if body.text.trim().is_empty() {
        return problem(StatusCode::BAD_REQUEST, "say something");
    }
    match chats.send(&session, body.text, body.view) {
        Ok(()) => (StatusCode::ACCEPTED, Json(chats.describe(&session))).into_response(),
        Err(e) => problem(StatusCode::CONFLICT, format!("{e:#}")),
    }
}

#[derive(Deserialize)]
struct Decision {
    allow: bool,
}

async fn decide(
    State(chats): State<Arc<Chats>>,
    Path((id, approval)): Path<(String, String)>,
    Json(body): Json<Decision>,
) -> Response {
    let Some(session) = chats.get(&id) else { return not_found() };
    if session.decide(&approval, body.allow) {
        Json(json!({ "approval": approval, "allowed": body.allow })).into_response()
    } else {
        problem(StatusCode::NOT_FOUND, "this change is not waiting for an answer")
    }
}

/// A tool call of an agent that reaches Tracegate over MCP (`tracegate mcp --chat`): run as the
/// conversation's own, after the person allows a change.
async fn tool(State(chats): State<Arc<Chats>>, Path((id, name)): Path<(String, String)>, Json(input): Json<Value>) -> Response {
    let Some(session) = chats.get(&id) else { return not_found() };
    let call_id = format!("mcp_{}", uuid::Uuid::new_v4().simple());
    let (ok, output) = session.call_tool(&call_id, &name, input).await;
    Json(json!({ "ok": ok, "output": output })).into_response()
}

fn sse(event: &Event) -> Result<SseEvent, Infallible> {
    Ok(SseEvent::default().json_data(event).unwrap_or_else(|_| SseEvent::default().data("{}")))
}

/// The conversation so far, then each event as it happens.
async fn events(State(chats): State<Arc<Chats>>, Path(id): Path<String>) -> Response {
    let Some(session) = chats.get(&id) else { return not_found() };
    let (past, live) = session.subscribe();
    let past = stream::iter(past.iter().map(sse).collect::<Vec<_>>());
    // A page that falls too far behind loses events: it reloads the conversation instead.
    let live = tokio_stream::StreamExt::map_while(BroadcastStream::new(live), |e| e.ok()).map(|e| sse(&e));
    let all: std::pin::Pin<Box<dyn Stream<Item = Result<SseEvent, Infallible>> + Send>> = Box::pin(past.chain(live));
    Sse::new(all).keep_alive(KeepAlive::default()).into_response()
}
