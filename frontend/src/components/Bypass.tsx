import { useState } from "react";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { api, type Bypass, type BypassOptions, type ItemView } from "../api";
import { ErrorBox, Icon, ago } from "../util";

const STATE: Record<Bypass["state"], string> = {
  requested: "asked for: to be confirmed",
  confirmed: "confirmed: to be approved",
  approved: "approved",
  refused: "refused",
  withdrawn: "withdrawn",
};

/** Letting a run past a mandatory step that holds it back, in three steps: asked for with a
 *  reason, confirmed by typing the step's name, approved (by the same person in a separate step,
 *  or by another person with a role, as the project says). Never shown as accepted. */
export function BypassPanel(props: { item: ItemView; actor: string; onDone: () => void }) {
  const { item, actor } = props;
  const client = useQueryClient();
  const options = useQuery({ queryKey: ["bypass", item.id, item.updated_at], queryFn: () => api.bypassOptions(item.id) });
  const done = () => {
    void client.invalidateQueries({ queryKey: ["bypass", item.id] });
    props.onDone();
  };
  const o = options.data;
  if (!o) return null;
  const allowed = o.holding.filter((h) => h.allowed && !h.open_request);
  const open = o.requests.filter((r) => r.state === "requested" || r.state === "confirmed");
  const past = o.requests.filter((r) => r.state !== "requested" && r.state !== "confirmed");
  if (allowed.length === 0 && o.requests.length === 0) return null;
  return (
    <section className="bypass" aria-label="Bypass">
      <h4>
        <Icon name="warn" size={13} /> Bypass
      </h4>
      {allowed.map((h) => (
        <Ask key={`${h.node_id}/${h.kind}`} itemId={item.id} step={h} options={o} actor={actor} onDone={done} />
      ))}
      {open.map((b) => (
        <Pending key={b.id} bypass={b} actor={actor} onDone={done} />
      ))}
      {past.length > 0 && (
        <ol className="bypass-history">
          {past.map((b) => (
            <li key={b.id}>
              <strong>{b.node_name}</strong>
              {b.kind === "progress" && " (its loop's check)"} <span className={`gate-state bypass-${b.state}`}>{STATE[b.state]}</span>
              <span className="muted small">
                {" "}
                by {b.decided_by || "?"}
                {b.decided_touch ? " (with a key)" : ""} {b.decided_at && ago(b.decided_at)}
                {b.confirmed_by ? ` · confirmed by ${b.confirmed_by}${b.confirmed_touch ? " (with a key)" : ""}` : ""}
                {b.state === "approved" && !b.decided_touch ? " · no key was asked for: names as typed" : ""} · asked by {b.requested_by || "someone"}
                {b.requested_via === "mcp" || b.requested_via === "chat" ? " (an agent)" : ""}: {b.reason}
                {b.note && ` · ${b.note}`}
              </span>
            </li>
          ))}
        </ol>
      )}
    </section>
  );
}

/** Who could approve a request this person makes, or why no one here can. */
function cannotApprove(options: BypassOptions, actor: string): string | null {
  if (options.approval.rule !== "another_person") return null;
  const me = actor.trim().toLowerCase();
  const others = (options.approval.approvers ?? []).filter((a) => a.trim().toLowerCase() !== me);
  return others.length === 0
    ? "This project wants another person to approve a bypass, and this desktop names no one else with the owner or approver role: it cannot be approved here. Name the people who approve on the Bypass page first."
    : null;
}

function Ask(props: { itemId: string; step: BypassOptions["holding"][number]; options: BypassOptions; actor: string; onDone: () => void }) {
  const { step, options, actor } = props;
  const [asking, setAsking] = useState(false);
  const [reason, setReason] = useState("");
  const request = useMutation({
    mutationFn: () => api.bypassRequest(props.itemId, step.node_id, step.kind, reason.trim(), actor || undefined),
    onSuccess: () => {
      setAsking(false);
      setReason("");
      props.onDone();
    },
  });
  const cannot = cannotApprove(options, actor);
  return (
    <div className="bypass-step">
      <p>
        <strong>{step.node_name}</strong> holds the run back{step.kind === "progress" ? " (its loop's check)" : ""}:{" "}
        <span className="muted">{step.why}</span>
      </p>
      {!asking && (
        <button className="btn small" onClick={() => setAsking(true)} disabled={!!cannot} title={cannot ?? step.setting}>
          Bypass…
        </button>
      )}
      {cannot && <p className="muted small">{cannot}</p>}
      {asking && !cannot && (
        <form
          onSubmit={(e) => {
            e.preventDefault();
            request.mutate();
          }}
        >
          <label>
            Why should the run go on without the proof of '{step.node_name}'? It stays marked as bypassed, never accepted.
            <textarea value={reason} onChange={(e) => setReason(e.target.value)} maxLength={2000} rows={2} autoFocus />
          </label>
          <button className="btn primary small" disabled={!reason.trim() || request.isPending}>
            Ask for the bypass
          </button>
          <button type="button" className="btn small" onClick={() => setAsking(false)}>
            Cancel
          </button>
          <ErrorBox error={request.error} />
        </form>
      )}
    </div>
  );
}

function Pending(props: { bypass: Bypass; actor: string; onDone: () => void }) {
  const { bypass: b, actor } = props;
  const [typed, setTyped] = useState("");
  const [note, setNote] = useState("");
  const confirm = useMutation({ mutationFn: () => api.bypassConfirm(b.id, typed, actor), onSuccess: props.onDone });
  const approve = useMutation({ mutationFn: () => api.bypassApprove(b.id, actor, note.trim() || undefined), onSuccess: props.onDone });
  const refuse = useMutation({ mutationFn: () => api.bypassRefuse(b.id, actor, note.trim() || undefined), onSuccess: props.onDone });
  const withdraw = useMutation({ mutationFn: () => api.bypassWithdraw(b.id, actor), onSuccess: props.onDone });
  const me = actor.trim().toLowerCase();
  const sameAsConfirmer = (b.confirmed_by ?? "").trim().toLowerCase() === me;
  const sameAsRequester = b.requested_by.trim().toLowerCase() === me;
  return (
    <div className="bypass-pending" data-bypass={b.id}>
      <p>
        <strong>{b.node_name}</strong>
        {b.kind === "progress" && " (its loop's check)"} <span className={`gate-state bypass-${b.state}`}>{STATE[b.state]}</span>
        <span className="muted small">
          {" "}
          asked by {b.requested_by || "someone"}
          {b.requested_via === "mcp" || b.requested_via === "chat" ? " (an agent)" : ""} {ago(b.requested_at)}: {b.reason}
        </span>
      </p>
      {!actor.trim() && <p className="muted small">Give your name (at the top) to confirm, approve or refuse.</p>}
      {b.state === "requested" && actor.trim() && (
        <form
          onSubmit={(e) => {
            e.preventDefault();
            confirm.mutate();
          }}
        >
          <label>
            To confirm, type the step's name: <strong className="typed-name">{b.node_name}</strong>
            <input value={typed} onChange={(e) => setTyped(e.target.value)} aria-label="Step name" autoComplete="off" />
          </label>
          <button className="btn danger small" disabled={typed !== b.node_name || confirm.isPending}>
            I understand, confirm the bypass
          </button>
          <ErrorBox error={confirm.error} />
        </form>
      )}
      {b.state === "confirmed" && actor.trim() && (
        <div className="bypass-approve">
          {b.approval === "same_person" ? (
            <p className="muted small">
              {sameAsConfirmer
                ? "Last step: approve it yourself. The run goes on past the step, marked as bypassed."
                : `${b.confirmed_by} confirmed it: they approve it.`}
            </p>
          ) : (
            <p className="muted small">
              {sameAsConfirmer || sameAsRequester
                ? "Waiting for another person with the owner or approver role to approve it."
                : "Another person with the owner or approver role approves it: you, if you hold one."}
            </p>
          )}
          <input value={note} onChange={(e) => setNote(e.target.value)} placeholder="A note (optional)" aria-label="Note" maxLength={2000} />
          {(b.approval === "same_person" ? sameAsConfirmer : !(sameAsConfirmer || sameAsRequester)) && (
            <button className="btn danger small" onClick={() => approve.mutate()} disabled={approve.isPending}>
              Approve the bypass
            </button>
          )}
          <ErrorBox error={approve.error} />
        </div>
      )}
      {actor.trim() && (
        <p>
          <button className="btn small" onClick={() => refuse.mutate()} disabled={refuse.isPending}>
            Refuse
          </button>{" "}
          <button className="btn small" onClick={() => withdraw.mutate()} disabled={withdraw.isPending}>
            Withdraw
          </button>
        </p>
      )}
      <ErrorBox error={refuse.error ?? withdraw.error} />
    </div>
  );
}
