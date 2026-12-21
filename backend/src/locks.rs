//! Resource locks and counted capacity, for every project, campaign, child item, local worker and
//! external responder of the workspace.
//!
//! A command (`run`) or an external action (`data.external`) declares what it needs while it runs:
//! named `resources`, each held as a shared `read` or an exclusive `write`, and slots of counted
//! `capacity` pools whose limits are set for the workspace (`capacity_set`). The keys are worked out
//! and made canonical when the work is queued, then frozen with it. Work is handed out (`job_claim`,
//! `external_claim`) only with everything it needs, taken in the same transaction, or nothing.
//!
//! The queue is fair: claims are looked at oldest first, and a waiting claim reserves what it waits
//! for, so that younger work wanting the same does not overtake it. Work that wants nothing held
//! goes on. Nothing waits inside a transaction: a claim that cannot be served now is skipped.
//!
//! A command's holds last for its attempt (a local worker slot); an external request's for the
//! whole request, without a worker. When the outcome of a writer is in doubt (its worker stopped
//! reporting, a protected command left unresolved), its write locks and capacity slots stay held
//! until the work completes, is reconciled, or a person releases them with a reason (`hold_release`):
//! a lost heartbeat does not prove that a writer stopped.
//!
//! Only work run through this workspace takes these locks: programs outside it must cooperate (for
//! instance by running through Tracegate) for the exclusion to hold end to end.

use std::collections::{BTreeMap, HashMap};

use rusqlite::{OptionalExtension, params};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use crate::db::{new_id, now};
use crate::error::{AppError, Result};
use crate::ops::Ctx;

/// How a resource is held.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    /// Shared with other readers; excludes writers.
    Read,
    /// Exclusive: no other reader or writer.
    #[default]
    Write,
}

/// A named resource a command or an external action needs while it runs.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ResourceClaim {
    /// `<kind>:<value>`, where kind is `path` or `worktree` (an absolute path), `branch`
    /// (`<repository>#<branch>`), `baseline` or `name` (a logical name). `${name}` in the value is
    /// filled in from the item's variables when the work is queued.
    pub key: String,
    /// `read` (shared) or `write` (exclusive). Default `write`.
    #[serde(default)]
    pub mode: Mode,
}

const KINDS: [&str; 5] = ["path", "worktree", "branch", "baseline", "name"];

/// Checks a declaration when the process is saved: what can be checked before any variable is known.
pub fn check(resources: &[ResourceClaim], capacity: &BTreeMap<String, u32>) -> std::result::Result<(), String> {
    for r in resources {
        let Some((kind, value)) = r.key.split_once(':') else {
            return Err(format!(
                "the resource '{}' has no kind: write <kind>:<value>, with kind one of {}",
                r.key,
                KINDS.join(", ")
            ));
        };
        if !KINDS.contains(&kind.trim()) {
            return Err(format!("the resource '{}' has the kind '{kind}'; use one of {}", r.key, KINDS.join(", ")));
        }
        if value.trim().is_empty() {
            return Err(format!("the resource '{}' names nothing after its kind", r.key));
        }
    }
    for (pool, amount) in capacity {
        if !crate::model::valid_capacity_name(pool) {
            return Err(format!("'{pool}' is not a capacity pool name: use letters, digits, '_' and '-'"));
        }
        if *amount == 0 {
            return Err(format!("the capacity '{pool}' asks for 0 slots; ask for 1 or more, or leave it out"));
        }
    }
    Ok(())
}

/// The canonical form of a resource key, so that two spellings of the same thing are one lock.
/// Paths are made absolute-looking and normalized as text (no file is looked at): separators,
/// `.` and `..`, a trailing separator, the case of a drive letter.
pub fn canonical(key: &str) -> std::result::Result<String, String> {
    let (kind, value) = key.split_once(':').ok_or_else(|| format!("the resource '{key}' has no kind"))?;
    let kind = kind.trim();
    let value = value.trim();
    if value.is_empty() {
        return Err(format!("the resource '{key}' names nothing (a variable it uses may be empty)"));
    }
    let (kind, value) = match kind {
        // A worktree is a directory: the same lock as the path.
        "path" | "worktree" => ("path", normalize_path(value).ok_or_else(|| {
            format!("the {kind} '{value}' is not an absolute path; a lock on a relative path would mean a different thing on each machine")
        })?),
        "branch" => {
            let (repo, branch) =
                value.split_once('#').ok_or_else(|| format!("the branch '{value}' needs its repository: <repository>#<branch>"))?;
            let repo = normalize_path(repo).unwrap_or_else(|| repo.trim().trim_end_matches('/').trim_end_matches(".git").to_string());
            ("branch", format!("{repo}#{}", branch.trim()))
        }
        "baseline" | "name" => (kind, value.split_whitespace().collect::<Vec<_>>().join(" ")),
        other => return Err(format!("the resource kind '{other}' is unknown")),
    };
    Ok(format!("{kind}:{value}"))
}

fn normalize_path(text: &str) -> Option<String> {
    let text = text.trim().replace('\\', "/");
    let (prefix, rest) = match text.as_bytes() {
        [d, b':', b'/', ..] if d.is_ascii_alphabetic() => (format!("{}:", (*d as char).to_ascii_lowercase()), &text[2..]),
        [b'/', ..] => (String::new(), text.as_str()),
        _ => return None,
    };
    let mut parts: Vec<&str> = Vec::new();
    for part in rest.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            p => parts.push(p),
        }
    }
    let path = format!("{prefix}/{}", parts.join("/"));
    // Where file names do not tell case apart (Windows, and macOS as installed), neither do locks.
    Some(if cfg!(any(windows, target_os = "macos")) || !prefix.is_empty() { path.to_lowercase() } else { path })
}

/// Whether two resource keys are one thing to lock: the same key, or two paths one of which
/// is inside the other (a lock on a directory covers what is in it).
pub fn overlaps(a: &str, b: &str) -> bool {
    if a == b {
        return true;
    }
    match (a.strip_prefix("path:"), b.strip_prefix("path:")) {
        (Some(a), Some(b)) => inside(a, b) || inside(b, a),
        _ => false,
    }
}

fn inside(inner: &str, outer: &str) -> bool {
    outer == "/" || inner.strip_prefix(outer).is_some_and(|rest| rest.starts_with('/'))
}

/// What queued work needs, worked out from the item's variables and frozen with it:
/// `{ "resources": [{ "key", "mode" }], "capacity": { pool: slots } }`, keys sorted, one entry per key.
pub fn resolve(
    resources: &[ResourceClaim],
    capacity: &BTreeMap<String, u32>,
    vars: &Map<String, Value>,
) -> std::result::Result<Value, String> {
    let mut keys: BTreeMap<String, Mode> = BTreeMap::new();
    for r in resources {
        let rendered = crate::expr::render(&r.key, vars)?;
        let key = canonical(&rendered)?;
        let mode = keys.get(&key).copied().unwrap_or(Mode::Read).max(r.mode);
        keys.insert(key, mode);
    }
    Ok(json!({
        "resources": keys.into_iter().map(|(key, mode)| json!({ "key": key, "mode": mode })).collect::<Vec<_>>(),
        "capacity": capacity,
    }))
}

/// Whether frozen claims ask for anything.
pub fn claims_anything(claims: &Value) -> bool {
    claims["resources"].as_array().is_some_and(|r| !r.is_empty()) || claims["capacity"].as_object().is_some_and(|c| !c.is_empty())
}

/// Checks frozen claims against the capacity pools as they are now: an unknown pool, or more
/// slots than its limit, can never be served.
pub fn impossible(ctx: &Ctx, claims: &Value) -> Result<Option<String>> {
    for (pool, amount) in claims["capacity"].as_object().into_iter().flatten() {
        let limit = limit_of(ctx, pool)?;
        let amount = amount.as_i64().unwrap_or(1);
        match limit {
            None => {
                return Ok(Some(format!(
                    "it needs the capacity pool '{pool}', which is not set up; set its limit with capacity_set"
                )));
            }
            Some(limit) if amount > limit => {
                return Ok(Some(format!("it needs {amount} slots of '{pool}', whose limit is {limit}: it could never run")));
            }
            _ => {}
        }
    }
    Ok(None)
}

fn limit_of(ctx: &Ctx, pool: &str) -> Result<Option<i64>> {
    Ok(ctx.tx.query_row("SELECT slots FROM capacity_pools WHERE name = ?1", [pool], |r| r.get(0)).optional()?)
}

/// Work waiting to be handed out, as the scheduler sees it.
#[derive(Debug, Clone)]
pub struct Candidate {
    /// `job` or `request`.
    pub kind: &'static str,
    pub id: String,
    pub pool: String,
    /// Jobs: what the worker must support. Requests: their type.
    pub needs: Vec<String>,
    pub claims: Value,
    pub item_id: String,
    pub item_name: String,
    pub node_name: String,
    pub created_at: String,
    pub operation_id: Option<String>,
    /// The step the work is for.
    pub node_id: String,
    /// The project of its item.
    pub project_id: String,
}

/// Everything waiting, oldest first: queued commands and pending external requests together.
pub fn queue(ctx: &Ctx) -> Result<Vec<Candidate>> {
    let mut stmt = ctx.tx.prepare(
        "SELECT 'job', j.id, j.pool, j.requires, COALESCE(json_extract(j.spec, '$.claims'), '{}'), j.item_id, i.name, j.node_name,
                j.created_at, j.operation_id, j.rowid, j.node_id, COALESCE(p.project_id, '')
           FROM jobs j JOIN items i ON i.id = j.item_id LEFT JOIN processes p ON p.id = i.process_id
          WHERE j.status = 'queued' AND j.kind = 'command'
         UNION ALL
         SELECT 'request', r.id, r.pool, json_array(r.type), r.claims, r.item_id, i.name, r.node_name, r.created_at, r.operation_id,
                r.rowid, r.node_id, COALESCE(p.project_id, '')
           FROM external_requests r JOIN items i ON i.id = r.item_id LEFT JOIN processes p ON p.id = i.process_id
          WHERE r.status = 'pending'
         ORDER BY 9, 11",
    )?;
    let rows = stmt.query_map([], |r| {
        let kind: String = r.get(0)?;
        let needs: String = r.get(3)?;
        let claims: String = r.get(4)?;
        Ok(Candidate {
            kind: if kind == "job" { "job" } else { "request" },
            id: r.get(1)?,
            pool: r.get(2)?,
            needs: serde_json::from_str(&needs).unwrap_or_default(),
            claims: serde_json::from_str(&claims).unwrap_or(json!({})),
            item_id: r.get(5)?,
            item_name: r.get(6)?,
            node_name: r.get(7)?,
            created_at: r.get(8)?,
            operation_id: r.get(9)?,
            node_id: r.get(11)?,
            project_id: r.get(12)?,
        })
    })?;
    let all: Vec<Candidate> = rows.collect::<rusqlite::Result<_>>()?;
    // The work of a paused run is not handed out, and holds nothing back while it rests.
    let paused = crate::pause::paused_items(ctx.tx)?;
    Ok(all.into_iter().filter(|c| !paused.contains(&c.item_id)).collect())
}

/// A hold in force.
#[derive(Debug, Clone)]
struct Hold {
    holder: String,
    key: String,
    mode: String,
    amount: i64,
    in_doubt: String,
    node_name: String,
    item_name: String,
    project_id: String,
}

fn holds_in_force(ctx: &Ctx) -> Result<Vec<Hold>> {
    let mut stmt = ctx.tx.prepare(
        "SELECT h.holder, h.key, h.mode, h.amount, h.in_doubt, h.node_name, COALESCE(i.name, ''), COALESCE(p.project_id, '')
           FROM holds h LEFT JOIN items i ON i.id = h.item_id LEFT JOIN processes p ON p.id = i.process_id
          WHERE h.released_at IS NULL ORDER BY h.acquired_at, h.rowid",
    )?;
    let rows = stmt.query_map([], |r| {
        Ok(Hold {
            holder: r.get(0)?,
            key: r.get(1)?,
            mode: r.get(2)?,
            amount: r.get(3)?,
            in_doubt: r.get(4)?,
            node_name: r.get(5)?,
            item_name: r.get(6)?,
            project_id: r.get(7)?,
        })
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// The scheduler's view at one moment: what is held, what waiting work reserves, the limits.
struct Board {
    holds: Vec<Hold>,
    limits: HashMap<String, i64>,
    /// What older waiting work reserves: a key with the mode it wants (and who, of which project),
    /// or a capacity pool.
    reserved_keys: HashMap<String, (String, String, String)>,
    reserved_pools: HashMap<String, (String, String)>,
    /// Whose eyes the reasons are for: work of another project is not named to them.
    for_project: Option<String>,
}

impl Board {
    fn new(ctx: &Ctx) -> Result<Board> {
        let mut stmt = ctx.tx.prepare("SELECT name, slots FROM capacity_pools")?;
        let limits = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<rusqlite::Result<_>>()?;
        drop(stmt);
        Ok(Board {
            holds: holds_in_force(ctx)?,
            limits,
            reserved_keys: HashMap::new(),
            reserved_pools: HashMap::new(),
            for_project: None,
        })
    }

    /// Who holds or wants something, as the reasons say it: by name, unless the reasons are for
    /// another project's eyes.
    fn who(&self, project: &str, named: String) -> String {
        match &self.for_project {
            Some(p) if p != project => "work of another project".into(),
            _ => named,
        }
    }

    /// Why this work cannot have what it needs now; empty when it can. What it waits for is listed
    /// as `(reason, key or capacity:<pool>)`.
    fn blockers(&self, c: &Candidate) -> Vec<(String, String)> {
        let mut out = Vec::new();
        for r in c.claims["resources"].as_array().into_iter().flatten() {
            let key = r["key"].as_str().unwrap_or_default();
            let wants_write = r["mode"] == "write";
            // What it holds already (kept from an attempt in doubt) no other claim can take from it.
            let own = self.holds.iter().any(|h| h.holder == c.id && h.key == key);
            for h in self.holds.iter().filter(|h| overlaps(&h.key, key) && h.holder != c.id && !h.key.starts_with("capacity:")) {
                if wants_write || h.mode == "write" {
                    out.push((
                        format!(
                            "{key} is held ({}) by {}{}",
                            h.mode,
                            self.who(&h.project_id, format!("'{}' of '{}'", h.node_name, h.item_name)),
                            if h.in_doubt.is_empty() { String::new() } else { format!(", in doubt: {}", h.in_doubt) }
                        ),
                        key.to_string(),
                    ));
                }
            }
            if own {
                continue;
            }
            for (reserved, (mode, by, project)) in self.reserved_keys.iter().filter(|(k, _)| overlaps(k, key)) {
                if wants_write || mode == "write" {
                    out.push((
                        format!(
                            "{reserved} is wanted first ({mode}) by {}, which has waited longer",
                            self.who(project, format!("'{by}'"))
                        ),
                        key.to_string(),
                    ));
                }
            }
        }
        for (pool, amount) in c.claims["capacity"].as_object().into_iter().flatten() {
            let amount = amount.as_i64().unwrap_or(1);
            let key = format!("capacity:{pool}");
            let used: i64 = self.holds.iter().filter(|h| h.key == key && h.holder != c.id).map(|h| h.amount).sum();
            let own: i64 = self.holds.iter().filter(|h| h.key == key && h.holder == c.id).map(|h| h.amount).sum();
            match self.limits.get(pool.as_str()) {
                None => out.push((format!("the capacity pool '{pool}' is not set up"), key.clone())),
                Some(limit) if own < amount && used + amount > *limit => {
                    out.push((format!("'{pool}' has {used} of {limit} slots in use and this needs {amount}"), key.clone()))
                }
                _ => {}
            }
            if own < amount
                && let Some((by, project)) = self.reserved_pools.get(pool.as_str())
            {
                out.push((
                    format!("'{pool}' is wanted first by {}, which has waited longer", self.who(project, format!("'{by}'"))),
                    key.clone(),
                ));
            }
        }
        out
    }

    /// Waiting work reserves every resource it needs, so that younger work cannot take them from
    /// it one by one; and the capacity pools it waits for.
    fn reserve(&mut self, c: &Candidate, waits_for: &[(String, String)]) {
        let by = format!("{} of {}", c.node_name, c.item_name);
        for (_, key) in waits_for {
            if let Some(pool) = key.strip_prefix("capacity:") {
                self.reserved_pools.entry(pool.to_string()).or_insert_with(|| (by.clone(), c.project_id.clone()));
            }
        }
        for r in c.claims["resources"].as_array().into_iter().flatten() {
            let (key, mode) =
                (r["key"].as_str().unwrap_or_default().to_string(), r["mode"].as_str().unwrap_or("write").to_string());
            let entry = self.reserved_keys.entry(key).or_insert_with(|| (mode.clone(), by.clone(), c.project_id.clone()));
            if mode == "write" {
                entry.0 = mode;
            }
        }
    }
}

/// Picks the oldest waiting work this claimer may take and whose needs can all be met now, and
/// takes what it needs. Returns its id, or nothing.
pub fn pick(ctx: &Ctx, may_take: impl Fn(&Candidate) -> bool) -> Result<Option<String>> {
    release_settled(ctx)?;
    let mut board = Board::new(ctx)?;
    for c in queue(ctx)? {
        if !claims_anything(&c.claims) {
            if may_take(&c) {
                return Ok(Some(c.id));
            }
            continue;
        }
        // Work that can never run (a limit was lowered below what it needs) waits for a person and
        // holds nothing back.
        if impossible(ctx, &c.claims)?.is_some() {
            continue;
        }
        let blockers = board.blockers(&c);
        if blockers.is_empty() {
            if may_take(&c) {
                take(ctx, &c)?;
                return Ok(Some(c.id));
            }
            continue;
        }
        board.reserve(&c, &blockers);
    }
    Ok(None)
}

/// Takes what the work needs, in one go, in key order. What it already holds (kept from an attempt
/// in doubt) is not taken twice.
fn take(ctx: &Ctx, c: &Candidate) -> Result<()> {
    let at = now();
    let generation: i64 =
        if c.kind == "job" { ctx.tx.query_row("SELECT attempt + 1 FROM jobs WHERE id = ?1", [&c.id], |r| r.get(0))? } else { 1 };
    let mut wanted: Vec<(String, String, i64)> = c.claims["resources"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|r| (r["key"].as_str().unwrap_or_default().to_string(), r["mode"].as_str().unwrap_or("write").to_string(), 1))
        .collect();
    for (pool, amount) in c.claims["capacity"].as_object().into_iter().flatten() {
        wanted.push((format!("capacity:{pool}"), "slots".into(), amount.as_i64().unwrap_or(1)));
    }
    wanted.sort();
    for (key, mode, amount) in wanted {
        let kept: bool = ctx.tx.query_row(
            "SELECT COUNT(*) > 0 FROM holds WHERE holder = ?1 AND key = ?2 AND released_at IS NULL",
            params![c.id, key],
            |r| r.get(0),
        )?;
        if kept {
            // Taken again, the work runs and reports under a worker: what it holds is no longer in
            // doubt, and is released by the same rules as any other.
            ctx.tx.execute(
                "UPDATE holds SET generation = ?3, in_doubt = '' WHERE holder = ?1 AND key = ?2 AND released_at IS NULL",
                params![c.id, key, generation],
            )?;
            continue;
        }
        ctx.tx.execute(
            "INSERT INTO holds (id, holder, holder_kind, operation_id, generation, item_id, node_name, key, mode, amount, acquired_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
            params![new_id("hold"), c.id, c.kind, c.operation_id, generation, c.item_id, c.node_name, key, mode, amount, at],
        )?;
    }
    Ok(())
}

/// Lets go of what settled work held. A command lets go when its attempt has ended with a report
/// (succeeded, failed, or queued again after one); work in doubt keeps its write locks and slots
/// until it completes or is reconciled.
pub fn release_settled(ctx: &Ctx) -> Result<()> {
    let at = now();
    // Taken away while it ran (cancelled, its state closed, its item deleted): the command goes on
    // until its worker stops it, and holds until the worker says so (`stopped`).
    // A request taken by a responder whose item was deleted: the responder may still be at work.
    ctx.tx.execute(
        "UPDATE holds SET in_doubt = 'its item was deleted while a responder held the request'
          WHERE released_at IS NULL AND holder_kind = 'request' AND in_doubt = ''
            AND NOT EXISTS (SELECT 1 FROM external_requests r WHERE r.id = holds.holder)",
        [],
    )?;
    // A protected command whose outcome is not settled holds until it is.
    ctx.tx.execute(
        "UPDATE holds SET in_doubt = 'the outcome of its protected command is not settled'
          WHERE released_at IS NULL AND holder_kind = 'job' AND in_doubt = '' AND mode != 'read'
            AND holder IN (SELECT id FROM jobs WHERE status != 'running' AND recovery IN ('unresolved', 'blocked'))",
        [],
    )?;
    ctx.tx.execute(
        "UPDATE holds SET in_doubt = 'its command was taken away while it ran; waiting for its worker to confirm it stopped'
          WHERE released_at IS NULL AND holder_kind = 'job' AND in_doubt = ''
            AND (NOT EXISTS (SELECT 1 FROM jobs j WHERE j.id = holds.holder)
                 OR EXISTS (SELECT 1 FROM jobs j JOIN job_attempts a ON a.job_id = j.id
                             WHERE j.id = holds.holder AND j.status != 'running'
                               AND a.attempt = holds.generation AND a.status IN ('running', 'withdrawn')))",
        [],
    )?;
    ctx.tx.execute(
        "UPDATE holds SET released_at = ?1, released_why = 'its attempt ended'
          WHERE released_at IS NULL AND holder_kind = 'job' AND in_doubt = ''
            AND holder IN (SELECT id FROM jobs WHERE status IN ('succeeded', 'failed', 'cancelled', 'queued')
                                                 AND recovery NOT IN ('unresolved', 'blocked'))",
        [&at],
    )?;
    ctx.tx.execute(
        "UPDATE holds SET released_at = ?1, released_why = 'the work in doubt completed or was reconciled'
          WHERE released_at IS NULL AND holder_kind = 'job' AND in_doubt != ''
            AND holder IN (SELECT id FROM jobs WHERE status = 'succeeded' OR recovery = 'confirmed')",
        [&at],
    )?;
    ctx.tx.execute(
        "UPDATE holds SET released_at = ?1, released_why = 'the request ended'
          WHERE released_at IS NULL AND holder_kind = 'request' AND in_doubt = ''
            AND (holder IN (SELECT id FROM external_requests
                                WHERE status IN ('completed', 'cancelled', 'withdrawn', 'pending')
                                  AND recovery NOT IN ('unresolved', 'blocked')))",
        [&at],
    )?;
    Ok(())
}

/// A worker stopped the command of a job that was taken away from it: what that attempt held goes.
pub fn stopped(ctx: &Ctx, job_id: &str, attempt: i64) -> Result<usize> {
    ctx.tx.execute(
        "UPDATE job_attempts SET status = 'stopped' WHERE job_id = ?1 AND attempt = ?2 AND status IN ('running', 'withdrawn')",
        params![job_id, attempt],
    )?;
    Ok(ctx.tx.execute(
        "UPDATE holds SET released_at = ?3, released_why = 'its worker stopped the command'
          WHERE holder = ?1 AND generation <= ?2 AND released_at IS NULL
            AND NOT EXISTS (SELECT 1 FROM jobs WHERE id = ?1 AND (status = 'running' OR recovery IN ('unresolved', 'blocked')))",
        params![job_id, attempt, now()],
    )?)
}

/// The outcome of a job's attempt is in doubt: its write locks and capacity slots stay held whatever
/// becomes of the job, until it completes or is reconciled, or a person releases them. Its read
/// locks go: a reader has no effect to wait for.
pub fn in_doubt(ctx: &Ctx, job_id: &str, why: &str) -> Result<()> {
    ctx.tx.execute(
        "UPDATE holds SET in_doubt = ?2 WHERE holder = ?1 AND released_at IS NULL AND mode IN ('write', 'slots')",
        params![job_id, why],
    )?;
    ctx.tx.execute(
        "UPDATE holds SET released_at = ?2, released_why = 'a reader in doubt has no effect to wait for'
          WHERE holder = ?1 AND released_at IS NULL AND mode = 'read'",
        params![job_id, now()],
    )?;
    Ok(())
}

/// A person lets go of a hold in doubt, or of one whose work has ended, with a reason. Work that is
/// running keeps what it holds.
pub fn release_by_hand(ctx: &Ctx, hold_id: &str, actor: &str, reason: &str) -> Result<Value> {
    let row: Option<(String, String, String, String)> = ctx
        .tx
        .query_row("SELECT holder, holder_kind, in_doubt, COALESCE(released_at, '') FROM holds WHERE id = ?1", [hold_id], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
        })
        .optional()?;
    let Some((holder, kind, doubt, released)) = row else { return Err(AppError::not_found("hold", hold_id)) };
    if !released.is_empty() {
        return Err(AppError::conflict(format!("the hold {hold_id} was already released")));
    }
    // A holder that no longer exists (its item was deleted) runs nothing this workspace knows of.
    let running: bool = if kind == "job" {
        ctx.tx
            .query_row("SELECT status = 'running' FROM jobs WHERE id = ?1", [&holder], |r| r.get(0))
            .optional()?
            .unwrap_or(false)
    } else {
        ctx.tx
            .query_row(
                "SELECT status IN ('claimed', 'running', 'cancel_requested') FROM external_requests WHERE id = ?1",
                [&holder],
                |r| r.get(0),
            )
            .optional()?
            .unwrap_or(false)
    };
    if running && doubt.is_empty() {
        return Err(AppError::conflict(
            "its work is running and reporting: it lets go when it ends (cancel the work to stop it)".to_string(),
        ));
    }
    ctx.tx.execute(
        "UPDATE holds SET released_at = ?2, released_why = ?3 WHERE id = ?1",
        params![hold_id, now(), format!("released by {}: {reason}", if actor.is_empty() { "a person" } else { actor })],
    )?;
    Ok(json!({ "released": hold_id, "holder": holder, "was_in_doubt": !doubt.is_empty() }))
}

/// Sets the limit of a capacity pool. A lower limit applies to what is handed out from now on;
/// nothing running is stopped.
pub fn set_capacity(ctx: &Ctx, name: &str, slots: i64) -> Result<Value> {
    if !crate::model::valid_capacity_name(name) {
        return Err(AppError::invalid(format!("'{name}' is not a capacity pool name: use letters, digits, '_' and '-'")));
    }
    if slots < 0 {
        return Err(AppError::invalid("a limit is 0 (nothing more is handed out) or more"));
    }
    ctx.tx.execute(
        "INSERT INTO capacity_pools (name, slots, updated_at) VALUES (?1, ?2, ?3)
         ON CONFLICT(name) DO UPDATE SET slots = ?2, updated_at = ?3",
        params![name, slots, now()],
    )?;
    let used: i64 = ctx.tx.query_row(
        "SELECT COALESCE(SUM(amount), 0) FROM holds WHERE key = ?1 AND released_at IS NULL",
        [format!("capacity:{name}")],
        |r| r.get(0),
    )?;
    Ok(json!({ "name": name, "slots": slots, "in_use": used,
               "note": if used > slots { "More is in use than the new limit: running work goes on; nothing more is handed out until it is below." } else { "" } }))
}

/// What is held, by whom, what waits and why, in which order, and the limits. `item_id`: only
/// what concerns that item.
/// The work waiting for a lock or a slot now, per item, with what it waits for. Reads only (unlike
/// [`status`], which first lets go of what has settled): for reports, which change nothing.
pub fn waiting_now(ctx: &Ctx) -> Result<Vec<(String, String, Vec<String>)>> {
    Ok(blocked_now(ctx, false)?.into_iter().map(|(c, why)| (c.item_id, c.node_name, why)).collect())
}

/// The work waiting for a lock or a slot now, with why. Reads only. With `own_project_only`, a
/// reason names no work of another project than the waiting work's (as the wait history keeps it).
pub fn blocked_now(ctx: &Ctx, own_project_only: bool) -> Result<Vec<(Candidate, Vec<String>)>> {
    let mut board = Board::new(ctx)?;
    let mut out = Vec::new();
    for c in queue(ctx)? {
        if !claims_anything(&c.claims) {
            continue;
        }
        if own_project_only {
            board.for_project = Some(c.project_id.clone());
        }
        let never = impossible(ctx, &c.claims)?;
        let blockers = match &never {
            Some(why) => vec![(why.clone(), String::new())],
            None => board.blockers(&c),
        };
        if blockers.is_empty() {
            continue;
        }
        if never.is_none() {
            board.reserve(&c, &blockers);
        }
        let why = blockers.into_iter().map(|(why, _)| why).collect();
        out.push((c, why));
    }
    Ok(out)
}

/// What a project's items hold and wait for, for a publication: read only (nothing is released
/// or changed), the queue walked once, and the reasons naming no work of another project.
/// By item: `{ holds, waiting, released }`; an item with none of them is left out.
pub fn published(ctx: &Ctx, project_id: &str) -> Result<std::collections::BTreeMap<String, Value>> {
    let mut out: std::collections::BTreeMap<String, Value> = std::collections::BTreeMap::new();
    fn entry<'a>(out: &'a mut std::collections::BTreeMap<String, Value>, item: &str) -> &'a mut Value {
        out.entry(item.to_string()).or_insert_with(|| json!({ "holds": [], "waiting": [], "released": [] }))
    }
    let mut board = Board::new(ctx)?;
    board.for_project = Some(project_id.to_string());
    let mut position = 0;
    let mut waiting = Vec::new();
    for c in queue(ctx)? {
        if !claims_anything(&c.claims) {
            continue;
        }
        let never = impossible(ctx, &c.claims)?;
        let blockers = match &never {
            Some(why) => vec![(why.clone(), String::new())],
            None => board.blockers(&c),
        };
        if blockers.is_empty() {
            continue;
        }
        position += 1;
        if never.is_none() {
            board.reserve(&c, &blockers);
        }
        if c.project_id == project_id {
            waiting.push((
                c.item_id.clone(),
                json!({
                    "kind": c.kind, "node_id": c.node_id, "node_name": c.node_name, "position": position, "since": c.created_at,
                    "waits_for": blockers.iter().map(|(why, _)| why.clone()).collect::<Vec<_>>(),
                }),
            ));
        }
    }
    for (item, w) in waiting {
        entry(&mut out, &item)["waiting"].as_array_mut().expect("a list").push(w);
    }
    let mut stmt = ctx.tx.prepare(
        "SELECT h.item_id, h.key, h.mode, h.amount, h.holder_kind, h.node_name, h.in_doubt, h.acquired_at, h.released_at, h.released_why,
                COALESCE((SELECT node_id FROM jobs WHERE id = h.holder), (SELECT node_id FROM external_requests WHERE id = h.holder), '')
           FROM holds h JOIN items i ON i.id = h.item_id JOIN processes p ON p.id = i.process_id
          WHERE p.project_id = ?1 ORDER BY h.acquired_at, h.rowid",
    )?;
    let rows = stmt.query_map([project_id], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, Option<String>>(8)?,
            json!({
                "key": r.get::<_, String>(1)?, "mode": r.get::<_, String>(2)?, "amount": r.get::<_, i64>(3)?,
                "holder_kind": r.get::<_, String>(4)?, "node_name": r.get::<_, String>(5)?, "in_doubt": r.get::<_, String>(6)?,
                "since": r.get::<_, String>(7)?, "released_at": r.get::<_, Option<String>>(8)?, "released_why": r.get::<_, String>(9)?,
                "node_id": r.get::<_, String>(10)?,
            }),
        ))
    })?;
    for row in rows {
        let (item, released, hold) = row?;
        let list = if released.is_some() { "released" } else { "holds" };
        entry(&mut out, &item)[list].as_array_mut().expect("a list").push(hold);
    }
    Ok(out)
}

pub fn status(ctx: &Ctx, item_id: Option<&str>) -> Result<Value> {
    release_settled(ctx)?;
    let mut board = Board::new(ctx)?;
    let mut waiting = Vec::new();
    let mut position = 0;
    for c in queue(ctx)? {
        if !claims_anything(&c.claims) {
            continue;
        }
        let never = impossible(ctx, &c.claims)?;
        let blockers = match &never {
            Some(why) => vec![(format!("{why}; raise the limit or cancel it"), String::new())],
            None => board.blockers(&c),
        };
        if blockers.is_empty() {
            continue;
        }
        position += 1;
        if never.is_none() {
            board.reserve(&c, &blockers);
        }
        if item_id.is_some_and(|i| i != c.item_id) {
            continue;
        }
        waiting.push(json!({
            "kind": c.kind, "id": c.id, "item_id": c.item_id, "item_name": c.item_name, "node_id": c.node_id, "node_name": c.node_name,
            "position": position, "since": c.created_at, "claims": c.claims,
            "waits_for": blockers.iter().map(|(why, _)| why.clone()).collect::<Vec<_>>(),
        }));
    }
    let mut stmt = ctx.tx.prepare(
        "SELECT h.id, h.holder, h.holder_kind, h.operation_id, h.generation, h.item_id, COALESCE(i.name, ''), h.node_name, h.key,
                h.mode, h.amount, h.in_doubt, h.acquired_at, COALESCE((SELECT node_id FROM jobs WHERE id = h.holder), (SELECT node_id FROM external_requests WHERE id = h.holder), '')
           FROM holds h LEFT JOIN items i ON i.id = h.item_id
          WHERE h.released_at IS NULL AND (?1 IS NULL OR h.item_id = ?1) ORDER BY h.key, h.acquired_at",
    )?;
    let holds: Vec<Value> = stmt
        .query_map([item_id], |r| {
            Ok(json!({
                "id": r.get::<_, String>(0)?, "holder": r.get::<_, String>(1)?, "holder_kind": r.get::<_, String>(2)?,
                "operation_id": r.get::<_, Option<String>>(3)?, "generation": r.get::<_, i64>(4)?,
                "item_id": r.get::<_, String>(5)?, "item_name": r.get::<_, String>(6)?, "node_name": r.get::<_, String>(7)?,
                "key": r.get::<_, String>(8)?, "mode": r.get::<_, String>(9)?, "amount": r.get::<_, i64>(10)?,
                "in_doubt": r.get::<_, String>(11)?, "since": r.get::<_, String>(12)?, "node_id": r.get::<_, String>(13)?,
            }))
        })?
        .collect::<rusqlite::Result<_>>()?;
    drop(stmt);
    let mut stmt = ctx.tx.prepare(
        "SELECT p.name, p.slots, COALESCE((SELECT SUM(amount) FROM holds h WHERE h.key = 'capacity:' || p.name AND h.released_at IS NULL), 0)
           FROM capacity_pools p ORDER BY p.name",
    )?;
    let capacity: Vec<Value> = stmt
        .query_map([], |r| {
            Ok(json!({ "name": r.get::<_, String>(0)?, "slots": r.get::<_, i64>(1)?, "in_use": r.get::<_, i64>(2)? }))
        })?
        .collect::<rusqlite::Result<_>>()?;
    Ok(json!({ "holds": holds, "waiting": waiting, "capacity": capacity }))
}
