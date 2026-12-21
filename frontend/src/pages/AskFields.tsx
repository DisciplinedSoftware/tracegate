import { useState } from "react";
import type { GNode, Graph } from "../api";
import { Icon } from "../util";
import { dataSetter } from "./BpmnFields";

interface Row {
  name: string;
  description: string;
  required: boolean;
}

const NAME = /^[a-z_][a-z0-9_]*$/;

/** A name as typed, brought to what an artifact name may be: lower case, digits and _. */
function tidy(typed: string): string {
  return typed
    .toLowerCase()
    .replace(/[\s-]+/g, "_")
    .replace(/[^a-z0-9_]/g, "")
    .replace(/^[0-9]+/, "")
    .slice(0, 64);
}

function rowsOf(node: GNode): Row[] {
  const asks = node.data?.asks;
  if (!Array.isArray(asks)) return [];
  return asks
    .filter((a): a is Record<string, unknown> => typeof a === "object" && a !== null)
    .map((a) => ({ name: String(a.name ?? ""), description: String(a.description ?? ""), required: a.required !== false }));
}

/** Every artifact the other steps of the diagram can leave: what they ask for, and the evidence
 * roles of their result contracts. */
function artifactsOf(graph: Graph, but: string): string[] {
  const names = new Set<string>();
  for (const n of graph.nodes) {
    if (n.id !== but) for (const row of rowsOf(n)) if (NAME.test(row.name)) names.add(row.name);
    const contracts = [n.run?.result, (n.data?.external as { result?: unknown } | undefined)?.result];
    for (const contract of contracts) {
      const outcomes = (contract as { outcomes?: Record<string, { evidence?: string[] }> } | undefined)?.outcomes ?? {};
      for (const outcome of Object.values(outcomes)) for (const role of outcome.evidence ?? []) names.add(role);
    }
  }
  return [...names].sort();
}

/** What a step done by a person asks for before it is closed, and which artifacts handed in
 * earlier it is shown. Rows are kept here while they are typed: only named ones go to the diagram. */
export function AskFields({ node, graph, onNode }: { node: GNode; graph: Graph; onNode: (change: Partial<GNode>) => void }) {
  const set = dataSetter(node, onNode);
  const [rows, setRows] = useState<Row[]>(() => rowsOf(node));
  const write = (next: Row[]) => {
    setRows(next);
    const seen = new Set<string>();
    const named = next.filter((r) => NAME.test(r.name) && !seen.has(r.name) && seen.add(r.name));
    set({
      asks: named.length
        ? named.map((r) => ({ name: r.name, ...(r.description.trim() ? { description: r.description.trim() } : {}), ...(r.required ? {} : { required: false }) }))
        : undefined,
    });
  };
  const patch = (i: number, change: Partial<Row>) => write(rows.map((r, j) => (j === i ? { ...r, ...change } : r)));
  const available = artifactsOf(graph, node.id);
  const uses = Array.isArray(node.data?.uses) ? (node.data?.uses as unknown[]).map(String) : [];
  const toggle = (name: string, on: boolean) => {
    const next = on ? [...uses, name] : uses.filter((u) => u !== name);
    set({ uses: next.length ? next : undefined });
  };
  const twice = rows.map((r, i) => r.name !== "" && rows.findIndex((x) => x.name === r.name) !== i);
  return (
    <div className="bpmn-fields ask-fields">
      <h4>Artifacts</h4>
      <p className="muted small">
        What the person hands in before closing this step: a file or a link per name. The step's description says what to do. A required one must be there before the step
        can be closed.
      </p>
      {rows.map((r, i) => (
        <div key={i} className="ask-edit">
          <input
            className="mono"
            value={r.name}
            placeholder="name, e.g. report"
            aria-label={`Artifact ${i + 1} name`}
            spellCheck={false}
            onChange={(e) => patch(i, { name: tidy(e.target.value) })}
          />
          <input value={r.description} placeholder="What is wanted" aria-label={`Artifact ${i + 1} description`} onChange={(e) => patch(i, { description: e.target.value })} />
          <label className="check" title="The step cannot be closed without it">
            <input type="checkbox" checked={r.required} onChange={(e) => patch(i, { required: e.target.checked })} /> required
          </label>
          <button type="button" className="icon-btn" aria-label={`Remove artifact ${i + 1}`} onClick={() => write(rows.filter((_, j) => j !== i))}>
            <Icon name="x" size={14} />
          </button>
          {twice[i] && <small className="muted">This name is already asked for here.</small>}
        </div>
      ))}
      <button type="button" className="link small" onClick={() => setRows([...rows, { name: "", description: "", required: true }])}>
        <Icon name="plus" size={12} /> Ask for an artifact
      </button>
      {(available.length > 0 || uses.length > 0) && (
        <div className="ask-uses">
          <span className="field-label">Show the person what was handed in before as</span>
          {[...new Set([...available, ...uses])].map((name) => (
            <label key={name} className="check">
              <input type="checkbox" checked={uses.includes(name)} onChange={(e) => toggle(name, e.target.checked)} /> <code>{name}</code>
            </label>
          ))}
        </div>
      )}
    </div>
  );
}
