import { useState } from "react";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { Link, useNavigate } from "react-router-dom";
import { api, type ItemView, type Pause, type Process, type Variables } from "../api";
import { ErrorBox, Icon, ItemPill, Modal, parseValue, useActor } from "../util";

/** What the controls need to know of a run: an item, from its page or from a list. */
export interface RunRef {
  id: string;
  name: string;
  status: string;
  paused?: Pause | null;
}

/** Pause, resume and stop: a person's hand on what runs by itself. They show only while the run
 * has something automated open (`automated`: a command, a timer, an answer awaited) or is paused:
 * a run that waits for a person has nothing to pause, and its step has its own buttons. Nothing
 * is shown for a run that ended. */
export function RunControls({ run, automated, onChanged, labels = true }: { run: RunRef; automated: boolean; onChanged?: (view: ItemView) => void; labels?: boolean }) {
  const client = useQueryClient();
  const [actor] = useActor();
  const who = actor || undefined;
  const done = (view: ItemView) => {
    client.setQueryData(["item", run.id], view);
    for (const key of ["items", "overview", "history", "timeline", "workers", "processes"]) void client.invalidateQueries({ queryKey: [key] });
    onChanged?.(view);
  };
  const start = useMutation({ mutationFn: () => api.itemStart(run.id), onSuccess: done });
  const pause = useMutation({ mutationFn: () => api.itemPause(run.id, who), onSuccess: done });
  const resume = useMutation({ mutationFn: () => api.itemResume(run.id, who), onSuccess: done });
  const stop = useMutation({ mutationFn: () => api.itemStop(run.id, who), onSuccess: done });
  if (run.status === "completed") return null;
  if (run.status === "in_progress" && !run.paused && !automated) return null;
  const busy = start.isPending || pause.isPending || resume.isPending || stop.isPending;
  const text = (label: string) => (labels ? ` ${label}` : "");
  const paused = run.paused ?? null;
  return (
    <span className="run-controls" role="group" aria-label={`Controls of ${run.name}`}>
      {run.status === "not_started" && (
        <button className="btn small primary" onClick={() => start.mutate()} disabled={busy} title="Start the run" aria-label={`Start ${run.name}`}>
          <Icon name="play" size={13} />
          {text("Start")}
        </button>
      )}
      {run.status === "in_progress" && !paused && (
        <button
          className="btn small"
          onClick={() => pause.mutate()}
          disabled={busy}
          title="Pause the run: nothing of it starts until it is resumed. A command that is running finishes."
          aria-label={`Pause ${run.name}`}
        >
          <Icon name="pause" size={13} />
          {text("Pause")}
        </button>
      )}
      {run.status === "in_progress" && paused && !paused.inherited && (
        <button className="btn small primary" onClick={() => resume.mutate()} disabled={busy} title="Let the run go on from where it rests" aria-label={`Resume ${run.name}`}>
          <Icon name="play" size={13} />
          {text("Resume")}
        </button>
      )}
      {run.status === "in_progress" && paused?.inherited && labels && (
        <span className="muted small" title="Resume the run that called this one">
          Paused with '{paused.item_name}'
        </span>
      )}
      {run.status === "in_progress" && (
      <button
        className="btn small"
        onClick={() => confirm(`Stop '${run.name}' for good? What is open in it is cancelled, and it cannot be resumed.`) && stop.mutate()}
        disabled={busy}
        title="Stop the run for good: what is open in it is cancelled, and it cannot be resumed. Its history is kept."
        aria-label={`Stop ${run.name}`}
      >
        <Icon name="stop" size={13} />
        {text("Stop")}
      </button>
      )}
      <ErrorBox error={start.error ?? pause.error ?? resume.error ?? stop.error} />
    </span>
  );
}

/** The inputs a run needs before it starts: asked only when the process reads variables. */
function StartDialog(props: { process: Process; name: string; onStarted: (view: ItemView) => void; onClose: () => void }) {
  const { process } = props;
  const [name, setName] = useState(props.name);
  const [inputs, setInputs] = useState<Record<string, string>>({});
  const create = useMutation({
    mutationFn: () => {
      const variables: Variables = {};
      for (const key of process.inputs) if ((inputs[key] ?? "").trim() !== "") variables[key] = parseValue(inputs[key]) as Variables[string];
      return api.itemCreate({ process_id: process.id, name: name.trim(), variables: Object.keys(variables).length ? variables : undefined });
    },
    onSuccess: props.onStarted,
  });
  return (
    <Modal title={`Run ${process.name}`} onClose={props.onClose}>
      <form
        className="form"
        onSubmit={(e) => {
          e.preventDefault();
          if (name.trim()) create.mutate();
        }}
      >
        <label>
          Name of this run
          <input value={name} onChange={(e) => setName(e.target.value)} autoFocus aria-label="Run name" />
        </label>
        {process.inputs.length > 0 && <p className="muted small">This process reads these values. One left empty stops the step that needs it until it is set.</p>}
        {process.inputs.map((key) => (
          <label key={key}>
            <code>{key}</code>
            <input value={inputs[key] ?? ""} spellCheck={false} aria-label={`Variable ${key}`} onChange={(e) => setInputs((v) => ({ ...v, [key]: e.target.value }))} />
          </label>
        ))}
        <ErrorBox error={create.error} />
        <footer>
          <button type="button" className="btn" onClick={props.onClose}>
            Cancel
          </button>
          <button className="btn primary" disabled={!name.trim() || create.isPending}>
            <Icon name="play" size={14} /> Start
          </button>
        </footer>
      </form>
    </Modal>
  );
}

/** Play: starts a new run of a process and opens it step by step. It asks first only when the
 * process reads variables; otherwise one press starts the run, named by its number. */
export function PlayButton({ processId, className = "btn small primary", label = "Run" }: { processId: string; className?: string; label?: string }) {
  const client = useQueryClient();
  const navigate = useNavigate();
  const [asking, setAsking] = useState<{ process: Process; name: string } | null>(null);
  const opened = (view: ItemView) => {
    client.setQueryData(["item", view.id], view);
    for (const key of ["items", "processes", "overview", "process"]) void client.invalidateQueries({ queryKey: [key] });
    navigate(`/runs/${view.id}`);
  };
  const play = useMutation({
    mutationFn: async () => {
      const [process, items] = await Promise.all([api.process(processId), api.items(processId)]);
      // The number after the highest one given so far, so that no two runs share a name.
      const given = items.map((i) => /^Run (\d+)$/.exec(i.name)).map((m) => (m ? Number(m[1]) : 0));
      const name = `Run ${Math.max(0, ...given) + 1}`;
      if (process.inputs.length > 0) {
        setAsking({ process, name });
        return null;
      }
      return api.itemCreate({ process_id: processId, name });
    },
    onSuccess: (view) => view && opened(view),
  });
  return (
    <>
      <button className={className} onClick={() => play.mutate()} disabled={play.isPending} title="Start a new run of this process and follow it step by step">
        <Icon name="play" size={14} /> {label}
      </button>
      <ErrorBox error={play.error} />
      {asking && <StartDialog process={asking.process} name={asking.name} onStarted={opened} onClose={() => setAsking(null)} />}
    </>
  );
}

/** The runs of a process that have not ended, each with its controls: pause, resume and stop
 * from where the process is listed, without opening anything. Runs called by others are left to
 * their callers. */
export function OpenRuns({ processId, open, most = 3 }: { processId: string; open: number; most?: number }) {
  const items = useQuery({ queryKey: ["items", processId], queryFn: () => api.items(processId), enabled: open > 0, refetchInterval: 8_000 });
  const runs = (items.data ?? []).filter((i) => i.status !== "completed" && !i.parent_item_id);
  if (open <= 0 || runs.length === 0) return null;
  return (
    <ul className="open-runs" aria-label="Runs under way">
      {runs.slice(0, most).map((run) => (
        <li key={run.id}>
          <Link to={`/runs/${run.id}`} title={run.current.length ? `At ${run.current.join(", ")}` : "Follow this run step by step"}>
            {run.name}
          </Link>
          <ItemPill status={run.status} outcome={run.outcome} paused={run.paused} />
          <RunControls run={run} automated={run.automated === true} labels={false} />
        </li>
      ))}
      {runs.length > most && <li className="muted small">and {runs.length - most} more on the Items tab</li>}
    </ul>
  );
}
