import { useState } from "react";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { api, type ItemView, type ProgressLoop, type ProgressMark } from "../api";
import { ErrorBox, Icon, ago } from "../util";

const VERDICT: Record<string, string> = {
  progress: "progress",
  no_progress: "no progress",
  repeated: "unchanged",
  unmeasured: "not measured",
  finished: "finished",
  stop: "stopped",
};

const STOP: Record<string, string> = {
  repeated: "Its state does not change",
  no_progress: "Its measure does not improve",
  oscillation: "It goes round in circles",
  missing_measure: "Nothing to measure",
  exhausted: "Ceiling reached",
  no_eligible_work: "No eligible work, some unresolved",
};

function markText(m: ProgressMark): string {
  if (m.kind === "correction") return `Correction${m.actor ? ` by ${m.actor}` : ""}: ${m.detail}${m.ceiling ? ` (ceiling ${m.ceiling})` : ""}`;
  if (m.kind === "epoch") return m.detail;
  const measure = m.measure === null ? "no measure" : `measure ${m.measure}`;
  const left = m.unresolved === null ? "" : `, ${m.unresolved} unresolved`;
  const verdict = m.kind === "baseline" ? "baseline" : m.verdict === "stop" ? STOP[m.code] ?? m.code : VERDICT[m.verdict] ?? m.verdict;
  return `${measure}${left}: ${verdict}${m.detail && m.verdict === "stop" ? ` (${m.detail})` : ""}`;
}

/** The progress checks of the item's loops: runs against the ceiling, why one is paused, what each
 *  run measured, and the one way to let a paused loop go on: a correction with a reason. */
export function ProgressChecks(props: { item: ItemView; actor: string; onDone: () => void }) {
  const { item, actor, onDone } = props;
  const report = useQuery({ queryKey: ["progress", item.id, item.updated_at], queryFn: () => api.itemProgress(item.id) });
  const loops = report.data?.loops ?? [];
  if (loops.length === 0) return null;
  // In a strict process the Mandatory checks panel says why an end is held; otherwise it is said here.
  const gates = item.gates && !item.gates.strict ? item.gates : undefined;
  return (
    <section className="progress-checks" aria-label="Progress checks">
      <h4>
        <Icon name="check" size={13} /> Progress checks
      </h4>
      {gates?.held.map((h) => (
        <p key={h.visit_id} className="held small">
          <strong>{h.node_name}</strong> is held: {h.why.join("; ")}
        </p>
      ))}
      {(gates?.unfinished ?? []).length > 0 && (
        <p className="held small">
          <strong>Not completed</strong>: nothing is left open, but {(gates?.unfinished ?? []).join("; ")}
        </p>
      )}
      {loops.map((l) => (
        <LoopCard key={l.node_id} loop={l} item={item} actor={actor} onDone={onDone} />
      ))}
    </section>
  );
}

function LoopCard(props: { loop: ProgressLoop; item: ItemView; actor: string; onDone: () => void }) {
  const { loop, item, actor, onDone } = props;
  const qc = useQueryClient();
  const [reason, setReason] = useState("");
  const [ceiling, setCeiling] = useState("");
  const [history, setHistory] = useState(false);
  const resume = useMutation({
    mutationFn: () => api.progressResume(item.id, loop.node_id, reason.trim(), actor || undefined, ceiling ? Number(ceiling) : undefined),
    onSuccess: () => {
      setReason("");
      setCeiling("");
      void qc.invalidateQueries({ queryKey: ["progress", item.id] });
      onDone();
    },
  });
  if (loop.problem) {
    return (
      <p className="hint danger small">
        <strong>{loop.node_name}</strong>: its scope cannot be told: {loop.problem}
      </p>
    );
  }
  // Each run let through also leaves an entry mark, for the ceiling: not shown.
  const marks = (loop.marks ?? []).filter((m) => m.kind !== "entry");
  return (
    <div className={`loop-card ${loop.paused ? "paused" : ""}`}>
      <p className="small">
        <strong>{loop.node_name}</strong>: {loop.runs} of at most {loop.ceiling} runs
        <span className="muted"> · measures {loop.policy.measure} ({loop.policy.direction ?? "decrease"})</span>
      </p>
      {loop.paused && (
        <div className="paused-reason" role="status">
          <p className="small">
            <Icon name="warn" size={13} /> <strong>Paused: {STOP[loop.paused.code] ?? loop.paused.code}.</strong> {loop.paused.detail}.
          </p>
          <form
            className="resume small"
            onSubmit={(e) => {
              e.preventDefault();
              resume.mutate();
            }}
          >
            <label>
              What was corrected?
              <input value={reason} onChange={(e) => setReason(e.target.value)} />
            </label>
            {loop.paused.code === "exhausted" && (
              <label>
                New ceiling
                <input type="number" min={(loop.runs ?? 0) + 1} value={ceiling} onChange={(e) => setCeiling(e.target.value)} />
              </label>
            )}
            <button className="btn small" disabled={!reason.trim() || resume.isPending}>
              Resume after correction
            </button>
          </form>
          <p className="muted small">
            Checking again, retrying or closing the step by hand does not lift this pause
            {loop.policy.inputs?.length ? `; new values of ${loop.policy.inputs.join(", ")} start a new epoch and do` : ""}.
          </p>
          <ErrorBox error={resume.error} />
        </div>
      )}
      {marks.length > 0 && (
        <button className="btn small link" onClick={() => setHistory(!history)}>
          {history ? "Hide" : "Show"} what each run measured ({marks.length})
        </button>
      )}
      {history && (
        <ol className="marks small" reversed>
          {marks.map((m) => (
            <li key={m.seq} className={`mark ${m.kind} ${m.verdict}`}>
              <span className="muted">{ago(m.at)}</span> {markText(m)}
              {m.units && m.units.length > 0 && <span className="muted"> [{m.units.slice(0, 6).join(", ")}{m.units.length > 6 ? ", …" : ""}]</span>}
            </li>
          ))}
        </ol>
      )}
    </div>
  );
}
