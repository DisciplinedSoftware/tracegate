import { useState } from "react";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { api, type ResourceHold } from "../api";
import { ErrorBox, Icon, ago, useActor } from "../util";

/** Resource locks and capacity across the whole workspace: who holds what, what waits and why, in
 *  which order, and the limits. A lock whose work is in doubt is released only on a person's word. */
export function ResourcesPanel() {
  const qc = useQueryClient();
  const [actor] = useActor();
  const status = useQuery({ queryKey: ["resources"], queryFn: () => api.resourceStatus(), refetchInterval: 5_000 });
  const [releasing, setReleasing] = useState<ResourceHold | null>(null);
  const [reason, setReason] = useState("");
  const [pool, setPool] = useState({ name: "", slots: "" });
  const refresh = () => void qc.invalidateQueries({ queryKey: ["resources"] });
  const release = useMutation({
    mutationFn: (h: ResourceHold) => api.holdRelease(h.id, reason.trim(), actor || undefined),
    onSuccess: () => {
      setReleasing(null);
      setReason("");
      refresh();
    },
  });
  const setLimit = useMutation({
    mutationFn: () => api.capacitySet(pool.name.trim(), Number(pool.slots)),
    onSuccess: () => {
      setPool({ name: "", slots: "" });
      refresh();
    },
  });
  const s = status.data;
  if (!s) return null;
  const quiet = s.holds.length === 0 && s.waiting.length === 0 && s.capacity.length === 0;
  return (
    <section className="resources-panel" aria-label="Resources">
      <h2>
        Resources <span className="muted small">locks and capacity shared by all projects</span>
      </h2>
      {quiet && <p className="small muted">Nothing holds or waits for a resource. Commands and external actions declare what they need with resources and capacity.</p>}
      {s.capacity.length > 0 && (
        <p className="small">
          {s.capacity.map((c) => (
            <span key={c.name} className={`capacity ${c.in_use > c.slots ? "over" : ""}`}>
              {c.name}: {c.in_use} of {c.slots} in use
            </span>
          ))}
        </p>
      )}
      {s.holds.length > 0 && (
        <table className="small">
          <thead>
            <tr>
              <th>Held</th>
              <th>By</th>
              <th>Since</th>
              <th />
            </tr>
          </thead>
          <tbody>
            {s.holds.map((h) => (
              <tr key={h.id} className={h.in_doubt ? "in-doubt" : ""}>
                <td className="mono">
                  {h.key} <span className="muted">({h.mode === "slots" ? `${h.amount} slot${h.amount === 1 ? "" : "s"}` : h.mode})</span>
                </td>
                <td>
                  {h.node_name} of {h.item_name}
                  {h.holder_kind === "request" && <span className="muted"> (external)</span>}
                  {h.in_doubt && (
                    <div className="hint danger">
                      <Icon name="warn" size={12} /> In doubt: {h.in_doubt}
                    </div>
                  )}
                </td>
                <td>{ago(h.since)}</td>
                <td>
                  {h.in_doubt && (
                    <button className="btn small" onClick={() => setReleasing(h)}>
                      Release
                    </button>
                  )}
                </td>
              </tr>
            ))}
          </tbody>
        </table>
      )}
      {releasing && (
        <form
          className="release-hold"
          onSubmit={(e) => {
            e.preventDefault();
            release.mutate(releasing);
          }}
        >
          <label className="small">
            What did you check, so that nothing still uses {releasing.key}?
            <input value={reason} onChange={(e) => setReason(e.target.value)} autoFocus />
          </label>
          <button className="btn small danger" disabled={!reason.trim() || release.isPending}>
            Release the lock
          </button>
          <button type="button" className="btn small" onClick={() => setReleasing(null)}>
            Cancel
          </button>
        </form>
      )}
      {s.waiting.length > 0 && (
        <ul className="waiting small">
          {s.waiting.map((w) => (
            <li key={w.id}>
              <strong>
                #{w.position} {w.node_name}
              </strong>{" "}
              of {w.item_name}
              {w.kind === "request" && <span className="muted"> (external)</span>}: {w.waits_for.join("; ")}
            </li>
          ))}
        </ul>
      )}
      <form
        className="capacity-form small"
        onSubmit={(e) => {
          e.preventDefault();
          setLimit.mutate();
        }}
      >
        <input aria-label="Capacity pool" placeholder="pool" value={pool.name} onChange={(e) => setPool({ ...pool, name: e.target.value })} />
        <input
          aria-label="Slots"
          placeholder="slots"
          type="number"
          min={0}
          value={pool.slots}
          onChange={(e) => setPool({ ...pool, slots: e.target.value })}
        />
        <button className="btn small" disabled={!pool.name.trim() || pool.slots === "" || setLimit.isPending}>
          Set limit
        </button>
        <span className="muted">A lower limit holds back what comes next; nothing running is stopped.</span>
      </form>
      <ErrorBox error={release.error ?? setLimit.error} />
    </section>
  );
}
