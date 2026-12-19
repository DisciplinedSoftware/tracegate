import { useState } from "react";
import { useMutation } from "@tanstack/react-query";
import { api, type GateReport, type GateState, type ItemView } from "../api";
import { ErrorBox, Icon } from "../util";

const LABEL: Record<GateState, string> = {
  not_reached: "not reached",
  waiting: "waiting",
  running: "running",
  blocked: "blocked",
  accepted: "accepted",
  rejected: "rejected",
  stale: "stale",
  superseded: "superseded",
  cancelled: "cancelled",
  closed_without_result: "closed by hand",
  bypassed: "bypassed, not accepted",
};

/** States from which a person may ask for the action to run again on the current inputs. */
const REVALIDATE: GateState[] = ["stale", "rejected", "blocked", "closed_without_result", "bypassed"];

/** The obligations of an item in a strict process: where each stands, why it holds the item, and
 *  the explicit way to run a mandatory action again. Receipts are listed, the old ones included. */
export function MandatoryChecks(props: { item: ItemView; gates: GateReport; actor: string; onDone: (view: ItemView) => void }) {
  const { item, gates, actor, onDone } = props;
  const [asking, setAsking] = useState<string | null>(null);
  const [reason, setReason] = useState("");
  const [showReceipts, setShowReceipts] = useState(false);
  const revalidate = useMutation({
    mutationFn: (nodeId: string) => api.itemRevalidate(item.id, nodeId, reason.trim(), actor || undefined),
    onSuccess: (view) => {
      setAsking(null);
      setReason("");
      onDone(view);
    },
  });
  const open = item.status !== "completed";
  return (
    <section className="mandatory-checks" aria-label="Mandatory checks">
      <h4>
        <Icon name="check" size={13} /> Mandatory checks
      </h4>
      {(gates.unfinished ?? []).length > 0 && (
        <p className="held">
          <strong>Not completed</strong>: nothing is left open, but {(gates.unfinished ?? []).join("; ")}
        </p>
      )}
      {gates.held.map((h) => (
        <p key={h.visit_id} className="held">
          <strong>{h.node_name}</strong> is held: {h.why.join("; ")}
        </p>
      ))}
      <table>
        <tbody>
          {gates.gates.map((g) => (
            <tr key={g.node_id}>
              <td>
                {g.node_name}
                {g.requires.length > 0 && <span className="muted small"> requires {g.requires.join(", ")}</span>}
              </td>
              <td>
                <span className={`gate-state gate-${g.state}`}>{LABEL[g.state] ?? g.state}</span>
                {g.outcome && <span className="muted small"> {g.outcome}</span>}
              </td>
              <td className="muted small">{g.cause ?? (g.blocked ? g.blocked.join("; ") : "")}</td>
              <td>
                {open && g.mandatory && REVALIDATE.includes(g.state) && asking !== g.node_id && (
                  <button className="btn small" onClick={() => setAsking(g.node_id)}>
                    Run again
                  </button>
                )}
              </td>
            </tr>
          ))}
        </tbody>
      </table>
      {asking && (
        <form
          className="revalidate"
          onSubmit={(e) => {
            e.preventDefault();
            revalidate.mutate(asking);
          }}
        >
          <label>
            Why run '{gates.gates.find((g) => g.node_id === asking)?.node_name}' again?
            <input value={reason} onChange={(e) => setReason(e.target.value)} placeholder="e.g. the baseline was replaced" autoFocus />
          </label>
          <button className="btn primary small" disabled={!reason.trim() || revalidate.isPending}>
            Run again
          </button>
          <button type="button" className="btn small" onClick={() => setAsking(null)}>
            Cancel
          </button>
          <ErrorBox error={revalidate.error} />
        </form>
      )}
      {gates.receipts.length > 0 && (
        <button className="btn link small" onClick={() => setShowReceipts(!showReceipts)}>
          {showReceipts ? "Hide" : "Show"} {gates.receipts.length} receipt{gates.receipts.length === 1 ? "" : "s"}
        </button>
      )}
      {showReceipts && (
        <ol className="receipts">
          {gates.receipts.map((r) => (
            <li key={r.id}>
              <code>{r.node_id}</code> {r.outcome || "no outcome"} · <span className={`gate-state gate-${r.status}`}>{r.status}</span>
              {r.cause && <span className="muted small"> ({r.cause})</span>}
              <span className="muted small"> · fingerprint {r.fingerprint.slice(0, 12)}</span>
            </li>
          ))}
        </ol>
      )}
    </section>
  );
}
