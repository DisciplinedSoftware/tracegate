//! Checks made before anything is published: credentials in records and in evidence.
//!
//! No scanner can prove a file holds no secret. What it can read, it checks for the usual shapes
//! of credentials; what it cannot read (binary or very large files) a person reviews: publish it
//! or withhold it. A finding blocks the publication until it is corrected, or a person says it is
//! not a secret, with a reason.

use std::sync::OnceLock;

use regex::Regex;
use serde_json::{Value, json};

use crate::snapshot::sha256_hex;

/// Evidence larger than this is not read: a person reviews it.
pub const MAX_SCANNED: u64 = 8 * 1024 * 1024;

fn patterns() -> &'static [(&'static str, Regex)] {
    static P: OnceLock<Vec<(&'static str, Regex)>> = OnceLock::new();
    P.get_or_init(|| {
        [
            ("private key", r"-----BEGIN (?:[A-Z0-9]+ )*PRIVATE KEY-----"),
            ("AWS access key", r"\b(?:AKIA|ASIA)[0-9A-Z]{16}\b"),
            ("GitHub token", r"\b(?:gh[pousr]_[A-Za-z0-9]{30,}|github_pat_[A-Za-z0-9_]{30,})"),
            ("Slack token", r"\bxox[abprs]-[A-Za-z0-9-]{10,}"),
            ("API key", r"\bsk-(?:ant-|proj-)?[A-Za-z0-9_-]{20,}"),
            ("Tracegate credential", r"\btg[pvs]_[0-9a-f]{64}\b"),
            ("password in a URL", r#"\b[a-zA-Z][a-zA-Z0-9+.-]*://[^/\s:@"'\\]+:[^/\s@"'\\]+@"#),
            ("authorization header", r#"(?i)\b(?:proxy-)?authorization\b["']?\s*[:=]\s*["']?(?:bearer|basic|token)\s+[A-Za-z0-9._~+/=-]{8,}"#),
            ("bearer token", r"(?i)\bbearer\s+[A-Za-z0-9._~+/-]{20,}"),
            (
                "secret value",
                r#"(?i)\b(?:password|passwd|pwd|secret|client[_-]?secret|api[_-]?key|access[_-]?key|private[_-]?key)\b["']?\s*[:=]\s*["']?([^\s"',;}{]{6,})"#,
            ),
        ]
        .into_iter()
        .map(|(name, re)| (name, Regex::new(re).expect("pattern")))
        .collect()
    })
}

/// A value that refers to a secret instead of holding it: `${TOKEN}`, `{{ secret }}`, `env:NAME`.
fn symbolic(value: &str) -> bool {
    let v = value.trim_matches(|c| c == '"' || c == '\'');
    v.starts_with('$')
        || v.starts_with('{')
        || v.starts_with('<')
        || v.starts_with('*')
        || ["env:", "secret:", "vault:", "keyring:", "op://"].iter().any(|p| v.to_ascii_lowercase().starts_with(p))
}

/// What looks like a credential in `text`, for the object `object`.
pub fn scan(object: &str, text: &str) -> Vec<Value> {
    let mut found = Vec::new();
    for (kind, re) in patterns() {
        for m in re.captures_iter(text) {
            let whole = m.get(0).expect("match");
            if let Some(value) = m.get(1)
                && symbolic(value.as_str())
            {
                continue;
            }
            let matched = whole.as_str();
            let shown: String = matched.chars().take(6).collect();
            found.push(json!({
                "object": object,
                "kind": kind,
                // Enough to find it, never the secret itself.
                "excerpt": format!("{shown}…"),
                "at": text[..whole.start()].chars().count(),
                "fingerprint": &sha256_hex(format!("{kind}\u{0}{matched}").as_bytes())[..16],
            }));
        }
    }
    found
}

/// Keys whose string values are secrets whatever they look like.
fn secret_key(key: &str) -> bool {
    let k = key.to_ascii_lowercase().replace('-', "_");
    [
        "password",
        "passwd",
        "pwd",
        "secret",
        "client_secret",
        "api_key",
        "apikey",
        "access_key",
        "private_key",
        "token",
        "credential",
    ]
    .iter()
    .any(|s| k == *s || k.ends_with(&format!("_{s}")))
}

/// `value` with what looks like a credential replaced by `<redacted>`: for what is kept for
/// good (the audit log), so that a secret typed by mistake is not in the history.
pub fn redact(value: &Value) -> Value {
    match value {
        Value::Object(map) => Value::Object(
            map.iter()
                .map(|(k, v)| match v {
                    Value::String(s) if secret_key(k) && !symbolic(s) => (k.clone(), json!("<redacted>")),
                    other => (k.clone(), redact(other)),
                })
                .collect(),
        ),
        Value::Array(items) => Value::Array(items.iter().map(redact).collect()),
        Value::String(s) => {
            let mut out = s.clone();
            for (_, re) in patterns() {
                out = re.replace_all(&out, "<redacted>").into_owned();
            }
            Value::String(out)
        }
        other => other.clone(),
    }
}

/// Whether bytes can be read as text.
pub fn readable(bytes: &[u8]) -> Option<&str> {
    let text = std::str::from_utf8(bytes).ok()?;
    let control = text.chars().filter(|c| c.is_control() && !matches!(c, '\n' | '\r' | '\t')).count();
    (control * 100 <= text.len().max(1)).then_some(text)
}

/// What the checks found in stored content, by its digest: `None` when it cannot be read as text
/// (or is too large to check). Content never changes under its digest, so each is read and
/// checked once per run of the desktop, not at every revision.
pub fn scan_stored(sha256: &str, read: impl FnOnce() -> Option<Vec<u8>>) -> Option<Vec<serde_json::Value>> {
    use std::collections::HashMap;
    use std::sync::{Mutex, OnceLock};
    static SEEN: OnceLock<Mutex<HashMap<String, Option<Vec<serde_json::Value>>>>> = OnceLock::new();
    let seen = SEEN.get_or_init(Default::default);
    if let Some(known) = seen.lock().unwrap_or_else(|e| e.into_inner()).get(sha256) {
        return known.clone();
    }
    let bytes = read()?;
    let verdict = readable(&bytes).map(|text| scan(&format!("blob:{sha256}"), text));
    seen.lock().unwrap_or_else(|e| e.into_inner()).insert(sha256.to_string(), verdict.clone());
    verdict
}
