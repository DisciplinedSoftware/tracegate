import { useRef, useState } from "react";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { Link, useParams } from "react-router-dom";
import { api, type ArtifactDoc, type AskedArtifact, type AvailableAction, type ItemView, type Target } from "../api";
import { PlayButton, RunControls } from "../components/RunControls";
import { ErrorBox, Icon, ItemPill, Spinner, ago, dateTime, until, useActor } from "../util";

/** Where a document opens from: its content kept by Tracegate, or the link it is. */
function href(doc: ArtifactDoc): string {
  return doc.kind === "link" ? (doc.url ?? "#") : `/api/documents/${doc.id}/content`;
}

function ArtifactLink({ doc }: { doc: ArtifactDoc }) {
  return (
    <a href={href(doc)} target="_blank" rel="noreferrer" title={doc.kind === "link" ? (doc.url ?? "") : `${doc.name}${doc.sha256 ? `, SHA-256 ${doc.sha256.slice(0, 12)}…` : ""}`}>
      <Icon name={doc.kind === "link" ? "link" : "clip"} size={13} /> {doc.name}
    </a>
  );
}

/** One artifact a step asks for: what was handed in, and the ways to hand one in. */
function AskRow(props: { itemId: string; visitId: string; ask: AskedArtifact; actor: string; disabled: boolean; onChanged: () => void }) {
  const { ask } = props;
  const file = useRef<HTMLInputElement>(null);
  const [link, setLink] = useState<string | null>(null);
  const target: Target = { item_id: props.itemId, visit_id: props.visitId };
  const who = props.actor || undefined;
  const upload = useMutation({ mutationFn: (f: File) => api.documentUpload(target, f, who, ask.name), onSuccess: props.onChanged });
  const addLink = useMutation({
    mutationFn: (url: string) => api.documentAddLink(target, url, undefined, who, ask.name),
    onSuccess: () => {
      setLink(null);
      props.onChanged();
    },
  });
  const remove = useMutation({ mutationFn: (id: string) => api.documentDelete(id), onSuccess: props.onChanged });
  const busy = upload.isPending || addLink.isPending || remove.isPending;
  const there = ask.documents.length > 0;
  return (
    <li className={`ask ${there ? "there" : ask.required ? "missing" : ""}`} data-ask={ask.name}>
      <div className="ask-what">
        <span className="ask-mark" aria-hidden="true">
          {there ? <Icon name="check" size={14} /> : <Icon name="upload" size={14} />}
        </span>
        <strong>{ask.name}</strong>
        {!ask.required && <span className="muted small">optional</span>}
        {ask.description && <span className="ask-text">{ask.description}</span>}
      </div>
      {ask.documents.map((d) => (
        <div key={d.id} className="ask-doc">
          <ArtifactLink doc={d} />
          <span className="muted small">handed in {ago(d.created_at)}</span>
          <button className="icon-btn" aria-label={`Remove ${d.name}`} title="Take it back" disabled={busy || props.disabled} onClick={() => remove.mutate(d.id)}>
            <Icon name="x" size={13} />
          </button>
        </div>
      ))}
      <div className="ask-give">
        <input
          ref={file}
          type="file"
          hidden
          aria-label={`File for ${ask.name}`}
          onChange={(e) => {
            const f = e.target.files?.[0];
            if (f) upload.mutate(f);
            e.target.value = "";
          }}
        />
        <button className="btn small" disabled={busy || props.disabled} onClick={() => file.current?.click()}>
          <Icon name="upload" size={13} /> {there ? "Hand in another file" : "Hand in a file"}
        </button>
        {link === null ? (
          <button className="link small" disabled={busy || props.disabled} onClick={() => setLink("")}>
            or give a link
          </button>
        ) : (
          <form
            className="ask-link"
            onSubmit={(e) => {
              e.preventDefault();
              if (link.trim()) addLink.mutate(link.trim());
            }}
          >
            <input value={link} onChange={(e) => setLink(e.target.value)} placeholder="https://…" aria-label={`Link for ${ask.name}`} autoFocus />
            <button className="btn small" disabled={!link.trim() || busy}>
              Hand in
            </button>
            <button type="button" className="link small" onClick={() => setLink(null)}>
              cancel
            </button>
          </form>
        )}
        {upload.isPending && <Spinner />}
      </div>
      <ErrorBox error={upload.error ?? addLink.error ?? remove.error} />
    </li>
  );
}

/** What a step that is not a person's waits for, in a line. */
function waitingFor(a: AvailableAction): string {
  const job = a.job;
  if (a.performer === "worker" && job?.status === "running") return `A command is running on worker ${job.worker ?? ""}.`;
  if (a.performer === "worker") return "Waits for a worker to run its command.";
  if (a.performer === "timer") return job?.due_at ? `Waits for its timer (${until(job.due_at)}).` : "Waits for its timer.";
  if (a.performer === "event") {
    const heard = (a.listens ?? []).map((l) => `${l.kind} '${l.name}'`).join(" or ");
    return heard ? `Waits for ${heard}.` : "Waits for an event.";
  }
  if (a.performer === "process") return a.child ? `Waits for the run it called, '${a.child.name}'.` : "Waits for the run it called.";
  if (a.performer === "external") return "Waits for an answer from outside Tracegate.";
  if (a.performer === "steps") return "Its inner steps are under way.";
  return "The engine is working on it.";
}

/** One open step: what to do, what to hand in, and the button that moves the run on. */
function StepCard(props: { item: ItemView; action: AvailableAction; actor: string; onDone: (view: ItemView) => void; onChanged: () => void }) {
  const { item, action: a, actor } = props;
  const [note, setNote] = useState("");
  const [picked, setPicked] = useState<string[]>([]);
  const who = actor || undefined;
  const start = useMutation({ mutationFn: () => api.stateStart(item.id, a.visit_id, who), onSuccess: props.onDone });
  const close = useMutation({
    mutationFn: (outcomes: string[]) => api.stateClose(item.id, a.visit_id, outcomes, who, note.trim() || undefined),
    onSuccess: props.onDone,
  });
  const paused = !!item.paused;
  const busy = start.isPending || close.isPending;
  const asks = a.asks ?? [];
  const uses = a.uses ?? [];
  const missing = asks.filter((k) => k.required && k.documents.length === 0).map((k) => k.name);
  const mine = a.performer === "person" && !a.problem;
  const gate = a.choose !== "none";
  // Anything a person can settle here is a plain manual step; the rest is settled on the details page.
  const needsDetails = !!a.problem || (a.steps ?? []).length > 0 || (a.performer === "person" && !!a.job);
  const blocked = paused || busy || missing.length > 0;
  const why = paused ? "The run is paused" : missing.length > 0 ? `Hand in ${missing.join(", ")} first` : undefined;
  const label = (o: AvailableAction["outcomes"][number]) => o.name || `to ${o.target_name}`;

  return (
    <article className={`step-card ${mine ? "mine" : "waiting"} ${a.problem ? "problem" : ""}`} data-node={a.node_id} aria-label={`Step ${a.node_name}`}>
      <header>
        <span className="step-kind">{a.problem ? "Needs attention" : mine ? (gate ? "Decide" : a.action === "start" ? "Ready to start" : "To do") : "Under way"}</span>
        <h3>{a.node_name}</h3>
        {a.instance && <span className="muted small">run {a.instance.index + 1}</span>}
      </header>
      {a.description && <p className="step-text">{a.description}</p>}
      {a.problem && (
        <p className="step-problem" role="alert">
          <Icon name="warn" size={14} /> {a.problem}
        </p>
      )}
      {!mine && !a.problem && (
        <p className="step-wait muted">
          {a.performer === "worker" && a.job?.status === "running" ? <Spinner /> : <Icon name="clock" size={14} />} {waitingFor(a)}
        </p>
      )}
      {uses.length > 0 && (
        <div className="step-uses">
          <h4>From earlier steps</h4>
          <ul>
            {uses.map((u) => (
              <li key={u.name}>
                <strong>{u.name}</strong>{" "}
                {u.document ? (
                  <>
                    <ArtifactLink doc={u.document} />
                    {u.document.node_name && <span className="muted small"> from {u.document.node_name}</span>}
                  </>
                ) : (
                  <span className="muted small">nothing was handed in on the way here</span>
                )}
              </li>
            ))}
          </ul>
        </div>
      )}
      {asks.length > 0 && (
        <div className="step-asks">
          <h4>{gate ? "Before you decide, hand in" : "Hand in"}</h4>
          <ul>
            {asks.map((k) => (
              <AskRow key={k.name} itemId={item.id} visitId={a.visit_id} ask={k} actor={actor} disabled={paused} onChanged={props.onChanged} />
            ))}
          </ul>
        </div>
      )}
      {mine && a.action === "start" && (
        <div className="step-buttons">
          <button className="btn primary" onClick={() => start.mutate()} disabled={paused || busy} title={paused ? "The run is paused" : undefined}>
            <Icon name="play" size={14} /> Start this step
          </button>
        </div>
      )}
      {mine && a.action === "close" && !needsDetails && (
        <>
          <input className="note-input" value={note} onChange={(e) => setNote(e.target.value)} placeholder="Remark (optional)" aria-label={`Remark for ${a.node_name}`} />
          <div className="step-buttons">
            {a.choose === "none" && (
              <button className="btn primary" onClick={() => close.mutate([])} disabled={blocked} title={why}>
                <Icon name="check" size={14} /> Done
              </button>
            )}
            {a.choose === "one" &&
              a.outcomes.map((o) => (
                <button key={o.edge_id} className="btn outcome" onClick={() => close.mutate([o.edge_id])} disabled={blocked} title={why ?? `Goes on to ${o.target_name}`}>
                  {label(o)}
                </button>
              ))}
            {a.choose === "many" && (
              <>
                {a.outcomes.map((o) => (
                  <label key={o.edge_id} className="check">
                    <input type="checkbox" checked={picked.includes(o.edge_id)} onChange={(e) => setPicked((p) => (e.target.checked ? [...p, o.edge_id] : p.filter((x) => x !== o.edge_id)))} />
                    {label(o)}
                  </label>
                ))}
                <button className="btn primary" onClick={() => close.mutate(picked)} disabled={blocked || picked.length === 0} title={why}>
                  Continue with the selected
                </button>
              </>
            )}
            {why && <span className="muted small step-why">{why}.</span>}
          </div>
        </>
      )}
      {needsDetails && (
        <p className="muted small">
          This one needs more than a button: <Link to={`/items/${item.id}`}>open the details</Link> to step in.
        </p>
      )}
      <ErrorBox error={start.error ?? close.error} />
    </article>
  );
}

/** A run, step by step: what is to do now, what it asks for, and play, pause and stop for the whole.
 * The item's own page has everything else (the diagram, variables, jobs, checks). */
export function RunPage() {
  const { itemId = "" } = useParams();
  const client = useQueryClient();
  const [actor] = useActor();
  const item = useQuery({
    queryKey: ["item", itemId],
    queryFn: () => api.item(itemId),
    refetchInterval: (query) => (query.state.data?.status === "completed" ? false : 2_000),
  });
  const history = useQuery({
    queryKey: ["history", itemId, item.data?.updated_at],
    queryFn: () => api.itemHistory(itemId),
    enabled: !!item.data,
  });
  const refresh = () => {
    void client.invalidateQueries({ queryKey: ["item", itemId] });
    for (const key of ["history", "items", "overview", "documents"]) void client.invalidateQueries({ queryKey: [key] });
  };
  const done = (view: ItemView) => {
    client.setQueryData(["item", itemId], view);
    refresh();
  };
  const rename = useMutation({ mutationFn: (name: string) => api.itemUpdate(itemId, { name, actor: actor || undefined }), onSuccess: done });

  if (item.error) {
    return (
      <div className="page">
        <ErrorBox error={item.error} />
        <Link to="/processes">Back to processes</Link>
      </div>
    );
  }
  if (!item.data) return <div className="page muted">Loading…</div>;
  const it = item.data;
  const t = it.tracking;
  const actions = t.actions;
  const ended = it.status === "completed";
  const artifacts = it.artifacts ?? [];
  const closed = (history.data?.events ?? []).filter((e) => e.kind === "closed");
  const title = ended
    ? it.outcome === "stopped"
      ? "Stopped"
      : it.outcome === "cancelled"
        ? "Cancelled"
        : it.outcome?.startsWith("error:")
          ? "Ended by an error"
          : "Finished"
    : it.paused
      ? "Paused"
      : it.status === "not_started"
        ? "Not started"
        : "Now";

  return (
    <div className="page run-page">
      <div className="run-head">
        <div className="title-row">
          <Link to={`/processes/${it.process.id}`} className="crumb">
            {it.process.name}
          </Link>
          <span className="crumb-sep">/</span>
          <h1 className="title">{it.name}</h1>
          <button
            className="icon-btn"
            aria-label="Rename this run"
            title="Rename this run"
            onClick={() => {
              const name = prompt("Name of this run", it.name)?.trim();
              if (name && name !== it.name) rename.mutate(name);
            }}
          >
            <Icon name="note" size={14} />
          </button>
          <ItemPill status={it.status} outcome={it.outcome} paused={it.paused} />
        </div>
        <div className="head-actions">
          <RunControls run={it} automated={it.tracking.automated === true} onChanged={done} />
          <Link className="btn small" to={`/items/${it.id}`} title="The diagram, variables, jobs, checks and the full history of this run">
            Details
          </Link>
        </div>
      </div>
      <div className="run-progress" role="progressbar" aria-valuemin={0} aria-valuemax={100} aria-valuenow={t.progress.percent} title={`${t.progress.visited} of ${t.progress.total} steps passed`}>
        <span style={{ width: `${t.progress.percent}%` }} />
      </div>
      <ErrorBox error={rename.error} />
      {it.paused && (
        <div className="run-note paused" role="status">
          <Icon name="pause" size={15} />
          <span>
            {it.paused.inherited ? `Paused with the run that called it, '${it.paused.item_name}'` : `Paused${it.paused.paused_by ? ` by ${it.paused.paused_by}` : ""}`} {ago(it.paused.paused_at)}
            {it.paused.reason ? `: ${it.paused.reason}` : ""}. Nothing starts and no step can be closed until it is resumed.
          </span>
        </div>
      )}

      <section className="run-now" aria-label="What is to do now">
        <h2>{title}</h2>
        {it.status === "not_started" && <p className="muted">This run is registered but has not started. Press Start.</p>}
        {ended && (
          <div className="run-ended">
            <p>
              {it.outcome === "stopped"
                ? `Stopped ${dateTime(it.completed_at)}. What was open was cancelled; nothing it left open counts as done.`
                : it.outcome === "cancelled"
                  ? `Ended ${dateTime(it.completed_at)}: the step that called this run was interrupted.`
                  : it.outcome?.startsWith("error:")
                    ? `Ended ${dateTime(it.completed_at)} in an error (${it.outcome.slice(6) || "no code"}) that nothing caught.`
                    : `Finished ${dateTime(it.completed_at)}.`}
            </p>
            <PlayButton processId={it.process.id} label="Run it again" />
          </div>
        )}
        {it.status === "in_progress" && actions.length === 0 && t.waiting.length === 0 && t.inside.length === 0 && <p className="muted">Nothing is open right now.</p>}
        {actions.map((a) => (
          <StepCard key={a.visit_id} item={it} action={a} actor={actor} onDone={done} onChanged={refresh} />
        ))}
        {t.waiting.length > 0 && <p className="muted small">Waiting at a join: {[...new Set(t.waiting.map((w) => w.node_name))].join(", ")} (goes on when the other paths arrive).</p>}
        {t.problems.length > 0 && actions.every((a) => !a.problem) && (
          <p className="step-problem" role="alert">
            <Icon name="warn" size={14} /> {t.problems[0]} <Link to={`/items/${it.id}`}>Open the details</Link>
          </p>
        )}
      </section>

      {artifacts.length > 0 && (
        <section className="run-artifacts" aria-label="Artifacts of this run">
          <h2>Handed in so far</h2>
          <ul>
            {artifacts.map((d) => (
              <li key={d.id}>
                <strong>{d.ask}</strong> <ArtifactLink doc={d} />
                <span className="muted small">
                  {" "}
                  at {d.node_name ?? "a step"}, {ago(d.created_at)}
                  {d.author ? `, by ${d.author}` : ""}
                </span>
              </li>
            ))}
          </ul>
        </section>
      )}

      {closed.length > 0 && (
        <details className="run-trace">
          <summary>
            Done so far ({closed.length} step{closed.length === 1 ? "" : "s"})
          </summary>
          <ol>
            {closed.map((e, i) => (
              <li key={i}>
                <span className="muted small">{dateTime(e.at)}</span> {e.text}
                {e.actor && e.actor !== "engine" ? <span className="muted small"> · {e.actor}</span> : null}
              </li>
            ))}
          </ol>
        </details>
      )}
    </div>
  );
}
