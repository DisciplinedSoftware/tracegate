// Decisions: the DMN files whose decisions a business-rule task can name (`data.decision_ref`).
// Import a file, look at what each decision needs and how it decides, and try it out.
import { useRef, useState } from "react";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { api, type DecisionFile, type DecisionInfo, type DmnLogic, type Variables } from "../api";
import { ErrorBox, Icon, ago } from "../util";

/** A cell of a decision table as text: an expression as written, anything else as JSON. */
function cell(v: unknown): string {
  if (v === undefined || v === null) return "";
  if (typeof v === "string") return v;
  if (typeof v === "object" && !Array.isArray(v)) {
    const o = v as Record<string, unknown>;
    for (const key of ["expression", "text", "name", "label"]) if (typeof o[key] === "string" && o[key]) return o[key] as string;
  }
  return JSON.stringify(v);
}

/** The label of a column, when the file gives one that differs from what is shown. */
function columnLabel(v: unknown): string {
  if (typeof v !== "object" || v === null || Array.isArray(v)) return "";
  const label = (v as Record<string, unknown>).label;
  return typeof label === "string" && label !== cell(v) ? label : "";
}

const POLICY: Record<string, string> = {
  unique: "Unique: at most one rule may match",
  first: "First: the first matching rule",
  any: "Any: matching rules must agree",
  priority: "Priority: the best output wins",
  collect: "Collect: all matching rules",
  rule_order: "Rule order: all, in rule order",
  output_order: "Output order: all, best output first",
};

/** How a decision decides, read-only: its table, or its expression. */
function Logic({ logic }: { logic: DmnLogic | null }) {
  if (!logic) return <p className="muted small">The file gives this decision no logic: it cannot be evaluated.</p>;
  if (logic.kind === "table" && logic.table) {
    const t = logic.table;
    const [inputs, outputs, rules] = [t.inputs ?? [], t.outputs ?? [], t.rules ?? []];
    const policy = (t.hit_policy ?? "unique").toLowerCase();
    return (
      <>
        <p className="muted small">
          Decision table · {POLICY[policy] ?? policy}
          {t.aggregation ? ` · ${t.aggregation}` : ""} · tests and values are FEEL
        </p>
        <div className="decision-scroll">
          <table className="decision-table read-only">
            <thead>
              <tr>
                <th className="rule-n">#</th>
                {inputs.map((v, c) => (
                  <th key={`i${c}`} className="in" title={columnLabel(v) || "Input"}>
                    <code>{cell(v)}</code>
                  </th>
                ))}
                {outputs.map((v, c) => (
                  <th key={`o${c}`} className="out" title={columnLabel(v) || "Output"}>
                    <code>{cell(v)}</code>
                  </th>
                ))}
              </tr>
            </thead>
            <tbody>
              {rules.map((rule, r) => (
                <tr key={r}>
                  <td className="rule-n">{r + 1}</td>
                  {inputs.map((_, c) => (
                    <td key={`i${c}`} className="in">
                      <code>{cell((rule.when ?? [])[c]) || "-"}</code>
                    </td>
                  ))}
                  {outputs.map((_, c) => (
                    <td key={`o${c}`} className="out">
                      <code>{cell((rule.then ?? [])[c])}</code>
                    </td>
                  ))}
                </tr>
              ))}
            </tbody>
          </table>
        </div>
      </>
    );
  }
  if (logic.kind === "literal") {
    return (
      <div className="command-box">
        <p className="muted small">A FEEL expression</p>
        <pre className="mono">{logic.text ?? ""}</pre>
      </div>
    );
  }
  return (
    <details className="command-box">
      <summary className="muted small">Decides by a {logic.kind} (as read from the file)</summary>
      <pre className="mono">{JSON.stringify(logic, null, 2)}</pre>
    </details>
  );
}

/** Every input a decision reads, its own and those of the decisions it requires. */
function inputsOf(decision: DecisionInfo, all: DecisionInfo[], seen = new Set<string>()): string[] {
  if (seen.has(decision.id)) return [];
  seen.add(decision.id);
  const out = [...decision.inputs];
  for (const name of decision.requires) {
    const required = all.find((d) => d.name === name || d.id === name);
    if (required) for (const input of inputsOf(required, all, seen)) if (!out.includes(input)) out.push(input);
  }
  return out;
}

/** The variables to fill in for a decision: every input it reads, those of imported files under the import's name. */
function template(decision: DecisionInfo, all: DecisionInfo[]): Variables {
  const ways = decision.reads ?? inputsOf(decision, all).map((name) => [name]);
  const out: Variables = {};
  for (const way of ways) {
    let at: Record<string, unknown> = out;
    way.forEach((name, i) => {
      if (i === way.length - 1) {
        if (!(name in at)) at[name] = null;
        return;
      }
      const inner = at[name];
      if (typeof inner !== "object" || inner === null) at[name] = {};
      at = at[name] as Record<string, unknown>;
    });
  }
  return out;
}

function TryIt({ file, decision }: { file: DecisionFile; decision: DecisionInfo }) {
  const [text, setText] = useState(() => JSON.stringify(template(decision, file.decisions), null, 2));
  let variables: Variables | null = null;
  let problem = "";
  try {
    const parsed: unknown = JSON.parse(text.trim() || "{}");
    if (typeof parsed === "object" && parsed !== null && !Array.isArray(parsed)) variables = parsed as Variables;
    else problem = "The variables must be a JSON object, e.g. {\"amount\": 5}.";
  } catch {
    problem = "This is not valid JSON yet.";
  }
  const evaluate = useMutation({ mutationFn: () => api.decisionEvaluate(file.id, decision.id, variables ?? {}) });
  return (
    <div className="try-it">
      <label className="field">
        <span>Try it with</span>
        <textarea
          className="mono"
          rows={Math.min(8, Math.max(3, text.split("\n").length))}
          value={text}
          spellCheck={false}
          aria-label={`Variables for ${decision.name}`}
          onChange={(e) => {
            setText(e.target.value);
            evaluate.reset();
          }}
        />
        {problem && <small className="muted">{problem}</small>}
      </label>
      <div className="action-buttons">
        <button type="button" className="btn small" disabled={!variables || evaluate.isPending} aria-label={`Evaluate ${decision.name}`} onClick={() => evaluate.mutate()}>
          <Icon name="play" size={12} /> Evaluate
        </button>
      </div>
      {evaluate.data && (
        <div className="command-box try-result" aria-label={`Result of ${decision.name}`}>
          <p className="muted small">Result</p>
          <pre className="mono">{JSON.stringify(evaluate.data.result, null, 2)}</pre>
        </div>
      )}
      <ErrorBox error={evaluate.error} />
    </div>
  );
}

function FileCard({ file }: { file: DecisionFile }) {
  const client = useQueryClient();
  const [open, setOpen] = useState<string | null>(null);
  const full = useQuery({ queryKey: ["decision", file.id, file.version], queryFn: () => api.decision(file.id), enabled: open !== null });
  const remove = useMutation({
    mutationFn: () => api.decisionDelete(file.id),
    onSuccess: () => void client.invalidateQueries({ queryKey: ["decisions"] }),
  });
  return (
    <article className="card decision-file" aria-label={file.name}>
      <div className="decision-file-head">
        <span className="card-title">{file.name}</span>
        <span className="card-meta">
          <span>
            file id <code>{file.key}</code>
          </span>
          <span>version {file.version}</span>
          <span>imported {ago(file.updated_at)}</span>
        </span>
        <span className="spacer" />
        <button
          className="btn small danger"
          disabled={remove.isPending}
          aria-label={`Delete ${file.name}`}
          onClick={() => confirm(`Delete '${file.name}'? Business-rule tasks that name one of its decisions then stop with a problem until it is imported again.`) && remove.mutate()}
        >
          <Icon name="trash" size={13} /> Delete
        </button>
      </div>
      <ErrorBox error={remove.error} />
      {(file.imports ?? []).length > 0 && (
        <p className="muted small decision-imports" aria-label={`Imports of ${file.name}`}>
          Imports{" "}
          {(file.imports ?? []).map((i, n) => (
            <span key={`${i.namespace}${n}`}>
              {n > 0 && ", "}
              {i.file ? (
                <>
                  '{i.file.name}'{i.name ? <> as <code>{i.name}</code></> : " without a name"}
                </>
              ) : (
                <span className="hint warn" title="Import that file too: the decisions that need it cannot be made until then.">
                  <Icon name="warn" size={12} /> a file that is not imported yet{i.name ? <> (as <code>{i.name}</code>)</> : ""}, namespace <code>{i.namespace}</code>
                </span>
              )}
            </span>
          ))}
        </p>
      )}
      {file.decisions.length === 0 && (
        <p className="muted small">This file holds no decision of its own: what it defines is for the files that import it.</p>
      )}
      <ul className="decision-list">
        {file.decisions.map((d) => {
          const logic = full.data?.model.decisions?.find((x) => x.id === d.id)?.logic ?? null;
          const shown = open === d.id;
          return (
            <li key={d.id} className={shown ? "open" : ""}>
              <div className="decision-row">
                <button className="link strong" aria-expanded={shown} onClick={() => setOpen(shown ? null : d.id)} title={shown ? "Hide" : "Show how it decides, and try it"}>
                  {d.name}
                </button>
                <code className="muted" title="The id: what a business-rule task can name as its decision, besides the name">
                  {d.id}
                </code>
                <span className="muted small">
                  {d.kind === "table" ? "decision table" : d.kind === "literal" ? "expression" : d.kind ?? "no logic"}
                  {d.inputs.length > 0 && <> · reads {d.inputs.join(", ")}</>}
                  {d.requires.length > 0 && <> · requires {d.requires.join(", ")}</>}
                </span>
              </div>
              {shown && (
                <div className="decision-body">
                  {full.isLoading ? <p className="muted small">Loading…</p> : <Logic logic={logic} />}
                  <ErrorBox error={full.error} />
                  <TryIt file={file} decision={d} />
                </div>
              )}
            </li>
          );
        })}
      </ul>
    </article>
  );
}

export function Decisions() {
  const client = useQueryClient();
  const files = useQuery({ queryKey: ["decisions"], queryFn: api.decisions });
  const [pasted, setPasted] = useState("");
  const [pasting, setPasting] = useState(false);
  const fileInput = useRef<HTMLInputElement>(null);
  const load = useMutation({
    mutationFn: (source: string) => api.decisionImport(source),
    onSuccess: () => {
      setPasted("");
      setPasting(false);
      if (fileInput.current) fileInput.current.value = "";
      void client.invalidateQueries({ queryKey: ["decisions"] });
    },
  });
  const imported = load.data;
  return (
    <div className="page">
      <div className="page-head">
        <div>
          <h1>Decisions</h1>
          <p className="muted">
            DMN files. A business-rule task names one of their decisions (by id or name) and the engine evaluates it, with the decisions it requires.
          </p>
        </div>
        <div className="head-actions">
          <input
            ref={fileInput}
            type="file"
            accept=".dmn,.xml,application/xml,text/xml"
            hidden
            aria-label="DMN file"
            onChange={async (e) => {
              const file = e.target.files?.[0];
              if (file) load.mutate(await file.text());
            }}
          />
          <button className="btn primary" disabled={load.isPending} onClick={() => fileInput.current?.click()}>
            <Icon name="upload" size={14} /> Import a DMN file
          </button>
          <button className="btn" disabled={load.isPending} onClick={() => setPasting((p) => !p)}>
            Paste XML
          </button>
        </div>
      </div>
      {pasting && (
        <form
          className="form paste-dmn"
          onSubmit={(e) => {
            e.preventDefault();
            if (pasted.trim()) load.mutate(pasted);
          }}
        >
          <label>
            DMN XML
            <textarea className="mono" rows={8} value={pasted} spellCheck={false} placeholder={'<definitions xmlns="https://www.omg.org/spec/DMN/20191111/MODEL/" …>'} onChange={(e) => setPasted(e.target.value)} />
          </label>
          <footer>
            <button className="btn primary" disabled={!pasted.trim() || load.isPending}>
              Import
            </button>
          </footer>
        </form>
      )}
      <ErrorBox error={load.error} />
      {imported && (
        <div className={imported.warnings?.length ? "warnings" : "imported-note muted small"} role="status">
          {imported.warnings?.length ? (
            <>
              <h4>
                <Icon name="warn" /> '{imported.name}' was imported (version {imported.version}), with remarks
              </h4>
              <ul>
                {imported.warnings.map((w) => (
                  <li key={w}>{w}</li>
                ))}
              </ul>
            </>
          ) : (
            `'${imported.name}' was imported (version ${imported.version}): ${imported.decisions.length} decision${imported.decisions.length === 1 ? "" : "s"}.`
          )}
        </div>
      )}
      <ErrorBox error={files.error} />
      {files.data && files.data.length === 0 && (
        <div className="empty">
          <p className="muted">No DMN file has been imported yet.</p>
          <p className="muted small">A business-rule task can also carry its decision table itself; a DMN file is for decisions shared by several processes or written in another tool.</p>
        </div>
      )}
      <div className="decision-files">{files.data?.map((f) => <FileCard key={f.id} file={f} />)}</div>
    </div>
  );
}
