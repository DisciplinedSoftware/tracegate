import type { GEdge, GNode, Graph, Meta, Performer, Resolved } from "../api";

/** What the diagram needs to know about who performs each state, worked out from the graph as it is on screen. */
export interface Roles {
  /** Per node: who does the work of the state. Undefined while unknown (a node the server has not seen yet). */
  performer: Record<string, Performer | undefined>;
  /** Per node: true when conditions on its outgoing flows let the engine pick the way. */
  decides: Record<string, boolean>;
  /** Flows that are the default of a deciding node: taken when no condition is true. */
  defaults: Set<string>;
  /** Per node: how many flows leave it. */
  outgoing: Record<string, number>;
}

const text = (v: unknown): string => (v === undefined || v === null ? "" : String(v).trim());

const EVENT_KINDS = ["bpmn:startEvent", "bpmn:intermediateEvent", "bpmn:boundaryEvent", "bpmn:endEvent"];
const isObject = (v: unknown): v is Record<string, unknown> => typeof v === "object" && v !== null && !Array.isArray(v);

/** The event definitions of an event that has several (`data.events`); empty when it has one or none. */
export function definitions(node: GNode): Record<string, unknown>[] {
  if (!EVENT_KINDS.includes(node.kind) || !Array.isArray(node.data?.events)) return [];
  return (node.data!.events as unknown[]).filter(isObject);
}

/** An event with several definitions: any of them (multiple), or all of them (parallel multiple). */
export function isMultiple(node: GNode): boolean {
  return definitions(node).length > 0;
}

/** A catching event that waits for every one of its definitions. */
export function needsAll(node: GNode): boolean {
  return isMultiple(node) && node.data?.parallel === true && !throws(node);
}

export function eventType(node: GNode): string {
  if (isMultiple(node)) return "multiple";
  const t = text(node.data?.event_type);
  return t === "none" ? "" : t;
}

/** What an event with several definitions is about, in words: "signal ping, message poke", or joined by "and". */
export function severalText(node: GNode): string {
  const parts = definitions(node).map((d) => {
    const type = text(d.event_type);
    if (type === "conditional") return `condition ${text(d.condition)}`.trim();
    if (type === "timer") return `timer ${text(d.cycle) || text(d.date) || text(d.duration)}`.trim();
    return `${type} ${text(d[type])}`.trim();
  });
  return parts.filter(Boolean).join(needsAll(node) ? " and " : ", ");
}

/** The language a flow's condition is written in: "" (Tracegate's own), feel, javascript, python, groovy, or as written. */
export function edgeLanguage(edge: GEdge): string {
  const written = text(edge.data?.language).toLowerCase();
  const word = written.split(/[/:#]/).filter(Boolean).pop() ?? "";
  if (["", "tracegate", "juel", "el"].includes(word)) return "";
  if (["javascript", "js", "ecmascript", "node", "nodejs", "x-javascript"].includes(word)) return "javascript";
  if (["python", "python3", "py", "jython", "x-python"].includes(word)) return "python";
  if (word === "x-groovy") return "groovy";
  return word;
}

/** A condition a worker has to evaluate, because it is written in a scripting language. */
export function scripted(edge: GEdge): boolean {
  return (edge.condition ?? "").trim() !== "" && !["", "feel"].includes(edgeLanguage(edge));
}

/** Events that make something happen rather than wait for it: end events, and intermediate events set to pass through. */
export function throws(node: GNode): boolean {
  return node.kind === "bpmn:endEvent" || (node.kind === "bpmn:intermediateEvent" && node.auto_complete === true);
}

const CATCHERS = ["bpmn:intermediateEvent", "bpmn:boundaryEvent", "bpmn:startEvent"];

/** How a timer event says when it fires: `cycle`, `date` or `duration`, in the order the engine reads them. */
export function timerSpec(node: GNode): { key: "cycle" | "date" | "duration"; value: string } | null {
  if (!CATCHERS.includes(node.kind) || eventType(node) !== "timer" || throws(node)) return null;
  for (const key of ["cycle", "date", "duration"] as const) {
    const value = text(node.data?.[key]);
    if (value) return { key, value };
  }
  return null;
}

/** The timer's setting as written (a duration, a date or a cycle); empty when the node has no timer. */
export function timerDuration(node: GNode): string {
  return timerSpec(node)?.value ?? "";
}

/** "after 10m", "at 2026-12-24T10:00:00Z", "every R3/PT10M". */
export function timerText(node: GNode): string {
  const spec = timerSpec(node);
  if (!spec) return "";
  return spec.key === "duration" ? `after ${spec.value}` : spec.key === "date" ? `at ${spec.value}` : `every ${spec.value}`;
}

/** The text of a script a worker runs (not Tracegate's own `set` lines), when the task has no command. */
export function scriptOf(node: GNode): string {
  if ((node.run?.command ?? "").trim() !== "") return "";
  // A FEEL script is an expression the engine works out itself.
  if (text(node.data?.script_format).toLowerCase() === "feel") return "";
  return typeof node.data?.script === "string" && node.data.script.trim() !== "" ? node.data.script : "";
}

export type SubFlavour = "plain" | "event" | "transaction" | "adhoc";

/** Which kind of sub-process a node is. */
export function subFlavour(node: GNode): SubFlavour {
  if (node.kind !== "bpmn:subProcess") return "plain";
  const d = node.data ?? {};
  return d.triggered_by_event === true ? "event" : d.transaction === true ? "transaction" : d.ad_hoc === true ? "adhoc" : "plain";
}

/** Whether a node is the start event of an event sub-process. */
export function startsEventSub(graph: Graph, node: GNode): boolean {
  if (node.kind !== "bpmn:startEvent" || !node.parent) return false;
  const parent = graph.nodes.find((n) => n.id === node.parent);
  return !!parent && subFlavour(parent) === "event";
}

/** What a catching node listens for, e.g. "message 'paid'"; empty when it listens for nothing by name. */
export function listensFor(node: GNode): string {
  const type = eventType(node);
  const commanded = (node.run?.command ?? "").trim() !== "" || scriptOf(node) !== "";
  const catches = (CATCHERS.includes(node.kind) && !throws(node)) || (node.kind === "bpmn:task" && node.data?.task_type === "receive" && !commanded);
  if (!catches) return "";
  if (isMultiple(node)) return severalText(node);
  if (node.kind === "bpmn:task") return text(node.data?.message) ? `message '${text(node.data?.message)}'` : "";
  if (type === "message" || type === "signal") return text(node.data?.[type]) ? `${type} '${text(node.data?.[type])}'` : "";
  if (type === "conditional") return text(node.data?.condition) ? `condition ${text(node.data?.condition)}` : "";
  return "";
}

/**
 * The server resolves performers for the saved diagram. While editing, the picture follows the
 * local graph at once: a command, a timer duration or a condition changes the marker before it is saved.
 */
export function roles(graph: Graph, meta: Meta, resolved: Record<string, Resolved>): Roles {
  const flowKinds = new Set(meta.edge_kinds.filter((k) => k.flow).map((k) => k.id));
  const category = new Map(meta.node_kinds.map((k) => [k.id, k.category]));
  const flowsItems = (n: GNode | undefined) => !!n && category.get(n.kind) !== "artifact" && category.get(n.kind) !== "container";
  const byId = new Map(graph.nodes.map((n) => [n.id, n]));
  const outs: Record<string, GEdge[]> = {};
  for (const e of graph.edges) {
    if (flowKinds.has(e.kind) && flowsItems(byId.get(e.source)) && flowsItems(byId.get(e.target))) (outs[e.source] ??= []).push(e);
  }
  const hasChildren = new Set(graph.nodes.map((n) => n.parent).filter(Boolean) as string[]);
  const out: Roles = { performer: {}, decides: {}, defaults: new Set(), outgoing: {} };
  for (const n of graph.nodes) {
    const cat = category.get(n.kind);
    const mine = outs[n.id] ?? [];
    const conditional = mine.filter((e) => (e.condition ?? "").trim() !== "");
    const decides = n.auto_complete !== false && conditional.length > 0;
    out.decides[n.id] = decides;
    out.outgoing[n.id] = mine.length;
    if (decides && n.kind !== "bpmn:parallelGateway" && mine.length - conditional.length === 1) {
      out.defaults.add(mine.find((e) => (e.condition ?? "").trim() === "")!.id);
    }
    const saved = resolved[n.id];
    const type = eventType(n);
    const commanded = cat === "action" && ((n.run?.command ?? "").trim() !== "" || scriptOf(n) !== "");
    let performer: Performer | undefined;
    if (n.kind === "bpmn:subProcess" && hasChildren.has(n.id)) performer = "steps";
    else if (n.kind === "bpmn:callActivity" && text(n.data?.called_process)) performer = "process";
    else if (cat === "action" && isObject(n.data?.external)) performer = "external";
    else if (commanded) performer = "worker";
    else if (n.kind === "bpmn:boundaryEvent" || (cat === "event" && throws(n))) performer = "engine";
    else if (cat === "gate" && decides && mine.length > 1 && mine.some(scripted)) performer = "worker"; // a worker evaluates its conditions
    else if (timerSpec(n)) performer = "timer";
    else if (cat === "event" && isMultiple(n)) performer = "event";
    else if (n.kind === "bpmn:eventBasedGateway" || (listensFor(n) && !(n.kind === "bpmn:startEvent" && type === "conditional")) || (n.kind === "bpmn:intermediateEvent" && type === "conditional"))
      performer = "event";
    else if (cat === "action" && isObject(n.data?.set) && Object.keys(n.data!.set as object).length > 0) performer = "engine";
    else if (cat === "action" && (isObject(n.data?.decision) || text(n.data?.decision_ref))) performer = "engine";
    else if (cat === "action" && n.data?.task_type === "script" && text(n.data?.script_format).toLowerCase() === "feel" && text(n.data?.script)) performer = "engine";
    else if (cat === "action" && n.data?.task_type === "send" && text(n.data?.message)) performer = "engine";
    else if (decides && mine.length > 1 && cat === "gate") performer = "engine"; // out of an action, conditions only pick the way once its work is done
    else if (!saved) performer = undefined;
    else if (["worker", "timer", "event", "process", "steps", "external"].includes(saved.performer)) performer = "person"; // removed here, not saved yet
    else if (saved.decides && cat === "gate") performer = mine.length > 1 ? "person" : "engine";
    else performer = saved.performer;
    out.performer[n.id] = performer;
  }
  return out;
}
