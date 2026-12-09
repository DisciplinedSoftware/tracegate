//! Reads one JSON object per line: {"kind": "expr" | "unary", "text": ..., "input": ..., "vars": {...}}
//! and prints one JSON result per line: {"ok": value} or {"error": text}.
use std::io::{BufRead, Write};

use serde_json::{Value, json};

fn main() {
    let stdin = std::io::stdin();
    let mut out = std::io::stdout().lock();
    for line in stdin.lock().lines() {
        let line = line.unwrap();
        if line.trim().is_empty() {
            continue;
        }
        let case: Value = serde_json::from_str(&line).unwrap();
        let vars = case["vars"].as_object().cloned().unwrap_or_default();
        let text = case["text"].as_str().unwrap_or_default();
        let result = if case["kind"] == "unary" {
            tracegate::feel::unary_tests(text, &case["input"], &vars).map(|b| json!(b))
        } else {
            tracegate::feel::evaluate(text, &vars)
        };
        let line = match result {
            Ok(v) => json!({ "ok": v }),
            Err(e) => json!({ "error": e }),
        };
        writeln!(out, "{line}").unwrap();
    }
}
