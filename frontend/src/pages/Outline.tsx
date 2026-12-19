import { useEffect, useMemo, useRef, useState, type KeyboardEvent, type ReactElement } from "react";
import { useQuery } from "@tanstack/react-query";
import { Link } from "react-router-dom";
import { api, type GNode, type Graph } from "../api";
import type { Selection } from "../diagram/Canvas";

/**
 * The process as a tree: its steps, what sub-processes hold, what sits on an action, and what a call
 * activity calls (loaded when opened). Everything here is view state: opening, closing, choosing and
 * searching change nothing in the process.
 */
export function Outline(props: {
  processId: string;
  processName: string;
  projectId: string | null;
  graph: Graph;
  selection: Selection | null;
  onSelect: (s: Selection | null) => void;
  collapsed: Set<string>;
  onCollapsed: (s: Set<string>) => void;
  chosen: Set<string>;
  onChosen: (s: Set<string>) => void;
}) {
  const { graph, selection, collapsed, chosen } = props;
  const [search, setSearch] = useState("");
  const [callsOpen, setCallsOpen] = useState<Set<string>>(new Set());
  const tree = useRef<HTMLUListElement>(null);
  const query = search.trim().toLowerCase();

  const childrenOf = useMemo(() => {
    const m = new Map<string, GNode[]>();
    for (const n of graph.nodes) {
      if (n.kind === "bpmn:lane") continue;
      const key = n.attached_to ?? n.parent ?? "";
      m.set(key, [...(m.get(key) ?? []), n]);
    }
    // In reading order: left to right, then top to bottom.
    for (const list of m.values()) list.sort((a, b) => (a.position?.x ?? 0) - (b.position?.x ?? 0) || (a.position?.y ?? 0) - (b.position?.y ?? 0));
    return m;
  }, [graph]);

  // What matches the search, and the frames around it (so it can be seen in place).
  const shown = useMemo(() => {
    if (!query) return null;
    const keep = new Set<string>();
    const byId = new Map(graph.nodes.map((n) => [n.id, n]));
    for (const n of graph.nodes) {
      if (`${n.name ?? ""} ${n.id}`.toLowerCase().includes(query)) {
        for (let at: GNode | undefined = n; at && !keep.has(at.id); at = byId.get(at.attached_to ?? at.parent ?? "")) keep.add(at.id);
      }
    }
    return keep;
  }, [query, graph]);

  const toggle = (set: Set<string>, id: string) => {
    const next = new Set(set);
    if (next.has(id)) next.delete(id);
    else next.add(id);
    return next;
  };

  const rows = (parent: string, depth: number): ReactElement[] =>
    (childrenOf.get(parent) ?? [])
      .filter((n) => !shown || shown.has(n.id))
      .map((n) => {
        const inner = childrenOf.get(n.id) ?? [];
        const calls = n.kind === "bpmn:callActivity" ? String(n.data?.called_process ?? "").trim() : "";
        const opens = inner.length > 0 || !!calls;
        // A search opens what it found; otherwise what is closed stays closed.
        const open = calls ? callsOpen.has(n.id) : shown ? true : !collapsed.has(n.id);
        const selected = selection?.type === "node" && selection.id === n.id;
        const on = n.attached_to ? " (on its action)" : "";
        return (
          <li
            key={n.id}
            role="treeitem"
            aria-level={depth + 1}
            aria-selected={selected}
            aria-expanded={opens ? open : undefined}
            data-id={n.id}
            tabIndex={selected || (!selection && depth === 0 && n === (childrenOf.get("") ?? [])[0]) ? 0 : -1}
            className={selected ? "outline-row selected" : "outline-row"}
            onClick={(e) => {
              e.stopPropagation();
              props.onSelect({ type: "node", id: n.id });
            }}
            onFocus={(e) => e.stopPropagation()}
          >
            <span className="outline-line" style={{ paddingLeft: 6 + depth * 14 }}>
              {opens ? (
                <button
                  className="outline-twisty"
                  tabIndex={-1}
                  aria-label={open ? `Close ${n.name || n.id}` : `Open ${n.name || n.id}`}
                  onClick={(e) => {
                    e.stopPropagation();
                    if (calls) setCallsOpen(toggle(callsOpen, n.id));
                    else props.onCollapsed(toggle(collapsed, n.id));
                  }}
                >
                  {open ? "▾" : "▸"}
                </button>
              ) : (
                <span className="outline-twisty" />
              )}
              <input
                type="checkbox"
                tabIndex={-1}
                aria-label={`Choose ${n.name || n.id}`}
                checked={chosen.has(n.id)}
                onClick={(e) => e.stopPropagation()}
                onChange={() => props.onChosen(toggle(chosen, n.id))}
              />
              <span className="outline-name">{n.name || n.id}</span>
              <span className="muted small">
                {" "}
                {kindLabel(n.kind)}
                {on}
                {calls ? ` · calls ${calls}` : ""}
              </span>
            </span>
            {opens && open && !calls && (
              <ul role="group">{rows(n.id, depth + 1)}</ul>
            )}
            {calls && open && (
              <ul role="group">
                <Called name={calls} projectId={props.projectId} depth={depth + 1} seen={[props.processName]} />
              </ul>
            )}
          </li>
        );
      });

  // One row can always be reached with Tab: the selected one, or else the first shown.
  useEffect(() => {
    const items = Array.from(tree.current?.querySelectorAll<HTMLLIElement>("li[role=treeitem][data-id]") ?? []);
    if (items.length && !items.some((i) => i.tabIndex === 0)) items[0].tabIndex = 0;
  });

  /** Arrow keys move through the visible rows; right opens, left closes or goes up; Enter selects, Space chooses. */
  const onKey = (e: KeyboardEvent<HTMLUListElement>) => {
    const items = Array.from(tree.current?.querySelectorAll<HTMLLIElement>("li[role=treeitem][data-id]") ?? []);
    const here = (document.activeElement as HTMLElement | null)?.closest<HTMLLIElement>("li[role=treeitem][data-id]");
    const i = here ? items.indexOf(here) : -1;
    const go = (to: number) => {
      const t = items[Math.max(0, Math.min(items.length - 1, to))];
      if (!t) return;
      items.forEach((x) => (x.tabIndex = -1));
      t.tabIndex = 0;
      t.focus();
    };
    const id = here?.dataset.id ?? "";
    switch (e.key) {
      case "ArrowDown":
        go(i + 1);
        break;
      case "ArrowUp":
        go(i - 1);
        break;
      case "Home":
        go(0);
        break;
      case "End":
        go(items.length - 1);
        break;
      case "ArrowRight":
        if (here?.getAttribute("aria-expanded") === "false") here.querySelector<HTMLButtonElement>(".outline-twisty")?.click();
        else if (here?.getAttribute("aria-expanded") === "true") go(i + 1);
        break;
      case "ArrowLeft":
        if (here?.getAttribute("aria-expanded") === "true") here.querySelector<HTMLButtonElement>(".outline-twisty")?.click();
        else go(items.indexOf(here?.parentElement?.closest<HTMLLIElement>("li[role=treeitem][data-id]") as HTMLLIElement));
        break;
      case "Enter":
        if (id) props.onSelect({ type: "node", id });
        break;
      case " ":
        if (id && graph.nodes.some((n) => n.id === id)) props.onChosen(toggle(chosen, id));
        break;
      default:
        return;
    }
    e.preventDefault();
  };

  return (
    <nav className="outline-panel" aria-label="Outline">
      <input
        type="search"
        placeholder="Find a step"
        aria-label="Find a step"
        value={search}
        onChange={(e) => setSearch(e.target.value)}
      />
      <ul role="tree" aria-label={props.processName} ref={tree} onKeyDown={onKey}>
        {rows("", 0)}
      </ul>
      {shown && shown.size === 0 && <p className="muted small">Nothing matches.</p>}
    </nav>
  );
}

function kindLabel(kind: string): string {
  return kind.replace(/^(bpmn|vsm):/, "").replace(/([a-z])([A-Z])/g, "$1 $2").toLowerCase();
}

/** What a call activity calls, loaded when opened; a process already above it is not opened again. */
function Called({ name, projectId, depth, seen }: { name: string; projectId: string | null; depth: number; seen: string[] }) {
  const list = useQuery({ queryKey: ["processes", "process", projectId], queryFn: () => api.processes("process", projectId) });
  const target = list.data?.find((p) => p.name === name);
  const process = useQuery({ queryKey: ["process", target?.id], queryFn: () => api.process(target!.id), enabled: !!target });
  if (seen.includes(name)) {
    return (
      <li role="treeitem" aria-level={depth + 1} className="outline-row muted small">
        <span className="outline-line" style={{ paddingLeft: 6 + depth * 14 }}>
          ↻ {name} calls itself here: not opened again
        </span>
      </li>
    );
  }
  if (list.isSuccess && !target) {
    return (
      <li role="treeitem" aria-level={depth + 1} className="outline-row muted small">
        <span className="outline-line" style={{ paddingLeft: 6 + depth * 14 }}>
          No process named {name} in this project
        </span>
      </li>
    );
  }
  if (!process.data) {
    return (
      <li role="treeitem" aria-level={depth + 1} className="outline-row muted small">
        <span className="outline-line" style={{ paddingLeft: 6 + depth * 14 }}>
          Loading {name}…
        </span>
      </li>
    );
  }
  const g = process.data.graph;
  const top = g.nodes.filter((n) => !n.parent && !n.attached_to && n.kind !== "bpmn:lane");
  return (
    <li role="treeitem" aria-level={depth + 1} aria-expanded className="outline-row called">
      <span className="outline-line" style={{ paddingLeft: 6 + depth * 14 }}>
        <Link to={`/processes/${process.data.id}`}>{process.data.name}</Link>
        <span className="muted small"> called process, v{process.data.version}</span>
      </span>
      <ul role="group">
        {top.map((n) => {
          const calls = n.kind === "bpmn:callActivity" ? String(n.data?.called_process ?? "").trim() : "";
          return (
            <li key={n.id} role="treeitem" aria-level={depth + 2} className="outline-row">
              <span className="outline-line" style={{ paddingLeft: 6 + (depth + 1) * 14 }}>
                <span className="outline-name">{n.name || n.id}</span>
                <span className="muted small"> {kindLabel(n.kind)}</span>
              </span>
              {calls && (
                <ul role="group">
                  <Called name={calls} projectId={projectId} depth={depth + 2} seen={[...seen, name]} />
                </ul>
              )}
            </li>
          );
        })}
      </ul>
    </li>
  );
}
