// Typed client for the Tracegate REST API. The UI keeps no data of its own:
// everything shown comes from, and every change goes to, these calls.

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
  model: { decisions?: { id: string; name: string; logic: DmnLogic | null }[]; [more: string]: unknown };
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
export type Performer = "person" | "worker" | "timer" | "engine" | "event" | "process" | "steps";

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

export type JobStatus = "queued" | "running" | "succeeded" | "failed" | "cancelled";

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
    cycle?: { repeat: number | null; every: number | { months: number; seconds: number } | { cron: string }; fired: number } | null;
    /** The job asks a worker for the conditions of the state's flows written in a scripting language. */
    conditions?: boolean;
    /** With `conditions`: the one condition is the state's own (`loop`, `completion`, `event:<part>`). */
    asks?: string;
    after_work?: boolean;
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
  outcomes: { edge_id: string; name: string; target_node_id: string; target_name: string }[];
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
  started: { item_id: string; item_name: string; process_id: string; process_name: string }[];
  /** A message nobody waited for was kept for as long as its `ttl` says. */
  kept?: boolean;
  /** Starts that need several events and have taken this one: how many of how many have come, for which key. */
  remembered?: { process_id: string; process_name: string; node_id: string; node_name: string; key: string; arrived: number; of: number }[];
}

export interface Receiver {
  item_id: string;
  item_name: string;
  node_id: string;
  node_name: string;
}

export interface Tracking {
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
  /** How a completed item ended when not by reaching its end: "", "cancelled" or "error:<code>". */
  outcome: string;
}

export interface ItemView extends Item {
  process: { id: string; name: string; version: number };
  /** The item whose call activity sent this one out. */
  parent: { item_id: string; name: string; node_name: string | null } | null;
  tracking: Tracking;
  attachments: Record<string, AttachmentCount>;
}

export interface ItemRow extends Item {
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
  author: string;
  created_at: string;
}

export interface HistoryEvent {
  at: string;
  kind: "entered" | "started" | "closed" | "note" | "document" | "job" | "event" | "child";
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
  /** The message or signal names the state listens for. */
  listens_for?: string[];
  /** The item a call activity sent out. */
  child?: { item_id: string; name: string } | null;
  instance?: Instance | null;
}

export interface OverviewRow {
  item_id: string;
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
  parent_item_id?: string | null;
  parent_name?: string | null;
  /** Names of the sub-processes and multi-instance actions the item is inside. */
  inside?: string[];
}

export interface Overview {
  generated_at: string;
  summary: { items: number; by_status: Record<ItemStatus, number>; processes: number; rework_loops: number; needs_attention: number };
  items: OverviewRow[];
}

export interface ProcessReport {
  process: { id: string; name: string };
  items: { total: number; not_started: number; in_progress: number; completed: number };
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

export type Format = "yaml" | "json" | "bpmn";

export class ApiError extends Error {
  constructor(
    public status: number,
    public code: string,
    message: string,
  ) {
    super(message);
  }
}

type Query = Record<string, string | number | boolean | null | undefined>;

// A server started with --token answers 401 until the browser holds its session cookie.
// Whoever shows the token prompt registers here.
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
    const err = (body as { error?: { code?: string; message?: string } } | null)?.error;
    if (response.status === 401 && !response.url.endsWith("/api/session")) unauthorized();
    throw new ApiError(response.status, err?.code ?? "error", err?.message ?? `The server answered ${response.status}.`);
  }
  return body as T;
}

async function call<T>(method: string, path: string, body?: unknown, query?: Query): Promise<T> {
  const params = new URLSearchParams();
  for (const [k, v] of Object.entries(query ?? {})) {
    if (v !== undefined && v !== null) params.set(k, String(v));
  }
  const qs = params.size ? `?${params}` : "";
  let response: Response;
  try {
    response = await fetch(`/api${path}${qs}`, {
      method,
      headers: body === undefined ? undefined : { "Content-Type": "application/json" },
      body: body === undefined ? undefined : JSON.stringify(body),
    });
  } catch {
    throw new ApiError(0, "unreachable", "The Tracegate server cannot be reached.");
  }
  return parse<T>(response);
}

/** What a note or document hangs on: the definition or one item, optionally one node. */
export interface Target {
  process_id?: string;
  item_id?: string;
  node_id?: string;
}

export const api = {
  meta: () => call<Meta>("GET", "/meta/kinds"),

  processes: (kind: "process" | "template" | "all") =>
    call<{ processes: ProcessSummary[] }>("GET", "/processes", undefined, { kind }).then((r) => r.processes),
  process: (id: string) => call<Process>("GET", `/processes/${id}`),
  processCreate: (body: {
    name?: string;
    description?: string;
    is_template?: boolean;
    template_id?: string;
    source?: string;
    format?: Format;
  }) => call<Process>("POST", "/processes", body),
  processUpdate: (
    id: string,
    body: { name?: string; description?: string; graph?: Graph; expected_version?: number },
  ) => call<Process>("PATCH", `/processes/${id}`, body),
  processDelete: (id: string, force: boolean) => call<unknown>("DELETE", `/processes/${id}`, undefined, { force }),
  processExport: (id: string, format: Format) =>
    call<{ source: string; file_name: string; media_type: string; version: number }>(
      "GET",
      `/processes/${id}/source`,
      undefined,
      { format },
    ),
  processImport: (id: string, source: string, format: Format, expected_version?: number) =>
    call<Process>("PUT", `/processes/${id}/source`, { source, format, expected_version }),
  processLayout: (id: string) => call<Process>("POST", `/processes/${id}/layout`, {}),
  processDrawing: (graph: Graph) => call<Drawing>("POST", "/drawing", { graph }),
  templateFromProcess: (id: string, name?: string) =>
    call<Process>("POST", `/processes/${id}/template`, { name }),
  processFromTemplate: (templateId: string, name: string, description?: string) =>
    call<Process>("POST", `/templates/${templateId}/processes`, { name, description }),
  processReport: (id: string) => call<ProcessReport>("GET", `/reports/processes/${id}`),

  items: (processId?: string) =>
    call<{ items: ItemRow[] }>("GET", "/items", undefined, { process_id: processId }).then((r) => r.items),
  item: (id: string) => call<ItemView>("GET", `/items/${id}`),
  itemCreate: (body: {
    process_id: string;
    name: string;
    description?: string;
    external_ref?: string;
    variables?: Variables;
    start?: boolean;
  }) => call<ItemView>("POST", "/items", body),
  /** `variables` are merged into the item's; a null value removes one. Waiting gates are decided again. */
  itemUpdate: (id: string, body: { name?: string; description?: string; external_ref?: string; variables?: Variables; actor?: string }) =>
    call<ItemView>("PATCH", `/items/${id}`, body),
  /** Lets the engine look at the item again, e.g. after the diagram was corrected. */
  itemAdvance: (id: string, actor?: string) => call<ItemView>("POST", `/items/${id}/advance`, { actor }),
  itemDelete: (id: string) => call<unknown>("DELETE", `/items/${id}`),
  itemStart: (id: string) => call<ItemView>("POST", `/items/${id}/start`, {}),
  stateStart: (id: string, visitId: string, actor?: string) =>
    call<ItemView>("POST", `/items/${id}/states/start`, { visit_id: visitId, actor }),
  stateClose: (id: string, visitId: string, outcomes: string[], actor?: string, note?: string, variables?: Variables) =>
    call<ItemView>("POST", `/items/${id}/states/close`, { visit_id: visitId, outcomes, actor, note, variables }),
  /** Fires a boundary event of an open state by hand: the item takes that event's path. */
  boundaryTake: (id: string, visitId: string, boundaryId: string, actor?: string, note?: string) =>
    call<ItemView>("POST", `/items/${id}/states/close`, { visit_id: visitId, outcome: boundaryId, actor, note }),
  /** Starts one inner step of an open ad-hoc sub-process. */
  stepStart: (id: string, visitId: string, step: string, actor?: string) =>
    call<ItemView>("POST", `/items/${id}/steps/start`, { step, visit_id: visitId, actor }),
  decisions: () => call<{ decisions: DecisionFile[] }>("GET", "/decisions").then((r) => r.decisions),
  decision: (id: string) => call<DecisionFileFull>("GET", `/decisions/${id}`),
  decisionImport: (source: string, name?: string) => call<DecisionFile>("POST", "/decisions", { source, name }),
  decisionEvaluate: (id: string, decision: string, variables: Variables) =>
    call<{ decision: { id: string; name: string }; result: unknown }>("POST", `/decisions/${id}/evaluate`, { decision, variables }),
  decisionDelete: (id: string) => call<unknown>("DELETE", `/decisions/${id}`),
  /** Starts an event sub-process by hand, as if its start event had happened. */
  eventSubStart: (id: string, eventSub: string, visitId: string | null, actor?: string) =>
    call<ItemView>("POST", `/items/${id}/event-subs/start`, { event_sub: eventSub, visit_id: visitId ?? undefined, actor }),
  messagePublish: (body: { name: string; key?: string; item_id?: string; variables?: Variables; item_name?: string; ttl?: string; actor?: string }) =>
    call<Delivery>("POST", "/messages", body),
  /** Offers variables to the processes that start on a condition. */
  conditionPublish: (body: { variables: Variables; item_name?: string; actor?: string }) =>
    call<{ started: Delivery["started"] }>("POST", "/conditions", body),
  signalPublish: (body: { name: string; variables?: Variables; actor?: string }) => call<Delivery>("POST", "/signals", body),
  subscriptions: (itemId?: string) =>
    call<{ subscriptions: Subscription[] }>("GET", "/subscriptions", undefined, { item_id: itemId }).then((r) => r.subscriptions),
  itemHistory: (id: string) =>
    call<{ visits: Visit[]; events: HistoryEvent[]; jobs: Job[]; subscriptions?: Subscription[]; children?: ChildItem[] }>("GET", `/items/${id}/history`),

  jobRetry: (id: string, actor?: string) => call<{ job: Job }>("POST", `/jobs/${id}/retry`, { actor }),
  jobCancel: (id: string, actor?: string) => call<{ job: Job }>("POST", `/jobs/${id}/cancel`, { actor }),
  jobLogUrl: (job: Job) => (job.log_document_id ? `/api/documents/${job.log_document_id}/content` : null),
  workers: () => call<Workers>("GET", "/workers"),
  /** Exchanges the server's access token for a session cookie. */
  session: (token: string) => call<{ ok: boolean }>("POST", "/session", { token }),

  notes: (t: Target) => call<{ notes: Note[] }>("GET", "/notes", undefined, { ...t }).then((r) => r.notes),
  noteAdd: (t: Target, body: string, author?: string) => call<Note>("POST", "/notes", { ...t, body, author }),
  noteDelete: (id: string) => call<unknown>("DELETE", `/notes/${id}`),
  documents: (t: Target) =>
    call<{ documents: Doc[] }>("GET", "/documents", undefined, { ...t }).then((r) => r.documents),
  documentAddLink: (t: Target, url: string, name?: string, author?: string) =>
    call<Doc>("POST", "/documents", { ...t, url, name: name || undefined, author }),
  documentUpload: async (t: Target, file: File, author?: string) => {
    const form = new FormData();
    for (const [k, v] of Object.entries({ ...t, author })) {
      if (v) form.set(k, v);
    }
    form.set("file", file);
    return parse<Doc>(await fetch("/api/documents/upload", { method: "POST", body: form }));
  },
  documentDelete: (id: string) => call<unknown>("DELETE", `/documents/${id}`),
  documentUrl: (doc: Doc) => (doc.kind === "link" ? (doc.url ?? "#") : `/api/documents/${doc.id}/content`),

  overview: (processId?: string) => call<Overview>("GET", "/reports/overview", undefined, { process_id: processId }),
};
