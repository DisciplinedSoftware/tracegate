//! Person keys: passkeys and security keys people touch to show it is them. Registered through
//! the browser's ceremony (a software authenticator here), checked for the request, the page and
//! the key the authenticator made; only public keys are kept, and a removed key stays on record.

#[path = "support/soft_key.rs"]
mod soft_key;

use serde_json::{Value, json};
use soft_key::{SoftKey, hex, unhex};
use tracegate::db::App;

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

fn desktop() -> App {
    let app = App::temporary().unwrap();
    app.set_web_origin(ORIGIN);
    for (name, role) in [("Alice", "owner"), ("Bob", "approver")] {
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

fn add(app: &App, person: &str, key: &SoftKey) -> Value {
    let options = run(app, "person_key_options", json!({ "person": person }));
    run(app, "person_key_add", made(person, key, &options, ORIGIN))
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
    assert!(fails(&app, "person_key_add", made("Alice", &SoftKey::new(), &options, ORIGIN)).contains("over or unknown"));
    // A key the browser already registered is not added again.
    assert!(
        fails(
            &app,
            "person_key_add",
            made("Alice", &key, &run(&app, "person_key_options", json!({ "person": "Alice" })), ORIGIN)
        )
        .contains("registered already")
    );
    let options = run(&app, "person_key_options", json!({ "person": "Alice" }));
    assert_eq!(options["exclude"], json!([hex(&key.credential_id)]), "the browser is told which keys it holds already");

    // Made for another person, on another page, or another key than the authenticator made: refused.
    let other = SoftKey::new();
    let for_bob = run(&app, "person_key_options", json!({ "person": "Bob" }));
    assert!(fails(&app, "person_key_add", made("Alice", &other, &for_bob, ORIGIN)).contains("another person"));
    let options = run(&app, "person_key_options", json!({ "person": "Bob" }));
    assert!(fails(&app, "person_key_add", made("Bob", &other, &options, "http://localhost:9999")).contains("another page"));
    let options = run(&app, "person_key_options", json!({ "person": "Bob" }));
    let mut swapped = made("Bob", &other, &options, ORIGIN);
    swapped["public_key"] = json!(hex(&SoftKey::new().spki()));
    assert!(fails(&app, "person_key_add", swapped).contains("not the one the authenticator made"));
    assert!(fails(&app, "person_key_options", json!({ "person": "Carol" })).contains("no one named 'Carol'"));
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
fn a_removed_key_stays_on_record_and_a_person_named_again_has_none() {
    let app = desktop();
    let key = add(&app, "Alice", &SoftKey::new());
    let bob_key = add(&app, "Bob", &SoftKey::new());
    let removed = run(&app, "person_key_remove", json!({ "key_id": key["id"], "actor": "Alice" }));
    assert!(removed["removed_at"].is_string());
    assert_eq!(removed["removed_by"], "Alice");
    assert!(fails(&app, "person_key_remove", json!({ "key_id": key["id"] })).contains("removed already"));
    // Bob is no longer named here: his key goes with him, and a new Bob starts with none.
    run(&app, "bypass_people", json!({ "name": "Bob", "role": null, "actor": "Alice" }));
    run(&app, "bypass_people", json!({ "name": "Bob", "role": "approver", "actor": "Alice" }));
    let keys = run(&app, "person_keys", json!({}))["keys"].as_array().unwrap().clone();
    assert_eq!(keys.len(), 2, "both kept, as removed");
    assert!(keys.iter().all(|k| k["removed_at"].is_string()), "{keys:?}");
    let new_bob = run(&app, "bypass_people_list", json!({}))["people"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["name"] == "Bob")
        .cloned()
        .unwrap();
    assert_eq!(new_bob["role"], "approver");
    assert_ne!(keys.iter().find(|k| k["id"] == bob_key["id"]).unwrap()["removed_by"], Value::Null);
}
