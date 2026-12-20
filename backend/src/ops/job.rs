//! Execution: the jobs the engine hands out and the workers that run them.
//!
//! A worker calls `job_claim`, does the work, and reports with `job_complete` or `job_fail`.
//! The only workers are the desktop's own (`--workers N`, every pool unless `--pool` names
//! some): these operations are not offered outside it.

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
            "For the desktop's own workers: take the oldest queued job of the given pools. Returns the command to run with the item's variables and a token for reporting back, or job=null when there is no work. For a script task, `spec.script` is the script: write it to a file and run `spec.command` with the environment variable TG_SCRIPT set to that file's path. A job with `spec.conditions` evaluates conditions written in a scripting language for a gate: run it the same way (its script reads `spec.env.TG_CONDITIONS`, a JSON object of flow id and condition text), or work the conditions out yourself, and report `output` as { flow id: true or false }. With `spec.asks` the job asks for a condition of the state itself (`loop`, `completion` or `event:<part>`): the object in TG_CONDITIONS and the output are keyed by that word instead of a flow id.",
            job_claim,
        )
        .quiet()
        .internal(),
        op(
            "job_heartbeat",
            "POST",
            "/jobs/{job_id}/heartbeat",
            "For the desktop's own workers: say the job is still running, which extends its lease. `continue` is false when the job was cancelled or given to another worker; stop working on it then.",
            job_heartbeat,
        )
        .quiet()
        .internal(),
        op(
            "job_stopped",
            "POST",
            "/jobs/{job_id}/stopped",
            "For the desktop's own workers: the command of a job that was taken away from this worker (cancelled, closed, given to another) has stopped. What it held (resource locks, capacity slots) is let go.",
            job_stopped,
        )
        .quiet()
        .internal(),
        op(
            "job_complete",
            "POST",
            "/jobs/{job_id}/complete",
            "For the desktop's own workers: report that the command ran, with its exit code, output variables and captured log. The engine stores the result under the node's id and moves the item on. A job with a result contract (`spec.result`) reports its result envelope in `result` instead (or says in `result_problem` why it has none); the engine checks it against the contract before the item moves on. An identical report sent again (an answer that was lost) gets the same answer.",
            job_complete,
        )
        .internal(),
        op(
            "job_fail",
            "POST",
            "/jobs/{job_id}/fail",
            "For the desktop's own workers: report that the command could not be run to the end (it timed out, could not start...). It is tried again while retries are left; after that it waits for a person. Say `launched: false` when the command is known not to have started: only then is a protected job tried again by itself.",
            job_fail,
        )
        .internal(),
        op(
            "job_retry",
            "POST",
            "/jobs/{job_id}/retry",
            "Put a failed or cancelled job back in the queue. The command is prepared again from the current diagram and variables (for a pinned item: its pinned diagram). A protected job runs again as it was queued, and only when it is known not to have started; one whose outcome is in doubt is settled with job_reconcile.",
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
            "job_reconcile",
            "POST",
            "/jobs/{job_id}/reconcile",
            "For people: settle a protected job whose outcome is in doubt (recovery = unresolved or blocked). Give your name (`actor`), why (`reason`), the job's `operation_id` and `evidence` of what you found. `confirm` records the result it did produce (a result envelope in `result`) without running anything, and moves the item on. `retry` lets the command run once more with the inputs it was queued with; it needs `prior_finished: true`, saying the earlier run is known to have finished or been fenced off, with evidence of that. `block` records that it stays as it is for now. Each decision is kept (`job_get` lists them).",
            job_reconcile,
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

fn job_get(ctx: &Ctx, input: IdInput) -> Result<Value> {
    let job = db::load_job(ctx.tx, &input.job_id)?;
    let mut out = serde_json::to_value(&job)?;
    out["attempts"] = json!(attempts_of(ctx, &job.id)?);
    out["recoveries"] = json!(recoveries_of(ctx, &job.id)?);
    out["recovery_actions"] = json!(recovery_actions(&job));
    Ok(out)
}

/// Every attempt of a job, oldest first, with what was reported as it was received.
pub fn attempts_of(ctx: &Ctx, job_id: &str) -> Result<Vec<Value>> {
    let mut stmt = ctx.tx.prepare(
        "SELECT attempt_id, attempt, worker, started_at, finished_at, status, exit_code, outcome, report, diagnostic
         FROM job_attempts WHERE job_id = ?1 ORDER BY attempt, started_at",
    )?;
    let rows = stmt
        .query_map([job_id], |r| {
            Ok(json!({
                "attempt_id": r.get::<_, String>(0)?, "attempt": r.get::<_, i64>(1)?, "worker": r.get::<_, String>(2)?,
                "started_at": r.get::<_, String>(3)?, "finished_at": r.get::<_, Option<String>>(4)?,
                "status": r.get::<_, String>(5)?, "exit_code": r.get::<_, Option<i64>>(6)?, "outcome": r.get::<_, String>(7)?,
                "report": r.get::<_, Option<String>>(8)?.and_then(|t| serde_json::from_str::<Value>(&t).ok()),
                "diagnostic": r.get::<_, String>(9)?,
            }))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows)
}

pub fn recoveries_of(ctx: &Ctx, job_id: &str) -> Result<Vec<Value>> {
    let mut stmt = ctx.tx.prepare(
        "SELECT id, operation_id, action, actor, reason, evidence, result, at FROM job_recoveries WHERE job_id = ?1 ORDER BY at, rowid",
    )?;
    let rows = stmt
        .query_map([job_id], |r| {
            Ok(json!({
                "id": r.get::<_, String>(0)?, "operation_id": r.get::<_, String>(1)?, "action": r.get::<_, String>(2)?,
                "actor": r.get::<_, String>(3)?, "reason": r.get::<_, String>(4)?,
                "evidence": serde_json::from_str::<Value>(&r.get::<_, String>(5)?).unwrap_or(Value::Null),
                "result": r.get::<_, Option<String>>(6)?.and_then(|t| serde_json::from_str::<Value>(&t).ok()),
                "at": r.get::<_, String>(7)?,
            }))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows)
}

/// What job_reconcile accepts for this job now.
pub fn recovery_actions(job: &Job) -> Vec<&'static str> {
    match job.recovery.as_str() {
        "unresolved" => vec!["confirm", "retry", "block"],
        "blocked" => vec!["confirm", "retry"],
        _ => vec![],
    }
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
    /// What this worker supports beyond plain commands: `result_contract` (it reports result
    /// envelopes and uploads artifacts for the attempt), `protected` (it reports `launched` and
    /// never reruns a command by itself). Jobs that need more are left to other workers.
    capabilities: Option<Vec<String>>,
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
    let capabilities: Vec<String> = input.capabilities.unwrap_or_default();
    // One scheduler for all the workspace's work: the oldest job this worker can run whose
    // resources and capacity can all be had now, taken with them.
    let found = crate::locks::pick(ctx, |c| {
        c.kind == "job" && (any || pools.contains(&c.pool)) && c.needs.iter().all(|n| capabilities.contains(n))
    })?;
    let Some(id) = found else { return Ok(json!({ "job": null })) };
    let lease = input.lease_seconds.unwrap_or(DEFAULT_LEASE_SECONDS).clamp(0.0, 3600.0);
    let token = new_id("lease");
    let attempt_id = new_id("att");
    ctx.tx.execute(
        "UPDATE jobs SET status = 'running', attempt = attempt + 1, worker = ?2, token = ?3, lease_until = ?4, started_at = ?5,
                         finished_at = NULL, error = '', exit_code = NULL, attempt_id = ?6,
                         operation_id = COALESCE(operation_id, 'op_' || substr(id, 5)) WHERE id = ?1",
        params![id, worker, token, after(lease), at, attempt_id],
    )?;
    let job = db::load_job(ctx.tx, &id)?;
    ctx.tx.execute(
        "INSERT INTO job_attempts (attempt_id, job_id, attempt, token, worker, started_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![attempt_id, job.id, job.attempt, token, worker, at],
    )?;
    let item = db::load_item(ctx.tx, &job.item_id)?;
    let process = db::load_process(ctx.tx, &job.process_id)?;
    // One run of a multi-instance action sees its own element on top of the item's variables. A
    // protected command sees the variables it was queued with.
    let frozen: Option<String> = ctx.tx.query_row("SELECT inputs FROM jobs WHERE id = ?1", [&job.id], |r| r.get(0))?;
    let variables = match frozen.and_then(|f| serde_json::from_str::<Map<String, Value>>(&f).ok()) {
        Some(inputs) => inputs,
        None => {
            let mut variables = item.vars().clone();
            if let Some(locals) = job.spec.get("locals").and_then(Value::as_object) {
                variables.extend(locals.clone());
            }
            variables
        }
    };
    let definition_digest = match &item.snapshot_id {
        Some(snapshot_id) => Some(crate::snapshot::manifest(ctx.tx, snapshot_id)?.0),
        None => None,
    };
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
            "operation_id": job.operation_id,
            "attempt_id": attempt_id,
            "definition_digest": definition_digest,
            "fingerprint": job.fingerprint,
        }
    }))
}

/// The job, if `token` is the lease it is currently running under.
pub(crate) fn held(ctx: &Ctx, job_id: &str, token: &str) -> Result<std::result::Result<Job, Job>> {
    let job = db::load_job(ctx.tx, job_id)?;
    let current: Option<String> = ctx.tx.query_row("SELECT token FROM jobs WHERE id = ?1", [job_id], |r| r.get(0))?;
    Ok(if job.status == "running" && current.as_deref() == Some(token) { Ok(job) } else { Err(job) })
}

pub(crate) fn must_hold(ctx: &Ctx, job_id: &str, token: &str) -> Result<Job> {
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

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct StoppedInput {
    job_id: String,
    /// The token the attempt was claimed with.
    token: String,
}

fn job_stopped(ctx: &Ctx, input: StoppedInput) -> Result<Value> {
    // The job lost its token when it was taken away; the attempt keeps it.
    let attempt: Option<i64> = ctx
        .tx
        .query_row("SELECT attempt FROM job_attempts WHERE job_id = ?1 AND token = ?2", params![input.job_id, input.token], |r| {
            r.get(0)
        })
        .optional()?;
    let Some(attempt) = attempt else {
        // Its item was deleted, or this is not the worker's attempt: nothing it may let go of.
        return Ok(json!({ "released": 0 }));
    };
    Ok(json!({ "released": crate::locks::stopped(ctx, &input.job_id, attempt)? }))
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

#[derive(Deserialize, JsonSchema, serde::Serialize)]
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
    /// Jobs with a result contract: the result envelope the command wrote (see the README, "Result
    /// contracts"). Evidence it names as `artifact` must have been uploaded for this attempt
    /// (document_add with job_id and token) and named by `document_id`.
    result: Option<Value>,
    /// Jobs with a result contract: why there is no usable envelope (the output file is missing,
    /// cannot be read or is not JSON). The attempt then fails without guessing.
    result_problem: Option<String>,
    /// Jobs with a result contract: artifacts that could not be uploaded, with the reason.
    upload_failures: Option<Vec<String>>,
}

#[derive(Deserialize, JsonSchema, serde::Serialize)]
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
    /// `false`: the command is known not to have started (it could not be prepared or launched).
    /// Anything else, including leaving it out, means it may have run: a protected job then waits
    /// for a person instead of being tried again.
    launched: Option<bool>,
}

/// The attempt a token was given for, with the report it already had and the answer given to it.
struct Attempt {
    attempt_id: String,
    status: String,
    report_digest: Option<String>,
    receipt: Option<String>,
    has_report: bool,
}

fn attempt_by_token(ctx: &Ctx, job_id: &str, token: &str) -> Result<Option<Attempt>> {
    Ok(ctx
        .tx
        .query_row(
            "SELECT attempt_id, status, report_digest, receipt, report IS NOT NULL FROM job_attempts WHERE job_id = ?1 AND token = ?2",
            params![job_id, token],
            |r| {
                Ok(Attempt {
                    attempt_id: r.get(0)?,
                    status: r.get(1)?,
                    report_digest: r.get(2)?,
                    receipt: r.get(3)?,
                    has_report: r.get(4)?,
                })
            },
        )
        .optional()?)
}

/// The SHA-256 of a report, the log left out (the same report may come with its log shortened).
fn report_digest<T: serde::Serialize>(input: &T) -> Result<String> {
    let mut value = serde_json::to_value(input)?;
    if let Some(map) = value.as_object_mut() {
        map.remove("log");
        map.remove("token");
    }
    Ok(crate::snapshot::sha256_hex(crate::snapshot::canonical(&value).as_bytes()))
}

/// A report for an attempt that is no longer the job's current one. An identical report to one
/// that was answered gets the same answer; a different one is refused. A protected job keeps a
/// late report with the attempt, for whoever reconciles it.
fn late_report<T: serde::Serialize>(ctx: &Ctx, job: &Job, token: &str, input: &T) -> Result<Value> {
    let digest = report_digest(input)?;
    if let Some(attempt) = attempt_by_token(ctx, &job.id, token)? {
        if let Some(receipt) = &attempt.receipt {
            if attempt.report_digest.as_deref() == Some(digest.as_str()) {
                let mut answer: Value = serde_json::from_str(receipt)?;
                answer["duplicate"] = json!(true);
                return Ok(answer);
            }
            return Err(AppError::conflict(format!(
                "attempt '{}' of job '{}' was already reported differently; this report is refused",
                attempt.attempt_id, job.id
            )));
        }
        let kept_answer = |ctx: &Ctx| -> Result<Value> {
            Ok(json!({
                "accepted": false,
                "recorded": true,
                "job": db::load_job(ctx.tx, &job.id)?,
                "message": "The job is no longer assigned to this worker. The report was kept with the attempt for whoever reconciles the job; discard the result.",
            }))
        };
        if job.protected() && attempt.has_report {
            // The same late report again gets the same answer; a different one is refused.
            if attempt.report_digest.as_deref() == Some(digest.as_str()) {
                return kept_answer(ctx);
            }
            return Err(AppError::conflict(format!(
                "attempt '{}' of job '{}' already sent a different late report; this one is refused",
                attempt.attempt_id, job.id
            )));
        }
        if job.protected() {
            let report = serde_json::to_value(input)?;
            ctx.tx.execute(
                "UPDATE job_attempts SET report = ?2, report_digest = ?3,
                        diagnostic = diagnostic || CASE WHEN diagnostic = '' THEN '' ELSE ' ' END || ?4
                 WHERE attempt_id = ?1",
                params![
                    attempt.attempt_id,
                    report.to_string(),
                    digest,
                    format!("Reported after the attempt was taken away (it was {}).", attempt.status)
                ],
            )?;
            return kept_answer(ctx);
        }
    }
    Err(AppError::conflict(format!(
        "job '{}' is no longer assigned to this worker (it is {}); discard the result",
        job.id, job.status
    )))
}

/// Records what a worker reported for its attempt and the answer it got.
#[allow(clippy::too_many_arguments)]
fn record_attempt(
    ctx: &Ctx,
    job: &Job,
    status: &str,
    exit_code: Option<i64>,
    outcome: &str,
    report: &Value,
    digest: &str,
    diagnostic: &str,
) -> Result<()> {
    let receipt = json!({ "job": db::load_job(ctx.tx, &job.id)? });
    ctx.tx.execute(
        "UPDATE job_attempts SET status = ?2, finished_at = ?3, exit_code = ?4, outcome = ?5, report = ?6, report_digest = ?7,
                diagnostic = ?8, receipt = ?9 WHERE attempt_id = ?1",
        params![job.attempt_id, status, now(), exit_code, outcome, report.to_string(), digest, diagnostic, receipt.to_string()],
    )?;
    // What a failed or doubtful attempt uploaded is kept as the evidence of what happened.
    if matches!(status, "failed" | "uncertain")
        && let Some(attempt_id) = job.attempt_id.as_deref()
    {
        super::storage::record_failed_attempt(ctx, job, attempt_id, job.worker.as_deref().unwrap_or_default())?;
    }
    Ok(())
}

fn job_complete(ctx: &Ctx, input: CompleteInput) -> Result<Value> {
    let job = match held(ctx, &input.job_id, &input.token)? {
        Ok(job) => job,
        Err(job) => return late_report(ctx, &job, &input.token, &input),
    };
    ctx.touch(Some(&job.process_id), Some(&job.item_id));
    let digest = report_digest(&input)?;
    let mut report = serde_json::to_value(&input)?;
    if let Some(m) = report.as_object_mut() {
        m.remove("log");
        m.remove("token");
    }
    keep_log(ctx, &job, input.log)?;
    let job = db::load_job(ctx.tx, &job.id)?;
    if let Some(contract) = job.contract() {
        let item = db::load_item(ctx.tx, &job.item_id)?;
        let definition_digest = match &item.snapshot_id {
            Some(snapshot_id) => Some(crate::snapshot::manifest(ctx.tx, snapshot_id)?.0),
            None => None,
        };
        let failures = input.upload_failures.unwrap_or_default();
        let checked = if let Some(problem) = input.result_problem.filter(|p| !p.trim().is_empty()) {
            Err(format!("the worker found no usable result: {problem}"))
        } else if !failures.is_empty() {
            Err(format!("artifacts were not uploaded: {}", failures.join("; ")))
        } else {
            match &input.result {
                None => Err("no result envelope was reported (the command writes it to $TG_OUTPUT)".to_string()),
                Some(envelope) => crate::contract::validate(
                    ctx.tx,
                    ctx.app,
                    envelope,
                    &crate::contract::Expect {
                        contract: &contract,
                        operation_id: &job.operation_id,
                        item_id: &job.item_id,
                        attempt: Some((&job.id, job.attempt_id.as_deref().unwrap_or_default())),
                        exit_code: Some(input.exit_code),
                        definition_digest: definition_digest.as_deref(),
                    },
                ),
            }
        };
        match checked {
            Ok(accepted) => {
                let mut result = Map::new();
                result.insert("ok".into(), json!(input.exit_code == 0));
                result.insert("exit_code".into(), json!(input.exit_code));
                result.insert("outcome".into(), json!(accepted.outcome));
                result.insert("data".into(), Value::Object(accepted.data.clone()));
                result.insert("evidence".into(), json!(accepted.evidence));
                result.insert("operation_id".into(), json!(job.operation_id));
                result.insert("run".into(), json!(job.run));
                result.insert("worker".into(), json!(job.worker));
                if let Some(seconds) = job.started_at.as_deref().and_then(|s| seconds_between(s, &now())) {
                    result.insert("duration_seconds".into(), json!(seconds));
                }
                ctx.tx.execute("UPDATE jobs SET outcome = ?2 WHERE id = ?1", params![job.id, accepted.outcome])?;
                let envelope = input.result.as_ref().and_then(Value::as_object).cloned().unwrap_or_default();
                engine::work_done(ctx, &job, Some(Value::Object(result)), Some(input.exit_code), &envelope)?;
                record_attempt(ctx, &job, "completed", Some(input.exit_code), &accepted.outcome, &report, &digest, "")?;
                super::storage::record_evidence(
                    ctx,
                    &super::storage::Cited {
                        kind: "result",
                        item_id: &job.item_id,
                        visit_id: Some(&job.visit_id),
                        node_id: Some(&job.node_id),
                        operation_id: Some(&job.operation_id),
                        job_id: Some(&job.id),
                        attempt_id: job.attempt_id.as_deref(),
                        request_id: None,
                        outcome: Some(&accepted.outcome),
                        actor: job.worker.as_deref().unwrap_or_default(),
                    },
                    &accepted.evidence,
                )?;
            }
            Err(problem) => {
                let why = format!("The result does not meet its contract: {problem}.");
                if let Some(envelope) = input.result.as_ref().and_then(Value::as_object) {
                    ctx.tx.execute(
                        "UPDATE jobs SET output = ?2 WHERE id = ?1",
                        params![job.id, Value::Object(envelope.clone()).to_string()],
                    )?;
                }
                if job.protected() {
                    engine::in_doubt(
                        ctx,
                        &job,
                        &format!("{why} The protected command ran, but what it did is not known; reconcile the job."),
                        "uncertain",
                    )?;
                    let job = db::load_job(ctx.tx, &job.id)?;
                    record_attempt(ctx, &job, "uncertain", Some(input.exit_code), "", &report, &digest, &why)?;
                } else {
                    // Not even allow_failure lets a broken result through: the attempt failed.
                    engine::attempt_failed(ctx, &job, &why, Some(input.exit_code), None)?;
                    record_attempt(ctx, &job, "failed", Some(input.exit_code), "", &report, &digest, &why)?;
                }
            }
        }
        return Ok(json!({ "job": db::load_job(ctx.tx, &job.id)? }));
    }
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
        record_attempt(ctx, &job, "completed", Some(input.exit_code), "", &report, &digest, "")?;
    } else {
        ctx.tx.execute("UPDATE jobs SET output = ?2 WHERE id = ?1", params![job.id, Value::Object(output).to_string()])?;
        // The command may name its error itself, in `error_code` of what it wrote to $TG_OUTPUT.
        let code = input.error_code.or_else(|| job_output_error(ctx, &job.id));
        let error = format!("The command ended with exit code {}.", input.exit_code);
        engine::attempt_failed(ctx, &job, &error, Some(input.exit_code), code.as_deref())?;
        record_attempt(ctx, &job, "failed", Some(input.exit_code), "", &report, &digest, &error)?;
    }
    Ok(json!({ "job": db::load_job(ctx.tx, &job.id)? }))
}

fn job_output_error(ctx: &Ctx, job_id: &str) -> Option<String> {
    let output = db::load_job(ctx.tx, job_id).ok()?.output;
    output.get("error_code").and_then(Value::as_str).map(str::to_string).filter(|c| !c.trim().is_empty())
}

fn job_fail(ctx: &Ctx, input: FailInput) -> Result<Value> {
    let job = match held(ctx, &input.job_id, &input.token)? {
        Ok(job) => job,
        Err(job) => return late_report(ctx, &job, &input.token, &input),
    };
    ctx.touch(Some(&job.process_id), Some(&job.item_id));
    let digest = report_digest(&input)?;
    let mut report = serde_json::to_value(&input)?;
    if let Some(m) = report.as_object_mut() {
        m.remove("log");
        m.remove("token");
    }
    keep_log(ctx, &job, input.log)?;
    let error =
        if input.error.trim().is_empty() { "The worker reported a failure without a reason." } else { input.error.trim() };
    if job.protected() && input.launched != Some(false) {
        let why = format!("{error} The protected command may have started; reconcile the job before anything runs it again.");
        engine::in_doubt(ctx, &job, &why, "uncertain")?;
        let job = db::load_job(ctx.tx, &job.id)?;
        record_attempt(ctx, &job, "uncertain", None, "", &report, &digest, &why)?;
    } else {
        engine::attempt_failed(ctx, &job, error, None, input.error_code.as_deref())?;
        record_attempt(ctx, &job, "failed", None, "", &report, &digest, error)?;
    }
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
    // A protected command that is running may already have had its effect: cancelling it keeps an
    // unresolved record of it.
    ctx.tx.execute(
        &format!(
            "UPDATE jobs SET {} status = 'cancelled', finished_at = ?2, token = NULL, lease_until = NULL, error = ?3 WHERE id = ?1",
            engine::PROTECTED_IN_DOUBT.replace("{why}", "?3")
        ),
        params![job.id, now(), format!("Cancelled{by}.")],
    )?;
    engine::close_stale_attempts(ctx)?;
    Ok(json!({ "job": db::load_job(ctx.tx, &job.id)? }))
}

/// Evidence a person gives when settling a protected job: a document of the item, or a locator.
#[derive(Deserialize, JsonSchema, serde::Serialize)]
#[serde(deny_unknown_fields)]
struct EvidenceInput {
    /// What it shows, e.g. `ledger_entry`, `fence`, `report`.
    role: String,
    /// A document attached to the item (document_add).
    document_id: Option<String>,
    /// Or where it is kept elsewhere: `scheme://…`.
    locator: Option<String>,
    /// SHA-256 of the content (required with a locator).
    sha256: Option<String>,
    description: Option<String>,
    /// Set by Tracegate on a `file://` locator it read (see `storage::resolve_locators`).
    #[schemars(skip)]
    #[serde(rename = "tracegate_read_sha256", skip_serializing_if = "Option::is_none")]
    read: Option<String>,
    #[schemars(skip)]
    #[serde(rename = "tracegate_unread", skip_serializing_if = "Option::is_none")]
    unread: Option<String>,
}

#[derive(Deserialize, JsonSchema, Clone, Copy, PartialEq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
enum ReconcileAction {
    /// Record the result the command did produce, without running anything, and move the item on.
    Confirm,
    /// Let the command run once more, with the inputs it was queued with.
    Retry,
    /// Leave it as it is, with the reason on record.
    Block,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct ReconcileInput {
    job_id: String,
    /// The job's operation_id, to show which action is meant.
    operation_id: String,
    action: ReconcileAction,
    /// Who decides. Required: the shared token says nothing about who calls.
    actor: String,
    /// Why, in a sentence or two. Required.
    reason: String,
    /// What was found. Required for confirm and retry.
    #[serde(default)]
    evidence: Vec<EvidenceInput>,
    /// confirm: the result envelope of what the command did (its outcome, data and evidence; the
    /// evidence may cite any document of the item).
    result: Option<Value>,
    /// retry: that the earlier run is known to have finished, or has been fenced off so that it
    /// cannot have an effect any more. Required to be true.
    prior_finished: Option<bool>,
}

fn job_reconcile(ctx: &Ctx, input: ReconcileInput) -> Result<Value> {
    let job = db::load_job(ctx.tx, &input.job_id)?;
    ctx.touch(Some(&job.process_id), Some(&job.item_id));
    if !job.protected() {
        return Err(AppError::conflict(format!("job '{}' is not protected; retry or cancel it instead", job.id)));
    }
    if input.operation_id != job.operation_id {
        return Err(AppError::conflict(format!(
            "job '{}' performs operation '{}', not '{}'",
            job.id, job.operation_id, input.operation_id
        )));
    }
    let allowed = recovery_actions(&job);
    let action = serde_json::to_value(input.action)?.as_str().unwrap_or_default().to_string();
    if !allowed.contains(&action.as_str()) {
        return Err(AppError::conflict(format!(
            "job '{}' is {}{}; it cannot be reconciled with '{action}' now",
            job.id,
            job.status,
            if job.recovery.is_empty() { String::new() } else { format!(" ({})", job.recovery) }
        )));
    }
    let (actor, reason) = (input.actor.trim(), input.reason.trim());
    if actor.is_empty() || reason.is_empty() {
        return Err(AppError::invalid("actor and reason are required: a reconciliation is kept on record with both"));
    }
    // Evidence: each one checked the way a result's evidence is (a document of this item, with its
    // SHA-256; or a locator with one).
    let contract = job.contract().ok_or_else(|| AppError::conflict("the job has no result contract"))?;
    let mut checked = Vec::new();
    for (i, e) in input.evidence.iter().enumerate() {
        let entry = serde_json::to_value(e)?;
        checked.push(
            crate::contract::check_evidence_for(ctx.tx, ctx.app, &entry, &job.item_id, None)
                .map_err(|why| AppError::invalid(format!("evidence {}: {why}", i + 1)))?,
        );
    }
    if input.action != ReconcileAction::Block && checked.is_empty() {
        return Err(AppError::invalid(format!("{action} needs evidence of what was found")));
    }
    fn cited<'a>(job: &'a Job, actor: &'a str, outcome: Option<&'a str>) -> super::storage::Cited<'a> {
        super::storage::Cited {
            kind: "reconciliation",
            item_id: &job.item_id,
            visit_id: Some(&job.visit_id),
            node_id: Some(&job.node_id),
            operation_id: Some(&job.operation_id),
            job_id: Some(&job.id),
            attempt_id: job.attempt_id.as_deref(),
            request_id: None,
            outcome,
            actor,
        }
    }
    super::storage::record_evidence(ctx, &cited(&job, actor, None), &checked)?;
    let at = now();
    let mut kept_result: Option<Value> = None;
    match input.action {
        ReconcileAction::Confirm => {
            let envelope =
                input.result.clone().ok_or_else(|| AppError::invalid("confirm needs the result envelope (`result`)"))?;
            let item = db::load_item(ctx.tx, &job.item_id)?;
            let definition_digest = match &item.snapshot_id {
                Some(snapshot_id) => Some(crate::snapshot::manifest(ctx.tx, snapshot_id)?.0),
                None => None,
            };
            let accepted = crate::contract::validate(
                ctx.tx,
                ctx.app,
                &envelope,
                &crate::contract::Expect {
                    contract: &contract,
                    operation_id: &job.operation_id,
                    item_id: &job.item_id,
                    attempt: None,
                    exit_code: None,
                    definition_digest: definition_digest.as_deref(),
                },
            )
            .map_err(|why| AppError::invalid(format!("the result does not meet its contract: {why}")))?;
            let mut result = Map::new();
            result.insert("outcome".into(), json!(accepted.outcome));
            result.insert("data".into(), Value::Object(accepted.data));
            result.insert("evidence".into(), json!(accepted.evidence));
            result.insert("operation_id".into(), json!(job.operation_id));
            result.insert("run".into(), json!(job.run));
            result.insert("confirmed_by".into(), json!(actor));
            super::storage::record_evidence(ctx, &cited(&job, actor, Some(&accepted.outcome)), &accepted.evidence)?;
            kept_result = Some(envelope.clone());
            let visit_open = db::load_visit(ctx.tx, &job.visit_id).is_ok_and(|v| v.status == "active");
            if visit_open && job.status != "cancelled" {
                engine::work_done(
                    ctx,
                    &job,
                    Some(Value::Object(result)),
                    job.exit_code,
                    envelope.as_object().unwrap_or(&Map::new()),
                )?;
            } else {
                // The state was interrupted meanwhile: the result is recorded, nothing moves.
                ctx.tx.execute("UPDATE jobs SET output = ?2 WHERE id = ?1", params![job.id, envelope.to_string()])?;
            }
            ctx.tx.execute(
                "UPDATE jobs SET recovery = 'confirmed', outcome = ?2, recovery_reason = ?3 WHERE id = ?1",
                params![job.id, accepted.outcome, format!("Confirmed by {actor}: {reason}")],
            )?;
        }
        ReconcileAction::Retry => {
            if input.prior_finished != Some(true) {
                return Err(AppError::invalid(
                    "retry needs prior_finished: true: the earlier run must be known to have finished, or be fenced off, before the command runs again",
                ));
            }
            let visit = db::load_visit(ctx.tx, &job.visit_id)?;
            if visit.status != "active" || job.status == "cancelled" {
                return Err(AppError::conflict(format!(
                    "'{}' is no longer waiting for this job; confirm or block it instead",
                    job.node_name
                )));
            }
            ctx.tx.execute(
                "UPDATE jobs SET status = 'queued', recovery = 'retry_authorized', recovery_reason = ?2, error = '', exit_code = NULL,
                                 finished_at = NULL, worker = NULL, token = NULL, lease_until = NULL, max_attempts = attempt + 1
                 WHERE id = ?1",
                params![job.id, format!("One more run authorized by {actor}: {reason}")],
            )?;
        }
        ReconcileAction::Block => {
            ctx.tx.execute(
                "UPDATE jobs SET recovery = 'blocked', recovery_reason = ?2 WHERE id = ?1",
                params![job.id, format!("Blocked by {actor}: {reason}")],
            )?;
        }
    }
    ctx.tx.execute(
        "INSERT INTO job_recoveries (id, job_id, operation_id, action, actor, reason, evidence, result, at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
        params![
            new_id("rec"),
            job.id,
            job.operation_id,
            action,
            actor,
            reason,
            json!(checked).to_string(),
            kept_result.map(|r| r.to_string()),
            at
        ],
    )?;
    job_get(ctx, IdInput { job_id: job.id })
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
