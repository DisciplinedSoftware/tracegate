//! SQLite storage: schema, row types and the small queries shared by several operations.

use std::path::{Path, PathBuf};
use std::sync::Mutex;

use rusqlite::{Connection, OptionalExtension, Row, Transaction, params};
use serde::Serialize;
use serde_json::Value;

use crate::error::{AppError, Result};
use crate::model::Graph;

const SCHEMA: &str = r#"
-- The workspace this store holds: one row. Its id is also in workspace.json beside the database.
CREATE TABLE IF NOT EXISTS workspace (
    id                 TEXT PRIMARY KEY,
    name               TEXT NOT NULL,
    default_project_id TEXT NOT NULL,
    created_at         TEXT NOT NULL
);
-- Projects own process definitions, items, executions and reports. Ids never change; a project
-- is archived, never deleted, so that its history stays.
CREATE TABLE IF NOT EXISTS projects (
    id          TEXT PRIMARY KEY,
    name        TEXT NOT NULL,
    description TEXT NOT NULL DEFAULT '',
    created_at  TEXT NOT NULL,
    updated_at  TEXT NOT NULL,
    archived_at TEXT
);
-- A campaign groups related runs (items) of one project for reporting.
CREATE TABLE IF NOT EXISTS campaigns (
    id          TEXT PRIMARY KEY,
    project_id  TEXT NOT NULL REFERENCES projects(id),
    name        TEXT NOT NULL,
    description TEXT NOT NULL DEFAULT '',
    created_at  TEXT NOT NULL,
    updated_at  TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS campaigns_project ON campaigns(project_id);
CREATE TABLE IF NOT EXISTS processes (
    id          TEXT PRIMARY KEY,
    kind        TEXT NOT NULL CHECK (kind IN ('process', 'template')),
    name        TEXT NOT NULL,
    description TEXT NOT NULL DEFAULT '',
    graph       TEXT NOT NULL,
    version     INTEGER NOT NULL DEFAULT 1,
    source_id   TEXT,
    created_at  TEXT NOT NULL,
    updated_at  TEXT NOT NULL,
    pin_items    INTEGER NOT NULL DEFAULT 0,
    -- The project the process belongs to. Templates belong to the workspace's library (NULL).
    project_id  TEXT REFERENCES projects(id),
    -- Put away instead of deleted, because evidence refers to its items.
    archived_at TEXT,
    CHECK (kind = 'template' OR project_id IS NOT NULL)
);
CREATE INDEX IF NOT EXISTS processes_project ON processes(project_id);
CREATE TABLE IF NOT EXISTS items (
    id           TEXT PRIMARY KEY,
    process_id   TEXT NOT NULL REFERENCES processes(id) ON DELETE CASCADE,
    name         TEXT NOT NULL,
    description  TEXT NOT NULL DEFAULT '',
    external_ref TEXT NOT NULL DEFAULT '',
    metadata     TEXT NOT NULL DEFAULT '{}',
    status       TEXT NOT NULL CHECK (status IN ('not_started', 'in_progress', 'completed')),
    created_at   TEXT NOT NULL,
    started_at   TEXT,
    completed_at TEXT,
    updated_at   TEXT NOT NULL,
    variables    TEXT NOT NULL DEFAULT '{}',
    parent_item_id TEXT,
    parent_visit_id TEXT,
    outcome      TEXT NOT NULL DEFAULT '',
    snapshot_id  TEXT,
    -- The campaign this run is part of, if any: a campaign of the process's project.
    campaign_id  TEXT REFERENCES campaigns(id),
    -- Put away instead of deleted, because evidence refers to it: kept, left out of lists.
    archived_at  TEXT
);
CREATE INDEX IF NOT EXISTS items_campaign ON items(campaign_id);
CREATE INDEX IF NOT EXISTS items_process ON items(process_id);
-- Append-only log of every state an item entered. Current state, traversed
-- path and rework counts are all derived from it.
CREATE TABLE IF NOT EXISTS visits (
    id            TEXT PRIMARY KEY,
    item_id       TEXT NOT NULL REFERENCES items(id) ON DELETE CASCADE,
    seq           INTEGER NOT NULL,
    node_id       TEXT NOT NULL,
    node_name     TEXT NOT NULL,
    node_kind     TEXT NOT NULL,
    via_edge_id   TEXT,
    from_visit_id TEXT,
    status        TEXT NOT NULL CHECK (status IN ('pending', 'waiting', 'active', 'closed')),
    entered_at    TEXT NOT NULL,
    started_at    TEXT,
    closed_at     TEXT,
    started_by    TEXT,
    start_actor   TEXT NOT NULL DEFAULT '',
    close_actor   TEXT NOT NULL DEFAULT '',
    outcome       TEXT NOT NULL DEFAULT '[]',
    outcome_label TEXT NOT NULL DEFAULT '',
    scope_id     TEXT,
    meta         TEXT NOT NULL DEFAULT '{}'
);
CREATE INDEX IF NOT EXISTS visits_item ON visits(item_id, seq);
CREATE INDEX IF NOT EXISTS visits_open ON visits(status) WHERE status != 'closed';
-- What a state waited for, and from when to when: a lock or a slot, an outside answer, a mandatory
-- check (a gate), a timer. Kept by waits::sync at the end of each change.
CREATE TABLE IF NOT EXISTS waits (
    id         TEXT PRIMARY KEY,
    item_id    TEXT NOT NULL,
    visit_id   TEXT,
    node_id    TEXT NOT NULL DEFAULT '',
    kind       TEXT NOT NULL CHECK (kind IN ('lock', 'external', 'gate', 'timer')),
    -- What waits: the job or request (lock, external, timer) or the state (gate).
    subject    TEXT NOT NULL,
    reason     TEXT NOT NULL DEFAULT '',
    started_at TEXT NOT NULL,
    ended_at   TEXT
);
CREATE INDEX IF NOT EXISTS waits_item ON waits(item_id, started_at);
CREATE INDEX IF NOT EXISTS waits_open ON waits(kind, subject) WHERE ended_at IS NULL;
CREATE TABLE IF NOT EXISTS notes (
    id         TEXT PRIMARY KEY,
    scope      TEXT NOT NULL CHECK (scope IN ('process', 'item')),
    process_id TEXT NOT NULL REFERENCES processes(id) ON DELETE CASCADE,
    item_id    TEXT REFERENCES items(id) ON DELETE CASCADE,
    node_id    TEXT,
    visit_id   TEXT,
    body       TEXT NOT NULL,
    author     TEXT NOT NULL DEFAULT '',
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS notes_process ON notes(process_id, scope);
CREATE INDEX IF NOT EXISTS notes_item ON notes(item_id);
CREATE TABLE IF NOT EXISTS documents (
    id          TEXT PRIMARY KEY,
    scope       TEXT NOT NULL CHECK (scope IN ('process', 'item')),
    process_id  TEXT NOT NULL REFERENCES processes(id) ON DELETE CASCADE,
    item_id     TEXT REFERENCES items(id) ON DELETE CASCADE,
    node_id     TEXT,
    visit_id    TEXT,
    name        TEXT NOT NULL,
    description TEXT NOT NULL DEFAULT '',
    kind        TEXT NOT NULL CHECK (kind IN ('file', 'link')),
    url         TEXT,
    media_type  TEXT,
    size        INTEGER,
    sha256      TEXT,
    author      TEXT NOT NULL DEFAULT '',
    created_at  TEXT NOT NULL,
    job_id       TEXT,
    attempt_id   TEXT
);
CREATE INDEX IF NOT EXISTS documents_process ON documents(process_id, scope);
CREATE INDEX IF NOT EXISTS documents_item ON documents(item_id);
-- Work the engine hands out: a command for a worker, or a timer the engine fires itself.
-- The state (visit) stays `active` while its job is queued, running or failed.
CREATE TABLE IF NOT EXISTS jobs (
    id              TEXT PRIMARY KEY,
    item_id         TEXT NOT NULL REFERENCES items(id) ON DELETE CASCADE,
    process_id      TEXT NOT NULL,
    visit_id        TEXT NOT NULL,
    node_id         TEXT NOT NULL,
    node_name       TEXT NOT NULL,
    kind            TEXT NOT NULL CHECK (kind IN ('command', 'timer')),
    pool            TEXT NOT NULL DEFAULT 'default',
    spec            TEXT NOT NULL DEFAULT '{}',
    status          TEXT NOT NULL CHECK (status IN ('queued', 'running', 'succeeded', 'failed', 'cancelled')),
    run             INTEGER NOT NULL DEFAULT 1,
    attempt         INTEGER NOT NULL DEFAULT 0,
    max_attempts    INTEGER NOT NULL DEFAULT 1,
    worker          TEXT,
    token           TEXT,
    lost            INTEGER NOT NULL DEFAULT 0,
    lease_until     TEXT,
    due_at          TEXT,
    created_at      TEXT NOT NULL,
    started_at      TEXT,
    finished_at     TEXT,
    exit_code       INTEGER,
    error           TEXT NOT NULL DEFAULT '',
    output          TEXT NOT NULL DEFAULT '{}',
    log_document_id TEXT,
    operation_id TEXT,
    attempt_id   TEXT,
    inputs       TEXT,
    fingerprint  TEXT,
    requires     TEXT NOT NULL DEFAULT '[]',
    recovery     TEXT NOT NULL DEFAULT '',
    recovery_reason TEXT NOT NULL DEFAULT '',
    outcome      TEXT NOT NULL DEFAULT ''
);
CREATE INDEX IF NOT EXISTS jobs_item ON jobs(item_id, created_at);
CREATE INDEX IF NOT EXISTS jobs_queue ON jobs(status, pool, created_at);
CREATE TABLE IF NOT EXISTS workers (
    name          TEXT PRIMARY KEY,
    pools         TEXT NOT NULL DEFAULT '[]',
    host          TEXT NOT NULL DEFAULT '',
    version       TEXT NOT NULL DEFAULT '',
    first_seen_at TEXT NOT NULL,
    last_seen_at  TEXT NOT NULL
);
-- What an item is waiting to hear: a message or a signal, for one state. The state is either the
-- event itself, the action whose boundary event listens, or the event-based gate before the event.
CREATE TABLE IF NOT EXISTS subscriptions (
    id         TEXT PRIMARY KEY,
    item_id    TEXT NOT NULL REFERENCES items(id) ON DELETE CASCADE,
    process_id TEXT NOT NULL,
    visit_id   TEXT NOT NULL,
    node_id    TEXT NOT NULL,
    node_name  TEXT NOT NULL,
    kind       TEXT NOT NULL,
    name       TEXT NOT NULL,
    key        TEXT NOT NULL DEFAULT '',
    status     TEXT NOT NULL DEFAULT 'open',
    created_at TEXT NOT NULL,
    closed_at  TEXT
);
CREATE INDEX IF NOT EXISTS subscriptions_open ON subscriptions(status, kind, name);
CREATE INDEX IF NOT EXISTS subscriptions_item ON subscriptions(item_id);
-- Start events with a timer: when the process next creates an item by itself.
CREATE TABLE IF NOT EXISTS schedules (
    process_id TEXT NOT NULL REFERENCES processes(id) ON DELETE CASCADE,
    node_id    TEXT NOT NULL,
    spec       TEXT NOT NULL,
    due_at     TEXT,
    fired      INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (process_id, node_id)
);
-- The events a start that needs several of them (a parallel multiple start event, an event-based
-- gate of the parallel kind that creates the item) has had so far. The item is created when the
-- last one comes.
CREATE TABLE IF NOT EXISTS start_parts (
    process_id TEXT NOT NULL REFERENCES processes(id) ON DELETE CASCADE,
    group_id   TEXT NOT NULL,           -- the start event, or the event-based gate
    part       TEXT NOT NULL,           -- the event after the gate, or the definition of the event
    key        TEXT NOT NULL DEFAULT '',-- the correlation key of the message that came, if it had one
    variables  TEXT NOT NULL DEFAULT '{}',
    at         TEXT NOT NULL,
    PRIMARY KEY (process_id, group_id, part, key)
);
-- Conditional start events the engine looks at by itself (data.check_every): when next, and
-- whether the condition held when last looked at. An item is created when it turns true.
CREATE TABLE IF NOT EXISTS start_conditions (
    process_id TEXT NOT NULL REFERENCES processes(id) ON DELETE CASCADE,
    node_id    TEXT NOT NULL,
    part       INTEGER NOT NULL DEFAULT 0,
    spec       TEXT NOT NULL,
    due_at     TEXT NOT NULL,
    held       INTEGER,
    PRIMARY KEY (process_id, node_id, part)
);
-- Messages nobody was waiting for, kept for as long as their sender asked (ttl).
CREATE TABLE IF NOT EXISTS messages (
    id         TEXT PRIMARY KEY,
    name       TEXT NOT NULL,
    key        TEXT NOT NULL DEFAULT '',
    variables  TEXT NOT NULL DEFAULT '{}',
    created_at TEXT NOT NULL,
    expires_at TEXT NOT NULL
);
-- DMN files that were imported: business-rule tasks name their decisions (data.decision_ref).
CREATE TABLE IF NOT EXISTS decisions (
    id         TEXT PRIMARY KEY,
    key        TEXT NOT NULL,           -- the id of the DMN definitions; importing them again (same namespace) replaces them
    name       TEXT NOT NULL,
    version    INTEGER NOT NULL DEFAULT 1,
    source     TEXT NOT NULL,           -- the DMN XML as it was imported
    model      TEXT NOT NULL,           -- what was read from it (see crate::dmn)
    decisions  TEXT NOT NULL DEFAULT '[]', -- [{id, name}] of the decisions in it
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);
-- Pinned executions: what an item that was pinned when it was created runs on, whatever happens
-- to the live definitions afterwards. A snapshot is a manifest of definitions, each stored once
-- under the SHA-256 of its canonical JSON and shared by every snapshot that holds it.
CREATE TABLE IF NOT EXISTS snapshots (
    id         TEXT PRIMARY KEY,
    digest     TEXT NOT NULL,           -- SHA-256 of the canonical JSON of the manifest
    manifest   TEXT NOT NULL,
    created_at TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS snapshot_definitions (
    digest         TEXT PRIMARY KEY,     -- SHA-256 of body
    kind           TEXT NOT NULL,        -- process or decision
    source_id      TEXT NOT NULL,
    source_version INTEGER NOT NULL,
    name           TEXT NOT NULL DEFAULT '',
    body           TEXT NOT NULL,        -- canonical JSON: a graph, or a linked DMN model
    created_at     TEXT NOT NULL
);
-- One row per attempt of a command job: who ran it, what it reported as it was received, and
-- what the engine found. Kept for every attempt, also those that were lost or refused.
CREATE TABLE IF NOT EXISTS job_attempts (
    attempt_id    TEXT PRIMARY KEY,
    job_id        TEXT NOT NULL REFERENCES jobs(id) ON DELETE CASCADE,
    attempt       INTEGER NOT NULL,
    token         TEXT NOT NULL,
    worker        TEXT NOT NULL DEFAULT '',
    started_at    TEXT NOT NULL,
    finished_at   TEXT,
    -- running, completed, failed, lost, withdrawn, stopped (by its worker after it was withdrawn), uncertain
    status        TEXT NOT NULL DEFAULT 'running',
    exit_code     INTEGER,
    outcome       TEXT NOT NULL DEFAULT '',
    report        TEXT,                -- what the worker reported, as it was received
    report_digest TEXT,
    diagnostic    TEXT NOT NULL DEFAULT '',
    receipt       TEXT                 -- the answer given to the report, returned again to an identical one
);
CREATE INDEX IF NOT EXISTS job_attempts_job ON job_attempts(job_id, attempt);
-- What people decided about protected work whose outcome was in doubt.
CREATE TABLE IF NOT EXISTS job_recoveries (
    id           TEXT PRIMARY KEY,
    job_id       TEXT NOT NULL REFERENCES jobs(id) ON DELETE CASCADE,
    operation_id TEXT NOT NULL,
    action       TEXT NOT NULL,        -- confirm, retry, block
    actor        TEXT NOT NULL,
    reason       TEXT NOT NULL,
    evidence     TEXT NOT NULL DEFAULT '[]',
    result       TEXT,
    at           TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS job_recoveries_job ON job_recoveries(job_id);
-- Requests to the outside for an external action: one per state that waits for it. Nothing runs
-- for it here; a responder takes it (claim), says which run it started outside (acknowledge) and
-- sends the result (submit). See ops/external.rs for the life of a request.
CREATE TABLE IF NOT EXISTS external_requests (
    id                  TEXT PRIMARY KEY,
    operation_id        TEXT NOT NULL UNIQUE,      -- the correlation and idempotency key
    item_id             TEXT NOT NULL REFERENCES items(id) ON DELETE CASCADE,
    process_id          TEXT NOT NULL,
    visit_id            TEXT NOT NULL UNIQUE,
    node_id             TEXT NOT NULL,
    node_name           TEXT NOT NULL DEFAULT '',
    type                TEXT NOT NULL,
    pool                TEXT NOT NULL,
    input               TEXT NOT NULL DEFAULT '{}',
    contract            TEXT NOT NULL,
    snapshot_id         TEXT,
    definition_digest   TEXT,
    claims              TEXT NOT NULL DEFAULT '{}',
    status              TEXT NOT NULL DEFAULT 'pending',
        -- pending, claimed, running, completed, withdrawn, cancel_requested, cancelled
    owner               TEXT,
    token               TEXT,
    claimed_at          TEXT,
    external_run_id     TEXT,
    acknowledged_at     TEXT,
    outcome             TEXT,
    result              TEXT,
    result_digest       TEXT,
    receipt             TEXT,
    diagnostic          TEXT NOT NULL DEFAULT '',
    late_result         TEXT,
    cancel_reason       TEXT NOT NULL DEFAULT '',
    cancel_requested_at TEXT,
    cancelled_at        TEXT,
    recovery            TEXT NOT NULL DEFAULT '',
    recovery_reason     TEXT NOT NULL DEFAULT '',
    created_at          TEXT NOT NULL,
    updated_at          TEXT NOT NULL,
    finished_at         TEXT
);
CREATE INDEX IF NOT EXISTS external_requests_status ON external_requests(status, pool, type);
CREATE INDEX IF NOT EXISTS external_requests_item ON external_requests(item_id);
-- What people decided about external requests whose dispatch was in doubt.
CREATE TABLE IF NOT EXISTS external_recoveries (
    id           TEXT PRIMARY KEY,
    request_id   TEXT NOT NULL REFERENCES external_requests(id) ON DELETE CASCADE,
    operation_id TEXT NOT NULL,
    action       TEXT NOT NULL,
    actor        TEXT NOT NULL,
    reason       TEXT NOT NULL,
    evidence     TEXT NOT NULL DEFAULT '[]',
    result       TEXT,
    at           TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS external_recoveries_request ON external_recoveries(request_id);
-- The audit log is a view of the operations recorded in the journal (see journal.rs).
-- The content of file documents and evidence, kept once per SHA-256 (see blobstore.rs). A row
-- says the bytes are in place; who refers to them is in documents and evidence.
CREATE TABLE IF NOT EXISTS blobs (
    sha256      TEXT PRIMARY KEY,
    size        INTEGER NOT NULL,
    created_at  TEXT NOT NULL
);
-- What an accepted result, a failed attempt, a reconciliation or an answered external request
-- cited, as it was when it was cited. Rows are never changed nor deleted, and an item or a
-- document they name cannot be deleted either (no cascade: the delete fails).
CREATE TABLE IF NOT EXISTS evidence (
    id           TEXT PRIMARY KEY,
    kind         TEXT NOT NULL CHECK (kind IN ('result', 'failed_attempt', 'reconciliation', 'external_result')),
    role         TEXT NOT NULL,
    -- `bytes`: Tracegate holds the content and checked its SHA-256. `citation`: a locator and a
    -- digest someone gave, whose bytes Tracegate has not seen.
    verified     TEXT NOT NULL CHECK (verified IN ('bytes', 'citation')),
    sha256       TEXT,
    size         INTEGER,
    locator      TEXT,
    document_id  TEXT REFERENCES documents(id),
    name         TEXT NOT NULL DEFAULT '',
    project_id   TEXT,
    process_id   TEXT NOT NULL,
    item_id      TEXT NOT NULL REFERENCES items(id),
    visit_id     TEXT,
    node_id      TEXT,
    operation_id TEXT,
    job_id       TEXT,
    attempt_id   TEXT,
    request_id   TEXT,
    snapshot_id  TEXT,
    outcome      TEXT,
    actor        TEXT NOT NULL DEFAULT '',
    created_at   TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS evidence_item ON evidence(item_id);
CREATE INDEX IF NOT EXISTS evidence_sha ON evidence(sha256);
CREATE INDEX IF NOT EXISTS evidence_document ON evidence(document_id);
CREATE TRIGGER IF NOT EXISTS evidence_unchanged BEFORE UPDATE ON evidence
BEGIN SELECT RAISE(ABORT, 'evidence is never changed'); END;
CREATE TRIGGER IF NOT EXISTS evidence_kept BEFORE DELETE ON evidence
BEGIN SELECT RAISE(ABORT, 'evidence is never deleted'); END;
CREATE INDEX IF NOT EXISTS documents_sha ON documents(sha256);
-- Resource locks and capacity slots taken by work when it is handed out, released when it ends
-- (kept, released, as history). `holder` is a job or an external request.
CREATE TABLE IF NOT EXISTS holds (
    id            TEXT PRIMARY KEY,
    holder        TEXT NOT NULL,
    holder_kind   TEXT NOT NULL CHECK (holder_kind IN ('job', 'request')),
    operation_id  TEXT,
    generation    INTEGER NOT NULL,
    item_id       TEXT NOT NULL,
    node_name     TEXT NOT NULL,
    key           TEXT NOT NULL,
    mode          TEXT NOT NULL CHECK (mode IN ('read', 'write', 'slots')),
    amount        INTEGER NOT NULL DEFAULT 1,
    in_doubt      TEXT NOT NULL DEFAULT '',
    acquired_at   TEXT NOT NULL,
    released_at   TEXT,
    released_why  TEXT NOT NULL DEFAULT ''
);
CREATE INDEX IF NOT EXISTS holds_active ON holds(released_at, key);
CREATE INDEX IF NOT EXISTS holds_holder ON holds(holder);
-- Counted capacity shared by all work of the workspace.
CREATE TABLE IF NOT EXISTS capacity_pools (
    name        TEXT PRIMARY KEY,
    slots       INTEGER NOT NULL CHECK (slots >= 0),
    updated_at  TEXT NOT NULL
);
-- Strict processes: each result of a mandatory action (or of an action that requires one) as a
-- receipt, with the manifest of what it was worked out from: the versions of its declared inputs,
-- the receipts it depended on, the definitions it ran under. Receipts are never deleted; only
-- their status moves on, once: current → superseded (a newer run) or stale (an input replaced).
CREATE TABLE IF NOT EXISTS receipts (
    id           TEXT PRIMARY KEY,
    item_id      TEXT NOT NULL REFERENCES items(id),
    node_id      TEXT NOT NULL,
    visit_id     TEXT NOT NULL,
    job_id       TEXT,
    operation_id TEXT,
    outcome      TEXT NOT NULL DEFAULT '',
    accepted     INTEGER NOT NULL,
    manifest     TEXT NOT NULL,
    fingerprint  TEXT NOT NULL,
    status       TEXT NOT NULL CHECK (status IN ('current', 'superseded', 'stale')),
    cause        TEXT NOT NULL DEFAULT '',
    changed_at   TEXT,
    created_at   TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS receipts_item ON receipts(item_id, node_id);
CREATE TRIGGER IF NOT EXISTS receipts_kept BEFORE DELETE ON receipts
BEGIN SELECT RAISE(ABORT, 'receipts are never deleted'); END;
CREATE TRIGGER IF NOT EXISTS receipts_fixed BEFORE UPDATE ON receipts
WHEN OLD.status != 'current' OR NEW.status = 'current'
  OR NEW.id IS NOT OLD.id OR NEW.item_id IS NOT OLD.item_id OR NEW.node_id IS NOT OLD.node_id
  OR NEW.visit_id IS NOT OLD.visit_id OR NEW.outcome IS NOT OLD.outcome OR NEW.accepted IS NOT OLD.accepted
  OR NEW.manifest IS NOT OLD.manifest OR NEW.fingerprint IS NOT OLD.fingerprint OR NEW.created_at IS NOT OLD.created_at
BEGIN SELECT RAISE(ABORT, 'a receipt only moves on from current, once'); END;
-- The versions of the declared inputs of each item of a strict process: a new version each time
-- the value changes.
-- What the progress checks of loops measured, per scope (process, action and declared key) and input
-- epoch. Never changed nor deleted, and not tied to an item: a new item in the same scope, a restart
-- or a new epoch does not wipe out what an earlier run found.
CREATE TABLE IF NOT EXISTS progress_marks (
    seq          INTEGER PRIMARY KEY AUTOINCREMENT,
    id           TEXT NOT NULL UNIQUE,
    scope        TEXT NOT NULL,
    epoch        TEXT NOT NULL,
    kind         TEXT NOT NULL CHECK (kind IN ('entry', 'baseline', 'iteration', 'correction', 'epoch')),
    item_id      TEXT NOT NULL,
    node_id      TEXT NOT NULL,
    visit_id     TEXT,
    measure      REAL,
    units        TEXT,                       -- the measure's units, when it is a list or a set
    unresolved   INTEGER,
    unresolved_units TEXT,
    eligible     INTEGER,
    fingerprint  TEXT NOT NULL DEFAULT '',   -- digest of the declared state and the measure
    inputs       TEXT NOT NULL DEFAULT '',   -- digest of the declared inputs when this was written
    verdict      TEXT NOT NULL DEFAULT '',   -- progress, no_progress, repeated, unmeasured, finished, stop
    code         TEXT NOT NULL DEFAULT '',   -- why it stopped
    detail       TEXT NOT NULL DEFAULT '',
    ceiling      INTEGER,                    -- a correction that raises the ceiling
    actor        TEXT NOT NULL DEFAULT '',
    at           TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS progress_marks_scope ON progress_marks(scope, epoch, seq);
CREATE UNIQUE INDEX IF NOT EXISTS progress_marks_one_per_run ON progress_marks(visit_id) WHERE kind = 'iteration';
CREATE UNIQUE INDEX IF NOT EXISTS progress_marks_one_entry ON progress_marks(visit_id) WHERE kind = 'entry';
CREATE TRIGGER IF NOT EXISTS progress_marks_kept BEFORE DELETE ON progress_marks
BEGIN SELECT RAISE(ABORT, 'progress marks are never deleted'); END;
CREATE TRIGGER IF NOT EXISTS progress_marks_fixed BEFORE UPDATE ON progress_marks
BEGIN SELECT RAISE(ABORT, 'progress marks never change'); END;

CREATE TABLE IF NOT EXISTS input_versions (
    item_id  TEXT NOT NULL REFERENCES items(id) ON DELETE CASCADE,
    name     TEXT NOT NULL,
    version  INTEGER NOT NULL,
    digest   TEXT NOT NULL,
    set_at   TEXT NOT NULL,
    PRIMARY KEY (item_id, name, version)
);

-- Sharing a project with the optional publication service (see publish/). Private until a person
-- turns it on; the publisher credential is never here (the system's credential store keeps it).
CREATE TABLE IF NOT EXISTS sharing (
    project_id      TEXT PRIMARY KEY REFERENCES projects(id),
    service_url     TEXT NOT NULL,
    publisher_id    TEXT NOT NULL DEFAULT '',
    -- Publish a new revision by itself when the project changes.
    auto            INTEGER NOT NULL DEFAULT 0,
    -- Nothing is sent while paused; what is queued stays queued.
    paused          INTEGER NOT NULL DEFAULT 0,
    -- The largest file (document or evidence) whose bytes are published; a larger one is listed,
    -- not sent.
    max_file_bytes  INTEGER NOT NULL DEFAULT 10485760,
    -- What the service was last seen to show, and when a revision was last acknowledged.
    server_head     INTEGER,
    -- The highest revision the service ever showed: a new one always goes after it.
    server_last     INTEGER NOT NULL DEFAULT 0,
    auto_checked_at TEXT,
    last_success_at TEXT,
    last_attempt_at TEXT,
    last_error      TEXT NOT NULL DEFAULT '',
    created_at      TEXT NOT NULL,
    updated_at      TEXT NOT NULL
);
-- Revisions made for publication, frozen when made: their manifest and objects never change.
CREATE TABLE IF NOT EXISTS publications (
    seq             INTEGER PRIMARY KEY AUTOINCREMENT,
    project_id      TEXT NOT NULL REFERENCES projects(id),
    revision        INTEGER NOT NULL,
    parent_revision INTEGER,
    manifest        TEXT NOT NULL,
    manifest_sha256 TEXT NOT NULL,
    -- queued → sending → committed; blocked (its checks found something), superseded (a newer one
    -- went instead, none of it sent), cancelled, conflict (the service refused it: repair it).
    state           TEXT NOT NULL CHECK (state IN ('blocked', 'queued', 'sending', 'committed', 'superseded', 'cancelled', 'conflict')),
    reason          TEXT NOT NULL DEFAULT 'manual',
    findings        TEXT NOT NULL DEFAULT '[]',
    -- Once the commit was asked for, the service may have shown it: never superseded after that.
    commit_sent     INTEGER NOT NULL DEFAULT 0,
    attempts        INTEGER NOT NULL DEFAULT 0,
    next_try_at     TEXT,
    last_error      TEXT NOT NULL DEFAULT '',
    receipt         TEXT,
    created_at      TEXT NOT NULL,
    acked_at        TEXT,
    UNIQUE (project_id, revision)
);
CREATE INDEX IF NOT EXISTS publications_project ON publications(project_id, seq);
-- The objects of each revision, kept in the blob store until the service has them.
CREATE TABLE IF NOT EXISTS publication_objects (
    publication_seq INTEGER NOT NULL REFERENCES publications(seq),
    sha256          TEXT NOT NULL,
    size            INTEGER NOT NULL,
    kind            TEXT NOT NULL,
    PRIMARY KEY (publication_seq, sha256)
);
-- Requests to the service that wait for it to answer: a revoked link or a withdrawal is pending
-- until the service confirms it.
CREATE TABLE IF NOT EXISTS share_requests (
    id          TEXT PRIMARY KEY,
    project_id  TEXT NOT NULL REFERENCES projects(id),
    kind        TEXT NOT NULL CHECK (kind IN ('link_revoke', 'withdraw')),
    target      TEXT NOT NULL DEFAULT '',
    state       TEXT NOT NULL CHECK (state IN ('pending', 'done')),
    attempts    INTEGER NOT NULL DEFAULT 0,
    next_try_at TEXT,
    last_error  TEXT NOT NULL DEFAULT '',
    created_at  TEXT NOT NULL,
    done_at     TEXT
);
-- A person's decisions on what the checks before publication found: evidence whose content
-- cannot be checked (publish it or withhold it), and findings that are not secrets after all.
CREATE TABLE IF NOT EXISTS share_reviews (
    project_id  TEXT NOT NULL REFERENCES projects(id),
    subject     TEXT NOT NULL,
    decision    TEXT NOT NULL CHECK (decision IN ('publish', 'withhold', 'not_secret')),
    reason      TEXT NOT NULL,
    actor       TEXT NOT NULL DEFAULT '',
    at          TEXT NOT NULL,
    PRIMARY KEY (project_id, subject)
);
-- Whether the mandatory steps of a process, or one step of it, may be bypassed: `allowed` 1 or 0.
-- The nearest set wins (step, then process, then the project's `bypass`); unset, it is not allowed.
CREATE TABLE IF NOT EXISTS bypass_rules (
    id          TEXT PRIMARY KEY,
    process_id  TEXT NOT NULL REFERENCES processes(id) ON DELETE CASCADE,
    node_id     TEXT,
    allowed     INTEGER NOT NULL CHECK (allowed IN (0, 1)),
    actor       TEXT NOT NULL DEFAULT '',
    at          TEXT NOT NULL
);
-- A request to let a run past one mandatory step it does not meet, and what became of it. What it
-- waives is named (`waives`): the run, result or progress mark the step stood on when it was asked
-- for. A bypass never makes a result accepted: the step stays unmet, and is marked bypassed.
CREATE TABLE IF NOT EXISTS bypasses (
    id            TEXT PRIMARY KEY,
    item_id       TEXT NOT NULL REFERENCES items(id),
    node_id       TEXT NOT NULL,
    node_name     TEXT NOT NULL,
    kind          TEXT NOT NULL CHECK (kind IN ('action', 'progress')),
    waives        TEXT NOT NULL,
    unmet         TEXT NOT NULL,
    reason        TEXT NOT NULL,
    approval      TEXT NOT NULL CHECK (approval IN ('same_person', 'another_person')),
    state         TEXT NOT NULL CHECK (state IN ('requested', 'confirmed', 'approved', 'refused', 'withdrawn')),
    requested_by  TEXT NOT NULL,
    requested_via TEXT NOT NULL,
    requested_at  TEXT NOT NULL,
    confirmed_by  TEXT,
    confirmed_at  TEXT,
    decided_by    TEXT,
    decided_at    TEXT,
    note          TEXT NOT NULL DEFAULT ''
);
CREATE INDEX IF NOT EXISTS bypasses_item ON bypasses(item_id, node_id);
-- A run a person paused, from when to when: while one of these is open for a run or for the run
-- that called it, nothing of it is handed out (no command, no timer, no outside request) and no
-- person moves it. `ended`: how the pause ended (`resumed`, or the run ended while paused).
CREATE TABLE IF NOT EXISTS pauses (
    id         TEXT PRIMARY KEY,
    item_id    TEXT NOT NULL REFERENCES items(id) ON DELETE CASCADE,
    paused_at  TEXT NOT NULL,
    paused_by  TEXT NOT NULL DEFAULT '',
    reason     TEXT NOT NULL DEFAULT '',
    resumed_at TEXT,
    resumed_by TEXT NOT NULL DEFAULT '',
    ended      TEXT NOT NULL DEFAULT ''
);
CREATE INDEX IF NOT EXISTS pauses_item ON pauses(item_id, paused_at);
CREATE INDEX IF NOT EXISTS pauses_open ON pauses(item_id) WHERE resumed_at IS NULL;
-- The people of this desktop who may approve what another person asked for. Names are what each
-- says they are (`actor`): this names roles, it does not authenticate anyone.
CREATE TABLE IF NOT EXISTS people (
    id          TEXT PRIMARY KEY,
    name        TEXT NOT NULL UNIQUE,
    role        TEXT NOT NULL CHECK (role IN ('owner', 'approver', 'member')),
    created_at  TEXT NOT NULL
);
-- The keys people touch to show it is them (passkeys, security keys; see person_keys): public
-- keys only, as lowercase hexadecimal. A key is never deleted, only removed (`removed_at`), so the
-- touches it made stay checkable. `endorsed_by` is the touch (step_ups) that let it in; none: the
-- workspace's first key, taken on the desktop's session.
CREATE TABLE IF NOT EXISTS person_keys (
    id            TEXT PRIMARY KEY,
    person_id     TEXT NOT NULL,
    person_name   TEXT NOT NULL,
    credential_id TEXT NOT NULL UNIQUE,
    alg           INTEGER NOT NULL,
    public_key    TEXT NOT NULL,
    fingerprint   TEXT NOT NULL,
    label         TEXT NOT NULL DEFAULT '',
    sign_count    INTEGER NOT NULL DEFAULT 0,
    last_used_at  TEXT,
    endorsed_by   TEXT,
    created_at    TEXT NOT NULL,
    removed_at    TEXT,
    removed_by    TEXT
);
CREATE INDEX IF NOT EXISTS person_keys_person ON person_keys(person_id);
-- Each touch of a person's key that an operation needed (see person_keys): the statement it
-- signed, kept verbatim, and what the browser returned, as hexadecimal, with a copy of the key that
-- signed. About a run (`item_id`), it is journaled with the run, so the run's proof carries it.
CREATE TABLE IF NOT EXISTS step_ups (
    id                 TEXT PRIMARY KEY,
    op                 TEXT NOT NULL,
    statement          TEXT NOT NULL,
    key_id             TEXT NOT NULL,
    person_id          TEXT NOT NULL,
    person_name        TEXT NOT NULL,
    credential_id      TEXT NOT NULL,
    fingerprint        TEXT NOT NULL,
    alg                INTEGER NOT NULL,
    public_key         TEXT NOT NULL,
    authenticator_data TEXT NOT NULL,
    client_data        TEXT NOT NULL,
    signature          TEXT NOT NULL,
    origin             TEXT NOT NULL,
    user_verified      INTEGER NOT NULL,
    item_id            TEXT,
    at                 TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS step_ups_item ON step_ups(item_id);
-- Whether the changes only a person may make need a touch of a person's key (see person_keys):
-- `off`, `bypass` (bypass, its settings and the people who approve) or `all` (every such change).
-- One row; none: off.
CREATE TABLE IF NOT EXISTS person_key_policy (
    id     TEXT PRIMARY KEY CHECK (id = 'workspace'),
    policy TEXT NOT NULL CHECK (policy IN ('off', 'bypass', 'all')),
    actor  TEXT NOT NULL DEFAULT '',
    at     TEXT NOT NULL
);
-- One-time recovery codes of a person, for a lost key: only their SHA-256 is kept. A code is used
-- once; making new ones revokes the person's unused ones.
CREATE TABLE IF NOT EXISTS person_recovery (
    id           TEXT PRIMARY KEY,
    person_id    TEXT NOT NULL,
    person_name  TEXT NOT NULL,
    code_sha256  TEXT NOT NULL UNIQUE,
    created_at   TEXT NOT NULL,
    used_at      TEXT,
    revoked_at   TEXT
);
"#;

/// What `workspace.json` says a store is. A data directory without it, or with another format or
/// version, is refused and left as it is.
pub const STORE_FORMAT: &str = "tracegate-workspace";
pub const STORE_VERSION: u32 = 1;
/// The file beside the database that names the store's format.
pub const MARKER_FILE: &str = "workspace.json";
/// The file whose lock says which process owns the store.
pub const LOCK_FILE: &str = "owner.lock";
/// SQLite `application_id` of a Tracegate workspace database ("TGW1").
const APPLICATION_ID: i32 = 0x5447_5731;

/// Another process owns this data directory: only one Tracegate runs a workspace at a time.
#[derive(Debug, thiserror::Error)]
#[error("another Tracegate already runs the workspace in {}", .0.display())]
pub struct StoreBusy(pub PathBuf);

/// The data directory holds something this version does not read. Nothing in it was changed.
#[derive(Debug, thiserror::Error)]
#[error("{} {reason}. Nothing in it was changed; choose another data directory.", dir.display())]
pub struct StoreIncompatible {
    pub dir: PathBuf,
    pub reason: String,
}

#[derive(serde::Deserialize, Serialize)]
struct Marker {
    format: String,
    version: u32,
    workspace_id: String,
    created_at: String,
}

pub struct App {
    pub db: Mutex<Connection>,
    pub data_dir: PathBuf,
    /// The bytes of documents and evidence (`blobs/` of the workspace).
    pub blobs: std::sync::Arc<dyn crate::blobstore::BlobStore>,
    /// Folders whose files may be cited as `file://` evidence: Tracegate reads such a file itself,
    /// keeps a copy and checks its SHA-256 (an approved local resolver). Nothing else is fetched.
    pub evidence_roots: std::sync::RwLock<Vec<PathBuf>>,
    /// Held while a backup copies content: collection waits rather than remove what it copies.
    pub backup: Mutex<()>,
    /// The store last rebuilt for a report as of an earlier moment, with that moment: the store of
    /// a moment past does not change, so the next report of that moment is made on it again.
    pub(crate) as_of_store: Mutex<Option<(String, Connection)>>,
    /// The workspace this store holds.
    pub workspace_id: String,
    /// How long a message nobody waits for is kept when its sender does not say (seconds).
    /// Zero, the default: it is not kept.
    pub message_ttl: f64,
    /// Set for throwaway stores: the data directory is deleted when the store is dropped.
    temporary: bool,
    /// Held for as long as the store is open: no other process can open it meanwhile.
    _lock: Option<std::fs::File>,
    /// Rows changed in this store since it was opened, but for the bookkeeping of sharing and of
    /// workers: automatic sharing builds a revision only when this moved (see `publish::send`).
    pub changes: std::sync::Arc<std::sync::atomic::AtomicU64>,
    /// By project, `changes` when automatic sharing last looked at it.
    pub(crate) auto_seen: Mutex<std::collections::HashMap<String, u64>>,
    /// Passkey ceremonies under way (see `person_keys`), by nonce: each is used once, soon.
    pub(crate) ceremonies: Mutex<std::collections::HashMap<String, crate::person_keys::Ceremony>>,
    /// The origin of the desktop's pages (`http://localhost:<port>`): the only page a touch is
    /// taken from. Unset, no touch is taken.
    pub(crate) web_origin: std::sync::RwLock<Option<String>>,
}

impl Drop for App {
    fn drop(&mut self) {
        if self.temporary {
            let _ = std::fs::remove_dir_all(&self.data_dir);
        }
    }
}

/// Files that may be in a directory that holds no store yet.
fn is_bookkeeping(name: &std::ffi::OsStr) -> bool {
    name == LOCK_FILE || name == "owner.json"
}

fn read_marker(dir: &Path) -> anyhow::Result<Option<Marker>> {
    let path = dir.join(MARKER_FILE);
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.into()),
    };
    let incompatible = |reason: String| StoreIncompatible { dir: dir.to_path_buf(), reason };
    let marker: Marker =
        serde_json::from_str(&text).map_err(|e| incompatible(format!("has a {MARKER_FILE} that cannot be read ({e})")))?;
    if marker.format != STORE_FORMAT {
        return Err(incompatible(format!("holds a '{}', not a Tracegate workspace", marker.format)).into());
    }
    if marker.version != STORE_VERSION {
        return Err(incompatible(format!(
            "holds a workspace of store version {}, and this Tracegate reads version {STORE_VERSION} only",
            marker.version
        ))
        .into());
    }
    Ok(Some(marker))
}

/// Refuses a directory that holds anything but a workspace: notably the store of an earlier
/// Tracegate, which is neither read nor changed.
fn refuse_foreign(dir: &Path) -> anyhow::Result<()> {
    if dir.join(MARKER_FILE).exists() {
        return Ok(());
    }
    let incompatible = |reason: &str| StoreIncompatible { dir: dir.to_path_buf(), reason: reason.into() };
    if dir.join("tracegate.db").exists() {
        return Err(
            incompatible("holds the store of an earlier Tracegate (0.2 or before), which this version does not read").into()
        );
    }
    if std::fs::read_dir(dir)?.flatten().any(|e| !is_bookkeeping(&e.file_name())) {
        return Err(incompatible("is not empty and holds no Tracegate workspace").into());
    }
    Ok(())
}

/// Writes a file so that a reader sees either nothing or all of it.
fn write_atomically(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    let temporary = path.with_extension("tmp");
    // Flushed through the handle that wrote it: Windows refuses to flush a file opened to read.
    let mut file = std::fs::File::create(&temporary)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    drop(file);
    std::fs::rename(&temporary, path)
}

impl App {
    /// Opens the workspace in `data_dir`, creating it when the directory is missing or empty.
    /// The calling process owns it until the `App` is dropped: opening it again meanwhile, here
    /// or in any other process, fails with [`StoreBusy`]. A directory that holds anything else
    /// fails with [`StoreIncompatible`] and is left untouched.
    pub fn open(data_dir: &Path) -> anyhow::Result<App> {
        std::fs::create_dir_all(data_dir)?;
        refuse_foreign(data_dir)?;
        let lock = std::fs::OpenOptions::new().create(true).truncate(false).write(true).open(data_dir.join(LOCK_FILE))?;
        match lock.try_lock() {
            Ok(()) => {}
            Err(std::fs::TryLockError::WouldBlock) => return Err(StoreBusy(data_dir.to_path_buf()).into()),
            Err(std::fs::TryLockError::Error(e)) => return Err(e.into()),
        }
        // Owned now: look again, another process may have created the workspace meanwhile.
        refuse_foreign(data_dir)?;
        let marker = match read_marker(data_dir)? {
            Some(marker) => marker,
            None => {
                let marker =
                    Marker { format: STORE_FORMAT.into(), version: STORE_VERSION, workspace_id: new_id("ws"), created_at: now() };
                write_atomically(&data_dir.join(MARKER_FILE), serde_json::to_string_pretty(&marker)?.as_bytes())?;
                marker
            }
        };
        std::fs::create_dir_all(data_dir.join("blobs"))?;
        let conn = Connection::open(data_dir.join("tracegate.db"))?;
        let application_id: i32 = conn.pragma_query_value(None, "application_id", |r| r.get(0))?;
        if application_id != 0 && application_id != APPLICATION_ID {
            return Err(StoreIncompatible {
                dir: data_dir.to_path_buf(),
                reason: "has a database that is not a Tracegate workspace".into(),
            }
            .into());
        }
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.busy_timeout(std::time::Duration::from_secs(10))?;
        let app = Self::init(conn, data_dir.to_path_buf(), &marker.workspace_id, false, Some(lock))?;
        app.recover_after_restart()?;
        app.sync_waits()?;
        crate::ops::storage::migrate_flat_blobs(&app)?;
        Ok(app)
    }

    /// Throwaway store for tests: in-memory database, blobs in a fresh temp directory.
    pub fn temporary() -> anyhow::Result<App> {
        let dir = std::env::temp_dir().join(format!("tracegate-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(dir.join("blobs"))?;
        Self::init(Connection::open_in_memory()?, dir, &new_id("ws"), true, None)
    }

    fn init(
        mut conn: Connection,
        data_dir: PathBuf,
        workspace_id: &str,
        temporary: bool,
        lock: Option<std::fs::File>,
    ) -> anyhow::Result<App> {
        conn.pragma_update(None, "foreign_keys", "ON")?;
        conn.pragma_update(None, "application_id", APPLICATION_ID)?;
        conn.pragma_update(None, "user_version", STORE_VERSION)?;
        create_schema(&conn)?;
        let stored: Option<String> = conn.query_row("SELECT id FROM workspace", [], |r| r.get(0)).optional()?;
        match stored {
            Some(id) if id != workspace_id => {
                return Err(StoreIncompatible {
                    dir: data_dir,
                    reason: format!("has a database of workspace {id}, but its {MARKER_FILE} names {workspace_id}"),
                }
                .into());
            }
            Some(_) => {}
            None => {
                // A new workspace starts with one project, which new processes go to unless told otherwise.
                let (project, at) = (new_id("prj"), now());
                conn.execute(
                    "INSERT INTO projects (id, name, created_at, updated_at) VALUES (?1, 'First project', ?2, ?2)",
                    params![project, at],
                )?;
                conn.execute(
                    "INSERT INTO workspace (id, name, default_project_id, created_at) VALUES (?1, 'Workspace', ?2, ?3)",
                    params![workspace_id, project, at],
                )?;
            }
        }
        // Every change from here on is journaled; what the store held before is recorded once.
        crate::journal::install(&conn)?;
        crate::journal::drain(&conn)?;
        let blobs = std::sync::Arc::new(crate::blobstore::LocalBlobStore::new(&data_dir.join("blobs"))?);
        let changes = std::sync::Arc::new(std::sync::atomic::AtomicU64::new(0));
        {
            let changes = changes.clone();
            conn.update_hook(Some(move |_: rusqlite::hooks::Action, _: &str, table: &str, _: i64| {
                if !matches!(
                    table,
                    "sharing"
                        | "publications"
                        | "publication_objects"
                        | "share_requests"
                        | "share_reviews"
                        | "workers"
                        | "workspace"
                        | "blobs"
                ) {
                    changes.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                }
            }))?;
        }
        Ok(App {
            db: Mutex::new(conn),
            data_dir,
            blobs,
            evidence_roots: Default::default(),
            backup: Mutex::new(()),
            as_of_store: Mutex::new(None),
            workspace_id: workspace_id.to_string(),
            message_ttl: 0.0,
            temporary,
            _lock: lock,
            changes,
            auto_seen: Mutex::new(Default::default()),
            ceremonies: Mutex::new(Default::default()),
            web_origin: Default::default(),
        })
    }

    /// The store was owned by a process that is gone (it stopped, or crashed): nothing of its
    /// runs any more, so the commands it was running are lost now rather than when their lease
    /// runs out. The engine's next tick handles them as it handles any lost attempt: ordinary
    /// commands are queued again, protected ones wait for someone to reconcile them.
    fn recover_after_restart(&self) -> anyhow::Result<()> {
        let conn = self.db.lock().map_err(|_| anyhow::anyhow!("database lock poisoned"))?;
        let n = conn.execute(
            "UPDATE jobs SET lease_until = '1970-01-01T00:00:00.000Z' WHERE status = 'running' AND kind = 'command'",
            [],
        )?;
        if n > 0 {
            tracing::info!("{n} command(s) were running when Tracegate last stopped; they are handled as lost");
        }
        Ok(())
    }
}

/// The tables of a store, with the columns added since stores were first made: run on every store
/// opened, and on the stores a report as of an earlier moment is rebuilt in.
pub(crate) fn create_schema(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute_batch(SCHEMA)?;
    // Stores made before a column was added get it.
    for (table, column, kind) in [
        ("items", "archived_at", "TEXT"),
        ("processes", "archived_at", "TEXT"),
        ("external_requests", "claims", "TEXT NOT NULL DEFAULT '{}'"),
        ("sharing", "max_file_bytes", "INTEGER NOT NULL DEFAULT 10485760"),
        // Whether the project's mandatory steps may be bypassed: unset, `allowed`, `not_allowed`
        // (both overridden by a process or step), or `forbidden` (whatever they say).
        ("projects", "bypass", "TEXT"),
        ("projects", "bypass_approval", "TEXT NOT NULL DEFAULT 'same_person'"),
        // A key added with a recovery code (its person_recovery row) rather than a touch.
        ("person_keys", "recovered_with", "TEXT"),
        // When the command line last reset the keys: a first key may come on the session after it.
        ("person_key_policy", "reset_at", "TEXT"),
        // The touches (step_ups) a bypass was confirmed and decided with, and whether touches were
        // asked for when it was decided (the key policy then).
        ("bypasses", "confirmed_touch", "TEXT"),
        ("bypasses", "decided_touch", "TEXT"),
        ("bypasses", "key_policy", "TEXT"),
        // The artifact a step asked for (an entry of its `asks`) that this document was handed in as.
        ("documents", "ask", "TEXT"),
    ] {
        let has: bool =
            conn.query_row(&format!("SELECT COUNT(*) > 0 FROM pragma_table_info('{table}') WHERE name = ?1"), [column], |r| {
                r.get(0)
            })?;
        if !has {
            conn.execute_batch(&format!("ALTER TABLE {table} ADD COLUMN {column} {kind}"))?;
        }
    }
    conn.execute_batch(
        "CREATE INDEX IF NOT EXISTS visits_scope ON visits(scope_id); CREATE INDEX IF NOT EXISTS items_parent ON items(parent_item_id);
         CREATE INDEX IF NOT EXISTS items_snapshot ON items(snapshot_id);",
    )?;
    Ok(())
}

static CLOCK_OFFSET_MS: std::sync::atomic::AtomicI64 = std::sync::atomic::AtomicI64::new(0);

thread_local! {
    /// The moment a report as of an earlier time is made at, on the thread that makes it.
    static MOMENT: std::cell::Cell<Option<chrono::DateTime<chrono::Utc>>> = const { std::cell::Cell::new(None) };
}

/// The time Tracegate goes by: the system clock, unless a test has moved it on, or a report as of
/// an earlier moment is being made on this thread (then that moment).
pub fn clock() -> chrono::DateTime<chrono::Utc> {
    if let Some(moment) = MOMENT.with(std::cell::Cell::get) {
        return moment;
    }
    chrono::Utc::now() + chrono::Duration::milliseconds(CLOCK_OFFSET_MS.load(std::sync::atomic::Ordering::Relaxed))
}

/// Runs `f` with the clock of this thread stopped at `moment`.
pub fn at_moment<T>(moment: chrono::DateTime<chrono::Utc>, f: impl FnOnce() -> T) -> T {
    struct Restore(Option<chrono::DateTime<chrono::Utc>>);
    impl Drop for Restore {
        fn drop(&mut self) {
            MOMENT.with(|m| m.set(self.0));
        }
    }
    let _restore = Restore(MOMENT.with(|m| m.replace(Some(moment))));
    f()
}

/// Moves the clock of this process on by `seconds`, for tests of what happens after a long wait.
/// It affects every store the process has open: use it only from a test binary with a single test.
#[doc(hidden)]
pub fn advance_clock_for_tests(seconds: f64) {
    CLOCK_OFFSET_MS.fetch_add((seconds * 1000.0) as i64, std::sync::atomic::Ordering::Relaxed);
}

pub fn now() -> String {
    clock().to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

pub fn new_id(prefix: &str) -> String {
    let hex = uuid::Uuid::new_v4().simple().to_string();
    format!("{prefix}_{}", &hex[..12])
}

pub fn seconds_between(from: &str, to: &str) -> Option<f64> {
    let a = chrono::DateTime::parse_from_rfc3339(from).ok()?;
    let b = chrono::DateTime::parse_from_rfc3339(to).ok()?;
    Some((b - a).num_milliseconds() as f64 / 1000.0)
}

// ---------------------------------------------------------------- processes

#[derive(Debug, Clone, Serialize)]
pub struct Process {
    pub id: String,
    /// `process` or `template`.
    pub kind: String,
    pub name: String,
    pub description: String,
    pub version: i64,
    /// The template or process this one was copied from.
    pub source_id: Option<String>,
    pub created_at: String,
    pub updated_at: String,
    pub graph: Graph,
    /// Items this process creates by itself (timer, message, signal and condition starts) run on a
    /// snapshot of its definitions taken when they are created. Items created by a call can ask for it.
    pub pin_items: bool,
    /// The project the process belongs to; `None` for a template (the workspace's library).
    pub project_id: Option<String>,
    /// Put away instead of deleted, because evidence refers to its items.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub archived_at: Option<String>,
}

const PROCESS_COLS: &str =
    "id, kind, name, description, version, source_id, created_at, updated_at, graph, pin_items, project_id, archived_at";

fn process_from_row(r: &Row) -> rusqlite::Result<Process> {
    let graph: String = r.get(8)?;
    Ok(Process {
        id: r.get(0)?,
        kind: r.get(1)?,
        name: r.get(2)?,
        description: r.get(3)?,
        version: r.get(4)?,
        source_id: r.get(5)?,
        created_at: r.get(6)?,
        updated_at: r.get(7)?,
        graph: serde_json::from_str(&graph).unwrap_or_default(),
        pin_items: r.get::<_, i64>(9)? != 0,
        project_id: r.get(10)?,
        archived_at: r.get(11)?,
    })
}

pub fn load_process(tx: &Transaction, id: &str) -> Result<Process> {
    tx.query_row(&format!("SELECT {PROCESS_COLS} FROM processes WHERE id = ?1"), [id], process_from_row)
        .optional()?
        .ok_or_else(|| AppError::not_found("process", id))
}

pub fn list_processes(tx: &Transaction, kind: Option<&str>, project_id: Option<&str>) -> Result<Vec<Process>> {
    let mut stmt = tx.prepare(&format!(
        "SELECT {PROCESS_COLS} FROM processes WHERE (?1 IS NULL OR kind = ?1) AND (?2 IS NULL OR project_id = ?2)
           AND archived_at IS NULL
         ORDER BY name COLLATE NOCASE, created_at"
    ))?;
    let rows = stmt.query_map(params![kind, project_id], process_from_row)?.collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows)
}

pub fn insert_process(tx: &Transaction, p: &Process) -> Result<()> {
    tx.execute(
        "INSERT INTO processes (id, kind, name, description, graph, version, source_id, created_at, updated_at, pin_items, project_id)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
        params![
            p.id,
            p.kind,
            p.name,
            p.description,
            serde_json::to_string(&p.graph)?,
            p.version,
            p.source_id,
            p.created_at,
            p.updated_at,
            p.pin_items,
            p.project_id
        ],
    )?;
    crate::engine::sync_schedules(tx, p)
}

/// Stores name, description and graph, and bumps the version.
pub fn update_process(tx: &Transaction, p: &mut Process) -> Result<()> {
    if p.graph.is_strict() {
        // Open items that follow the process as it is edited would come under rules they were not
        // started with, with no pinned definitions for their receipts to name.
        let loose: i64 = tx.query_row(
            "SELECT COUNT(*) FROM items WHERE process_id = ?1 AND status != 'completed' AND snapshot_id IS NULL AND archived_at IS NULL",
            [&p.id],
            |r| r.get(0),
        )?;
        if loose > 0 {
            return Err(AppError::conflict(format!(
                "'{}' would become strict (it has mandatory actions), but {loose} open item(s) follow it unpinned; finish or delete them first, or make the mandatory actions part of a new process",
                p.name
            )));
        }
    }
    p.version += 1;
    p.updated_at = now();
    tx.execute(
        "UPDATE processes SET name = ?2, description = ?3, graph = ?4, version = ?5, updated_at = ?6, pin_items = ?7 WHERE id = ?1",
        params![p.id, p.name, p.description, serde_json::to_string(&p.graph)?, p.version, p.updated_at, p.pin_items],
    )?;
    crate::engine::sync_schedules(tx, p)
}

// -------------------------------------------------------------------- items

#[derive(Debug, Clone, Serialize)]
pub struct Item {
    pub id: String,
    pub process_id: String,
    pub name: String,
    pub description: String,
    /// Free-form pointer to the tracked thing, e.g. a repository URL.
    pub external_ref: String,
    pub metadata: Value,
    /// What the process knows about the item: inputs given when it was registered, results of
    /// the commands that ran (under the node's id) and values people set. Gate conditions read them.
    pub variables: Value,
    /// `not_started`, `in_progress` or `completed`.
    pub status: String,
    pub created_at: String,
    pub started_at: Option<String>,
    pub completed_at: Option<String>,
    pub updated_at: String,
    /// Set when a call activity of another item sent this item through its process.
    pub parent_item_id: Option<String>,
    pub parent_visit_id: Option<String>,
    /// Empty when the item ended by reaching its end. `cancelled`: the state that called it was
    /// interrupted. `error:<code>`: it ended in an error end event nothing caught.
    pub outcome: String,
    /// The snapshot of definitions this item runs on; `None`: the live definitions.
    pub snapshot_id: Option<String>,
    /// The campaign this run is part of, if any.
    pub campaign_id: Option<String>,
    /// Put away instead of deleted, because evidence refers to it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub archived_at: Option<String>,
}

const ITEM_COLS: &str = "id, process_id, name, description, external_ref, metadata, status, created_at, started_at, completed_at, updated_at, variables, \
     parent_item_id, parent_visit_id, outcome, snapshot_id, campaign_id, archived_at";

fn item_from_row(r: &Row) -> rusqlite::Result<Item> {
    let metadata: String = r.get(5)?;
    Ok(Item {
        id: r.get(0)?,
        process_id: r.get(1)?,
        name: r.get(2)?,
        description: r.get(3)?,
        external_ref: r.get(4)?,
        metadata: serde_json::from_str(&metadata).unwrap_or(Value::Null),
        status: r.get(6)?,
        created_at: r.get(7)?,
        started_at: r.get(8)?,
        completed_at: r.get(9)?,
        updated_at: r.get(10)?,
        variables: serde_json::from_str::<Value>(&r.get::<_, String>(11)?)
            .ok()
            .filter(Value::is_object)
            .unwrap_or_else(|| Value::Object(Default::default())),
        parent_item_id: r.get(12)?,
        parent_visit_id: r.get(13)?,
        outcome: r.get(14)?,
        snapshot_id: r.get(15)?,
        campaign_id: r.get(16)?,
        archived_at: r.get(17)?,
    })
}

impl Item {
    pub fn vars(&self) -> &serde_json::Map<String, Value> {
        static EMPTY: std::sync::OnceLock<serde_json::Map<String, Value>> = std::sync::OnceLock::new();
        self.variables.as_object().unwrap_or_else(|| EMPTY.get_or_init(Default::default))
    }
    pub fn vars_mut(&mut self) -> &mut serde_json::Map<String, Value> {
        if !self.variables.is_object() {
            self.variables = Value::Object(Default::default());
        }
        self.variables.as_object_mut().expect("just made an object")
    }
}

pub fn save_variables(tx: &Transaction, item: &Item) -> Result<()> {
    tx.execute("UPDATE items SET variables = ?2 WHERE id = ?1", params![item.id, item.variables.to_string()])?;
    Ok(())
}

pub fn load_item(tx: &Transaction, id: &str) -> Result<Item> {
    tx.query_row(&format!("SELECT {ITEM_COLS} FROM items WHERE id = ?1"), [id], item_from_row)
        .optional()?
        .ok_or_else(|| AppError::not_found("item", id))
}

/// The items of a process (or all), archived ones left out.
pub fn list_items(tx: &Transaction, process_id: Option<&str>, status: Option<&str>) -> Result<Vec<Item>> {
    list_items_archived(tx, process_id, status, false)
}

/// The items of a process (or all); with `archived`, those put away too.
pub fn list_items_archived(
    tx: &Transaction,
    process_id: Option<&str>,
    status: Option<&str>,
    archived: bool,
) -> Result<Vec<Item>> {
    let mut stmt = tx.prepare(&format!(
        "SELECT {ITEM_COLS} FROM items WHERE (?1 IS NULL OR process_id = ?1) AND (?2 IS NULL OR status = ?2)
           AND (?3 OR archived_at IS NULL)
         ORDER BY name COLLATE NOCASE, created_at"
    ))?;
    let rows = stmt.query_map(params![process_id, status, archived], item_from_row)?.collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows)
}

// ------------------------------------------------------------------- visits

/// One stay of an item in one state. `pending` waits for a manual start,
/// `waiting` waits at a parallel join, `active` is the current state, `closed` is history.
#[derive(Debug, Clone, Serialize)]
pub struct Visit {
    pub id: String,
    pub item_id: String,
    pub seq: i64,
    pub node_id: String,
    pub node_name: String,
    pub node_kind: String,
    /// The edge the item arrived through.
    pub via_edge_id: Option<String>,
    pub from_visit_id: Option<String>,
    pub status: String,
    pub entered_at: String,
    pub started_at: Option<String>,
    pub closed_at: Option<String>,
    /// `automatic` or `manual`.
    pub started_by: Option<String>,
    pub start_actor: String,
    pub close_actor: String,
    /// Ids of the edges taken when the state closed.
    pub outcome: Vec<String>,
    pub outcome_label: String,
    pub duration_seconds: Option<f64>,
    /// The state this one runs inside: a sub-process, a multi-instance action or a compensation.
    pub scope_id: Option<String>,
    /// Engine notes: `scope` (this state holds inner states: sub, multi, loop, compensation),
    /// `instance` (one run of a multi-instance or loop: index, total, element), `ended`
    /// (interrupted, terminated), `problem`, `child_item`, `result`, `compensated`.
    pub meta: Value,
}

impl Visit {
    pub fn meta_str(&self, key: &str) -> &str {
        self.meta.get(key).and_then(Value::as_str).unwrap_or_default()
    }
    /// A state that only holds inner states: a running sub-process, multi-instance or loop
    /// action, or a compensation in progress. It is not itself "where the item is".
    pub fn holds_inner(&self) -> bool {
        !self.meta_str("scope").is_empty()
    }
    pub fn is_instance(&self) -> bool {
        self.meta.get("instance").is_some_and(Value::is_object)
    }
}

pub fn save_meta(tx: &Transaction, visit: &Visit) -> Result<()> {
    tx.execute("UPDATE visits SET meta = ?2 WHERE id = ?1", params![visit.id, visit.meta.to_string()])?;
    Ok(())
}

/// States that are not closed, in the order they were entered.
pub fn open_visits(tx: &Transaction, item_id: &str) -> Result<Vec<Visit>> {
    let mut stmt =
        tx.prepare(&format!("SELECT {VISIT_COLS} FROM visits WHERE item_id = ?1 AND status != 'closed' ORDER BY seq"))?;
    let rows = stmt.query_map([item_id], visit_from_row)?.collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows)
}

const VISIT_COLS: &str = "id, item_id, seq, node_id, node_name, node_kind, via_edge_id, from_visit_id, status, \
     entered_at, started_at, closed_at, started_by, start_actor, close_actor, outcome, outcome_label, scope_id, meta";

fn visit_from_row(r: &Row) -> rusqlite::Result<Visit> {
    let outcome: String = r.get(15)?;
    let started_at: Option<String> = r.get(10)?;
    let closed_at: Option<String> = r.get(11)?;
    let duration_seconds = match (&started_at, &closed_at) {
        (Some(a), Some(b)) => seconds_between(a, b),
        _ => None,
    };
    Ok(Visit {
        id: r.get(0)?,
        item_id: r.get(1)?,
        seq: r.get(2)?,
        node_id: r.get(3)?,
        node_name: r.get(4)?,
        node_kind: r.get(5)?,
        via_edge_id: r.get(6)?,
        from_visit_id: r.get(7)?,
        status: r.get(8)?,
        entered_at: r.get(9)?,
        started_at,
        closed_at,
        started_by: r.get(12)?,
        start_actor: r.get(13)?,
        close_actor: r.get(14)?,
        outcome: serde_json::from_str(&outcome).unwrap_or_default(),
        outcome_label: r.get(16)?,
        duration_seconds,
        scope_id: r.get(17)?,
        meta: serde_json::from_str::<Value>(&r.get::<_, String>(18)?)
            .ok()
            .filter(Value::is_object)
            .unwrap_or_else(|| Value::Object(Default::default())),
    })
}

pub fn item_visits(tx: &Transaction, item_id: &str) -> Result<Vec<Visit>> {
    let mut stmt = tx.prepare(&format!("SELECT {VISIT_COLS} FROM visits WHERE item_id = ?1 ORDER BY seq"))?;
    let rows = stmt.query_map([item_id], visit_from_row)?.collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows)
}

/// The visits of an item directly inside one scope (`None`: the top level), in order, after
/// `after_seq`, at most `limit`; and how many visits each holds directly.
pub fn item_visits_in(
    tx: &Transaction,
    item_id: &str,
    scope_id: Option<&str>,
    after_seq: i64,
    limit: usize,
) -> Result<Vec<(Visit, i64)>> {
    let mut stmt = tx.prepare(&format!(
        "SELECT {VISIT_COLS}, (SELECT COUNT(*) FROM visits i WHERE i.scope_id = visits.id) FROM visits
          WHERE item_id = ?1 AND scope_id IS ?2 AND seq > ?3 ORDER BY seq LIMIT ?4"
    ))?;
    let rows = stmt
        .query_map(params![item_id, scope_id, after_seq, limit as i64], |r| Ok((visit_from_row(r)?, r.get::<_, i64>(19)?)))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows)
}

pub fn load_visit(tx: &Transaction, id: &str) -> Result<Visit> {
    tx.query_row(&format!("SELECT {VISIT_COLS} FROM visits WHERE id = ?1"), [id], visit_from_row)
        .optional()?
        .ok_or_else(|| AppError::not_found("state (visit)", id))
}

// --------------------------------------------------------------------- jobs

/// One piece of work for one state: a command a worker runs, or a timer.
#[derive(Debug, Clone, Serialize)]
pub struct Job {
    pub id: String,
    pub item_id: String,
    pub process_id: String,
    pub visit_id: String,
    pub node_id: String,
    pub node_name: String,
    /// `command` (run by a worker) or `timer` (fired by the engine when due).
    pub kind: String,
    pub pool: String,
    /// What is run, with `${...}` already filled in: command, dir, env, timeout_seconds, allow_failure.
    pub spec: Value,
    /// `queued`, `running`, `succeeded`, `failed` (a person has to look) or `cancelled`.
    pub status: String,
    /// How many times this action has run for the item, this one included.
    pub run: i64,
    /// Attempts started for this run.
    pub attempt: i64,
    pub max_attempts: i64,
    pub worker: Option<String>,
    /// A running job whose worker stops reporting is given to another worker after this time.
    pub lease_until: Option<String>,
    /// Timers: when it fires.
    pub due_at: Option<String>,
    pub created_at: String,
    pub started_at: Option<String>,
    pub finished_at: Option<String>,
    pub exit_code: Option<i64>,
    pub error: String,
    /// What the command wrote to `$TG_OUTPUT`.
    pub output: Value,
    /// The captured output of the last attempt, attached to the state as a document.
    pub log_document_id: Option<String>,
    /// The logical action: the same across retries of this job, new for a new visit. Commands may
    /// deduplicate on it (`$TG_OPERATION_ID`). Empty for jobs queued by an earlier version.
    pub operation_id: String,
    /// The attempt running now or last.
    pub attempt_id: Option<String>,
    /// Protected jobs: the SHA-256 of the command and the variables it was queued with.
    pub fingerprint: Option<String>,
    /// What a worker must support to be given the job.
    pub requires: Vec<String>,
    /// Protected jobs: `unresolved` when their outcome is in doubt, then what a person decided:
    /// `confirmed`, `retry_authorized` or `blocked`. Empty otherwise.
    pub recovery: String,
    pub recovery_reason: String,
    /// The outcome of the result contract the job ended with.
    pub outcome: String,
}

pub const JOB_COLS: &str = "id, item_id, process_id, visit_id, node_id, node_name, kind, pool, spec, status, run, attempt, \
     max_attempts, worker, lease_until, due_at, created_at, started_at, finished_at, exit_code, error, output, log_document_id, \
     operation_id, attempt_id, fingerprint, requires, recovery, recovery_reason, outcome";

pub fn job_from_row(r: &Row) -> rusqlite::Result<Job> {
    let json = |i: usize| -> rusqlite::Result<Value> { Ok(serde_json::from_str(&r.get::<_, String>(i)?).unwrap_or(Value::Null)) };
    Ok(Job {
        id: r.get(0)?,
        item_id: r.get(1)?,
        process_id: r.get(2)?,
        visit_id: r.get(3)?,
        node_id: r.get(4)?,
        node_name: r.get(5)?,
        kind: r.get(6)?,
        pool: r.get(7)?,
        spec: json(8)?,
        status: r.get(9)?,
        run: r.get(10)?,
        attempt: r.get(11)?,
        max_attempts: r.get(12)?,
        worker: r.get(13)?,
        lease_until: r.get(14)?,
        due_at: r.get(15)?,
        created_at: r.get(16)?,
        started_at: r.get(17)?,
        finished_at: r.get(18)?,
        exit_code: r.get(19)?,
        error: r.get(20)?,
        output: json(21)?,
        log_document_id: r.get(22)?,
        operation_id: r.get::<_, Option<String>>(23)?.unwrap_or_default(),
        attempt_id: r.get(24)?,
        fingerprint: r.get(25)?,
        requires: serde_json::from_str(&r.get::<_, String>(26)?).unwrap_or_default(),
        recovery: r.get(27)?,
        recovery_reason: r.get(28)?,
        outcome: r.get(29)?,
    })
}

impl Job {
    pub fn protected(&self) -> bool {
        self.spec["protected"] == serde_json::json!(true)
    }
    /// The result contract the job was queued with.
    pub fn contract(&self) -> Option<crate::model::ResultContract> {
        self.spec.get("result").filter(|r| r.is_object()).and_then(|r| serde_json::from_value(r.clone()).ok())
    }
}

pub fn load_job(tx: &Transaction, id: &str) -> Result<Job> {
    tx.query_row(&format!("SELECT {JOB_COLS} FROM jobs WHERE id = ?1"), [id], job_from_row)
        .optional()?
        .ok_or_else(|| AppError::not_found("job", id))
}

/// Jobs matching a `WHERE` clause over one text parameter, oldest first.
pub fn jobs_where(tx: &Transaction, clause: &str, param: &str) -> Result<Vec<Job>> {
    let mut stmt = tx.prepare(&format!("SELECT {JOB_COLS} FROM jobs WHERE {clause} ORDER BY created_at, rowid"))?;
    let rows = stmt.query_map([param], job_from_row)?.collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows)
}

/// A worker that has not asked for work for this long counts as offline.
pub const WORKER_ONLINE_SECONDS: f64 = 30.0;

/// The pools served by each worker that is online.
pub fn online_worker_pools(tx: &Transaction) -> Result<Vec<Vec<String>>> {
    let mut stmt = tx.prepare("SELECT pools FROM workers WHERE last_seen_at >= ?1")?;
    let rows =
        stmt.query_map([after(-WORKER_ONLINE_SECONDS)], |r| r.get::<_, String>(0))?.collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows.iter().map(|p| serde_json::from_str(p).unwrap_or_default()).collect())
}

/// A timestamp `seconds` from now, in the same format as `now()`.
pub fn after(seconds: f64) -> String {
    (clock() + chrono::Duration::milliseconds((seconds * 1000.0) as i64)).to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

// ---------------------------------------------------------------- decisions

/// The model of the stored DMN file with that namespace. The one imported last wins.
pub fn decision_model_in(tx: &Transaction, namespace: &str) -> Result<Option<Value>> {
    let found: Option<String> = tx
        .query_row(
            "SELECT model FROM decisions WHERE json_extract(model, '$.namespace') = ?1 ORDER BY updated_at DESC, rowid DESC LIMIT 1",
            [namespace],
            |r| r.get(0),
        )
        .optional()?;
    Ok(match found {
        Some(model) => Some(serde_json::from_str(&model)?),
        None => None,
    })
}

/// A stored model with the stored files it imports attached, and those they import: what
/// `crate::dmn::evaluate` needs to follow the imports. It is put together when asked, so the
/// files may be imported in any order and a newer version of one is the one used.
pub fn linked_decision(tx: &Transaction, model: &Value) -> Value {
    crate::dmn::link(model, &|namespace| decision_model_in(tx, namespace).ok().flatten())
}

/// The stored DMN model that holds the decision `reference` (its id, or else its name): the
/// model's id and what was read from the file, with the files it imports (`linked_decision`).
/// The one imported last wins.
pub fn find_decision(tx: &Transaction, reference: &str) -> Result<Option<(String, Value)>> {
    let found: Option<(String, String)> = tx
        .query_row(
            "SELECT d.id, d.model FROM decisions d, json_each(d.decisions) e
             WHERE json_extract(e.value, '$.id') = ?1 OR json_extract(e.value, '$.name') = ?1
             ORDER BY (json_extract(e.value, '$.id') = ?1) DESC, d.updated_at DESC LIMIT 1",
            [reference],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    Ok(match found {
        Some((id, model)) => Some((id, linked_decision(tx, &serde_json::from_str(&model)?))),
        None => None,
    })
}

// ------------------------------------------------------------ subscriptions

/// One thing an item waits to hear.
#[derive(Debug, Clone, Serialize)]
pub struct Subscription {
    pub id: String,
    pub item_id: String,
    pub process_id: String,
    /// The open state that is waiting.
    pub visit_id: String,
    /// The event that catches it: the state's own node, a boundary event on it, or an event after an event-based gate.
    pub node_id: String,
    pub node_name: String,
    /// `message` or `signal`.
    pub kind: String,
    pub name: String,
    /// Messages: the correlation key this state expects. Empty accepts any message of that name.
    pub key: String,
    /// `open`, `fired` or `cancelled`.
    pub status: String,
    pub created_at: String,
    pub closed_at: Option<String>,
}

pub const SUBSCRIPTION_COLS: &str =
    "id, item_id, process_id, visit_id, node_id, node_name, kind, name, key, status, created_at, closed_at";

pub fn subscription_from_row(r: &Row) -> rusqlite::Result<Subscription> {
    Ok(Subscription {
        id: r.get(0)?,
        item_id: r.get(1)?,
        process_id: r.get(2)?,
        visit_id: r.get(3)?,
        node_id: r.get(4)?,
        node_name: r.get(5)?,
        kind: r.get(6)?,
        name: r.get(7)?,
        key: r.get(8)?,
        status: r.get(9)?,
        created_at: r.get(10)?,
        closed_at: r.get(11)?,
    })
}

/// Subscriptions matching a `WHERE` clause over text parameters, oldest first.
pub fn subscriptions_where(tx: &Transaction, clause: &str, values: &[&str]) -> Result<Vec<Subscription>> {
    let mut stmt =
        tx.prepare(&format!("SELECT {SUBSCRIPTION_COLS} FROM subscriptions WHERE {clause} ORDER BY created_at, rowid"))?;
    let rows =
        stmt.query_map(rusqlite::params_from_iter(values), subscription_from_row)?.collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows)
}

// ------------------------------------------------------ notes and documents

#[derive(Debug, Clone, Serialize)]
pub struct Note {
    pub id: String,
    /// `process`: guidance on the definition, shown for every item. `item`: about one item.
    pub scope: String,
    pub process_id: String,
    pub item_id: Option<String>,
    pub node_id: Option<String>,
    pub visit_id: Option<String>,
    pub body: String,
    pub author: String,
    pub created_at: String,
    pub updated_at: String,
}

pub const NOTE_COLS: &str = "id, scope, process_id, item_id, node_id, visit_id, body, author, created_at, updated_at";

pub fn note_from_row(r: &Row) -> rusqlite::Result<Note> {
    Ok(Note {
        id: r.get(0)?,
        scope: r.get(1)?,
        process_id: r.get(2)?,
        item_id: r.get(3)?,
        node_id: r.get(4)?,
        visit_id: r.get(5)?,
        body: r.get(6)?,
        author: r.get(7)?,
        created_at: r.get(8)?,
        updated_at: r.get(9)?,
    })
}

#[derive(Debug, Clone, Serialize)]
pub struct Document {
    pub id: String,
    pub scope: String,
    pub process_id: String,
    pub item_id: Option<String>,
    pub node_id: Option<String>,
    pub visit_id: Option<String>,
    pub name: String,
    pub description: String,
    /// `file` (content stored by Tracegate) or `link` (a URL).
    pub kind: String,
    pub url: Option<String>,
    pub media_type: Option<String>,
    pub size: Option<i64>,
    pub sha256: Option<String>,
    pub author: String,
    pub created_at: String,
    /// Uploaded by a worker for one attempt of a job.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub job_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub attempt_id: Option<String>,
    /// Handed in as this artifact, which its step asked for (an entry of the step's `asks`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ask: Option<String>,
}

pub const DOCUMENT_COLS: &str = "id, scope, process_id, item_id, node_id, visit_id, name, description, kind, url, \
     media_type, size, sha256, author, created_at, job_id, attempt_id, ask";

pub fn document_from_row(r: &Row) -> rusqlite::Result<Document> {
    Ok(Document {
        id: r.get(0)?,
        scope: r.get(1)?,
        process_id: r.get(2)?,
        item_id: r.get(3)?,
        node_id: r.get(4)?,
        visit_id: r.get(5)?,
        name: r.get(6)?,
        description: r.get(7)?,
        kind: r.get(8)?,
        url: r.get(9)?,
        media_type: r.get(10)?,
        size: r.get(11)?,
        sha256: r.get(12)?,
        author: r.get(13)?,
        created_at: r.get(14)?,
        job_id: r.get(15)?,
        attempt_id: r.get(16)?,
        ask: r.get(17)?,
    })
}

pub fn load_document(tx: &Transaction, id: &str) -> Result<Document> {
    tx.query_row(&format!("SELECT {DOCUMENT_COLS} FROM documents WHERE id = ?1"), [id], document_from_row)
        .optional()?
        .ok_or_else(|| AppError::not_found("document", id))
}

/// Notes and documents per node: `(node_id, process_notes, process_documents, item_notes, item_documents)`.
/// With `item_id` the item-level counts are for that item; without it they are zero.
pub fn attachment_counts(
    tx: &Transaction,
    process_id: &str,
    item_id: Option<&str>,
) -> Result<std::collections::BTreeMap<String, AttachmentCount>> {
    let mut out: std::collections::BTreeMap<String, AttachmentCount> = Default::default();
    for (table, is_note) in [("notes", true), ("documents", false)] {
        let mut stmt = tx.prepare(&format!(
            "SELECT COALESCE(node_id, ''), scope, COUNT(*) FROM {table}
             WHERE process_id = ?1 AND (scope = 'process' OR item_id = ?2) GROUP BY 1, 2"
        ))?;
        let rows = stmt.query_map(params![process_id, item_id], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, i64>(2)?))
        })?;
        for row in rows {
            let (node, scope, n) = row?;
            let c = out.entry(node).or_default();
            match (is_note, scope.as_str()) {
                (true, "process") => c.process_notes = n,
                (true, _) => c.item_notes = n,
                (false, "process") => c.process_documents = n,
                (false, _) => c.item_documents = n,
            }
        }
    }
    Ok(out)
}

/// Keyed by node id; the empty key holds what is attached to the process or item as a whole.
#[derive(Debug, Clone, Default, Serialize)]
pub struct AttachmentCount {
    pub process_notes: i64,
    pub process_documents: i64,
    pub item_notes: i64,
    pub item_documents: i64,
}

/// The project new processes go to when none is named.
pub fn default_project_id(tx: &Transaction) -> Result<String> {
    Ok(tx.query_row("SELECT default_project_id FROM workspace", [], |r| r.get(0))?)
}

/// The project a new process goes to: the one named, which must be open, or the default one.
pub fn project_for_new_process(tx: &Transaction, project_id: Option<&str>) -> Result<String> {
    let id = match project_id {
        Some(id) => id.to_string(),
        None => default_project_id(tx)?,
    };
    let archived: Option<Option<String>> =
        tx.query_row("SELECT archived_at FROM projects WHERE id = ?1", [&id], |r| r.get(0)).optional()?;
    match archived {
        None => Err(AppError::not_found("project", &id)),
        Some(Some(_)) => Err(AppError::conflict(format!("project '{id}' is archived: nothing new goes into it"))),
        Some(None) => Ok(id),
    }
}
