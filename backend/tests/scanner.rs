//! What the checks before publication find: a secret this machine holds wherever it appears and
//! whatever it looks like, the usual shapes of credentials, a value announced by a word, and a
//! string that looks generated. Each finding says where it is and never shows the secret; what a
//! person marked as not a secret goes through.

use serde_json::{Value, json};
use tracegate::publish::scan::{Known, scan, scan_known};

fn kinds(found: &[Value]) -> Vec<String> {
    found.iter().map(|f| f["kind"].as_str().unwrap().to_string()).collect()
}

#[test]
fn a_secret_this_machine_holds_is_found_wherever_it_is_and_never_shown() {
    // A password with nothing about it that looks like one: no shape, no word, low entropy.
    let mut known = Known::default();
    known.add("plainwords-blue-horse");
    let text = r#"{"note":"remember plainwords-blue-horse for the staging box","other":"x"}"#;
    let found = scan_known("item:1/notes", text, &known);
    assert_eq!(kinds(&found), ["a secret this machine holds"], "{found:?}");
    assert_eq!(found[0]["field"], "note");
    let shown = serde_json::to_string(&found).unwrap();
    assert!(!shown.contains("plainwords-blue-horse") && !shown.contains("blue-horse"), "{shown}");
    // Not found without it: nothing else about the text says secret.
    assert!(scan("item:1/notes", text).is_empty());
    // Values too short to mean anything, and references to a secret, are not taken.
    let mut small = Known::default();
    small.add("true");
    small.add("${API_TOKEN}");
    assert!(small.is_empty());
    // At the very start and the very end of the text too, and twice.
    let edges = "plainwords-blue-horse and plainwords-blue-horse";
    assert_eq!(scan_known("x", edges, &known).len(), 2);
}

#[test]
fn environment_variables_named_like_secrets_are_known() {
    // SAFETY: this test binary sets no other variable and reads it only here.
    unsafe { std::env::set_var("TG_SCANNER_TEST_API_KEY", "quiet-river-stone-42") };
    let known = Known::of_this_machine(Vec::<String>::new());
    let found = scan_known("x", "deployed with quiet-river-stone-42 yesterday", &known);
    assert_eq!(kinds(&found), ["a secret this machine holds"]);
    // A credential handed over (the publisher's) is known the same way.
    let known = Known::of_this_machine(vec!["handed-over-credential-1".to_string()]);
    assert_eq!(scan_known("x", "c=handed-over-credential-1", &known).len(), 1);
    unsafe { std::env::remove_var("TG_SCANNER_TEST_API_KEY") };
}

#[test]
fn shapes_words_and_random_strings_are_found_each_by_its_own_rule() {
    // The usual shape of a credential.
    assert_eq!(kinds(&scan("x", "key AKIAIOSFODNN7EXAMPLE here")), ["AWS access key"]);
    // A value announced by a word.
    for text in
        [r#"{"password":"hunter2hunter"}"#, "token: abcdefgh123", "auth_token=zzzzzzzz9", "Authorization: abcdefghijklmnop"]
    {
        let found = scan("x", text);
        assert!(!found.is_empty(), "{text}");
        assert!(kinds(&found).iter().all(|k| k.contains("value")), "{text}: {found:?}");
    }
    // A reference to a secret is not one.
    assert!(scan("x", "token: ${DEPLOY_TOKEN}").is_empty());
    assert!(scan("x", "password: env:DB_PASSWORD").is_empty());
    // A string that looks generated, with no word or shape about it.
    let random = "q7Lm2ZxR9vKp4TfW8bNc3HdJ";
    let found = scan("x", &format!("{{\"blob\":\"{random}\"}}"));
    assert_eq!(kinds(&found), ["random-looking string"]);
    assert_eq!(found[0]["field"], "blob");
    assert!(!found[0]["excerpt"].as_str().unwrap().contains(random));
}

#[test]
fn what_records_are_made_of_is_not_taken_for_a_secret() {
    // Digests, ids, names, paths, versions, timestamps: none is a finding.
    let record = json!({
        "sha256": "9f86d081884c7d659a2feaa0c55ad015a3bf4f1b2b0b822cd15d6c15b0f00a08",
        "id": "job_8840075306f7", "item_id": "8a3f1c2e-4b5d-4e6f-9a0b-1c2d3e4f5a6b",
        "name": "MultiInstanceLoopCharacteristics", "path": "backend/target/debug/tracegate-e2e-C2WOeT",
        "version": "2026.12.19-rc1", "at": "2026-12-19T03:41:33.527131Z",
        "fingerprint": "0123456789abcdef", "node_name": "Check each unit", "token_count": 12,
        "description": "Builds the release notes and checks every unit against the reference results.",
    });
    let found = scan("item:1/state", &record.to_string());
    assert!(found.is_empty(), "{found:?}");
}

#[test]
fn a_finding_has_a_stable_fingerprint_a_person_can_mark() {
    // The same value in the same place is the same finding from one revision to the next, so a
    // person's "not a secret" holds; another value is another finding.
    let a = scan("x", "password: Tr0ub4dor&3xyz");
    let b = scan("x", "password: Tr0ub4dor&3xyz");
    let c = scan("x", "password: correcthorse99");
    assert_eq!(a[0]["fingerprint"], b[0]["fingerprint"]);
    assert_ne!(a[0]["fingerprint"], c[0]["fingerprint"]);
}

#[test]
fn what_the_audit_log_keeps_is_redacted_of_secrets_this_desktop_holds() {
    tracegate::publish::scan::remember("orchard-lantern-quiet");
    let kept = tracegate::publish::scan::redact(&json!({ "body": "the box: orchard-lantern-quiet, then reboot", "n": 3 }));
    assert_eq!(kept["body"], "the box: <redacted>, then reboot");
    assert_eq!(kept["n"], 3);
}

#[test]
fn a_worker_lease_under_its_name_is_found() {
    // What a published attempt once carried: the worker's key to report on it.
    let found = scan("item:1/attempts", r#"{"attempt_id":"att_1","token":"lease_0123456789ab","status":"running"}"#);
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(found[0]["field"], "token");
}
