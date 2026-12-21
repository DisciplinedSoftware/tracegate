//! Moving file content in and out over HTTP without holding it in memory: resumable uploads into
//! the blob store, form uploads, and downloads with range requests.
//!
//! ```text
//! POST   /api/uploads                 {size?, sha256?}         → 201 {id, received: 0, …}
//! PUT    /api/uploads/{id}?offset=N   <bytes>                  → {id, received}   409 if N ≠ received
//! GET    /api/uploads/{id}                                     → {id, received}   (where to go on)
//! POST   /api/uploads/{id}/finish     {sha256?, name, item_id…} → the document (as document_add)
//! DELETE /api/uploads/{id}                                     → 204
//! ```
//!
//! An upload interrupted mid-way keeps what arrived: ask where it stands and send the rest. Its
//! SHA-256 and length are computed from the stored bytes when it is finished, and checked against
//! what was declared; content already stored is kept once.

use std::io::{self, Read};
use std::sync::Arc;

use axum::body::{Body, Bytes};
use axum::extract::{DefaultBodyLimit, Multipart, Path, Query, Request, State};
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post, put};
use axum::{Json, Router};
use futures_util::{Stream, StreamExt};
use serde::Deserialize;
use serde_json::{Map, Value, json};
use tokio::sync::mpsc;
use tower::ServiceExt;
use tower_http::services::ServeFile;

use crate::blobstore::Upload;
use crate::db::App;
use crate::error::AppError;
use crate::ops::storage::blob_error;

pub fn routes() -> Router<Arc<App>> {
    Router::new()
        .route("/uploads", post(begin))
        .route("/uploads/{upload_id}", put(append).get(status).delete(abort).layer(DefaultBodyLimit::disable()))
        .route("/uploads/{upload_id}/finish", post(finish))
        .route("/documents/upload", post(form_upload).layer(DefaultBodyLimit::disable()))
        .route("/documents/{document_id}/content", get(download))
}

/// What the blocking writer reads: the chunks the request body gives, as they arrive. The channel
/// is small, so a slow disk slows the sender instead of filling memory.
struct ChannelReader {
    rx: mpsc::Receiver<io::Result<Bytes>>,
    buf: Bytes,
}

impl Read for ChannelReader {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        while self.buf.is_empty() {
            match self.rx.blocking_recv() {
                Some(Ok(chunk)) => self.buf = chunk,
                Some(Err(e)) => return Err(e),
                None => return Ok(0),
            }
        }
        let n = out.len().min(self.buf.len());
        out[..n].copy_from_slice(&self.buf.split_to(n));
        Ok(n)
    }
}

async fn append_stream<S, E>(app: Arc<App>, id: String, offset: u64, mut stream: S) -> Result<Upload, AppError>
where
    S: Stream<Item = Result<Bytes, E>> + Unpin,
    E: std::fmt::Display,
{
    let (tx, rx) = mpsc::channel(4);
    let writer = tokio::task::spawn_blocking(move || app.blobs.append(&id, offset, &mut ChannelReader { rx, buf: Bytes::new() }));
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(|e| io::Error::new(io::ErrorKind::ConnectionAborted, e.to_string()));
        let broken = chunk.is_err();
        // The writer stopped (it failed): its error is the answer.
        if tx.send(chunk).await.is_err() || broken {
            break;
        }
    }
    drop(tx);
    writer.await.map_err(|e| AppError::Internal(e.to_string()))?.map_err(blob_error)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct BeginInput {
    size: Option<u64>,
    sha256: Option<String>,
}

async fn begin(State(app): State<Arc<App>>, body: Bytes) -> Result<Response, AppError> {
    let input: BeginInput = if body.iter().all(u8::is_ascii_whitespace) {
        BeginInput { size: None, sha256: None }
    } else {
        serde_json::from_slice(&body).map_err(|e| AppError::invalid(format!("invalid input: {e}")))?
    };
    if let Some(sha) = &input.sha256
        && !crate::blobstore::is_sha256(sha)
    {
        return Err(AppError::invalid("sha256 must be 64 lower-case hex digits"));
    }
    let upload = app.blobs.begin(input.size, input.sha256.as_deref()).map_err(blob_error)?;
    Ok((StatusCode::CREATED, Json(upload)).into_response())
}

async fn status(State(app): State<Arc<App>>, Path(id): Path<String>) -> Result<Json<Upload>, AppError> {
    Ok(Json(app.blobs.upload(&id).map_err(blob_error)?))
}

#[derive(Deserialize)]
struct Offset {
    offset: Option<u64>,
}

async fn append(
    State(app): State<Arc<App>>,
    Path(id): Path<String>,
    Query(at): Query<Offset>,
    body: Body,
) -> Result<Json<Upload>, AppError> {
    let offset = at
        .offset
        .ok_or_else(|| AppError::invalid("give ?offset= : where this part starts (the `received` of GET /api/uploads/{id})"))?;
    Ok(Json(append_stream(app, id, offset, body.into_data_stream()).await?))
}

async fn abort(State(app): State<Arc<App>>, Path(id): Path<String>) -> Result<StatusCode, AppError> {
    app.blobs.upload(&id).map_err(blob_error)?;
    app.blobs.abort(&id).map_err(blob_error)?;
    Ok(StatusCode::NO_CONTENT)
}

/// Finishes an upload (its digest checked as it is computed, outside any transaction), then
/// records the document, as document_add does.
async fn finish(State(app): State<Arc<App>>, Path(id): Path<String>, body: Bytes) -> Result<Response, AppError> {
    let mut input: Map<String, Value> = if body.iter().all(u8::is_ascii_whitespace) {
        Map::new()
    } else {
        match serde_json::from_slice(&body) {
            Ok(Value::Object(map)) => map,
            _ => return Err(AppError::invalid("the request body must be a JSON object")),
        }
    };
    let declared = match input.remove("sha256") {
        Some(Value::String(s)) => Some(s),
        None | Some(Value::Null) => None,
        Some(_) => return Err(AppError::invalid("sha256 must be a string")),
    };
    let store = app.clone();
    let blob = tokio::task::spawn_blocking(move || store.blobs.finish(&id, declared.as_deref()))
        .await
        .map_err(|e| AppError::Internal(e.to_string()))?
        .map_err(blob_error)?;
    input.insert("blob_sha256".into(), json!(blob.sha256));
    let doc = crate::http::run(app, "document_add", Value::Object(input)).await.map_err(|e| match e {
        // The content is stored: the document can still be recorded with blob_sha256.
        AppError::Invalid(m) => {
            AppError::Invalid(format!("{m} (the content is stored as {}; add it with document_add and blob_sha256)", blob.sha256))
        }
        other => other,
    })?;
    Ok((StatusCode::CREATED, Json(doc)).into_response())
}

/// A form upload (`file` and the document's fields), streamed into the store.
async fn form_upload(State(app): State<Arc<App>>, mut form: Multipart) -> Result<Json<Value>, AppError> {
    let mut input = Map::new();
    let bad = |e: axum::extract::multipart::MultipartError| AppError::invalid(format!("invalid upload: {e}"));
    while let Some(field) = form.next_field().await.map_err(bad)? {
        let name = field.name().unwrap_or_default().to_string();
        if name == "file" {
            if let Some(n) = field.file_name() {
                input.entry("name").or_insert(json!(n));
            }
            if let Some(m) = field.content_type().filter(|m| *m != "application/octet-stream") {
                input.entry("media_type").or_insert(json!(m));
            }
            let upload = app.blobs.begin(None, None).map_err(blob_error)?;
            let id = upload.id.clone();
            if let Err(e) = append_stream(app.clone(), id.clone(), 0, field).await {
                let _ = app.blobs.abort(&id);
                return Err(e);
            }
            let store = app.clone();
            let blob = tokio::task::spawn_blocking(move || store.blobs.finish(&id, None))
                .await
                .map_err(|e| AppError::Internal(e.to_string()))?
                .map_err(blob_error)?;
            input.insert("blob_sha256".into(), json!(blob.sha256));
        } else if matches!(
            name.as_str(),
            "process_id" | "item_id" | "node_id" | "visit_id" | "name" | "description" | "author" | "media_type" | "ask"
        ) {
            let text = field.text().await.map_err(bad)?;
            if !text.is_empty() {
                input.insert(name, json!(text));
            }
        }
    }
    if !input.contains_key("blob_sha256") {
        return Err(AppError::invalid("the form needs a `file` field"));
    }
    crate::http::run(app, "document_add", Value::Object(input)).await.map(Json)
}

/// The content of a file document, streamed, with range requests (`Range: bytes=…`).
async fn download(State(app): State<Arc<App>>, Path(document_id): Path<String>, request: Request) -> Result<Response, AppError> {
    let doc = crate::http::run(app.clone(), "document_get", json!({ "document_id": document_id })).await?;
    if doc["kind"] == "link" {
        return Err(AppError::invalid("this document is a link; open its url instead"));
    }
    let sha256 = doc["sha256"].as_str().unwrap_or_default();
    if !app.blobs.exists(sha256) {
        return Err(AppError::Internal(format!("the content of '{document_id}' is missing from the store")));
    }
    let served = ServeFile::new(app.blobs.path(sha256)).oneshot(request).await.unwrap_or_else(|e| match e {});
    let mut response = served.map(Body::new);
    let media = doc["media_type"].as_str().unwrap_or("application/octet-stream");
    // Uploaded files are untrusted: only passive formats are shown inline, and never as active content.
    let (served_as, disposition) = match media {
        "image/png" | "image/jpeg" | "image/gif" | "application/pdf" => (media, "inline"),
        m if m.starts_with("text/") || matches!(m, "application/json" | "application/yaml" | "application/xml") => {
            ("text/plain; charset=utf-8", "inline")
        }
        _ => ("application/octet-stream", "attachment"),
    };
    let file_name: String =
        doc["name"].as_str().unwrap_or("document").chars().filter(|c| !c.is_control() && *c != '"' && *c != '\\').collect();
    let headers = response.headers_mut();
    let value = |s: &str| HeaderValue::from_str(s).unwrap_or(HeaderValue::from_static("attachment"));
    headers.insert(header::CONTENT_TYPE, value(served_as));
    headers.insert(
        header::CONTENT_DISPOSITION,
        value(&format!("{disposition}; filename=\"{}\"", file_name.replace(|c: char| !c.is_ascii(), "_"))),
    );
    headers.insert(header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    headers.insert(header::CONTENT_SECURITY_POLICY, HeaderValue::from_static("sandbox; default-src 'none'"));
    headers.insert("x-content-sha256", value(sha256));
    Ok(response)
}
