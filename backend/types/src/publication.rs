//! What a desktop publishes to the sharing service: one complete, versioned record of a project.
//!
//! A revision is a [`Manifest`] that lists objects by SHA-256. An object is either a *record*
//! (canonical JSON: the project, a definition, an item's state, its history, a report) or a
//! *blob* (the bytes of a document or of evidence). The service keeps objects once per project,
//! so a revision sends only those the service does not have yet.
//!
//! Digests are computed over bytes, never over re-serialized JSON: the desktop writes each record
//! as [`canonical`] text once, and both sides hash those exact bytes.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};

/// What a manifest says it is.
pub const FORMAT: &str = "tracegate-publication";
/// The version of the manifest format. A reader refuses a version it does not know.
pub const MANIFEST_VERSION: u32 = 1;

/// The parts of a published project, in the order a reader goes through them.
pub const SECTIONS: [&str; 6] = ["project", "definitions", "states", "history", "reports", "evidence"];

/// One published revision of a project.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Manifest {
    pub format: String,
    pub manifest_version: u32,
    pub schema_version: u32,
    pub publisher_id: String,
    pub project_id: String,
    /// Grows by one with each revision the desktop makes of this project.
    pub revision: u64,
    /// The revision this one follows on the service, `None` for the first.
    pub parent_revision: Option<u64>,
    /// When the desktop took the snapshot this revision is made of.
    pub created_at: String,
    /// Objects by section (see [`SECTIONS`]).
    pub sections: BTreeMap<String, Vec<Entry>>,
    /// The end of the project's journal when the revision was taken: the service keeps every one
    /// it receives, so that a journal rewritten later no longer matches them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub journal_head: Option<JournalHead>,
}

/// The last entry of a project's journal chain: its place and its hash.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JournalHead {
    pub n: u64,
    pub hash: String,
}

/// One object of a revision.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entry {
    /// A stable id for what the object is, such as `item:itm_1/state` or `blob:sha256:…`.
    pub id: String,
    /// `record` (canonical JSON) or `blob` (bytes, downloaded as they are).
    pub kind: String,
    pub sha256: String,
    pub size: u64,
    /// What a person sees for it: a title, or a file name for a blob.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub name: String,
}

impl Manifest {
    pub fn entries(&self) -> impl Iterator<Item = &Entry> {
        self.sections.values().flatten()
    }

    /// The canonical text of the manifest: what is sent, and what its digest is computed over.
    pub fn to_canonical(&self) -> String {
        canonical(&serde_json::to_value(self).expect("a manifest is JSON"))
    }

    /// What is wrong with a manifest read from elsewhere, if anything.
    pub fn check(&self) -> Result<(), String> {
        if self.format != FORMAT {
            return Err(format!("not a {FORMAT} manifest"));
        }
        if self.manifest_version != MANIFEST_VERSION {
            return Err(format!("manifest version {} is not known here (this reads {MANIFEST_VERSION})", self.manifest_version));
        }
        if self.schema_version != crate::SCHEMA_VERSION {
            return Err(format!(
                "schema version {} is not known here (this reads {})",
                self.schema_version,
                crate::SCHEMA_VERSION
            ));
        }
        if self.revision == 0 {
            return Err("revisions start at 1".into());
        }
        if self.parent_revision.is_some_and(|p| p >= self.revision) {
            return Err("a revision follows an older one".into());
        }
        for (section, entries) in &self.sections {
            if !SECTIONS.contains(&section.as_str()) {
                return Err(format!("unknown section '{section}'"));
            }
            for e in entries {
                if !is_sha256(&e.sha256) {
                    return Err(format!("'{}' has no valid SHA-256", e.id));
                }
                if e.kind != "record" && e.kind != "blob" {
                    return Err(format!("'{}' is neither a record nor a blob", e.id));
                }
            }
        }
        Ok(())
    }
}

/// JSON with object keys sorted and no insignificant white space: the same value always gives the
/// same text, whatever order its keys were built in.
pub fn canonical(value: &Value) -> String {
    let mut out = String::new();
    write_canonical(value, &mut out);
    out
}

fn write_canonical(value: &Value, out: &mut String) {
    match value {
        Value::Object(map) => {
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort();
            out.push('{');
            for (i, k) in keys.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                out.push_str(&Value::String((*k).clone()).to_string());
                out.push(':');
                write_canonical(&map[*k], out);
            }
            out.push('}');
        }
        Value::Array(items) => {
            out.push('[');
            for (i, v) in items.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                write_canonical(v, out);
            }
            out.push(']');
        }
        other => out.push_str(&other.to_string()),
    }
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes).iter().map(|b| format!("{b:02x}")).collect()
}

/// 64 lowercase hexadecimal digits.
pub fn is_sha256(text: &str) -> bool {
    text.len() == 64 && text.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// What the service gives back once a revision is visible: the desktop keeps it as proof.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Receipt {
    pub project_id: String,
    pub revision: u64,
    pub manifest_sha256: String,
    pub committed_at: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn canonical_text_does_not_depend_on_key_order() {
        let a: Value = serde_json::from_str(r#"{"b":1,"a":{"y":[1,{"d":2,"c":3}],"x":"é"}}"#).unwrap();
        assert_eq!(canonical(&a), r#"{"a":{"x":"é","y":[1,{"c":3,"d":2}]},"b":1}"#);
    }
}
