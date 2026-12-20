//! Touches of people's keys in tests: what the desktop asks to sign, the software key's answer,
//! and keys added through the browser's ceremony. Needs `soft_key` beside it.
#![allow(dead_code)]

use serde_json::{Value, json};
use tracegate::db::App;
use tracegate::error::AppError;

use crate::soft_key::{SoftKey, hex, unhex};

/// The desktop's page in these tests.
pub const ORIGIN: &str = "http://localhost:8787";

fn run(app: &App, op: &str, input: Value) -> Value {
    app.run(op, input.clone(), "rest").unwrap_or_else(|e| panic!("{op} {input} failed: {e}"))
}

/// What the desktop asks a key to sign for this call (it must ask).
pub fn asked(app: &App, op: &str, input: &Value) -> Value {
    match app.run(op, input.clone(), "rest") {
        Err(AppError::StepUp(_, asked)) => *asked,
        other => panic!("{op} should have asked for a touch, gave {other:?}"),
    }
}

/// What the browser returns when `key` is touched for what was asked.
pub fn touch_for(key: &SoftKey, asked: &Value, origin: &str) -> Value {
    let (auth, client, sig) = key.sign(&unhex(asked["challenge"].as_str().unwrap()), origin);
    json!({
        "nonce": asked["nonce"], "credential_id": hex(&key.credential_id),
        "authenticator_data": hex(&auth), "client_data": hex(&client), "signature": hex(&sig),
    })
}

/// The call made again with `key`'s touch.
pub fn touched(app: &App, key: &SoftKey, op: &str, input: Value) -> Result<Value, String> {
    let asked = asked(app, op, &input);
    let mut with = input;
    with["step_up"] = touch_for(key, &asked, ORIGIN);
    app.run(op, with, "rest").map_err(|e| format!("{}: {e}", e.code()))
}

/// What the browser sends to add `key` for `person`, for the options the desktop gave.
pub fn made(person: &str, key: &SoftKey, options: &Value, origin: &str) -> Value {
    let (auth, client) = key.register(&unhex(options["challenge"].as_str().unwrap()), origin);
    json!({
        "person": person, "label": "test key", "nonce": options["nonce"],
        "credential_id": hex(&key.credential_id), "public_key": hex(&key.spki()), "alg": -7,
        "authenticator_data": hex(&auth), "client_data": hex(&client), "actor": person,
    })
}

pub fn made_now(app: &App, person: &str, key: &SoftKey) -> Value {
    let options = run(app, "person_key_options", json!({ "person": person }));
    made(person, key, &options, ORIGIN)
}

/// The workspace's first key: taken on the desktop's session.
pub fn first(app: &App, person: &str, key: &SoftKey) -> Value {
    run(app, "person_key_add", made_now(app, person, key))
}

/// A later key, with `by`'s touch.
pub fn add_with(app: &App, person: &str, key: &SoftKey, by: &SoftKey) -> Value {
    touched(app, by, "person_key_add", made_now(app, person, key)).unwrap()
}
