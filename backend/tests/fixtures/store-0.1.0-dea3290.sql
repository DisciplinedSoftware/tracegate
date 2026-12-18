-- A store written by Tracegate 0.1.0 at commit dea3290, with open work: a manual action, a queued and a
-- running command, two message waits, a call activity with its child item, notes and an imported DMN file.
-- Made by running that binary and dumping its database; tests/migration.rs opens it with the current code.
PRAGMA foreign_keys=OFF;
BEGIN TRANSACTION;
CREATE TABLE processes (
    id          TEXT PRIMARY KEY,
    kind        TEXT NOT NULL CHECK (kind IN ('process', 'template')),
    name        TEXT NOT NULL,
    description TEXT NOT NULL DEFAULT '',
    graph       TEXT NOT NULL,
    version     INTEGER NOT NULL DEFAULT 1,
    source_id   TEXT,
    created_at  TEXT NOT NULL,
    updated_at  TEXT NOT NULL
);
INSERT INTO processes VALUES('prc_b08b7f4f274d','process','Legacy child','','{"nodes":[{"id":"start","kind":"bpmn:startEvent","name":"Start","position":{"x":122.0,"y":122.0}},{"id":"child_task","kind":"bpmn:task","name":"Child task","position":{"x":305.0,"y":105.0}},{"id":"end","kind":"bpmn:endEvent","name":"End","position":{"x":582.0,"y":122.0}}],"edges":[{"id":"e_start_child_task","kind":"bpmn:sequenceFlow","source":"start","target":"child_task","source_handle":"right","target_handle":"left"},{"id":"e_child_task_end","kind":"bpmn:sequenceFlow","source":"child_task","target":"end","source_handle":"right","target_handle":"left"}]}',1,NULL,'2026-12-18T05:48:06.947Z','2026-12-18T05:48:06.947Z');
INSERT INTO processes VALUES('prc_a9b97e571aff','process','Legacy flow','','{"nodes":[{"id":"start","kind":"bpmn:startEvent","name":"Start","position":{"x":122.0,"y":122.0}},{"id":"review","kind":"bpmn:task","name":"Review","position":{"x":305.0,"y":105.0}},{"id":"build","kind":"bpmn:task","name":"Build","position":{"x":535.0,"y":105.0},"run":{"command":"echo built","retries":1}},{"id":"wait","kind":"bpmn:intermediateEvent","name":"Wait for go","position":{"x":812.0,"y":122.0},"data":{"correlation_key":"${item.name}","event_type":"message","message":"go"}},{"id":"call","kind":"bpmn:callActivity","name":"Call child","position":{"x":995.0,"y":105.0},"data":{"called_process":"Legacy child"}},{"id":"end","kind":"bpmn:endEvent","name":"End","position":{"x":1272.0,"y":122.0}}],"edges":[{"id":"e_start_review","kind":"bpmn:sequenceFlow","source":"start","target":"review","source_handle":"right","target_handle":"left"},{"id":"e_review_build","kind":"bpmn:sequenceFlow","source":"review","target":"build","source_handle":"right","target_handle":"left"},{"id":"e_build_wait","kind":"bpmn:sequenceFlow","source":"build","target":"wait","source_handle":"right","target_handle":"left"},{"id":"e_wait_call","kind":"bpmn:sequenceFlow","source":"wait","target":"call","source_handle":"right","target_handle":"left"},{"id":"e_call_end","kind":"bpmn:sequenceFlow","source":"call","target":"end","source_handle":"right","target_handle":"left"}]}',1,NULL,'2026-12-18T05:48:06.948Z','2026-12-18T05:48:06.948Z');
CREATE TABLE items (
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
    updated_at   TEXT NOT NULL
, variables TEXT NOT NULL DEFAULT '{}', parent_item_id TEXT, parent_visit_id TEXT, outcome TEXT NOT NULL DEFAULT '');
INSERT INTO items VALUES('itm_11ca4550a210','prc_a9b97e571aff','at-review','','','{}','in_progress','2026-12-18T05:48:06.951Z','2026-12-18T05:48:06.952Z',NULL,'2026-12-18T05:48:06.952Z','{"n":1}',NULL,NULL,'');
INSERT INTO items VALUES('itm_a372f99c76b8','prc_a9b97e571aff','at-build-running','','','{}','in_progress','2026-12-18T05:48:06.953Z','2026-12-18T05:48:06.953Z',NULL,'2026-12-18T05:48:06.955Z','{"n":1}',NULL,NULL,'');
INSERT INTO items VALUES('itm_0846da449835','prc_a9b97e571aff','at-message','','','{}','in_progress','2026-12-18T05:48:06.957Z','2026-12-18T05:48:06.957Z',NULL,'2026-12-18T05:48:06.964Z','{"build":{"built":true,"duration_seconds":0.001,"exit_code":0,"ok":true,"run":1,"worker":"fixture-worker"},"n":1}',NULL,NULL,'');
INSERT INTO items VALUES('itm_0ee019377f5a','prc_a9b97e571aff','at-call','','','{}','in_progress','2026-12-18T05:48:06.960Z','2026-12-18T05:48:06.960Z',NULL,'2026-12-18T05:48:06.967Z','{"build":{"built":true,"duration_seconds":0.0,"exit_code":0,"ok":true,"run":1,"worker":"fixture-worker"},"n":1}',NULL,NULL,'');
INSERT INTO items VALUES('itm_e17044a769b4','prc_b08b7f4f274d','at-call / Call child','Called by ''Call child'' of item ''at-call''.','','{"called_with":{"build":{"built":true,"duration_seconds":0.0,"exit_code":0,"ok":true,"run":1,"worker":"fixture-worker"},"n":1}}','in_progress','2026-12-18T05:48:06.967Z','2026-12-18T05:48:06.967Z',NULL,'2026-12-18T05:48:06.967Z','{"build":{"built":true,"duration_seconds":0.0,"exit_code":0,"ok":true,"run":1,"worker":"fixture-worker"},"n":1}','itm_0ee019377f5a','vis_0750f3e82622','');
INSERT INTO items VALUES('itm_492455b4d961','prc_a9b97e571aff','at-message-2','','','{}','in_progress','2026-12-18T05:48:06.968Z','2026-12-18T05:48:06.968Z',NULL,'2026-12-18T05:48:06.975Z','{"build":{"built":true,"duration_seconds":0.001,"exit_code":0,"ok":true,"run":1,"worker":"fixture-worker"},"n":1}',NULL,NULL,'');
INSERT INTO items VALUES('itm_3307f4ba32e0','prc_a9b97e571aff','at-build-queued','','','{}','in_progress','2026-12-18T05:48:06.970Z','2026-12-18T05:48:06.970Z',NULL,'2026-12-18T05:48:06.972Z','{"n":1}',NULL,NULL,'');
CREATE TABLE visits (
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
    outcome_label TEXT NOT NULL DEFAULT ''
, scope_id TEXT, meta TEXT NOT NULL DEFAULT '{}');
INSERT INTO visits VALUES('vis_23231297fae7','itm_11ca4550a210',1,'start','Start','bpmn:startEvent',NULL,NULL,'closed','2026-12-18T05:48:06.952Z','2026-12-18T05:48:06.952Z','2026-12-18T05:48:06.952Z','automatic','','engine','["e_start_review"]','',NULL,'{}');
INSERT INTO visits VALUES('vis_c92d514da18e','itm_11ca4550a210',2,'review','Review','bpmn:task','e_start_review','vis_23231297fae7','active','2026-12-18T05:48:06.952Z','2026-12-18T05:48:06.952Z',NULL,'automatic','','','[]','',NULL,'{}');
INSERT INTO visits VALUES('vis_088f6e4212c7','itm_a372f99c76b8',1,'start','Start','bpmn:startEvent',NULL,NULL,'closed','2026-12-18T05:48:06.953Z','2026-12-18T05:48:06.953Z','2026-12-18T05:48:06.953Z','automatic','','engine','["e_start_review"]','',NULL,'{}');
INSERT INTO visits VALUES('vis_02e81abc532b','itm_a372f99c76b8',2,'review','Review','bpmn:task','e_start_review','vis_088f6e4212c7','closed','2026-12-18T05:48:06.953Z','2026-12-18T05:48:06.953Z','2026-12-18T05:48:06.955Z','automatic','','fixture','["e_review_build"]','',NULL,'{}');
INSERT INTO visits VALUES('vis_0fb5a2593051','itm_a372f99c76b8',3,'build','Build','bpmn:task','e_review_build','vis_02e81abc532b','active','2026-12-18T05:48:06.955Z','2026-12-18T05:48:06.955Z',NULL,'automatic','','','[]','',NULL,'{}');
INSERT INTO visits VALUES('vis_f97f44beb9c3','itm_0846da449835',1,'start','Start','bpmn:startEvent',NULL,NULL,'closed','2026-12-18T05:48:06.957Z','2026-12-18T05:48:06.957Z','2026-12-18T05:48:06.957Z','automatic','','engine','["e_start_review"]','',NULL,'{}');
INSERT INTO visits VALUES('vis_5db169f36684','itm_0846da449835',2,'review','Review','bpmn:task','e_start_review','vis_f97f44beb9c3','closed','2026-12-18T05:48:06.957Z','2026-12-18T05:48:06.957Z','2026-12-18T05:48:06.958Z','automatic','','fixture','["e_review_build"]','',NULL,'{}');
INSERT INTO visits VALUES('vis_b3344f6499f6','itm_0846da449835',3,'build','Build','bpmn:task','e_review_build','vis_5db169f36684','closed','2026-12-18T05:48:06.958Z','2026-12-18T05:48:06.958Z','2026-12-18T05:48:06.964Z','automatic','','engine','["e_build_wait"]','',NULL,'{}');
INSERT INTO visits VALUES('vis_d6d6d85cce74','itm_0ee019377f5a',1,'start','Start','bpmn:startEvent',NULL,NULL,'closed','2026-12-18T05:48:06.960Z','2026-12-18T05:48:06.960Z','2026-12-18T05:48:06.960Z','automatic','','engine','["e_start_review"]','',NULL,'{}');
INSERT INTO visits VALUES('vis_699d7c0f3a73','itm_0ee019377f5a',2,'review','Review','bpmn:task','e_start_review','vis_d6d6d85cce74','closed','2026-12-18T05:48:06.960Z','2026-12-18T05:48:06.960Z','2026-12-18T05:48:06.961Z','automatic','','fixture','["e_review_build"]','',NULL,'{}');
INSERT INTO visits VALUES('vis_dfd74c591025','itm_0ee019377f5a',3,'build','Build','bpmn:task','e_review_build','vis_699d7c0f3a73','closed','2026-12-18T05:48:06.961Z','2026-12-18T05:48:06.961Z','2026-12-18T05:48:06.966Z','automatic','','engine','["e_build_wait"]','',NULL,'{}');
INSERT INTO visits VALUES('vis_30e9c3d4b9c9','itm_0846da449835',4,'wait','Wait for go','bpmn:intermediateEvent','e_build_wait','vis_b3344f6499f6','active','2026-12-18T05:48:06.964Z','2026-12-18T05:48:06.964Z',NULL,'automatic','','','[]','',NULL,'{}');
INSERT INTO visits VALUES('vis_ac703c9bc1ad','itm_0ee019377f5a',4,'wait','Wait for go','bpmn:intermediateEvent','e_build_wait','vis_dfd74c591025','closed','2026-12-18T05:48:06.966Z','2026-12-18T05:48:06.966Z','2026-12-18T05:48:06.967Z','automatic','','engine','["e_wait_call"]','',NULL,'{}');
INSERT INTO visits VALUES('vis_0750f3e82622','itm_0ee019377f5a',5,'call','Call child','bpmn:callActivity','e_wait_call','vis_ac703c9bc1ad','active','2026-12-18T05:48:06.967Z','2026-12-18T05:48:06.967Z',NULL,'automatic','','','[]','',NULL,'{"child_item":"itm_e17044a769b4"}');
INSERT INTO visits VALUES('vis_8edbdd3c81fe','itm_e17044a769b4',1,'start','Start','bpmn:startEvent',NULL,NULL,'closed','2026-12-18T05:48:06.967Z','2026-12-18T05:48:06.967Z','2026-12-18T05:48:06.967Z','automatic','','engine','["e_start_child_task"]','',NULL,'{}');
INSERT INTO visits VALUES('vis_c86e9b057cab','itm_e17044a769b4',2,'child_task','Child task','bpmn:task','e_start_child_task','vis_8edbdd3c81fe','active','2026-12-18T05:48:06.967Z','2026-12-18T05:48:06.967Z',NULL,'automatic','','','[]','',NULL,'{}');
INSERT INTO visits VALUES('vis_5c6f3ef22c1d','itm_492455b4d961',1,'start','Start','bpmn:startEvent',NULL,NULL,'closed','2026-12-18T05:48:06.968Z','2026-12-18T05:48:06.968Z','2026-12-18T05:48:06.968Z','automatic','','engine','["e_start_review"]','',NULL,'{}');
INSERT INTO visits VALUES('vis_80a6543e0456','itm_492455b4d961',2,'review','Review','bpmn:task','e_start_review','vis_5c6f3ef22c1d','closed','2026-12-18T05:48:06.968Z','2026-12-18T05:48:06.968Z','2026-12-18T05:48:06.969Z','automatic','','fixture','["e_review_build"]','',NULL,'{}');
INSERT INTO visits VALUES('vis_5bfece64e8b0','itm_492455b4d961',3,'build','Build','bpmn:task','e_review_build','vis_80a6543e0456','closed','2026-12-18T05:48:06.969Z','2026-12-18T05:48:06.969Z','2026-12-18T05:48:06.975Z','automatic','','engine','["e_build_wait"]','',NULL,'{}');
INSERT INTO visits VALUES('vis_ed520d54c6cc','itm_3307f4ba32e0',1,'start','Start','bpmn:startEvent',NULL,NULL,'closed','2026-12-18T05:48:06.970Z','2026-12-18T05:48:06.970Z','2026-12-18T05:48:06.970Z','automatic','','engine','["e_start_review"]','',NULL,'{}');
INSERT INTO visits VALUES('vis_fb46227c798f','itm_3307f4ba32e0',2,'review','Review','bpmn:task','e_start_review','vis_ed520d54c6cc','closed','2026-12-18T05:48:06.970Z','2026-12-18T05:48:06.970Z','2026-12-18T05:48:06.972Z','automatic','','fixture','["e_review_build"]','',NULL,'{}');
INSERT INTO visits VALUES('vis_30ff431783b6','itm_3307f4ba32e0',3,'build','Build','bpmn:task','e_review_build','vis_fb46227c798f','active','2026-12-18T05:48:06.972Z','2026-12-18T05:48:06.972Z',NULL,'automatic','','','[]','',NULL,'{}');
INSERT INTO visits VALUES('vis_11e7bffac7c2','itm_492455b4d961',4,'wait','Wait for go','bpmn:intermediateEvent','e_build_wait','vis_5bfece64e8b0','active','2026-12-18T05:48:06.975Z','2026-12-18T05:48:06.975Z',NULL,'automatic','','','[]','',NULL,'{}');
CREATE TABLE notes (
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
INSERT INTO notes VALUES('not_134a11e04bf0','process','prc_a9b97e571aff',NULL,'build',NULL,'Guidance on build','','2026-12-18T05:48:06.978Z','2026-12-18T05:48:06.978Z');
INSERT INTO notes VALUES('not_b1cca8aabd37','item','prc_a9b97e571aff','itm_11ca4550a210','review','vis_c92d514da18e','Item note','','2026-12-18T05:48:06.979Z','2026-12-18T05:48:06.979Z');
CREATE TABLE documents (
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
    created_at  TEXT NOT NULL
);
INSERT INTO documents VALUES('doc_1e16c80243b6','item','prc_a9b97e571aff','itm_0846da449835','build','vis_b3344f6499f6','build run 1 attempt 1.log','Output of the command run by worker ''fixture-worker''.','file',NULL,'text/plain',6,'56f6e6304d02d413bb7d5d463ac5cdc58551266dc7269b467fc385815f39b913','fixture-worker','2026-12-18T05:48:06.964Z');
INSERT INTO documents VALUES('doc_5ea844510cae','item','prc_a9b97e571aff','itm_0ee019377f5a','build','vis_dfd74c591025','build run 1 attempt 1.log','Output of the command run by worker ''fixture-worker''.','file',NULL,'text/plain',6,'56f6e6304d02d413bb7d5d463ac5cdc58551266dc7269b467fc385815f39b913','fixture-worker','2026-12-18T05:48:06.965Z');
INSERT INTO documents VALUES('doc_389e5ed32794','item','prc_a9b97e571aff','itm_492455b4d961','build','vis_5bfece64e8b0','build run 1 attempt 1.log','Output of the command run by worker ''fixture-worker''.','file',NULL,'text/plain',6,'56f6e6304d02d413bb7d5d463ac5cdc58551266dc7269b467fc385815f39b913','fixture-worker','2026-12-18T05:48:06.974Z');
CREATE TABLE jobs (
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
    log_document_id TEXT
);
INSERT INTO jobs VALUES('job_d80462f74d51','itm_a372f99c76b8','prc_a9b97e571aff','vis_0fb5a2593051','build','Build','command','default','{"allow_failure":false,"command":"echo built","dir":null,"env":{},"timeout_seconds":3600.0}','running',1,1,2,'fixture-worker','lease_2174c124a9fd',0,'2026-12-18T06:48:06.956Z',NULL,'2026-12-18T05:48:06.955Z','2026-12-18T05:48:06.956Z',NULL,NULL,'','{}',NULL);
INSERT INTO jobs VALUES('job_6a67b17c7571','itm_0846da449835','prc_a9b97e571aff','vis_b3344f6499f6','build','Build','command','default','{"allow_failure":false,"command":"echo built","dir":null,"env":{},"timeout_seconds":3600.0}','succeeded',1,1,2,'fixture-worker',NULL,0,NULL,NULL,'2026-12-18T05:48:06.958Z','2026-12-18T05:48:06.963Z','2026-12-18T05:48:06.964Z',0,'','{"built":true}','doc_1e16c80243b6');
INSERT INTO jobs VALUES('job_6f07c4574db9','itm_0ee019377f5a','prc_a9b97e571aff','vis_dfd74c591025','build','Build','command','default','{"allow_failure":false,"command":"echo built","dir":null,"env":{},"timeout_seconds":3600.0}','succeeded',1,1,2,'fixture-worker',NULL,0,NULL,NULL,'2026-12-18T05:48:06.962Z','2026-12-18T05:48:06.965Z','2026-12-18T05:48:06.965Z',0,'','{"built":true}','doc_5ea844510cae');
INSERT INTO jobs VALUES('job_8ce9d385fa0f','itm_492455b4d961','prc_a9b97e571aff','vis_5bfece64e8b0','build','Build','command','default','{"allow_failure":false,"command":"echo built","dir":null,"env":{},"timeout_seconds":3600.0}','succeeded',1,1,2,'fixture-worker',NULL,0,NULL,NULL,'2026-12-18T05:48:06.969Z','2026-12-18T05:48:06.973Z','2026-12-18T05:48:06.974Z',0,'','{"built":true}','doc_389e5ed32794');
INSERT INTO jobs VALUES('job_62123d291d23','itm_3307f4ba32e0','prc_a9b97e571aff','vis_30ff431783b6','build','Build','command','default','{"allow_failure":false,"command":"echo built","dir":null,"env":{},"timeout_seconds":3600.0}','queued',1,0,2,NULL,NULL,0,NULL,NULL,'2026-12-18T05:48:06.972Z',NULL,NULL,NULL,'','{}',NULL);
CREATE TABLE workers (
    name          TEXT PRIMARY KEY,
    pools         TEXT NOT NULL DEFAULT '[]',
    host          TEXT NOT NULL DEFAULT '',
    version       TEXT NOT NULL DEFAULT '',
    first_seen_at TEXT NOT NULL,
    last_seen_at  TEXT NOT NULL
);
INSERT INTO workers VALUES('fixture-worker','["default"]','','','2026-12-18T05:48:06.956Z','2026-12-18T05:48:06.973Z');
CREATE TABLE subscriptions (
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
INSERT INTO subscriptions VALUES('sub_588b6bfbdabe','itm_0846da449835','prc_a9b97e571aff','vis_30e9c3d4b9c9','wait','Wait for go','message','go','at-message','open','2026-12-18T05:48:06.964Z',NULL);
INSERT INTO subscriptions VALUES('sub_e23b35280411','itm_0ee019377f5a','prc_a9b97e571aff','vis_ac703c9bc1ad','wait','Wait for go','message','go','at-call','fired','2026-12-18T05:48:06.966Z','2026-12-18T05:48:06.967Z');
INSERT INTO subscriptions VALUES('sub_f4416541fa3f','itm_492455b4d961','prc_a9b97e571aff','vis_11e7bffac7c2','wait','Wait for go','message','go','at-build-queued','open','2026-12-18T05:48:06.975Z',NULL);
CREATE TABLE schedules (
    process_id TEXT NOT NULL REFERENCES processes(id) ON DELETE CASCADE,
    node_id    TEXT NOT NULL,
    spec       TEXT NOT NULL,
    due_at     TEXT,
    fired      INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (process_id, node_id)
);
CREATE TABLE start_parts (
    process_id TEXT NOT NULL REFERENCES processes(id) ON DELETE CASCADE,
    group_id   TEXT NOT NULL,           -- the start event, or the event-based gate
    part       TEXT NOT NULL,           -- the event after the gate, or the definition of the event
    key        TEXT NOT NULL DEFAULT '',-- the correlation key of the message that came, if it had one
    variables  TEXT NOT NULL DEFAULT '{}',
    at         TEXT NOT NULL,
    PRIMARY KEY (process_id, group_id, part, key)
);
CREATE TABLE start_conditions (
    process_id TEXT NOT NULL REFERENCES processes(id) ON DELETE CASCADE,
    node_id    TEXT NOT NULL,
    part       INTEGER NOT NULL DEFAULT 0,
    spec       TEXT NOT NULL,
    due_at     TEXT NOT NULL,
    held       INTEGER,
    PRIMARY KEY (process_id, node_id, part)
);
CREATE TABLE messages (
    id         TEXT PRIMARY KEY,
    name       TEXT NOT NULL,
    key        TEXT NOT NULL DEFAULT '',
    variables  TEXT NOT NULL DEFAULT '{}',
    created_at TEXT NOT NULL,
    expires_at TEXT NOT NULL
);
CREATE TABLE decisions (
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
INSERT INTO decisions VALUES('dmn_7f7132938abf','dinner','Dinner',1,unistr('<?xml version="1.0" encoding="UTF-8"?>\u000a<!-- Two decisions for the "Dinner booking" example: which dish to cook, and what to pour with it.\u000a     "Beverages" requires "Dish": it is evaluated first, and its result is an input of the second table. -->\u000a<definitions xmlns="https://www.omg.org/spec/DMN/20191111/MODEL/" id="dinner" name="Dinner" namespace="urn:tracegate:examples:dinner">\u000a  <inputData id="in_season" name="season"><variable name="season" typeRef="string"/></inputData>\u000a  <inputData id="in_guests" name="guestCount"><variable name="guestCount" typeRef="number"/></inputData>\u000a  <inputData id="in_children" name="guestsWithChildren"><variable name="guestsWithChildren" typeRef="boolean"/></inputData>\u000a\u000a  <decision id="dish" name="Dish">\u000a    <variable name="Dish" typeRef="string"/>\u000a    <informationRequirement id="r1"><requiredInput href="#in_season"/></informationRequirement>\u000a    <informationRequirement id="r2"><requiredInput href="#in_guests"/></informationRequirement>\u000a    <decisionTable id="dish_table" hitPolicy="UNIQUE">\u000a      <input id="d_i1" label="Season"><inputExpression typeRef="string"><text>season</text></inputExpression></input>\u000a      <input id="d_i2" label="How many guests"><inputExpression typeRef="number"><text>guestCount</text></inputExpression></input>\u000a      <output id="d_o1" label="Dish" name="dish" typeRef="string"/>\u000a      <rule id="d_r1"><inputEntry><text>"Fall"</text></inputEntry><inputEntry><text>&lt;= 8</text></inputEntry><outputEntry><text>"Spareribs"</text></outputEntry></rule>\u000a      <rule id="d_r2"><inputEntry><text>"Winter"</text></inputEntry><inputEntry><text>&lt;= 8</text></inputEntry><outputEntry><text>"Roastbeef"</text></outputEntry></rule>\u000a      <rule id="d_r3"><inputEntry><text>"Spring"</text></inputEntry><inputEntry><text>&lt;= 4</text></inputEntry><outputEntry><text>"Dry Aged Gourmet Steak"</text></outputEntry></rule>\u000a      <rule id="d_r4"><inputEntry><text>"Spring"</text></inputEntry><inputEntry><text>[5..8]</text></inputEntry><outputEntry><text>"Steak"</text></outputEntry></rule>\u000a      <rule id="d_r5"><inputEntry><text>"Fall", "Winter", "Spring"</text></inputEntry><inputEntry><text>&gt; 8</text></inputEntry><outputEntry><text>"Stew"</text></outputEntry></rule>\u000a      <rule id="d_r6"><inputEntry><text>"Summer"</text></inputEntry><inputEntry><text></text></inputEntry><outputEntry><text>"Light Salad and a nice Steak"</text></outputEntry></rule>\u000a    </decisionTable>\u000a  </decision>\u000a\u000a  <decision id="beverages" name="Beverages">\u000a    <variable name="Beverages"/>\u000a    <informationRequirement id="r3"><requiredDecision href="#dish"/></informationRequirement>\u000a    <informationRequirement id="r4"><requiredInput href="#in_children"/></informationRequirement>\u000a    <decisionTable id="beverages_table" hitPolicy="COLLECT">\u000a      <input id="b_i1" label="Dish"><inputExpression typeRef="string"><text>Dish</text></inputExpression></input>\u000a      <input id="b_i2" label="Guests with children"><inputExpression typeRef="boolean"><text>guestsWithChildren</text></inputExpression></input>\u000a      <output id="b_o1" label="Beverages" name="beverages" typeRef="string"/>\u000a      <rule id="b_r1"><inputEntry><text>"Spareribs"</text></inputEntry><inputEntry><text>-</text></inputEntry><outputEntry><text>"Aecht Schlenkerla Rauchbier"</text></outputEntry></rule>\u000a      <rule id="b_r2"><inputEntry><text>"Stew"</text></inputEntry><inputEntry><text>-</text></inputEntry><outputEntry><text>"Guiness"</text></outputEntry></rule>\u000a      <rule id="b_r3"><inputEntry><text>"Roastbeef"</text></inputEntry><inputEntry><text>-</text></inputEntry><outputEntry><text>"Bordeaux"</text></outputEntry></rule>\u000a      <rule id="b_r4"><inputEntry><text>"Steak", "Dry Aged Gourmet Steak", "Light Salad and a nice Steak"</text></inputEntry><inputEntry><text>-</text></inputEntry><outputEntry><text>"Pinot Noir"</text></outputEntry></rule>\u000a      <rule id="b_r5"><inputEntry><text>-</text></inputEntry><inputEntry><text>true</text></inputEntry><outputEntry><text>"Apple Juice"</text></outputEntry></rule>\u000a      <rule id="b_r6"><inputEntry><text>-</text></inputEntry><inputEntry><text>-</text></inputEntry><outputEntry><text>"Water"</text></outputEntry></rule>\u000a    </decisionTable>\u000a  </decision>\u000a\u000a  <decision id="price" name="Price per guest">\u000a    <variable name="Price per guest" typeRef="number"/>\u000a    <informationRequirement id="r5"><requiredDecision href="#dish"/></informationRequirement>\u000a    <literalExpression><text>if Dish = "Stew" then 12 else if contains(Dish, "Steak") then 32 else 24</text></literalExpression>\u000a  </decision>\u000a</definitions>\u000a'),'{"decisions":[{"id":"dish","logic":{"kind":"table","table":{"hit_policy":"unique","inputs":[{"expression":"season","label":"Season"},{"expression":"guestCount","label":"How many guests"}],"language":"feel","name":"Dish","outputs":[{"name":"dish"}],"rules":[{"then":["\"Spareribs\""],"when":["\"Fall\"","<= 8"]},{"then":["\"Roastbeef\""],"when":["\"Winter\"","<= 8"]},{"then":["\"Dry Aged Gourmet Steak\""],"when":["\"Spring\"","<= 4"]},{"then":["\"Steak\""],"when":["\"Spring\"","[5..8]"]},{"then":["\"Stew\""],"when":["\"Fall\", \"Winter\", \"Spring\"","> 8"]},{"then":["\"Light Salad and a nice Steak\""],"when":["\"Summer\"",""]}],"shape":"dmn"}},"name":"Dish","requires":{"inputs":["in_season","in_guests"]},"type":"string"},{"id":"beverages","logic":{"kind":"table","table":{"hit_policy":"collect","inputs":[{"expression":"Dish","label":"Dish"},{"expression":"guestsWithChildren","label":"Guests with children"}],"language":"feel","name":"Beverages","outputs":[{"name":"beverages"}],"rules":[{"then":["\"Aecht Schlenkerla Rauchbier\""],"when":["\"Spareribs\"","-"]},{"then":["\"Guiness\""],"when":["\"Stew\"","-"]},{"then":["\"Bordeaux\""],"when":["\"Roastbeef\"","-"]},{"then":["\"Pinot Noir\""],"when":["\"Steak\", \"Dry Aged Gourmet Steak\", \"Light Salad and a nice Steak\"","-"]},{"then":["\"Apple Juice\""],"when":["-","true"]},{"then":["\"Water\""],"when":["-","-"]}],"shape":"dmn"}},"name":"Beverages","requires":{"decisions":["dish"],"inputs":["in_children"]}},{"id":"price","logic":{"kind":"literal","text":"if Dish = \"Stew\" then 12 else if contains(Dish, \"Steak\") then 32 else 24"},"name":"Price per guest","requires":{"decisions":["dish"]},"type":"number"}],"id":"dinner","inputs":[{"id":"in_season","name":"season","type":"string"},{"id":"in_guests","name":"guestCount","type":"number"},{"id":"in_children","name":"guestsWithChildren","type":"boolean"}],"knowledge":[],"name":"Dinner","namespace":"urn:tracegate:examples:dinner","services":[],"types":[]}','[{"id":"dish","name":"Dish"},{"id":"beverages","name":"Beverages"},{"id":"price","name":"Price per guest"}]','2026-12-18T05:48:06.950Z','2026-12-18T05:48:06.950Z');
CREATE TABLE audit_log (
    id         INTEGER PRIMARY KEY AUTOINCREMENT,
    at         TEXT NOT NULL,
    op         TEXT NOT NULL,
    source     TEXT NOT NULL,
    actor      TEXT NOT NULL DEFAULT '',
    process_id TEXT,
    item_id    TEXT,
    detail     TEXT NOT NULL DEFAULT '{}'
);
INSERT INTO audit_log VALUES(1,'2026-12-18T05:48:06.947Z','process_create','rest','','prc_b08b7f4f274d',NULL,'{"source":"name: Legacy child\nnodes:\n  - { id: start, kind: \"bpmn:startEvent\", name: Start }\n  - { id: child_task, kind: \"bpmn:task\", name: Child task }\n  - { id: end, kind: \"bpmn:endEvent\", name: End }\nedges:\n  - { from: start, to: child_task }\n  - { from: child_task, to: end }\n"}');
INSERT INTO audit_log VALUES(2,'2026-12-18T05:48:06.949Z','process_create','rest','','prc_a9b97e571aff',NULL,'{"source":"<682 characters>"}');
INSERT INTO audit_log VALUES(3,'2026-12-18T05:48:06.951Z','decision_import','rest','',NULL,NULL,'{"source":"<4570 characters>"}');
INSERT INTO audit_log VALUES(4,'2026-12-18T05:48:06.952Z','item_create','rest','','prc_a9b97e571aff','itm_11ca4550a210','{"name":"at-review","process_id":"prc_a9b97e571aff","variables":{"n":1}}');
INSERT INTO audit_log VALUES(5,'2026-12-18T05:48:06.954Z','item_create','rest','','prc_a9b97e571aff','itm_a372f99c76b8','{"name":"at-build-running","process_id":"prc_a9b97e571aff","variables":{"n":1}}');
INSERT INTO audit_log VALUES(6,'2026-12-18T05:48:06.955Z','state_close','rest','fixture','prc_a9b97e571aff','itm_a372f99c76b8','{"actor":"fixture","item_id":"itm_a372f99c76b8"}');
INSERT INTO audit_log VALUES(7,'2026-12-18T05:48:06.958Z','item_create','rest','','prc_a9b97e571aff','itm_0846da449835','{"name":"at-message","process_id":"prc_a9b97e571aff","variables":{"n":1}}');
INSERT INTO audit_log VALUES(8,'2026-12-18T05:48:06.959Z','state_close','rest','fixture','prc_a9b97e571aff','itm_0846da449835','{"actor":"fixture","item_id":"itm_0846da449835"}');
INSERT INTO audit_log VALUES(9,'2026-12-18T05:48:06.960Z','item_create','rest','','prc_a9b97e571aff','itm_0ee019377f5a','{"name":"at-call","process_id":"prc_a9b97e571aff","variables":{"n":1}}');
INSERT INTO audit_log VALUES(10,'2026-12-18T05:48:06.962Z','state_close','rest','fixture','prc_a9b97e571aff','itm_0ee019377f5a','{"actor":"fixture","item_id":"itm_0ee019377f5a"}');
INSERT INTO audit_log VALUES(11,'2026-12-18T05:48:06.964Z','job_complete','rest','','prc_a9b97e571aff','itm_0846da449835','{"exit_code":0,"job_id":"job_6a67b17c7571","log":"built\n","output":{"built":true},"token":"<hidden>"}');
INSERT INTO audit_log VALUES(12,'2026-12-18T05:48:06.966Z','job_complete','rest','','prc_a9b97e571aff','itm_0ee019377f5a','{"exit_code":0,"job_id":"job_6f07c4574db9","log":"built\n","output":{"built":true},"token":"<hidden>"}');
INSERT INTO audit_log VALUES(13,'2026-12-18T05:48:06.967Z','message_publish','rest','',NULL,'itm_0ee019377f5a','{"key":"at-call","name":"go"}');
INSERT INTO audit_log VALUES(14,'2026-12-18T05:48:06.968Z','item_create','rest','','prc_a9b97e571aff','itm_492455b4d961','{"name":"at-build-queued","process_id":"prc_a9b97e571aff","variables":{"n":1}}');
INSERT INTO audit_log VALUES(15,'2026-12-18T05:48:06.970Z','state_close','rest','fixture','prc_a9b97e571aff','itm_492455b4d961','{"actor":"fixture","item_id":"itm_492455b4d961"}');
INSERT INTO audit_log VALUES(16,'2026-12-18T05:48:06.971Z','item_create','rest','','prc_a9b97e571aff','itm_3307f4ba32e0','{"name":"completed","process_id":"prc_a9b97e571aff","variables":{"n":1}}');
INSERT INTO audit_log VALUES(17,'2026-12-18T05:48:06.973Z','state_close','rest','fixture','prc_a9b97e571aff','itm_3307f4ba32e0','{"actor":"fixture","item_id":"itm_3307f4ba32e0"}');
INSERT INTO audit_log VALUES(18,'2026-12-18T05:48:06.975Z','job_complete','rest','','prc_a9b97e571aff','itm_492455b4d961','{"exit_code":0,"job_id":"job_8ce9d385fa0f","log":"built\n","output":{"built":true},"token":"<hidden>"}');
INSERT INTO audit_log VALUES(19,'2026-12-18T05:48:06.976Z','message_publish','rest','',NULL,NULL,'{"key":"completed","name":"go"}');
INSERT INTO audit_log VALUES(20,'2026-12-18T05:48:06.978Z','note_add','rest','','prc_a9b97e571aff',NULL,'{"body":"Guidance on build","node_id":"build","process_id":"prc_a9b97e571aff"}');
INSERT INTO audit_log VALUES(21,'2026-12-18T05:48:06.979Z','note_add','rest','','prc_a9b97e571aff','itm_11ca4550a210','{"body":"Item note","item_id":"itm_11ca4550a210","node_id":"review"}');
INSERT INTO sqlite_sequence VALUES('audit_log',21);
CREATE INDEX items_process ON items(process_id);
CREATE INDEX visits_item ON visits(item_id, seq);
CREATE INDEX notes_process ON notes(process_id, scope);
CREATE INDEX notes_item ON notes(item_id);
CREATE INDEX documents_process ON documents(process_id, scope);
CREATE INDEX documents_item ON documents(item_id);
CREATE INDEX jobs_item ON jobs(item_id, created_at);
CREATE INDEX jobs_queue ON jobs(status, pool, created_at);
CREATE INDEX subscriptions_open ON subscriptions(status, kind, name);
CREATE INDEX subscriptions_item ON subscriptions(item_id);
CREATE INDEX visits_scope ON visits(scope_id);
CREATE INDEX items_parent ON items(parent_item_id);
COMMIT;
