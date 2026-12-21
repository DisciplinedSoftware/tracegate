import { AsOfPicker, asOfNote, useAsOf } from "../execution/AsOf";
import { useCallback, useEffect, useMemo, useRef, useState, type ReactNode } from "react";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { Link, useNavigate, useParams } from "react-router-dom";
import CodeMirror from "@uiw/react-codemirror";
import { json } from "@codemirror/lang-json";
import { xml } from "@codemirror/lang-xml";
import { yaml } from "@codemirror/lang-yaml";
import { ApiError, api, type Campaign, type Format, type GEdge, type GNode, type Graph, type Meta, type Process, type RunSpec, type Side } from "../api";
import { Attachments } from "../components/Attachments";
import { AuditLog } from "../execution/AuditLog";
import { Canvas, type Selection } from "../diagram/Canvas";
import { edgeLanguage, roles, timerDuration } from "../diagram/performer";
import { isExpanded, removeNode } from "../diagram/structure";
import { CallFields, ComplexGateFields, ContractFields, DataObjectFields, DecisionFields, EventFields, EventGateFields, ExternalFields, Field, MappingFields, ProgressFields, ReceiveFields, RepeatFields, ScriptFields, SendFields, SplitField, SubProcessFields } from "./BpmnFields";
import { useProject } from "../project";
import { Outline } from "./Outline";
import { ErrorBox, Icon, ItemPill, Modal, ago, duration, errorText, parseValue } from "../util";
import { PlayButton, RunControls } from "../components/RunControls";
import { AskFields } from "./AskFields";

type SaveState = "saved" | "dirty" | "saving" | "conflict" | "error";
type Tab = "diagram" | "code" | "items" | "report" | "audit";
interface Pending {
  graph?: Graph;
  name?: string;
  description?: string;
  pin_items?: boolean;
}

export function ProcessPage() {
  const { processId = "" } = useParams();
  const meta = useQuery({ queryKey: ["meta"], queryFn: api.meta, staleTime: Infinity });
  const process = useQuery({ queryKey: ["process", processId], queryFn: () => api.process(processId), refetchInterval: 10_000 });
  // Bumped whenever the local copy of the diagram must be replaced by the server's.
  const [token, setToken] = useState(0);
  // Kept here so they survive that replacement: the open tab and the remarks of the last import.
  const [tab, setTab] = useState<Tab>("diagram");
  const [remarks, setRemarks] = useState<string[]>([]);
  // What the editor shows and can undo, per process, kept while the local copy is replaced by the
  // server's. Picked while rendering, so an editor never starts with another process's view.
  const sessions = useRef(new Map<string, Session>());
  if (!sessions.current.has(processId)) sessions.current.set(processId, newSession());
  const session = sessions.current.get(processId)!;
  useEffect(() => {
    setTab("diagram");
    setRemarks([]);
  }, [processId]);

  if (process.error || meta.error) {
    return (
      <div className="page">
        <ErrorBox error={process.error ?? meta.error} />
        <Link to="/processes">Back to processes</Link>
      </div>
    );
  }
  if (!process.data || !meta.data) return <div className="page muted">Loading…</div>;
  return (
    <Editor
      key={`${processId}:${token}`}
      process={process.data}
      meta={meta.data}
      onReload={() => setToken((t) => t + 1)}
      tab={process.data.kind === "template" && (tab === "items" || tab === "report" || tab === "audit") ? "diagram" : tab}
      onTab={setTab}
      remarks={remarks}
      onRemarks={setRemarks}
      session={session}
    />
  );
}

/** The editor's view state and undo history: never part of the process. */
interface Session {
  undo: Graph[];
  redo: Graph[];
  lastPush: number;
  selection: Selection | null;
  collapsed: Set<string>;
  chosen: Set<string>;
  focus: string | null;
}

function newSession(): Session {
  return { undo: [], redo: [], lastPush: 0, selection: null, collapsed: new Set(), chosen: new Set(), focus: null };
}

type StructureAction = { op: "group"; node_ids: string[] } | { op: "ungroup"; node_id: string } | { op: "move"; node_id: string };

function Editor(props: {
  process: Process;
  meta: Meta;
  onReload: () => void;
  tab: Tab;
  onTab: (t: Tab) => void;
  remarks: string[];
  onRemarks: (r: string[]) => void;
  session: Session;
}) {
  const { process, meta, onReload, tab } = props;
  const setTab = props.onTab;
  const client = useQueryClient();
  const navigate = useNavigate();
  const [graph, setGraph] = useState<Graph>(process.graph);
  const [name, setName] = useState(process.name);
  const [description, setDescription] = useState(process.description);
  const [pinItems, setPinItems] = useState(process.pin_items);
  const session = props.session;
  // View state naming what is no longer there (ungrouped, undone, deleted elsewhere) is dropped.
  {
    const ids = new Set([...process.graph.nodes.map((n) => n.id), ...process.graph.edges.map((e) => e.id)]);
    const keep = (set: Set<string>) => new Set([...set].filter((id) => ids.has(id)));
    session.collapsed = keep(session.collapsed);
    session.chosen = keep(session.chosen);
    if (session.focus && !ids.has(session.focus)) session.focus = null;
    if (session.selection && !ids.has(session.selection.id)) session.selection = null;
  }
  const [selection, setSelectionState] = useState<Selection | null>(session.selection);
  const setSelection = useCallback(
    (sel: Selection | null) => {
      session.selection = sel;
      setSelectionState(sel);
    },
    [session],
  );
  const [collapsed, setCollapsedState] = useState(session.collapsed);
  const setCollapsed = (c: Set<string>) => {
    session.collapsed = c;
    setCollapsedState(c);
  };
  const [chosen, setChosenState] = useState(session.chosen);
  const setChosen = (c: Set<string>) => {
    session.chosen = c;
    setChosenState(c);
  };
  const [focus, setFocusState] = useState(session.focus);
  const setFocus = (f: string | null) => {
    session.focus = f;
    setFocusState(f);
  };
  const [structure, setStructure] = useState<StructureAction | null>(null);
  // The outline: hidden until opened, then as last chosen.
  const [showOutline, setShowOutline] = useState(() => localStorage.getItem("tracegate.outline") === "on");
  const toggleOutline = () => {
    localStorage.setItem("tracegate.outline", showOutline ? "off" : "on");
    setShowOutline(!showOutline);
  };
  const [, bump] = useState(0);
  const graphNow = useRef(graph);
  graphNow.current = graph;
  // The same when the diagram changes under the view (undo, redo): nothing stays dimmed or chosen for a node that went.
  useEffect(() => {
    const ids = new Set(graph.nodes.map((n) => n.id));
    if (focus && !ids.has(focus)) setFocus(null);
    if ([...chosen].some((id) => !ids.has(id))) setChosen(new Set([...chosen].filter((id) => ids.has(id))));
    if ([...collapsed].some((id) => !ids.has(id))) setCollapsed(new Set([...collapsed].filter((id) => ids.has(id))));
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [graph]);
  const [saveState, setSaveState] = useState<SaveState>("saved");
  const [saveError, setSaveError] = useState("");
  const [dialog, setDialog] = useState<"template" | "instantiate" | null>(null);

  const version = useRef(process.version);
  const pending = useRef<Pending | null>(null);
  const saving = useRef<Promise<void> | null>(null);
  const timer = useRef<number | undefined>(undefined);
  const stateRef = useRef<SaveState>("saved");
  const setState = (s: SaveState) => {
    stateRef.current = s;
    setSaveState(s);
  };

  /** Sends whatever is pending; changes made meanwhile are sent right after. */
  const flush = useCallback(async (): Promise<void> => {
    window.clearTimeout(timer.current);
    if (saving.current) {
      await saving.current;
      return flush();
    }
    if (!pending.current) return;
    const body = pending.current;
    pending.current = null;
    setState("saving");
    saving.current = (async () => {
      try {
        const saved = await api.processUpdate(process.id, { ...body, expected_version: version.current });
        version.current = saved.version;
        client.setQueryData(["process", process.id], saved);
        void client.invalidateQueries({ queryKey: ["processes"] });
        setState(pending.current ? "dirty" : "saved");
      } catch (e) {
        // Keep the unsent change so nothing typed is lost; the banner offers a reload.
        pending.current = { ...body, ...pending.current };
        setSaveError(errorText(e));
        setState(e instanceof ApiError && e.status === 409 && e.message.includes("version") ? "conflict" : "error");
      } finally {
        saving.current = null;
      }
    })();
    await saving.current;
    if (pending.current && stateRef.current === "dirty") return flush();
  }, [client, process.id]);

  const queue = useCallback(
    (change: Pending) => {
      pending.current = { ...pending.current, ...change };
      if (stateRef.current !== "conflict") setState("dirty");
      window.clearTimeout(timer.current);
      timer.current = window.setTimeout(() => void flush(), 600);
    },
    [flush],
  );

  // Leaving the page must not drop the last edits.
  useEffect(() => () => void flush(), [flush]);

  // Someone else (another browser, the API, an MCP client) changed the process: adopt it when nothing is unsaved here.
  // Undo would then take their change back too: what was undoable is forgotten.
  useEffect(() => {
    if (process.version > version.current && stateRef.current === "saved") {
      session.undo = [];
      session.redo = [];
      onReload();
    }
  }, [process.version, onReload, session]);

  /** Remembers the diagram before a change; quick successive changes (a drag) are one step. */
  const remember = useCallback(
    (before: Graph) => {
      const at = Date.now();
      if (at - session.lastPush > 700) {
        session.undo.push(before);
        if (session.undo.length > 100) session.undo.shift();
      }
      session.lastPush = at;
      session.redo = [];
      bump((x) => x + 1);
    },
    [session],
  );
  const changeGraph = useCallback(
    (g: Graph) => {
      remember(graphNow.current);
      setGraph(g);
      queue({ graph: g });
    },
    [queue, remember],
  );
  // Undo and redo are saved at once, and checked as grouping is: a step taken back into or out of
  // a scope where an item stands, or across a compensation scope, is refused with the reason, and
  // then neither the diagram nor what can be undone changes.
  const [historyRefusal, setHistoryRefusal] = useState<string | null>(null);
  const stepHistory = useCallback(
    async (from: Graph[], to: Graph[]) => {
      const target = from.pop();
      if (!target) return;
      bump((x) => x + 1);
      await flush();
      if (stateRef.current !== "saved") {
        from.push(target);
        bump((x) => x + 1);
        return;
      }
      const current = graphNow.current;
      setState("saving");
      try {
        const saved = await api.processUpdate(process.id, { graph: target, expected_version: version.current });
        version.current = saved.version;
        client.setQueryData(["process", process.id], saved);
        to.push(current);
        session.lastPush = 0;
        setGraph(target);
        setHistoryRefusal(null);
        setState("saved");
      } catch (e) {
        from.push(target);
        setState(e instanceof ApiError && e.status === 409 && e.message.includes("version") ? "conflict" : "saved");
        setHistoryRefusal(errorText(e));
      }
      bump((x) => x + 1);
    },
    [session, flush, process.id, client],
  );
  const undo = useCallback(() => void stepHistory(session.undo, session.redo), [session, stepHistory]);
  const redo = useCallback(() => void stepHistory(session.redo, session.undo), [session, stepHistory]);
  // Ctrl+Z / Ctrl+Shift+Z (or Ctrl+Y) on the diagram, not while typing in a field.
  useEffect(() => {
    if (tab !== "diagram") return;
    const onKey = (e: globalThis.KeyboardEvent) => {
      const t = e.target as HTMLElement | null;
      if (t && (t.closest("input, textarea, select, [contenteditable=true], .cm-editor") || t.isContentEditable)) return;
      if (!(e.ctrlKey || e.metaKey)) return;
      const key = e.key.toLowerCase();
      if (key === "z" && !e.shiftKey) undo();
      else if ((key === "z" && e.shiftKey) || key === "y") redo();
      else return;
      e.preventDefault();
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [tab, undo, redo]);

  const reload = async () => {
    pending.current = null;
    await client.invalidateQueries({ queryKey: ["process", process.id] });
    await client.refetchQueries({ queryKey: ["process", process.id] });
    onReload();
  };
  const adopt = (p: Process) => {
    pending.current = null;
    client.setQueryData(["process", process.id], p);
    onReload();
  };

  const layout = useMutation({
    mutationFn: async () => {
      await flush();
      return api.processLayout(process.id);
    },
    onSuccess: adopt,
  });
  const remove = useMutation({
    mutationFn: (force: boolean) => api.processDelete(process.id, force),
    onSuccess: () => {
      pending.current = null;
      void client.invalidateQueries({ queryKey: ["processes"] });
      navigate(process.kind === "template" ? "/templates" : "/processes");
    },
  });
  const confirmDelete = () => {
    const extra = process.item_count > 0 ? ` This also deletes its ${process.item_count} item(s) and their history.` : "";
    if (confirm(`Delete '${name}'?${extra}`)) remove.mutate(process.item_count > 0);
  };

  const isTemplate = process.kind === "template";
  const tabs: [Tab, string][] = isTemplate
    ? [
        ["diagram", "Diagram"],
        ["code", "Code"],
      ]
    : [
        ["diagram", "Diagram"],
        ["code", "Code"],
        ["items", `Runs (${process.item_count})`],
        ["report", "Report"],
        ["audit", "Audit log"],
      ];

  return (
    <div className="workspace">
      <div className="workspace-head">
        <div className="title-row">
          <Link to={isTemplate ? "/templates" : "/processes"} className="crumb">
            {isTemplate ? "Templates" : "Processes"}
          </Link>
          <span className="crumb-sep">/</span>
          <input
            className="title-input"
            value={name}
            aria-label="Name"
            onChange={(e) => {
              setName(e.target.value);
              if (e.target.value.trim()) queue({ name: e.target.value });
            }}
          />
          <span className={`pill pill-${process.kind}`}>{isTemplate ? "Template" : "Process"}</span>
          <span className={`save-state save-${saveState}`} role="status">
            {{ saved: "Saved", dirty: "Unsaved changes…", saving: "Saving…", conflict: "Changed elsewhere", error: "Not saved" }[saveState]}
          </span>
        </div>
        <div className="head-actions">
          {!isTemplate && <PlayButton processId={process.id} />}
          <button className="btn small" onClick={() => layout.mutate()} disabled={layout.isPending} title="Recompute every position from the structure">
            <Icon name="layout" size={14} /> Auto layout
          </button>
          {isTemplate ? (
            <button className="btn small primary" onClick={() => setDialog("instantiate")}>
              <Icon name="copy" size={14} /> Create process from template
            </button>
          ) : (
            <button className="btn small" onClick={() => setDialog("template")}>
              <Icon name="copy" size={14} /> Save as template
            </button>
          )}
          <button className="btn small danger" onClick={confirmDelete} disabled={remove.isPending}>
            <Icon name="trash" size={14} /> Delete
          </button>
        </div>
      </div>

      {(saveState === "conflict" || saveState === "error") && (
        <div className="banner">
          <Icon name="warn" />
          <span>
            {saveState === "conflict"
              ? "This process was changed somewhere else while you were editing."
              : `The last change could not be saved: ${saveError}`}
          </span>
          <button className="btn small" onClick={() => void reload()}>
            Discard my changes and reload
          </button>
          {saveState === "error" && (
            <button
              className="btn small"
              onClick={() => {
                setState("dirty");
                void flush();
              }}
            >
              Try again
            </button>
          )}
        </div>
      )}
      <ErrorBox error={layout.error ?? remove.error} />
      {historyRefusal && (
        <div className="banner" role="alert" aria-label="Undo refused">
          <Icon name="warn" />
          <span>Not taken back: {historyRefusal}</span>
          <button className="btn small" onClick={() => setHistoryRefusal(null)}>
            Dismiss
          </button>
        </div>
      )}

      <div className="tabs" role="tablist">
        {tabs.map(([id, label]) => (
          <button
            key={id}
            role="tab"
            aria-selected={tab === id}
            className={tab === id ? "on" : ""}
            onClick={() => {
              void flush();
              setTab(id);
            }}
          >
            {label}
          </button>
        ))}
      </div>

      {tab === "diagram" && (
        <div className="split with-outline">
          {showOutline && (
            <Outline
              processId={process.id}
              processName={name}
              projectId={process.project_id ?? null}
              graph={graph}
              selection={selection}
              onSelect={setSelection}
              collapsed={collapsed}
              onCollapsed={setCollapsed}
              chosen={chosen}
              onChosen={setChosen}
            />
          )}
          <div className="canvas-col">
            <StructureBar
              graph={graph}
              processName={name}
              selection={selection}
              onSelect={setSelection}
              focus={focus}
              onFocus={setFocus}
              chosen={chosen}
              onChosen={setChosen}
              canUndo={session.undo.length > 0}
              canRedo={session.redo.length > 0}
              onUndo={undo}
              onRedo={redo}
              onStructure={setStructure}
              outline={showOutline}
              onOutline={toggleOutline}
            />
            <Canvas
              graph={graph}
              meta={meta}
              resolved={process.resolved}
              mode="edit"
              reworkEdges={process.rework_edges}
              attachments={process.attachments}
              occupancy={process.occupancy}
              selection={selection}
              onSelect={setSelection}
              onChange={changeGraph}
              collapsed={collapsed}
              focus={focus}
              chosen={chosen}
            />
          </div>
          <aside className="side">
            <Properties
              process={process}
              meta={meta}
              graph={graph}
              selection={selection}
              description={description}
              onDescription={(d) => {
                setDescription(d);
                queue({ description: d });
              }}
              pinItems={pinItems}
              onPinItems={(pin) => {
                setPinItems(pin);
                queue({ pin_items: pin });
              }}
              onGraph={changeGraph}
              onSelect={setSelection}
            />
          </aside>
        </div>
      )}
      {tab === "code" && <CodeTab
          process={process}
          flush={flush}
          onApplied={(p) => {
            // Imported as code: not an editor change, and undo stops before it.
            session.undo = [];
            session.redo = [];
            adopt(p);
          }}
          remarks={props.remarks}
          onRemarks={props.onRemarks}
        />}
      {tab === "items" && <ItemsTab process={process} />}
      {tab === "report" && <ReportTab process={process} />}
      {tab === "audit" && <ProcessAudit processId={process.id} />}

      {dialog && <CopyDialog process={process} mode={dialog} flush={flush} onClose={() => setDialog(null)} />}
      {structure && (
        <StructureDialog
          process={process}
          graph={graph}
          action={structure}
          flush={flush}
          version={() => version.current}
          onClose={() => setStructure(null)}
          onApplied={(p, select) => {
            remember(graphNow.current);
            session.lastPush = 0;
            setChosen(new Set());
            if (select) setSelection({ type: "node", id: select });
            setStructure(null);
            adopt(p);
          }}
        />
      )}
    </div>
  );
}

// ------------------------------------------------------------- structure

/** Where the selected step is (breadcrumbs), and what can be done to how the process is nested. */
function StructureBar(props: {
  graph: Graph;
  processName: string;
  selection: Selection | null;
  onSelect: (s: Selection | null) => void;
  focus: string | null;
  onFocus: (f: string | null) => void;
  chosen: Set<string>;
  onChosen: (c: Set<string>) => void;
  canUndo: boolean;
  canRedo: boolean;
  onUndo: () => void;
  onRedo: () => void;
  onStructure: (a: StructureAction) => void;
  outline: boolean;
  onOutline: () => void;
}) {
  const { graph, selection } = props;
  const byId = new Map(graph.nodes.map((n) => [n.id, n]));
  const selected = selection?.type === "node" ? byId.get(selection.id) : undefined;
  const path: GNode[] = [];
  for (let at = selected; at && path.length < 50; at = byId.get(at.attached_to ?? at.parent ?? "")) path.unshift(at);
  const frame = selected?.kind === "bpmn:subProcess" ? selected : path.slice(0, -1).reverse().find((n) => n.kind === "bpmn:subProcess");
  return (
    <div className="structure-bar">
      <nav aria-label="Breadcrumbs" className="breadcrumbs">
        <button className="btn link" onClick={() => props.onSelect(null)}>
          {props.processName}
        </button>
        {path.map((n) => (
          <span key={n.id}>
            <span className="crumb-sep">›</span>
            <button className="btn link" aria-current={n.id === selected?.id ? "location" : undefined} onClick={() => props.onSelect({ type: "node", id: n.id })}>
              {n.name || n.id}
            </button>
          </span>
        ))}
      </nav>
      <div className="structure-actions">
        <button className="btn small" aria-pressed={props.outline} onClick={props.onOutline} title="The process as a tree, read with the keyboard">
          Outline
        </button>
        <button className="btn small" onClick={props.onUndo} disabled={!props.canUndo} title="Undo (Ctrl+Z)">
          Undo
        </button>
        <button className="btn small" onClick={props.onRedo} disabled={!props.canRedo} title="Redo (Ctrl+Shift+Z)">
          Redo
        </button>
        {props.focus ? (
          <button className="btn small" onClick={() => props.onFocus(null)}>
            Leave focus
          </button>
        ) : (
          <button className="btn small" disabled={!frame} onClick={() => frame && props.onFocus(frame.id)} title="Dim everything but this sub-process">
            Focus{frame ? ` on ${frame.name || frame.id}` : ""}
          </button>
        )}
        <button
          className="btn small"
          disabled={props.chosen.size === 0}
          onClick={() => props.onStructure({ op: "group", node_ids: [...props.chosen] })}
          title={props.outline ? "Choose steps with the boxes in the outline" : "Open the outline to choose steps"}
        >
          Group {props.chosen.size || ""} into a sub-process…
        </button>
        {props.chosen.size > 0 && (
          <button className="btn small link" onClick={() => props.onChosen(new Set())}>
            Clear choice
          </button>
        )}
        <button
          className="btn small"
          disabled={selected?.kind !== "bpmn:subProcess"}
          onClick={() => selected && props.onStructure({ op: "ungroup", node_id: selected.id })}
        >
          Ungroup…
        </button>
        <button
          className="btn small"
          disabled={!selected || selected.kind === "bpmn:boundaryEvent"}
          onClick={() => selected && props.onStructure({ op: "move", node_id: selected.id })}
        >
          Move to…
        </button>
      </div>
    </div>
  );
}

/** Asks the server what a regrouping would do, shows it, and applies it only when confirmed. */
function StructureDialog(props: {
  process: Process;
  graph: Graph;
  action: StructureAction;
  flush: () => Promise<void>;
  version: () => number;
  onClose: () => void;
  onApplied: (p: Process, select?: string) => void;
}) {
  const { process, action, graph } = props;
  const [name, setName] = useState("");
  const [target, setTarget] = useState<string>("");
  const label = (id: string) => graph.nodes.find((n) => n.id === id)?.name || id;
  const moving = action.op === "move" ? action.node_id : null;
  // Where a step can go: the top level, or a sub-process that is not the step itself or inside it.
  const scopes = graph.nodes.filter((n) => {
    if (n.kind !== "bpmn:subProcess" || !moving) return false;
    for (let at: GNode | undefined = n; at; at = graph.nodes.find((x) => x.id === at!.parent)) if (at.id === moving) return false;
    return true;
  });
  const send = (dry_run: boolean) => async () => {
    await props.flush();
    const expected_version = props.version();
    if (action.op === "group") return api.nodeGroup(process.id, { node_ids: action.node_ids, name: name || undefined, dry_run, expected_version });
    if (action.op === "ungroup") return api.nodeUngroup(process.id, action.node_id, { dry_run, expected_version });
    return api.nodeMove(process.id, action.node_id, { parent: target || null, dry_run, expected_version });
  };
  const preview = useQuery({ queryKey: ["structure-preview", action, name, target, process.version], queryFn: send(true), retry: false, staleTime: 0 });
  const apply = useMutation({
    mutationFn: send(false),
    onSuccess: (r) => r.process && props.onApplied(r.process, r.preview.subprocess ?? (action.op === "move" ? action.node_id : undefined)),
  });
  const title =
    action.op === "group"
      ? `Group ${action.node_ids.length} step${action.node_ids.length === 1 ? "" : "s"} into a sub-process`
      : action.op === "ungroup"
        ? `Ungroup ${label(action.node_id)}`
        : `Move ${label(action.node_id)}`;
  const p = preview.data?.preview;
  return (
    <Modal title={title} onClose={props.onClose}>
      <div className="form" aria-label="Preview">
        {action.op === "group" && (
          <label>
            Name of the sub-process
            <input value={name} onChange={(e) => setName(e.target.value)} placeholder="e.g. Review" />
          </label>
        )}
        {action.op === "move" && (
          <label>
            Into
            <select value={target} onChange={(e) => setTarget(e.target.value)} aria-label="Into">
              <option value="">The top level</option>
              {scopes.map((n) => (
                <option key={n.id} value={n.id}>
                  {n.name || n.id}
                </option>
              ))}
            </select>
          </label>
        )}
        {preview.isPending && <p className="muted">Checking…</p>}
        {preview.error ? (
          <div className="banner" role="alert">
            <Icon name="warn" />
            <span>Not possible without changing what the process does: {errorText(preview.error)}</span>
          </div>
        ) : null}
        {p && (
          <div role="status" aria-label="What will change">
            <p>What will change (ids are kept):</p>
            <ul className="plain">
              {p.subprocess && <li>A new sub-process '{name || p.subprocess}' holds {p.moved?.map(label).join(", ")}.</li>}
              {(p.boundary_events?.length ?? 0) > 0 && <li>The events on them move along: {p.boundary_events!.map(label).join(", ")}.</li>}
              {p.removed_nodes && <li>Removed: {p.removed_nodes.map(label).join(", ")}; its steps go to the scope around it.</li>}
              {p.redirected?.map((r) => (
                <li key={r.edge}>
                  Flow {r.edge}: {r.was} becomes {r.now}
                </li>
              ))}
              {p.added_nodes && <li>Added inside: a start and an end event ({p.added_nodes.join(", ")}).</li>}
              {p.variables && <li>Variables: {p.variables}.</li>}
              {action.op === "move" && <li>{p.shifted ? "It is placed inside its new frame." : "It keeps its place on the diagram."}</li>}
            </ul>
          </div>
        )}
        <ErrorBox error={apply.error} />
        <footer>
          <button type="button" className="btn" onClick={props.onClose}>
            Cancel
          </button>
          <button type="button" className="btn primary" disabled={!p || apply.isPending} onClick={() => apply.mutate()}>
            Apply
          </button>
        </footer>
      </div>
    </Modal>
  );
}

// ------------------------------------------------------------- properties

const VSM_FIELDS: Record<string, [string, string][]> = {
  "vsm:process": [
    ["cycle_time", "Cycle time (C/T)"],
    ["changeover_time", "Changeover time (C/O)"],
    ["uptime", "Uptime"],
    ["operators", "Operators"],
  ],
  "vsm:inventory": [
    ["quantity", "Quantity"],
    ["wait_time", "Wait time"],
  ],
  "vsm:supermarket": [
    ["quantity", "Quantity"],
    ["wait_time", "Wait time"],
  ],
};

function envText(env: Record<string, string> | undefined): string {
  return Object.entries(env ?? {})
    .map(([k, v]) => `${k}=${v}`)
    .join("\n");
}

function parseEnv(text: string): Record<string, string> | undefined {
  const env: Record<string, string> = {};
  for (const line of text.split("\n")) {
    const at = line.indexOf("=");
    const key = at > 0 ? line.slice(0, at).trim() : "";
    if (/^[A-Za-z_][A-Za-z0-9_]*$/.test(key)) env[key] = line.slice(at + 1);
  }
  return Object.keys(env).length ? env : undefined;
}

/** Who performs an action: a person, or a worker that runs a command. */
const MORE_KEY = "tracegate.moreSettings";

/** The settings of a step that few steps need (its BPMN kind, how it starts and closes, repeats,
 * variables of its own…): folded away for a plain task or gate, and shown as they are for the
 * other kinds. Whether the fold is open is remembered. */
function MoreSettings({ fold, set, children }: { fold: boolean; set: number; children: ReactNode }) {
  const [open, setOpen] = useState(() => {
    try {
      return localStorage.getItem(MORE_KEY) === "open";
    } catch {
      return false;
    }
  });
  if (!fold) return <>{children}</>;
  return (
    <details
      className="more-settings"
      open={open}
      onToggle={(e) => {
        const now = (e.target as HTMLDetailsElement).open;
        setOpen(now);
        try {
          localStorage.setItem(MORE_KEY, now ? "open" : "closed");
        } catch {
          // Private mode: the choice lasts as long as the page.
        }
      }}
    >
      <summary>
        More settings
        {set > 0 && (
          <span className="more-set" title="Settings in here that are not at their default">
            {set} set
          </span>
        )}
      </summary>
      {children}
    </details>
  );
}

/** A command that waits to be started and asks for files: a person hands them in, it checks them. */
function checksHandIns(node: GNode): boolean {
  return !!node.run && node.trigger === "manual" && Array.isArray(node.data?.asks) && (node.data?.asks as unknown[]).length > 0;
}

function RunFields({ node, onNode, asked }: { node: GNode; onNode: (change: Partial<GNode>) => void; asked?: ReactNode }) {
  const run = node.run;
  const external = node.data?.external !== undefined;
  const checked = checksHandIns(node);
  const withoutExternal = () => {
    const data = { ...(node.data ?? {}) };
    delete data.external;
    return data;
  };
  const onRun = (next: RunSpec | undefined) => onNode({ run: next });
  // Kept as typed, so that a half-written line does not disappear while typing.
  const [env, setEnv] = useState(() => envText(run?.env));
  const set = (change: Partial<RunSpec>) => {
    const next: RunSpec = { ...run, command: run?.command ?? "", ...change };
    for (const key of ["pool", "dir", "timeout"] as const) if (!next[key]?.trim()) delete next[key];
    if (!next.retries) delete next.retries;
    if (!next.allow_failure) delete next.allow_failure;
    if (!next.env) delete next.env;
    if (!next.result) delete next.result;
    if (!next.protected || !next.result) delete next.protected;
    onRun(next);
  };
  return (
    <>
      <Field
        label="Performed by"
        hint={
          external
            ? "A request to the outside is made when the state starts; the state closes when its result comes back."
            : checked
              ? "The step waits for the files asked for below. Check then runs the command on them, and the step closes with its result."
              : run
                ? "The engine queues the command when the state starts; a worker runs it and the state closes with the result."
              : "A manual action: the state stays open until a person closes it (GUI, API or MCP)."
        }
      >
        <select
          value={external ? "external" : checked ? "checked" : run ? "worker" : "person"}
          onChange={(e) => {
            const choice = e.target.value;
            // Leaving the checked hand-in: the wait goes with it, and a command that starts by itself cannot ask.
            const trigger = checked ? undefined : node.trigger;
            const plain = () => {
              const data = withoutExternal();
              if (checked && choice !== "person") delete data.asks;
              return Object.keys(data).length ? data : undefined;
            };
            if (choice === "external") {
              onNode({ run: undefined, trigger, data: { ...(plain() ?? {}), external: { type: "", result: { version: 1, outcomes: {} } } } });
            } else if (choice === "checked") {
              // A command reads files: what was asked as a tick or an answer does not come along.
              const before = Array.isArray(node.data?.asks) ? (node.data?.asks as { type?: string }[]).filter((a) => (a.type ?? "artifact") === "artifact") : [];
              onNode({ run: run ?? { command: "" }, trigger: "manual", data: { ...withoutExternal(), asks: before.length ? before : [{ name: "file" }] } });
            } else {
              onNode({ run: choice === "worker" ? (run ?? { command: "" }) : undefined, trigger, data: plain() });
            }
          }}
        >
          <option value="person">A person (manual action)</option>
          <option value="worker">A worker (runs a command)</option>
          <option value="checked">A person hands in, a command checks it</option>
          <option value="external">Outside Tracegate (a request a responder answers)</option>
        </select>
      </Field>
      {external && <ExternalFields node={node} onNode={onNode} />}
      {checked && asked}
      {checked && (
        <p className="muted small help">
          The command finds each file as <code>$TG_GIVEN_&lt;NAME&gt;</code> (the name in capitals). What it writes as <code>message</code> in <code>$TG_OUTPUT</code> is shown to the person. To send a refused file back, tick{" "}
          <i>a failure is a result</i> below and follow the step with a gate whose flows read <code>{node.id}.ok</code>.
        </p>
      )}
      {run && !external && (
        <div className="run-fields">
          <Field label="Command" hint={(run.command ?? "").trim() ? undefined : "Without a command the action stays manual."}>
            <textarea
              className="mono"
              value={run.command ?? ""}
              rows={4}
              spellCheck={false}
              placeholder={'cargo test\necho \'{"tests": 42}\' > "$TG_OUTPUT"'}
              onChange={(e) => set({ command: e.target.value })}
            />
          </Field>
          <p className="muted small help">
            Runs with <code>sh -c</code>. The item's variables are in <code>$TG_VAR_&lt;NAME&gt;</code>. A JSON object written to{" "}
            <code>$TG_OUTPUT</code> becomes variables, and files put in <code>$TG_ARTIFACTS</code> are attached to the state. The
            result lands in <code>{node.id}.ok</code> and <code>{node.id}.exit_code</code> for the conditions of later gates.
          </p>
          <div className="field-row">
            <Field label="Pool" hint="Which workers may run it.">
              <input value={run.pool ?? ""} placeholder="default" onChange={(e) => set({ pool: e.target.value })} />
            </Field>
            <Field label="Time limit" hint="e.g. 90s, 30m, 2h">
              <input value={run.timeout ?? ""} placeholder="1h" onChange={(e) => set({ timeout: e.target.value })} />
            </Field>
          </div>
          <Field label="Directory" hint="On the worker's machine. ${name} is replaced by the item variable. Empty: a scratch directory.">
            <input className="mono" value={run.dir ?? ""} placeholder="${port_dir}" spellCheck={false} onChange={(e) => set({ dir: e.target.value })} />
          </Field>
          <Field label="Retries" hint="More attempts after a failure before a person has to look.">
            <input
              type="number"
              min={0}
              max={20}
              value={run.retries ?? 0}
              onChange={(e) => set({ retries: Math.max(0, Math.min(20, Math.round(Number(e.target.value) || 0))) })}
            />
          </Field>
          <label className="check-field">
            <input type="checkbox" checked={!!run.allow_failure} onChange={(e) => set({ allow_failure: e.target.checked })} />
            <span>A non-zero exit code is a result (lets a gate send the item back)</span>
          </label>
          <Field label="Extra environment variables" hint="One KEY=value per line. ${name} in a value is replaced by the item variable.">
            <textarea
              className="mono"
              value={env}
              rows={2}
              spellCheck={false}
              placeholder={"PORT_DIR=${port_dir}"}
              onChange={(e) => {
                setEnv(e.target.value);
                set({ env: parseEnv(e.target.value) });
              }}
            />
          </Field>
          <ContractFields key={`contract-${node.id}`} contract={run.result} commands onContract={(result) => set({ result })} />
          <label className="check-field" title={run.result ? undefined : "Declare a result contract first: a protected command must say what it reports."}>
            <input type="checkbox" disabled={!run.result} checked={!!run.protected && !!run.result} onChange={(e) => set({ protected: e.target.checked })} />
            <span>
              Protected: it has an effect outside Tracegate. Once it may have started it is never run again by itself; a person
              reconciles it with evidence. Its inputs are frozen when it is queued, and <code>$TG_OPERATION_ID</code> stays the same
              across attempts, for the outside system to deduplicate.
            </span>
          </label>
        </div>
      )}
    </>
  );
}

function Properties(props: {
  process: Process;
  meta: Meta;
  graph: Graph;
  selection: Selection | null;
  description: string;
  onDescription: (d: string) => void;
  pinItems: boolean;
  onPinItems: (pin: boolean) => void;
  onGraph: (g: Graph) => void;
  onSelect: (s: Selection | null) => void;
}) {
  const { process, meta, graph, selection } = props;
  const node = selection?.type === "node" ? graph.nodes.find((n) => n.id === selection.id) : undefined;
  const edge = selection?.type === "edge" ? graph.edges.find((e) => e.id === selection.id) : undefined;

  const patchNode = (id: string, change: Partial<GNode>) =>
    props.onGraph({ ...graph, nodes: graph.nodes.map((n) => (n.id === id ? { ...n, ...change } : n)) });
  const patchEdge = (id: string, change: Partial<GEdge>) =>
    props.onGraph({ ...graph, edges: graph.edges.map((e) => (e.id === id ? { ...e, ...change } : e)) });

  if (node) {
    const kind = meta.node_kinds.find((k) => k.id === node.kind);
    const flows = kind ? kind.category !== "artifact" && kind.category !== "container" : false;
    const data = node.data ?? {};
    const setData = (key: string, value: string) => {
      const next = { ...data };
      if (value === "") delete next[key];
      else next[key] = value;
      patchNode(node.id, { data: Object.keys(next).length ? next : undefined });
    };
    const resolved = process.resolved[node.id];
    const autoDefault = node.auto_complete === undefined && resolved ? resolved.auto_complete : kind?.default_auto_complete;
    const boundary = node.kind === "bpmn:boundaryEvent";
    const expanded = node.kind === "bpmn:subProcess" && isExpanded(graph, node.id);
    const calls = node.kind === "bpmn:callActivity" && String(data.called_process ?? "").trim() !== "";
    const commanded = (node.run?.command ?? "").trim() !== "";
    const isTask = node.kind === "bpmn:task";
    const scripted = isTask && data.task_type === "script" && !commanded;
    const receives = isTask && data.task_type === "receive" && !commanded;
    const sends = isTask && data.task_type === "send" && !commanded;
    const decides = kind?.category === "action" && !commanded && (data.task_type === "businessRule" || (typeof data.decision === "object" && data.decision !== null));
    const named = String(data.message ?? "").trim() !== "";
    const flowKinds = new Set(meta.edge_kinds.filter((k) => k.flow).map((k) => k.id));
    const outgoing = graph.edges.filter((e) => e.source === node.id && flowKinds.has(e.kind)).length;
    const incoming = graph.edges.filter((e) => e.target === node.id && flowKinds.has(e.kind)).length;
    // The work is done by something other than a person or a command: no "performed by" choice.
    const ownWork = expanded || calls || scripted || ((receives || sends) && named) || (decides && (!!data.decision || String(data.decision_ref ?? "").trim() !== ""));
    // Changing the kind must leave nothing hanging: inner steps move out, boundary events go.
    const changeKind = (to: string) => {
      const next = meta.node_kinds.find((k) => k.id === to);
      let g: Graph = { ...graph, nodes: graph.nodes.map((n) => (n.id === node.id ? { ...n, kind: to, size: undefined } : n)) };
      if (to !== "bpmn:subProcess") g = { ...g, nodes: g.nodes.map((n) => (n.parent === node.id ? { ...n, parent: node.parent } : n)) };
      if (next?.category !== "action") {
        for (const b of graph.nodes.filter((n) => n.attached_to === node.id)) g = removeNode(g, b.id);
      }
      props.onGraph(g);
    };
    const isGate = kind?.category === "gate";
    // A command that waits to be started: a person hands in what it checks.
    const handInFirst = kind?.category === "action" && !ownWork && checksHandIns(node);
    // A step a person closes: what to do, and what is asked of them, lead the panel.
    const byPerson = resolved ? resolved.performer === "person" : (kind?.category === "action" || isGate) && !commanded && !ownWork;
    // A plain task or gate: the settings few steps need are folded away. Other kinds show all of
    // theirs, since those are what makes them what they are.
    const plainTask = isTask && ["", "manual", "user", "service"].includes(String(data.task_type ?? "")) && !ownWork;
    const plainStep = plainTask || ["bpmn:exclusiveGateway", "bpmn:inclusiveGateway", "bpmn:parallelGateway"].includes(node.kind);
    // What is set among the folded settings, so that a step that starts by hand, repeats or maps
    // variables does not look like one that does not.
    const beyond =
      (node.trigger !== undefined && node.trigger !== (kind?.default_trigger ?? "automatic") ? 1 : 0) +
      (node.auto_complete !== undefined ? 1 : 0) +
      Object.keys(data).filter((k) => !["asks", "uses", "external", "task_type"].includes(k)).length;
    // Attachments belong to saved nodes; a node added seconds ago may not be on the server yet.
    const savedOnServer = !!process.graph.nodes.find((n) => n.id === node.id);
    return (
      <div className="props">
        <h3>
          {kind?.label ?? node.kind} <span className="muted small">{kind?.notation.toUpperCase()}</span>
        </h3>
        <p className="muted small">{kind?.description}</p>
        <Field label="Name">
          <input value={node.name ?? ""} onChange={(e) => patchNode(node.id, { name: e.target.value || undefined })} />
        </Field>
        <Field
          label={byPerson || handInFirst ? "What to do" : "Description"}
          hint={byPerson || handInFirst ? (isGate ? "Shown to the person who decides here, above the gate's ways out." : "Shown to the person when a run reaches this step.") : undefined}
        >
          <textarea
            value={node.description ?? ""}
            rows={byPerson || handInFirst ? 4 : 3}
            placeholder={byPerson || handInFirst ? (isGate ? "What to check before deciding" : "What the person has to do") : undefined}
            onChange={(e) => patchNode(node.id, { description: e.target.value || undefined })}
          />
        </Field>
        {kind?.category === "action" && !ownWork && (
          <RunFields
            key={`run-${node.id}`}
            node={node}
            onNode={(change) => patchNode(node.id, change)}
            asked={<AskFields key={`asks-${node.id}-command`} node={node} graph={graph} mode="command" onNode={(change) => patchNode(node.id, change)} />}
          />
        )}
        {isGate && plainStep && (
          <p className="muted small decided-by">
            {resolved?.performer === "person" || !resolved
              ? outgoing > 1
                ? "A person decides here: each outgoing flow is a button, named after the flow (select a flow to name it or to give it a condition)."
                : "A person passes the run on here. Draw several flows out of it to offer a choice."
              : "Decided by the conditions on its outgoing flows. Without conditions, a person decides."}{" "}
            A gate runs no script itself: to have a script decide on a file, put a task before it that is performed by <i>A person hands in, a command checks it</i>, and give this gate's flows conditions on its result (<code>check.ok</code>,{" "}
            <code>not check.ok</code>, with the task's id for <code>check</code>).
          </p>
        )}
        {handInFirst ? null : commanded && kind?.category === "action" && !ownWork ? (
          <AskFields key={`uses-${node.id}`} node={node} graph={graph} mode="uses" onNode={(change) => patchNode(node.id, change)} />
        ) : byPerson || Array.isArray(data.asks) || Array.isArray(data.uses) ? (
          <AskFields key={`asks-${node.id}`} node={node} graph={graph} mode={isGate ? "gate" : "person"} onNode={(change) => patchNode(node.id, change)} />
        ) : null}
        <MoreSettings fold={plainStep} set={beyond}>
        <Field label="Kind">
          <select value={node.kind} disabled={boundary} title={boundary ? "A boundary event stays a boundary event; remove it and add another element instead." : undefined} onChange={(e) => changeKind(e.target.value)}>
            <optgroup label="BPMN 2.0">
              {meta.node_kinds.filter((k) => k.notation === "bpmn" && (k.id !== "bpmn:boundaryEvent" || boundary)).map((k) => (
                <option key={k.id} value={k.id}>
                  {k.label}
                </option>
              ))}
            </optgroup>
            <optgroup label="Value stream (VSM)">
              {meta.node_kinds.filter((k) => k.notation === "vsm").map((k) => (
                <option key={k.id} value={k.id}>
                  {k.label}
                </option>
              ))}
            </optgroup>
          </select>
        </Field>
        {node.kind === "bpmn:task" && (
          <Field label="Task type">
            <select value={String(data.task_type ?? "")} onChange={(e) => setData("task_type", e.target.value)}>
              <option value="">Unspecified</option>
              {meta.task_types.map((t) => (
                <option key={t} value={t}>
                  {t}
                </option>
              ))}
            </select>
          </Field>
        )}
        {kind?.category === "event" && <EventFields key={`event-${node.id}`} node={node} graph={graph} onNode={(change) => patchNode(node.id, change)} />}
        {receives && <ReceiveFields node={node} incoming={incoming} onNode={(change) => patchNode(node.id, change)} />}
        {node.kind === "bpmn:eventBasedGateway" && <EventGateFields node={node} incoming={incoming} onNode={(change) => patchNode(node.id, change)} />}
        {sends && <SendFields node={node} onNode={(change) => patchNode(node.id, change)} />}
        {node.kind === "bpmn:callActivity" && <CallFields node={node} processId={process.id} onNode={(change) => patchNode(node.id, change)} />}
        {scripted && <ScriptFields key={`script-${node.id}`} node={node} onNode={(change) => patchNode(node.id, change)} />}
        {decides && <DecisionFields key={`decision-${node.id}`} node={node} onNode={(change) => patchNode(node.id, change)} />}
        {node.kind === "bpmn:complexGateway" && <ComplexGateFields node={node} incoming={incoming} onNode={(change) => patchNode(node.id, change)} />}
        {node.kind === "bpmn:subProcess" && <SubProcessFields node={node} graph={graph} onNode={(change) => patchNode(node.id, change)} />}
        {node.kind === "bpmn:dataObject" && <DataObjectFields node={node} graph={graph} onNode={(change) => patchNode(node.id, change)} />}
        {expanded && <p className="muted small">Drop elements onto the frame to put them inside.</p>}
        {(VSM_FIELDS[node.kind] ?? []).map(([key, label]) => (
          <Field key={key} label={label} hint={key.endsWith("_time") ? "e.g. 45s, 10m, 4h, 3d" : undefined}>
            <input value={String(data[key] ?? "")} onChange={(e) => setData(key, e.target.value)} />
          </Field>
        ))}
        {kind?.category === "action" && data.triggered_by_event !== true && <RepeatFields node={node} onNode={(change) => patchNode(node.id, change)} />}
        {kind?.category === "action" && data.triggered_by_event !== true && <MappingFields key={`mapping-${node.id}`} node={node} onNode={(change) => patchNode(node.id, change)} />}
        {kind?.category === "action" && data.triggered_by_event !== true && !data.multi_instance && !data.loop && (
          <ProgressFields key={`progress-${node.id}`} node={node} onNode={(change) => patchNode(node.id, change)} />
        )}
        {(kind?.category === "action" || kind?.category === "event") && !boundary && (outgoing >= 2 || data.split === "all") && (
          <SplitField node={node} onNode={(change) => patchNode(node.id, change)} />
        )}
        {flows && !boundary && (
          <>
            <Field
              label="Starts"
              hint={
                (node.trigger ?? kind?.default_trigger) === "manual"
                  ? "Waits as 'awaiting start' until someone starts it (GUI, API or MCP)."
                  : "Starts by itself when the previous state closes."
              }
            >
              <select
                value={node.trigger ?? kind?.default_trigger ?? "automatic"}
                onChange={(e) => patchNode(node.id, { trigger: e.target.value === "manual" ? "manual" : undefined })}
              >
                <option value="automatic">Automatically</option>
                <option value="manual">Manually</option>
              </select>
            </Field>
            {!commanded && !timerDuration(node) && !ownWork && kind?.category !== "event" && node.kind !== "bpmn:eventBasedGateway" && (
            <Field
              label="Closes"
              hint={
                kind?.category === "gate"
                  ? "A gate whose flows carry conditions is decided by the engine, unless this says someone closes it."
                  : "A state that closes by itself is passed through without stopping."
              }
            >
              <select
                value={node.auto_complete === undefined ? "" : String(node.auto_complete)}
                onChange={(e) => patchNode(node.id, { auto_complete: e.target.value === "" ? undefined : e.target.value === "true" })}
              >
                <option value="">Default ({autoDefault ? "by itself" : "when someone closes it"})</option>
                <option value="false">When someone closes it</option>
                <option value="true">By itself (pass-through)</option>
              </select>
            </Field>
            )}
          </>
        )}
        </MoreSettings>
        <p className="muted small">
          Id <code>{node.id}</code>
        </p>
        <button
          className="btn small danger"
          onClick={() => {
            props.onSelect(null);
            // What is inside it and what sits on it goes with it.
            props.onGraph(removeNode(graph, node.id));
          }}
        >
          <Icon name="trash" size={14} /> Remove element
        </button>
        <hr />
        {savedOnServer ? (
          <Attachments target={{ process_id: process.id }} nodeId={node.id} label={node.name || kind?.label || "this element"} />
        ) : (
          <p className="muted small">Saving… notes and documents can be attached in a moment.</p>
        )}
      </div>
    );
  }

  if (edge) {
    const fromGate = process.resolved[edge.source]?.category === "gate";
    const label = (id: string) => graph.nodes.find((n) => n.id === id)?.name || id;
    const who = roles(graph, meta, process.resolved);
    const flow = meta.edge_kinds.find((k) => k.id === edge.kind)?.flow ?? false;
    const choice = flow && ((who.outgoing[edge.source] ?? 0) > 1 || !!edge.condition);
    const sourceDecides = who.decides[edge.source];
    const remarks = edge.condition ? process.warnings.filter((w) => w.includes(`'${edge.condition}'`)) : [];
    const sides: Side[] = ["top", "right", "bottom", "left"];
    const language = edgeLanguage(edge);
    const isFeel = language === "feel" || (edge.condition ?? "").trim().startsWith("=");
    const byWorker = !["", "feel"].includes(language);
    const setEdgeData = (change: Record<string, unknown>) => {
      const next: Record<string, unknown> = { ...(edge.data ?? {}) };
      for (const [key, value] of Object.entries(change)) {
        if (value === undefined || value === "") delete next[key];
        else next[key] = value;
      }
      return Object.keys(next).length ? next : undefined;
    };
    // The layout's detour around other elements no longer fits once the sides are chosen by hand.
    const setSide = (change: Partial<GEdge>) => patchEdge(edge.id, { ...change, data: setEdgeData({ detour: undefined }) });
    return (
      <div className="props">
        <h3>Connection</h3>
        <p className="muted small">
          {label(edge.source)} → {label(edge.target)}
        </p>
        <Field label={fromGate ? "Outcome name" : "Label"} hint={fromGate ? "What closing the gate with this path is called, e.g. yes / no / rework." : undefined}>
          <input value={edge.name ?? ""} onChange={(e) => patchEdge(edge.id, { name: e.target.value || undefined })} />
        </Field>
        {choice && (
          <Field
            label="Condition"
            hint={
              edge.condition
                ? "The engine takes this flow by itself when this is true for the item's variables."
                : who.defaults.has(edge.id)
                  ? "No condition: this is the default flow, taken when no condition of the other flows is true."
                  : sourceDecides
                    ? "No condition. Several flows here have none, so there is no single default."
                    : "e.g. checks.ok or compare.max_error < 1e-6. While no flow from here has a condition, a person picks the outcome."
            }
          >
            <input
              className="mono"
              value={edge.condition ?? ""}
              placeholder={language === "javascript" ? "amount > 100 && tags.includes('x')" : language === "python" ? "amount > 100 and 'x' in tags" : language === "groovy" ? "amount > 100 && tags.contains('x')" : isFeel ? "= amount > 100" : "checks.ok"}
              spellCheck={false}
              onChange={(e) => patchEdge(edge.id, { condition: e.target.value || undefined })}
            />
          </Field>
        )}
        {choice && (
          <Field
            label="Condition language"
            hint={
              byWorker
                ? ["javascript", "python", "groovy"].includes(language)
                  ? `A worker evaluates it (with ${language === "javascript" ? "node" : language === "python" ? "python3" : "groovy"}) when the item gets here; the variables are names in it. Until the answer is in, the state waits.`
                  : `Conditions written in '${language}' are not evaluated: a person decides here.`
                : isFeel
                  ? "FEEL: positions in a list count from 1, and a variable that is not set is null. A condition that starts with = is FEEL too."
                  : "Tracegate's own expressions, worked out by the engine: = != < > and or not, e.g. checks.ok or score >= 0.9."
            }
          >
            <select value={language} aria-label="Condition language" onChange={(e) => patchEdge(edge.id, { data: setEdgeData({ language: e.target.value }) })}>
              <option value="">Tracegate</option>
              <option value="feel">FEEL</option>
              <option value="javascript">JavaScript (a worker evaluates it)</option>
              <option value="python">Python (a worker evaluates it)</option>
              <option value="groovy">Groovy (a worker evaluates it)</option>
              {!["", "feel", "javascript", "python", "groovy"].includes(language) && <option value={language}>{language} (not evaluated)</option>}
            </select>
          </Field>
        )}
        {remarks.length > 0 && (
          <div className="warnings">
            <ul>
              {remarks.map((w) => (
                <li key={w}>{w}</li>
              ))}
            </ul>
          </div>
        )}
        <Field label="Description">
          <textarea value={edge.description ?? ""} rows={3} onChange={(e) => patchEdge(edge.id, { description: e.target.value || undefined })} />
        </Field>
        <Field label="Kind" hint={meta.edge_kinds.find((k) => k.id === edge.kind)?.description}>
          <select value={edge.kind} onChange={(e) => patchEdge(edge.id, { kind: e.target.value })}>
            {meta.edge_kinds.map((k) => (
              <option key={k.id} value={k.id}>
                {k.label} ({k.notation.toUpperCase()})
              </option>
            ))}
          </select>
        </Field>
        <div className="field-row">
          <Field label="Leaves from">
            <select value={edge.source_handle ?? "right"} onChange={(e) => setSide({ source_handle: e.target.value as Side })}>
              {sides.map((s) => (
                <option key={s}>{s}</option>
              ))}
            </select>
          </Field>
          <Field label="Arrives at">
            <select value={edge.target_handle ?? "left"} onChange={(e) => setSide({ target_handle: e.target.value as Side })}>
              {sides.map((s) => (
                <option key={s}>{s}</option>
              ))}
            </select>
          </Field>
        </div>
        {process.rework_edges.includes(edge.id) && (
          <p className="rework small">
            <Icon name="loop" size={13} /> Rework loop: this path leads back to an earlier state.
          </p>
        )}
        <button
          className="btn small danger"
          onClick={() => {
            props.onSelect(null);
            props.onGraph({ ...graph, edges: graph.edges.filter((e) => e.id !== edge.id) });
          }}
        >
          <Icon name="trash" size={14} /> Remove connection
        </button>
      </div>
    );
  }

  return (
    <div className="props">
      <h3>{process.kind === "template" ? "Template" : "Process"}</h3>
      <Field label="Description">
        <textarea value={props.description} rows={4} onChange={(e) => props.onDescription(e.target.value)} />
      </Field>
      {process.kind === "process" && (
        <label
          className="check-field"
          title="A pinned item keeps the diagram, the called processes and the decisions it started with, whatever is edited afterwards. Its snapshot is checked by SHA-256 before each use."
        >
          <input type="checkbox" checked={props.pinItems} onChange={(e) => props.onPinItems(e.target.checked)} />
          <span>Pin new items to the definitions they start with (items already started keep how they run)</span>
        </label>
      )}
      {process.warnings.length > 0 && (
        <div className="warnings">
          <h4>
            <Icon name="warn" /> Mapping remarks
          </h4>
          <ul>
            {process.warnings.map((w) => (
              <li key={w}>{w}</li>
            ))}
          </ul>
        </div>
      )}
      <p className="muted small">
        Drag elements from the palette, connect them by dragging from one side dot to another, and select anything to edit it.
        Delete removes the selection.
      </p>
      <hr />
      <Attachments target={{ process_id: process.id }} nodeId="" label={`the ${process.kind}`} />
    </div>
  );
}

// ------------------------------------------------------------------- code

function useDarkMode(): boolean {
  const query = useMemo(() => window.matchMedia("(prefers-color-scheme: dark)"), []);
  const [dark, setDark] = useState(query.matches);
  useEffect(() => {
    const on = (e: MediaQueryListEvent) => setDark(e.matches);
    query.addEventListener("change", on);
    return () => query.removeEventListener("change", on);
  }, [query]);
  return dark;
}

function CodeTab(props: {
  process: Process;
  flush: () => Promise<void>;
  onApplied: (p: Process) => void;
  remarks: string[];
  onRemarks: (r: string[]) => void;
}) {
  const { process, flush, onApplied, remarks } = props;
  const [format, setFormat] = useState<Format>("yaml");
  const dark = useDarkMode();
  const source = useQuery({
    queryKey: ["source", process.id, format, process.version],
    queryFn: async () => {
      await flush();
      return api.processExport(process.id, format);
    },
    staleTime: 0,
  });
  // null = showing what the server has; a string = edited here and not applied yet.
  const [draft, setDraft] = useState<string | null>(null);
  const apply = useMutation({
    mutationFn: () => api.processImport(process.id, draft ?? "", format),
    onSuccess: (p) => {
      props.onRemarks(p.import_warnings ?? []);
      setDraft(null);
      onApplied(p);
    },
  });
  const text = draft ?? source.data?.source ?? "";
  const extensions = useMemo(() => [format === "yaml" ? yaml() : format === "json" ? json() : xml()], [format]);

  const download = () => {
    const blob = new Blob([text], { type: source.data?.media_type ?? "text/plain" });
    const a = document.createElement("a");
    a.href = URL.createObjectURL(blob);
    a.download = source.data?.file_name ?? `process.${format}`;
    a.click();
    URL.revokeObjectURL(a.href);
  };

  return (
    <div className="code-tab">
      <div className="code-bar">
        <div className="segmented" role="group" aria-label="Format">
          {(
            [
              ["yaml", "YAML"],
              ["json", "JSON"],
              ["bpmn", "BPMN 2.0 XML"],
            ] as [Format, string][]
          ).map(([id, label]) => (
            <button
              key={id}
              className={format === id ? "on" : ""}
              onClick={() => {
                if (draft !== null && !confirm("Discard the edits made in this format?")) return;
                setDraft(null);
                setFormat(id);
              }}
            >
              {label}
            </button>
          ))}
        </div>
        <span className="muted small">
          {format === "bpmn"
            ? "Opens in Camunda Modeler and bpmn.io. VSM elements are kept through tracegate: attributes."
            : "The whole diagram as text. Positions may be left out; they are filled in."}
        </span>
        <span className="spacer" />
        <button className="btn small" onClick={download} disabled={!text}>
          <Icon name="download" size={14} /> Download
        </button>
        <button className="btn small" onClick={() => setDraft(null)} disabled={draft === null}>
          Revert
        </button>
        <button className="btn small primary" onClick={() => apply.mutate()} disabled={draft === null || apply.isPending}>
          Apply to diagram
        </button>
      </div>
      <ErrorBox error={apply.error ?? source.error} />
      {remarks.length > 0 && (
        <div className="warnings">
          <h4>
            <Icon name="warn" /> Import remarks
          </h4>
          <ul>
            {remarks.map((r) => (
              <li key={r}>{r}</li>
            ))}
          </ul>
        </div>
      )}
      <div className="code-editor">
        <CodeMirror value={text} extensions={extensions} theme={dark ? "dark" : "light"} height="100%" onChange={(v) => setDraft(v === source.data?.source ? null : v)} />
      </div>
    </div>
  );
}

// ------------------------------------------------------------------ items

/** The campaign a new item joins: none, one of the project's, or a new one. */
function CampaignPicker(props: { projectId: string; campaigns: Campaign[]; value: string; onChange: (id: string) => void }) {
  const client = useQueryClient();
  const add = useMutation({
    mutationFn: (name: string) => api.campaignCreate(props.projectId, name),
    onSuccess: (c) => {
      void client.invalidateQueries({ queryKey: ["campaigns", props.projectId] });
      props.onChange(c.id);
    },
  });
  return (
    <select
      value={props.value}
      aria-label="Campaign"
      title="A campaign groups related runs for reporting"
      onChange={(e) => {
        if (e.target.value !== "+") return props.onChange(e.target.value);
        const name = window.prompt("Name of the new campaign")?.trim();
        if (name) add.mutate(name);
      }}
    >
      <option value="">No campaign</option>
      {props.campaigns.map((c) => (
        <option key={c.id} value={c.id}>
          {c.name}
        </option>
      ))}
      <option value="+">New campaign…</option>
    </select>
  );
}

function ItemsTab({ process }: { process: Process }) {
  const client = useQueryClient();
  const items = useQuery({ queryKey: ["items", process.id], queryFn: () => api.items(process.id), refetchInterval: 8_000 });
  const [name, setName] = useState("");
  const [ref, setRef] = useState("");
  const [campaignId, setCampaignId] = useState("");
  const campaigns = useQuery({
    queryKey: ["campaigns", process.project_id],
    queryFn: () => api.campaigns(process.project_id!),
    enabled: !!process.project_id,
  });
  // What the commands of the process expect, by name, then whatever else the person adds.
  const [inputs, setInputs] = useState<Record<string, string>>({});
  const [extra, setExtra] = useState<{ key: string; value: string }[]>([]);
  const variables = () => {
    const out: Record<string, unknown> = {};
    for (const key of process.inputs) if ((inputs[key] ?? "").trim() !== "") out[key] = parseValue(inputs[key]);
    for (const row of extra) if (row.key.trim() && row.value.trim() !== "") out[row.key.trim()] = parseValue(row.value);
    return Object.keys(out).length ? out : undefined;
  };
  const create = useMutation({
    mutationFn: () =>
      api.itemCreate({
        process_id: process.id,
        name: name.trim(),
        external_ref: ref.trim() || undefined,
        variables: variables(),
        campaign_id: campaignId || undefined,
      }),
    onSuccess: () => {
      setName("");
      setRef("");
      setInputs({});
      setExtra([]);
      void client.invalidateQueries({ queryKey: ["items"] });
      void client.invalidateQueries({ queryKey: ["process", process.id] });
    },
  });
  const showVariables = process.inputs.length > 0 || extra.length > 0;
  return (
    <div className="page tab-page">
      <form
        className="register-form"
        onSubmit={(e) => {
          e.preventDefault();
          if (name.trim()) create.mutate();
        }}
      >
        <div className="inline-form">
          <input value={name} onChange={(e) => setName(e.target.value)} placeholder="Name of the run, e.g. solver-core" aria-label="Run name" />
          <input value={ref} onChange={(e) => setRef(e.target.value)} placeholder="Reference (repository URL…), optional" aria-label="External reference" />
          {process.project_id && (
            <CampaignPicker
              projectId={process.project_id}
              campaigns={campaigns.data ?? []}
              value={campaignId}
              onChange={setCampaignId}
            />
          )}
          <button className="btn primary" disabled={!name.trim() || create.isPending}>
            <Icon name="play" /> Start a run
          </button>
        </div>
        {showVariables && (
          <fieldset className="variables-form">
            <legend>Variables</legend>
            {process.inputs.length > 0 && (
              <p className="muted small">The commands of this process read these. One left empty stops its command until it is set on the item.</p>
            )}
            {process.inputs.map((key) => (
              <label key={key} className="var-row">
                <code>{key}</code>
                <input
                  value={inputs[key] ?? ""}
                  aria-label={`Variable ${key}`}
                  spellCheck={false}
                  onChange={(e) => setInputs((v) => ({ ...v, [key]: e.target.value }))}
                />
              </label>
            ))}
            {extra.map((row, i) => (
              <div key={i} className="var-row">
                <input
                  className="var-key"
                  value={row.key}
                  placeholder="name"
                  aria-label="Variable name"
                  spellCheck={false}
                  onChange={(e) => setExtra((rows) => rows.map((r, j) => (j === i ? { ...r, key: e.target.value } : r)))}
                />
                <input
                  value={row.value}
                  placeholder="value"
                  aria-label="Variable value"
                  spellCheck={false}
                  onChange={(e) => setExtra((rows) => rows.map((r, j) => (j === i ? { ...r, value: e.target.value } : r)))}
                />
                <button type="button" className="icon-btn" aria-label="Remove variable" onClick={() => setExtra((rows) => rows.filter((_, j) => j !== i))}>
                  <Icon name="x" size={14} />
                </button>
              </div>
            ))}
          </fieldset>
        )}
        <button type="button" className="link small" onClick={() => setExtra((rows) => [...rows, { key: "", value: "" }])}>
          <Icon name="plus" size={12} /> Add a variable
        </button>
      </form>
      <p className="muted small">A registered item is placed on the start of this process and can be followed on its own page.</p>
      <ErrorBox error={create.error ?? items.error} />
      {items.data?.length === 0 ? (
        <div className="empty">
          <p>No item is tracked in this process yet.</p>
        </div>
      ) : (
        <div className="table-wrap">
          <table className="table">
            <thead>
              <tr>
                <th>Run</th>
                <th>Status</th>
                <th>Current state</th>
                <th>Progress</th>
                <th>Rework</th>
                <th>Updated</th>
                <th>Run</th>
              </tr>
            </thead>
            <tbody>
              {items.data?.map((i) => (
                <tr key={i.id}>
                  <td>
                    <Link className="strong" to={`/items/${i.id}`}>
                      {i.name}
                    </Link>
                    {i.external_ref && <div className="muted small ref">{i.external_ref}</div>}
                    {i.parent_item_id && (
                      <div className="muted small called-by">
                        <Icon name="call" size={11} /> <Link to={`/items/${i.parent_item_id}`}>called by another item</Link>
                      </div>
                    )}
                  </td>
                  <td>
                    <ItemPill status={i.status} outcome={i.outcome} paused={i.paused} />
                    {i.problems.length > 0 && (
                      <span className="attention" title={i.problems.join("\n")}>
                        <Icon name="warn" size={13} /> needs attention
                      </span>
                    )}
                  </td>
                  <td>{[...i.current, ...i.pending.map((p) => `${p} (awaiting start)`)].join(", ") || "–"}</td>
                  <td>{i.progress_percent}%</td>
                  <td>{i.rework_count}</td>
                  <td className="muted nowrap">{ago(i.updated_at)}</td>
                  <td className="nowrap run-cell">
                    <Link className="btn small" to={`/runs/${i.id}`} title="Follow this run step by step">
                      Step by step
                    </Link>
                    {!i.parent_item_id && <RunControls run={i} automated={i.automated === true} labels={false} />}
                  </td>
                </tr>
              ))}
            </tbody>
          </table>
        </div>
      )}
    </div>
  );
}

// ----------------------------------------------------------------- report

function ReportTab({ process }: { process: Process }) {
  const [asOf, setAsOf] = useAsOf();
  const report = useQuery({
    queryKey: ["report", process.id, asOf],
    queryFn: () => api.processReport(process.id, asOf),
    refetchInterval: asOf ? false : 10_000,
  });
  const r = report.data;
  const picker = (
    <p>
      <AsOfPicker asOf={asOf} onChange={setAsOf} />
      {asOf && <span className="muted small"> {asOfNote(asOf, "")}</span>}
    </p>
  );
  if (!r)
    return (
      <div className="page tab-page">
        {picker}
        <ErrorBox error={report.error} />
        {!report.error && <p className="muted">Loading…</p>}
      </div>
    );
  const vs = r.value_stream;
  return (
    <div className="page tab-page">
      {picker}
      <div className="tiles">
        <div className="tile">
          <span className="tile-value">{r.items.total}</span>
          <span className="tile-label">Runs</span>
        </div>
        <div className="tile">
          <span className="tile-value">{r.items.in_progress}</span>
          <span className="tile-label">In progress</span>
        </div>
        <div className="tile">
          <span className="tile-value">{r.items.completed}</span>
          <span className="tile-label">Completed</span>
        </div>
        <div className="tile">
          <span className="tile-value">{duration(r.actual.average_lead_time_seconds)}</span>
          <span className="tile-label">Average lead time (measured)</span>
        </div>
        {vs.lead_time_seconds > 0 && (
          <>
            <div className="tile">
              <span className="tile-value">{duration(vs.lead_time_seconds)}</span>
              <span className="tile-label">Planned lead time (VSM)</span>
            </div>
            <div className="tile">
              <span className="tile-value">{vs.efficiency_percent ?? "–"}%</span>
              <span className="tile-label">
                Value added: {duration(vs.value_added_seconds)} of {duration(vs.lead_time_seconds)}
              </span>
            </div>
          </>
        )}
      </div>
      <div className="table-wrap">
        <table className="table">
          <thead>
            <tr>
              <th>State</th>
              <th>Type</th>
              <th>{asOf ? "Items here then" : "Items here now"}</th>
              <th title="How many times any item entered this state">Entries</th>
              <th title="Entries beyond the first one per item">Rework entries</th>
              <th>Average time</th>
              <th>Planned</th>
            </tr>
          </thead>
          <tbody>
            {r.nodes.map((n) => (
              <tr key={n.node_id}>
                <td className="strong">{n.name}</td>
                <td className="muted">{n.category}</td>
                <td>
                  {n.items_here.length === 0
                    ? "–"
                    : n.items_here.map((o, i) => (
                        <span key={o.item_id}>
                          {i > 0 && ", "}
                          <Link to={`/items/${o.item_id}`}>{o.item_name}</Link>
                        </span>
                      ))}
                </td>
                <td>{n.entries}</td>
                <td>{n.rework_entries > 0 ? <span className="rework">{n.rework_entries}</span> : 0}</td>
                <td>{duration(n.average_seconds)}</td>
                <td className="muted">
                  {n.planned_cycle_seconds !== null ? `C/T ${duration(n.planned_cycle_seconds)}` : ""}
                  {n.planned_wait_seconds !== null ? `wait ${duration(n.planned_wait_seconds)}` : ""}
                </td>
              </tr>
            ))}
          </tbody>
        </table>
      </div>
    </div>
  );
}

// ------------------------------------------------------- template dialogs

function CopyDialog(props: { process: Process; mode: "template" | "instantiate"; flush: () => Promise<void>; onClose: () => void }) {
  const navigate = useNavigate();
  const client = useQueryClient();
  const toTemplate = props.mode === "template";
  const { projectId } = useProject();
  const [name, setName] = useState(toTemplate ? `${props.process.name} template` : "");
  const copy = useMutation({
    mutationFn: async () => {
      await props.flush();
      return toTemplate
        ? api.templateFromProcess(props.process.id, name.trim())
        : api.processFromTemplate(props.process.id, name.trim(), undefined, projectId);
    },
    onSuccess: (p) => {
      void client.invalidateQueries({ queryKey: ["processes"] });
      props.onClose();
      navigate(`/processes/${p.id}`);
    },
  });
  return (
    <Modal title={toTemplate ? "Save as template" : "Create process from template"} onClose={props.onClose}>
      <form
        className="form"
        onSubmit={(e) => {
          e.preventDefault();
          if (name.trim()) copy.mutate();
        }}
      >
        <p className="muted">
          {toTemplate
            ? "Copies the diagram with the notes and documents attached to its elements. Items and their history stay with this process."
            : "Copies the diagram with the notes and documents attached to its elements into a new process that you can adapt."}
        </p>
        <label>
          {toTemplate ? "Template name" : "Process name"}
          <input value={name} onChange={(e) => setName(e.target.value)} autoFocus />
        </label>
        <ErrorBox error={copy.error} />
        <footer>
          <button type="button" className="btn" onClick={props.onClose}>
            Cancel
          </button>
          <button className="btn primary" disabled={!name.trim() || copy.isPending}>
            {toTemplate ? "Save template" : "Create process"}
          </button>
        </footer>
      </form>
    </Modal>
  );
}

/** Every change to the process and its items, newest first, read a page at a time. */
function ProcessAudit({ processId }: { processId: string }) {
  const [total, setTotal] = useState<number | null>(null);
  const load = useCallback(
    async (cursor: unknown) => {
      const page = await api.auditList(processId, typeof cursor === "number" ? cursor : null);
      setTotal(page.total);
      return { entries: page.entries, next: page.next_before_id };
    },
    [processId],
  );
  return <AuditLog total={total} load={load} />;
}
