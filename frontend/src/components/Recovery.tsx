// What a person sees and does about work whose outcome is in doubt: a protected command that may
// have had its effect, or an external request whose responder is gone. Only the actions the server
// allows are offered, each one needs a reason and evidence, and every decision is kept on record.
import { useState } from "react";
import { useMutation, useQuery } from "@tanstack/react-query";
import {
  api,
  type Evidence,
  type ExternalRequest,
  type Job,
  type JobAttempt,
  type Recovery,
  type RecoveryAction,
  type ReconcileBody,
} from "../api";
import { ErrorBox, Icon, ago, dateTime } from "../util";

const ACTION_TEXT: Record<RecoveryAction, { label: string; hint: string }> = {
  confirm: {
    label: "Confirm what it did",
    hint: "Records the result the work did produce, from what you found, without running anything; the item moves on with it.",
  },
  retry: {
    label: "Run it once more",
    hint: "Only when the earlier run is known to have ended, or is fenced off so it cannot have an effect any more. It runs again under the same operation id.",
  },
  block: {
    label: "Block",
    hint: "Leaves it as it is, with your reason on record, until someone knows more.",
  },
};

type EvidenceRow = { role: string; source: "document" | "locator"; document_id: string; locator: string; sha256: string };

const emptyRow = (): EvidenceRow => ({ role: "", source: "document", document_id: "", locator: "", sha256: "" });

/** The form to settle work in doubt. */
export function ReconcileForm(props: {
  itemId: string;
  operationId: string;
  actions: RecoveryAction[];
  actor: string;
  /** The outcomes its contract allows, for the confirm template. */
  outcomes: string[];
  submit: (body: ReconcileBody) => Promise<unknown>;
  onDone: () => void;
}) {
  const [action, setAction] = useState<RecoveryAction>(props.actions[0]);
  const [actor, setActor] = useState(props.actor);
  const [reason, setReason] = useState("");
  const [rows, setRows] = useState<EvidenceRow[]>([emptyRow()]);
  const [priorFinished, setPriorFinished] = useState(false);
  const [result, setResult] = useState(() =>
    JSON.stringify(
      { tracegate_result: 1, operation_id: props.operationId, outcome: props.outcomes[0] ?? "", data: {}, evidence: [] },
      null,
      2,
    ),
  );
  const docs = useQuery({ queryKey: ["documents", props.itemId], queryFn: () => api.documents({ item_id: props.itemId }) });
  const files = (docs.data ?? []).filter((d) => d.kind === "file");
  const send = useMutation({
    mutationFn: () => {
      const evidence: Evidence[] = rows
        .filter((r) => r.role.trim())
        .map((r) =>
          r.source === "document"
            ? { role: r.role.trim(), document_id: r.document_id }
            : { role: r.role.trim(), locator: r.locator.trim(), sha256: r.sha256.trim() },
        );
      const body: ReconcileBody = { operation_id: props.operationId, action, actor: actor.trim(), reason: reason.trim(), evidence };
      if (action === "confirm") {
        try {
          body.result = JSON.parse(result) as Record<string, unknown>;
        } catch (e) {
          return Promise.reject(new Error(`The result is not valid JSON: ${(e as Error).message}`));
        }
      }
      if (action === "retry") body.prior_finished = priorFinished;
      return props.submit(body);
    },
    onSuccess: props.onDone,
  });
  const needsEvidence = action !== "block";
  const hasEvidence = rows.some((r) => r.role.trim() && (r.source === "document" ? r.document_id : r.locator.trim() && r.sha256.trim()));
  const ready = actor.trim() && reason.trim() && (!needsEvidence || hasEvidence) && (action !== "retry" || priorFinished);

  return (
    <div className="reconcile">
      <div className="reconcile-actions" role="radiogroup" aria-label="Decision">
        {props.actions.map((a) => (
          <label key={a} className="check" title={ACTION_TEXT[a].hint}>
            <input type="radio" name={`act-${props.operationId}`} checked={action === a} onChange={() => setAction(a)} />
            {ACTION_TEXT[a].label}
          </label>
        ))}
      </div>
      <p className="muted small">{ACTION_TEXT[action].hint}</p>
      <label className="field">
        <span>Who decides</span>
        <input value={actor} onChange={(e) => setActor(e.target.value)} placeholder="Your name" />
      </label>
      <label className="field">
        <span>Why</span>
        <textarea rows={2} value={reason} onChange={(e) => setReason(e.target.value)} placeholder="What you checked, and what it showed" />
      </label>
      <div className="field">
        <span>
          Evidence{needsEvidence ? "" : " (optional)"}{" "}
          <small className="muted" title="A document attached to this item (its SHA-256 is checked), or a locator like s3://… or https://… with the SHA-256 of what it points at (only its form is checked).">
            ⓘ
          </small>
        </span>
        {rows.map((r, i) => {
          const set = (change: Partial<EvidenceRow>) => setRows(rows.map((x, j) => (j === i ? { ...x, ...change } : x)));
          return (
            <div key={i} className="evidence-row">
              <input className="mono" value={r.role} placeholder="role, e.g. ledger" onChange={(e) => set({ role: e.target.value })} aria-label="Role" />
              <select value={r.source} onChange={(e) => set({ source: e.target.value as EvidenceRow["source"] })} aria-label="Kind of evidence">
                <option value="document">a document of the item</option>
                <option value="locator">kept elsewhere</option>
              </select>
              {r.source === "document" ? (
                <select value={r.document_id} onChange={(e) => set({ document_id: e.target.value })} aria-label="Document">
                  <option value="">{files.length ? "pick a document…" : "attach one to the item first"}</option>
                  {files.map((d) => (
                    <option key={d.id} value={d.id}>
                      {d.name} · {ago(d.created_at)}
                    </option>
                  ))}
                </select>
              ) : (
                <>
                  <input className="mono" value={r.locator} placeholder="s3://bucket/key" onChange={(e) => set({ locator: e.target.value })} aria-label="Locator" />
                  <input className="mono" value={r.sha256} placeholder="SHA-256 (64 hex)" onChange={(e) => set({ sha256: e.target.value })} aria-label="SHA-256" />
                </>
              )}
            </div>
          );
        })}
        <button className="btn small ghost" onClick={() => setRows([...rows, emptyRow()])}>
          Add evidence
        </button>
      </div>
      {action === "confirm" && (
        <label className="field">
          <span>The result it produced</span>
          <textarea className="mono" rows={7} value={result} spellCheck={false} onChange={(e) => setResult(e.target.value)} />
          <small className="muted">
            A result envelope, checked against the contract: one of {props.outcomes.map((o) => `'${o}'`).join(", ") || "its outcomes"}, with the evidence that
            outcome needs (it may cite any document of the item).
          </small>
        </label>
      )}
      {action === "retry" && (
        <label className="check-field">
          <input type="checkbox" checked={priorFinished} onChange={(e) => setPriorFinished(e.target.checked)} />
          <span>The earlier run is known to have ended, or is fenced off: it cannot have an effect any more.</span>
        </label>
      )}
      <div className="action-buttons">
        <button className="btn primary small" disabled={!ready || send.isPending} onClick={() => send.mutate()}>
          <Icon name="check" size={13} /> Record the decision
        </button>
      </div>
      <ErrorBox error={send.error} />
    </div>
  );
}

function RecoveryList({ recoveries }: { recoveries: Recovery[] }) {
  if (!recoveries.length) return null;
  return (
    <ul className="recoveries small">
      {recoveries.map((r, i) => (
        <li key={i}>
          <strong>{r.action}</strong> by {r.actor} <span className="muted">{dateTime(r.at)}</span>: {r.reason}
          {r.evidence.length > 0 && <span className="muted"> · evidence: {r.evidence.map((e) => e.role).join(", ")}</span>}
        </li>
      ))}
    </ul>
  );
}

function AttemptList({ attempts }: { attempts: JobAttempt[] }) {
  if (!attempts.length) return null;
  return (
    <table className="attempts small">
      <thead>
        <tr>
          <th title="Attempts of the same operation: a retry is a new attempt with a new attempt id.">#</th>
          <th>Worker</th>
          <th title="running, completed, failed, lost (its worker stopped reporting), withdrawn (taken away) or uncertain (it may have had its effect)">Status</th>
          <th>Exit</th>
          <th>Outcome</th>
          <th>Started</th>
        </tr>
      </thead>
      <tbody>
        {attempts.map((a) => (
          <tr key={a.attempt_id} title={a.diagnostic || undefined}>
            <td>{a.attempt}</td>
            <td>{a.worker}</td>
            <td className={a.status === "uncertain" || a.status === "lost" ? "danger" : ""}>{a.status}</td>
            <td>{a.exit_code ?? "–"}</td>
            <td>{a.outcome ?? "–"}</td>
            <td>{ago(a.started_at)}</td>
          </tr>
        ))}
      </tbody>
    </table>
  );
}

/** A command's attempts and, for protected work in doubt, what a person can decide. */
export function JobRecovery({ job, itemId, actor, onDone }: { job: Job; itemId: string; actor: string; onDone: () => void }) {
  const [open, setOpen] = useState(job.recovery === "unresolved" || job.recovery === "blocked");
  const detail = useQuery({ queryKey: ["job", job.id, job.status, job.recovery], queryFn: () => api.job(job.id), enabled: open });
  const contract = job.spec.result;
  const doubt = job.recovery === "unresolved" || job.recovery === "blocked";
  if (!contract && !job.spec.protected && job.attempt <= 1 && !doubt) return null;
  return (
    <div className={`recovery ${doubt ? "in-doubt" : ""}`}>
      {doubt && (
        <p className="small">
          <Icon name="warn" size={13} />{" "}
          <strong>{job.recovery === "blocked" ? "Blocked." : "In doubt: it may have had its effect."}</strong> {job.recovery_reason} Nothing runs it again by
          itself.
        </p>
      )}
      <button className="link small" onClick={() => setOpen((o) => !o)}>
        {open ? "Hide" : "Show"} attempts{doubt ? " and decisions" : ""}
      </button>
      {open && detail.data && (
        <>
          <p className="muted small" title="The same for every attempt and retry: the command gets it as $TG_OPERATION_ID, for the outside system to deduplicate.">
            Operation <code>{job.operation_id}</code>
            {job.fingerprint ? (
              <>
                {" · inputs "}
                <code title={job.fingerprint}>{job.fingerprint.slice(0, 12)}</code>
              </>
            ) : null}
            {job.outcome ? ` · outcome ${job.outcome}` : ""}
          </p>
          <AttemptList attempts={detail.data.attempts} />
          <RecoveryList recoveries={detail.data.recoveries} />
          {detail.data.recovery_actions.length > 0 && (
            <ReconcileForm
              itemId={itemId}
              operationId={job.operation_id}
              actions={detail.data.recovery_actions}
              actor={actor}
              outcomes={Object.keys(contract?.outcomes ?? {})}
              submit={(body) => api.jobReconcile(job.id, body)}
              onDone={onDone}
            />
          )}
        </>
      )}
      <ErrorBox error={detail.error} />
    </div>
  );
}

const REQUEST_TEXT: Record<ExternalRequest["status"], string> = {
  pending: "Waits for a responder to take the request",
  claimed: "Taken, but the responder has not said which run it started",
  running: "Running outside",
  completed: "Answered",
  withdrawn: "Withdrawn before anyone took it",
  cancel_requested: "Cancellation asked; waits for the responder to confirm the run outside stopped",
  cancelled: "Cancelled outside",
};

/** The request of an external action: where it stands, and what a person can do about it. */
export function RequestPanel({ request, itemId, actor, onDone }: { request: ExternalRequest; itemId: string; actor: string; onDone: () => void }) {
  const [open, setOpen] = useState(false);
  const [cancelling, setCancelling] = useState(false);
  const [reason, setReason] = useState("");
  const detail = useQuery({
    queryKey: ["external", request.id, request.status, request.recovery],
    queryFn: () => api.externalRequest(request.id),
    enabled: open,
  });
  const cancel = useMutation({ mutationFn: () => api.externalCancel(request.id, actor || "someone", reason.trim()), onSuccess: onDone });
  const live = request.status === "pending" || request.status === "claimed" || request.status === "running";
  return (
    <div className={`recovery request ${request.recovery === "blocked" ? "in-doubt" : ""}`}>
      <p className="small">
        <Icon name="external" size={13} /> {REQUEST_TEXT[request.status]}
        {request.owner && request.status !== "pending" ? ` (${request.owner}` : ""}
        {request.owner && request.status !== "pending" && request.claimed_at ? `, ${ago(request.claimed_at)})` : request.owner && request.status !== "pending" ? ")" : ""}
        {request.external_run_id ? (
          <>
            {" · run "}
            <code>{request.external_run_id}</code>
          </>
        ) : null}
        . <span className="muted">No worker is held, and there is no time limit unless a timer boundary event sets one.</span>
      </p>
      {request.status === "claimed" && (
        <p className="muted small">
          If the responder is gone, it may or may not have started something outside: look the operation up there before deciding.
        </p>
      )}
      <button className="link small" onClick={() => setOpen((o) => !o)}>
        {open ? "Hide" : "Show"} the request
      </button>
      {open && detail.data && (
        <>
          <p className="muted small" title="The responder sends it with what it starts outside, as its idempotency key.">
            Operation <code>{detail.data.operation_id}</code> · type <code>{detail.data.type}</code> · pool <code>{detail.data.pool}</code>
          </p>
          <pre className="mono small">{JSON.stringify(detail.data.input ?? {}, null, 2)}</pre>
          {detail.data.diagnostic && <p className="small danger">{detail.data.diagnostic}</p>}
          {detail.data.late_result && <p className="muted small">A result came in after the state stopped waiting: kept on record, not used.</p>}
          <RecoveryList recoveries={detail.data.recoveries} />
          {detail.data.recovery_actions.length > 0 && (
            <ReconcileForm
              itemId={itemId}
              operationId={detail.data.operation_id}
              actions={detail.data.recovery_actions}
              actor={actor}
              outcomes={Object.keys(detail.data.contract?.outcomes ?? {})}
              submit={(body) => api.externalReconcile(request.id, body)}
              onDone={onDone}
            />
          )}
        </>
      )}
      {live &&
        (cancelling ? (
          <div className="action-buttons">
            <input className="note-input" value={reason} onChange={(e) => setReason(e.target.value)} placeholder="Why (required)" aria-label="Why cancel" />
            <button className="btn small danger" disabled={!reason.trim() || cancel.isPending} onClick={() => cancel.mutate()}>
              Cancel the request
            </button>
          </div>
        ) : (
          <button className="btn small" onClick={() => setCancelling(true)} title="Stop waiting. A taken request asks its responder to stop the run outside; the state stays open for a person to close.">
            <Icon name="stop" size={13} /> Cancel…
          </button>
        ))}
      <ErrorBox error={detail.error ?? cancel.error} />
    </div>
  );
}
