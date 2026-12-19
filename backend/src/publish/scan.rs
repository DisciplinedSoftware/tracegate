//! Checks made before anything is published: credentials in records and in evidence.
//!
//! No scanner can prove a file holds no secret. What it can read, it checks four ways:
//! - the secrets this machine holds (a publisher credential, environment variables named like a
//!   secret), found wherever they appear, whatever they look like: compared by hash, so the
//!   scanner keeps none of them;
//! - the usual shapes of credentials (a private key, an AWS key, a GitHub token…);
//! - a value next to a word that announces one (`password=`, `token:`, `Authorization:`…);
//! - a long string that looks random (high entropy), the way generated keys do.
//!
//! What it cannot read (binary or very large files) a person reviews: publish it or withhold it.
//! A finding blocks the publication until it is corrected, or a person says it is not a secret,
//! with a reason (kept with who said it, by the finding's fingerprint: never the value).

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
                r#"(?i)\b(?:password|passwd|pwd|passphrase|secret|client[_-]?secret|api[_-]?key|access[_-]?key|private[_-]?key|(?:access|auth|refresh|api|bearer|session)?[_-]?token|credentials?)\b["']?\s*[:=]\s*["']?([^\s"',;}{]{6,})"#,
            ),
            ("authorization value", r#"(?i)\b(?:proxy-)?authorization\b["']?\s*[:=]\s*["']?([^\s"',;}{]{12,})"#),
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

/// The secrets this machine holds, as the scanner knows them: per length, a rolling hash and the
/// SHA-256 of each, never the value. Built from where the desktop keeps or is given secrets.
#[derive(Default, Clone)]
pub struct Known {
    /// length → (rolling hash, SHA-256) of each secret of that length.
    by_len: std::collections::BTreeMap<usize, Vec<(u64, [u8; 32])>>,
}

/// Names of environment variables that hold secrets.
fn secret_name(name: &str) -> bool {
    let n = name.to_ascii_uppercase();
    ["TOKEN", "KEY", "SECRET", "PASSWORD", "PASSWD", "CREDENTIAL"].iter().any(|w| n.contains(w))
}

const BASE: u64 = 1_099_511_628_211;

fn roll(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0u64, |h, b| h.wrapping_mul(BASE).wrapping_add(*b as u64 + 1))
}

impl Known {
    /// Shorter values would be found everywhere ("true", a port number).
    pub const MIN_LEN: usize = 8;

    pub fn add(&mut self, secret: &str) {
        let s = secret.trim();
        if s.len() < Self::MIN_LEN || symbolic(s) {
            return;
        }
        let entry = (roll(s.as_bytes()), sha256_bytes(s.as_bytes()));
        let list = self.by_len.entry(s.len()).or_default();
        if !list.contains(&entry) {
            list.push(entry);
        }
    }

    /// The environment variables of this desktop named like a secret (`*TOKEN*`, `*KEY*`,
    /// `*SECRET*`, `*PASSWORD*`, `*CREDENTIAL*`), and `extra` (the publisher credentials).
    pub fn of_this_machine(extra: impl IntoIterator<Item = String>) -> Known {
        let mut k = Known::default();
        for (name, value) in std::env::vars_os() {
            // A path (`GNOME_KEYRING_CONTROL=/run/user/1000/keyring`) is where a secret is, not one.
            if let (Some(name), Some(value)) = (name.to_str(), value.to_str())
                && secret_name(name)
                && !value.starts_with('/')
                && !value.starts_with("~/")
                && !(value.len() > 2 && value.as_bytes()[1] == b':' && matches!(value.as_bytes()[2], b'\\' | b'/'))
            {
                k.add(value);
            }
        }
        for v in extra {
            k.add(&v);
        }
        k
    }

    pub fn is_empty(&self) -> bool {
        self.by_len.is_empty()
    }

    /// What tells two sets apart, for caching what was found in stored content.
    pub fn digest(&self) -> String {
        let mut all: Vec<String> = self.by_len.values().flatten().map(|(_, sha)| hex(sha)).collect();
        all.sort();
        sha256_hex(all.join(",").as_bytes())
    }

    /// Where a known secret appears in `text`: (start, end) in bytes.
    fn find(&self, text: &str) -> Vec<(usize, usize)> {
        let bytes = text.as_bytes();
        let mut out = Vec::new();
        for (&len, secrets) in &self.by_len {
            if bytes.len() < len {
                continue;
            }
            // Rabin-Karp: the rolling hash of every window of `len` bytes, checked by SHA-256 on a hit.
            let top = (1..len).fold(1u64, |p, _| p.wrapping_mul(BASE));
            let mut h = roll(&bytes[..len]);
            for start in 0..=bytes.len() - len {
                if start > 0 {
                    h = h
                        .wrapping_sub((bytes[start - 1] as u64 + 1).wrapping_mul(top))
                        .wrapping_mul(BASE)
                        .wrapping_add(bytes[start + len - 1] as u64 + 1);
                }
                if secrets.iter().any(|(r, sha)| *r == h && sha256_bytes(&bytes[start..start + len]) == *sha) {
                    out.push((start, start + len));
                }
            }
        }
        out
    }
}

/// The secrets this running desktop knows of: its environment's, read once, and every publisher
/// credential handed to it since (`remember`). Used where nothing may keep a secret, the audit log
/// first: what is written there is redacted with them.
fn machine() -> &'static std::sync::RwLock<Known> {
    static M: OnceLock<std::sync::RwLock<Known>> = OnceLock::new();
    M.get_or_init(|| std::sync::RwLock::new(Known::of_this_machine(Vec::<String>::new())))
}

/// A secret this desktop was handed (a publisher credential): from now on it is found and redacted.
pub fn remember(secret: &str) {
    machine().write().unwrap_or_else(|e| e.into_inner()).add(secret);
}

/// The secrets this running desktop knows of, and `more`.
pub fn known_with(more: impl IntoIterator<Item = String>) -> Known {
    let mut k = machine().read().unwrap_or_else(|e| e.into_inner()).clone();
    for v in more {
        k.add(&v);
    }
    k
}

fn sha256_bytes(bytes: &[u8]) -> [u8; 32] {
    use sha2::{Digest, Sha256};
    Sha256::digest(bytes).into()
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// Shannon entropy of a string, in bits per character.
fn entropy(s: &str) -> f64 {
    let mut counts = std::collections::HashMap::new();
    for c in s.chars() {
        *counts.entry(c).or_insert(0usize) += 1;
    }
    let n = s.chars().count() as f64;
    counts
        .values()
        .map(|&c| {
            let p = c as f64 / n;
            -p * p.log2()
        })
        .sum()
}

/// A string that looks generated: long, of letters of both cases and digits, spread out as random
/// text is. Digests and ids (hexadecimal, lower case) are not taken for secrets.
fn looks_random(token: &str) -> bool {
    let len = token.chars().count();
    if len < 24 {
        return false;
    }
    let upper = token.chars().filter(|c| c.is_ascii_uppercase()).count();
    let lower = token.chars().filter(|c| c.is_ascii_lowercase()).count();
    let digits = token.chars().filter(|c| c.is_ascii_digit()).count();
    if upper < 2 || lower < 2 || digits < 2 {
        return false;
    }
    entropy(token) >= ((len as f64).log2() - 0.8).min(4.4)
}

fn random_strings() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| Regex::new(r"[A-Za-z0-9+_=~-]{24,}").expect("pattern"))
}

/// The JSON key whose value ends at `at` (searched back from the end of the match: a match may
/// start inside the key itself, as `token": "…` does).
fn field_at(text: &str, at: usize) -> Option<String> {
    static R: OnceLock<Regex> = OnceLock::new();
    let re = R.get_or_init(|| Regex::new(r#""([A-Za-z0-9_.:-]{1,64})"\s*:"#).expect("pattern"));
    let before = &text[..at];
    let from = before.len().saturating_sub(4096);
    let from = (from..=before.len()).find(|i| before.is_char_boundary(*i)).unwrap_or(0);
    re.captures_iter(&before[from..]).last().map(|c| c[1].to_string())
}

/// What looks like a credential in `text`, for the object `object`: its usual shapes, a value
/// announced by a word, a string that looks random.
pub fn scan(object: &str, text: &str) -> Vec<Value> {
    scan_known(object, text, &Known::default())
}

/// The same, and every secret of `known` wherever it appears.
pub fn scan_known(object: &str, text: &str, known: &Known) -> Vec<Value> {
    let mut found = Vec::new();
    let push = |kind: &str, start: usize, end: usize, found: &mut Vec<Value>| {
        let matched = &text[start..end];
        let shown: String = matched.chars().take(4).collect();
        found.push(json!({
            "object": object,
            "kind": kind,
            "field": field_at(text, end),
            // Enough to find it, never the secret itself.
            "excerpt": format!("{shown}…"),
            "at": text[..start].chars().count(),
            "fingerprint": &sha256_hex(format!("{kind}\u{0}{matched}").as_bytes())[..16],
        }));
    };
    let mut taken: Vec<(usize, usize)> = Vec::new();
    for (start, end) in known.find(text) {
        push("a secret this machine holds", start, end, &mut found);
        taken.push((start, end));
    }
    for (kind, re) in patterns() {
        for m in re.captures_iter(text) {
            let whole = m.get(0).expect("match");
            if let Some(value) = m.get(1)
                && symbolic(value.as_str())
            {
                continue;
            }
            // Found already as a secret this machine holds: said once.
            if taken.iter().any(|(s, e)| whole.start() < *e && *s < whole.end()) {
                continue;
            }
            push(kind, whole.start(), whole.end(), &mut found);
            taken.push((whole.start(), whole.end()));
        }
    }
    for m in random_strings().find_iter(text) {
        if looks_random(m.as_str()) && !taken.iter().any(|(s, e)| m.start() < *e && *s < m.end()) {
            push("random-looking string", m.start(), m.end(), &mut found);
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
            // The secrets this desktop holds, whatever they look like.
            let spans = machine().read().unwrap_or_else(|e| e.into_inner()).find(&out);
            for (start, end) in spans.into_iter().rev() {
                out.replace_range(start..end, "<redacted>");
            }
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
pub fn scan_stored(sha256: &str, known: &Known, read: impl FnOnce() -> Option<Vec<u8>>) -> Option<Vec<serde_json::Value>> {
    use std::collections::HashMap;
    use std::sync::{Mutex, OnceLock};
    static SEEN: OnceLock<Mutex<HashMap<String, Option<Vec<serde_json::Value>>>>> = OnceLock::new();
    let seen = SEEN.get_or_init(Default::default);
    // The secrets this machine holds may change (a new credential): checked again then.
    let key = format!("{sha256}:{}", known.digest());
    if let Some(found) = seen.lock().unwrap_or_else(|e| e.into_inner()).get(&key) {
        return found.clone();
    }
    let bytes = read()?;
    let verdict = readable(&bytes).map(|text| scan_known(&format!("blob:{sha256}"), text, known));
    seen.lock().unwrap_or_else(|e| e.into_inner()).insert(key, verdict.clone());
    verdict
}
