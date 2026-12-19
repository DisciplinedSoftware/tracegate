//! Result envelopes: what a command with a result contract, or the responder of an external
//! action, reports, and what Tracegate checks before it lets the item move on.
//!
//! ```json
//! {
//!   "tracegate_result": 1,
//!   "operation_id": "op_…",            // the operation it answers ($TG_OPERATION_ID)
//!   "attempt_id": "att_…",             // commands, optional: the attempt ($TG_ATTEMPT_ID)
//!   "definition_digest": "…",          // pinned items: the snapshot digest ($TG_DEFINITION_DIGEST)
//!   "outcome": "partial",              // one of the contract's outcomes
//!   "data": { "cases": 12 },           // anything, kept as <node id>.data
//!   "evidence": [
//!     { "role": "report", "document_id": "doc_…", "sha256": "…" },
//!     { "role": "trace", "locator": "s3://bucket/run/42.tar", "sha256": "…" },
//!     { "role": "log", "artifact": "check.log" }   // commands: a file in $TG_ARTIFACTS; the worker fills in the rest
//!   ]
//! }
//! ```
//!
//! What Tracegate verifies: that the envelope is of a version it reads; that it answers this
//! operation (and attempt, and snapshot); that the outcome is declared and, for a command, is what
//! its exit code means; that the evidence the outcome requires is there; that a cited document
//! belongs to this item, was uploaded for this attempt (a command's result may not cite what an
//! earlier attempt left), and that its stored content is there with the SHA-256 the envelope gives
//! (content is hashed as it is stored, and kept under its digest; see blobstore.rs).
//!
//! A locator with a SHA-256 is a *citation*: a claim about bytes Tracegate has not seen. It is
//! *verified* when Tracegate holds bytes with that digest, which is what happens to a `file://`
//! locator under an approved evidence folder: the file is streamed, hashed and kept before the
//! result is checked (`storage::resolve_locators`). Other locators are never fetched. The evidence an
//! outcome requires must be verified; a citation may be given beside it.
//! Exit code, worker, timing and run number are recorded by the server and cannot be reported.

use rusqlite::{OptionalExtension, Transaction};
use serde_json::{Map, Value, json};

use crate::db::{App, Document};
use crate::model::{RESULT_CONTRACT_VERSION, ResultContract};

/// What a result must answer.
pub struct Expect<'a> {
    pub contract: &'a ResultContract,
    pub operation_id: &'a str,
    pub item_id: &'a str,
    /// Commands: the job and attempt the result belongs to. Its evidence must have been uploaded for
    /// that attempt. `None` (external actions, reconciliation): any file of the item may be cited.
    pub attempt: Option<(&'a str, &'a str)>,
    /// Commands: the exit code, which must mean the reported outcome.
    pub exit_code: Option<i64>,
    /// Pinned items: the digest of their snapshot, which the envelope must name.
    pub definition_digest: Option<&'a str>,
}

/// A result that met its contract.
#[derive(Debug, Clone)]
pub struct Accepted {
    pub outcome: String,
    pub data: Map<String, Value>,
    /// Each piece of evidence as checked: role, document_id or locator, sha256.
    pub evidence: Vec<Value>,
}

const ENVELOPE_FIELDS: [&str; 7] =
    ["tracegate_result", "operation_id", "attempt_id", "definition_digest", "outcome", "data", "evidence"];
const EVIDENCE_FIELDS: [&str; 8] = ["role", "document_id", "locator", "artifact", "sha256", "description", RESOLVED, UNRESOLVED];

/// Set on a `file://` locator by `storage::resolve_locators` before the result is checked: the
/// SHA-256 of what it read and kept. Anything a caller sends under this name is removed first.
pub const RESOLVED: &str = "tracegate_read_sha256";
/// Set instead when the file could not be read, or no longer has the SHA-256 cited: why.
pub const UNRESOLVED: &str = "tracegate_unread";

pub fn is_sha256(text: &str) -> bool {
    text.len() == 64 && text.chars().all(|c| c.is_ascii_digit() || ('a'..='f').contains(&c))
}

/// `scheme://…` without white space or control characters.
pub fn is_locator(text: &str) -> bool {
    let Some((scheme, rest)) = text.split_once("://") else { return false };
    let mut chars = scheme.chars();
    chars.next().is_some_and(|c| c.is_ascii_lowercase())
        && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '+' | '-' | '.'))
        && !rest.is_empty()
        && text.len() <= 2048
        && !text.chars().any(|c| c.is_whitespace() || c.is_control())
}

/// Whether an envelope is meant: a JSON object that says which version it is.
pub fn is_envelope(value: &Value) -> bool {
    value.get("tracegate_result").is_some()
}

/// Checks a reported envelope. `Err` says what is wrong, in a sentence a person can act on.
pub fn validate(tx: &Transaction, app: &App, envelope: &Value, expect: &Expect) -> std::result::Result<Accepted, String> {
    let Some(map) = envelope.as_object() else { return Err("the result is not a JSON object".into()) };
    match map.get("tracegate_result") {
        Some(v) if v.as_u64() == Some(RESULT_CONTRACT_VERSION as u64) => {}
        Some(v) => {
            return Err(format!("the result envelope has version {v}; this server reads version {RESULT_CONTRACT_VERSION}"));
        }
        None => return Err("the result has no `tracegate_result` version".into()),
    }
    if let Some(unknown) = map.keys().find(|k| !ENVELOPE_FIELDS.contains(&k.as_str())) {
        return Err(format!(
            "the result has the field '{unknown}', which an envelope does not have (exit code, worker and timing are recorded by the server)"
        ));
    }
    let text = |key: &str| map.get(key).and_then(Value::as_str).unwrap_or_default();
    if text("operation_id") != expect.operation_id {
        return Err(format!("the result answers operation '{}', not '{}'", text("operation_id"), expect.operation_id));
    }
    if let Some((_, attempt_id)) = expect.attempt
        && map.contains_key("attempt_id")
        && text("attempt_id") != attempt_id
    {
        return Err(format!("the result belongs to attempt '{}', not to the current attempt '{attempt_id}'", text("attempt_id")));
    }
    if let Some(digest) = expect.definition_digest
        && text("definition_digest") != digest
    {
        return Err(if map.contains_key("definition_digest") {
            format!("the result was made for the definitions '{}', not for the pinned '{digest}'", text("definition_digest"))
        } else {
            format!("the item is pinned: the result must name its definitions (definition_digest = '{digest}')")
        });
    }
    let outcome = text("outcome");
    let Some(spec) = expect.contract.outcomes.get(outcome) else {
        let known: Vec<&str> = expect.contract.outcomes.keys().map(String::as_str).collect();
        return Err(format!("the outcome '{outcome}' is not one of the declared outcomes ({})", known.join(", ")));
    };
    if let Some(code) = expect.exit_code {
        match expect.contract.outcome_of(code) {
            Some(meant) if meant == outcome => {}
            Some(meant) => return Err(format!("the exit code {code} means '{meant}', but the result says '{outcome}'")),
            None => return Err(format!("the exit code {code} is not declared for any outcome")),
        }
    }
    let data = match map.get("data") {
        None | Some(Value::Null) => Map::new(),
        Some(Value::Object(m)) => m.clone(),
        Some(_) => return Err("`data` must be a JSON object".into()),
    };
    let listed = match map.get("evidence") {
        None | Some(Value::Null) => Vec::new(),
        Some(Value::Array(items)) => items.clone(),
        Some(_) => return Err("`evidence` must be a list".into()),
    };
    let mut evidence = Vec::new();
    for (i, entry) in listed.iter().enumerate() {
        evidence.push(check_evidence(tx, app, entry, expect).map_err(|why| format!("evidence {}: {why}", i + 1))?);
    }
    for role in &spec.evidence {
        let given: Vec<&Value> = evidence.iter().filter(|e| e["role"] == json!(role)).collect();
        if given.is_empty() {
            return Err(format!("the outcome '{outcome}' requires evidence of the role '{role}', and none was given"));
        }
        if !given.iter().any(|e| e["verified"] == json!("bytes")) {
            return Err(format!(
                "the outcome '{outcome}' requires evidence of the role '{role}', and only a citation was given: Tracegate holds no bytes with its SHA-256. Upload it, or cite a file:// locator under an approved evidence folder"
            ));
        }
    }
    Ok(Accepted { outcome: outcome.to_string(), data, evidence })
}

/// Checks one piece of evidence cited for an item, the way a result's evidence is checked. With
/// `attempt`, a document must have been uploaded for that attempt of that job.
pub fn check_evidence_for(
    tx: &Transaction,
    app: &App,
    entry: &Value,
    item_id: &str,
    attempt: Option<(&str, &str)>,
) -> std::result::Result<Value, String> {
    let contract = ResultContract::default();
    let expect = Expect { contract: &contract, operation_id: "", item_id, attempt, exit_code: None, definition_digest: None };
    check_evidence(tx, app, entry, &expect)
}

fn check_evidence(tx: &Transaction, app: &App, entry: &Value, expect: &Expect) -> std::result::Result<Value, String> {
    let Some(map) = entry.as_object() else { return Err("it is not a JSON object".into()) };
    if let Some(unknown) = map.keys().find(|k| !EVIDENCE_FIELDS.contains(&k.as_str())) {
        return Err(format!("it has the field '{unknown}'"));
    }
    let text = |key: &str| map.get(key).and_then(Value::as_str).map(str::trim).unwrap_or_default();
    let role = text("role");
    if role.is_empty() {
        return Err("it has no role".into());
    }
    let sha256 = text("sha256");
    let (document_id, locator) = (text("document_id"), text("locator"));
    if !text("artifact").is_empty() && document_id.is_empty() {
        return Err(format!("the artifact '{}' was not uploaded", text("artifact")));
    }
    match (document_id.is_empty(), locator.is_empty()) {
        (false, false) => Err("it gives both a document_id and a locator; give one".into()),
        (true, true) => Err("it gives neither a document_id nor a locator".into()),
        (true, false) => {
            if !is_locator(locator) {
                return Err(format!("'{locator}' is not a locator (scheme://…, without spaces)"));
            }
            if !is_sha256(sha256) {
                return Err(format!("the locator '{locator}' needs the SHA-256 of what it points at (64 lower-case hex digits)"));
            }
            // Verified bytes only for what resolve_locators read for this very call (a file:// under
            // an approved folder). Other locators are citations, whatever the store holds: a digest
            // of some other item's file proves nothing about this one.
            let verified = if locator.starts_with("file://") {
                if let Some(why) = map.get(UNRESOLVED).and_then(Value::as_str) {
                    return Err(format!("'{locator}' was not read: {why}"));
                }
                if map.get(RESOLVED).and_then(Value::as_str) != Some(sha256) || !app.blobs.exists(sha256) {
                    return Err(format!("'{locator}' was not read"));
                }
                "bytes"
            } else {
                "citation"
            };
            Ok(json!({ "role": role, "locator": locator, "sha256": sha256, "verified": verified }))
        }
        (false, true) => {
            let doc: Option<Document> = tx
                .query_row(
                    &format!("SELECT {} FROM documents WHERE id = ?1", crate::db::DOCUMENT_COLS),
                    [document_id],
                    crate::db::document_from_row,
                )
                .optional()
                .map_err(|e| e.to_string())?;
            let Some(doc) = doc else { return Err(format!("the document '{document_id}' does not exist")) };
            if doc.item_id.as_deref() != Some(expect.item_id) {
                return Err(format!("the document '{document_id}' does not belong to this item"));
            }
            if doc.kind != "file" {
                return Err(format!("the document '{document_id}' is a link; cite the locator itself, with its SHA-256"));
            }
            if let Some((job_id, attempt_id)) = expect.attempt
                && (doc.job_id.as_deref() != Some(job_id) || doc.attempt_id.as_deref() != Some(attempt_id))
            {
                return Err(format!("the document '{document_id}' was not uploaded for this attempt of the job"));
            }
            let stored = doc.sha256.clone().unwrap_or_default();
            if !sha256.is_empty() && sha256 != stored {
                return Err(format!("the document '{document_id}' has the SHA-256 {stored}, not {sha256}"));
            }
            // The content was read again, whole, before this transaction (storage::resolve_locators):
            // here only what that found is looked at, and that the content is still there.
            if let Some(why) = map.get(UNRESOLVED).and_then(Value::as_str) {
                return Err(format!("the stored content of '{document_id}' no longer has its SHA-256 ({why})"));
            }
            let size =
                app.blobs.size(&stored).map_err(|_| format!("the content of '{document_id}' is missing from the store"))?;
            if map.get(RESOLVED).and_then(Value::as_str) != Some(stored.as_str()) || Some(size as i64) != doc.size {
                return Err(format!("the stored content of '{document_id}' no longer has its SHA-256"));
            }
            Ok(json!({ "role": role, "document_id": doc.id, "sha256": stored, "name": doc.name, "verified": "bytes" }))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn locators_and_digests_have_a_form() {
        assert!(is_locator("s3://bucket/key"));
        assert!(is_locator("https://ci.example.org/run/42"));
        assert!(!is_locator("bucket/key"));
        assert!(!is_locator("s3://bucket/a key"));
        assert!(!is_locator("S3://x"));
        assert!(is_sha256(&"a".repeat(64)));
        assert!(!is_sha256(&"A".repeat(64)));
        assert!(!is_sha256("abc"));
    }
}
