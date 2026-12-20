//! Person keys: the passkeys and security keys people touch to show it is them.
//!
//! Tracegate has no sign-in: the desktop's access token says only that a caller runs as this
//! user on this machine, which an agent with a shell does too. A key is something the person holds:
//! a program cannot touch it. Each key belongs to one of the people named on this desktop (see
//! `bypass`), is registered through the browser (`navigator.credentials.create`, checked in
//! `webauthn`), and only its public key is kept.
//!
//! A touch (step-up) is asked for before an operation a person only may do, when it must be
//! someone's: the call is answered `step_up_required` with what to sign, a short statement naming
//! the operation, what it acts on, the hash of its input and a nonce; the browser has the key sign
//! it (`navigator.credentials.get`) and the call is made again with the signature (`step_up`). The
//! signature is kept (`step_ups`), journaled with the run it is about, so a run's proof carries it.
//!
//! Keys are always added with a touch, but the workspace's very first (taken on the desktop's
//! session): a later key of a person by one of theirs, a first key of a person by an owner's.

use std::time::{Duration, Instant};

use rusqlite::{OptionalExtension, params};
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::bypass::person;
use crate::db::{App, new_id, now};
use crate::error::{AppError, Result};
use crate::ops::{Ctx, Op, op};
use crate::webauthn::{self, hex, unhex};

/// How long a ceremony the browser was asked for may take.
const CEREMONY_LIFETIME: Duration = Duration::from_secs(5 * 60);

/// A ceremony under way: what the browser was asked to do, for which challenge.
pub struct Ceremony {
    pub kind: CeremonyKind,
    pub challenge: [u8; 32],
    pub at: Instant,
}

pub enum CeremonyKind {
    /// A new key for this person (its id).
    Create { person_id: String },
    /// A touch on a key, to sign this statement.
    Touch { statement: String },
}

impl App {
    /// Says which page touches are taken from: the desktop's own, `http://localhost:<port>`.
    pub fn set_web_origin(&self, origin: &str) {
        *self.web_origin.write().unwrap_or_else(|e| e.into_inner()) = Some(origin.trim_end_matches('/').to_string());
    }

    pub fn web_origin(&self) -> Option<String> {
        self.web_origin.read().unwrap_or_else(|e| e.into_inner()).clone()
    }

    fn begin_ceremony(&self, kind: CeremonyKind, challenge: [u8; 32]) -> String {
        let nonce = random_hex(16);
        let mut all = self.ceremonies.lock().unwrap_or_else(|e| e.into_inner());
        all.retain(|_, c| c.at.elapsed() < CEREMONY_LIFETIME);
        all.insert(nonce.clone(), Ceremony { kind, challenge, at: Instant::now() });
        nonce
    }

    /// The ceremony of this nonce, used up: whatever comes of it, it is not taken twice.
    pub(crate) fn take_ceremony(&self, nonce: &str) -> Option<Ceremony> {
        let mut all = self.ceremonies.lock().unwrap_or_else(|e| e.into_inner());
        all.remove(nonce).filter(|c| c.at.elapsed() < CEREMONY_LIFETIME)
    }
}

/// `n` random bytes, as hexadecimal.
pub(crate) fn random_hex(n: usize) -> String {
    use ring::rand::SecureRandom;
    let mut bytes = vec![0u8; n];
    ring::rand::SystemRandom::new().fill(&mut bytes).expect("the system's random numbers");
    hex(&bytes)
}

/// The origin check of a touch taken now: the desktop's own pages, at its port.
pub(crate) fn origin_check(app: &App) -> Result<impl Fn(&str) -> bool> {
    let origin = app.web_origin().ok_or_else(|| {
        AppError::Conflict("this desktop does not know the address of its own pages, so it takes no key".into())
    })?;
    Ok(move |o: &str| o == origin)
}

/// A person named on this desktop, by name: id, name as kept, role.
pub(crate) fn find_person(ctx: &Ctx, name: &str) -> Result<(String, String, String)> {
    let mut stmt = ctx.tx.prepare("SELECT id, name, role FROM people")?;
    let all: Vec<(String, String, String)> =
        stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?.collect::<rusqlite::Result<_>>()?;
    all.into_iter().find(|(_, n, _)| person(n) == person(name)).ok_or_else(|| {
        AppError::NotFound(format!("no one named '{}' on this desktop: name the person first (People)", name.trim()))
    })
}

/// One key, as shown: never its public key, which says nothing to a person.
fn key_view(r: &rusqlite::Row) -> rusqlite::Result<Value> {
    Ok(json!({
        "id": r.get::<_, String>("id")?,
        "person_id": r.get::<_, String>("person_id")?,
        "person": r.get::<_, String>("person_name")?,
        "label": r.get::<_, String>("label")?,
        "fingerprint": r.get::<_, String>("fingerprint")?,
        "alg": r.get::<_, i64>("alg")?,
        "endorsed_by": r.get::<_, Option<String>>("endorsed_by")?,
        "created_at": r.get::<_, String>("created_at")?,
        "last_used_at": r.get::<_, Option<String>>("last_used_at")?,
        "removed_at": r.get::<_, Option<String>>("removed_at")?,
        "removed_by": r.get::<_, Option<String>>("removed_by")?,
    }))
}

fn load_key(ctx: &Ctx, id: &str) -> Result<Value> {
    ctx.tx
        .query_row("SELECT * FROM person_keys WHERE id = ?1", [id], key_view)
        .optional()?
        .ok_or_else(|| AppError::not_found("key", id))
}

/// Removes the keys of a person who is no longer named here.
pub(crate) fn remove_all_of(ctx: &Ctx, person_id: &str, by: &str) -> Result<()> {
    ctx.tx.execute(
        "UPDATE person_keys SET removed_at = ?2, removed_by = ?3 WHERE person_id = ?1 AND removed_at IS NULL",
        params![person_id, now(), by],
    )?;
    Ok(())
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct NoInput {}

fn person_keys(ctx: &Ctx, _: NoInput) -> Result<Value> {
    let mut stmt = ctx.tx.prepare("SELECT * FROM person_keys ORDER BY person_name, created_at")?;
    let keys: Vec<Value> = stmt.query_map([], key_view)?.collect::<rusqlite::Result<_>>()?;
    Ok(json!({ "keys": keys, "rp_id": webauthn::RP_ID }))
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct OptionsInput {
    /// The person the new key is for, by the name they act under.
    person: String,
    /// Who asks: kept in the audit record.
    #[allow(dead_code)]
    actor: Option<String>,
}

/// What the browser is asked to make a key with (`navigator.credentials.create`).
fn person_key_options(ctx: &Ctx, input: OptionsInput) -> Result<Value> {
    let (person_id, name, _) = find_person(ctx, &input.person)?;
    let challenge = webauthn::sha256(random_hex(32).as_bytes());
    let nonce = ctx.app.begin_ceremony(CeremonyKind::Create { person_id: person_id.clone() }, challenge);
    let mut stmt = ctx.tx.prepare("SELECT credential_id FROM person_keys WHERE removed_at IS NULL")?;
    let exclude: Vec<String> = stmt.query_map([], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
    Ok(json!({
        "nonce": nonce,
        "challenge": hex(&challenge),
        "rp_id": webauthn::RP_ID,
        "user": { "id": hex(person_id.as_bytes()), "name": name },
        "algorithms": webauthn::ALGORITHMS,
        "exclude": exclude,
    }))
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct AddInput {
    /// The person the key is for.
    person: String,
    /// A name for the key, to tell it from the person's others ("YubiKey", "laptop").
    label: Option<String>,
    /// The nonce `person_key_options` gave.
    nonce: String,
    /// What the browser returned, as hexadecimal: the credential's id (`rawId`), its public key
    /// (`getPublicKey()`), the authenticator data and the client data (`clientDataJSON`).
    credential_id: String,
    public_key: String,
    alg: i64,
    authenticator_data: String,
    client_data: String,
    /// Who adds it: kept in the audit record.
    #[allow(dead_code)]
    actor: Option<String>,
}

fn person_key_add(ctx: &Ctx, input: AddInput) -> Result<Value> {
    let (person_id, name, _) = find_person(ctx, &input.person)?;
    let ceremony = ctx
        .app
        .take_ceremony(&input.nonce)
        .ok_or_else(|| AppError::invalid("this key was made for a request that is over or unknown: add it again"))?;
    match &ceremony.kind {
        CeremonyKind::Create { person_id: for_whom } if *for_whom == person_id => {}
        CeremonyKind::Create { .. } => return Err(AppError::invalid("this key was made for another person: add it again")),
        CeremonyKind::Touch { .. } => return Err(AppError::invalid("this nonce is a touch's, not a new key's: add it again")),
    }
    let credential_id = unhex(&input.credential_id, "credential_id").map_err(AppError::invalid)?;
    let spki = unhex(&input.public_key, "public_key").map_err(AppError::invalid)?;
    let auth = unhex(&input.authenticator_data, "authenticator_data").map_err(AppError::invalid)?;
    let client = unhex(&input.client_data, "client_data").map_err(AppError::invalid)?;
    let origin_ok = origin_check(ctx.app)?;
    webauthn::check_registration(input.alg, &spki, &credential_id, &ceremony.challenge, &origin_ok, &auth, &client)
        .map_err(|e| AppError::invalid(format!("the key cannot be added: {e}")))?;
    let taken: bool =
        ctx.tx.query_row("SELECT COUNT(*) > 0 FROM person_keys WHERE credential_id = ?1", [hex(&credential_id)], |r| r.get(0))?;
    if taken {
        return Err(AppError::conflict("this key is registered already"));
    }
    let label = input.label.as_deref().unwrap_or("").trim().chars().take(80).collect::<String>();
    let id = new_id("key");
    // The touch that let it in (none: the workspace's first key, see `need`).
    let endorsed_by = ctx.signer.as_ref().map(|s| s.touch_id.clone());
    ctx.tx.execute(
        "INSERT INTO person_keys (id, person_id, person_name, credential_id, alg, public_key, fingerprint, label, endorsed_by, created_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
        params![
            id,
            person_id,
            name,
            hex(&credential_id),
            input.alg,
            hex(&spki),
            webauthn::fingerprint(&spki),
            label,
            endorsed_by,
            now()
        ],
    )?;
    load_key(ctx, &id)
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct RemoveInput {
    key_id: String,
    actor: Option<String>,
}

fn person_key_remove(ctx: &Ctx, input: RemoveInput) -> Result<Value> {
    let key = load_key(ctx, &input.key_id)?;
    if !key["removed_at"].is_null() {
        return Err(AppError::conflict("this key was removed already"));
    }
    let by = input.actor.as_deref().unwrap_or("").trim().to_string();
    ctx.tx.execute("UPDATE person_keys SET removed_at = ?2, removed_by = ?3 WHERE id = ?1", params![input.key_id, now(), by])?;
    load_key(ctx, &input.key_id)
}

// ---------------------------------------------------------------------------------------------
// Touches (step-up).

/// Who touched, for an operation that needed it: the signer replaces the `actor` it was given.
#[derive(Debug, Clone)]
pub struct Signer {
    /// The touch, as kept (`step_ups`).
    pub touch_id: String,
    pub key_id: String,
    pub person_id: String,
    pub person_name: String,
    pub role: String,
}

/// Whose key must be touched for an operation.
#[derive(Debug, Clone, PartialEq)]
enum Need {
    Nobody,
    /// This person's (id, name).
    Person(String, String),
    /// Someone with the owner role's.
    Owner,
    /// This person's or an owner's.
    PersonOrOwner(String, String),
}

impl Need {
    fn who(&self) -> String {
        match self {
            Need::Nobody => String::new(),
            Need::Person(_, name) => format!("{name}'s key"),
            Need::Owner => "the key of someone with the owner role".into(),
            Need::PersonOrOwner(_, name) => format!("{name}'s key, or the key of someone with the owner role"),
        }
    }
}

/// Callers that are the desktop itself (its publisher, its engine): never asked for a touch.
pub(crate) fn exempt(source: &str) -> bool {
    matches!(source, "internal" | "worker" | "engine")
}

fn person_by_name(conn: &rusqlite::Connection, name: &str) -> Result<Option<(String, String, String)>> {
    let mut stmt = conn.prepare("SELECT id, name, role FROM people")?;
    let all: Vec<(String, String, String)> =
        stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?.collect::<rusqlite::Result<_>>()?;
    Ok(all.into_iter().find(|(_, n, _)| person(n) == person(name)))
}

fn text<'a>(input: &'a Value, key: &str) -> &'a str {
    input.get(key).and_then(Value::as_str).unwrap_or("")
}

/// Whose touch an operation needs, for this input.
fn need(conn: &rusqlite::Connection, op: &str, input: &Value) -> Result<Need> {
    Ok(match op {
        "person_key_add" => {
            let any: bool = conn.query_row("SELECT COUNT(*) > 0 FROM person_keys", [], |r| r.get(0))?;
            match person_by_name(conn, text(input, "person"))? {
                // The workspace has never had a key: its first comes on the desktop's session.
                _ if !any => Need::Nobody,
                Some((id, name, _)) => {
                    let theirs: bool = conn.query_row(
                        "SELECT COUNT(*) > 0 FROM person_keys WHERE person_id = ?1 AND removed_at IS NULL",
                        [&id],
                        |r| r.get(0),
                    )?;
                    if theirs { Need::Person(id, name) } else { Need::Owner }
                }
                None => Need::Owner,
            }
        }
        "person_key_remove" => {
            let of: Option<(String, String)> = conn
                .query_row("SELECT person_id, person_name FROM person_keys WHERE id = ?1", [text(input, "key_id")], |r| {
                    Ok((r.get(0)?, r.get(1)?))
                })
                .optional()?;
            match of {
                Some((id, name)) => Need::PersonOrOwner(id, name),
                None => Need::Nobody,
            }
        }
        _ => Need::Nobody,
    })
}

/// The keys that may answer: (id, credential id).
fn keys_for(conn: &rusqlite::Connection, need: &Need) -> Result<Vec<(String, String)>> {
    const IN_USE: &str =
        "SELECT k.id, k.credential_id FROM person_keys k LEFT JOIN people p ON p.id = k.person_id WHERE k.removed_at IS NULL";
    let (filter, person) = match need {
        Need::Nobody => return Ok(Vec::new()),
        Need::Person(id, _) => ("k.person_id = ?1", Some(id)),
        Need::Owner => ("p.role = 'owner'", None),
        Need::PersonOrOwner(id, _) => ("(k.person_id = ?1 OR p.role = 'owner')", Some(id)),
    };
    let mut stmt = conn.prepare(&format!("{IN_USE} AND {filter} ORDER BY k.created_at"))?;
    let row = |r: &rusqlite::Row| Ok((r.get(0)?, r.get(1)?));
    let keys = match person {
        Some(id) => stmt.query_map([id], row)?.collect::<rusqlite::Result<_>>()?,
        None => stmt.query_map([], row)?.collect::<rusqlite::Result<_>>()?,
    };
    Ok(keys)
}

/// JSON with its keys in order, whatever order they came in: what an input's hash is taken of.
pub fn canonical(value: &Value) -> String {
    match value {
        Value::Object(map) => {
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort();
            let parts: Vec<String> = keys
                .into_iter()
                .map(|k| format!("{}:{}", serde_json::to_string(k).unwrap_or_default(), canonical(&map[k])))
                .collect();
            format!("{{{}}}", parts.join(","))
        }
        Value::Array(items) => format!("[{}]", items.iter().map(canonical).collect::<Vec<_>>().join(",")),
        other => other.to_string(),
    }
}

/// The statement a touch signs for an operation and its input: the operation, what it acts on
/// (its ids, a person, a new key's fingerprint), the hash of the rest and a nonce. Its SHA-256 is
/// the challenge. `actor` is not part of it: the signer is who acts.
pub fn statement(op: &str, input: &Value, nonce: &str) -> String {
    let mut fields = input.as_object().cloned().unwrap_or_default();
    fields.remove("actor");
    fields.remove("step_up");
    let mut on: Vec<String> = fields
        .iter()
        .filter(|(k, v)| (k.ends_with("_id") || *k == "person" || *k == "name") && v.is_string())
        .map(|(k, v)| format!("{k}={v}"))
        .collect();
    if let Some(key) = fields.get("public_key").and_then(Value::as_str).and_then(|k| unhex(k, "key").ok()) {
        on.push(format!("key={}", webauthn::fingerprint(&key)));
    }
    on.sort();
    let hash = hex(&webauthn::sha256(canonical(&Value::Object(fields)).as_bytes()));
    format!("{}\nop: {op}\non: {}\ninput: {hash}\nnonce: {nonce}\n", webauthn::STATEMENT_HEAD, on.join(" "))
}

/// A touch as the browser returns it (`navigator.credentials.get`), as hexadecimal.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Given {
    nonce: String,
    credential_id: String,
    authenticator_data: String,
    client_data: String,
    signature: String,
}

/// A touch that held, ready to be kept.
pub(crate) struct Touch {
    pub signer: Signer,
    statement: String,
    credential_id: String,
    fingerprint: String,
    alg: i64,
    public_key: String,
    authenticator_data: String,
    client_data: String,
    signature: String,
    origin: String,
    user_verified: bool,
}

/// For a mutating operation a person only may do: the touch it needs, checked, or the error that
/// asks for one. `given` is the `step_up` taken out of the input. Nobody's touch needed: none.
pub(crate) fn step_up(
    app: &App,
    conn: &rusqlite::Connection,
    op: &str,
    input: &Value,
    given: Option<Value>,
) -> Result<Option<Touch>> {
    let need = need(conn, op, input)?;
    if need == Need::Nobody {
        return Ok(None);
    }
    let allowed = keys_for(conn, &need)?;
    if allowed.is_empty() {
        return Err(AppError::Forbidden(format!("this needs a touch of {}, and none is registered here", need.who())));
    }
    let Some(given) = given else {
        let nonce = random_hex(16);
        let statement = statement(op, input, &nonce);
        let challenge = webauthn::challenge_of(&statement);
        app.ceremonies.lock().unwrap_or_else(|e| e.into_inner()).insert(
            nonce.clone(),
            Ceremony { kind: CeremonyKind::Touch { statement: statement.clone() }, challenge, at: Instant::now() },
        );
        return Err(AppError::StepUp(
            format!("this needs a touch of {} (a passkey or security key)", need.who()),
            Box::new(json!({
                "nonce": nonce, "challenge": hex(&challenge), "rp_id": webauthn::RP_ID, "statement": statement,
                "allow": allowed.iter().map(|(_, c)| c).collect::<Vec<_>>(), "who": need.who(),
            })),
        ));
    };
    let given: Given = serde_json::from_value(given)
        .map_err(|e| AppError::invalid(format!("step_up is not a touch as the browser gives it: {e}")))?;
    let again = || AppError::invalid("this touch was for another request, or is over: touch the key again");
    let ceremony = app.take_ceremony(&given.nonce).ok_or_else(again)?;
    let CeremonyKind::Touch { statement: asked } = &ceremony.kind else { return Err(again()) };
    if *asked != statement(op, input, &given.nonce) {
        return Err(again());
    }
    let credential_id = given.credential_id.to_ascii_lowercase();
    let Some((key_id, _)) = allowed.iter().find(|(_, c)| *c == credential_id) else {
        return Err(AppError::Forbidden(format!("this needs a touch of {}: not of this key", need.who())));
    };
    let (person_id, person_name, alg, public_key, fingerprint, count): (String, String, i64, String, String, i64) = conn
        .query_row(
            "SELECT person_id, person_name, alg, public_key, fingerprint, sign_count FROM person_keys WHERE id = ?1",
            [key_id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?)),
        )?;
    let role: String =
        conn.query_row("SELECT role FROM people WHERE id = ?1", [&person_id], |r| r.get(0)).optional()?.unwrap_or_default();
    let bytes = |t: &str, what: &str| unhex(t, what).map_err(AppError::invalid);
    let origin_ok = origin_check(app)?;
    let (auth, client) = webauthn::check_assertion(
        alg,
        &bytes(&public_key, "public_key")?,
        &ceremony.challenge,
        &origin_ok,
        &bytes(&given.authenticator_data, "authenticator_data")?,
        &bytes(&given.client_data, "client_data")?,
        &bytes(&given.signature, "signature")?,
    )
    .map_err(|e| AppError::Forbidden(format!("the touch does not hold: {e}")))?;
    // A key that counts its touches never counts back: one that does was copied.
    if auth.sign_count != 0 && count != 0 && i64::from(auth.sign_count) <= count {
        return Err(AppError::Forbidden("this key's counter went back: it may have been copied, so it is not taken".into()));
    }
    conn.execute(
        "UPDATE person_keys SET sign_count = MAX(sign_count, ?2), last_used_at = ?3 WHERE id = ?1",
        params![key_id, i64::from(auth.sign_count), now()],
    )?;
    Ok(Some(Touch {
        signer: Signer { touch_id: new_id("stp"), key_id: key_id.clone(), person_id, person_name, role },
        statement: asked.clone(),
        credential_id,
        fingerprint,
        alg,
        public_key,
        authenticator_data: given.authenticator_data.to_ascii_lowercase(),
        client_data: given.client_data.to_ascii_lowercase(),
        signature: given.signature.to_ascii_lowercase(),
        origin: client.origin,
        user_verified: auth.user_verified(),
    }))
}

/// Keeps a touch: before the operation runs (a key it adds names it), in its transaction.
pub(crate) fn record(conn: &rusqlite::Connection, op: &str, t: &Touch) -> Result<()> {
    conn.execute(
        "INSERT INTO step_ups (id, op, statement, key_id, person_id, person_name, credential_id, fingerprint, alg, public_key,
                               authenticator_data, client_data, signature, origin, user_verified, at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16)",
        params![
            t.signer.touch_id,
            op,
            t.statement,
            t.signer.key_id,
            t.signer.person_id,
            t.signer.person_name,
            t.credential_id,
            t.fingerprint,
            t.alg,
            t.public_key,
            t.authenticator_data,
            t.client_data,
            t.signature,
            t.origin,
            t.user_verified as i64,
            now()
        ],
    )?;
    Ok(())
}

/// Names the run a kept touch was about, once the operation said which it touched.
pub(crate) fn about(conn: &rusqlite::Connection, touch_id: &str, item_id: &str) -> Result<()> {
    conn.execute("UPDATE step_ups SET item_id = ?2 WHERE id = ?1", params![touch_id, item_id])?;
    Ok(())
}

pub fn ops() -> Vec<Op> {
    vec![
        op(
            "person_keys",
            "GET",
            "/people/keys",
            "The keys people touch to show it is them (passkeys, security keys): whose each is, its name and fingerprint, when it was used and removed. Read only.",
            person_keys,
        )
        .person_only(),
        op(
            "person_key_options",
            "POST",
            "/people/keys/options",
            "Start adding a key for a person: what the browser makes it with (navigator.credentials.create). A person only.",
            person_key_options,
        )
        .person_only()
        .quiet(),
        op(
            "person_key_add",
            "POST",
            "/people/keys",
            "Add the key the browser made for a person: checked for the request it was made for, this desktop's page and the key the authenticator says it made. Only its public key is kept. A person only.",
            person_key_add,
        )
        .person_only(),
        op(
            "person_key_remove",
            "DELETE",
            "/people/keys/{key_id}",
            "Remove a key: it shows nothing any more. It is kept as removed, so what it signed stays checkable. A person only.",
            person_key_remove,
        )
        .person_only(),
    ]
}
