//! Execution: the jobs the engine hands out and the workers that run them.
//!
//! A worker is any program that calls `job_claim`, does the work, and reports
//! with `job_complete` or `job_fail`. `tracegate worker` is one; `tracegate
//! serve --workers N` runs the same loop inside the server.

use rusqlite::{OptionalExtension, params};
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{Map, Value, json};

use super::{Ctx, Empty, Op, op};
use crate::db::{self, Job, WORKER_ONLINE_SECONDS, after, new_id, now, seconds_between};
use crate::engine;
use crate::error::{AppError, Result};
use crate::model::DEFAULT_POOL;

const DEFAULT_LEASE_SECONDS: f64 = 60.0;
/// The captured output kept per attempt. Workers shorten longer output themselves.
pub const MAX_LOG_BYTES: usize = 1024 * 1024;

pub fn ops() -> Vec<Op> {
    vec![
        op(
            "job_list",
            "GET",
            "/jobs",
            "List jobs: the commands and timers the engine handed out. Filter by item, process, status (queued, running, succeeded, failed, cancelled) or pool.",
            job_list,
        ),
        op("job_get", "GET", "/jobs/{job_id}", "Get one job with what was run, by which worker, and how it ended.", job_get),
        op(
            "job_claim",
            "POST",
            "/jobs/claim",
            "For workers: take the oldest queued job of the given pools. Returns the command to run with the item's variables and a token for reporting back, or job=null when there is no work. For a script task, `spec.script` is the script: write it to a file and run `spec.command` with the environment variable TG_SCRIPT set to that file's path. A job with `spec.conditions` evaluates conditions written in a scripting language for a gate: run it the same way (its script reads `spec.env.TG_CONDITIONS`, a JSON object of flow id and condition text), or work the conditions out yourself, and report `output` as { flow id: true or false }. With `spec.asks` the job asks for a condition of the state itself (`loop`, `completion` or `event:<part>`): the object in TG_CONDITIONS and the output are keyed by that word instead of a flow id.",
            job_claim,
        )
        .quiet(),
        op(
            "job_heartbeat",
            "POST",
            "/jobs/{job_id}/heartbeat",
            "For workers: say the job is still running, which extends its lease. `continue` is false when the job was cancelled or given to another worker; stop working on it then.",
            job_heartbeat,
        )
        .quiet(),
        op(
            "job_complete",
            "POST",
            "/jobs/{job_id}/complete",
            "For workers: report that the command ran, with its exit code, output variables and captured log. The engine stores the result under the node's id and moves the item on.",
            job_complete,
        ),
        op(
            "job_fail",
            "POST",
            "/jobs/{job_id}/fail",
            "For workers: report that the command could not be run to the end (it timed out, could not start...). It is tried again while retries are left; after that it waits for a person.",
            job_fail,
        ),
        op(
            "job_retry",
            "POST",
            "/jobs/{job_id}/retry",
            "Put a failed or cancelled job back in the queue. The command is prepared again from the current diagram and variables.",
            job_retry,
        ),
        op(
            "job_cancel",
            "POST",
            "/jobs/{job_id}/cancel",
            "Cancel a queued or running job. The state stays open: close it by hand (state_close) or retry the job.",
            job_cancel,
        ),
        op(
            "worker_list",
            "GET",
            "/workers",
            "List the workers that asked for work, whether they are online, and per pool how many jobs are queued and running.",
            worker_list,
        ),
    ]
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct ListInput {
    item_id: Option<String>,
    process_id: Option<String>,
    /// queued, running, succeeded, failed or cancelled.
    status: Option<String>,
    pool: Option<String>,
    /// Maximum number of jobs, newest first. Default 100, at most 1000.
    limit: Option<i64>,
}

fn job_list(ctx: &Ctx, input: ListInput) -> Result<Value> {
    let mut stmt = ctx.tx.prepare(&format!(
        "SELECT {} FROM jobs WHERE (?1 IS NULL OR item_id = ?1) AND (?2 IS NULL OR process_id = ?2)
           AND (?3 IS NULL OR status = ?3) AND (?4 IS NULL OR pool = ?4) ORDER BY created_at DESC, rowid DESC LIMIT ?5",
        db::JOB_COLS
    ))?;
    let jobs = stmt
        .query_map(
            params![input.item_id, input.process_id, input.status, input.pool, input.limit.unwrap_or(100).clamp(1, 1000)],
            db::job_from_row,
        )?
        .collect::<rusqlite::Result<Vec<Job>>>()?;
    Ok(json!({ "jobs": jobs }))
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct IdInput {
    job_id: String,
}

fn job_get(ctx: &Ctx, input: IdInput) -> Result<Job> {
    db::load_job(ctx.tx, &input.job_id)
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct ClaimInput {
    /// The worker's name. Shown on the jobs it runs.
    worker: String,
    /// The pools this worker serves. Default: `default`. `*` serves every pool.
    pools: Option<Vec<String>>,
    /// How long the job stays with this worker without a heartbeat. Default 60.
    lease_seconds: Option<f64>,
    /// Where the worker runs, for display.
    host: Option<String>,
    version: Option<String>,
}

fn job_claim(ctx: &Ctx, input: ClaimInput) -> Result<Value> {
    let worker = input.worker.trim();
    if worker.is_empty() {
        return Err(AppError::invalid("worker (a name) is required"));
    }
    let mut pools: Vec<String> = input.pools.unwrap_or_default().into_iter().map(|p| p.trim().to_string()).collect();
    pools.retain(|p| !p.is_empty());
    if pools.is_empty() {
        pools.push(DEFAULT_POOL.into());
    }
    engine::expire_leases(ctx)?;
    let at = now();
    ctx.tx.execute(
        "INSERT INTO workers (name, pools, host, version, first_seen_at, last_seen_at) VALUES (?1, ?2, ?3, ?4, ?5, ?5)
         ON CONFLICT(name) DO UPDATE SET pools = ?2, host = ?3, version = ?4, last_seen_at = ?5",
        params![worker, json!(pools).to_string(), input.host.unwrap_or_default(), input.version.unwrap_or_default(), at],
    )?;
    let any = pools.iter().any(|p| p == "*");
    let found: Option<String> = ctx
        .tx
        .query_row(
            "SELECT id FROM jobs WHERE status = 'queued' AND kind = 'command'
               AND (?1 OR pool IN (SELECT value FROM json_each(?2))) ORDER BY created_at, rowid LIMIT 1",
            params![any, json!(pools).to_string()],
            |r| r.get(0),
        )
        .optional()?;
    let Some(id) = found else { return Ok(json!({ "job": null })) };
    let lease = input.lease_seconds.unwrap_or(DEFAULT_LEASE_SECONDS).clamp(0.0, 3600.0);
    let token = new_id("lease");
    ctx.tx.execute(
        "UPDATE jobs SET status = 'running', attempt = attempt + 1, worker = ?2, token = ?3, lease_until = ?4, started_at = ?5,
                         finished_at = NULL, error = '', exit_code = NULL WHERE id = ?1",
        params![id, worker, token, after(lease), at],
    )?;
    let job = db::load_job(ctx.tx, &id)?;
    let item = db::load_item(ctx.tx, &job.item_id)?;
    let process = db::load_process(ctx.tx, &job.process_id)?;
    // One run of a multi-instance action sees its own element on top of the item's variables.
    let mut variables = item.vars().clone();
    if let Some(locals) = job.spec.get("locals").and_then(Value::as_object) {
        variables.extend(locals.clone());
    }
    Ok(json!({
        "job": {
            "id": job.id,
            "token": token,
            "kind": job.kind,
            "pool": job.pool,
            "run": job.run,
            "attempt": job.attempt,
            "max_attempts": job.max_attempts,
            "lease_seconds": lease,
            "visit_id": job.visit_id,
            "node": { "id": job.node_id, "name": job.node_name },
            "item": { "id": item.id, "name": item.name, "external_ref": item.external_ref },
            "process": { "id": process.id, "name": process.name },
            "spec": job.spec,
            "variables": variables,
        }
    }))
}

/// The job, if `token` is the lease it is currently running under.
fn held(ctx: &Ctx, job_id: &str, token: &str) -> Result<std::result::Result<Job, Job>> {
    let job = db::load_job(ctx.tx, job_id)?;
    let current: Option<String> = ctx.tx.query_row("SELECT token FROM jobs WHERE id = ?1", [job_id], |r| r.get(0))?;
    Ok(if job.status == "running" && current.as_deref() == Some(token) { Ok(job) } else { Err(job) })
}

fn must_hold(ctx: &Ctx, job_id: &str, token: &str) -> Result<Job> {
    held(ctx, job_id, token)?.map_err(|job| {
        AppError::conflict(format!(
            "job '{}' is no longer assigned to this worker (it is {}); discard the result",
            job.id, job.status
        ))
    })
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct HeartbeatInput {
    job_id: String,
    /// The token returned by job_claim.
    token: String,
    lease_seconds: Option<f64>,
}

fn job_heartbeat(ctx: &Ctx, input: HeartbeatInput) -> Result<Value> {
    match held(ctx, &input.job_id, &input.token)? {
        Ok(job) => {
            let lease = input.lease_seconds.unwrap_or(DEFAULT_LEASE_SECONDS).clamp(0.0, 3600.0);
            ctx.tx.execute("UPDATE jobs SET lease_until = ?2 WHERE id = ?1", params![job.id, after(lease)])?;
            if let Some(w) = &job.worker {
                ctx.tx.execute("UPDATE workers SET last_seen_at = ?2 WHERE name = ?1", params![w, now()])?;
            }
            Ok(json!({ "continue": true, "status": job.status }))
        }
        Err(job) => Ok(json!({ "continue": false, "status": job.status })),
    }
}

fn keep_log(ctx: &Ctx, job: &Job, log: Option<String>) -> Result<()> {
    let Some(mut text) = log.filter(|l| !l.trim().is_empty()) else { return Ok(()) };
    if text.len() > MAX_LOG_BYTES {
        let mut cut = text.len() - MAX_LOG_BYTES;
        while !text.is_char_boundary(cut) {
            cut += 1;
        }
        text = format!("[the first {cut} bytes were dropped]\n{}", &text[cut..]);
    }
    let id = super::attach::store_job_log(ctx, job, &text, job.worker.as_deref().unwrap_or(""))?;
    ctx.tx.execute("UPDATE jobs SET log_document_id = ?2 WHERE id = ?1", params![job.id, id])?;
    Ok(())
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct CompleteInput {
    job_id: String,
    /// The token returned by job_claim.
    token: String,
    /// Exit code of the command. Anything but 0 is a failure, unless the action allows failure.
    exit_code: i64,
    /// Variables to store under the node's id, next to `ok`, `exit_code` and `duration_seconds`.
    output: Option<Map<String, Value>>,
    /// What the command printed. Attached to the state as a document.
    log: Option<String>,
    /// With a non-zero exit code: the name of the error, for an error boundary event that catches it by code.
    error_code: Option<String>,
}

fn job_complete(ctx: &Ctx, input: CompleteInput) -> Result<Value> {
    let job = must_hold(ctx, &input.job_id, &input.token)?;
    ctx.touch(Some(&job.process_id), Some(&job.item_id));
    keep_log(ctx, &job, input.log)?;
    let output = input.output.unwrap_or_default();
    let ok = input.exit_code == 0;
    if ok || job.spec["allow_failure"] == json!(true) {
        // What a script reports becomes variables themselves; its task keeps only how the run went.
        let mut result = if job.spec.get("script").is_some() { Map::new() } else { output.clone() };
        result.insert("ok".into(), json!(ok));
        result.insert("exit_code".into(), json!(input.exit_code));
        result.insert("run".into(), json!(job.run));
        result.insert("worker".into(), json!(job.worker));
        if let Some(seconds) = job.started_at.as_deref().and_then(|s| seconds_between(s, &now())) {
            result.insert("duration_seconds".into(), json!(seconds));
        }
        engine::work_done(ctx, &job, Some(Value::Object(result)), Some(input.exit_code), &output)?;
    } else {
        ctx.tx.execute("UPDATE jobs SET output = ?2 WHERE id = ?1", params![job.id, Value::Object(output).to_string()])?;
        // The command may name its error itself, in `error_code` of what it wrote to $TG_OUTPUT.
        let code = input.error_code.or_else(|| job_output_error(ctx, &job.id));
        engine::attempt_failed(
            ctx,
            &job,
            &format!("The command ended with exit code {}.", input.exit_code),
            Some(input.exit_code),
            code.as_deref(),
        )?;
    }
    Ok(json!({ "job": db::load_job(ctx.tx, &job.id)? }))
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct FailInput {
    job_id: String,
    /// The token returned by job_claim.
    token: String,
    /// What went wrong, in a sentence.
    error: String,
    /// What the command printed until then.
    log: Option<String>,
    /// The name of the error, for an error boundary event that catches it by code. A named error is not retried.
    error_code: Option<String>,
}

fn job_output_error(ctx: &Ctx, job_id: &str) -> Option<String> {
    let output = db::load_job(ctx.tx, job_id).ok()?.output;
    output.get("error_code").and_then(Value::as_str).map(str::to_string).filter(|c| !c.trim().is_empty())
}

fn job_fail(ctx: &Ctx, input: FailInput) -> Result<Value> {
    let job = must_hold(ctx, &input.job_id, &input.token)?;
    ctx.touch(Some(&job.process_id), Some(&job.item_id));
    keep_log(ctx, &job, input.log)?;
    let error =
        if input.error.trim().is_empty() { "The worker reported a failure without a reason." } else { input.error.trim() };
    engine::attempt_failed(ctx, &job, error, None, input.error_code.as_deref())?;
    Ok(json!({ "job": db::load_job(ctx.tx, &job.id)? }))
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct ActInput {
    job_id: String,
    /// Who does this, for the history and the audit log.
    actor: Option<String>,
}

fn job_retry(ctx: &Ctx, input: ActInput) -> Result<Value> {
    let job = db::load_job(ctx.tx, &input.job_id)?;
    ctx.touch(Some(&job.process_id), Some(&job.item_id));
    engine::retry_job(ctx, &job)?;
    Ok(json!({ "job": db::load_job(ctx.tx, &job.id)? }))
}

fn job_cancel(ctx: &Ctx, input: ActInput) -> Result<Value> {
    let job = db::load_job(ctx.tx, &input.job_id)?;
    ctx.touch(Some(&job.process_id), Some(&job.item_id));
    if !matches!(job.status.as_str(), "queued" | "running") {
        return Err(AppError::conflict(format!("the job is already {}", job.status)));
    }
    // A timer that repeats and belongs to no state (an event sub-process of the top level) would
    // otherwise be gone for good without anything saying so; that is what cancelling it means.
    let by = input.actor.filter(|a| !a.trim().is_empty()).map(|a| format!(" by {a}")).unwrap_or_default();
    ctx.tx.execute(
        "UPDATE jobs SET status = 'cancelled', finished_at = ?2, token = NULL, lease_until = NULL, error = ?3 WHERE id = ?1",
        params![job.id, now(), format!("Cancelled{by}.")],
    )?;
    Ok(json!({ "job": db::load_job(ctx.tx, &job.id)? }))
}

fn worker_list(ctx: &Ctx, _: Empty) -> Result<Value> {
    let at = now();
    let mut stmt = ctx.tx.prepare("SELECT name, pools, host, version, first_seen_at, last_seen_at FROM workers ORDER BY name")?;
    let rows = stmt
        .query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, String>(4)?,
                r.get::<_, String>(5)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    drop(stmt);
    let running = db::jobs_where(ctx.tx, "status = ?1", "running")?;
    let mut workers = Vec::new();
    let mut serving: Vec<(Vec<String>, bool)> = Vec::new();
    for (name, pools, host, version, first_seen_at, last_seen_at) in rows {
        let pools: Vec<String> = serde_json::from_str(&pools).unwrap_or_default();
        let online = seconds_between(&last_seen_at, &at).is_some_and(|s| s <= WORKER_ONLINE_SECONDS);
        let jobs: Vec<Value> = running
            .iter()
            .filter(|j| j.worker.as_deref() == Some(name.as_str()))
            .map(|j| json!({ "job_id": j.id, "item_id": j.item_id, "node_name": j.node_name }))
            .collect();
        serving.push((pools.clone(), online));
        workers.push(json!({
            "name": name, "pools": pools, "host": host, "version": version,
            "first_seen_at": first_seen_at, "last_seen_at": last_seen_at, "online": online, "running": jobs,
        }));
    }
    let mut stmt = ctx.tx.prepare(
        "SELECT pool, COALESCE(SUM(status = 'queued'), 0), COALESCE(SUM(status = 'running'), 0), MIN(CASE WHEN status = 'queued' THEN created_at END)
         FROM jobs WHERE kind = 'command' AND status IN ('queued', 'running') GROUP BY pool ORDER BY pool",
    )?;
    let mut pools: Vec<Value> = stmt
        .query_map([], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?, r.get::<_, i64>(2)?, r.get::<_, Option<String>>(3)?))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?
        .into_iter()
        .map(|(pool, queued, running, oldest)| json!({ "pool": pool, "queued": queued, "running": running, "oldest_queued_at": oldest }))
        .collect();
    // Pools that have workers but no work are listed too.
    for (served, _) in &serving {
        for p in served.iter().filter(|p| *p != "*") {
            if !pools.iter().any(|x| x["pool"] == json!(p)) {
                pools.push(json!({ "pool": p, "queued": 0, "running": 0, "oldest_queued_at": null }));
            }
        }
    }
    for p in pools.iter_mut() {
        let name = p["pool"].as_str().unwrap_or_default().to_string();
        let online = serving.iter().filter(|(served, online)| *online && served.iter().any(|s| s == "*" || *s == name)).count();
        p["workers_online"] = json!(online);
    }
    Ok(json!({ "workers": workers, "pools": pools }))
}
