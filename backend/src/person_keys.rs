//! Person keys: the passkeys and security keys people touch to show it is them.
//!
//! Tracegate has no sign-in: the desktop's access token says only that a caller runs as this
//! user on this machine, which an agent with a shell does too. A key is something the person holds:
//! a program cannot touch it. Each key belongs to one of the people named on this desktop (see
//! `bypass`), is registered through the browser (`navigator.credentials.create`, checked in
//! `webauthn`), and only its public key is kept.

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
    let CeremonyKind::Create { person_id: for_whom } = &ceremony.kind;
    if *for_whom != person_id {
        return Err(AppError::invalid("this key was made for another person: add it again"));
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
    ctx.tx.execute(
        "INSERT INTO person_keys (id, person_id, person_name, credential_id, alg, public_key, fingerprint, label, created_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
        params![id, person_id, name, hex(&credential_id), input.alg, hex(&spki), webauthn::fingerprint(&spki), label, now()],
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
