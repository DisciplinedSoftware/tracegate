// The parts of the properties panel that make BPMN elements execute: what an event is about, which
// process a call activity calls, how often an action runs, and what a script task sets.
import { useState, type ReactNode } from "react";
import { useQuery } from "@tanstack/react-query";
import { api, type DecisionOutput, type DecisionTable, type ExternalSpec, type GNode, type Graph, type LoopSpec, type MultiInstance, type OutcomeSpec, type ProgressPolicy, type ResultContract, type RunSpec } from "../api";
import { useProject } from "../project";
import { definitions, eventType, isMultiple, startsEventSub, subFlavour, throws, timerSpec, type SubFlavour } from "../diagram/performer";

export function Field({ label, hint, children }: { label: string; hint?: ReactNode; children: ReactNode }) {
  return (
    <label className="field">
      <span>{label}</span>
      {children}
      {hint && <small className="muted">{hint}</small>}
    </label>
  );
}

const text = (v: unknown): string => (v === undefined || v === null ? "" : String(v));

const LANGUAGES: [string, string][] = [
  ["", "Tracegate's expressions"],
  ["feel", "FEEL"],
  ["javascript", "JavaScript"],
  ["python", "Python"],
  ["groovy", "Groovy"],
];
const INTERPRETER: Record<string, string> = { javascript: "node", python: "python3", groovy: "groovy" };

/** The language a condition of the element itself is written in (a loop, a completion, an event). */
function LanguageField({ label, value, onChange, scripts = true }: { label: string; value: string; onChange: (language: string) => void; scripts?: boolean }) {
  const offered = LANGUAGES.filter(([id]) => scripts || !INTERPRETER[id]);
  const known = offered.some(([id]) => id === value);
  return (
    <Field
      label={label}
      hint={
        INTERPRETER[value] && scripts
          ? `A worker works it out with ${INTERPRETER[value]} each time it is looked at; the item's variables are names in it, and the answer is no variable.`
          : value === "feel"
            ? "FEEL: positions in a list count from 1, and a variable that is not set is null."
            : known
              ? undefined
              : `Conditions written in '${value}' are not evaluated here: it never holds.`
      }
    >
      <select value={value} aria-label={label} onChange={(e) => onChange(e.target.value)}>
        {offered.map(([id, name]) => (
          <option key={id} value={id}>
            {name}
          </option>
        ))}
        {!known && <option value={value}>{value} (not evaluated)</option>}
      </select>
    </Field>
  );
}

/** What a thrown message or signal carries: nothing, everything the state sees, or named values. */
function PayloadField({ data, set, what }: { data: Record<string, unknown>; set: SetData; what: string }) {
  const payload = data.payload;
  const mode = payload === "all" ? "all" : payload && typeof payload === "object" ? "some" : "none";
  const [lines, setLines] = useState(() => (mode === "some" ? setText(payload) : ""));
  const [some, setSome] = useState(mode === "some");
  return (
    <>
      <Field label="Carries" hint={`Variables the ${what} brings along: they are set on the item that takes it, or on the one it starts.`}>
        <select
          value={some ? "some" : mode}
          aria-label="Carries"
          onChange={(e) => {
            setSome(e.target.value === "some");
            set({ payload: e.target.value === "all" ? "all" : e.target.value === "some" ? parseSet(lines) : undefined });
          }}
        >
          <option value="none">No variables</option>
          <option value="all">All variables it sees</option>
          <option value="some">These</option>
        </select>
      </Field>
      {some && (
        <Field label="Carried variables" hint="One name = expression per line, e.g. amount = total * 2.">
          <textarea
            className="mono"
            value={lines}
            rows={2}
            spellCheck={false}
            aria-label="Carried variables"
            onChange={(e) => {
              setLines(e.target.value);
              set({ payload: parseSet(e.target.value) });
            }}
          />
        </Field>
      )}
    </>
  );
}

/** Sets or removes keys of `node.data`; `undefined`, `""` and `false` remove a key unless told to keep `false`. */
export type SetData = (change: Record<string, unknown>) => void;

export function dataSetter(node: GNode, onNode: (change: Partial<GNode>) => void): SetData {
  return (change) => {
    const next: Record<string, unknown> = { ...(node.data ?? {}) };
    for (const [key, value] of Object.entries(change)) {
      if (value === undefined || value === "") delete next[key];
      else next[key] = value;
    }
    onNode({ data: Object.keys(next).length ? next : undefined });
  };
}

const EVENT_TYPES: [string, string][] = [
  ["", "None"],
  ["timer", "Timer"],
  ["message", "Message"],
  ["signal", "Signal"],
  ["conditional", "Condition"],
  ["error", "Error"],
  ["escalation", "Escalation"],
  ["compensation", "Compensation"],
  ["cancel", "Cancel"],
  ["link", "Link"],
  ["terminate", "Terminate"],
];

/** What belongs to one event definition (as opposed to the event as a whole). */
const DEFINITION_KEYS = ["event_type", "message", "correlation_key", "ttl", "payload", "signal", "duration", "date", "cycle", "condition", "language", "check_every", "error", "escalation", "link", "activity"];

/** Which event types make sense where. */
function typesFor(node: GNode, graph: Graph): string[] {
  switch (node.kind) {
    case "bpmn:startEvent":
      // The start of an event sub-process needs an event; the start of a process may have one.
      if (startsEventSub(graph, node)) return ["timer", "message", "signal", "conditional", "error", "escalation", "compensation"];
      return node.parent ? [""] : ["", "message", "signal", "timer", "conditional"];
    case "bpmn:endEvent":
      return ["", "message", "signal", "error", "escalation", "compensation", "cancel", "terminate"];
    case "bpmn:boundaryEvent":
      return ["timer", "message", "signal", "conditional", "error", "escalation", "cancel", "compensation"];
    default:
      return throws(node) ? ["", "message", "signal", "escalation", "compensation", "link"] : ["", "timer", "message", "signal", "conditional", "link"];
  }
}

export function EventFields({ node, graph, onNode }: { node: GNode; graph: Graph; onNode: (change: Partial<GNode>) => void }) {
  const data = node.data ?? {};
  const set = dataSetter(node, onNode);
  const type = eventType(node);
  const acts = throws(node);
  const boundary = node.kind === "bpmn:boundaryEvent";
  const host = boundary ? graph.nodes.find((n) => n.id === node.attached_to) : undefined;
  const eventSub = startsEventSub(graph, node);
  const eventSubName = eventSub ? graph.nodes.find((n) => n.id === node.parent)?.name || node.parent : "";
  const several = isMultiple(node);
  const allowed = typesFor(node, graph);
  const options = EVENT_TYPES.filter(([id]) => allowed.includes(id) || (id === type && !several));
  const types = several ? definitions(node).map((d) => text(d.event_type)) : [type];
  return (
    <div className="bpmn-fields">
      <h4>Event</h4>
      {boundary && (
        <p className="muted small">
          Sits on <strong>{host?.name || node.attached_to}</strong>. While that is open and this event happens, the item leaves along this
          event's flow.
        </p>
      )}
      {eventSub && (
        <p className="muted small">
          Starts the event sub-process <strong>{eventSubName}</strong> when this event happens while the {graph.nodes.find((n) => n.id === node.parent)?.parent ? "sub-process" : "process"} around it is open.
        </p>
      )}
      {node.kind === "bpmn:intermediateEvent" && (
        <Field label="This event" hint={acts ? "The item passes through, and the event happens." : "The item waits here until the event happens."}>
          <select
            value={acts ? "throw" : "catch"}
            onChange={(e) => {
              const next = e.target.value === "throw";
              // Types that only make sense one way round are dropped with the switch.
              const keep = next ? !["timer", "conditional"].includes(type) : !["escalation", "compensation"].includes(type);
              const nextData = { ...data };
              if (!keep) delete nextData.event_type;
              onNode({ auto_complete: next ? true : undefined, data: Object.keys(nextData).length ? nextData : undefined });
            }}
          >
            <option value="catch">Waits for something (catch)</option>
            <option value="throw">Makes something happen (throw)</option>
          </select>
        </Field>
      )}
      <Field label="Event type" hint={several ? (acts ? "It makes all of them happen." : "Several things it waits for.") : undefined}>
        <select
          value={several ? "multiple" : type}
          onChange={(e) => {
            const next = e.target.value;
            const shared: Record<string, unknown> = { ...data };
            for (const key of [...DEFINITION_KEYS, "events", "parallel"]) delete shared[key];
            if (next === "multiple") {
              // What the event was about so far becomes the first of its definitions.
              const first: Record<string, unknown> = {};
              for (const key of DEFINITION_KEYS) if (data[key] !== undefined) first[key] = data[key];
              const others = allowed.filter((t) => t !== "" && t !== first.event_type);
              const events = first.event_type ? [first, { event_type: others[0] ?? "signal" }] : [{ event_type: others[0] ?? "message" }, { event_type: others[1] ?? "signal" }];
              onNode({ data: { ...shared, events } });
            } else if (several) {
              // Back to one definition: the one of that type is kept.
              const kept = definitions(node).find((d) => d.event_type === next) ?? (next ? { event_type: next } : {});
              const nextData = { ...shared, ...kept };
              onNode({ data: Object.keys(nextData).length ? nextData : undefined });
            } else {
              set({ event_type: next });
            }
          }}
        >
          {options.map(([id, label]) => (
            <option key={id} value={id}>
              {label}
            </option>
          ))}
          {allowed.filter((t) => t !== "").length > 1 && <option value="multiple">Several (multiple)</option>}
        </select>
      </Field>
      {several ? (
        <SeveralFields node={node} graph={graph} set={set} allowed={allowed.filter((t) => t !== "")} />
      ) : (
        <DefinitionFields node={node} graph={graph} set={set} />
      )}
      {several && !acts && (
        <label className="check-field">
          <input type="checkbox" checked={data.parallel === true} onChange={(e) => set({ parallel: e.target.checked ? true : undefined })} />
          <span>
            Needs all of them (unchecked: any one of them is enough)
            {node.kind === "bpmn:startEvent" && !eventSub ? ". As the start of the process: the item is created when all have come, remembered per correlation key until then." : ""}
          </span>
        </label>
      )}
      {eventSub && !types.some((t) => ["error", "compensation"].includes(t)) && (
        <label className="check-field">
          <input type="checkbox" checked={data.interrupting !== false} onChange={(e) => set({ interrupting: e.target.checked ? undefined : false })} />
          <span>Interrupts: ends everything else in its scope (unchecked: runs beside the rest, as often as the event comes)</span>
        </label>
      )}
      {boundary && !types.some((t) => ["error", "compensation", "cancel"].includes(t)) && (
        <label className="check-field">
          <input type="checkbox" checked={data.interrupting !== false} onChange={(e) => set({ interrupting: e.target.checked ? undefined : false })} />
          <span>Interrupts the action (unchecked: the action goes on and this path is added)</span>
        </label>
      )}
    </div>
  );
}

/** The fields of one event definition: what it waits for, or what it makes happen. */
function DefinitionFields({ node, graph, set, correlate }: { node: GNode; graph: Graph; set: SetData; correlate?: boolean }) {
  const data = node.data ?? {};
  const type = text(data.event_type) === "none" ? "" : text(data.event_type);
  const acts = throws(node);
  const boundary = node.kind === "bpmn:boundaryEvent";
  const start = node.kind === "bpmn:startEvent";
  const host = boundary ? graph.nodes.find((n) => n.id === node.attached_to) : undefined;
  const eventSub = startsEventSub(graph, node);
  // Actions of the same sub-process that have something to undo them.
  const undoable = graph.nodes.filter(
    (n) => (n.parent ?? "") === (node.parent ?? "") && graph.nodes.some((b) => b.attached_to === n.id && b.data?.event_type === "compensation"),
  );
  return (
    <>
      {type === "timer" && <TimerFields node={node} set={set} where={boundary ? "boundary" : eventSub ? "event-sub" : start ? "start" : "event"} />}
      {type === "message" && (
        <>
          <Field
            label="Message name"
            hint={
              acts
                ? "Sent to the one state that waits for a message of this name."
                : start
                  ? "A message of this name that nobody waits for starts a new item here."
                  : "Waits for a message of this name (API, MCP, or a message event of another item). Without a name, a person closes it."
            }
          >
            <input className="mono" value={text(data.message)} placeholder="payment" spellCheck={false} onChange={(e) => set({ message: e.target.value })} />
          </Field>
          {(!start || eventSub || correlate) && (
            <Field
              label="Correlation key"
              hint={acts ? "Sent with the message, so the right receiver takes it. ${name} is replaced by the item variable." : "Only a message with this key is taken. ${name} is replaced by the item variable. Empty takes any."}
            >
              <input className="mono" value={text(data.correlation_key)} placeholder="${order_id}" spellCheck={false} onChange={(e) => set({ correlation_key: e.target.value })} />
            </Field>
          )}
          {acts && (
            <Field label="Keep for" hint="How long the message is kept when nobody waits for it yet, e.g. 10m. Empty: as long as the server keeps messages by default (not at all, unless it was started with --message-ttl).">
              <input value={text(data.ttl)} placeholder="server default" onChange={(e) => set({ ttl: e.target.value })} />
            </Field>
          )}
          {acts && <PayloadField key={`payload-${node.id}`} data={data} set={set} what="message" />}
        </>
      )}
      {type === "signal" && (
        <>
          <Field label="Signal name" hint={acts ? "Broadcast to every state that waits for this signal." : "Waits for a signal of this name. Without a name, a person closes it."}>
            <input className="mono" value={text(data.signal)} placeholder="release" spellCheck={false} onChange={(e) => set({ signal: e.target.value })} />
          </Field>
          {acts && <PayloadField key={`payload-${node.id}`} data={data} set={set} what="signal" />}
        </>
      )}
      {type === "error" && (
        <Field
          label="Error code"
          hint={
            acts
              ? "Ends the sub-process (or the item) with this error. A boundary event for it takes over."
              : "Catches this error from the action: a failed command, or an error end event inside. Empty catches any error."
          }
        >
          <input className="mono" value={text(data.error)} placeholder={acts ? "UNPORTABLE" : "any"} spellCheck={false} onChange={(e) => set({ error: e.target.value })} />
        </Field>
      )}
      {type === "escalation" && (
        <Field label="Escalation code" hint={acts ? "Tells the enclosing sub-process; the item goes on here unless a boundary event interrupts." : "Catches this escalation from inside. Empty catches any."}>
          <input className="mono" value={text(data.escalation)} placeholder="LATE" spellCheck={false} onChange={(e) => set({ escalation: e.target.value })} />
        </Field>
      )}
      {type === "link" && (
        <Field label="Link name" hint={acts ? "The item jumps to the link event of the same name that catches it." : "Entered from the link event of the same name that throws it."}>
          <input className="mono" value={text(data.link)} placeholder="finish" spellCheck={false} onChange={(e) => set({ link: e.target.value })} />
        </Field>
      )}
      {type === "conditional" && (
        <Field
          label="Condition"
          hint={
            boundary
              ? "Fires when this becomes true for the item's variables while the action is open; again only after it was false in between."
              : eventSub
                ? "Starts the event sub-process when this becomes true for the item's variables."
                : start
                  ? "A new item starts here when variables are offered for which this is true (condition_publish, or the Send dialog)."
                  : "The state closes as soon as this is true for the item's variables."
          }
        >
          <input className="mono" value={text(data.condition)} placeholder="stock > 0" spellCheck={false} onChange={(e) => set({ condition: e.target.value })} />
        </Field>
      )}
      {type === "conditional" && (
        // The start of a process has no item yet whose worker could be asked: no scripting language there.
        <LanguageField label="Condition language" value={text(data.language)} scripts={!start || eventSub} onChange={(language) => set({ language })} />
      )}
      {type === "conditional" && start && !eventSub && (
        <Field
          label="Look every"
          hint={
            text(data.check_every).trim()
              ? "The engine looks at the condition by itself, with no variables (write it over now() or today(), e.g. =today() > date(\"2027-01-01\")), and starts an item when it becomes true."
              : "e.g. 1m. Empty: the condition is only looked at when variables are offered."
          }
        >
          <input value={text(data.check_every)} placeholder="only when offered" onChange={(e) => set({ check_every: e.target.value })} />
        </Field>
      )}
      {type === "compensation" && boundary && (
        <p className="muted small">
          Connect this event to the action that undoes <strong>{host?.name || node.attached_to}</strong>, and mark that action as "runs only
          to undo another action".
        </p>
      )}
      {type === "compensation" && !boundary && (
        <Field label="Undo" hint="Runs the undoing actions of what was completed here, last completed first, then goes on.">
          <select value={text(data.activity)} onChange={(e) => set({ activity: e.target.value })}>
            <option value="">Everything completed in this {node.parent ? "sub-process" : "process"}</option>
            {undoable.map((n) => (
              <option key={n.id} value={n.id}>
                Only {n.name || n.id}
              </option>
            ))}
          </select>
        </Field>
      )}
      {type === "terminate" && <p className="muted small">Stops everything else that is still open in this {node.parent ? "sub-process" : "process"}.</p>}
      {type === "cancel" && (
        <p className="muted small">
          {boundary
            ? "Sits on a transaction: when the transaction is cancelled and its completed work undone, the item leaves along this event's flow."
            : "Inside a transaction: stops what still runs in it, undoes what was completed in it, and leaves by the transaction's cancel boundary event."}
        </p>
      )}
    </>
  );
}

/** An event with several definitions: one small block per definition. */
function SeveralFields({ node, graph, set, allowed }: { node: GNode; graph: Graph; set: SetData; allowed: string[] }) {
  const list = definitions(node);
  const write = (next: Record<string, unknown>[]) => set({ events: next });
  const setEntry = (at: number): SetData => (change) =>
    write(
      list.map((d, i) => {
        if (i !== at) return d;
        const next: Record<string, unknown> = { ...d };
        for (const [key, value] of Object.entries(change)) {
          if (value === undefined || value === "") delete next[key];
          else next[key] = value;
        }
        return next;
      }),
    );
  const unused = allowed.find((t) => !list.some((d) => d.event_type === t)) ?? allowed[0] ?? "signal";
  return (
    <div className="definitions">
      {list.map((d, i) => {
        const type = text(d.event_type);
        // Each definition is edited as if it were the event's only one.
        const one: GNode = { ...node, data: d };
        return (
          <div className="definition run-fields" key={i} aria-label={`Definition ${i + 1}`}>
            <div className="definition-head">
              <Field label={`Definition ${i + 1}`}>
                <select value={type} aria-label={`Type of definition ${i + 1}`} onChange={(e) => write(list.map((x, k) => (k === i ? { event_type: e.target.value } : x)))}>
                  {EVENT_TYPES.filter(([id]) => allowed.includes(id) || id === type).map(([id, label]) => (
                    <option key={id} value={id}>
                      {label}
                    </option>
                  ))}
                </select>
              </Field>
              <button type="button" className="icon-btn" aria-label={`Remove definition ${i + 1}`} title="Remove this definition" disabled={list.length <= 1} onClick={() => write(list.filter((_, k) => k !== i))}>
                ×
              </button>
            </div>
            <DefinitionFields node={one} graph={graph} set={setEntry(i)} correlate={node.data?.parallel === true} />
          </div>
        );
      })}
      <button type="button" className="btn small" onClick={() => write([...list, { event_type: unused }])}>
        Add a definition
      </button>
    </div>
  );
}

/** A receive task waits for a message, like a message event. */
export function ReceiveFields({ node, incoming, onNode }: { node: GNode; incoming: number; onNode: (change: Partial<GNode>) => void }) {
  const data = node.data ?? {};
  const set = dataSetter(node, onNode);
  return (
    <div className="bpmn-fields">
      <h4>Message</h4>
      <Field label="Message name" hint="The state closes when a message of this name arrives. Without a name, a person closes it.">
        <input className="mono" value={text(data.message)} placeholder="confirmed" spellCheck={false} onChange={(e) => set({ message: e.target.value })} />
      </Field>
      <Field label="Correlation key" hint="Only a message with this key is taken. ${name} is replaced by the item variable. Empty takes any.">
        <input className="mono" value={text(data.correlation_key)} placeholder="${order_id}" spellCheck={false} onChange={(e) => set({ correlation_key: e.target.value })} />
      </Field>
      {(incoming === 0 || data.instantiate === true) && <CreatesField node={node} incoming={incoming} set={set} what="A message of this name that nobody waits for creates a new item, which starts here" />}
    </div>
  );
}

/** `data.instantiate`: the element is where an event creates a new item. */
function CreatesField({ node, incoming, set, what }: { node: GNode; incoming: number; set: SetData; what: string }) {
  return (
    <>
      <label className="check-field">
        <input type="checkbox" checked={node.data?.instantiate === true} onChange={(e) => set({ instantiate: e.target.checked ? true : undefined })} />
        <span>Creates the item: {what}</span>
      </label>
      {node.data?.instantiate === true && incoming > 0 && <p className="hint danger small">Only an element without an incoming flow can create items; this one has {incoming}.</p>}
    </>
  );
}

/** An event-based gate: whether the first event wins or all are waited for, and whether it creates the item. */
export function EventGateFields({ node, incoming, onNode }: { node: GNode; incoming: number; onNode: (change: Partial<GNode>) => void }) {
  const data = node.data ?? {};
  const set = dataSetter(node, onNode);
  const all = data.event_gate_type === "parallel";
  return (
    <div className="bpmn-fields">
      <h4>Events</h4>
      <Field
        label="Waits for"
        hint={all ? "Each event goes its way when it happens; the gate is done when the last one has." : "The item goes the way of the event that happens first; the others are no longer waited for."}
      >
        <select value={all ? "parallel" : "exclusive"} onChange={(e) => set({ event_gate_type: e.target.value === "parallel" ? "parallel" : undefined })}>
          <option value="exclusive">The first of the events after it</option>
          <option value="parallel">Every one of the events after it</option>
        </select>
      </Field>
      {(incoming === 0 || data.instantiate === true) && (
        <CreatesField node={node} incoming={incoming} set={set} what={all ? "a new item is created when all of its events have come (remembered per correlation key until then), and takes every event's path" : "any of its events creates a new item, which goes on from that event"} />
      )}
    </div>
  );
}

export function CallFields({ node, processId, onNode }: { node: GNode; processId: string; onNode: (change: Partial<GNode>) => void }) {
  const set = dataSetter(node, onNode);
  // A process calls processes of its own project only. A template belongs to none: the call is
  // resolved in the project a process is made from it in, so the chosen project's are offered.
  const self = useQuery({ queryKey: ["process", processId], queryFn: () => api.process(processId) });
  const chosen = useProject().projectId;
  const projectId = self.data ? (self.data.project_id ?? chosen) : null;
  const processes = useQuery({
    queryKey: ["processes", "process", projectId],
    queryFn: () => api.processes("process", projectId),
    enabled: !!projectId,
  });
  const called = text(node.data?.called_process).trim();
  const known = (processes.data ?? []).filter((p) => p.id !== processId);
  const listed = known.some((p) => p.name === called || p.id === called);
  const handsOver = node.data?.input_all === true ? "all" : node.data?.input_all === false ? "inputs" : "default";
  return (
    <div className="bpmn-fields">
      <h4>Calls</h4>
      <Field
        label="Process"
        hint={
          called
            ? "A new item is sent through that process with this item's variables. This state closes when it is done; its variables come back under this element's id."
            : "Without a process the call activity is a manual action."
        }
      >
        <select value={called} onChange={(e) => set({ called_process: e.target.value })}>
          <option value="">None (manual action)</option>
          {known.map((p) => (
            <option key={p.id} value={p.name}>
              {p.name}
            </option>
          ))}
          {called && !listed && <option value={called}>{called} (not found)</option>}
        </select>
      </Field>
      {called && !listed && processes.data && (
        <p className="hint danger small">No process is named '{called}'. Templates cannot be called: create a process from the template first.</p>
      )}
      {called && (
        <>
          <Field
            label="Hands over"
            hint={
              handsOver === "all"
                ? "The called item gets a copy of every variable this one sees, and the inputs below in addition."
                : handsOver === "inputs"
                  ? "The called item gets the inputs below and nothing else: without inputs, nothing."
                  : "With inputs below, the called item gets those and nothing else; without, a copy of everything."
            }
          >
            <select
              value={handsOver}
              aria-label="Hands over"
              onChange={(e) => set({ input_all: e.target.value === "all" ? true : e.target.value === "inputs" ? false : undefined })}
            >
              <option value="default">The inputs, or everything when there are none</option>
              <option value="all">Everything, and the inputs in addition</option>
              <option value="inputs">Only the inputs</option>
            </select>
          </Field>
          <label className="check-field">
            <input type="checkbox" checked={node.data?.output_all === true} onChange={(e) => set({ output_all: e.target.checked ? true : undefined })} />
            <span>Takes back every variable the called item ended with, under its own name (unchecked: only under this element's id, and the outputs)</span>
          </label>
        </>
      )}
    </div>
  );
}

export function RepeatFields({ node, onNode }: { node: GNode; onNode: (change: Partial<GNode>) => void }) {
  const data = node.data ?? {};
  const multi = data.multi_instance as MultiInstance | undefined;
  const looped = data.loop as LoopSpec | undefined;
  const mode = multi ? "multi" : looped ? "loop" : "none";
  const set = dataSetter(node, onNode);
  const setMulti = (change: Partial<MultiInstance>) => {
    const next: MultiInstance = { collection: "", ...multi, ...change };
    if (!next.element?.trim()) delete next.element;
    if (!next.sequential) delete next.sequential;
    if (!next.completion_condition?.trim()) delete next.completion_condition;
    if (!next.completion_language || !next.completion_condition) delete next.completion_language;
    set({ multi_instance: next, loop: undefined });
  };
  const setLoop = (change: Partial<LoopSpec>) => {
    const next: LoopSpec = { condition: "", ...looped, ...change };
    if (!next.test_before) delete next.test_before;
    if (!next.max) delete next.max;
    if (!next.language) delete next.language;
    set({ loop: next, multi_instance: undefined });
  };
  const element = multi?.element?.trim() || "element";
  return (
    <div className="bpmn-fields">
      <Field
        label="Repeats"
        hint={
          mode === "multi"
            ? "One run per element. The results are gathered under this element's id: ok, count and results."
            : mode === "loop"
              ? "Runs again while the condition is true."
              : undefined
        }
      >
        <select
          value={mode}
          onChange={(e) => {
            if (e.target.value === "multi") set({ multi_instance: { collection: "" }, loop: undefined });
            else if (e.target.value === "loop") set({ loop: { condition: "" }, multi_instance: undefined });
            else set({ multi_instance: undefined, loop: undefined });
          }}
        >
          <option value="none">No: runs once</option>
          <option value="multi">Once per element of a list</option>
          <option value="loop">While a condition holds</option>
        </select>
      </Field>
      {multi && (
        <div className="run-fields">
          <Field label="List" hint={multi.collection.trim() ? undefined : "An item variable holding a list, e.g. modules, or a number of runs. Until it is set, the action runs once."}>
            <input className="mono" value={multi.collection} placeholder="modules" spellCheck={false} onChange={(e) => setMulti({ collection: e.target.value })} />
          </Field>
          <Field label="Each run sees its element as" hint={`A command reads it as $TG_VAR_${element.toUpperCase()}; its position is ${element}_index.`}>
            <input className="mono" value={multi.element ?? ""} placeholder="element" spellCheck={false} onChange={(e) => setMulti({ element: e.target.value })} />
          </Field>
          <label className="check-field">
            <input type="checkbox" checked={!!multi.sequential} onChange={(e) => setMulti({ sequential: e.target.checked })} />
            <span>One at a time (unchecked: all at once)</span>
          </label>
          <Field label="Stop when" hint="Checked after each run; when true, the remaining runs are cancelled. e.g. instances.completed >= 2">
            <input className="mono" value={multi.completion_condition ?? ""} spellCheck={false} onChange={(e) => setMulti({ completion_condition: e.target.value })} />
          </Field>
          {(multi.completion_condition ?? "").trim() !== "" && (
            <LanguageField label="Stop condition language" value={multi.completion_language ?? ""} onChange={(completion_language) => setMulti({ completion_language })} />
          )}
        </div>
      )}
      {looped && (
        <div className="run-fields">
          <Field label="Run again while" hint={looped.condition.trim() ? undefined : "e.g. not checks.ok. Until a condition is set, the action runs once."}>
            <input className="mono" value={looped.condition} placeholder="not ready" spellCheck={false} onChange={(e) => setLoop({ condition: e.target.value })} />
          </Field>
          {looped.condition.trim() !== "" && <LanguageField label="Loop condition language" value={looped.language ?? ""} onChange={(language) => setLoop({ language })} />}
          <label className="check-field">
            <input type="checkbox" checked={!!looped.test_before} onChange={(e) => setLoop({ test_before: e.target.checked })} />
            <span>Check before the first run too (unchecked: runs at least once)</span>
          </label>
          <Field label="At most" hint="Runs. Default 100.">
            <input type="number" min={1} max={1000} value={looped.max ?? ""} placeholder="100" onChange={(e) => setLoop({ max: Math.max(0, Math.round(Number(e.target.value) || 0)) })} />
          </Field>
        </div>
      )}
      <label className="check-field">
        <input type="checkbox" checked={data.for_compensation === true} onChange={(e) => set({ for_compensation: e.target.checked ? true : undefined })} />
        <span>Runs only to undo another action (reached from a compensation boundary event)</span>
      </label>
    </div>
  );
}

function setText(value: unknown): string {
  return Object.entries((value as Record<string, unknown>) ?? {})
    .map(([k, v]) => `${k} = ${text(v)}`)
    .join("\n");
}

function parseSet(textValue: string): Record<string, string> | undefined {
  const out: Record<string, string> = {};
  for (const line of textValue.split("\n")) {
    const at = line.indexOf("=");
    const key = at > 0 ? line.slice(0, at).trim() : "";
    const expression = line.slice(at + 1).trim();
    if (/^[A-Za-z_][A-Za-z0-9_]*$/.test(key) && expression) out[key] = expression;
  }
  return Object.keys(out).length ? out : undefined;
}

/** A script task: variables the engine sets itself, or a script a worker runs. */
export function ScriptFields({ node, onNode }: { node: GNode; onNode: (change: Partial<GNode>) => void }) {
  const data = node.data ?? {};
  const set = dataSetter(node, onNode);
  // Kept as typed, so that a half-written line does not disappear while typing.
  const [draft, setDraft] = useState(() => setText(data.set));
  const isFeel = text(data.script_format).trim().toLowerCase() === "feel";
  const [mode, setMode] = useState<"engine" | "worker" | "feel">(isFeel ? "feel" : typeof data.script === "string" || data.script_format ? "worker" : "engine");
  return (
    <div className="bpmn-fields">
      <h4>Script</h4>
      <Field
        label="The script"
        hint={mode === "worker" ? "A worker runs the script with the interpreter of its language, and the state closes with the result." : "The engine does the work itself and moves on."}
      >
        <select
          value={mode}
          onChange={(e) => {
            const next = e.target.value === "worker" ? "worker" : e.target.value === "feel" ? "feel" : "engine";
            setMode(next);
            const kept: Record<string, unknown> = { ...data };
            for (const key of next === "engine" ? ["script", "script_format", "interpreter", "result_variable"] : ["set", "script", "interpreter", "result_variable"]) delete kept[key];
            if (next === "worker") kept.script_format = "sh";
            else if (next === "feel") kept.script_format = "feel";
            if (next !== "engine") setDraft("");
            onNode({ data: kept, run: undefined });
          }}
        >
          <option value="engine">Sets variables from expressions</option>
          <option value="feel">Is a FEEL expression the engine works out</option>
          <option value="worker">Is run by a worker (shell, Python, JavaScript…)</option>
        </select>
      </Field>
      {mode === "engine" ? (
        <Field label="Variables the engine sets" hint="One name = expression per line, e.g. tries = tries + 1 or label = 'run ' + who. Without any, the task is a manual action.">
          <textarea
            className="mono"
            value={draft}
            rows={3}
            spellCheck={false}
            placeholder={"tries = 0"}
            onChange={(e) => {
              setDraft(e.target.value);
              set({ set: parseSet(e.target.value) });
            }}
          />
        </Field>
      ) : mode === "feel" ? (
        <div className="run-fields">
          <Field label="FEEL expression" hint={text(data.script).trim() ? undefined : "e.g. sum(prices) * 1.2 or { total: a + b, big: a > 100 }. Without one the task stays manual."}>
            <textarea className="mono" value={text(data.script)} rows={3} spellCheck={false} aria-label="FEEL expression" onChange={(e) => set({ script: e.target.value })} />
          </Field>
          <Field label="Result variable" hint="The variable the value is kept in. Empty: this element's id.">
            <input className="mono" value={text(data.result_variable)} placeholder={node.id} spellCheck={false} onChange={(e) => set({ result_variable: e.target.value })} />
          </Field>
        </div>
      ) : (
        <WorkerScriptFields node={node} onNode={onNode} />
      )}
    </div>
  );
}

/** When a timer fires: after a duration, at a date, or again and again. */
function TimerFields({ node, set, where }: { node: GNode; set: SetData; where: "event" | "boundary" | "start" | "event-sub" }) {
  const spec = timerSpec(node);
  const [mode, setMode] = useState<"duration" | "date" | "cycle">(spec?.key ?? (where === "start" ? "cycle" : "duration"));
  const value = text(node.data?.[mode]);
  const repeats = where !== "event";
  const hints: Record<string, string> = {
    duration:
      where === "boundary"
        ? "Fires when the action has been open this long: 30s, 10m, 2h, 1d, PT10M, or with months and years: P1M, P1Y."
        : where === "start"
          ? "Creates one item this long after the process was saved."
          : where === "event-sub"
            ? "Starts the event sub-process when its scope has been open this long."
            : "The state closes by itself when this time has passed: 30s, 10m, 2h, 1d, PT10M, or with months and years: P1M, P1Y.",
    date: where === "start" ? "Creates one item at this moment, e.g. 2026-12-24T10:00:00Z." : "Fires at this moment, e.g. 2026-12-24T10:00:00Z. A moment that has passed fires at once.",
    cycle:
      where === "start"
        ? "Creates an item again and again: R3/PT10M (three times, ten minutes apart), R/P1D, R/P1M or 1d (without end), R5/2026-12-24T10:00:00Z/P1D (from a date). Or a cron expression, in UTC: 0 2 * * * (every night at two), 0 0 9 ? * MON-FRI (weekdays at nine), @daily."
        : "Fires again and again while it keeps listening: R3/PT10M, R/PT1H, R/P1M or 1h. Or a cron expression, in UTC: 0 2 * * *, 0 0 9 ? * MON-FRI, @daily. Only an event that does not interrupt fires more than once.",
  };
  return (
    <>
      <Field label="Fires">
        <select
          value={mode}
          onChange={(e) => {
            const next = e.target.value as "duration" | "date" | "cycle";
            setMode(next);
            // Only one of the three is kept: the engine would otherwise read the first it finds.
            set({ duration: undefined, date: undefined, cycle: undefined, [next]: value || undefined });
          }}
        >
          <option value="duration">After a duration</option>
          <option value="date">At a date</option>
          {repeats && <option value="cycle">Repeatedly (cycle)</option>}
        </select>
      </Field>
      <Field label={mode === "duration" ? "Duration" : mode === "date" ? "Date" : "Cycle"} hint={value.trim() ? hints[mode] : `${hints[mode]} Without it the timer never fires by itself.`}>
        <input
          className={mode === "duration" ? undefined : "mono"}
          value={value}
          placeholder={mode === "duration" ? "10m" : mode === "date" ? "2026-12-24T10:00:00Z" : "R3/PT10M"}
          spellCheck={false}
          onChange={(e) => set({ duration: undefined, date: undefined, cycle: undefined, [mode]: e.target.value })}
        />
      </Field>
    </>
  );
}

/** What kind of sub-process this is, and what an ad-hoc one needs. */
export function SubProcessFields({ node, graph, onNode }: { node: GNode; graph: Graph; onNode: (change: Partial<GNode>) => void }) {
  const data = node.data ?? {};
  const set = dataSetter(node, onNode);
  const flavour = subFlavour(node);
  const steps = graph.nodes.filter((n) => n.parent === node.id && n.kind !== "bpmn:boundaryEvent");
  const hasStart = steps.some((n) => n.kind === "bpmn:startEvent");
  const hints: Record<SubFlavour, string> = {
    plain: "An item enters its inner steps when it gets here, and goes on when none is open any more.",
    event: "Not entered along a flow: its start event starts it while the scope around it is open (a timer, a message, a signal, a condition, an error or an escalation).",
    transaction: "A cancel end event inside stops what still runs in it, undoes what was completed in it (the compensation actions, last first) and leaves by its cancel boundary event.",
    adhoc: "Its inner steps without an incoming flow are started from outside, in any order and any number of times.",
  };
  return (
    <div className="bpmn-fields">
      <h4>Sub-process</h4>
      <Field label="Kind of sub-process" hint={hints[flavour]}>
        <select
          value={flavour}
          onChange={(e) => {
            const next = e.target.value as SubFlavour;
            set({
              triggered_by_event: next === "event" ? true : undefined,
              transaction: next === "transaction" ? true : undefined,
              ad_hoc: next === "adhoc" ? true : undefined,
              ...(next === "adhoc" ? {} : { completion_condition: undefined, completion_language: undefined, cancel_remaining: undefined, activate: undefined }),
              ...(next === "event" ? { own_variables: undefined } : {}),
            });
          }}
        >
          <option value="plain">Plain</option>
          <option value="event">Event sub-process</option>
          <option value="transaction">Transaction</option>
          <option value="adhoc">Ad-hoc</option>
        </select>
      </Field>
      {flavour === "event" && !hasStart && <p className="hint danger small">Put a start event inside it and give that an event type; without one it never starts.</p>}
      {flavour !== "event" && (
        <label className="check-field">
          <input type="checkbox" checked={data.own_variables === true} onChange={(e) => set({ own_variables: e.target.checked ? true : undefined })} />
          <span>
            Keeps what is set inside to itself (unchecked: it sets the item's variables). What should remain goes in its outputs. A data object
            inside that names a variable keeps just that one.
          </span>
        </label>
      )}
      {flavour === "adhoc" && (
        <div className="run-fields">
          <Field
            label="Complete when"
            hint={
              text(data.completion_condition).trim()
                ? "Looked at whenever one of its steps ended."
                : "e.g. solved = true. Without a condition a person closes the sub-process."
            }
          >
            <input className="mono" value={text(data.completion_condition)} placeholder="solved = true" spellCheck={false} onChange={(e) => set({ completion_condition: e.target.value })} />
          </Field>
          {text(data.completion_condition).trim() !== "" && (
            <LanguageField label="Completion condition language" value={text(data.completion_language)} onChange={(completion_language) => set({ completion_language })} />
          )}
          <label className="check-field">
            <input type="checkbox" checked={data.cancel_remaining !== false} onChange={(e) => set({ cancel_remaining: e.target.checked ? undefined : false })} />
            <span>Cancel the steps still open when it completes (unchecked: wait for them)</span>
          </label>
          <Field label="Start with" hint="An expression giving the ids of the steps to start on entry, e.g. first_steps or ['logs']. Empty: none starts by itself.">
            <input className="mono" value={text(data.activate)} spellCheck={false} onChange={(e) => set({ activate: e.target.value })} />
          </Field>
        </div>
      )}
    </div>
  );
}

/** A data object drawn inside a sub-process can stand for a variable that belongs to that sub-process. */
export function DataObjectFields({ node, graph, onNode }: { node: GNode; graph: Graph; onNode: (change: Partial<GNode>) => void }) {
  const set = dataSetter(node, onNode);
  const inside = graph.nodes.find((n) => n.id === node.parent && n.kind === "bpmn:subProcess");
  if (!inside) return null;
  return (
    <div className="bpmn-fields">
      <h4>Data object</h4>
      <Field
        label="Variable of the sub-process"
        hint={`A variable of this name belongs to '${inside.name || inside.id}': it is set and read inside, and gone when the sub-process ends. Empty: the data object is documentation.`}
      >
        <input className="mono" value={text(node.data?.variable)} placeholder="none" spellCheck={false} onChange={(e) => set({ variable: e.target.value.trim() })} />
      </Field>
    </div>
  );
}

/** When a complex gate that joins paths fires. */
export function ComplexGateFields({ node, incoming, onNode }: { node: GNode; incoming: number; onNode: (change: Partial<GNode>) => void }) {
  const data = node.data ?? {};
  const set = dataSetter(node, onNode);
  const count = typeof data.activation_count === "number" ? data.activation_count : "";
  return (
    <div className="bpmn-fields">
      <h4>Join</h4>
      <p className="muted small">
        Splits like an inclusive gate. Where paths come together it fires once enough have arrived; the paths of the same round that arrive
        later are absorbed.{incoming < 2 ? " This gate has fewer than two incoming flows, so there is nothing to wait for." : ""}
      </p>
      <Field label="Fire when this many paths arrived" hint={count === "" && !text(data.activation_condition).trim() ? "Without a number or a condition it waits for every path that can still arrive." : undefined}>
        <input
          type="number"
          min={1}
          max={Math.max(1, incoming)}
          value={count}
          placeholder="all that can arrive"
          onChange={(e) => set({ activation_count: e.target.value === "" ? undefined : Math.max(1, Math.round(Number(e.target.value) || 1)) })}
        />
      </Field>
      <Field label="…or when" hint="A condition over arrived, incoming and the item's variables, e.g. arrived >= incoming - 1. The number above wins.">
        <input className="mono" value={text(data.activation_condition)} spellCheck={false} onChange={(e) => set({ activation_condition: e.target.value })} />
      </Field>
    </div>
  );
}

const SCRIPT_FORMATS: [string, string][] = [
  ["sh", "Shell (sh)"],
  ["bash", "Bash"],
  ["python", "Python"],
  ["javascript", "JavaScript (node)"],
  ["ruby", "Ruby"],
  ["groovy", "Groovy"],
  ["perl", "Perl"],
  ["php", "PHP"],
  ["r", "R"],
  ["powershell", "PowerShell"],
];

/** A script task whose script a worker runs with the interpreter of its language. */
function WorkerScriptFields({ node, onNode }: { node: GNode; onNode: (change: Partial<GNode>) => void }) {
  const data = node.data ?? {};
  const set = dataSetter(node, onNode);
  const run = node.run;
  const format = text(data.script_format);
  const setRun = (change: Partial<RunSpec>) => {
    const next: RunSpec = { ...run, ...change };
    delete next.command;
    for (const key of ["pool", "timeout"] as const) if (!next[key]?.trim()) delete next[key];
    if (!next.retries) delete next.retries;
    onNode({ run: Object.keys(next).length ? next : undefined });
  };
  return (
    <div className="run-fields">
      <div className="field-row">
        <Field label="Language">
          <select value={format} onChange={(e) => set({ script_format: e.target.value })}>
            {!SCRIPT_FORMATS.some(([id]) => id === format) && <option value={format}>{format || "Shell (sh)"}</option>}
            {SCRIPT_FORMATS.map(([id, label]) => (
              <option key={id} value={id}>
                {label}
              </option>
            ))}
          </select>
        </Field>
        <Field label="Interpreter" hint="The program to run it with, when not the usual one.">
          <input className="mono" value={text(data.interpreter)} placeholder="default" spellCheck={false} onChange={(e) => set({ interpreter: e.target.value })} />
        </Field>
      </div>
      <Field label="Script" hint={text(data.script).trim() ? undefined : "Without a script the task stays manual."}>
        <textarea
          className="mono"
          value={text(data.script)}
          rows={6}
          spellCheck={false}
          placeholder={'import json, os\nv = json.load(open(os.environ["TG_VARIABLES"]))\njson.dump({"total": v["a"] + v["b"]}, open(os.environ["TG_OUTPUT"], "w"))'}
          onChange={(e) => set({ script: e.target.value })}
        />
      </Field>
      <p className="muted small help">
        A worker runs it. The item's variables are in the JSON file <code>$TG_VARIABLES</code>; the JSON object the script writes to{" "}
        <code>$TG_OUTPUT</code> becomes variables themselves. How the run went is kept in <code>{node.id}.ok</code>.
      </p>
      <div className="field-row">
        <Field label="Pool" hint="Which workers may run it.">
          <input value={run?.pool ?? ""} placeholder="default" onChange={(e) => setRun({ pool: e.target.value })} />
        </Field>
        <Field label="Time limit" hint="e.g. 90s, 30m, 2h">
          <input value={run?.timeout ?? ""} placeholder="1h" onChange={(e) => setRun({ timeout: e.target.value })} />
        </Field>
      </div>
      <Field label="Retries" hint="More attempts after a failure before a person has to look.">
        <input type="number" min={0} max={20} value={run?.retries ?? 0} onChange={(e) => setRun({ retries: Math.max(0, Math.min(20, Math.round(Number(e.target.value) || 0))) })} />
      </Field>
    </div>
  );
}

/** A send task sends a message when it starts. */
export function SendFields({ node, onNode }: { node: GNode; onNode: (change: Partial<GNode>) => void }) {
  const data = node.data ?? {};
  const set = dataSetter(node, onNode);
  return (
    <div className="bpmn-fields">
      <h4>Message</h4>
      <Field label="Message name" hint="Sent to the one state that waits for a message of this name; then the item moves on. Without a name the task is a manual action (or runs its command).">
        <input className="mono" value={text(data.message)} placeholder="confirmed" spellCheck={false} onChange={(e) => set({ message: e.target.value })} />
      </Field>
      <Field label="Correlation key" hint="Sent with the message, so the right receiver takes it. ${name} is replaced by the item variable.">
        <input className="mono" value={text(data.correlation_key)} placeholder="${order_id}" spellCheck={false} onChange={(e) => set({ correlation_key: e.target.value })} />
      </Field>
      <Field label="Keep for" hint="How long the message is kept when nobody waits for it yet, e.g. 10m. Empty: as long as the server keeps messages by default (not at all, unless it was started with --message-ttl).">
        <input value={text(data.ttl)} placeholder="server default" onChange={(e) => set({ ttl: e.target.value })} />
      </Field>
      <PayloadField key={`payload-${node.id}`} data={data} set={set} what="message" />
    </div>
  );
}

/** Variables of its own an action starts with, and what it hands on when it completes. */
export function MappingFields({ node, onNode }: { node: GNode; onNode: (change: Partial<GNode>) => void }) {
  const set = dataSetter(node, onNode);
  const [input, setInput] = useState(() => setText(node.data?.input));
  const [output, setOutput] = useState(() => setText(node.data?.output));
  const call = node.kind === "bpmn:callActivity";
  return (
    <div className="bpmn-fields">
      <h4>Variables of its own</h4>
      <Field
        label="Inputs"
        hint={
          call
            ? "One name = expression per line. With inputs, the called item gets these and nothing else; without, a copy of everything."
            : "One name = expression per line, e.g. n = count + 1. The action has these variables for as long as it is open."
        }
      >
        <textarea
          className="mono"
          value={input}
          rows={2}
          spellCheck={false}
          aria-label="Inputs"
          onChange={(e) => {
            setInput(e.target.value);
            set({ input: parseSet(e.target.value) });
          }}
        />
      </Field>
      <Field
        label="Outputs"
        hint={
          call
            ? "One name = expression per line, worked out over the variables the called item ended with."
            : "One name = expression per line, worked out when the action completes and handed on to the item."
        }
      >
        <textarea
          className="mono"
          value={output}
          rows={2}
          spellCheck={false}
          aria-label="Outputs"
          onChange={(e) => {
            setOutput(e.target.value);
            set({ output: parseSet(e.target.value) });
          }}
        />
      </Field>
    </div>
  );
}

/** BPMN's implicit split: several flows out of an action or event, all taken. */
export function SplitField({ node, onNode }: { node: GNode; onNode: (change: Partial<GNode>) => void }) {
  const set = dataSetter(node, onNode);
  return (
    <label className="check-field">
      <input type="checkbox" checked={node.data?.split === "all"} onChange={(e) => set({ split: e.target.checked ? "all" : undefined })} />
      <span>Takes every outgoing flow without a condition, and every one whose condition holds (unchecked: one way out is chosen)</span>
    </label>
  );
}

const HIT_POLICIES: [string, string][] = [
  ["unique", "Unique: at most one rule may match"],
  ["first", "First: the first matching rule"],
  ["any", "Any: matching rules must agree"],
  ["priority", "Priority: the best output wins"],
  ["collect", "Collect: all matching rules"],
  ["rule_order", "Rule order: all, in rule order"],
  ["output_order", "Output order: all, best output first"],
];

const cell = (v: unknown): string => (v === undefined || v === null ? "" : typeof v === "string" ? v : JSON.stringify(v));
const outputName = (o: DecisionOutput): string => (typeof o === "string" ? o : o.name);

/** The decision table of a business-rule task: inputs, outputs, and one row per rule. */
export function DecisionFields({ node, onNode }: { node: GNode; onNode: (change: Partial<GNode>) => void }) {
  const data = node.data ?? {};
  const set = dataSetter(node, onNode);
  const table = (typeof data.decision === "object" && data.decision !== null ? data.decision : undefined) as DecisionTable | undefined;
  const inputs = (table?.inputs ?? []).map(cell);
  const outputs = table?.outputs ?? [];
  const rules = table?.rules ?? [];
  const save = (change: Partial<DecisionTable>) => {
    const next: DecisionTable = { hit_policy: "first", inputs: [], outputs: ["result"], rules: [], ...table, ...change };
    if (!next.aggregation) delete next.aggregation;
    set({ decision: next });
  };
  const policy = (table?.hit_policy ?? "unique").toLowerCase();
  const setRule = (at: number, part: "when" | "then", column: number, value: string) =>
    save({
      rules: rules.map((r, i) => {
        if (i !== at) return r;
        const width = part === "when" ? inputs.length : outputs.length;
        const cells = Array.from({ length: width }, (_, c) => cell((r[part] ?? [])[c]));
        cells[column] = value;
        return { ...r, [part]: part === "when" ? cells.map((c) => (c.trim() === "" ? "-" : c)) : cells };
      }),
    });
  // The decisions of the imported DMN files: what a task can name instead of carrying a table.
  const stored = useQuery({ queryKey: ["decisions"], queryFn: api.decisions, enabled: !table });
  if (!table) {
    const ref = text(data.decision_ref).trim();
    const named = ref !== "";
    const known = (stored.data ?? []).flatMap((f) => f.decisions.map((d) => ({ ...d, file: f.name })));
    const found = known.some((d) => d.id === ref || d.name === ref);
    return (
      <div className="bpmn-fields">
        <h4>Decision</h4>
        <p className="muted small">
          A business-rule task is decided by the engine: from a decision table written here, or from a decision of an imported DMN file. The result is kept under this
          element's id.
        </p>
        <Field label="Decision from a DMN file" hint={named ? "The id or name of a decision in an imported DMN file. The decisions it requires are evaluated first." : "The id or name of a decision in an imported DMN file. Empty: write a table here instead."}>
          <input
            className="mono"
            value={text(data.decision_ref)}
            placeholder={known[0]?.name ?? "discount"}
            spellCheck={false}
            list={`decisions-${node.id}`}
            onChange={(e) => set({ decision_ref: e.target.value, ...(e.target.value.trim() ? {} : { map_decision_result: undefined }) })}
          />
          <datalist id={`decisions-${node.id}`}>
            {known.map((d) => (
              <option key={`${d.file}-${d.id}`} value={d.name}>
                {d.id} · {d.file}
              </option>
            ))}
          </datalist>
        </Field>
        {named && stored.data && !found && (
          <p className="hint danger small">
            No imported DMN file holds a decision '{ref}'. Import it on the Decisions page
            {known.length > 0 ? `, or name one of: ${known.map((d) => d.name).join(", ")}` : ""}.
          </p>
        )}
        {named ? (
          <div className="run-fields">
            <Field label="Result variable">
              <input className="mono" value={text(data.result_variable)} placeholder={node.id} spellCheck={false} onChange={(e) => set({ result_variable: e.target.value })} />
            </Field>
            <Field label="Keep the result as" hint="How the outcome of a decision table is shaped before it is kept.">
              <select value={text(data.map_decision_result)} onChange={(e) => set({ map_decision_result: e.target.value })}>
                <option value="">As the decision gives it</option>
                <option value="singleEntry">One value (one rule, one output)</option>
                <option value="singleResult">One rule's outputs</option>
                <option value="collectEntries">A list of values (one output)</option>
                <option value="resultList">A list of rules' outputs</option>
              </select>
            </Field>
          </div>
        ) : (
          <button
            type="button"
            className="btn small"
            onClick={() => save({ hit_policy: "first", inputs: ["amount"], outputs: ["result"], rules: [{ when: ["-"], then: ["'default'"] }] })}
          >
            Add a decision table
          </button>
        )}
      </div>
    );
  }
  return (
    <div className="bpmn-fields decision">
      <h4>Decision</h4>
      <div className="field-row">
        <Field label="Hit policy">
          <select value={HIT_POLICIES.some(([id]) => id === policy) ? policy : "unique"} onChange={(e) => save({ hit_policy: e.target.value, aggregation: e.target.value === "collect" ? table.aggregation : undefined })}>
            {HIT_POLICIES.map(([id, label]) => (
              <option key={id} value={id}>
                {label}
              </option>
            ))}
          </select>
        </Field>
        {policy === "collect" ? (
          <Field label="Aggregate">
            <select value={table.aggregation ?? ""} onChange={(e) => save({ aggregation: e.target.value || undefined })}>
              <option value="">No: a list</option>
              <option value="sum">Sum</option>
              <option value="min">Smallest</option>
              <option value="max">Largest</option>
              <option value="count">Count</option>
            </select>
          </Field>
        ) : (
          <Field label="Result variable">
            <input className="mono" value={text(data.result_variable)} placeholder={node.id} spellCheck={false} onChange={(e) => set({ result_variable: e.target.value })} />
          </Field>
        )}
      </div>
      {policy === "collect" && (
        <Field label="Result variable">
          <input className="mono" value={text(data.result_variable)} placeholder={node.id} spellCheck={false} onChange={(e) => set({ result_variable: e.target.value })} />
        </Field>
      )}
      <div className="decision-scroll">
        <table className="decision-table">
          <thead>
            <tr>
              <th className="rule-n">#</th>
              {inputs.map((expression, c) => (
                <th key={`i${c}`} className="in">
                  <input
                    className="mono"
                    value={expression}
                    aria-label={`Input ${c + 1}`}
                    title="Input: an expression over the item's variables"
                    spellCheck={false}
                    onChange={(e) => save({ inputs: inputs.map((x, i) => (i === c ? e.target.value : x)) })}
                  />
                  <button
                    type="button"
                    className="icon-btn"
                    aria-label={`Remove input ${c + 1}`}
                    title="Remove this input"
                    onClick={() => save({ inputs: inputs.filter((_, i) => i !== c), rules: rules.map((r) => ({ ...r, when: (r.when ?? []).filter((_, i) => i !== c) })) })}
                  >
                    ×
                  </button>
                </th>
              ))}
              {outputs.map((o, c) => (
                <th key={`o${c}`} className="out">
                  <input
                    className="mono"
                    value={outputName(o)}
                    aria-label={`Output ${c + 1}`}
                    title="Output: the name the value is kept under"
                    spellCheck={false}
                    onChange={(e) => save({ outputs: outputs.map((x, i) => (i !== c ? x : typeof x === "string" ? e.target.value : { ...x, name: e.target.value })) })}
                  />
                  {outputs.length > 1 && (
                    <button
                      type="button"
                      className="icon-btn"
                      aria-label={`Remove output ${c + 1}`}
                      title="Remove this output"
                      onClick={() => save({ outputs: outputs.filter((_, i) => i !== c), rules: rules.map((r) => ({ ...r, then: r.then.filter((_, i) => i !== c) })) })}
                    >
                      ×
                    </button>
                  )}
                </th>
              ))}
              <th />
            </tr>
          </thead>
          <tbody>
            {rules.map((rule, r) => (
              <tr key={r}>
                <td className="rule-n">{r + 1}</td>
                {inputs.map((_, c) => (
                  <td key={`i${c}`} className="in">
                    <input className="mono" value={cell((rule.when ?? [])[c] ?? "-")} aria-label={`Rule ${r + 1}, test ${c + 1}`} spellCheck={false} onChange={(e) => setRule(r, "when", c, e.target.value)} />
                  </td>
                ))}
                {outputs.map((_, c) => (
                  <td key={`o${c}`} className="out">
                    <input className="mono" value={cell(rule.then[c])} aria-label={`Rule ${r + 1}, value ${c + 1}`} spellCheck={false} onChange={(e) => setRule(r, "then", c, e.target.value)} />
                  </td>
                ))}
                <td>
                  <button type="button" className="icon-btn" aria-label={`Remove rule ${r + 1}`} title="Remove this rule" onClick={() => save({ rules: rules.filter((_, i) => i !== r) })}>
                    ×
                  </button>
                </td>
              </tr>
            ))}
          </tbody>
        </table>
      </div>
      <div className="action-buttons">
        <button type="button" className="btn small" onClick={() => save({ rules: [...rules, { when: inputs.map(() => "-"), then: outputs.map(() => "") }] })}>
          Add rule
        </button>
        <button type="button" className="btn small" onClick={() => save({ inputs: [...inputs, ""], rules: rules.map((r) => ({ ...r, when: [...inputs.map((_, i) => cell((r.when ?? [])[i] ?? "-")), "-"] })) })}>
          Add input
        </button>
        <button type="button" className="btn small" onClick={() => save({ outputs: [...outputs, `output${outputs.length + 1}`], rules: rules.map((r) => ({ ...r, then: [...r.then, ""] })) })}>
          Add output
        </button>
        <button type="button" className="btn small danger" onClick={() => confirm("Remove the decision table?") && set({ decision: undefined, result_variable: undefined })}>
          Remove table
        </button>
      </div>
      <p className="muted small help">
        A test is <code>-</code> (anything), a value (<code>'gold'</code>, <code>5</code>, <code>true</code>), a comparison (<code>&gt; 5</code>), a range (
        <code>[1..5]</code>), several separated by commas, or <code>not(...)</code>. Values are expressions; a bare word is text. The result is
        kept in <code>{text(data.result_variable) || node.id}</code>, e.g. <code>{text(data.result_variable) || node.id}.{outputName(outputs[0] ?? "result")}</code>.
      </p>
    </div>
  );
}

// ------------------------------------------------------------ result contracts and external actions

const OUTCOME_NAME = /^[a-z][a-z0-9_]*$/;

const listText = (values: (string | number)[] | undefined): string => (values ?? []).join(", ");
const splitList = (value: string): string[] =>
  value
    .split(",")
    .map((v) => v.trim())
    .filter((v) => v !== "");

/**
 * The outcomes a command or an external action may end with. Commands say which exit codes mean
 * each one; external actions have none. The names are the process's own: Tracegate gives them no meaning.
 */
export function ContractFields({
  contract,
  commands,
  onContract,
}: {
  contract: ResultContract | undefined;
  commands: boolean;
  onContract: (contract: ResultContract | undefined) => void;
}) {
  // Rows kept as typed, so that half-written names and codes do not disappear.
  type Row = { name: string; codes: string; evidence: string };
  const [rows, setRows] = useState<Row[]>(() =>
    Object.entries(contract?.outcomes ?? {}).map(([name, o]) => ({ name, codes: listText(o.exit_codes), evidence: listText(o.evidence) })),
  );
  const publish = (next: Row[]) => {
    setRows(next);
    const outcomes: Record<string, OutcomeSpec> = {};
    for (const r of next) {
      const name = r.name.trim();
      if (!name) continue;
      const spec: OutcomeSpec = {};
      const codes = splitList(r.codes)
        .map(Number)
        .filter((n) => Number.isInteger(n));
      if (commands && codes.length) spec.exit_codes = codes;
      const evidence = splitList(r.evidence);
      if (evidence.length) spec.evidence = evidence;
      outcomes[name] = spec;
    }
    onContract(Object.keys(outcomes).length ? { version: 1, outcomes } : undefined);
  };
  const problems: string[] = [];
  const seen = new Map<number, string>();
  for (const r of rows) {
    const name = r.name.trim();
    if (name && !OUTCOME_NAME.test(name)) problems.push(`'${name}': lower case letters, digits and _, starting with a letter.`);
    if (!commands) continue;
    const codes = splitList(r.codes);
    if (name && !codes.length) problems.push(`'${name}' needs at least one exit code.`);
    for (const c of codes) {
      const n = Number(c);
      if (!Number.isInteger(n)) problems.push(`'${c}' is not an exit code.`);
      else if (seen.has(n)) problems.push(`Exit code ${n} means both '${seen.get(n)}' and '${name}'.`);
      else seen.set(n, name);
    }
  }
  return (
    <div className="contract-fields">
      <h4>Result contract</h4>
      <p className="muted small help">
        {commands ? (
          <>
            The command writes a result envelope to <code>$TG_OUTPUT</code>: <code>{'{"tracegate_result": 1, "operation_id": "$TG_OPERATION_ID", "outcome": …, "data": {…}, "evidence": […]}'}</code>.
            Its exit code must mean the outcome it reports, and the evidence must name each role the outcome needs.
          </>
        ) : (
          <>The responder submits a result envelope with one of these outcomes and the evidence each one needs.</>
        )}{" "}
        The item moves on only on a result that meets it; the outcome is kept in <code>{"<node id>.outcome"}</code> for later gates.
      </p>
      {rows.length > 0 && (
        <table className="contract-table">
          <thead>
            <tr>
              <th>Outcome</th>
              {commands && <th title="The exit codes that mean this outcome, comma separated.">Exit codes</th>}
              <th title="The roles of evidence a result with this outcome must cite, comma separated (e.g. report, log).">Evidence roles</th>
              <th />
            </tr>
          </thead>
          <tbody>
            {rows.map((r, i) => (
              <tr key={i}>
                <td>
                  <input className="mono" value={r.name} placeholder="proven" spellCheck={false} onChange={(e) => publish(rows.map((x, j) => (j === i ? { ...x, name: e.target.value } : x)))} />
                </td>
                {commands && (
                  <td>
                    <input className="mono" value={r.codes} placeholder="0" spellCheck={false} onChange={(e) => publish(rows.map((x, j) => (j === i ? { ...x, codes: e.target.value } : x)))} />
                  </td>
                )}
                <td>
                  <input className="mono" value={r.evidence} placeholder="report" spellCheck={false} onChange={(e) => publish(rows.map((x, j) => (j === i ? { ...x, evidence: e.target.value } : x)))} />
                </td>
                <td>
                  <button className="btn small ghost" title="Remove this outcome" onClick={() => publish(rows.filter((_, j) => j !== i))}>
                    ×
                  </button>
                </td>
              </tr>
            ))}
          </tbody>
        </table>
      )}
      {problems.length > 0 && (
        <ul className="warnings small">
          {problems.map((p) => (
            <li key={p}>{p}</li>
          ))}
        </ul>
      )}
      <button className="btn small" onClick={() => publish([...rows, { name: "", codes: rows.length ? "" : "0", evidence: "" }])}>
        Add an outcome
      </button>
    </div>
  );
}

/** An external action: a request to the outside, answered by a responder; no worker waits. */
export function ExternalFields({ node, onNode }: { node: GNode; onNode: (change: Partial<GNode>) => void }) {
  const external = (node.data?.external ?? { type: "", result: { version: 1, outcomes: {} } }) as ExternalSpec;
  const [input, setInput] = useState(() =>
    Object.entries(external.input ?? {})
      .map(([k, v]) => `${k} = ${v}`)
      .join("\n"),
  );
  const set = (change: Partial<ExternalSpec>) => {
    const next: ExternalSpec = { ...external, ...change };
    if (!next.pool?.trim()) delete next.pool;
    if (!next.input || !Object.keys(next.input).length) delete next.input;
    onNode({ data: { ...(node.data ?? {}), external: next } });
  };
  return (
    <div className="bpmn-fields">
      <h4>Request to the outside</h4>
      <p className="muted small help">
        When the state starts, a request is made with its input, worked out then and kept as it is. A responder takes it (
        <code>external_claim</code>), says which run it started outside (<code>external_acknowledge</code>) and sends the result (
        <code>external_submit</code>), through the REST API or MCP. No worker waits meanwhile and there is no time limit: put a timer
        boundary event on the state for one. The request's <code>operation_id</code> is the key to send outside, so that a retried
        dispatch finds the run it already started.
      </p>
      <div className="field-row">
        <Field label="Type" hint="What kind of request it is, for the responders (e.g. batch, investigation).">
          <input className="mono" value={external.type} placeholder="batch" spellCheck={false} onChange={(e) => set({ type: e.target.value })} />
        </Field>
        <Field label="Pool" hint="Which responders take it.">
          <input value={external.pool ?? ""} placeholder="default" onChange={(e) => set({ pool: e.target.value })} />
        </Field>
      </div>
      <Field label="Input" hint="One name = expression per line, over the item's variables.">
        <textarea
          className="mono"
          rows={3}
          value={input}
          spellCheck={false}
          placeholder={"suite = suite\nrevision = commit"}
          onChange={(e) => {
            setInput(e.target.value);
            const parsed: Record<string, string> = {};
            for (const line of e.target.value.split("\n")) {
              const at = line.indexOf("=");
              const key = at > 0 ? line.slice(0, at).trim() : "";
              if (/^[A-Za-z_][A-Za-z0-9_]*$/.test(key) && line.slice(at + 1).trim()) parsed[key] = line.slice(at + 1).trim();
            }
            set({ input: parsed });
          }}
        />
      </Field>
      <ContractFields
        key={`contract-${node.id}`}
        contract={external.result}
        commands={false}
        onContract={(result) => set({ result: result ?? { version: 1, outcomes: {} } })}
      />
    </div>
  );
}

const names = (v: string[] | undefined): string => (v ?? []).join(", ");
const parseNames = (t: string): string[] | undefined => {
  const list = t.split(",").map((x) => x.trim()).filter(Boolean);
  return list.length ? list : undefined;
};

/** The progress check of an action a flow brings back: instead of stopping after a few runs in a
 *  row, its loop goes on while it makes progress, and pauses with the reason when it does not. */
export function ProgressFields({ node, onNode }: { node: GNode; onNode: (change: Partial<GNode>) => void }) {
  const data = node.data ?? {};
  const policy = data.progress as ProgressPolicy | undefined;
  const set = dataSetter(node, onNode);
  const setPolicy = (change: Partial<ProgressPolicy>) => {
    const next: Record<string, unknown> = { measure: "", ceiling: 1000, ...policy, ...change };
    for (const [k, v] of Object.entries(next)) {
      if (v === undefined || v === "" || (Array.isArray(v) && v.length === 0)) delete next[k];
    }
    if (next.direction === "decrease") delete next.direction;
    if (!next.allowance) delete next.allowance;
    set({ progress: next });
  };
  return (
    <div className="bpmn-fields">
      <Field
        label="Progress check"
        hint="For a loop that may run many times (issues, units, retries of a sub-process). Without it, the action stops after 5 runs in a row with nobody stepping in; with it, the loop goes on as long as it makes progress."
      >
        <label className="check">
          <input
            type="checkbox"
            checked={!!policy}
            onChange={(e) => (e.target.checked ? setPolicy({}) : set({ progress: undefined }))}
          />{" "}
          Check progress instead of counting runs
        </label>
      </Field>
      {policy && (
        <>
          <Field label="Measure" hint="The variable that measures the work after each run, e.g. fix.remaining: a number, or a list or set of units (its size counts).">
            <input value={policy.measure ?? ""} onChange={(e) => setPolicy({ measure: e.target.value.trim() })} placeholder="fix.remaining" />
          </Field>
          <Field
            label="Progress is"
            hint="Going down: remaining work shrinks past its lowest so far. Going up: accepted units add up — a set must gain a unit it never had; a number must pass its highest. Anything else is no progress, even when other values changed."
          >
            <select value={policy.direction ?? "decrease"} onChange={(e) => setPolicy({ direction: e.target.value as ProgressPolicy["direction"] })}>
              <option value="decrease">the measure going down</option>
              <option value="increase">the measure going up</option>
            </select>
          </Field>
          <Field
            label="State"
            hint="The variables whose values are the state of the work, separated by commas. Only these (and the measure) are compared: timestamps, attempt ids and logs left out do not count as change. A state seen before means the loop goes round in circles."
          >
            <input value={names(policy.state)} onChange={(e) => setPolicy({ state: parseNames(e.target.value) })} placeholder="fix.remaining, fix.current" />
          </Field>
          <Field label="Runs without progress allowed" hint="How many runs in a row may make no progress before the loop pauses. 0: it pauses at the first.">
            <input type="number" min={0} value={policy.allowance ?? 0} onChange={(e) => setPolicy({ allowance: Number(e.target.value) || undefined })} />
          </Field>
          <Field
            label="Ceiling"
            hint="The most runs this scope may ever take, progress or not, across every epoch: a safety limit independent of the measure. Only a person's correction can raise it."
          >
            <input type="number" min={1} value={policy.ceiling ?? ""} onChange={(e) => setPolicy({ ceiling: Number(e.target.value) || undefined })} />
          </Field>
          <Field
            label="Scope"
            hint="What the measurements belong to, e.g. ${campaign}: every item of that scope shares one history, so a new item does not start the count again. Empty: this item."
          >
            <input value={policy.scope ?? ""} onChange={(e) => setPolicy({ scope: e.target.value })} placeholder="${campaign}" />
          </Field>
          <Field
            label="Inputs"
            hint="The variables the loop works from (a reference, a baseline). When they are changed from outside the loop, a new epoch starts: a paused loop goes on, and what was measured before stays on record. A change the loop makes itself does not count."
          >
            <input value={names(policy.inputs)} onChange={(e) => setPolicy({ inputs: parseNames(e.target.value) })} placeholder="reference" />
          </Field>
          <Field
            label="Unresolved"
            hint="The units not yet resolved (a count or a list). An end event is not reached while the last run still counted some. Empty: with progress going down, what the measure counts is what remains."
          >
            <input value={policy.unresolved ?? ""} onChange={(e) => setPolicy({ unresolved: e.target.value.trim() || undefined })} placeholder="fix.unresolved" />
          </Field>
          <Field
            label="Eligible"
            hint="The units that can be worked on now (a count or a list). When none can while some remain unresolved — refused, blocked — the loop pauses instead of running for nothing."
          >
            <input value={policy.eligible ?? ""} onChange={(e) => setPolicy({ eligible: e.target.value.trim() || undefined })} placeholder="fix.eligible" />
          </Field>
        </>
      )}
    </div>
  );
}
