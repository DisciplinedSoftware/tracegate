import { Fragment, useCallback, useEffect, useRef, useState, type ReactNode } from "react";

/**
 * The states an item went through, one scope at a time: a sub-process, a multi-instance action or a
 * loop opens to show its own states, loaded only when it is opened. Props only: no requests and no
 * actions of its own, so the desktop (live, from `item_trace`) and the read-only viewer (from the
 * published `trace:` records) show the same thing.
 */

export interface StepRow {
  id: string;
  node_id: string;
  node_name: string;
  status: string;
  entered_at: string;
  closed_at: string | null;
  outcome_label: string;
  /** How many states run inside this one. */
  inside: number;
  /** The item a call activity sent out, if any. */
  child_item: string | null;
}

/** Where the next page starts: an opaque cursor (a sequence number, a record id), or none. */
export type Cursor = string | number | null;

export interface StepPage {
  visits: StepRow[];
  next: Cursor;
  /** The page before this one, when there is one (its cursor: null is the start of the list). */
  previous?: { cursor: Cursor };
}

interface ScopeState {
  rows: StepRow[];
  next: Cursor;
  previous?: { cursor: Cursor };
  loading: boolean;
  error: string;
}

export function StepTree(props: {
  /** The table's accessible name. */
  label: string;
  /**
   * Loads one page of a scope (null: the top level), from the cursor (null: the start), or, with
   * `target`, the page that holds that state, wherever it is in the list.
   */
  load: (scopeId: string | null, cursor: Cursor, target?: string) => Promise<StepPage>;
  /** Changes when what was loaded may be stale: everything open is loaded again. */
  refresh?: unknown;
  when: (iso: string | null | undefined) => string;
  /** How to show the item a call activity sent out (a link, its name). */
  child?: (itemId: string) => ReactNode;
  /** The state to show as selected (a stable link points at it); its scopes are opened. */
  selected?: string | null;
  /** The scopes to open first: those around the selected state. */
  openFirst?: string[];
  /** A state was chosen; `path` is the states from the top level to it. */
  onSelect?: (row: StepRow, path: string[]) => void;
}) {
  const { load, when } = props;
  const [scopes, setScopes] = useState<Record<string, ScopeState>>({});
  const [open, setOpen] = useState<Set<string>>(() => new Set(props.openFirst ?? []));
  const key = (scope: string | null) => scope ?? "";
  const live = useRef(true);
  useEffect(() => () => void (live.current = false), []);

  // The state each scope on the way to the selected one has to show: its page is loaded first.
  const path = [...(props.openFirst ?? []), ...(props.selected ? [props.selected] : [])];
  const targetIn = (scope: string | null): string | undefined => {
    if (!props.selected) return undefined;
    const at = scope === null ? 0 : path.indexOf(scope) + 1;
    return at > 0 || scope === null ? path[at] : undefined;
  };

  /** `how`: replace what is shown, add the page after it, or put the page before it in front. */
  const fetchPage = useCallback(
    async (scope: string | null, cursor: Cursor, how: "replace" | "append" | "prepend", target?: string) => {
      const k = key(scope);
      setScopes((s) => ({ ...s, [k]: { ...(s[k] ?? { rows: [], next: null }), loading: true, error: "" } }));
      try {
        const page = await load(scope, cursor, target);
        if (!live.current) return;
        setScopes((s) => {
          const was = s[k] ?? { rows: [], next: null, loading: false, error: "" };
          const now: ScopeState =
            how === "append"
              ? { rows: [...was.rows, ...page.visits], next: page.next, previous: was.previous, loading: false, error: "" }
              : how === "prepend"
                ? { rows: [...page.visits, ...was.rows], next: was.next, previous: page.previous, loading: false, error: "" }
                : { rows: page.visits, next: page.next, previous: page.previous, loading: false, error: "" };
          return { ...s, [k]: now };
        });
      } catch (e) {
        if (!live.current) return;
        setScopes((s) => ({ ...s, [k]: { ...(s[k] ?? { rows: [], next: null }), loading: false, error: e instanceof Error ? e.message : String(e) } }));
      }
    },
    [load],
  );

  // The top level, and what is open, loaded again when told to: each at the page of the state to show.
  useEffect(() => {
    void fetchPage(null, null, "replace", targetIn(null));
    for (const scope of open) void fetchPage(scope, null, "replace", targetIn(scope));
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [fetchPage, props.refresh]);

  const toggle = (row: StepRow) => {
    const next = new Set(open);
    if (next.has(row.id)) next.delete(row.id);
    else {
      next.add(row.id);
      if (!scopes[row.id]) void fetchPage(row.id, null, "replace", targetIn(row.id));
    }
    setOpen(next);
  };

  const rows = (scope: string | null, depth: number, path: string[]): ReactNode => {
    const s = scopes[key(scope)];
    if (!s) return null;
    return (
      <>
        {s.previous && (
          <tr aria-level={depth + 1}>
            <td colSpan={5} style={{ paddingLeft: 8 + depth * 18 }} className="muted small">
              {s.loading ? (
                "Loading…"
              ) : (
                <button className="btn link" onClick={() => void fetchPage(scope, s.previous!.cursor, "prepend")}>
                  Show earlier{scope ? "" : " states"}
                </button>
              )}
            </td>
          </tr>
        )}
        {s.rows.map((v) => {
          const opens = v.inside > 0;
          const isOpen = open.has(v.id);
          return (
            <Fragment key={v.id}>
              <tr id={`visit-${v.id}`} aria-level={depth + 1} className={props.selected === v.id ? "selected" : undefined} aria-selected={props.selected === v.id || undefined}>
                <td style={{ paddingLeft: 8 + depth * 18 }}>
                  {opens ? (
                    <button
                      className="btn link twisty"
                      aria-expanded={isOpen}
                      aria-label={`${isOpen ? "Close" : "Open"} ${v.node_name} (${v.inside} inside)`}
                      onClick={() => toggle(v)}
                    >
                      {isOpen ? "▾" : "▸"}
                    </button>
                  ) : (
                    <span className="twisty" />
                  )}{" "}
                  {props.onSelect ? (
                    <button className="btn link" onClick={() => props.onSelect!(v, [...path, v.id])}>
                      {v.node_name}
                    </button>
                  ) : (
                    v.node_name
                  )}
                  {opens && <span className="muted small"> · {v.inside} inside</span>}
                  {v.child_item && props.child && <span className="small"> · {props.child(v.child_item)}</span>}
                </td>
                <td>{v.status}</td>
                <td>{when(v.entered_at)}</td>
                <td>{when(v.closed_at)}</td>
                <td>{v.outcome_label}</td>
              </tr>
              {opens && isOpen && rows(v.id, depth + 1, [...path, v.id])}
            </Fragment>
          );
        })}
        {(s.loading || s.error || s.next != null) && (
          <tr aria-level={depth + 1}>
            <td colSpan={5} style={{ paddingLeft: 8 + depth * 18 }} className="muted small">
              {s.loading ? (
                "Loading…"
              ) : s.error ? (
                <span role="alert">Could not load these states: {s.error}</span>
              ) : (
                <button className="btn link" onClick={() => void fetchPage(scope, s.next, "append")}>
                  Show more{scope ? "" : " states"}
                </button>
              )}
            </td>
          </tr>
        )}
      </>
    );
  };

  return (
    <table className="table step-tree" aria-label={props.label}>
      <thead>
        <tr>
          <th>State</th>
          <th>Status</th>
          <th>Entered</th>
          <th>Closed</th>
          <th>Outcome</th>
        </tr>
      </thead>
      <tbody>{rows(null, 0, [])}</tbody>
    </table>
  );
}
