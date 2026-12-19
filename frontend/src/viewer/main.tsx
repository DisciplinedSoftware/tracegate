// The read-only viewer of a published project, served by the publication service. It reads what
// a desktop published; it has no way to change, run or start anything, and no desktop controls.

import { AuditLog, type AuditEntry } from "../execution/AuditLog";
import { CampaignReport, type CampaignReportData } from "../execution/CampaignReport";
import { StrictMode, useCallback, useEffect, useMemo, useRef, useState } from "react";
import { createRoot } from "react-dom/client";
import "../app.css";
import "./viewer.css";
import { StepTree, type Cursor, type StepPage, type StepRow } from "../execution/StepTree";

interface Entry {
  id: string;
  kind: "record" | "blob";
  sha256: string;
  size: number;
  name?: string;
}

interface Manifest {
  project_id: string;
  revision: number;
  parent_revision: number | null;
  created_at: string;
  sections: Record<string, Entry[]>;
}

interface RevisionRow {
  revision: number;
  parent: number | null;
  created_at: string;
  committed_at: string;
}

class Gone extends Error {}

async function get<T>(path: string): Promise<T> {
  const r = await fetch(`/api/view/projects/${path}`, { credentials: "same-origin" });
  if (r.status === 401) throw new Gone("This link was revoked, or the session ended. Ask the owner for a new link.");
  if (!r.ok) throw new Error(`The service answered ${r.status}.`);
  return (await r.json()) as T;
}

function when(iso: string | null | undefined): string {
  return iso ? new Date(iso).toLocaleString() : "";
}

function size(n: number): string {
  return n < 1024 ? `${n} B` : n < 1048576 ? `${(n / 1024).toFixed(1)} KB` : `${(n / 1048576).toFixed(1)} MB`;
}

/** Opens the link: its secret (after '#') is exchanged for a session, then removed from the address. */
async function open(): Promise<string> {
  const secret = window.location.hash.slice(1);
  if (secret.startsWith("tgv_")) {
    // The secret leaves the address bar and the history before anything else happens.
    window.history.replaceState(null, "", "/view");
    const r = await fetch("/api/view/session", {
      method: "POST",
      credentials: "same-origin",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ token: secret }),
    });
    if (!r.ok) throw new Gone("This link is not valid, or was revoked. Ask the owner for a new link.");
    const { project_id } = (await r.json()) as { project_id: string };
    sessionStorage.setItem("tracegate.view.project", project_id);
    window.history.replaceState(null, "", `/view?project=${encodeURIComponent(project_id)}`);
    return project_id;
  }
  const p = new URLSearchParams(window.location.search).get("project") ?? sessionStorage.getItem("tracegate.view.project");
  if (!p) throw new Gone("Open the link the owner gave you.");
  return p;
}

/** What the address says to show: a revision, a process or an item, and a state of it (the path of scopes to it). */
function fromAddress(): { revision: number | null; selected: Selection | null } {
  const q = new URLSearchParams(window.location.search);
  const revision = Number(q.get("revision")) || null;
  const visit = q.get("visit")?.split("/").filter(Boolean);
  const selected: Selection | null = q.get("item")
    ? { kind: "item", id: q.get("item")!, visit: visit?.length ? visit : undefined }
    : q.get("process")
      ? { kind: "process", id: q.get("process")! }
      : q.get("campaign")
        ? { kind: "campaign", id: q.get("campaign")! }
        : q.get("view") === "all"
        ? { kind: "all", id: "" }
        : null;
  return { revision, selected };
}

/** Keeps the address in step with what is shown, so it can be copied as a link to it. */
function address(project: string, revision: number | null, selected: Selection | null): string {
  const q = new URLSearchParams({ project });
  if (revision !== null) q.set("revision", String(revision));
  if (selected?.kind === "item") q.set("item", selected.id);
  if (selected?.kind === "process") q.set("process", selected.id);
  if (selected?.kind === "all") q.set("view", "all");
  if (selected?.kind === "campaign") q.set("campaign", selected.id);
  if (selected?.kind === "item" && selected.visit?.length) q.set("visit", selected.visit.join("/"));
  return `/view?${q.toString().replace(/%2F/g, "/")}`;
}

/** The address names a revision only when one was chosen (or linked to): otherwise it follows the latest. */
function toAddress(project: string, revision: number | null, selected: Selection | null) {
  const next = address(project, revision, selected);
  if (window.location.pathname + window.location.search !== next) window.history.replaceState(null, "", next);
}

function Viewer() {
  const [project, setProject] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [revisions, setRevisions] = useState<RevisionRow[]>([]);
  const [servedAt, setServedAt] = useState("");
  const [chosen, setChosen] = useState<number | null>(null);
  // A revision the reader chose or opened a link to: kept in the address. Otherwise it follows the latest.
  const [fixed, setFixed] = useState(() => fromAddress().revision !== null);
  // What is open stays open when another revision is chosen.
  const [selected, setSelected] = useState<Selection | null>(() => fromAddress().selected);
  useEffect(() => {
    const wanted = fromAddress().revision;
    open()
      .then(async (p) => {
        setProject(p);
        const info = await get<{ head: number | null; revisions: RevisionRow[]; served_at: string }>(encodeURIComponent(p));
        setRevisions(info.revisions);
        setServedAt(info.served_at);
        setChosen(wanted && info.revisions.some((r) => r.revision === wanted) ? wanted : info.head);
      })
      .catch((e: Error) => setError(e.message));
  }, []);
  useEffect(() => {
    if (project && chosen !== null) toAddress(project, fixed ? chosen : null, selected);
  }, [project, chosen, selected, fixed]);
  if (error) {
    return (
      <main className="viewer">
        <h1>Tracegate</h1>
        <p role="alert">{error}</p>
      </main>
    );
  }
  if (!project || chosen === null) {
    return (
      <main className="viewer">
        <p>{project ? "Nothing is published for this project." : "Opening…"}</p>
      </main>
    );
  }
  return (
    <Revision
      key={chosen}
      project={project}
      revision={chosen}
      revisions={revisions}
      servedAt={servedAt}
      onChoose={(r) => {
        setFixed(true);
        setChosen(r);
      }}
      permalink={address(project, chosen, selected)}
      onGone={setError}
      selected={selected}
      onSelect={setSelected}
    />
  );
}

/** `visit`: a state of the item, as the path of states from the top level to it. */
type Selection = { kind: "process" | "item" | "overview" | "all" | "campaign"; id: string; visit?: string[] };

interface IndexRecord {
  processes: { id: string; name: string; version: number; items: { id: string; name: string; status: string; outcome: string }[] }[];
  /** The campaigns of the project, each with its report (`report:campaign:{id}`); `all` is every run. */
  campaigns?: { id: string; name: string }[];
}

/** The records a view of the selection needs. */
function needs(selected: Selection | null, index: IndexRecord | undefined): string[] {
  if (!selected || !index) return [];
  if (selected.kind === "campaign") return [`report:campaign:${selected.id}`];
  if (selected.kind === "process") return [`process:${selected.id}`, `process:${selected.id}/drawing`, `process:${selected.id}/audit`];
  if (selected.kind !== "item") return [];
  const process = index.processes.find((p) => p.items.some((i) => i.id === selected.id))?.id;
  // The states it went through are loaded when its history is opened, one scope at a time.
  const item = ["state", "history", "gates", "progress", "documents", "notes", "jobs", "external", "attempts"].map((r) => `item:${selected.id}/${r}`);
  return process ? [`process:${process}`, `process:${process}/drawing`, ...item] : item;
}

function Revision(props: {
  project: string;
  revision: number;
  revisions: RevisionRow[];
  servedAt: string;
  onChoose: (r: number) => void;
  onGone: (m: string) => void;
  selected: Selection | null;
  onSelect: (s: Selection) => void;
  /** A link to exactly what is shown, in this revision. */
  permalink: string;
}) {
  const { project, revision } = props;
  const base = `${encodeURIComponent(project)}/revisions/${revision}`;
  const [manifest, setManifest] = useState<Manifest | null>(null);
  const [records, setRecords] = useState<Record<string, unknown>>({});
  const { selected, onSelect: setSelected } = props;
  const byId = useMemo(() => {
    const m: Record<string, Entry> = {};
    for (const list of Object.values(manifest?.sections ?? {})) for (const e of list) m[e.id] = e;
    return m;
  }, [manifest]);
  const record = <T,>(id: string): T | undefined => records[id] as T | undefined;
  // Records loaded on demand (a page of states): each is asked for once.
  const asked = useRef(new Map<string, Promise<unknown>>());
  const fetchRecord = useCallback(
    (id: string): Promise<unknown> => {
      const entry = byId[id];
      if (!entry) return Promise.reject(new Error(`This revision does not have ${id}.`));
      let p = asked.current.get(id);
      if (!p) {
        p = get<unknown>(`${base}/records/${entry.sha256}`).catch((e: unknown) => {
          asked.current.delete(id);
          if (e instanceof Gone) props.onGone(e.message);
          throw e;
        });
        asked.current.set(id, p);
      }
      return p;
    },
    // eslint-disable-next-line react-hooks/exhaustive-deps
    [byId, base],
  );
  const load = async (ids: string[]) => {
    const missing = ids.filter((id) => byId[id] && !(id in records));
    if (!missing.length) return;
    try {
      const got = await Promise.all(missing.map((id) => get<unknown>(`${base}/records/${byId[id].sha256}`)));
      setRecords((r) => ({ ...r, ...Object.fromEntries(missing.map((id, i) => [id, got[i]])) }));
    } catch (e) {
      if (e instanceof Gone) props.onGone(e.message);
    }
  };
  useEffect(() => {
    setManifest(null);
    setRecords({});
    get<Manifest>(base)
      .then(setManifest)
      .catch((e: Error) => props.onGone(e.message));
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [base]);
  useEffect(() => {
    if (manifest) void load(["project", "publication", "index", "meta:kinds", "report:overview"]);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [manifest]);
  const note = record<{ taken_at: string; withheld: { name: string; sha256: string }[] }>("publication");
  const index = record<IndexRecord>("index");
  // The selection, in this revision (it may not have it: then nothing is loaded for it).
  useEffect(() => {
    void load(needs(selected, index));
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [selected, index]);
  const projectRecord = record<{ name: string; description: string }>("project");
  const committed = props.revisions.find((r) => r.revision === revision);
  return (
    <main className="viewer">
      <header className="viewer-head">
        <div>
          <h1>{projectRecord?.name ?? "Published project"}</h1>
          {projectRecord?.description && <p className="muted">{projectRecord.description}</p>}
        </div>
        <label>
          Revision{" "}
          <select value={revision} onChange={(e) => props.onChoose(Number(e.target.value))}>
            {props.revisions.map((r) => (
              <option key={r.revision} value={r.revision}>
                {r.revision} · {when(r.committed_at)}
              </option>
            ))}
          </select>
        </label>
      </header>
      <p className="as-of" role="note">
        A published copy, not live: revision {revision}, taken {when(note?.taken_at ?? manifest?.created_at)}, published{" "}
        {when(committed?.committed_at)}. Durations of what was still open are as of when it was taken. Read{" "}
        {when(props.servedAt)}. <a href={props.permalink}>Link to this revision</a>
      </p>
      <div className="viewer-body">
        <nav aria-label="Published processes">
          <button className={selected?.kind === "overview" ? "nav-item active" : "nav-item"} onClick={() => setSelected({ kind: "overview", id: "" })}>
            Overview
          </button>
          <button className={selected?.kind === "all" ? "nav-item active" : "nav-item"} onClick={() => setSelected({ kind: "all", id: "" })}>
            Everything in this revision
          </button>
          <h2 className="nav-heading">Reports</h2>
          {[{ id: "all", name: "All runs" }, ...(index?.campaigns ?? [])].map((c) => (
            <button
              key={c.id}
              className={selected?.kind === "campaign" && selected.id === c.id ? "nav-item active" : "nav-item"}
              onClick={() => setSelected({ kind: "campaign", id: c.id })}
            >
              {c.id === "all" ? c.name : `Campaign: ${c.name}`}
            </button>
          ))}
          <h2 className="nav-heading">Processes</h2>
          {index?.processes.map((p) => (
            <div key={p.id}>
              <button
                className={selected?.id === p.id ? "nav-item active" : "nav-item"}
                onClick={() => setSelected({ kind: "process", id: p.id })}
              >
                {p.name} <span className="muted">v{p.version}</span>
              </button>
              <ul>
                {p.items.map((i) => (
                  <li key={i.id}>
                    <button
                      className={selected?.id === i.id ? "nav-item sub active" : "nav-item sub"}
                      onClick={() => setSelected({ kind: "item", id: i.id })}
                    >
                      {i.name} <span className="muted">({i.status}{i.outcome ? `: ${i.outcome}` : ""})</span>
                    </button>
                  </li>
                ))}
              </ul>
            </div>
          ))}
        </nav>
        <section className="viewer-main">
          {selected?.kind === "all" ? (
            <Everything manifest={manifest} base={base} record={record} load={load} />
          ) : !selected || selected.kind === "overview" ? (
            <Overview report={record("report:overview")} withheld={note?.withheld ?? []} />
          ) : selected.kind === "campaign" ? (
            !byId[`report:campaign:${selected.id}`] ? (
              <p className="muted">This revision does not have that report.</p>
            ) : record(`report:campaign:${selected.id}`) ? (
              <div>
                <h2>{selected.id === "all" ? "All runs" : `Campaign: ${index?.campaigns?.find((c) => c.id === selected.id)?.name ?? ""}`}</h2>
                <CampaignReport
                  report={record<CampaignReportData>(`report:campaign:${selected.id}`)!}
                  note="Published: the numbers the desktop had when this revision was taken."
                  run={(item, label, visit) =>
                    index?.processes.some((p) => p.items.some((i) => i.id === item)) ? (
                      <button className="btn link" onClick={() => setSelected({ kind: "item", id: item, visit: visit?.split("/") })}>
                        {label}
                      </button>
                    ) : (
                      <span>{label}</span>
                    )
                  }
                />
              </div>
            ) : (
              <p className="muted">Loading…</p>
            )
          ) : index && !index.processes.some((p) => p.id === selected.id || p.items.some((i) => i.id === selected.id)) ? (
            <p className="muted">This revision does not have it: it was published later.</p>
          ) : selected.kind === "process" ? (
            <>
              <ProcessView graph={record(`process:${selected.id}`)} drawing={record(`process:${selected.id}/drawing`)} kinds={record("meta:kinds")} />
              <PublishedAudit key={selected.id} index={record<AuditIndex>(`process:${selected.id}/audit`)} fetchRecord={fetchRecord} />
            </>
          ) : (
            <ItemView
              key={selected.id}
              id={selected.id}
              process={index?.processes.find((p) => p.items.some((i) => i.id === selected.id))?.id ?? ""}
              record={record}
              load={load}
              fetchRecord={fetchRecord}
              entries={byId}
              base={base}
              visit={selected.visit}
              onVisit={(path) => setSelected({ kind: "item", id: selected.id, visit: path })}
              onItem={(item) => setSelected({ kind: "item", id: item })}
              hasItem={(item) => !!index?.processes.some((p) => p.items.some((i) => i.id === item))}
            />
          )}
        </section>
      </div>
    </main>
  );
}

/** The list of a process's published audit records (`process:<id>/audit:<n>`, oldest first). */
interface AuditIndex {
  total: number;
  chunks: { id: string; count: number }[];
}

/** The whole published audit log of a process, newest first, one record at a time. */
function PublishedAudit({ index, fetchRecord }: { index: AuditIndex | undefined; fetchRecord: (id: string) => Promise<unknown> }) {
  const load = useCallback(
    async (cursor: unknown) => {
      if (!index) return { entries: [], next: null };
      // The cursor counts records from the newest.
      const n = typeof cursor === "number" ? cursor : index.chunks.length - 1;
      if (n < 0) return { entries: [], next: null };
      const chunk = (await fetchRecord(index.chunks[n].id)) as { entries: AuditEntry[] };
      return { entries: [...chunk.entries].reverse(), next: n > 0 ? n - 1 : null };
    },
    [index, fetchRecord],
  );
  if (!index) return null;
  return <AuditLog total={index.total} load={load} />;
}

/** A table of the given columns of published rows: text only, never markup. */
function Rows({ label, rows, columns }: { label: string; rows: Record<string, unknown>[] | undefined; columns: [string, string][] }) {
  if (!rows?.length) return null;
  const cell = (v: unknown) => (v === null || v === undefined ? "" : typeof v === "object" ? JSON.stringify(v) : String(v));
  return (
    <>
      <h3>{label}</h3>
      <table className="table" aria-label={label}>
        <thead>
          <tr>
            {columns.map(([, title]) => (
              <th key={title}>{title}</th>
            ))}
          </tr>
        </thead>
        <tbody>
          {rows.map((r, i) => (
            <tr key={String(r.id ?? r.attempt_id ?? i)}>
              {columns.map(([key]) => (
                <td key={key}>{cell(r[key])}</td>
              ))}
            </tr>
          ))}
        </tbody>
      </table>
    </>
  );
}

/** Every record and file of the revision, by section: records open as data, files download. */
function Everything({
  manifest,
  base,
  record,
  load,
}: {
  manifest: Manifest | null;
  base: string;
  record: <T>(id: string) => T | undefined;
  load: (ids: string[]) => Promise<void>;
}) {
  const [open, setOpen] = useState<string | null>(null);
  if (!manifest) return <p className="muted">Loading…</p>;
  return (
    <div>
      <h2>Everything in this revision</h2>
      {Object.entries(manifest.sections).map(([section, entries]) => (
        <section key={section} aria-label={`Section ${section}`}>
          <h3>
            {section} <span className="muted">({entries.length})</span>
          </h3>
          <ul className="everything">
            {entries.map((e) => (
              <li key={e.id}>
                {e.kind === "blob" ? (
                  <a href={`/api/view/projects/${base}/blobs/${e.sha256}`} download rel="noreferrer">
                    {e.name || e.id}
                  </a>
                ) : (
                  <button
                    className="link-like"
                    aria-expanded={open === e.id}
                    onClick={() => {
                      setOpen(open === e.id ? null : e.id);
                      void load([e.id]);
                    }}
                  >
                    {e.id}
                  </button>
                )}{" "}
                <span className="muted">
                  {e.kind === "record" && e.name ? `${e.name} · ` : ""}
                  {size(e.size)}
                </span>
                {open === e.id && (
                  <pre className="json" aria-label={`Record ${e.id}`}>
                    {record(e.id) === undefined ? "Loading…" : JSON.stringify(record(e.id), null, 2)}
                  </pre>
                )}
              </li>
            ))}
          </ul>
        </section>
      ))}
    </div>
  );
}

function Overview({ report, withheld }: { report: unknown; withheld: { name: string; sha256: string }[] }) {
  const r = report as { processes?: { name: string; items: Record<string, number> }[]; items?: Record<string, number> } | undefined;
  return (
    <div>
      <h2>Overview</h2>
      {!r ? (
        <p className="muted">Loading…</p>
      ) : (
        <pre className="json" aria-label="Overview report">
          {JSON.stringify(r, null, 2)}
        </pre>
      )}
      {withheld.length > 0 && <p className="muted">Withheld by the owner: {withheld.map((w) => w.name || w.sha256.slice(0, 12)).join(", ")}.</p>}
    </div>
  );
}

interface GNode {
  id: string;
  kind: string;
  name?: string;
  parent?: string;
  position?: { x: number; y: number };
  size?: { width: number; height: number };
}
interface GEdge {
  id: string;
  source: string;
  target: string;
  name?: string;
}

/** The diagram, drawn from what was published: shapes, flows, and where the item is. */
function ProcessView({
  graph,
  drawing,
  kinds,
  visited,
  current,
  taken,
  marks,
}: {
  graph: unknown;
  drawing: unknown;
  kinds: unknown;
  visited?: Set<string>;
  current?: Set<string>;
  /** How often each flow was taken: a flow never taken is drawn faint and dashed. */
  taken?: Record<string, number>;
  /** What to say on a node, in words (also read out): mandatory, waiting, paused, a run, a request. */
  marks?: Record<string, string[]>;
}) {
  const g = (graph as { graph?: { nodes: GNode[]; edges: GEdge[] }; name?: string } | undefined)?.graph;
  const lines = (drawing as { lines?: Record<string, [number, number][]> } | undefined)?.lines ?? {};
  const kindList = (kinds as { node_kinds?: { id: string; category: string; width: number; height: number }[] } | undefined)?.node_kinds ?? [];
  if (!g) return <p className="muted">Loading…</p>;
  const kindOf = (n: GNode) => kindList.find((k) => k.id === n.kind);
  const box = (n: GNode) => {
    const k = kindOf(n);
    const s = n.size ?? { width: k?.width ?? 140, height: k?.height ?? 60 };
    const p = n.position ?? { x: 0, y: 0 };
    return { x: p.x, y: p.y, w: s.width, h: s.height, category: k?.category ?? "action" };
  };
  const boxes = g.nodes.map((n) => ({ n, b: box(n) }));
  const minX = Math.min(...boxes.map(({ b }) => b.x)) - 30;
  const minY = Math.min(...boxes.map(({ b }) => b.y)) - 30;
  const maxX = Math.max(...boxes.map(({ b }) => b.x + b.w)) + 30;
  const maxY = Math.max(...boxes.map(({ b }) => b.y + b.h)) + 40;
  const at = (id: string) => boxes.find((x) => x.n.id === id)?.b;
  return (
    <figure className="published-diagram">
      <svg viewBox={`${minX} ${minY} ${maxX - minX} ${maxY - minY}`} role="img" aria-label="Process diagram">
        <defs>
          <marker id="arrow" viewBox="0 0 10 10" refX="9" refY="5" markerWidth="7" markerHeight="7" orient="auto-start-reverse">
            <path d="M0,0 L10,5 L0,10 z" fill="#667085" />
          </marker>
        </defs>
        {g.edges.map((e) => {
          const line = lines[e.id];
          const s = at(e.source);
          const t = at(e.target);
          const points = line && line.length > 1 ? line : s && t ? [[s.x + s.w / 2, s.y + s.h / 2], [t.x + t.w / 2, t.y + t.h / 2]] : [];
          const count = taken?.[e.id] ?? 0;
          const unused = !!taken && count === 0;
          return (
            <polyline
              key={e.id}
              points={points.map((p) => p.join(",")).join(" ")}
              fill="none"
              stroke={unused ? "#c3c8d1" : taken ? "#344054" : "#667085"}
              strokeWidth={taken && !unused ? 2.2 : 1.5}
              strokeDasharray={unused ? "5 4" : undefined}
              markerEnd="url(#arrow)"
            >
              {taken && <title>{unused ? "Not taken" : `Taken ${count} time${count === 1 ? "" : "s"}`}</title>}
            </polyline>
          );
        })}
        {boxes.map(({ n, b }) => {
          const state = current?.has(n.id) ? "current" : visited?.has(n.id) ? "visited" : "idle";
          const cls = `shape ${state}`;
          const label = n.name || n.id;
          const said = marks?.[n.id] ?? [];
          return (
            <g key={n.id} aria-label={`${label}${state === "current" ? " (here now)" : state === "visited" ? " (passed)" : ""}`} aria-description={said.join("; ") || undefined}>
              {b.category === "event" ? (
                <circle className={cls} cx={b.x + b.w / 2} cy={b.y + b.h / 2} r={Math.min(b.w, b.h) / 2} />
              ) : b.category === "gate" ? (
                <polygon className={cls} points={`${b.x + b.w / 2},${b.y} ${b.x + b.w},${b.y + b.h / 2} ${b.x + b.w / 2},${b.y + b.h} ${b.x},${b.y + b.h / 2}`} />
              ) : (
                <rect className={cls} x={b.x} y={b.y} width={b.w} height={b.h} rx={8} fill={b.category === "container" ? "none" : undefined} />
              )}
              <text x={b.x + b.w / 2} y={b.category === "action" || b.category === "container" ? b.y + (b.category === "container" ? 14 : b.h / 2 + 4) : b.y + b.h + 14} textAnchor="middle">
                {state === "current" ? "▶ " : state === "visited" ? "✓ " : ""}
                {label}
              </text>
              {said.map((m, i) => (
                <text key={m} className="mark" x={b.x + b.w / 2} y={b.y - 6 - (said.length - 1 - i) * 13} textAnchor="middle">
                  {m}
                </text>
              ))}
            </g>
          );
        })}
      </svg>
      {current && (
        <figcaption className="muted">
          ▶ where the item is now · ✓ where it has been · a dashed flow was not taken
        </figcaption>
      )}
    </figure>
  );
}

interface VisitRow {
  id: string;
  node_id: string;
  node_name: string;
  status: string;
  entered_at: string;
  closed_at: string | null;
  outcome_label: string;
  start_actor: string;
  close_actor: string;
}

function ItemView(props: {
  id: string;
  process: string;
  record: <T>(id: string) => T | undefined;
  load: (ids: string[]) => Promise<void>;
  fetchRecord: (id: string) => Promise<unknown>;
  entries: Record<string, Entry>;
  base: string;
  visit?: string[];
  onVisit: (path: string[]) => void;
  onItem: (item: string) => void;
  hasItem: (item: string) => boolean;
}) {
  const { id, process, record, entries, base, fetchRecord } = props;
  const state = record<{
    name: string;
    status: string;
    outcome: string;
    tracking: {
      current: VisitRow[];
      waiting?: VisitRow[];
      problems: string[];
      nodes?: Record<string, { visits: number }>;
      edges?: Record<string, number>;
      jobs?: Record<string, { status: string; attempt?: number }>;
    };
    snapshot?: {
      root: string;
      version: number;
      graph_record?: string;
      processes: { process_id: string; version: number; current_version: number | null; changed_since: boolean }[];
    };
  }>(`item:${id}/state`);
  const pinned = state?.snapshot?.graph_record;
  useEffect(() => {
    if (pinned) void props.load([pinned]);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [pinned]);
  const drawn = pinned ? record<{ graph: unknown; drawing: unknown }>(pinned) : undefined;
  // The states, one scope (and one page) at a time, from the `trace:` records.
  const loadSteps = useCallback(
    async (scope: string | null, cursor: Cursor, target?: string): Promise<StepPage> => {
      let start = typeof cursor === "string" ? cursor : `trace:${id}:${scope ?? "top"}:0`;
      // A link to one state opens the page that holds it (the item's index says which).
      if (target && cursor === null) {
        const index = (await fetchRecord(`trace:${id}:index`).catch(() => null)) as { pages?: Record<string, string> } | null;
        start = index?.pages?.[target] ?? start;
      }
      const page = (await fetchRecord(start)) as { visits: StepRow[]; next: string | null; previous?: string | null };
      return { visits: page.visits, next: page.next, previous: page.previous ? { cursor: page.previous } : undefined };
    },
    [fetchRecord, id],
  );
  const gates = record<{ gates?: { node_id: string; node_name: string; state: string; mandatory: boolean }[]; unfinished?: string[] }>(`item:${id}/gates`);
  const progress = record<{ loops?: { node_id: string; node_name: string; runs?: number; ceiling?: number; paused?: { detail: string } | null }[] }>(`item:${id}/progress`);
  const documents = record<{ documents?: { id: string; name: string; sha256: string | null; size: number | null; kind: string; url: string | null }[] }>(`item:${id}/documents`);
  const notes = record<{ notes?: Record<string, unknown>[] }>(`item:${id}/notes`)?.notes;
  const jobs = record<{ jobs?: Record<string, unknown>[] }>(`item:${id}/jobs`)?.jobs;
  const external = record<{ requests?: Record<string, unknown>[] }>(`item:${id}/external`)?.requests;
  const attempts = record<{ attempts?: Record<string, unknown>[]; evidence?: Record<string, unknown>[]; receipts?: Record<string, unknown>[] }>(
    `item:${id}/attempts`,
  );
  const visited = new Set(Object.entries(state?.tracking.nodes ?? {}).filter(([, t]) => t.visits > 0).map(([n]) => n));
  const current = new Set((state?.tracking.current ?? []).map((v) => v.node_id));
  // What each step says, in words: mandatory checks, waiting, paused loops, runs, outside requests.
  const marks: Record<string, string[]> = {};
  const mark = (node: string | undefined, text: string) => {
    if (node) (marks[node] ??= []).push(text);
  };
  for (const g of gates?.gates ?? []) if (g.mandatory) mark(g.node_id, `⚑ mandatory: ${g.state}`);
  for (const w of state?.tracking.waiting ?? []) mark(w.node_id, "⏳ waiting");
  for (const l of progress?.loops ?? []) if (l.paused) mark(l.node_id, `⏸ paused: ${l.paused.detail}`);
  // Runs and outside requests still under way, and runs that failed; finished ones say nothing.
  for (const [node, j] of Object.entries(state?.tracking.jobs ?? {})) if (["queued", "running", "failed"].includes(j.status)) mark(node, `⚙ run ${j.status}`);
  for (const r of (external ?? []) as { node_id?: string; status?: string }[])
    if (r.status && ["pending", "claimed", "running"].includes(r.status)) mark(r.node_id, `↗ request ${r.status}`);
  if (!state) return <p className="muted">Loading…</p>;
  return (
    <div>
      <h2>
        {state.name} <span className="muted">({state.status}{state.outcome ? `: ${state.outcome}` : ""})</span>
      </h2>
      {state.tracking.problems.length > 0 && (
        <ul className="problems" aria-label="Problems">
          {state.tracking.problems.map((p) => (
            <li key={p}>⚠ {p}</li>
          ))}
        </ul>
      )}
      {pinned ? (
        <p className="muted" role="note">
          This item runs on version {state.snapshot!.version} of its process, as it was when the item started
          {state.snapshot!.processes.some((p) => p.process_id === state.snapshot!.root && p.changed_since) ? " (the process has changed since)" : ""}: the
          diagram is that version.
        </p>
      ) : null}
      <ProcessView
        graph={pinned ? drawn : record(`process:${process}`)}
        drawing={pinned ? drawn?.drawing : record(`process:${process}/drawing`)}
        kinds={record("meta:kinds")}
        visited={visited}
        current={current}
        taken={state.tracking.edges ?? {}}
        marks={marks}
      />
      {(gates?.gates?.length ?? 0) > 0 && (
        <>
          <h3>Mandatory checks</h3>
          <ul>
            {gates!.gates!.map((g) => (
              <li key={g.node_id}>
                {g.node_name}: {g.state}{g.mandatory ? " (mandatory)" : ""}
              </li>
            ))}
          </ul>
        </>
      )}
      {(gates?.unfinished?.length ?? 0) > 0 && <p>Not complete yet: {gates!.unfinished!.join("; ")}</p>}
      {(progress?.loops?.length ?? 0) > 0 && (
        <>
          <h3>Progress checks</h3>
          <ul>
            {progress!.loops!.map((l) => (
              <li key={l.node_id}>
                {l.node_name}: {l.runs ?? 0} runs{l.ceiling ? ` of at most ${l.ceiling}` : ""}{l.paused ? ` · paused: ${l.paused.detail}` : ""}
              </li>
            ))}
          </ul>
        </>
      )}
      <h3>History</h3>
      <p className="muted small">States inside a sub-process or a repeated action open to show their own; a link to a state can be copied from the address bar.</p>
      <StepTree
        label="History"
        load={loadSteps}
        when={when}
        selected={props.visit?.[props.visit.length - 1] ?? null}
        openFirst={props.visit?.slice(0, -1)}
        onSelect={(_, path) => props.onVisit(path)}
        child={(item) =>
          props.hasItem(item) ? (
            <button className="btn link" onClick={() => props.onItem(item)}>
              its own item
            </button>
          ) : (
            <span className="muted">its own item (not published)</span>
          )
        }
      />
      <Rows label="Notes" rows={notes} columns={[["created_at", "Written"], ["author", "By"], ["node_id", "On"], ["body", "Note"]]} />
      <Rows
        label="Runs"
        rows={jobs}
        columns={[["node_name", "Step"], ["status", "Status"], ["attempt", "Attempt"], ["exit_code", "Exit code"], ["finished_at", "Finished"], ["error", "Error"]]}
      />
      <Rows
        label="Attempts"
        rows={attempts?.attempts}
        columns={[["job_id", "Run"], ["attempt", "Attempt"], ["status", "Status"], ["outcome", "Outcome"], ["exit_code", "Exit code"], ["started_at", "Started"], ["finished_at", "Finished"], ["diagnostic", "Diagnostic"]]}
      />
      <Rows
        label="External requests"
        rows={external}
        columns={[["node_name", "Step"], ["type", "Type"], ["status", "Status"], ["outcome", "Outcome"], ["created_at", "Made"]]}
      />
      <Rows
        label="Receipts"
        rows={attempts?.receipts}
        columns={[["node_id", "Step"], ["outcome", "Outcome"], ["status", "Status"], ["accepted", "Accepted"], ["cause", "Cause"], ["created_at", "Made"]]}
      />
      {(attempts?.evidence?.length ?? 0) > 0 && (
        <>
          <h3>Result evidence</h3>
          <ul aria-label="Result evidence">
            {attempts!.evidence!.map((e) => {
              const sha = typeof e.sha256 === "string" ? e.sha256 : "";
              const published = sha ? entries[`blob:${sha}`] : undefined;
              return (
                <li key={String(e.id)}>
                  {String(e.role ?? "")}: {published ? (
                    <a href={`/api/view/projects/${base}/blobs/${sha}`} download rel="noreferrer">
                      {String(e.name || sha.slice(0, 12))}
                    </a>
                  ) : (
                    <span>
                      {String(e.name || e.locator || "")} ({String(e.verified ?? "")}, not published)
                    </span>
                  )}
                </li>
              );
            })}
          </ul>
        </>
      )}
      <h3>Documents and evidence</h3>
      <ul>
        {(documents?.documents ?? []).map((d) => {
          const published = d.sha256 ? entries[`blob:${d.sha256}`] : undefined;
          return (
            <li key={d.id}>
              {d.kind === "link" ? (
                <span>
                  {d.name} (link, not followed here: {d.url})
                </span>
              ) : published ? (
                <a href={`/api/view/projects/${base}/blobs/${published.sha256}`} download rel="noreferrer">
                  {d.name}
                </a>
              ) : (
                <span>{d.name} (not published)</span>
              )}{" "}
              {d.size != null && <span className="muted">{size(d.size)}</span>}
            </li>
          );
        })}
      </ul>
    </div>
  );
}

createRoot(document.getElementById("root")!).render(
  <StrictMode>
    <Viewer />
  </StrictMode>,
);
