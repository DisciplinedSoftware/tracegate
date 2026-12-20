//! A touch over HTTP: the desktop answers a call that needs one with 403 `step_up_required` and
//! what the key must sign, and takes the call again with the browser's answer in `step_up`.

#[path = "support/soft_key.rs"]
mod soft_key;
#[path = "support/server.rs"]
mod support;

use std::sync::Arc;

use serde_json::{Value, json};
use soft_key::{SoftKey, hex, unhex};
use support::Server;
use tracegate::db::App;

const ORIGIN: &str = "http://localhost:8787";

fn add_body(app: &Server, person: &str, key: &SoftKey) -> Value {
    let options = app.json("POST", "/people/keys/options", json!({ "person": person })).json();
    let (auth, client) = key.register(&unhex(options["challenge"].as_str().unwrap()), ORIGIN);
    json!({
        "person": person, "nonce": options["nonce"], "credential_id": hex(&key.credential_id),
        "public_key": hex(&key.spki()), "alg": -7, "authenticator_data": hex(&auth), "client_data": hex(&client),
    })
}

#[test]
fn a_call_that_needs_a_touch_says_what_to_sign_and_is_taken_with_it() {
    let app = Arc::new(App::temporary().unwrap());
    app.set_web_origin(ORIGIN);
    let server = Server::start(app.clone());
    assert_eq!(server.json("PUT", "/people", json!({ "name": "Alice", "role": "owner", "actor": "Alice" })).status, 200);
    let alice = SoftKey::new();
    let body = add_body(&server, "Alice", &alice);
    assert_eq!(server.json("POST", "/people/keys", body).status, 200, "the workspace's first key");

    let body = add_body(&server, "Alice", &SoftKey::new());
    let answer = server.json("POST", "/people/keys", body.clone());
    assert_eq!(answer.status, 403);
    let error = &answer.json()["error"];
    assert_eq!(error["code"], "step_up_required");
    let asked = &error["step_up"];
    assert_eq!(asked["allow"], json!([hex(&alice.credential_id)]));
    let (auth, client, sig) = alice.sign(&unhex(asked["challenge"].as_str().unwrap()), ORIGIN);
    let mut with = body;
    with["step_up"] = json!({
        "nonce": asked["nonce"], "credential_id": hex(&alice.credential_id),
        "authenticator_data": hex(&auth), "client_data": hex(&client), "signature": hex(&sig),
    });
    let answer = server.json("POST", "/people/keys", with);
    assert_eq!(answer.status, 200, "{}", answer.text());
    assert!(answer.json()["endorsed_by"].as_str().unwrap().starts_with("stp"));
    server.stop();
}
