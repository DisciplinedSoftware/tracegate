//! The owner's local API. Every route under `/api` is generated from the public operations of
//! the registry; the only hand-written routes are the two browser conveniences for documents
//! (multipart upload, raw download) and the service endpoints (health, sign-in).
//!
//! It listens on a loopback address, and answers only callers that present the access token of
//! this run: programs in an `Authorization: Bearer` header, the browser in a cookie it gets from a
//! one-time sign-in link the desktop opens. Only when the desktop is told to (`--remote`) does it
//! also answer other machines, on an address of its own and over TLS only: requests there carry
//! [`RemoteAccess`], must name one of its public host names, and get a `Secure` cookie.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

use axum::body::Bytes;
use axum::extract::{DefaultBodyLimit, Path, Query, Request, State};
use axum::http::{HeaderValue, Method, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, patch, post, put};
use axum::{Json, Router};
use serde_json::{Map, Value, json};
use tower_http::services::{ServeDir, ServeFile};

use crate::db::App;
use crate::error::AppError;
use crate::ops::{self, Op, attach::MAX_DOCUMENT_BYTES};

pub struct HttpOptions {
    /// Directory with the built frontend, served at `/`.
    pub static_dir: Option<PathBuf>,
    /// The access token of this run: every API and MCP call must present it.
    pub token: String,
    /// Routes the host adds under `/api` (the desktop's chats, at `/api/chat`): behind the same
    /// guard and the same token as the rest, outside the operations.
    pub mounted: Vec<(&'static str, Router)>,
}

pub const LOCAL_HOSTS: [&str; 3] = ["localhost", "127.0.0.1", "::1"];

/// Marks a request that came in on the address for other machines (`--remote`), over TLS: the
/// host names it may be addressed to there, and nothing else (a guard against DNS rebinding).
#[derive(Clone, Debug)]
pub struct RemoteAccess {
    pub hosts: Arc<Vec<String>>,
}

impl RemoteAccess {
    fn allows(&self, host: &str) -> bool {
        self.hosts.iter().any(|h| h.eq_ignore_ascii_case(host) || h.eq_ignore_ascii_case(host_name(host)))
    }
}

/// On the address for other machines, every request (the UI's files and MCP too) must be addressed
/// to one of its public host names.
async fn remote_host_guard(request: Request, next: Next) -> Response {
    if let Some(remote) = request.extensions().get::<RemoteAccess>() {
        let host = request.headers().get(header::HOST).and_then(|v| v.to_str().ok()).unwrap_or_default();
        if !remote.allows(host) {
            return AppError::Forbidden(format!("host '{host}' is not one this Tracegate answers to")).into_response();
        }
    }
    next.run(request).await
}

fn host_name(host: &str) -> &str {
    match host.strip_prefix('[') {
        Some(rest) => rest.split(']').next().unwrap_or(rest),
        None => host.rsplit_once(':').map(|(name, _)| name).unwrap_or(host),
    }
}

/// Tracegate has no login, so the browser must not let another web site act on it:
/// requests must be addressed to an expected host, and changes must come from this origin.
async fn guard(request: Request, next: Next) -> Response {
    let headers = request.headers();
    let text = |name: header::HeaderName| headers.get(name).and_then(|v| v.to_str().ok());
    let host = text(header::HOST).unwrap_or_default();
    let allowed = match request.extensions().get::<RemoteAccess>() {
        Some(remote) => remote.allows(host),
        None => LOCAL_HOSTS.iter().any(|a| *a == host || *a == host_name(host)),
    };
    if !allowed {
        return AppError::Forbidden(format!("host '{host}' is not allowed: it is not an address this Tracegate answers on"))
            .into_response();
    }
    if !matches!(*request.method(), Method::GET | Method::HEAD | Method::OPTIONS) {
        // Browsers state where a request comes from in Sec-Fetch-Site, which page scripts cannot set.
        // Older ones only send Origin; clients that are not browsers send neither.
        let foreign = match headers.get("sec-fetch-site").and_then(|v| v.to_str().ok()) {
            Some("same-origin" | "none") => false,
            Some(_) => true,
            None => text(header::ORIGIN).is_some_and(|o| o.split_once("://").map(|(_, authority)| authority) != Some(host)),
        };
        if foreign {
            return AppError::Forbidden(
                "changes are only accepted from Tracegate's own pages or from non-browser clients".into(),
            )
            .into_response();
        }
    }
    next.run(request).await
}

const SESSION_COOKIE: &str = "tracegate_token";

fn same_secret(a: &str, b: &str) -> bool {
    use sha2::{Digest, Sha256};
    // Comparing digests takes the same time whatever the input is.
    Sha256::digest(a.as_bytes()) == Sha256::digest(b.as_bytes())
}

fn presented_token(headers: &axum::http::HeaderMap) -> Option<String> {
    let text = |name: header::HeaderName| headers.get(name).and_then(|v| v.to_str().ok());
    if let Some(bearer) = text(header::AUTHORIZATION).and_then(|v| v.strip_prefix("Bearer ").or(v.strip_prefix("bearer "))) {
        return Some(bearer.trim().to_string());
    }
    text(header::COOKIE)?
        .split(';')
        .filter_map(|c| c.trim().split_once('='))
        .find(|(name, _)| *name == SESSION_COOKIE)
        .map(|(_, value)| value.to_string())
}

/// The access token of this run and the one-time sign-in tickets handed out so far.
struct Sessions {
    token: String,
    tickets: std::sync::Mutex<HashMap<String, std::time::Instant>>,
}

/// How long a sign-in link works, once.
const TICKET_LIFETIME: std::time::Duration = std::time::Duration::from_secs(120);

fn session_cookie(token: &str, remote: bool) -> Option<HeaderValue> {
    // No Max-Age: the token changes with every run of the desktop, so the cookie ends with the browser session.
    // From another machine, over TLS: the browser sends it over TLS only.
    let secure = if remote { "; Secure" } else { "" };
    HeaderValue::from_str(&format!("{SESSION_COOKIE}={token}; HttpOnly; SameSite=Strict; Path=/{secure}")).ok()
}

/// The API and MCP answer only callers that present the token of this run.
async fn authenticate(State(sessions): State<Arc<Sessions>>, request: Request, next: Next) -> Response {
    let path = request.uri().path();
    let protected = (path.starts_with("/api/") || path.starts_with("/mcp"))
        && !matches!(path, "/api/health" | "/api/session" | "/api/session/open");
    if protected && !presented_token(request.headers()).is_some_and(|t| same_secret(&t, &sessions.token)) {
        return AppError::Unauthorized("sign in again: open Tracegate from its launcher".into()).into_response();
    }
    next.run(request).await
}

async fn session(
    State(sessions): State<Arc<Sessions>>,
    remote: Option<axum::Extension<RemoteAccess>>,
    Json(body): Json<Value>,
) -> Response {
    let given = body["token"].as_str().unwrap_or_default();
    if !same_secret(given, &sessions.token) {
        return AppError::Unauthorized("that is not the access token".into()).into_response();
    }
    match session_cookie(&sessions.token, remote.is_some()) {
        Some(value) => ([(header::SET_COOKIE, value)], Json(json!({ "ok": true }))).into_response(),
        None => AppError::Internal("the access token cannot be stored in a cookie".into()).into_response(),
    }
}

/// A one-time sign-in ticket for a browser, for a caller that holds the token (the desktop, or
/// a second launch of it).
async fn ticket(State(sessions): State<Arc<Sessions>>) -> Response {
    let ticket = format!("{}{}", uuid::Uuid::new_v4().simple(), uuid::Uuid::new_v4().simple());
    let mut tickets = sessions.tickets.lock().unwrap_or_else(|e| e.into_inner());
    tickets.retain(|_, issued| issued.elapsed() < TICKET_LIFETIME);
    tickets.insert(ticket.clone(), std::time::Instant::now());
    Json(json!({ "ticket": ticket })).into_response()
}

/// Opens a sign-in link: the ticket is used up, the browser gets the session cookie and the UI.
async fn open_session(
    State(sessions): State<Arc<Sessions>>,
    remote: Option<axum::Extension<RemoteAccess>>,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    let given = query.get("ticket").map(String::as_str).unwrap_or_default();
    let issued = sessions.tickets.lock().unwrap_or_else(|e| e.into_inner()).remove(given);
    match (issued, session_cookie(&sessions.token, remote.is_some())) {
        (Some(at), Some(cookie)) if at.elapsed() < TICKET_LIFETIME => {
            let to = query.get("to").map(String::as_str).filter(|to| is_own_path(to)).unwrap_or("/");
            let to = HeaderValue::from_str(to).unwrap_or_else(|_| HeaderValue::from_static("/"));
            (StatusCode::SEE_OTHER, [(header::SET_COOKIE, cookie), (header::LOCATION, to)]).into_response()
        }
        _ => AppError::Unauthorized("this sign-in link was used already or is too old: open Tracegate from its launcher".into())
            .into_response(),
    }
}

/// A page of this desktop that a sign-in link may land on (`to`): a path here, never another site
/// (`//host`, `/\\host` and the like are refused).
fn is_own_path(to: &str) -> bool {
    to.starts_with('/') && !to.starts_with("//") && !to.contains('\\') && !to.chars().any(char::is_control)
}

impl IntoResponse for AppError {
    fn into_response(self) -> Response {
        let status = StatusCode::from_u16(self.status()).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
        if status.is_server_error() {
            tracing::error!("{self}");
        }
        let mut error = json!({ "code": self.code(), "message": self.to_string() });
        if let AppError::StepUp(_, asked) = &self {
            error["step_up"] = (**asked).clone();
        }
        (status, Json(json!({ "error": error }))).into_response()
    }
}

/// Query and path values arrive as text; turn them into the type the input schema asks for.
fn coerce(op: &Op, key: &str, raw: &str) -> Value {
    let ty = &op.schema["properties"][key]["type"];
    let has = |name: &str| ty == name || ty.as_array().is_some_and(|a| a.iter().any(|t| t == name));
    if has("boolean")
        && let Ok(b) = raw.parse::<bool>()
    {
        return json!(b);
    }
    if has("integer")
        && let Ok(n) = raw.parse::<i64>()
    {
        return json!(n);
    }
    if has("number")
        && let Ok(n) = raw.parse::<f64>()
    {
        return json!(n);
    }
    json!(raw)
}

pub(crate) async fn run(app: Arc<App>, name: &'static str, input: Value) -> Result<Value, AppError> {
    run_as(app, name, input, "rest").await
}

/// The header an agent's client (`tracegate mcp`, over stdio) sends with each call, so that the
/// desktop treats the call as an agent's. It can only mark a call as an agent's, never lift that.
pub const VIA_HEADER: &str = "x-tracegate-via";

fn source_of(headers: &axum::http::HeaderMap) -> &'static str {
    match headers.get(VIA_HEADER).and_then(|v| v.to_str().ok()) {
        Some(via) if via.eq_ignore_ascii_case("mcp") => "mcp",
        Some(via) if via.eq_ignore_ascii_case("chat") => "chat",
        _ => "rest",
    }
}

async fn run_as(app: Arc<App>, name: &'static str, input: Value, source: &'static str) -> Result<Value, AppError> {
    tokio::task::spawn_blocking(move || app.run(name, input, source))
        .await
        .map_err(|e| AppError::Internal(format!("operation panicked: {e}")))?
}

async fn dispatch(
    app: Arc<App>,
    source: &'static str,
    op: &'static Op,
    path: HashMap<String, String>,
    query: HashMap<String, String>,
    body: Bytes,
) -> Result<Json<Value>, AppError> {
    let mut input = Map::new();
    if !body.iter().all(u8::is_ascii_whitespace) {
        match serde_json::from_slice::<Value>(&body) {
            Ok(Value::Object(map)) => input = map,
            Ok(_) => return Err(AppError::invalid("the request body must be a JSON object")),
            Err(e) => return Err(AppError::invalid(format!("the request body is not valid JSON: {e}"))),
        }
    }
    for (k, v) in &query {
        input.insert(k.clone(), coerce(op, k, v));
    }
    for (k, v) in path {
        input.insert(k, json!(v));
    }
    run_as(app, op.name, Value::Object(input), source).await.map(Json)
}

/// What the owner says about itself at `/api/health`.
pub fn health() -> tracegate_types::Health {
    tracegate_types::Health {
        status: "ok".into(),
        name: "tracegate".into(),
        role: "owner".into(),
        version: env!("CARGO_PKG_VERSION").into(),
        schema_version: tracegate_types::SCHEMA_VERSION,
    }
}

pub fn router(app: Arc<App>, options: HttpOptions) -> Router {
    router_with_remote(app, options, &[])
}

/// The router, also for an address other machines reach (`--remote`): `remote_hosts` are the host
/// names it may be addressed to there. The requests that come in there carry [`RemoteAccess`].
pub fn router_with_remote(app: Arc<App>, options: HttpOptions, remote_hosts: &[String]) -> Router {
    assert!(options.token.len() >= 16, "the access token is too short");
    let sessions = Arc::new(Sessions { token: options.token.clone(), tickets: Default::default() });
    let mut api: Router<Arc<App>> = Router::new()
        .route("/health", get(|| async { Json(health()) }))
        .route("/session", post(session).with_state(sessions.clone()))
        .route("/session/ticket", post(ticket).with_state(sessions.clone()))
        .route("/session/open", get(open_session).with_state(sessions.clone()))
        .route("/openapi.json", get(|| async { Json(ops::openapi()) }))
        .merge(crate::transfer::routes());
    for op in ops::surface() {
        let handler = move |State(app): State<Arc<App>>,
                            headers: axum::http::HeaderMap,
                            path: Option<Path<HashMap<String, String>>>,
                            Query(query): Query<HashMap<String, String>>,
                            body: Bytes| async move {
            dispatch(app, source_of(&headers), op, path.map(|p| p.0).unwrap_or_default(), query, body).await
        };
        let method_router = match op.method {
            "GET" => get(handler),
            "POST" => post(handler),
            "PUT" => put(handler),
            "PATCH" => patch(handler),
            "DELETE" => delete(handler),
            other => panic!("operation {} has unsupported method {other}", op.name),
        };
        api = api.route(op.path, method_router);
    }
    for (path, routes) in options.mounted {
        api = api.nest_service(path, routes);
    }
    let api = api
        .fallback(|| async { AppError::NotFound("no such API route; see /api/openapi.json".into()) })
        .layer(DefaultBodyLimit::max(MAX_DOCUMENT_BYTES * 3 / 2))
        .layer(middleware::from_fn(guard));

    let mut router = Router::new().nest("/api", api).with_state(app.clone()).nest_service(
        "/mcp",
        crate::mcp::http_service(app, LOCAL_HOSTS.iter().map(|h| h.to_string()).chain(remote_hosts.iter().cloned()).collect()),
    );
    if let Some(dir) = options.static_dir {
        let index = dir.join("index.html");
        router = router.fallback_service(ServeDir::new(dir).fallback(ServeFile::new(index)));
    }
    router
        .layer(middleware::from_fn_with_state(sessions, authenticate))
        .layer(middleware::from_fn(remote_host_guard))
        .layer(tower_http::trace::TraceLayer::new_for_http())
}
