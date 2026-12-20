//! Sharing a project with the optional publication service.
//!
//! A project is private until a person turns sharing on. Then a revision is made of it, on
//! request (**Publish now**) or whenever it changes (**automatic sharing**): a complete record,
//! frozen when it is made (see [`build`]), queued here, and sent by [`send::step`] in the
//! background, in order, resuming where a transfer stopped. The engine never waits for the
//! network, and nothing comes back from the service but transport status, receipts and link
//! answers: it cannot change a workflow here.
//!
//! Pausing stops sending (what is queued stays queued); stopping sharing cancels what is queued
//! and turns automatic sharing off; revoking a link and withdrawing what was published are
//! requests to the service, pending until it confirms them.

pub mod build;
pub mod scan;
pub mod secrets;
pub mod send;

use rusqlite::{OptionalExtension, params};
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::db::{App, new_id, now};
use crate::error::{AppError, Result};
use crate::ops::{Ctx, Op, direct_op, op};

pub fn ops() -> Vec<Op> {
    vec![
        op(
            "share_status",
            "GET",
            "/projects/{project_id}/sharing",
            "Whether a project is shared, and how its publication stands: the service, automatic sharing, pause, the revisions queued, sent or refused, what blocks one, the last revision the service acknowledged, and requests (revoked links, withdrawal) waiting for it to confirm. Read only.",
            share_status,
        ),
        direct_op(
            "share_configure",
            "PUT",
            "/projects/{project_id}/sharing",
            "Turn sharing of a project on, with a publication service (`service_url`, https unless it is on this machine). `credential`: the publisher credential the service's operator made; it is checked with the service and kept in the system's credential store, never in the workspace. Without it, the one kept for that service is used. Nothing is published until Publish now or automatic sharing.",
            share_configure,
        )
        .person_only(),
        op(
            "share_preview",
            "GET",
            "/projects/{project_id}/sharing/preview",
            "What Publish now would send: the objects of each part (project, definitions, states, history, reports, evidence) with their sizes, what looks like a credential, evidence that a person must review first, and what is withheld. Nothing is stored or sent.",
            share_preview,
        )
        .person_only(),
        op(
            "share_publish_now",
            "POST",
            "/projects/{project_id}/sharing/publish",
            "Make a revision of the project for publication and queue it. It is checked first: if anything looks like a credential, or evidence waits for review, it is kept here, blocked, and the service keeps showing the last good revision.",
            share_publish_now,
        )
        .person_only(),
        op(
            "share_auto",
            "PUT",
            "/projects/{project_id}/sharing/auto",
            "Turn automatic sharing on or off (`enabled`): a new revision is queued whenever the project changes.",
            share_auto,
        )
        .person_only(),
        op(
            "share_file_limit",
            "PUT",
            "/projects/{project_id}/sharing/file-limit",
            "Set the largest file (document or result evidence) whose bytes are published (`max_bytes`, at most 1 GiB; 0 publishes no bytes). A larger file is listed in the revision as not published, with its size and digest; it does not hold publication back.",
            share_file_limit,
        )
        .person_only(),
        op(
            "share_pause",
            "PUT",
            "/projects/{project_id}/sharing/pause",
            "Pause or resume sending (`paused`). Paused, what is queued stays queued, and links and published material are unchanged.",
            share_pause,
        )
        .person_only(),
        op(
            "share_stop",
            "POST",
            "/projects/{project_id}/sharing/stop",
            "Stop sharing: turn automatic sharing off and cancel every revision not yet sent. What the service shows stays until it is withdrawn, and links stay until revoked.",
            share_stop,
        )
        .person_only(),
        op(
            "share_review",
            "POST",
            "/projects/{project_id}/sharing/reviews",
            "Decide on what the checks found (`subject` as the preview names it): evidence `blob:<sha256>` is published or withheld (`publish`, `withhold`), and a finding `finding:<fingerprint>` that is not a credential is let through (`not_secret`). A reason is required, and kept.",
            share_review,
        )
        .person_only(),
        direct_op(
            "share_link_create",
            "POST",
            "/projects/{project_id}/sharing/links",
            "Make a private link to the published project, for people who may read it. Its address (with its secret) is shown this once. The service must be reachable.",
            share_link_create,
        )
        .person_only(),
        direct_op(
            "share_link_list",
            "GET",
            "/projects/{project_id}/sharing/links",
            "The project's links as the service knows them (never their secrets), and revocations still waiting for it to confirm.",
            share_link_list,
        )
        .person_only(),
        direct_op(
            "share_link_rotate",
            "POST",
            "/projects/{project_id}/sharing/links/{link_id}/rotate",
            "Replace a link: the old one stops working, also in sessions already open, and the new address is shown this once. Copies people already downloaded cannot be recalled.",
            share_link_rotate,
        )
        .person_only(),
        direct_op(
            "share_link_revoke",
            "DELETE",
            "/projects/{project_id}/sharing/links/{link_id}",
            "Revoke a link. When the service cannot be reached, the revocation is recorded and stays pending until the service confirms it: the link may still work until then.",
            share_link_revoke,
        )
        .person_only(),
        direct_op(
            "share_withdraw",
            "POST",
            "/projects/{project_id}/sharing/withdraw",
            "Withdraw what the service shows of the project: every published revision, its evidence and its links. Sharing stops here too. Pending until the service confirms. Copies people already downloaded cannot be recalled.",
            share_withdraw,
        )
        .person_only(),
        direct_op(
            "share_repair",
            "POST",
            "/projects/{project_id}/sharing/repair",
            "After the service refused a revision (it shows another one than this desktop expected), make a new revision that follows what the service shows, and queue it. The refused one is kept as cancelled.",
            share_repair,
        )
        .person_only(),
        op(
            "share_auto_queue",
            "POST",
            "/projects/{project_id}/sharing/auto-queue",
            "Automatic sharing: queue a revision if the project changed since the last one.",
            share_auto_queue,
        )
        .internal()
        .quiet(),
    ]
}

fn share_auto_queue(ctx: &Ctx, input: ProjectRef) -> Result<Value> {
    Ok(queue(ctx, &input.project_id, "auto", true)?.unwrap_or(Value::Null))
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct ProjectRef {
    project_id: String,
}

pub(crate) struct Sharing {
    pub project_id: String,
    pub service_url: String,
    pub publisher_id: String,
    pub auto: bool,
    pub paused: bool,
    pub server_head: Option<u64>,
    pub server_last: u64,
    /// The largest file whose bytes are published.
    pub max_file_bytes: u64,
}

/// Every address a project of this workspace publishes to.
pub fn service_urls(app: &App) -> Result<Vec<String>> {
    let db = app.db.lock().map_err(|_| AppError::Internal("database lock poisoned".into()))?;
    let mut stmt = db.prepare("SELECT DISTINCT service_url FROM sharing ORDER BY service_url")?;
    let urls = stmt.query_map([], |r| r.get(0))?.collect::<rusqlite::Result<Vec<String>>>()?;
    Ok(urls)
}

pub(crate) fn sharing(tx: &rusqlite::Connection, project_id: &str) -> Result<Option<Sharing>> {
    Ok(tx
        .query_row(
            "SELECT project_id, service_url, publisher_id, auto, paused, server_head, server_last, max_file_bytes FROM sharing WHERE project_id = ?1",
            [project_id],
            |r| {
                Ok(Sharing {
                    project_id: r.get(0)?,
                    service_url: r.get(1)?,
                    publisher_id: r.get(2)?,
                    auto: r.get::<_, i64>(3)? != 0,
                    paused: r.get::<_, i64>(4)? != 0,
                    server_head: r.get::<_, Option<i64>>(5)?.map(|h| h as u64),
                    server_last: r.get::<_, i64>(6)? as u64,
                    max_file_bytes: r.get::<_, i64>(7)?.max(0) as u64,
                })
            },
        )
        .optional()?)
}

fn required(ctx: &Ctx, project_id: &str) -> Result<Sharing> {
    crate::ops::project::load_project(ctx, project_id)?;
    sharing(ctx.tx, project_id)?.ok_or_else(|| {
        AppError::invalid("this project is not shared: turn sharing on with a publication service first (share_configure)")
    })
}

fn share_status(ctx: &Ctx, input: ProjectRef) -> Result<Value> {
    crate::ops::project::load_project(ctx, &input.project_id)?;
    let Some(s) = sharing(ctx.tx, &input.project_id)? else {
        return Ok(json!({ "project_id": input.project_id, "shared": false }));
    };
    let row: Value = ctx.tx.query_row(
        "SELECT last_success_at, last_attempt_at, last_error, created_at FROM sharing WHERE project_id = ?1",
        [&input.project_id],
        |r| {
            Ok(json!({ "last_success_at": r.get::<_, Option<String>>(0)?, "last_attempt_at": r.get::<_, Option<String>>(1)?,
                       "last_error": r.get::<_, String>(2)?, "shared_since": r.get::<_, String>(3)? }))
        },
    )?;
    let mut stmt = ctx.tx.prepare(
        "SELECT seq, revision, parent_revision, manifest_sha256, state, reason, findings, attempts, next_try_at, last_error, receipt, created_at, acked_at,
                (SELECT COUNT(*) FROM publication_objects o WHERE o.publication_seq = p.seq),
                (SELECT COALESCE(SUM(size), 0) FROM publication_objects o WHERE o.publication_seq = p.seq)
           FROM publications p WHERE project_id = ?1 ORDER BY seq DESC LIMIT 50",
    )?;
    let publications: Vec<Value> = stmt
        .query_map([&input.project_id], |r| {
            let findings: String = r.get(6)?;
            let receipt: Option<String> = r.get(10)?;
            Ok(json!({
                "seq": r.get::<_, i64>(0)?, "revision": r.get::<_, i64>(1)?, "parent_revision": r.get::<_, Option<i64>>(2)?,
                "manifest_sha256": r.get::<_, String>(3)?, "state": r.get::<_, String>(4)?, "reason": r.get::<_, String>(5)?,
                "blocked_by": serde_json::from_str::<Value>(&findings).unwrap_or(Value::Null), "attempts": r.get::<_, i64>(7)?,
                "next_try_at": r.get::<_, Option<String>>(8)?, "last_error": r.get::<_, String>(9)?,
                "receipt": receipt.and_then(|t| serde_json::from_str::<Value>(&t).ok()),
                "created_at": r.get::<_, String>(11)?, "acked_at": r.get::<_, Option<String>>(12)?,
                "objects": r.get::<_, i64>(13)?, "bytes": r.get::<_, i64>(14)?,
            }))
        })?
        .collect::<rusqlite::Result<_>>()?;
    drop(stmt);
    let last_published = publications.iter().find(|p| p["state"] == "committed").cloned();
    let pending: Vec<&Value> =
        publications.iter().filter(|p| matches!(p["state"].as_str(), Some("queued" | "sending"))).collect();
    let requests = requests(ctx.tx, &input.project_id, true)?;
    let credential = secrets::credential(&s.service_url);
    Ok(json!({
        "project_id": s.project_id, "shared": true, "service_url": s.service_url, "publisher_id": s.publisher_id,
        "auto": s.auto, "paused": s.paused, "server_head": s.server_head, "max_file_bytes": s.max_file_bytes,
        "credential": match credential { Ok(Some((_, from))) => json!({ "present": true, "kept_in": from }), Ok(None) => json!({ "present": false }), Err(e) => json!({ "present": false, "problem": e }) },
        "last_success_at": row["last_success_at"], "last_attempt_at": row["last_attempt_at"], "last_error": row["last_error"],
        "shared_since": row["shared_since"],
        "last_published": last_published, "pending": pending.len(), "publications": publications, "requests": requests,
    }))
}

pub(crate) fn requests(conn: &rusqlite::Connection, project_id: &str, all: bool) -> Result<Vec<Value>> {
    let mut stmt = conn.prepare(&format!(
        "SELECT id, kind, target, state, attempts, next_try_at, last_error, created_at, done_at FROM share_requests
          WHERE project_id = ?1 {} ORDER BY created_at",
        if all { "" } else { "AND state = 'pending'" }
    ))?;
    let out = stmt
        .query_map([project_id], |r| {
            Ok(json!({ "id": r.get::<_, String>(0)?, "kind": r.get::<_, String>(1)?, "target": r.get::<_, String>(2)?,
                       "state": r.get::<_, String>(3)?, "attempts": r.get::<_, i64>(4)?, "next_try_at": r.get::<_, Option<String>>(5)?,
                       "last_error": r.get::<_, String>(6)?, "created_at": r.get::<_, String>(7)?, "done_at": r.get::<_, Option<String>>(8)? }))
        })?
        .collect::<rusqlite::Result<_>>()?;
    Ok(out)
}

/// https, or plain http to this machine only.
pub fn check_service_url(url: &str) -> Result<String> {
    let url = url.trim().trim_end_matches('/').to_string();
    let rest = if let Some(rest) = url.strip_prefix("https://") {
        rest
    } else if let Some(rest) = url.strip_prefix("http://") {
        let host = rest.split(['/', '?']).next().unwrap_or("");
        let host = host.rsplit_once(':').map(|(h, _)| h).unwrap_or(host);
        if !matches!(host, "127.0.0.1" | "localhost" | "[::1]") {
            return Err(AppError::invalid(
                "a publication service on another machine must be reached over https: the credential and the project would cross the network in the clear",
            ));
        }
        rest
    } else {
        return Err(AppError::invalid("service_url must start with https:// (or http:// for a service on this machine)"));
    };
    if rest.is_empty() || rest.contains(['@', ' ', '#']) {
        return Err(AppError::invalid("service_url is not a plain address"));
    }
    Ok(url)
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct ConfigureInput {
    project_id: String,
    service_url: String,
    /// The publisher credential (`tgp_…`). Kept in the system's credential store, never shown again.
    credential: Option<String>,
    actor: Option<String>,
}

fn share_configure(app: &App, input: ConfigureInput) -> Result<Value> {
    let url = check_service_url(&input.service_url)?;
    app.run("project_get", json!({ "project_id": input.project_id }), "rest")?;
    let given = input.credential.as_deref().map(str::trim).filter(|c| !c.is_empty());
    if let Some(c) = given
        && !c.starts_with("tgp_")
    {
        return Err(AppError::invalid("this is not a publisher credential (they start with tgp_)"));
    }
    let credential = match given {
        Some(c) => c.to_string(),
        None => secrets::credential(&url).map_err(AppError::invalid)?.map(|(c, _)| c).ok_or_else(|| {
            AppError::invalid("give the publisher credential the service's operator made (tracegate-share publisher add)")
        })?,
    };
    scan::remember(&credential);
    let who = send::Client::new(&url, &credential)
        .whoami()
        .map_err(|e| AppError::invalid(format!("the service did not accept it: {e}")))?;
    let publisher_id = who["publisher_id"].as_str().unwrap_or("").to_string();
    if given.is_some() {
        secrets::store().set(&secrets::key(&url), &credential).map_err(AppError::invalid)?;
    }
    let at = now();
    let conn = app.db.lock().map_err(|_| AppError::Internal("database lock poisoned".into()))?;
    conn.execute(
        "INSERT INTO sharing (project_id, service_url, publisher_id, created_at, updated_at) VALUES (?1, ?2, ?3, ?4, ?4)
         ON CONFLICT (project_id) DO UPDATE SET service_url = ?2, publisher_id = ?3, updated_at = ?4,
             server_head = CASE WHEN service_url = ?2 THEN server_head ELSE NULL END,
             server_last = CASE WHEN service_url = ?2 THEN server_last ELSE 0 END",
        params![input.project_id, url, publisher_id, at],
    )?;
    let _ = input.actor;
    Ok(json!({ "project_id": input.project_id, "service_url": url, "publisher_id": publisher_id, "publisher": who["name"],
               "credential_kept_in": if given.is_some() { secrets::store().describe() } else { "unchanged" } }))
}

fn share_preview(ctx: &Ctx, input: ProjectRef) -> Result<Value> {
    let s = required(ctx, &input.project_id)?;
    let revision = next_revision(ctx, &s)?;
    let built = build::build(ctx, &s.project_id, &s.publisher_id, revision, s.server_head, &now())?;
    let mut parts = serde_json::Map::new();
    for section in tracegate_types::publication::SECTIONS {
        let of: Vec<&build::Object> = built.objects.iter().filter(|o| o.section == section).collect();
        parts.insert(
            section.into(),
            json!({ "objects": of.len(), "bytes": of.iter().map(|o| o.entry.size).sum::<u64>(),
                    "list": of.iter().take(500).map(|o| json!({ "id": o.entry.id, "name": o.entry.name, "kind": o.entry.kind, "size": o.entry.size })).collect::<Vec<_>>() }),
        );
    }
    Ok(json!({
        "project_id": s.project_id, "revision": revision, "parts": parts,
        "findings": built.findings, "review": built.review, "withheld": built.withheld, "blocked": built.blocked(),
        "excluded": "Credentials of the runtime (job tokens) and the publisher credential are never published.",
    }))
}

fn next_revision(ctx: &Ctx, s: &Sharing) -> Result<u64> {
    let local: i64 =
        ctx.tx.query_row("SELECT COALESCE(MAX(revision), 0) FROM publications WHERE project_id = ?1", [&s.project_id], |r| {
            r.get(0)
        })?;
    Ok((local as u64).max(s.server_last) + 1)
}

/// The revision a new one follows: one whose commit was asked for but not yet acknowledged
/// (the service may show it already), or else the one the service was last seen to show.
fn parent_of_next(ctx: &Ctx, s: &Sharing) -> Result<Option<u64>> {
    let in_flight: Option<i64> = ctx
        .tx
        .query_row(
            "SELECT revision FROM publications WHERE project_id = ?1 AND commit_sent = 1 AND state IN ('queued', 'sending') ORDER BY seq DESC LIMIT 1",
            [&s.project_id],
            |r| r.get(0),
        )
        .optional()?;
    Ok(in_flight.map(|r| r as u64).or(s.server_head))
}

/// Makes a revision and queues it (or keeps it blocked). `only_if_changed`: not when its content
/// is the same as the last revision made.
pub(crate) fn queue(ctx: &Ctx, project_id: &str, reason: &str, only_if_changed: bool) -> Result<Option<Value>> {
    let s = required(ctx, project_id)?;
    if s.publisher_id.is_empty() {
        return Err(AppError::invalid("the publication service has not been reached yet: configure sharing again"));
    }
    let revision = next_revision(ctx, &s)?;
    let parent = parent_of_next(ctx, &s)?;
    let at = now();
    let built = build::build(ctx, project_id, &s.publisher_id, revision, parent, &at)?;
    if only_if_changed {
        let last: Option<i64> = ctx
            .tx
            .query_row(
                "SELECT seq FROM publications WHERE project_id = ?1 AND state NOT IN ('cancelled', 'superseded') ORDER BY seq DESC LIMIT 1",
                [project_id],
                |r| r.get(0),
            )
            .optional()?;
        if let Some(seq) = last {
            let same = {
                let mut stmt = ctx.tx.prepare("SELECT manifest FROM publications WHERE seq = ?1")?;
                let text: String = stmt.query_row([seq], |r| r.get(0))?;
                let m: tracegate_types::publication::Manifest = serde_json::from_str(&text)?;
                let before = build::content(m.sections.iter().flat_map(|(s, es)| es.iter().map(move |e| (s.as_str(), e))));
                before == built.content()
            };
            if same {
                return Ok(None);
            }
        }
    }
    let blocked = built.blocked();
    if !blocked {
        // A newer complete revision replaces older ones not sent yet: it holds their history too.
        ctx.tx.execute(
            "UPDATE publications SET state = 'superseded', next_try_at = NULL
              WHERE project_id = ?1 AND commit_sent = 0 AND state IN ('queued', 'sending', 'blocked', 'conflict')",
            [project_id],
        )?;
    }
    let text = built.manifest.to_canonical();
    let sha = crate::snapshot::sha256_hex(text.as_bytes());
    let findings = json!({ "findings": built.findings, "review": built.review });
    ctx.tx.execute(
        "INSERT INTO publications (project_id, revision, parent_revision, manifest, manifest_sha256, state, reason, findings, next_try_at, created_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?9)",
        params![
            project_id,
            revision as i64,
            parent.map(|p| p as i64),
            text,
            sha,
            if blocked { "blocked" } else { "queued" },
            reason,
            if blocked { findings.to_string() } else { "[]".to_string() },
            at
        ],
    )?;
    let seq = ctx.tx.last_insert_rowid();
    if !blocked {
        build::store(ctx, seq, &built)?;
    }
    Ok(Some(json!({
        "project_id": project_id, "revision": revision, "parent_revision": parent, "state": if blocked { "blocked" } else { "queued" },
        "manifest_sha256": sha, "objects": built.objects.len(), "findings": built.findings, "review": built.review,
        "message": if blocked {
            "Not published: correct what looks like a credential, or review it (share_review), then publish again. The service keeps showing the last good revision."
        } else {
            "Queued: it is sent in the background, and resumes after an interruption."
        },
    })))
}

fn share_publish_now(ctx: &Ctx, input: ProjectRef) -> Result<Value> {
    Ok(queue(ctx, &input.project_id, "manual", false)?.unwrap_or(Value::Null))
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct AutoInput {
    project_id: String,
    enabled: bool,
}

fn share_auto(ctx: &Ctx, input: AutoInput) -> Result<Value> {
    required(ctx, &input.project_id)?;
    ctx.tx.execute(
        "UPDATE sharing SET auto = ?2, updated_at = ?3 WHERE project_id = ?1",
        params![input.project_id, input.enabled as i64, now()],
    )?;
    Ok(json!({ "project_id": input.project_id, "auto": input.enabled }))
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct FileLimitInput {
    project_id: String,
    max_bytes: u64,
}

/// The most a project can set: one revision is held in memory while it is checked.
const MAX_FILE_LIMIT: u64 = 1 << 30;

fn share_file_limit(ctx: &Ctx, input: FileLimitInput) -> Result<Value> {
    required(ctx, &input.project_id)?;
    if input.max_bytes > MAX_FILE_LIMIT {
        return Err(AppError::invalid(format!("at most {MAX_FILE_LIMIT} bytes (1 GiB)")));
    }
    ctx.tx.execute(
        "UPDATE sharing SET max_file_bytes = ?2, updated_at = ?3 WHERE project_id = ?1",
        params![input.project_id, input.max_bytes as i64, now()],
    )?;
    Ok(json!({ "project_id": input.project_id, "max_file_bytes": input.max_bytes }))
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct PauseInput {
    project_id: String,
    paused: bool,
}

fn share_pause(ctx: &Ctx, input: PauseInput) -> Result<Value> {
    required(ctx, &input.project_id)?;
    ctx.tx.execute(
        "UPDATE sharing SET paused = ?2, updated_at = ?3 WHERE project_id = ?1",
        params![input.project_id, input.paused as i64, now()],
    )?;
    if !input.paused {
        // Resumed: try what is queued at once.
        ctx.tx.execute(
            "UPDATE publications SET next_try_at = ?2 WHERE project_id = ?1 AND state IN ('queued', 'sending')",
            params![input.project_id, now()],
        )?;
    }
    Ok(json!({ "project_id": input.project_id, "paused": input.paused }))
}

fn share_stop(ctx: &Ctx, input: ProjectRef) -> Result<Value> {
    required(ctx, &input.project_id)?;
    ctx.tx.execute("UPDATE sharing SET auto = 0, updated_at = ?2 WHERE project_id = ?1", params![input.project_id, now()])?;
    // A revision whose commit was asked for may be shown already: it is left to finish.
    let cancelled = ctx.tx.execute(
        "UPDATE publications SET state = 'cancelled', next_try_at = NULL
          WHERE project_id = ?1 AND commit_sent = 0 AND state IN ('queued', 'sending', 'blocked', 'conflict')",
        [&input.project_id],
    )?;
    Ok(json!({ "project_id": input.project_id, "auto": false, "cancelled": cancelled,
               "note": "What the service shows stays until it is withdrawn, and links work until they are revoked." }))
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct ReviewInput {
    project_id: String,
    /// `blob:<sha256>` or `finding:<fingerprint>`, as the preview names it.
    subject: String,
    /// `publish` or `withhold` for evidence, `not_secret` for a finding.
    decision: String,
    reason: String,
    actor: Option<String>,
}

fn share_review(ctx: &Ctx, input: ReviewInput) -> Result<Value> {
    required(ctx, &input.project_id)?;
    let reason = input.reason.trim();
    if reason.is_empty() {
        return Err(AppError::invalid("say why (reason): it is kept with the decision"));
    }
    let ok = match (input.subject.split_once(':'), input.decision.as_str()) {
        (Some(("blob", sha)), "publish" | "withhold") => crate::blobstore::is_sha256(sha),
        (Some(("finding", f)), "not_secret") => !f.is_empty(),
        _ => false,
    };
    if !ok {
        return Err(AppError::invalid(
            "evidence (blob:<sha256>) is published or withheld; a finding (finding:<fingerprint>) can only be marked not_secret",
        ));
    }
    ctx.tx.execute(
        "INSERT INTO share_reviews (project_id, subject, decision, reason, actor, at) VALUES (?1, ?2, ?3, ?4, ?5, ?6)
         ON CONFLICT (project_id, subject) DO UPDATE SET decision = ?3, reason = ?4, actor = ?5, at = ?6",
        params![input.project_id, input.subject, input.decision, reason, input.actor.unwrap_or_default(), now()],
    )?;
    Ok(json!({ "project_id": input.project_id, "subject": input.subject, "decision": input.decision }))
}

/// The service and credential of a shared project, read outside any transaction.
fn client_for(app: &App, project_id: &str) -> Result<(Sharing, send::Client)> {
    let conn = app.db.lock().map_err(|_| AppError::Internal("database lock poisoned".into()))?;
    let s = sharing(&conn, project_id)?.ok_or_else(|| AppError::invalid("this project is not shared"))?;
    drop(conn);
    let (credential, _) = secrets::credential(&s.service_url)
        .map_err(AppError::invalid)?
        .ok_or_else(|| AppError::invalid("no publisher credential is kept for this service: configure sharing again"))?;
    let client = send::Client::new(&s.service_url, &credential);
    Ok((s, client))
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct LinkCreateInput {
    project_id: String,
    /// Who the link is for, as a reminder: it does not identify whoever opens it.
    label: Option<String>,
    actor: Option<String>,
}

fn viewer_address(service_url: &str, token: &str) -> String {
    // The secret goes after '#': browsers never send it to the service, nor on as a referrer.
    format!("{service_url}/view#{token}")
}

fn share_link_create(app: &App, input: LinkCreateInput) -> Result<Value> {
    let (s, client) = client_for(app, &input.project_id)?;
    let link = client.link_create(&input.project_id, input.label.as_deref().unwrap_or("")).map_err(service_error)?;
    let token = link["token"].as_str().unwrap_or("").to_string();
    let _ = input.actor;
    Ok(json!({
        "id": link["id"], "label": link["label"], "address": viewer_address(&s.service_url, &token),
        "note": "Shown this once. Anyone with this address can read what is published of this project until the link is revoked; copies they download cannot be recalled.",
    }))
}

fn share_link_list(app: &App, input: ProjectRef) -> Result<Value> {
    let (_, client) = client_for(app, &input.project_id)?;
    let pending = {
        let conn = app.db.lock().map_err(|_| AppError::Internal("database lock poisoned".into()))?;
        requests(&conn, &input.project_id, false)?
    };
    match client.links(&input.project_id) {
        Ok(links) => Ok(json!({ "links": links["links"], "pending": pending, "reachable": true })),
        // Nothing published yet: the service does not know the project, so it has no links.
        Err(send::SendError::Refused(404, _)) => Ok(json!({ "links": [], "pending": pending, "reachable": true })),
        Err(e) => Ok(json!({ "links": [], "pending": pending, "reachable": false, "problem": e.to_string() })),
    }
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct LinkRef {
    project_id: String,
    link_id: String,
    actor: Option<String>,
}

fn share_link_rotate(app: &App, input: LinkRef) -> Result<Value> {
    let (s, client) = client_for(app, &input.project_id)?;
    let rotated = client.link_rotate(&input.project_id, &input.link_id).map_err(service_error)?;
    let token = rotated["link"]["token"].as_str().unwrap_or("").to_string();
    let _ = input.actor;
    Ok(json!({
        "revoked": input.link_id, "id": rotated["link"]["id"], "address": viewer_address(&s.service_url, &token),
        "note": "The old address no longer works, also in sessions already open. Copies already downloaded cannot be recalled.",
    }))
}

fn service_error(e: send::SendError) -> AppError {
    match e {
        send::SendError::Unreachable(m) => {
            AppError::invalid(format!("the publication service cannot be reached ({m}); try again when it is"))
        }
        send::SendError::Refused(404, m) => AppError::NotFound(m),
        send::SendError::Refused(_, m) => AppError::invalid(m),
    }
}

/// Records a request to the service, then tries it at once; if the service does not answer, it
/// stays pending and is retried in the background.
fn request(app: &App, project_id: &str, kind: &str, target: &str) -> Result<Value> {
    let id = new_id("shr");
    {
        let conn = app.db.lock().map_err(|_| AppError::Internal("database lock poisoned".into()))?;
        sharing(&conn, project_id)?.ok_or_else(|| AppError::invalid("this project is not shared"))?;
        conn.execute(
            "INSERT INTO share_requests (id, project_id, kind, target, state, next_try_at, created_at) VALUES (?1, ?2, ?3, ?4, 'pending', ?5, ?5)",
            params![id, project_id, kind, target, now()],
        )?;
        if kind == "withdraw" {
            conn.execute("UPDATE sharing SET auto = 0, updated_at = ?2 WHERE project_id = ?1", params![project_id, now()])?;
            conn.execute(
                "UPDATE publications SET state = 'cancelled', next_try_at = NULL
                  WHERE project_id = ?1 AND commit_sent = 0 AND state IN ('queued', 'sending', 'blocked', 'conflict')",
                [project_id],
            )?;
        }
    }
    send::run_requests(app, project_id, chrono::Utc::now());
    let conn = app.db.lock().map_err(|_| AppError::Internal("database lock poisoned".into()))?;
    let row: (String, String) =
        conn.query_row("SELECT state, last_error FROM share_requests WHERE id = ?1", [&id], |r| Ok((r.get(0)?, r.get(1)?)))?;
    Ok(json!({
        "id": id, "kind": kind, "target": target, "state": row.0,
        "message": if row.0 == "done" { "The service confirmed it.".to_string() } else {
            format!("Recorded, not yet confirmed by the service ({}): it is retried until the service confirms it. Until then it may not have taken effect.", row.1)
        },
    }))
}

fn share_link_revoke(app: &App, input: LinkRef) -> Result<Value> {
    let _ = input.actor;
    request(app, &input.project_id, "link_revoke", &input.link_id)
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct WithdrawInput {
    project_id: String,
    actor: Option<String>,
}

fn share_withdraw(app: &App, input: WithdrawInput) -> Result<Value> {
    let _ = input.actor;
    request(app, &input.project_id, "withdraw", "")
}

fn share_repair(app: &App, input: ProjectRef) -> Result<Value> {
    let (_, client) = client_for(app, &input.project_id)?;
    let status = client.status(&input.project_id).map_err(service_error)?;
    {
        let conn = app.db.lock().map_err(|_| AppError::Internal("database lock poisoned".into()))?;
        conn.execute(
            "UPDATE sharing SET server_head = ?2, server_last = MAX(server_last, ?3), updated_at = ?4 WHERE project_id = ?1",
            params![input.project_id, status["head"].as_i64(), status["last_revision"].as_i64().unwrap_or(0), now()],
        )?;
        conn.execute(
            "UPDATE publications SET state = 'cancelled', next_try_at = NULL WHERE project_id = ?1 AND state = 'conflict'",
            [&input.project_id],
        )?;
    }
    let queued = app.run("share_publish_now", json!({ "project_id": input.project_id }), "internal")?;
    Ok(json!({ "follows": status["head"], "queued": queued }))
}
