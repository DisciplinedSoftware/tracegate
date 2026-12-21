import { type KeyOptions, type MadeKey, type StepUpAsked, makeKey, touchKey } from "./keys";
import type { TimelineData } from "./execution/Timeline";
// Typed client for the Tracegate REST API. The UI keeps no data of its own:
// everything shown comes from, and every change goes to, these calls.

import type { AuditEntry } from "./execution/AuditLog";
import type { CampaignReportData } from "./execution/CampaignReport";

export type Trigger = "manual" | "automatic";
export type Side = "top" | "right" | "bottom" | "left";

/**
 * What a worker runs for an executable action. Only `command` is required; a script task
 * (`data.script`) needs none, and the other settings then apply to its script.
 */
export interface RunSpec {
  command?: string;
  pool?: string;
  dir?: string;
  env?: Record<string, string>;
  timeout?: string;
  retries?: number;
  allow_failure?: boolean;
  max_runs?: number;
  /** What the command must report: its outcomes, what its exit codes mean, the evidence each needs. */
  result?: ResultContract;
  /** It has an effect outside Tracegate: never run again by itself once it may have started. Needs `result`. */
  protected?: boolean;
}

/** An outcome a command or external action may end with. */
export interface OutcomeSpec {
  /** Commands: the exit codes that mean this outcome. External actions: none. */
  exit_codes?: number[];
  /** The roles of evidence a result with this outcome must cite. */
  evidence?: string[];
}

/** `run.result` and `data.external.result`. The outcome names are the process's own. */
export interface ResultContract {
  version: 1;
  outcomes: Record<string, OutcomeSpec>;
}

/** `data.external`: work done outside Tracegate, through a request a responder takes and answers. */
export interface ExternalSpec {
  type: string;
  pool?: string;
  /** Names with expressions over what the state sees, worked out once when the request is made. */
  input?: Record<string, string>;
  result: ResultContract;
}

export interface GNode {
  id: string;
  kind: string;
  name?: string;
  description?: string;
  trigger?: Trigger;
  auto_complete?: boolean;
  position?: { x: number; y: number };
  size?: { width: number; height: number };
  /** Present on actions a worker performs. */
  run?: RunSpec;
  /** The sub-process this node is drawn and executed inside. Positions stay absolute. */
  parent?: string;
  /** Boundary events: the action or sub-process the event sits on. */
  attached_to?: string;
  /**
   * Properties by kind: event_type, duration, date, cycle, message, correlation_key, ttl, signal, error,
   * escalation, link, condition, interrupting, called_process, multi_instance, loop, for_compensation,
   * activity, set, script, script_format, interpreter, decision, result_variable, input, output, split,
   * triggered_by_event, transaction, ad_hoc, completion_condition, cancel_remaining, activate,
   * activation_count, activation_condition, events, parallel, instantiate, event_gate_type, decision_ref,
   * map_decision_result, language, check_every, completion_language, own_variables, variable, input_all,
   * output_all, payload…
   */
  data?: Record<string, unknown>;
}

/** `data.multi_instance`: the action runs once per element of a list. */
export interface MultiInstance {
  collection: string;
  element?: string;
  sequential?: boolean;
  completion_condition?: string;
  /** Empty for Tracegate's expressions, `feel`, or `javascript`, `python`, `groovy` (a worker evaluates those). */
  completion_language?: string;
}

/** One decision of an imported DMN file, and what it needs. */
export interface DecisionInfo {
  id: string;
  name: string;
  /** How it decides: table, literal, context, invocation, …; null when the file gives it no logic. */
  kind: string | null;
  /** The names of the inputs it reads. */
  inputs: string[];
  /** The names of the decisions it requires; they are evaluated first. One of a file imported as `b` is `b.Name`. */
  requires: string[];
  /**
   * Every input that has to be given for it, its own and those of the decisions it requires: each as the names of
   * the imports that lead to its file, then its name. `["b", "Region"]` is given as `{"b": {"Region": …}}`.
   */
  reads?: string[][];
}

/** Another DMN file that a file imports. */
export interface DecisionImport {
  /** The name under which what it defines is used: `b.Name`. Empty: without a prefix. */
  name: string;
  namespace: string;
  /** The imported file with that namespace; null while it is not imported. */
  file: { id: string; name: string } | null;
}

/** An imported DMN file. */
export interface DecisionFile {
  id: string;
  /** The id of the file's definitions: importing a file with the same one (and the same namespace) replaces it. */
  key: string;
  name: string;
  version: number;
  decisions: DecisionInfo[];
  /** The other DMN files it imports. They are found by namespace when a decision is made. */
  imports?: DecisionImport[];
  created_at: string;
  updated_at: string;
  /** After an import: what was kept but is not evaluated, and the imported files that are not there yet. */
  warnings?: string[];
}

/** How a decision of a DMN file decides, as read from the file. */
export interface DmnLogic {
  kind: string;
  /** kind literal: the FEEL expression. */
  text?: string;
  /** kind table: the decision table (FEEL tests and values). */
  table?: {
    hit_policy?: string;
    aggregation?: string;
    inputs?: unknown[];
    outputs?: unknown[];
    rules?: { when?: unknown[]; then?: unknown[] }[];
  };
  [more: string]: unknown;
}

export interface DecisionFileFull extends DecisionFile {
  model: {
    decisions?: { id: string; name: string; logic: DmnLogic | null }[];
    [more: string]: unknown;
  };
  /** The XML as imported. */
  source: string;
}

/** One output column of a decision table: a name, or a name with its possible values, best first. */
export type DecisionOutput = string | { name: string; values?: unknown[] };

/** `data.decision`: the table a business-rule task evaluates. */
export interface DecisionTable {
  /** unique (default), first, any, priority, collect, rule_order or output_order. */
  hit_policy?: string;
  /** For collect: sum, min, max or count of the first output. */
  aggregation?: string;
  inputs?: unknown[];
  outputs: DecisionOutput[];
  rules?: { when?: unknown[]; then: unknown[]; description?: string }[];
}

/** `data.loop`: the action repeats while a condition holds. */
export interface LoopSpec {
  condition: string;
  /** Empty for Tracegate's expressions, `feel`, or `javascript`, `python`, `groovy` (a worker evaluates those). */
  language?: string;
  test_before?: boolean;
  max?: number;
}

export interface GEdge {
  id: string;
  kind: string;
  source: string;
  target: string;
  name?: string;
  description?: string;
  /** When true for the item's variables, the gate takes this flow by itself. */
  condition?: string;
  source_handle?: Side;
  target_handle?: Side;
  data?: Record<string, unknown>;
}

export interface Graph {
  nodes: GNode[];
  edges: GEdge[];
}

export type Category = "event" | "action" | "gate" | "artifact" | "container";

export interface NodeKind {
  id: string;
  notation: "bpmn" | "vsm";
  label: string;
  role: string;
  category: Category;
  default_trigger: Trigger;
  default_auto_complete: boolean;
  width: number;
  height: number;
  description: string;
}

export interface EdgeKind {
  id: string;
  notation: "bpmn" | "vsm";
  label: string;
  flow: boolean;
  description: string;
}

export interface Meta {
  node_kinds: NodeKind[];
  edge_kinds: EdgeKind[];
  task_types: string[];
  event_types: string[];
  glossary: Record<string, string>;
}

/**
 * Who does the work of a state: a person, a worker (command), a timer, an event (a message, a signal or
 * a condition it waits for), another process (call activity), its inner steps (sub-process), or the engine.
 */
export type Performer =
  | "person"
  | "worker"
  | "timer"
  | "engine"
  | "event"
  | "process"
  | "steps"
  | "external";

export interface Resolved {
  role: string;
  category: Category;
  trigger: Trigger;
  auto_complete: boolean;
  performer: Performer;
  /** Conditions on the outgoing flows let the engine pick the way. */
  decides: boolean;
}

export interface AttachmentCount {
  process_notes: number;
  process_documents: number;
  item_notes: number;
  item_documents: number;
}

export interface Occupant {
  item_id: string;
  item_name: string;
  status: string;
}

export interface ProcessSummary {
  id: string;
  kind: "process" | "template";
  name: string;
  description: string;
  version: number;
  source_id: string | null;
  created_at: string;
  updated_at: string;
  node_count: number;
  item_count: number;
  items_in_progress: number;
  items_completed: number;
  /** New items run on a snapshot of the definitions they were started with. */
  pin_items: boolean;
  /** The project the process belongs to; null for a template. */
  project_id: string | null;
}

/** A project: it owns its processes and their items. Its id never changes. */
export interface Project {
  id: string;
  name: string;
  description: string;
  created_at: string;
  updated_at: string;
  archived_at: string | null;
  process_count: number;
  item_count: number;
}

/** How much stored content the workspace holds (`storage_usage`). */
export interface StorageUsage {
  blobs: number;
  bytes: number;
  referenced: { blobs: number; bytes: number };
  unreferenced: { blobs: number; bytes: number };
  uploads: { count: number; bytes: number };
  evidence_records: number;
  missing: string[];
}

/** What collection removed, or would remove with a dry run (`storage_collect`). */
export interface StorageCollect {
  dry_run: boolean;
  blobs: { sha256: string; size: number }[];
  bytes: number;
  uploads: { upload_id: string; bytes: number }[];
}

/** Stored content read again and checked against its digest (`storage_verify`). */
export interface StorageVerify {
  checked: number;
  intact: boolean;
  damaged: { sha256: string; problem: string; referred_by: string[] }[];
}

/** Something the processes need from this machine (`report_dependencies`). */
export interface Dependency {
  kind: "program" | "directory" | "pool";
  name: string;
  available: boolean;
  detail: string;
  needed_by: {
    process_id: string;
    process_name: string;
    node_id: string;
    node_name: string;
    what: string;
  }[];
}

/** A campaign groups related runs of one project for reporting. */
export interface Campaign {
  id: string;
  project_id: string;
  name: string;
  description: string;
  created_at: string;
  updated_at: string;
  item_count?: number;
}

/** Where a text is written: the point, and which point of the text's box sits there (`top`: the middle of its upper edge). */
export interface Place {
  x: number;
  y: number;
  anchor: string;
  /** Labels of edges: which of its texts this is. */
  show?: "name" | "condition" | "both";
  /** The room the text has, in pixels, when there is none for all of it: it is cut to that. */
  room?: number;
}

/** How a diagram is drawn beyond its shapes, as the backend works it out (`process_drawing`). */
export interface Drawing {
  /** Edge id: the corner points of its line. */
  lines: Record<string, [number, number][]>;
  /** Edge id: where its name and its condition are written. */
  labels: Record<string, Place[]>;
  /** Node id: where the name of an event or a gate is written, relative to the node's upper left corner. */
  names: Record<string, Place>;
  /** Node id, then corner (`bottom-left`, ...): where a row of badges of an event or a gate hangs when not in its usual place, relative to the node's upper left corner. */
  badges?: Record<string, Record<string, Place>>;
  /** Edge id: the points of its line where it hops over a flow it crosses. */
  hops?: Record<string, [number, number][]>;
}

export interface Process {
  id: string;
  kind: "process" | "template";
  name: string;
  description: string;
  version: number;
  source_id: string | null;
  created_at: string;
  updated_at: string;
  graph: Graph;
  /** New items run on a snapshot of the definitions they were started with. */
  pin_items: boolean;
  /** The project the process belongs to; null for a template. */
  project_id: string | null;
  resolved: Record<string, Resolved>;
  warnings: string[];
  rework_edges: string[];
  attachments: Record<string, AttachmentCount>;
  occupancy: Record<string, Occupant[]>;
  item_count: number;
  /** Item variables the commands of this process expect. */
  inputs: string[];
  import_warnings?: string[];
}

export interface Visit {
  id: string;
  item_id: string;
  seq: number;
  node_id: string;
  node_name: string;
  node_kind: string;
  via_edge_id: string | null;
  status: "pending" | "waiting" | "active" | "closed";
  entered_at: string;
  started_at: string | null;
  closed_at: string | null;
  started_by: string | null;
  start_actor: string;
  close_actor: string;
  outcome: string[];
  outcome_label: string;
  duration_seconds: number | null;
  /** The state this one runs inside: a sub-process, a multi-instance action, a compensation. */
  scope_id: string | null;
  meta: VisitMeta;
}

/** One run of a multi-instance or loop action. */
export interface Instance {
  of: "multi" | "loop";
  index: number;
  total?: number;
  element?: unknown;
}

export interface VisitMeta {
  /** Set while the state only holds inner states: sub, multi, loop or compensation. */
  scope?: string;
  instance?: Instance;
  /** interrupted, terminated, cancelled or error. */
  ended?: string;
  why?: string;
  problem?: string;
  child_item?: string;
  [key: string]: unknown;
}

export interface NodeTrack {
  visits: number;
  status: "active" | "pending" | "waiting" | "visited";
  first_entered_at: string;
  last_closed_at: string | null;
  total_seconds: number;
  /** Open only because states inside it are (a sub-process, a multi-instance action). */
  holds_inner: boolean;
  /** How many of the visits were interrupted. */
  interrupted: number;
}

export type JobStatus =
  "queued" | "running" | "succeeded" | "failed" | "cancelled";

/** One piece of work the engine handed out for a state: a command for a worker, or a timer. */
export interface Job {
  id: string;
  item_id: string;
  process_id: string;
  visit_id: string;
  node_id: string;
  node_name: string;
  kind: "command" | "timer";
  pool: string;
  spec: {
    command?: string;
    dir?: string | null;
    env?: Record<string, string>;
    timeout_seconds?: number;
    allow_failure?: boolean;
    /** The text of a script task's script, and the file the worker writes it to. */
    script?: string;
    script_file?: string;
    /** Timers: when it is due, and for a repeating one how often it fired. */
    due?: string;
    cycle?: {
      repeat: number | null;
      every: number | { months: number; seconds: number } | { cron: string };
      fired: number;
    } | null;
    /** The job asks a worker for the conditions of the state's flows written in a scripting language. */
    conditions?: boolean;
    /** With `conditions`: the one condition is the state's own (`loop`, `completion`, `event:<part>`). */
    asks?: string;
    after_work?: boolean;
    result?: ResultContract;
    protected?: boolean;
  };
  status: JobStatus;
  run: number;
  attempt: number;
  max_attempts: number;
  worker: string | null;
  lease_until: string | null;
  due_at: string | null;
  created_at: string;
  started_at: string | null;
  finished_at: string | null;
  exit_code: number | null;
  error: string;
  output: Record<string, unknown>;
  log_document_id: string | null;
  /** The same for every attempt and retry of the job: send it with an effect outside, to deduplicate. */
  operation_id: string;
  attempt_id: string | null;
  /** Protected jobs: SHA-256 of what they run with (the command and its frozen inputs). */
  fingerprint: string | null;
  /** What a worker must support to be given it. */
  requires: string[];
  /** Protected jobs: "", unresolved, blocked, confirmed or retry_authorized. */
  recovery: string;
  recovery_reason: string;
  /** The outcome its result reported, under a result contract. */
  outcome: string | null;
}

/** One attempt of a job, with what was reported as it was received. */
export interface JobAttempt {
  attempt_id: string;
  attempt: number;
  worker: string;
  started_at: string;
  finished_at: string | null;
  /** running, completed, failed, lost, withdrawn or uncertain. */
  status: string;
  exit_code: number | null;
  outcome: string | null;
  report: Record<string, unknown> | null;
  diagnostic: string;
}

/** A decision a person took about work whose outcome was in doubt. */
export interface Recovery {
  action: RecoveryAction;
  actor: string;
  reason: string;
  evidence: Evidence[];
  result: Record<string, unknown> | null;
  at: string;
}

export type RecoveryAction = "confirm" | "retry" | "block";

/** A piece of evidence: a document of the item, or something kept elsewhere with its SHA-256. */
export interface Evidence {
  role: string;
  document_id?: string;
  locator?: string;
  sha256?: string;
  description?: string;
  name?: string;
}

export interface JobDetail extends Job {
  attempts: JobAttempt[];
  recoveries: Recovery[];
  /** What a person may do now. */
  recovery_actions: RecoveryAction[];
}

export type RequestStatus =
  | "pending"
  | "claimed"
  | "running"
  | "completed"
  | "withdrawn"
  | "cancel_requested"
  | "cancelled";

/** The request of an external action. */
export interface ExternalRequest {
  id: string;
  operation_id: string;
  item_id: string;
  visit_id?: string;
  node_id?: string;
  node_name?: string;
  type: string;
  pool: string;
  input?: Record<string, unknown>;
  contract?: ResultContract;
  definition_digest?: string | null;
  status: RequestStatus;
  owner: string | null;
  claimed_at: string | null;
  external_run_id: string | null;
  acknowledged_at: string | null;
  outcome: string | null;
  result?: Record<string, unknown> | null;
  diagnostic: string | null;
  late_result?: Record<string, unknown> | null;
  cancel_reason: string | null;
  cancel_requested_at: string | null;
  cancelled_at: string | null;
  recovery: string | null;
  recovery_reason: string | null;
  created_at: string;
}

export interface ExternalRequestDetail extends ExternalRequest {
  recoveries: Recovery[];
  recovery_actions: RecoveryAction[];
}

/** What a pinned item runs on. */
export interface Snapshot {
  digest: string;
  created_at: string;
  root: string;
  version: number;
  processes: {
    process_id: string;
    name: string;
    version: number;
    current_version: number | null;
    digest: string;
    changed_since: boolean;
  }[];
  decisions: {
    decision_id: string;
    name: string;
    version: number;
    current_version: number | null;
    digest: string;
    changed_since: boolean;
  }[];
  /** The diagram the item runs on. */
  graph: Graph;
}

export interface ReconcileBody {
  operation_id: string;
  action: RecoveryAction;
  actor: string;
  reason: string;
  evidence: Evidence[];
  result?: Record<string, unknown>;
  prior_finished?: boolean;
  external_run_id?: string;
}

export interface WorkerInfo {
  name: string;
  pools: string[];
  host: string;
  version: string;
  first_seen_at: string;
  last_seen_at: string;
  online: boolean;
  running: { job_id: string; item_id: string; node_name: string }[];
}

export interface PoolInfo {
  pool: string;
  queued: number;
  running: number;
  workers_online: number;
  oldest_queued_at: string | null;
}

export interface Workers {
  workers: WorkerInfo[];
  pools: PoolInfo[];
}

export interface AvailableAction {
  visit_id: string;
  node_id: string;
  node_name: string;
  action: "start" | "close";
  /** For an open ad-hoc sub-process: the inner steps that can be started. */
  steps: StepOption[];
  choose: "none" | "one" | "many";
  outcomes: {
    edge_id: string;
    name: string;
    target_node_id: string;
    target_name: string;
  }[];
  /** Who the state waits for. */
  performer: Performer;
  /** The work handed out for this state, if any. */
  job: Job | null;
  /** Why the state is stuck and needs a person. */
  problem: string | null;
  /** What the state listens for: its own message or signal, and those of the events after an event-based gate. */
  listens: Subscription[];
  /** Boundary events that can take the item away from this state. */
  boundaries: BoundaryOption[];
  /** The item a call activity sent out and waits for. */
  child: ChildItem | null;
  /** Set for one run of a multi-instance or loop action. */
  instance: Instance | null;
  /** For an external action: its request. */
  request?: ExternalRequest;
  /** What the step tells the person to do: its description. */
  description?: string;
  /** The artifacts the step asks for before a person closes it, with what was handed in so far. */
  asks?: AskedArtifact[];
  /** The artifacts handed in earlier that the step uses: the latest of each, or null. */
  uses?: { name: string; document: ArtifactDoc | null }[];
}

/** A document as a step shows it: a file kept by Tracegate, or a link. */
export interface ArtifactDoc {
  id: string;
  name: string;
  kind: "file" | "link";
  url: string | null;
  size: number | null;
  sha256: string | null;
  media_type: string | null;
  author: string;
  created_at: string;
  /** The name it was handed in under. */
  ask?: string;
  /** The step it was handed in at. */
  node_id?: string | null;
  node_name?: string | null;
  visit_id?: string | null;
}

/** One artifact a step asks for (an entry of its `asks`). */
export interface AskedArtifact {
  name: string;
  /** What kind of thing is asked: an artifact to hand in (default), a statement to confirm, or
   * a short answer to type. The last two come with the close, as `answers`. */
  type?: "artifact" | "confirm" | "text";
  description: string;
  required: boolean;
  /** Handed in for it during this stay in the step. */
  documents: ArtifactDoc[];
}

/** A pause in force for a run. */
export interface Pause {
  id: string;
  /** The run that was paused: this one, or one that called it. */
  item_id: string;
  item_name: string;
  inherited: boolean;
  paused_at: string;
  paused_by: string;
  reason: string;
}

/** An inner step of an open ad-hoc sub-process. */
export interface StepOption {
  node_id: string;
  name: string;
  /** How many times it was started so far in this sub-process. */
  started: number;
}

/** An event sub-process that can start while the item is where it is. */
export interface EventSubOption {
  node_id: string;
  name: string;
  start_node_id: string;
  /** timer, message, signal, error, escalation or conditional; `multiple` when its start event has several definitions. */
  event_type: string;
  /** It can also be started by hand. */
  can_start?: boolean;
  /** True when starting it ends everything else in its scope. */
  interrupting: boolean;
  /** The sub-process state it belongs to; null for the top level of the process. */
  scope_visit_id: string | null;
  due_at: string | null;
  /** The message or signal name, the condition, or the error or escalation code; for `multiple`, all of them in words. */
  listens_for: string | null;
}

export interface Subscription {
  id: string;
  item_id: string;
  process_id: string;
  visit_id: string;
  node_id: string;
  node_name: string;
  kind: "message" | "signal" | "condition";
  name: string;
  key: string;
  status: "open" | "fired" | "cancelled";
  created_at: string;
  closed_at: string | null;
}

export interface BoundaryOption {
  node_id: string;
  name: string;
  event_type: string;
  interrupting: boolean;
  due_at: string | null;
  listens_for: string | null;
}

export interface ChildItem {
  item_id: string;
  name: string;
  status: ItemStatus;
  outcome: string;
  process_id: string;
  visit_id: string | null;
  node_id: string | null;
}

/** What sending a message or a signal did. */
export interface Delivery {
  delivered: boolean;
  received_by: Receiver | Receiver[] | null;
  started: {
    item_id: string;
    item_name: string;
    process_id: string;
    process_name: string;
  }[];
  /** A message nobody waited for was kept for as long as its `ttl` says. */
  kept?: boolean;
  /** Starts that need several events and have taken this one: how many of how many have come, for which key. */
  remembered?: {
    process_id: string;
    process_name: string;
    node_id: string;
    node_name: string;
    key: string;
    arrived: number;
    of: number;
  }[];
}

export interface Receiver {
  item_id: string;
  item_name: string;
  node_id: string;
  node_name: string;
}

export interface Tracking {
  /** Something other than a person has work open in the run (a command, a timer, an answer
   * awaited, a run it called that has): false when every open step waits for a person. */
  automated?: boolean;
  current: Visit[];
  pending: Visit[];
  waiting: Visit[];
  /** Open states that only hold the current ones: sub-processes, multi-instance and loop actions, compensations. */
  inside: Visit[];
  /** Items that call activities of this item sent through other processes. */
  children: ChildItem[];
  nodes: Record<string, NodeTrack>;
  edges: Record<string, number>;
  actions: AvailableAction[];
  rework_count: number;
  progress: { visited: number; total: number; percent: number };
  last_activity_at: string | null;
  /** Per node: the latest job there. */
  jobs: Record<string, Job>;
  /** What needs a person's attention; empty when the item is moving or done. */
  problems: string[];
  /** Event sub-processes that can start now. */
  event_subs: EventSubOption[];
}

export type Variables = Record<string, unknown>;

export type ItemStatus = "not_started" | "in_progress" | "completed";

export interface Item {
  id: string;
  process_id: string;
  name: string;
  description: string;
  external_ref: string;
  metadata: Record<string, unknown>;
  variables: Variables;
  status: ItemStatus;
  created_at: string;
  started_at: string | null;
  completed_at: string | null;
  updated_at: string;
  /** Set when a call activity of another item sent this one through its process. */
  parent_item_id: string | null;
  parent_visit_id: string | null;
  /** How a completed item ended when not by reaching its end: "", "cancelled", "stopped" (by a person) or "error:<code>". */
  outcome: string;
  /** Set when the item runs on a snapshot of its definitions. */
  snapshot_id?: string | null;
}

export interface ItemView extends Item {
  process: { id: string; name: string; version: number };
  /** The item whose call activity sent this one out. */
  parent: { item_id: string; name: string; node_name: string | null } | null;
  tracking: Tracking;
  attachments: Record<string, AttachmentCount>;
  /** For a pinned item: what it runs on. */
  snapshot?: Snapshot;
  external_requests?: ExternalRequest[];
  /** In a strict process (one with mandatory actions): its obligations and receipts. */
  gates?: GateReport;
  /** The pause in force for it, if it or the run that called it was paused. */
  paused?: Pause;
  /** The artifacts people handed in at the steps that asked for them, newest first. */
  artifacts?: ArtifactDoc[];
}

export type GateState =
  | "not_reached"
  | "waiting"
  | "running"
  | "blocked"
  | "accepted"
  | "rejected"
  | "stale"
  | "superseded"
  | "cancelled"
  | "closed_without_result"
  /** A person let the run past it: never accepted. */
  | "bypassed";

/** The progress check of a loop's action (`data.progress`). */
export interface ProgressPolicy {
  scope?: string;
  state?: string[];
  measure: string;
  direction?: "decrease" | "increase";
  allowance?: number;
  ceiling: number;
  inputs?: string[];
  unresolved?: string;
  eligible?: string;
}

export interface ProgressMark {
  seq: number;
  epoch: string;
  kind: "entry" | "baseline" | "iteration" | "correction" | "epoch";
  item_id: string;
  visit_id: string | null;
  measure: number | null;
  units: string[] | null;
  unresolved: number | null;
  eligible: number | null;
  verdict: "" | "progress" | "no_progress" | "repeated" | "unmeasured" | "finished" | "stop";
  code: string;
  detail: string;
  ceiling: number | null;
  actor: string;
  at: string;
}

/** What looks like a credential in a revision, found before publication. Never the secret itself. */
export interface ShareFinding {
  object: string;
  kind: string;
  excerpt: string;
  /** In a record: the field it is in. */
  field?: string | null;
  fingerprint?: string;
  detail?: string;
}

/** Evidence the checks could not read: a person publishes or withholds it. */
export interface ShareReviewItem {
  sha256: string;
  name: string;
  size: number;
  why: string;
}

export interface SharePublication {
  seq: number;
  revision: number;
  parent_revision: number | null;
  manifest_sha256: string;
  /** queued → sending → committed; blocked, superseded, cancelled, conflict. */
  state: "blocked" | "queued" | "sending" | "committed" | "superseded" | "cancelled" | "conflict";
  reason: string;
  blocked_by: { findings: ShareFinding[]; review: ShareReviewItem[] } | unknown[] | null;
  attempts: number;
  next_try_at: string | null;
  last_error: string;
  receipt: { revision: number; manifest_sha256: string; committed_at: string } | null;
  created_at: string;
  acked_at: string | null;
  objects: number;
  bytes: number;
}

export interface ShareRequest {
  id: string;
  kind: "link_revoke" | "withdraw";
  target: string;
  state: "pending" | "done";
  attempts: number;
  next_try_at: string | null;
  last_error: string;
  created_at: string;
  done_at: string | null;
}

export interface ShareStatus {
  project_id: string;
  shared: boolean;
  service_url?: string;
  publisher_id?: string;
  auto?: boolean;
  paused?: boolean;
  server_head?: number | null;
  /** The largest file whose bytes are published; a larger one is listed, not sent. */
  max_file_bytes?: number;
  credential?: { present: boolean; kept_in?: string; problem?: string };
  last_success_at?: string | null;
  last_attempt_at?: string | null;
  last_error?: string;
  last_published?: SharePublication | null;
  pending?: number;
  publications?: SharePublication[];
  requests?: ShareRequest[];
}

export interface SharePreview {
  revision: number;
  parts: Record<string, { objects: number; bytes: number; list: { id: string; name: string; kind: string; size: number }[] }>;
  findings: ShareFinding[];
  review: ShareReviewItem[];
  withheld: { sha256: string; name: string; reason: string }[];
  blocked: boolean;
  excluded: string;
}

export interface ShareLink {
  id: string;
  label: string;
  created_at: string;
  revoked_at: string | null;
}

/** What a regrouping would do (`dry_run`), or did. */
export interface StructureResult {
  dry_run: boolean;
  preview: {
    subprocess?: string;
    moved?: string[];
    boundary_events?: string[];
    redirected?: { edge: string; was: string; now: string }[];
    added_nodes?: string[];
    added_edges?: string[];
    removed_nodes?: string[];
    removed_edges?: string[];
    node?: string;
    from?: string | null;
    to?: string | null;
    with?: string[];
    shifted?: boolean;
    flows?: string[];
    variables?: string;
  };
  graph?: Graph;
  process?: Process;
}

/** One state of an item in a trace page: how many it holds, and the child item a call started. */
export interface TraceVisit extends Visit {
  inside: number;
  child_item: string | null;
}

export interface TracePage {
  item_id: string;
  scope_id: string | null;
  visits: TraceVisit[];
  next_after_seq: number | null;
  /** Where the page starts in the scope's list (0: the first state). */
  first_index: number;
  /** Whether there are states before this page; they start after `previous_after_seq` (null: from the start). */
  has_previous: boolean;
  previous_after_seq: number | null;
}

export interface ProgressLoop {
  node_id: string;
  node_name: string;
  policy: ProgressPolicy;
  scope?: string;
  epoch?: string;
  runs?: number;
  ceiling?: number;
  paused?: { code: string; detail: string } | null;
  problem?: string;
  marks?: ProgressMark[];
}

/** A request to let a run past one mandatory step, and what became of it. */
export interface Bypass {
  id: string;
  item_id: string;
  node_id: string;
  node_name: string;
  kind: "action" | "progress";
  waives: unknown;
  /** Why the step held the run back when it was asked for. */
  unmet: string;
  reason: string;
  approval: "same_person" | "another_person";
  state: "requested" | "confirmed" | "approved" | "refused" | "withdrawn";
  requested_by: string;
  requested_via: string;
  requested_at: string;
  confirmed_by: string | null;
  confirmed_at: string | null;
  decided_by: string | null;
  decided_at: string | null;
  note: string;
  /** The touches of people's keys it was confirmed and decided with, when they were asked for. */
  confirmed_touch?: string | null;
  decided_touch?: string | null;
  /** Whether touches were asked for when it was decided (off, bypass or all). */
  key_policy?: string | null;
  /** In a gate report: whether it still lets the run past its step. */
  holds?: boolean;
}

export interface BypassOptions {
  item_id: string;
  status: string;
  /** What holds the run back now, step by step, and whether each may be bypassed. */
  holding: { node_id: string; node_name: string; kind: "action" | "progress"; why: string; allowed: boolean; setting: string; open_request: string | null }[];
  approval: { rule: "same_person" | "another_person"; approvers?: string[] };
  requests: Bypass[];
}

export interface Person {
  name: string;
  role: "owner" | "approver" | "member";
}

/** Whether the changes a person only may make need a touch of a person's key. */
export type KeyPolicy = "off" | "bypass" | "all";

/** A passkey or security key of a person: shown by its fingerprint, never its public key. */
export interface PersonKey {
  id: string;
  person_id: string;
  person: string;
  label: string;
  fingerprint: string;
  alg: number;
  endorsed_by: string | null;
  recovered_with: string | null;
  created_at: string;
  last_used_at: string | null;
  removed_at: string | null;
  removed_by: string | null;
}

export interface PersonKeys {
  keys: PersonKey[];
  rp_id: string;
  policy: KeyPolicy;
  recovery_codes: { person: string; left: number }[];
}

export interface BypassSettings {
  project_id: string;
  bypass: "allowed" | "not_allowed" | "forbidden" | null;
  approval: "same_person" | "another_person";
  rules: { process_id: string; process_name: string; node_id: string | null; allowed: boolean; actor: string; at: string }[];
  people: Person[];
}

export interface GateReport {
  strict: boolean;
  /** Why an item with nothing left open has not completed: the proof its route owes is missing. */
  unfinished?: string[];
  gates: {
    node_id: string;
    node_name: string;
    mandatory: boolean;
    requires: string[];
    state: GateState;
    receipt_id: string | null;
    outcome: string | null;
    cause: string | null;
    blocked: string[] | null;
    /** The approved bypass that lets the run past this step, when one does. */
    bypass_id?: string;
  }[];
  /** Every bypass asked for this run, oldest first. */
  bypasses?: Bypass[];
  /** States held back now, with why. */
  held: { visit_id: string; node_id: string; node_name: string; status: string; why: string[] }[];
  /** Every result kept, oldest first; never deleted. */
  receipts: {
    id: string;
    node_id: string;
    visit_id: string;
    outcome: string;
    accepted: boolean;
    status: "current" | "superseded" | "stale";
    cause: string;
    fingerprint: string;
    manifest: unknown;
    created_at: string;
  }[];
}

export interface ResourceHold {
  id: string;
  /** The step of the work that holds it. */
  node_id: string;
  holder: string;
  holder_kind: "job" | "request";
  operation_id: string | null;
  generation: number;
  item_id: string;
  item_name: string;
  node_name: string;
  key: string;
  mode: "read" | "write" | "slots";
  amount: number;
  /** Why its work's outcome is in doubt; empty when it is not. */
  in_doubt: string;
  since: string;
}

export interface ResourceStatus {
  holds: ResourceHold[];
  waiting: {
    kind: "job" | "request";
    id: string;
    item_id: string;
    item_name: string;
    node_id: string;
    node_name: string;
    position: number;
    since: string;
    waits_for: string[];
  }[];
  capacity: { name: string; slots: number; in_use: number }[];
}

export interface ItemRow extends Item {
  /** The pause in force for it, if any. */
  paused?: Pause | null;
  /** Something other than a person has work open in it: see `Tracking.automated`. */
  automated?: boolean;
  process_name: string;
  current: string[];
  pending: string[];
  progress_percent: number;
  rework_count: number;
  problems: string[];
}

export interface Note {
  id: string;
  scope: "process" | "item";
  process_id: string;
  item_id: string | null;
  node_id: string | null;
  visit_id: string | null;
  body: string;
  author: string;
  created_at: string;
  updated_at: string;
}

export interface Doc {
  id: string;
  scope: "process" | "item";
  process_id: string;
  item_id: string | null;
  node_id: string | null;
  visit_id: string | null;
  name: string;
  description: string;
  kind: "file" | "link";
  url: string | null;
  media_type: string | null;
  size: number | null;
  /** Files: SHA-256 of the content. */
  sha256?: string | null;
  author: string;
  created_at: string;
}

export interface HistoryEvent {
  at: string;
  kind:
    | "entered"
    | "started"
    | "closed"
    | "note"
    | "document"
    | "job"
    | "event"
    | "child";
  node_id: string | null;
  node_name: string | null;
  visit_id: string | null;
  actor: string;
  text: string;
}

export interface StateRef {
  visit_id: string;
  node_id: string;
  node_name: string;
  status: string;
  since: string;
  seconds_in_state: number | null;
  performer: Performer | null;
  job_status: JobStatus | null;
  /** A protected command in doubt: unresolved or blocked. */
  recovery?: string | null;
  /** The request of an external action. */
  request?: {
    status: RequestStatus;
    type: string;
    external_run_id: string | null;
    owner: string | null;
    recovery: string | null;
  } | null;
  /** The message or signal names the state listens for. */
  listens_for?: string[];
  /** The item a call activity sent out. */
  child?: { item_id: string; name: string } | null;
  instance?: Instance | null;
}

export interface OverviewRow {
  item_id: string;
  /** The pause in force for the run, if any. */
  paused?: Pause | null;
  name: string;
  description: string;
  external_ref: string;
  process_id: string;
  process_name: string;
  status: ItemStatus;
  current: StateRef[];
  pending: StateRef[];
  waiting: StateRef[];
  progress: { visited: number; total: number; percent: number };
  rework_count: number;
  problems: string[];
  created_at: string;
  started_at: string | null;
  completed_at: string | null;
  last_activity_at: string | null;
  elapsed_seconds: number | null;
  notes: number;
  documents: number;
  outcome?: string;
  pinned?: boolean;
  parent_item_id?: string | null;
  parent_name?: string | null;
  /** Names of the sub-processes and multi-instance actions the item is inside. */
  inside?: string[];
}

export interface Overview {
  generated_at: string;
  summary: {
    items: number;
    by_status: Record<ItemStatus, number>;
    processes: number;
    rework_loops: number;
    needs_attention: number;
    /** Protected work in doubt that a person has to reconcile. */
    in_doubt?: number;
    /** External requests the outside has not answered yet. */
    external_waiting?: number;
  };
  items: OverviewRow[];
}

export interface ProcessReport {
  process: { id: string; name: string };
  items: {
    total: number;
    not_started: number;
    in_progress: number;
    completed: number;
  };
  nodes: {
    node_id: string;
    name: string;
    kind: string;
    category: Category;
    items_here: Occupant[];
    entries: number;
    rework_entries: number;
    average_seconds: number | null;
    planned_cycle_seconds: number | null;
    planned_wait_seconds: number | null;
  }[];
  value_stream: {
    value_added_seconds: number;
    waiting_seconds: number;
    lead_time_seconds: number;
    efficiency_percent: number | null;
  };
  actual: { completed_items: number; average_lead_time_seconds: number | null };
}

/** A chat provider of the desktop, and whether this user can use it here. */
export interface ChatProvider {
  name: string;
  title: string;
  available: boolean;
  detail: string;
}

export interface ChatSession {
  id: string;
  provider: string;
  allow_changes: boolean;
  busy: boolean;
  events?: ChatEvent[];
}

/** What the person has on screen as they say something to the chat (see the chat crate's
 * `View`): the chat's model is told, so that "this process" or "here" means what is shown. */
export interface ChatView {
  /** The project chosen in the menu bar. */
  project_id?: string;
  /** The process or template whose page is open. */
  process_id?: string;
  /** The item whose page is open. */
  item_id?: string;
  /** Any other page, by the name of its menu entry. */
  page?: string;
}

/** What a conversation shows, in order (see the chat crate's `Event`). */
export type ChatEvent =
  | { type: "user"; text: string }
  | { type: "text"; text: string }
  | {
      type: "tool_call";
      id: string;
      name: string;
      input: unknown;
      changes: boolean;
    }
  | {
      type: "approval";
      id: string;
      call_id: string;
      name: string;
      input: unknown;
    }
  | { type: "decided"; id: string; allowed: boolean }
  | {
      type: "tool_result";
      id: string;
      name: string;
      ok: boolean;
      output: string;
    }
  | { type: "notice"; text: string }
  | { type: "error"; message: string }
  | { type: "done" };

export type Format = "yaml" | "json" | "bpmn";

export class ApiError extends Error {
  constructor(
    public status: number,
    public code: string,
    message: string,
    /** What a key must sign, when the change needs a person's touch. */
    public stepUp?: StepUpAsked,
  ) {
    super(message);
  }
}

type Query = Record<string, string | number | boolean | null | undefined>;

// The desktop answers 401 until the browser holds the session cookie of its current run (it
// gets one from the sign-in link the desktop opens). Whoever shows the sign-in prompt registers here.
let unauthorized: () => void = () => {};
export function onUnauthorized(listener: () => void): () => void {
  unauthorized = listener;
  return () => {
    if (unauthorized === listener) unauthorized = () => {};
  };
}

async function parse<T>(response: Response): Promise<T> {
  const text = await response.text();
  let body: unknown = null;
  try {
    body = text ? JSON.parse(text) : null;
  } catch {
    /* not JSON: handled below */
  }
  if (!response.ok) {
    const err = (
      body as {
        error?: { code?: string; message?: string; step_up?: StepUpAsked };
      } | null
    )?.error;
    if (response.status === 401 && !response.url.endsWith("/api/session"))
      unauthorized();
    throw new ApiError(
      response.status,
      err?.code ?? "error",
      err?.message ?? `The server answered ${response.status}.`,
      err?.step_up,
    );
  }
  return body as T;
}

// A change that must be a person's is answered `step_up_required`: their key is touched, and the
// change is sent once more with the signature.
async function call<T>(
  method: string,
  path: string,
  body?: unknown,
  query?: Query,
): Promise<T> {
  try {
    return await send<T>(method, path, body, query);
  } catch (e) {
    if (!(e instanceof ApiError) || e.code !== "step_up_required" || !e.stepUp)
      throw e;
    const step_up = await touchKey(e.stepUp);
    return send<T>(
      method,
      path,
      { ...((body as object | undefined) ?? {}), step_up },
      query,
    );
  }
}

async function send<T>(
  method: string,
  path: string,
  body?: unknown,
  query?: Query,
): Promise<T> {
  const params = new URLSearchParams();
  for (const [k, v] of Object.entries(query ?? {})) {
    if (v !== undefined && v !== null) params.set(k, String(v));
  }
  const qs = params.size ? `?${params}` : "";
  let response: Response;
  try {
    response = await fetch(`/api${path}${qs}`, {
      method,
      headers:
        body === undefined ? undefined : { "Content-Type": "application/json" },
      body: body === undefined ? undefined : JSON.stringify(body),
    });
  } catch {
    throw new ApiError(
      0,
      "unreachable",
      "The Tracegate server cannot be reached.",
    );
  }
  return parse<T>(response);
}

/** What a note or document hangs on: the definition or one item, optionally one node. */
export interface Target {
  process_id?: string;
  item_id?: string;
  node_id?: string;
  /** With item_id: the stay in the node. */
  visit_id?: string;
}

export const api = {
  chatProviders: () =>
    call<{ providers: ChatProvider[] }>("GET", "/chat/providers").then(
      (r) => r.providers,
    ),
  chatStart: (provider: string) =>
    call<ChatSession>("POST", "/chat/sessions", { provider }),
  chatSession: (id: string) => call<ChatSession>("GET", `/chat/sessions/${id}`),
  chatSend: (id: string, text: string, view?: ChatView) =>
    call<ChatSession>("POST", `/chat/sessions/${id}/messages`, { text, view }),
  chatDecide: (id: string, approval: string, allow: boolean) =>
    call<unknown>("POST", `/chat/sessions/${id}/approvals/${approval}`, {
      allow,
    }),
  chatAllowChanges: (id: string, allow_changes: boolean) =>
    call<ChatSession>("PATCH", `/chat/sessions/${id}`, { allow_changes }),
  chatClose: (id: string) => call<null>("DELETE", `/chat/sessions/${id}`),
  /** The conversation so far, then each event as it happens. */
  chatEvents: (id: string) =>
    new EventSource(`/api/chat/sessions/${id}/events`),
  meta: () => call<Meta>("GET", "/meta/kinds"),

  projects: () =>
    call<{ projects: Project[]; default_project_id: string }>(
      "GET",
      "/projects",
    ),
  projectCreate: (name: string, description?: string) =>
    call<Project>("POST", "/projects", { name, description }),
  projectUpdate: (
    id: string,
    body: { name?: string; description?: string; archived?: boolean },
  ) => call<Project>("PATCH", `/projects/${id}`, body),
  campaigns: (projectId: string) =>
    call<{ campaigns: Campaign[] }>(
      "GET",
      `/projects/${projectId}/campaigns`,
    ).then((r) => r.campaigns),
  campaignCreate: (projectId: string, name: string) =>
    call<Campaign>("POST", `/projects/${projectId}/campaigns`, { name }),

  /** Processes of one project (templates belong to none). */
  processes: (
    kind: "process" | "template" | "all",
    projectId?: string | null,
  ) =>
    call<{ processes: ProcessSummary[] }>("GET", "/processes", undefined, {
      kind,
      project_id: projectId ?? undefined,
    }).then((r) => r.processes),
  process: (id: string) => call<Process>("GET", `/processes/${id}`),
  processCreate: (body: {
    name?: string;
    description?: string;
    is_template?: boolean;
    project_id?: string;
    template_id?: string;
    source?: string;
    format?: Format;
  }) => call<Process>("POST", "/processes", body),
  processUpdate: (
    id: string,
    body: {
      name?: string;
      description?: string;
      graph?: Graph;
      expected_version?: number;
      pin_items?: boolean;
    },
  ) => call<Process>("PATCH", `/processes/${id}`, body),
  processDelete: (id: string, force: boolean) =>
    call<unknown>("DELETE", `/processes/${id}`, undefined, { force }),
  processExport: (id: string, format: Format) =>
    call<{
      source: string;
      file_name: string;
      media_type: string;
      version: number;
    }>("GET", `/processes/${id}/source`, undefined, { format }),
  processImport: (
    id: string,
    source: string,
    format: Format,
    expected_version?: number,
  ) =>
    call<Process>("PUT", `/processes/${id}/source`, {
      source,
      format,
      expected_version,
    }),
  processLayout: (id: string) =>
    call<Process>("POST", `/processes/${id}/layout`, {}),
  processDrawing: (graph: Graph) =>
    call<Drawing>("POST", "/drawing", { graph }),
  templateFromProcess: (id: string, name?: string) =>
    call<Process>("POST", `/processes/${id}/template`, { name }),
  processFromTemplate: (
    templateId: string,
    name: string,
    description?: string,
    projectId?: string | null,
  ) =>
    call<Process>("POST", `/templates/${templateId}/processes`, {
      name,
      description,
      project_id: projectId ?? undefined,
    }),
  processReport: (id: string, asOf?: string) =>
    call<ProcessReport>("GET", `/reports/processes/${id}`, undefined, { as_of: asOf }),

  items: (processId?: string) =>
    call<{ items: ItemRow[] }>("GET", "/items", undefined, {
      process_id: processId,
    }).then((r) => r.items),
  item: (id: string) => call<ItemView>("GET", `/items/${id}`),
  itemCreate: (body: {
    process_id: string;
    name: string;
    description?: string;
    external_ref?: string;
    variables?: Variables;
    start?: boolean;
    /** Run on a snapshot of the definitions. Default: the process's pin_items. */
    pin?: boolean;
    /** A campaign of the process's project. */
    campaign_id?: string;
  }) => call<ItemView>("POST", "/items", body),
  /** `variables` are merged into the item's; a null value removes one. Waiting gates are decided again. */
  itemUpdate: (
    id: string,
    body: {
      name?: string;
      description?: string;
      external_ref?: string;
      variables?: Variables;
      actor?: string;
    },
  ) => call<ItemView>("PATCH", `/items/${id}`, body),
  /** Lets the engine look at the item again, e.g. after the diagram was corrected. */
  itemAdvance: (id: string, actor?: string) =>
    call<ItemView>("POST", `/items/${id}/advance`, { actor }),
  itemDelete: (id: string) => call<unknown>("DELETE", `/items/${id}`),
  /** Runs a mandatory action again on the item's current inputs; the earlier receipts stay. */
  shareStatus: (p: string) => call<ShareStatus>("GET", `/projects/${p}/sharing`),
  shareConfigure: (p: string, service_url: string, credential?: string) =>
    call<{ service_url: string; publisher_id: string }>("PUT", `/projects/${p}/sharing`, { service_url, credential: credential || undefined }),
  sharePreview: (p: string) => call<SharePreview>("GET", `/projects/${p}/sharing/preview`),
  sharePublishNow: (p: string) =>
    call<{ revision: number; state: string; message: string; findings: ShareFinding[]; review: ShareReviewItem[] }>("POST", `/projects/${p}/sharing/publish`, {}),
  shareAuto: (p: string, enabled: boolean) => call<unknown>("PUT", `/projects/${p}/sharing/auto`, { enabled }),
  sharePause: (p: string, paused: boolean) => call<unknown>("PUT", `/projects/${p}/sharing/pause`, { paused }),
  shareFileLimit: (p: string, maxBytes: number) => call<unknown>("PUT", `/projects/${p}/sharing/file-limit`, { max_bytes: maxBytes }),
  shareStop: (p: string) => call<{ cancelled: number; note: string }>("POST", `/projects/${p}/sharing/stop`, {}),
  shareReview: (p: string, subject: string, decision: "publish" | "withhold" | "not_secret", reason: string, actor?: string) =>
    call<unknown>("POST", `/projects/${p}/sharing/reviews`, { subject, decision, reason, actor }),
  shareLinks: (p: string) =>
    call<{ links: ShareLink[]; pending: ShareRequest[]; reachable: boolean; problem?: string }>("GET", `/projects/${p}/sharing/links`),
  shareLinkCreate: (p: string, label: string) =>
    call<{ id: string; label: string; address: string; note: string }>("POST", `/projects/${p}/sharing/links`, { label }),
  shareLinkRotate: (p: string, id: string) =>
    call<{ id: string; address: string; note: string }>("POST", `/projects/${p}/sharing/links/${id}/rotate`, {}),
  shareLinkRevoke: (p: string, id: string) =>
    call<{ state: string; message: string }>("DELETE", `/projects/${p}/sharing/links/${id}`),
  shareWithdraw: (p: string) => call<{ state: string; message: string }>("POST", `/projects/${p}/sharing/withdraw`, {}),
  shareRepair: (p: string) => call<unknown>("POST", `/projects/${p}/sharing/repair`, {}),
  nodeGroup: (processId: string, body: { node_ids: string[]; id?: string; name?: string; dry_run?: boolean; expected_version?: number }) =>
    call<StructureResult>("POST", `/processes/${processId}/groups`, body),
  nodeUngroup: (processId: string, nodeId: string, body: { dry_run?: boolean; expected_version?: number }) =>
    call<StructureResult>("POST", `/processes/${processId}/nodes/${nodeId}/ungroup`, body),
  nodeMove: (processId: string, nodeId: string, body: { parent?: string | null; dry_run?: boolean; expected_version?: number }) =>
    call<StructureResult>("POST", `/processes/${processId}/nodes/${nodeId}/move`, { ...body, parent: body.parent ?? undefined }),
  auditList: (processId: string, beforeId?: number | null, limit = 200) =>
    call<{ entries: AuditEntry[]; next_before_id: number | null; total: number }>("GET", "/audit", undefined, {
      process_id: processId,
      before_id: beforeId ?? undefined,
      limit,
    }),
  itemTrace: (itemId: string, scopeId?: string | null, afterSeq?: number | null, limit?: number, atVisit?: string) =>
    call<TracePage>("GET", `/items/${itemId}/trace`, undefined, {
      scope_id: scopeId ?? undefined,
      after_seq: afterSeq ?? undefined,
      limit,
      at_visit: atVisit,
    }),
  itemProgress: (id: string) => call<{ loops: ProgressLoop[] }>("GET", `/items/${id}/progress`),
  progressResume: (id: string, nodeId: string, reason: string, actor?: string, ceiling?: number) =>
    call<{ resumed: string }>("POST", `/items/${id}/progress/resume`, { node_id: nodeId, reason, actor, ceiling }),
  bypassOptions: (id: string) => call<BypassOptions>("GET", `/items/${id}/bypass`),
  bypassRequest: (id: string, nodeId: string, kind: "action" | "progress", reason: string, actor?: string) =>
    call<Bypass>("POST", `/items/${id}/bypass`, { node_id: nodeId, kind, reason, actor }),
  bypassConfirm: (id: string, typed: string, actor: string) => call<Bypass>("POST", `/bypasses/${id}/confirm`, { typed, actor }),
  bypassApprove: (id: string, actor: string, note?: string) => call<Bypass>("POST", `/bypasses/${id}/approve`, { actor, note }),
  bypassRefuse: (id: string, actor: string, note?: string) => call<Bypass>("POST", `/bypasses/${id}/refuse`, { actor, note }),
  bypassWithdraw: (id: string, actor: string) => call<Bypass>("POST", `/bypasses/${id}/withdraw`, { actor }),
  bypassSettings: (projectId: string) => call<BypassSettings>("GET", `/projects/${projectId}/bypass`),
  bypassConfigure: (projectId: string, change: { bypass?: string; approval?: string }, actor: string) =>
    call<BypassSettings>("PUT", `/projects/${projectId}/bypass`, { ...change, actor }),
  bypassRule: (processId: string, nodeId: string | null, allowed: boolean | null, actor: string) =>
    call<BypassSettings>("PUT", `/processes/${processId}/bypass`, { node_id: nodeId ?? undefined, allowed, actor }),
  personKeys: () => call<PersonKeys>("GET", "/people/keys"),
  /** Makes a key in the browser for a person and adds it (with a touch, when one is asked for). */
  personKeyAdd: async (person: string, label: string, actor: string) => {
    const options = await call<KeyOptions>("POST", "/people/keys/options", { person, actor });
    const made: MadeKey = await makeKey(options);
    return call<PersonKey>("POST", "/people/keys", { ...made, person, label, actor });
  },
  personKeyRemove: (keyId: string, actor: string) =>
    call<PersonKey>("DELETE", `/people/keys/${keyId}`, { actor }),
  personKeysPolicy: (policy: KeyPolicy, actor: string) =>
    call<{ policy: KeyPolicy }>("PUT", "/people/keys/policy", { policy, actor }),
  personRecoveryCodes: (person: string, actor: string) =>
    call<{ person: string; codes: string[]; note: string }>("POST", "/people/recovery-codes", { person, actor }),
  /** A lost key: one of the person's recovery codes, and a new key made in the browser. */
  personRecover: async (person: string, code: string, label: string) => {
    const options = await call<KeyOptions>("POST", "/people/keys/options", { person });
    const made: MadeKey = await makeKey(options);
    return call<PersonKey>("POST", "/people/recover", { ...made, person, label, recovery_secret: code });
  },
  bypassPeople: (name: string, role: Person["role"] | null, actor: string) =>
    call<{ people: Person[] }>("PUT", "/people", { name, role, actor }),
  itemRevalidate: (id: string, nodeId: string, reason: string, actor?: string) =>
    call<ItemView>("POST", `/items/${id}/revalidate`, { node_id: nodeId, reason, actor }),
  itemStart: (id: string) => call<ItemView>("POST", `/items/${id}/start`, {}),
  /** Nothing of the run is handed out, and nobody moves it, until it is resumed. */
  itemPause: (id: string, actor?: string, reason?: string) =>
    call<ItemView>("POST", `/items/${id}/pause`, { actor, reason }),
  itemResume: (id: string, actor?: string) =>
    call<ItemView>("POST", `/items/${id}/resume`, { actor }),
  /** Ends the run for good, as stopped. */
  itemStop: (id: string, actor?: string, reason?: string) =>
    call<ItemView>("POST", `/items/${id}/stop`, { actor, reason }),
  stateStart: (id: string, visitId: string, actor?: string) =>
    call<ItemView>("POST", `/items/${id}/states/start`, {
      visit_id: visitId,
      actor,
    }),
  stateClose: (
    id: string,
    visitId: string,
    outcomes: string[],
    actor?: string,
    note?: string,
    variables?: Variables,
    answers?: Record<string, boolean | string>,
  ) =>
    call<ItemView>("POST", `/items/${id}/states/close`, {
      visit_id: visitId,
      outcomes,
      actor,
      note,
      variables,
      answers,
    }),
  /** Fires a boundary event of an open state by hand: the item takes that event's path. */
  boundaryTake: (
    id: string,
    visitId: string,
    boundaryId: string,
    actor?: string,
    note?: string,
  ) =>
    call<ItemView>("POST", `/items/${id}/states/close`, {
      visit_id: visitId,
      outcome: boundaryId,
      actor,
      note,
    }),
  /** Starts one inner step of an open ad-hoc sub-process. */
  stepStart: (id: string, visitId: string, step: string, actor?: string) =>
    call<ItemView>("POST", `/items/${id}/steps/start`, {
      step,
      visit_id: visitId,
      actor,
    }),
  decisions: () =>
    call<{ decisions: DecisionFile[] }>("GET", "/decisions").then(
      (r) => r.decisions,
    ),
  decision: (id: string) => call<DecisionFileFull>("GET", `/decisions/${id}`),
  decisionImport: (source: string, name?: string) =>
    call<DecisionFile>("POST", "/decisions", { source, name }),
  decisionEvaluate: (id: string, decision: string, variables: Variables) =>
    call<{ decision: { id: string; name: string }; result: unknown }>(
      "POST",
      `/decisions/${id}/evaluate`,
      { decision, variables },
    ),
  decisionDelete: (id: string) => call<unknown>("DELETE", `/decisions/${id}`),
  /** Starts an event sub-process by hand, as if its start event had happened. */
  eventSubStart: (
    id: string,
    eventSub: string,
    visitId: string | null,
    actor?: string,
  ) =>
    call<ItemView>("POST", `/items/${id}/event-subs/start`, {
      event_sub: eventSub,
      visit_id: visitId ?? undefined,
      actor,
    }),
  messagePublish: (body: {
    name: string;
    key?: string;
    item_id?: string;
    variables?: Variables;
    item_name?: string;
    ttl?: string;
    actor?: string;
  }) => call<Delivery>("POST", "/messages", body),
  /** Offers variables to the processes that start on a condition. */
  conditionPublish: (body: {
    variables: Variables;
    item_name?: string;
    actor?: string;
  }) => call<{ started: Delivery["started"] }>("POST", "/conditions", body),
  signalPublish: (body: {
    name: string;
    variables?: Variables;
    actor?: string;
  }) => call<Delivery>("POST", "/signals", body),
  subscriptions: (itemId?: string) =>
    call<{ subscriptions: Subscription[] }>(
      "GET",
      "/subscriptions",
      undefined,
      { item_id: itemId },
    ).then((r) => r.subscriptions),
  /** A run's steps, attempts and waits on one time line, with the runs it called. */
  itemTimeline: (itemId: string) =>
    call<TimelineData & { now: string }>("GET", `/items/${itemId}/timeline`, undefined, { with_children: true }),
  /** The proof of a run (see `tracegate verify`): JSON to keep or hand over. */
  itemProof: (itemId: string) => call<Record<string, unknown>>("GET", `/items/${itemId}/proof`),
  itemHistory: (id: string) =>
    call<{
      visits: Visit[];
      events: HistoryEvent[];
      jobs: Job[];
      subscriptions?: Subscription[];
      children?: ChildItem[];
    }>("GET", `/items/${id}/history`),

  job: (id: string) => call<JobDetail>("GET", `/jobs/${id}`),
  jobReconcile: (id: string, body: ReconcileBody) =>
    call<JobDetail>("POST", `/jobs/${id}/reconcile`, body),
  externalRequest: (id: string) =>
    call<ExternalRequestDetail>("GET", `/external-requests/${id}`),
  externalCancel: (id: string, actor: string, reason: string) =>
    call<ExternalRequestDetail>("POST", `/external-requests/${id}/cancel`, {
      actor,
      reason,
    }),
  externalReconcile: (id: string, body: ReconcileBody) =>
    call<ExternalRequestDetail>(
      "POST",
      `/external-requests/${id}/reconcile`,
      body,
    ),
  jobRetry: (id: string, actor?: string) =>
    call<{ job: Job }>("POST", `/jobs/${id}/retry`, { actor }),
  jobCancel: (id: string, actor?: string) =>
    call<{ job: Job }>("POST", `/jobs/${id}/cancel`, { actor }),
  jobLogUrl: (job: Job) =>
    job.log_document_id
      ? `/api/documents/${job.log_document_id}/content`
      : null,
  workers: () => call<Workers>("GET", "/workers"),
  /** Exchanges the server's access token for a session cookie. */
  session: (token: string) =>
    call<{ ok: boolean }>("POST", "/session", { token }),

  notes: (t: Target) =>
    call<{ notes: Note[] }>("GET", "/notes", undefined, { ...t }).then(
      (r) => r.notes,
    ),
  noteAdd: (t: Target, body: string, author?: string) =>
    call<Note>("POST", "/notes", { ...t, body, author }),
  noteDelete: (id: string) => call<unknown>("DELETE", `/notes/${id}`),
  documents: (t: Target) =>
    call<{ documents: Doc[] }>("GET", "/documents", undefined, { ...t }).then(
      (r) => r.documents,
    ),
  documentAddLink: (t: Target, url: string, name?: string, author?: string, ask?: string) =>
    call<Doc>("POST", "/documents", {
      ...t,
      url,
      name: name || undefined,
      author,
      ask,
    }),
  /** `ask`: hand it in as an artifact an open step of the item asks for. */
  documentUpload: async (t: Target, file: File, author?: string, ask?: string) => {
    const form = new FormData();
    for (const [k, v] of Object.entries({ ...t, author, ask })) {
      if (v) form.set(k, v);
    }
    form.set("file", file);
    return parse<Doc>(
      await fetch("/api/documents/upload", { method: "POST", body: form }),
    );
  },
  documentDelete: (id: string) => call<unknown>("DELETE", `/documents/${id}`),
  documentUrl: (doc: Doc) =>
    doc.kind === "link" ? (doc.url ?? "#") : `/api/documents/${doc.id}/content`,

  storageUsage: () => call<StorageUsage>("GET", "/storage"),
  resourceStatus: (itemId?: string) => call<ResourceStatus>("GET", "/resources", undefined, { item_id: itemId }),
  capacitySet: (name: string, slots: number) => call<unknown>("PUT", `/capacity/${encodeURIComponent(name)}`, { slots }),
  holdRelease: (holdId: string, reason: string, actor?: string) =>
    call<unknown>("POST", `/holds/${holdId}/release`, { reason, actor }),
  storageCollect: (dryRun: boolean) =>
    call<StorageCollect>("POST", "/storage/collect", { dry_run: dryRun }),
  storageVerify: () => call<StorageVerify>("GET", "/storage/verify"),

  dependencies: (projectId?: string | null) =>
    call<{
      checked_at: string;
      unavailable: number;
      dependencies: Dependency[];
    }>("GET", "/reports/dependencies", undefined, {
      project_id: projectId ?? undefined,
    }),
  /** Campaign report (`report_campaign`): one campaign, or every run of a project. */
  campaignReport: (scope: { campaign_id?: string; project_id?: string; as_of?: string; archived?: boolean }) =>
    call<CampaignReportData>("GET", "/reports/campaign", undefined, scope),
  overview: (processId?: string, projectId?: string | null) =>
    call<Overview>("GET", "/reports/overview", undefined, {
      process_id: processId,
      project_id: projectId ?? undefined,
    }),
};
