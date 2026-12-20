//! Person keys: passkeys and security keys people touch to show it is them. Registered through
//! the browser's ceremony (a software authenticator here), checked for the request, the page and
//! the key the authenticator made; only public keys are kept, and a removed key stays on record.
//! A touch is asked for (step-up) where it must be someone's: it signs a statement of that one
//! request, once, on the desktop's page, with a key of the person it must be.

#[path = "support/soft_key.rs"]
mod soft_key;

use serde_json::{Value, json};
use soft_key::{SoftKey, hex, unhex};
use tracegate::db::App;
use tracegate::error::AppError;

const ORIGIN: &str = "http://localhost:8787";

fn run(app: &App, op: &str, input: Value) -> Value {
    app.run(op, input.clone(), "rest").unwrap_or_else(|e| panic!("{op} {input} failed: {e}"))
}

fn fails(app: &App, op: &str, input: Value) -> String {
    match app.run(op, input.clone(), "rest") {
        Ok(v) => panic!("{op} {input} should have failed, gave {v}"),
        Err(e) => format!("{}: {e}", e.code()),
    }
}

/// What the desktop asks a key to sign for this call (it must ask).
fn asked(app: &App, op: &str, input: &Value) -> Value {
    match app.run(op, input.clone(), "rest") {
        Err(AppError::StepUp(_, asked)) => *asked,
        other => panic!("{op} should have asked for a touch, gave {other:?}"),
    }
}

/// What the browser returns when `key` is touched for what was asked.
fn touch_for(key: &SoftKey, asked: &Value, origin: &str) -> Value {
    let (auth, client, sig) = key.sign(&unhex(asked["challenge"].as_str().unwrap()), origin);
    json!({
        "nonce": asked["nonce"], "credential_id": hex(&key.credential_id),
        "authenticator_data": hex(&auth), "client_data": hex(&client), "signature": hex(&sig),
    })
}

/// The call made again with `key`'s touch.
fn touched(app: &App, key: &SoftKey, op: &str, input: Value) -> Result<Value, String> {
    let asked = asked(app, op, &input);
    let mut with = input;
    with["step_up"] = touch_for(key, &asked, ORIGIN);
    app.run(op, with, "rest").map_err(|e| format!("{}: {e}", e.code()))
}

fn desktop() -> App {
    let app = App::temporary().unwrap();
    app.set_web_origin(ORIGIN);
    for (name, role) in [("Alice", "owner"), ("Bob", "approver"), ("Carol", "member")] {
        run(&app, "bypass_people", json!({ "name": name, "role": role, "actor": "Alice" }));
    }
    app
}

/// What the browser sends to add `key` for `person`, for the options the desktop gave.
fn made(person: &str, key: &SoftKey, options: &Value, origin: &str) -> Value {
    let (auth, client) = key.register(&unhex(options["challenge"].as_str().unwrap()), origin);
    json!({
        "person": person, "label": "test key", "nonce": options["nonce"],
        "credential_id": hex(&key.credential_id), "public_key": hex(&key.spki()), "alg": -7,
        "authenticator_data": hex(&auth), "client_data": hex(&client), "actor": person,
    })
}

fn made_now(app: &App, person: &str, key: &SoftKey) -> Value {
    let options = run(app, "person_key_options", json!({ "person": person }));
    made(person, key, &options, ORIGIN)
}

/// The workspace's first key: taken on the desktop's session.
fn first(app: &App, person: &str, key: &SoftKey) -> Value {
    run(app, "person_key_add", made_now(app, person, key))
}

/// A later key, with `by`'s touch.
fn add_with(app: &App, person: &str, key: &SoftKey, by: &SoftKey) -> Value {
    touched(app, by, "person_key_add", made_now(app, person, key)).unwrap()
}

fn step_ups(app: &App) -> Vec<Value> {
    let conn = app.db.lock().unwrap();
    let mut stmt = conn.prepare("SELECT id, op, statement, person_name, item_id FROM step_ups ORDER BY at, rowid").unwrap();
    stmt.query_map([], |r| {
        Ok(json!({ "id": r.get::<_, String>(0)?, "op": r.get::<_, String>(1)?, "statement": r.get::<_, String>(2)?,
                   "person": r.get::<_, String>(3)?, "item_id": r.get::<_, Option<String>>(4)? }))
    })
    .unwrap()
    .collect::<rusqlite::Result<Vec<_>>>()
    .unwrap()
}

#[test]
fn a_key_is_added_through_the_browser_s_ceremony_and_only_its_public_key_is_kept() {
    let app = desktop();
    let key = SoftKey::new();
    let options = run(&app, "person_key_options", json!({ "person": "alice" }));
    assert_eq!(options["rp_id"], "localhost");
    assert_eq!(options["user"]["name"], "Alice", "found by name, case aside");
    assert_eq!(options["algorithms"], json!([-7, -8, -257]));
    let added = run(&app, "person_key_add", made("Alice", &key, &options, ORIGIN));
    assert_eq!(added["person"], "Alice");
    assert_eq!(added["label"], "test key");
    assert!(added["endorsed_by"].is_null(), "the workspace's first key comes on the desktop's session");
    assert!(added.get("public_key").is_none(), "a key is shown by its fingerprint");
    let listed = run(&app, "person_keys", json!({}));
    assert_eq!(listed["keys"].as_array().unwrap().len(), 1);
    assert_eq!(listed["keys"][0]["fingerprint"].as_str().unwrap().len(), 64);

    // The same nonce is not taken twice.
    assert!(
        touched(&app, &key, "person_key_add", made("Alice", &SoftKey::new(), &options, ORIGIN))
            .unwrap_err()
            .contains("over or unknown")
    );
    // A key the browser already registered is not added again.
    assert!(touched(&app, &key, "person_key_add", made_now(&app, "Alice", &key)).unwrap_err().contains("registered already"));
    let options = run(&app, "person_key_options", json!({ "person": "Alice" }));
    assert_eq!(options["exclude"], json!([hex(&key.credential_id)]), "the browser is told which keys it holds already");

    // Made for another person, on another page, or another key than the authenticator made: refused.
    let other = SoftKey::new();
    let for_bob = run(&app, "person_key_options", json!({ "person": "Bob" }));
    assert!(
        touched(&app, &key, "person_key_add", made("Alice", &other, &for_bob, ORIGIN)).unwrap_err().contains("another person")
    );
    let options = run(&app, "person_key_options", json!({ "person": "Bob" }));
    assert!(
        touched(&app, &key, "person_key_add", made("Bob", &other, &options, "http://localhost:9999"))
            .unwrap_err()
            .contains("another page")
    );
    let mut swapped = made_now(&app, "Bob", &other);
    swapped["public_key"] = json!(hex(&SoftKey::new().spki()));
    assert!(touched(&app, &key, "person_key_add", swapped).unwrap_err().contains("not the one the authenticator made"));
    assert!(fails(&app, "person_key_options", json!({ "person": "Dan" })).contains("no one named 'Dan'"));
    assert_eq!(run(&app, "person_keys", json!({}))["keys"].as_array().unwrap().len(), 1);

    // Nothing of a key's private part, and no browser data, is in the journal: only what is listed.
    let journal = {
        let conn = app.db.lock().unwrap();
        let mut stmt = conn.prepare("SELECT body FROM journal WHERE subject LIKE 'person_keys:%'").unwrap();
        stmt.query_map([], |r| r.get::<_, String>(0)).unwrap().collect::<rusqlite::Result<Vec<_>>>().unwrap()
    };
    assert_eq!(journal.len(), 1, "{journal:?}");
    assert!(journal[0].contains(&hex(&key.spki())), "the public key is journaled, as hexadecimal");
}

#[test]
fn an_agent_cannot_add_or_list_keys() {
    let app = desktop();
    for op in ["person_keys", "person_key_options", "person_key_add", "person_key_remove"] {
        let err = app.run(op, json!({ "person": "Alice" }), "mcp").unwrap_err();
        assert_eq!(err.code(), "forbidden", "{op}");
    }
}

#[test]
fn without_the_address_of_its_pages_the_desktop_takes_no_key() {
    let app = App::temporary().unwrap();
    run(&app, "bypass_people", json!({ "name": "Alice", "role": "owner", "actor": "Alice" }));
    let options = run(&app, "person_key_options", json!({ "person": "Alice" }));
    assert!(
        fails(&app, "person_key_add", made("Alice", &SoftKey::new(), &options, ORIGIN)).contains("does not know the address")
    );
}

#[test]
fn a_later_key_needs_a_touch_of_its_person_s_key_or_for_a_first_one_an_owner_s() {
    let app = desktop();
    let alice = SoftKey::new();
    let alice_key = first(&app, "Alice", &alice);

    // Without a touch, the call says what to sign and with which keys: Alice's, for her second key.
    let laptop = SoftKey::new();
    let input = made_now(&app, "Alice", &laptop);
    let first_ask = asked(&app, "person_key_add", &input);
    assert_eq!(first_ask["allow"], json!([hex(&alice.credential_id)]));
    assert_eq!(first_ask["rp_id"], "localhost");
    let statement = first_ask["statement"].as_str().unwrap();
    assert!(statement.starts_with("tracegate step-up v1\nop: person_key_add\n"), "{statement}");
    assert!(statement.contains("person=\"Alice\""), "{statement}");
    assert!(statement.contains(&format!("key={}", sha256_hex(&laptop.spki()))), "the statement names the new key: {statement}");
    assert_eq!(first_ask["challenge"], json!(sha256_hex(statement.as_bytes())), "the challenge is the statement's hash");
    let mut with = input.clone();
    with["step_up"] = touch_for(&alice, &first_ask, ORIGIN);
    let second = run(&app, "person_key_add", with.clone());
    let touches = step_ups(&app);
    assert_eq!(touches.len(), 1);
    assert_eq!(second["endorsed_by"], touches[0]["id"], "the touch that let it in");
    assert_eq!(touches[0]["person"], "Alice");
    assert_eq!(touches[0]["statement"], json!(statement), "kept verbatim");
    // The same touch is not taken twice.
    assert!(fails(&app, "person_key_add", with).contains("another request, or is over"));

    // Bob's first key: an owner's touch (Alice's), not Bob's own and not a member's.
    let bob = SoftKey::new();
    let asked_bob = asked(&app, "person_key_add", &made_now(&app, "Bob", &bob));
    assert_eq!(asked_bob["allow"].as_array().unwrap().len(), 2, "both of Alice's keys");
    assert!(asked_bob["who"].as_str().unwrap().contains("owner role"));
    add_with(&app, "Bob", &bob, &laptop);
    let carol = SoftKey::new();
    assert!(
        touched(&app, &bob, "person_key_add", made_now(&app, "Carol", &carol)).unwrap_err().contains("not of this key"),
        "Bob is no owner"
    );
    add_with(&app, "Carol", &carol, &alice);

    // Removing a key: its person or an owner.
    let bob_key =
        run(&app, "person_keys", json!({}))["keys"].as_array().unwrap().iter().find(|k| k["person"] == "Bob").cloned().unwrap();
    assert!(
        touched(&app, &carol, "person_key_remove", json!({ "key_id": bob_key["id"] })).unwrap_err().contains("not of this key")
    );
    assert!(
        touched(&app, &bob, "person_key_remove", json!({ "key_id": alice_key["id"] })).unwrap_err().contains("not of this key")
    );
    let removed = touched(&app, &bob, "person_key_remove", json!({ "key_id": bob_key["id"], "actor": "Bob" })).unwrap();
    assert!(removed["removed_at"].is_string());
    // A removed key no longer touches.
    assert!(
        touched(&app, &bob, "person_key_add", made_now(&app, "Bob", &SoftKey::new())).unwrap_err().contains("not of this key")
    );
}

fn sha256_hex(bytes: &[u8]) -> String {
    use sha2::Digest;
    hex(&sha2::Sha256::digest(bytes))
}

#[test]
fn a_touch_holds_for_its_one_request_on_the_desktop_s_page_by_a_present_person() {
    let app = desktop();
    let alice = SoftKey::new();
    first(&app, "Alice", &alice);
    let input = made_now(&app, "Alice", &SoftKey::new());

    // Signed for this request, sent with another: refused.
    let asked_one = asked(&app, "person_key_add", &input);
    let mut other = made_now(&app, "Alice", &SoftKey::new());
    other["step_up"] = touch_for(&alice, &asked_one, ORIGIN);
    assert!(fails(&app, "person_key_add", other).contains("another request"));
    // Signed on another page.
    let mut with = input.clone();
    with["step_up"] = touch_for(&alice, &asked(&app, "person_key_add", &input), "http://localhost:9999");
    assert!(fails(&app, "person_key_add", with).contains("another page"));
    // A signature that is not the key's.
    let mut with = input.clone();
    let asked_now = asked(&app, "person_key_add", &input);
    let mut forged = touch_for(&SoftKey::new(), &asked_now, ORIGIN);
    forged["credential_id"] = json!(hex(&alice.credential_id));
    with["step_up"] = forged;
    assert!(fails(&app, "person_key_add", with).contains("does not hold"));
    // No one touched it (a key that signs without its user present).
    alice.flags.set(0x00);
    let mut with = input.clone();
    with["step_up"] = touch_for(&alice, &asked(&app, "person_key_add", &input), ORIGIN);
    assert!(fails(&app, "person_key_add", with).contains("not touched"));
    alice.flags.set(0x05);
    // Its counter went back: a copy of the key.
    touched(&app, &alice, "person_key_add", input).unwrap();
    alice.count.set(0);
    let next = made_now(&app, "Alice", &SoftKey::new());
    assert!(touched(&app, &alice, "person_key_add", next).unwrap_err().contains("counter went back"));
    // Something else than a touch in its place.
    let mut with = made_now(&app, "Alice", &SoftKey::new());
    with["step_up"] = json!({ "password": "x" });
    assert!(fails(&app, "person_key_add", with).contains("not a touch as the browser gives it"));
}

#[test]
fn the_desktop_itself_is_not_asked_and_a_name_given_again_does_not_make_a_first_key_free() {
    let app = desktop();
    let alice = SoftKey::new();
    first(&app, "Alice", &alice);
    // The desktop's own callers are not asked for a touch.
    app.run("person_key_add", made_now(&app, "Bob", &SoftKey::new()), "internal").unwrap();
    // Every key removed, and Alice named again: her new first key still needs an owner's touch,
    // and there is none, so it is refused rather than taken on the session.
    let keys = run(&app, "person_keys", json!({}))["keys"].as_array().unwrap().clone();
    // Bob's first, while Alice's key still touches.
    for k in keys.iter().rev() {
        touched(&app, &alice, "person_key_remove", json!({ "key_id": k["id"] })).unwrap();
    }
    run(&app, "bypass_people", json!({ "name": "Alice", "role": null, "actor": "Alice" }));
    run(&app, "bypass_people", json!({ "name": "Alice", "role": "owner", "actor": "Alice" }));
    assert!(fails(&app, "person_key_add", made_now(&app, "Alice", &SoftKey::new())).contains("none is registered here"));
}

#[test]
fn a_removed_key_stays_on_record_and_a_person_named_again_has_none() {
    let app = desktop();
    let alice = SoftKey::new();
    let key = first(&app, "Alice", &alice);
    let bob = SoftKey::new();
    let bob_key = add_with(&app, "Bob", &bob, &alice);
    let second = SoftKey::new();
    add_with(&app, "Alice", &second, &alice);
    let removed = touched(&app, &second, "person_key_remove", json!({ "key_id": key["id"], "actor": "Alice" })).unwrap();
    assert!(removed["removed_at"].is_string());
    assert_eq!(removed["removed_by"], "Alice");
    // Bob is no longer named here: his key goes with him, and a new Bob starts with none.
    run(&app, "bypass_people", json!({ "name": "Bob", "role": null, "actor": "Alice" }));
    run(&app, "bypass_people", json!({ "name": "Bob", "role": "approver", "actor": "Alice" }));
    let keys = run(&app, "person_keys", json!({}))["keys"].as_array().unwrap().clone();
    assert_eq!(keys.len(), 3, "all kept, the removed ones as removed");
    assert!(keys.iter().find(|k| k["id"] == bob_key["id"]).unwrap()["removed_at"].is_string());
    let asked = asked(&app, "person_key_add", &made_now(&app, "Bob", &SoftKey::new()));
    assert_eq!(asked["allow"], json!([hex(&second.credential_id)]), "the new Bob's first key: an owner's touch");
}

fn project_of(app: &App) -> String {
    app.db.lock().unwrap().query_row("SELECT default_project_id FROM workspace", [], |r| r.get(0)).unwrap()
}

fn code_of(err: Result<Value, String>) -> String {
    match err {
        Ok(v) => format!("ok: {v}"),
        Err(e) => e,
    }
}

/// Whether the call asks for a touch, without one.
fn asks(app: &App, op: &str, input: Value) -> bool {
    matches!(app.run(op, input, "rest"), Err(AppError::StepUp(..)))
}

#[test]
fn touches_are_asked_for_as_the_policy_says_and_only_an_owner_sets_it() {
    let app = desktop();
    let project = project_of(&app);
    assert!(fails(&app, "person_keys_policy", json!({ "policy": "bypass" })).contains("no one with the owner role has a key"));
    assert!(fails(&app, "person_keys_policy", json!({ "policy": "always" })).contains("off, bypass or all"));
    let alice = SoftKey::new();
    first(&app, "Alice", &alice);
    let carol = SoftKey::new();
    add_with(&app, "Carol", &carol, &alice);

    // Off: nothing but keys asks for a touch.
    assert_eq!(run(&app, "person_keys", json!({}))["policy"], "off");
    assert!(!asks(&app, "bypass_people", json!({ "name": "Dan", "role": "member", "actor": "Alice" })));
    // Setting it: an owner's key, not a member's.
    assert!(touched(&app, &carol, "person_keys_policy", json!({ "policy": "bypass" })).unwrap_err().contains("not of this key"));
    touched(&app, &alice, "person_keys_policy", json!({ "policy": "bypass", "actor": "Alice" })).unwrap();
    assert_eq!(run(&app, "person_keys", json!({}))["policy"], "bypass");

    // Bypass: who approves and what may be bypassed need an owner's touch; bypass steps anyone's.
    let people = json!({ "name": "Erin", "role": "approver", "actor": "Alice" });
    assert!(asked(&app, "bypass_people", &people)["who"].as_str().unwrap().contains("owner role"));
    assert!(touched(&app, &carol, "bypass_people", people.clone()).unwrap_err().contains("not of this key"));
    touched(&app, &alice, "bypass_people", people).unwrap();
    let configure = json!({ "project_id": project, "bypass": "allowed", "actor": "Alice" });
    assert!(asks(&app, "bypass_configure", configure.clone()));
    touched(&app, &alice, "bypass_configure", configure).unwrap();
    for op in ["bypass_confirm", "bypass_approve", "bypass_refuse", "bypass_withdraw"] {
        let asked = asked(&app, op, &json!({ "bypass_id": "byp_none", "actor": "Carol" }));
        assert_eq!(asked["allow"].as_array().unwrap().len(), 2, "{op}: anyone's key named here");
        // The touch holds; the operation then finds its input wanting, or nothing to act on.
        let got = code_of(touched(&app, &carol, op, json!({ "bypass_id": "byp_none", "actor": "Carol" })));
        assert!(got.starts_with("not_found") || got.starts_with("invalid: invalid input"), "{op}: {got}");
    }
    // Sharing is not asked for under `bypass`, and is under `all`.
    let pause = json!({ "project_id": project, "paused": true });
    assert!(!asks(&app, "share_pause", pause.clone()));
    touched(&app, &alice, "person_keys_policy", json!({ "policy": "all" })).unwrap();
    assert!(asks(&app, "share_pause", pause.clone()));
    // Reads are never asked for.
    assert!(!asks(&app, "bypass_settings", json!({ "project_id": project })));
    // Turning it off: an owner's touch too.
    assert!(asks(&app, "person_keys_policy", json!({ "policy": "off" })));
    touched(&app, &alice, "person_keys_policy", json!({ "policy": "off" })).unwrap();
    assert!(!asks(&app, "share_pause", pause));
}

#[test]
fn a_recovery_code_works_once_for_its_own_person_and_is_never_kept() {
    let app = desktop();
    let alice = SoftKey::new();
    first(&app, "Alice", &alice);
    let bob = SoftKey::new();
    add_with(&app, "Bob", &bob, &alice);
    // Alice's codes: her own touch, not Bob's.
    assert!(touched(&app, &bob, "person_recovery_codes", json!({ "person": "Alice" })).unwrap_err().contains("not of this key"));
    let made = touched(&app, &alice, "person_recovery_codes", json!({ "person": "Alice", "actor": "Alice" })).unwrap();
    let codes: Vec<String> = made["codes"].as_array().unwrap().iter().map(|c| c.as_str().unwrap().to_string()).collect();
    assert_eq!(codes.len(), 10);
    assert!(codes.iter().all(|c| c.chars().filter(|c| c.is_ascii_alphanumeric()).count() == 26), "128 bits each: {codes:?}");
    assert_eq!(run(&app, "person_keys", json!({}))["recovery_codes"], json!([{ "person": "Alice", "left": 10 }]));
    let bob_codes = touched(&app, &bob, "person_recovery_codes", json!({ "person": "Bob" })).unwrap();

    // Alice lost her key: a code of hers adds her new one, and her old keys are removed.
    let recover = |person: &str, code: &str, key: &SoftKey| {
        let mut input = made_now(&app, person, key);
        input["recovery_secret"] = json!(code);
        input.as_object_mut().unwrap().remove("actor");
        app.run("person_recover", input, "rest").map_err(|e| format!("{}: {e}", e.code()))
    };
    let new_key = SoftKey::new();
    assert!(recover("Alice", bob_codes["codes"][0].as_str().unwrap(), &new_key).unwrap_err().contains("not one of Alice's"));
    let recovered = recover("Alice", &codes[3].to_uppercase(), &new_key).unwrap();
    assert!(recovered["recovered_with"].is_string());
    assert!(recovered["endorsed_by"].is_null());
    let keys = run(&app, "person_keys", json!({}))["keys"].as_array().unwrap().clone();
    let alice_keys: Vec<&Value> = keys.iter().filter(|k| k["person"] == "Alice").collect();
    assert_eq!(alice_keys.len(), 2);
    assert!(alice_keys.iter().any(|k| k["removed_by"] == "recovery code"), "{alice_keys:?}");
    // Used once.
    assert!(recover("Alice", &codes[3], &SoftKey::new()).unwrap_err().contains("or it was used"));
    // The new key touches; the lost one no longer does.
    touched(&app, &new_key, "person_recovery_codes", json!({ "person": "Alice" })).unwrap();
    assert!(
        recover("Alice", &codes[4], &SoftKey::new()).unwrap_err().contains("or it was used"),
        "new codes revoke the old ones"
    );

    // No code, in any form, is kept: not in the journal, its texts or the audit record.
    let conn = app.db.lock().unwrap();
    let mut kept = String::new();
    for sql in ["SELECT body FROM journal", "SELECT detail FROM journal", "SELECT text FROM journal_texts"] {
        let mut stmt = conn.prepare(sql).unwrap();
        for row in stmt.query_map([], |r| r.get::<_, String>(0)).unwrap() {
            kept.push_str(&row.unwrap());
        }
    }
    for code in codes
        .iter()
        .chain(bob_codes["codes"].as_array().unwrap().iter().map(|c| c.as_str().unwrap().to_string()).collect::<Vec<_>>().iter())
    {
        let plain: String = code.chars().filter(|c| c.is_ascii_alphanumeric()).collect();
        assert!(
            !kept.contains(code.as_str()) && !kept.contains(&plain) && !kept.contains(&plain.to_uppercase()),
            "a code was kept"
        );
    }
}

#[test]
fn the_command_line_s_reset_removes_every_key_and_stops_asking() {
    let app = desktop();
    let alice = SoftKey::new();
    first(&app, "Alice", &alice);
    touched(&app, &alice, "person_recovery_codes", json!({ "person": "Alice" })).unwrap();
    touched(&app, &alice, "person_keys_policy", json!({ "policy": "all" })).unwrap();
    // Not a route of the desktop: only the command line, which needs the desktop stopped.
    assert!(tracegate::ops::find_public("person_keys_reset").is_none());
    let done = app.run("person_keys_reset", json!({ "actor": "the command line" }), "cli").unwrap();
    assert_eq!(done["removed_keys"], 1);
    let listed = run(&app, "person_keys", json!({}));
    assert_eq!(listed["policy"], "off");
    assert_eq!(listed["recovery_codes"], json!([]));
    assert_eq!(listed["keys"][0]["removed_by"], "reset from the command line");
    let journaled: i64 = app
        .db
        .lock()
        .unwrap()
        .query_row("SELECT COUNT(*) FROM journal WHERE op = 'person_keys_reset' AND source = 'cli'", [], |r| r.get(0))
        .unwrap();
    assert_eq!(journaled, 1, "the journal keeps that it was done, and from where");
}
