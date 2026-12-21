import { useState } from "react";
import type { GNode, Graph } from "../api";
import { Icon } from "../util";
import { dataSetter } from "./BpmnFields";

type AskKind = "artifact" | "confirm" | "text";

interface Row {
  name: string;
  kind: AskKind;
  description: string;
  required: boolean;
  /** The name follows the words until the author writes one: a statement or a question needs none of its own. */
  named: boolean;
}

const NAME = /^[a-z_][a-z0-9_]*$/;

/** What each kind is, in the author's words, and what its line of text is for. */
const KINDS: { kind: AskKind; label: string; words: string; hint: string }[] = [
  { kind: "artifact", label: "A file or a link", words: "What is wanted", hint: "The person hands in a file or gives a link. A later step can be shown it." },
  { kind: "confirm", label: "A box to tick", words: "The statement to confirm, e.g. The tests pass", hint: "The person ticks it to say it is so." },
  { kind: "text", label: "A short answer", words: "The question, e.g. Which version?", hint: "The person types an answer." },
];

/** Words brought to what a name may be: lower case, digits and _. */
function tidy(typed: string): string {
  return typed
    .toLowerCase()
    .replace(/[\s-]+/g, "_")
    .replace(/[^a-z0-9_]/g, "")
    .replace(/^[0-9]+/, "")
    .slice(0, 48);
}

function rowsOf(node: GNode): Row[] {
  const asks = node.data?.asks;
  if (!Array.isArray(asks)) return [];
  return asks
    .filter((a): a is Record<string, unknown> => typeof a === "object" && a !== null)
    .map((a) => ({
      name: String(a.name ?? ""),
      kind: a.type === "confirm" || a.type === "text" ? a.type : "artifact",
      description: String(a.description ?? ""),
      required: a.required !== false,
      named: true,
    }));
}

/** Every artifact the other steps of the diagram can leave: what they ask to be handed in, and the
 * evidence roles of their result contracts. */
function artifactsOf(graph: Graph, but: string): string[] {
  const names = new Set<string>();
  for (const n of graph.nodes) {
    if (n.id !== but) for (const row of rowsOf(n)) if (row.kind === "artifact" && NAME.test(row.name)) names.add(row.name);
    const contracts = [n.run?.result, (n.data?.external as { result?: unknown } | undefined)?.result];
    for (const contract of contracts) {
      const outcomes = (contract as { outcomes?: Record<string, { evidence?: string[] }> } | undefined)?.outcomes ?? {};
      for (const outcome of Object.values(outcomes)) for (const role of outcome.evidence ?? []) names.add(role);
    }
  }
  return [...names].sort();
}

/** What a step done by a person asks of them before it is closed (files and links to hand in,
 * boxes to tick, short answers), and which artifacts handed in earlier it shows them. Rows are
 * kept here while they are typed: only complete ones go to the diagram. */
export function AskFields({ node, graph, mode, onNode }: { node: GNode; graph: Graph; mode: "person" | "gate" | "command" | "uses"; onNode: (change: Partial<GNode>) => void }) {
  const gate = mode === "gate";
  // A command reads files: it is asked for no tick and no answer.
  const files = mode === "command";
  // A command that starts by itself asks nothing: it is only given what was handed in before.
  const usesOnly = mode === "uses";
  const set = dataSetter(node, onNode);
  const [rows, setRows] = useState<Row[]>(() => rowsOf(node));
  const write = (next: Row[]) => {
    // A statement or a question is named after its words, apart from the names already taken.
    const taken = new Set<string>();
    const named = next.map((r, i) => {
      // Words that give no name (symbols, another alphabet) still get one, once there are words.
      const fallback = r.description.trim() ? `${r.kind === "confirm" ? "confirm" : "answer"}_${i + 1}` : "";
      let name = r.named || r.kind === "artifact" ? r.name : tidy(r.description).replace(/^_+|_+$/g, "") || fallback;
      if (!r.named && r.kind !== "artifact" && name) {
        const base = name;
        for (let n = 2; taken.has(name); n++) name = `${base}_${n}`;
      }
      if (name) taken.add(name);
      return { ...r, name };
    });
    setRows(named);
    const seen = new Set<string>();
    const complete = named.filter((r) => NAME.test(r.name) && (r.kind !== "confirm" || r.description.trim() !== "") && !seen.has(r.name) && seen.add(r.name));
    set({
      asks: complete.length
        ? complete.map((r) => ({
            name: r.name,
            ...(r.kind === "artifact" ? {} : { type: r.kind }),
            ...(r.description.trim() ? { description: r.description.trim() } : {}),
            ...(r.required ? {} : { required: false }),
          }))
        : undefined,
    });
  };
  const patch = (i: number, change: Partial<Row>) => write(rows.map((r, j) => (j === i ? { ...r, ...change } : r)));
  const add = (kind: AskKind) => setRows([...rows, { name: "", kind, description: "", required: true, named: kind === "artifact" }]);
  const available = artifactsOf(graph, node.id);
  const uses = Array.isArray(node.data?.uses) ? (node.data?.uses as unknown[]).map(String) : [];
  const toggle = (name: string, on: boolean) => {
    const next = on ? [...uses, name] : uses.filter((u) => u !== name);
    set({ uses: next.length ? next : undefined });
  };
  const twice = rows.map((r, i) => r.name !== "" && rows.findIndex((x) => x.name === r.name) !== i);
  const shown = [...new Set([...available, ...uses])];
  if (usesOnly) {
    if (shown.length === 0) return null;
    return (
      <div className="bpmn-fields ask-fields">
        <div className="ask-uses">
          <span className="field-label" title="Each is a file the command finds as $TG_GIVEN_<NAME>">
            Give the command what was handed in before as
          </span>
          {shown.map((name) => (
            <label key={name} className="check">
              <input type="checkbox" checked={uses.includes(name)} onChange={(e) => toggle(name, e.target.checked)} /> <code>{name}</code>
            </label>
          ))}
        </div>
      </div>
    );
  }
  return (
    <div className="bpmn-fields ask-fields">
      <h4>{files ? "Before the command runs, the person" : gate ? "Before deciding, the person" : "Before closing it, the person"}</h4>
      {rows.length === 0 && (
        <p className="muted small">
          {files ? "Nothing is asked yet: add the file the command checks." : `Nothing is asked: the person reads what to do and presses ${gate ? "one of the gate's ways out" : "Done"}.`}
        </p>
      )}
      {rows.map((r, i) => {
        const what = KINDS.find((k) => k.kind === r.kind) ?? KINDS[0];
        return (
          <div key={i} className={`ask-edit ask-${r.kind}`}>
            <select value={r.kind} aria-label={`Ask ${i + 1} kind`} title={what.hint} onChange={(e) => patch(i, { kind: e.target.value as AskKind, named: e.target.value === "artifact" ? true : r.named && r.name !== "" })}>
              <option value="artifact">{files ? "hands in a file" : "hands in a file or a link"}</option>
              {(!files || r.kind === "confirm") && <option value="confirm">ticks a box</option>}
              {(!files || r.kind === "text") && <option value="text">types a short answer</option>}
            </select>
            <label className="check" title="The step cannot be closed without it">
              <input type="checkbox" checked={r.required} onChange={(e) => patch(i, { required: e.target.checked })} /> required
            </label>
            {/* A command that checks a hand-in asks for at least one file. */}
            {files && rows.length === 1 ? (
              <span />
            ) : (
              <button type="button" className="icon-btn" aria-label={`Remove ask ${i + 1}`} onClick={() => write(rows.filter((_, j) => j !== i))}>
                <Icon name="x" size={14} />
              </button>
            )}
            {r.kind === "artifact" && (
              <input
                className="mono ask-name"
                value={r.name}
                placeholder="its name, e.g. report"
                aria-label={`Ask ${i + 1} name`}
                title="The artifact's name: later steps are shown it under this name"
                spellCheck={false}
                onChange={(e) => patch(i, { name: tidy(e.target.value), named: true })}
              />
            )}
            <input className="ask-words" value={r.description} placeholder={what.words} aria-label={`Ask ${i + 1} description`} onChange={(e) => patch(i, { description: e.target.value })} />
            {twice[i] && <small className="muted">This name is already asked for here.</small>}
            {gate && r.kind !== "artifact" && r.required && i === rows.findIndex((x) => x.kind !== "artifact" && x.required) && (
              <small className="muted">Required whichever way out is taken, "no" included: untick required for what only a "yes" needs.</small>
            )}
          </div>
        );
      })}
      <div className="ask-add">
        <span className="muted small">Ask for</span>
        <button type="button" className="link small" onClick={() => add("artifact")}>
          <Icon name="plus" size={12} /> {files ? "a file" : "a file or a link"}
        </button>
        {!files && (
          <>
            <button type="button" className="link small" onClick={() => add("confirm")}>
              <Icon name="plus" size={12} /> a box to tick
            </button>
            <button type="button" className="link small" onClick={() => add("text")}>
              <Icon name="plus" size={12} /> a short answer
            </button>
          </>
        )}
      </div>
      {(available.length > 0 || uses.length > 0) && (
        <div className="ask-uses">
          <span className="field-label">{files ? "Give the command what was handed in before as" : "Show the person what was handed in before as"}</span>
          {shown.map((name) => (
            <label key={name} className="check">
              <input type="checkbox" checked={uses.includes(name)} onChange={(e) => toggle(name, e.target.checked)} /> <code>{name}</code>
            </label>
          ))}
        </div>
      )}
    </div>
  );
}
