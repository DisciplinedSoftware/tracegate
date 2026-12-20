//! The desktop that owns a workspace, as other programs on the same machine find it.
//!
//! The owner holds the store's lock (see [`crate::db::App::open`]) and, while it runs, writes
//! `owner.json` beside the store: the loopback address of its API and the access token of this
//! run. A program that wants to work on the workspace (`tracegate mcp`, a second launch, an
//! external responder) reads that file and calls the owner. It never opens the store itself, so
//! there is only ever one engine per workspace.

use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::error::{AppError, Result};
use crate::ops::{self, Runner};

pub const OWNER_FILE: &str = "owner.json";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OwnerInfo {
    /// The owner's process.
    pub pid: u32,
    /// Where its API answers, e.g. `http://127.0.0.1:8787`. Always a loopback address.
    pub url: String,
    /// The access token of this run. Readable by the owner's user only.
    pub token: String,
    pub workspace_id: String,
    pub started_at: String,
    /// Where other machines reach it (`--remote`), over TLS, as their browsers address it, e.g.
    /// `https://pc.example.lan:8443`. None when it serves this machine only (the default).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remote_url: Option<String>,
}

pub fn owner_file(data_dir: &Path) -> PathBuf {
    data_dir.join(OWNER_FILE)
}

/// Writes `owner.json`, readable and writable by the current user only.
pub fn write_owner_info(data_dir: &Path, info: &OwnerInfo) -> std::io::Result<()> {
    let path = owner_file(data_dir);
    let temporary = path.with_extension("tmp");
    let _ = std::fs::remove_file(&temporary);
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    {
        use std::io::Write;
        let mut file = options.open(&temporary)?;
        file.write_all(serde_json::to_string_pretty(info).unwrap_or_default().as_bytes())?;
        file.sync_all()?;
    }
    std::fs::rename(&temporary, &path)
}

pub fn read_owner_info(data_dir: &Path) -> Option<OwnerInfo> {
    serde_json::from_str(&std::fs::read_to_string(owner_file(data_dir)).ok()?).ok()
}

pub fn remove_owner_info(data_dir: &Path) {
    let _ = std::fs::remove_file(owner_file(data_dir));
}

/// Calls the operations of a running owner over its local API.
pub struct OwnerClient {
    pub base: String,
    token: String,
    agent: ureq::Agent,
    remote: Option<String>,
}

impl OwnerClient {
    pub fn new(info: &OwnerInfo) -> OwnerClient {
        let agent =
            ureq::Agent::config_builder().http_status_as_error(false).timeout_global(Some(Duration::from_secs(300))).build();
        OwnerClient {
            base: info.url.trim_end_matches('/').to_string(),
            token: info.token.clone(),
            agent: agent.into(),
            remote: info.remote_url.clone(),
        }
    }

    /// The owner of the workspace in `data_dir`, when one runs and answers.
    pub fn find(data_dir: &Path) -> Option<OwnerClient> {
        let client = OwnerClient::new(&read_owner_info(data_dir)?);
        client.health().ok().map(|_| client)
    }

    fn url(&self, path: &str) -> String {
        format!("{}/api{path}", self.base)
    }

    pub fn health(&self) -> Result<Value> {
        let mut answer = self.agent.get(self.url("/health")).call().map_err(|e| AppError::Internal(e.to_string()))?;
        let value: Value = answer.body_mut().read_json().map_err(|e| AppError::Internal(e.to_string()))?;
        if value["name"] == "tracegate" && value["role"] == "owner" {
            Ok(value)
        } else {
            Err(AppError::Internal(format!("{} is not a Tracegate desktop", self.base)))
        }
    }

    /// A one-time link that signs a browser in to the owner's UI. It names the desktop as
    /// `localhost`, not by its loopback address: passkeys (see `stepup`) work only on a named host.
    /// Programs keep the address `owner.json` gives.
    /// Asks the desktop to show its UI (its window, or the browser): a second start on this machine.
    pub fn show(&self) -> Result<()> {
        let answer = self
            .agent
            .post(self.url("/desktop/show"))
            .header("authorization", format!("Bearer {}", self.token))
            .send_empty()
            .map_err(|e| AppError::Internal(format!("Tracegate does not answer: {e}")))?;
        match answer.status().as_u16() {
            204 => Ok(()),
            status => Err(AppError::Internal(format!("Tracegate did not show itself ({status})"))),
        }
    }

    pub fn sign_in_link(&self) -> Result<String> {
        let mut answer = self
            .agent
            .post(self.url("/session/ticket"))
            .header("authorization", format!("Bearer {}", self.token))
            .send_empty()
            .map_err(|e| AppError::Internal(e.to_string()))?;
        let value: Value = answer.body_mut().read_json().map_err(|e| AppError::Internal(e.to_string()))?;
        let ticket = value["ticket"].as_str().ok_or_else(|| AppError::Internal("the desktop gave no sign-in ticket".into()))?;
        Ok(format!("{}/api/session/open?ticket={ticket}", browser_base(&self.base)))
    }

    /// The same, for a browser on another machine: at the address it reaches the desktop by
    /// (`--remote`). None when the desktop serves this machine only.
    pub fn remote_sign_in_link(&self) -> Option<Result<String>> {
        let remote = self.remote.clone()?;
        Some(self.sign_in_link().map(|link| match link.split_once("/api/session/open?") {
            Some((_, ticket)) => format!("{remote}/api/session/open?{ticket}"),
            None => link,
        }))
    }
}

/// The address the browser is sent to: a loopback address as `localhost`, with its port.
pub fn browser_base(base: &str) -> String {
    for loopback in ["http://127.0.0.1", "http://[::1]"] {
        if let Some(rest) = base.strip_prefix(loopback)
            && (rest.is_empty() || rest.starts_with(':') || rest.starts_with('/'))
        {
            return format!("http://localhost{rest}");
        }
    }
    base.to_string()
}

fn query_text(value: &Value) -> String {
    match value {
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

fn encode(text: &str) -> String {
    let mut out = String::new();
    for b in text.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

impl Runner for OwnerClient {
    /// Calls one operation by name; the route comes from the same registry the owner uses.
    fn call(&self, name: &str, input: Value, source: &'static str) -> Result<Value> {
        let op = ops::find_public(name).ok_or_else(|| AppError::NotFound(format!("unknown operation '{name}'")))?;
        let mut fields: Map<String, Value> = input.as_object().cloned().unwrap_or_default();
        let mut path = String::new();
        for part in op.path.split('/').filter(|p| !p.is_empty()) {
            path.push('/');
            match part.strip_prefix('{').and_then(|p| p.strip_suffix('}')) {
                Some(param) => path.push_str(&encode(&fields.remove(param).as_ref().map(query_text).unwrap_or_default())),
                None => path.push_str(part),
            }
        }
        let in_query = matches!(op.method, "GET" | "DELETE");
        if in_query && !fields.is_empty() {
            let query: Vec<String> = fields
                .iter()
                .filter(|(_, v)| !v.is_null())
                .map(|(k, v)| format!("{}={}", encode(k), encode(&query_text(v))))
                .collect();
            path.push('?');
            path.push_str(&query.join("&"));
        }
        let url = self.url(&path);
        let unreachable = |e: ureq::Error| AppError::Internal(format!("the desktop at {} did not answer: {e}", self.base));
        let bearer = format!("Bearer {}", self.token);
        // An agent's call says so: the desktop refuses it what is a person's to do.
        let via = if matches!(source, "mcp" | "chat") { source } else { "" };
        let h = crate::http::VIA_HEADER;
        let mut response = match op.method {
            "GET" => self.agent.get(&url).header("authorization", &bearer).header(h, via).call(),
            "DELETE" => self.agent.delete(&url).header("authorization", &bearer).header(h, via).call(),
            "POST" => self.agent.post(&url).header("authorization", &bearer).header(h, via).send_json(Value::Object(fields)),
            "PUT" => self.agent.put(&url).header("authorization", &bearer).header(h, via).send_json(Value::Object(fields)),
            "PATCH" => self.agent.patch(&url).header("authorization", &bearer).header(h, via).send_json(Value::Object(fields)),
            other => return Err(AppError::Internal(format!("unsupported method {other}"))),
        }
        .map_err(unreachable)?;
        let status = response.status().as_u16();
        let value: Value = response.body_mut().read_json().unwrap_or(Value::Null);
        if (200..300).contains(&status) {
            return Ok(value);
        }
        let message = value["error"]["message"].as_str().map(str::to_string).unwrap_or_else(|| format!("HTTP {status}"));
        Err(match status {
            404 => AppError::NotFound(message),
            400 | 422 => AppError::Invalid(message),
            409 => AppError::Conflict(message),
            403 => AppError::Forbidden(message),
            401 => AppError::Unauthorized(message),
            _ => AppError::Internal(message),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::browser_base;

    #[test]
    fn the_browser_is_sent_to_localhost() {
        assert_eq!(browser_base("http://127.0.0.1:8787"), "http://localhost:8787");
        assert_eq!(browser_base("http://[::1]:8787"), "http://localhost:8787");
        assert_eq!(browser_base("http://localhost:8787"), "http://localhost:8787");
        assert_eq!(browser_base("http://127.0.0.10:8787"), "http://127.0.0.10:8787");
    }
}
