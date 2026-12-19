import { useEffect, useState } from "react";

/** One entry of the audit log: a change made through the API, MCP or the GUI. */
export interface AuditEntry {
  id: number;
  at: string;
  op: string;
  source: string;
  actor: string;
  item_id?: string | null;
  detail?: unknown;
}

/** A page of entries, newest first; `next` reads on to older ones (null: there are none). */
export interface AuditPage {
  entries: AuditEntry[];
  next: unknown;
}

/**
 * The audit log of a process, newest first, a page at a time, from wherever it comes: the desktop's
 * API or a published revision. Props only: `load(null)` gives the newest page, `load(next)` the one after.
 */
export function AuditLog({ total, load, label = "Audit log" }: { total: number | null; load: (cursor: unknown) => Promise<AuditPage>; label?: string }) {
  const [entries, setEntries] = useState<AuditEntry[]>([]);
  const [next, setNext] = useState<unknown>(null);
  const [done, setDone] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const more = async (cursor: unknown, reset: boolean) => {
    setBusy(true);
    try {
      const page = await load(cursor);
      setEntries((e) => (reset ? page.entries : [...e, ...page.entries]));
      setNext(page.next);
      setDone(page.next === null || page.next === undefined);
      setError(null);
    } catch (e) {
      setError(e instanceof Error ? e.message : String(e));
    } finally {
      setBusy(false);
    }
  };
  useEffect(() => {
    void more(null, true);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [load]);
  const text = (v: unknown) => (v === null || v === undefined ? "" : typeof v === "object" ? JSON.stringify(v) : String(v));
  return (
    <section className="audit-log" aria-label={label}>
      <h3>
        {label} <span className="muted">({entries.length} of {total ?? entries.length} shown, newest first)</span>
      </h3>
      {error && <p className="error">{error}</p>}
      {entries.length === 0 && !busy ? (
        <p className="muted">No changes recorded.</p>
      ) : (
        <table className="table" aria-label={`${label} entries`}>
          <thead>
            <tr>
              <th>#</th>
              <th>When</th>
              <th>Change</th>
              <th>By</th>
              <th>Through</th>
              <th>Detail</th>
            </tr>
          </thead>
          <tbody>
            {entries.map((e) => (
              <tr key={e.id}>
                <td>{e.id}</td>
                <td>{new Date(e.at).toLocaleString()}</td>
                <td>{e.op}</td>
                <td>{e.actor}</td>
                <td>{e.source}</td>
                <td className="audit-detail">{text(e.detail)}</td>
              </tr>
            ))}
          </tbody>
        </table>
      )}
      {!done && (
        <button className="btn" disabled={busy} onClick={() => void more(next, false)}>
          {busy ? "Loading…" : "Older entries"}
        </button>
      )}
    </section>
  );
}
