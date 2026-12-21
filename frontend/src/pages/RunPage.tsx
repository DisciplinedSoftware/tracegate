import { useRef, useState } from "react";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { Link, useParams } from "react-router-dom";
import { api, type ArtifactDoc, type AskedArtifact, type AvailableAction, type GNode, type ItemView, type Process, type Target } from "../api";
import { PlayButton, RunControls } from "../components/RunControls";
import { Canvas, type Selection } from "../diagram/Canvas";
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
function AskRow(props: { itemId: string; visitId: string; ask: AskedArtifact; actor: string; disabled: boolean; filesOnly?: boolean; onChanged: () => void }) {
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
        {props.filesOnly ? null : link === null ? (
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
  const [answers, setAnswers] = useState<Record<string, boolean | string>>({});
  const who = actor || undefined;
  const start = useMutation({ mutationFn: () => api.stateStart(item.id, a.visit_id, who), onSuccess: props.onDone });
  const close = useMutation({
    mutationFn: (outcomes: string[]) => api.stateClose(item.id, a.visit_id, outcomes, who, note.trim() || undefined, undefined, given()),
    onSuccess: props.onDone,
  });
  const paused = !!item.paused;
  const all = a.asks ?? [];
  // What is handed in (files and links), what is ticked, and what is typed.
  const asks = all.filter((k) => (k.type ?? "artifact") === "artifact");
  const confirms = all.filter((k) => k.type === "confirm");
  const questions = all.filter((k) => k.type === "text");
  const uses = a.uses ?? [];
  const missing = asks.filter((k) => k.required && k.documents.length === 0).map((k) => k.name);
  const unticked = confirms.filter((k) => k.required && answers[k.name] !== true).length;
  const unanswered = questions.filter((k) => k.required && String(answers[k.name] ?? "").trim() === "").map((k) => k.description || k.name);
  const given = (): Record<string, boolean | string> | undefined => {
    const out: Record<string, boolean | string> = {};
    for (const k of confirms) if (answers[k.name] === true) out[k.name] = true;
    for (const k of questions) if (String(answers[k.name] ?? "").trim() !== "") out[k.name] = String(answers[k.name]).trim();
    return Object.keys(out).length ? out : undefined;
  };
  // A command that waits to be started and asks for files: the person hands them in and has them
  // checked. Its command failed: another file can be handed in, and checked again.
  const checked = a.performer === "worker" && asks.length > 0;
  const commandBusy = !!a.job && ["queued", "claimed", "running"].includes(a.job.status);
  const refused = checked && a.job?.status === "failed";
  const last = item.variables?.[a.node_id] as { ok?: unknown; message?: unknown } | undefined;
  const said = (v: unknown) => (typeof v === "string" && v.trim() ? v.trim() : undefined);
  // What the command said about the file it refused: `message` of what it wrote to $TG_OUTPUT.
  const verdict = refused ? said(a.job?.output?.message) : checked && a.action === "start" && last?.ok === false ? said(last.message) : undefined;
  const again = useMutation({
    mutationFn: async () => {
      await api.jobRetry(a.job!.id, who);
      return api.item(item.id);
    },
    onSuccess: props.onDone,
  });
  const starts = a.action === "start" && !a.problem;
  const mine = (a.performer === "person" && !a.problem) || (checked && (starts || refused));
  const gate = a.choose !== "none";
  // Anything a person can settle here is a plain manual step; the rest is settled on the details page.
  const needsDetails = !refused && (!!a.problem || (a.steps ?? []).length > 0 || (a.performer === "person" && !!a.job));
  const busy = start.isPending || close.isPending || again.isPending;
  const blocked = paused || busy || missing.length > 0 || unticked > 0 || unanswered.length > 0;
  const why = paused
    ? "The run is paused"
    : missing.length > 0
      ? `Hand in ${missing.join(", ")} first`
      : unticked > 0
        ? "Tick what is asked first"
        : unanswered.length > 0
          ? `Answer first: ${unanswered.join(", ")}`
          : undefined;
  const label = (o: AvailableAction["outcomes"][number]) => o.name || `to ${o.target_name}`;

  return (
    <article className={`step-card ${mine ? "mine" : "waiting"} ${a.problem ? "problem" : ""}`} data-node={a.node_id} aria-label={`Step ${a.node_name}`}>
      <header>
        <span className="step-kind">
          {refused ? "Not accepted" : a.problem ? "Needs attention" : mine ? (checked ? "Hand in" : gate ? "Decide" : a.action === "start" ? "Ready to start" : "To do") : starts ? "Ready to start" : "Under way"}
        </span>
        <h3>{a.node_name}</h3>
        {a.instance && <span className="muted small">run {a.instance.index + 1}</span>}
      </header>
      {a.description && <p className="step-text">{a.description}</p>}
      {a.problem && (
        <p className="step-problem" role="alert">
          <Icon name="warn" size={14} /> {a.problem}
        </p>
      )}
      {checked && starts && last?.ok === false && (
        <p className="step-problem" role="status">
          <Icon name="warn" size={14} /> The command did not accept what was handed in last time{verdict ? `: ${verdict}` : "."}
        </p>
      )}
      {refused && verdict && <p className="step-text">The command said: {verdict}</p>}
      {refused && a.job && (
        <p className="muted small">
          {api.jobLogUrl(a.job) && (
            <>
              <a href={api.jobLogUrl(a.job) ?? "#"} target="_blank" rel="noreferrer">
                See what the command printed
              </a>
              .{" "}
            </>
          )}
          Hand in another file and check again.
        </p>
      )}
      {!mine && !a.problem && !starts && (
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
          <h4>{checked ? (commandBusy ? "Handed in, being checked" : "Hand in, to be checked by a command") : gate ? "Before you decide, hand in" : "Hand in"}</h4>
          <ul>
            {asks.map((k) => (
              <AskRow key={k.name} itemId={item.id} visitId={a.visit_id} ask={k} actor={actor} disabled={paused || (checked && commandBusy)} filesOnly={checked} onChanged={props.onChanged} />
            ))}
          </ul>
        </div>
      )}
      {mine && a.action === "close" && !needsDetails && confirms.length > 0 && (
        <div className="step-confirms">
          <h4>{gate ? "Before you decide, confirm" : "Confirm"}</h4>
          {confirms.map((k) => (
            <label key={k.name} className={`check confirm ${answers[k.name] === true ? "there" : ""}`}>
              <input type="checkbox" checked={answers[k.name] === true} disabled={paused} onChange={(e) => setAnswers((v) => ({ ...v, [k.name]: e.target.checked }))} />
              <span>
                {k.description || k.name}
                {!k.required && <span className="muted small"> (optional)</span>}
              </span>
            </label>
          ))}
        </div>
      )}
      {mine && a.action === "close" && !needsDetails && questions.length > 0 && (
        <div className="step-questions">
          {questions.map((k) => (
            <label key={k.name} className="field">
              <span>
                {k.description || k.name}
                {!k.required && <span className="muted small"> (optional)</span>}
              </span>
              <input value={String(answers[k.name] ?? "")} disabled={paused} aria-label={k.description || k.name} onChange={(e) => setAnswers((v) => ({ ...v, [k.name]: e.target.value }))} />
            </label>
          ))}
        </div>
      )}
      {starts && (
        <div className="step-buttons">
          <button className="btn primary" onClick={() => start.mutate()} disabled={paused || busy || (checked && missing.length > 0)} title={paused ? "The run is paused" : checked ? why : undefined}>
            <Icon name="play" size={14} /> {checked ? "Check" : a.performer === "worker" ? "Run its command" : "Start this step"}
          </button>
          {checked && why && <span className="muted small step-why">{why}.</span>}
        </div>
      )}
      {refused && (
        <div className="step-buttons">
          <button
            className="btn primary"
            onClick={() => again.mutate()}
            disabled={paused || busy || missing.length > 0}
            title={paused ? "The run is paused" : (why ?? "Runs the command again, on what is handed in now")}
          >
            <Icon name="play" size={14} /> Check again
          </button>
          {why && <span className="muted small step-why">{why}.</span>}
        </div>
      )}
      {mine && !checked && a.action === "close" && !needsDetails && (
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
      <ErrorBox error={start.error ?? close.error ?? again.error} />
    </article>
  );
}

/** A step of the diagram that is not open in this run: what it is, and what this run left there. */
function StepInfo({ item, node, process }: { item: ItemView; node: GNode; process: Process }) {
  const track = item.tracking.nodes[node.id];
  const asks = Array.isArray(node.data?.asks) ? (node.data?.asks as { name: string; type?: string; description?: string; required?: boolean }[]) : [];
  const handed = (item.artifacts ?? []).filter((d) => d.node_id === node.id);
  const performer = process.resolved[node.id]?.performer;
  const state = !track
    ? item.status === "completed"
      ? "This run did not come here."
      : "This run has not reached it yet."
    : track.status === "visited"
      ? `Done in this run${track.visits > 1 ? `, ${track.visits} times` : ""}${track.last_closed_at ? `, last ${ago(track.last_closed_at)}` : ""}.`
      : track.status === "waiting"
        ? "The run waits here for its other paths."
        : "The run is here.";
  const kinds: Record<string, string> = { artifact: "a file or a link", confirm: "a statement to confirm", text: "a short answer" };
  return (
    <article className="step-card waiting info" aria-label={`Step ${node.name || node.id}`}>
      <header>
        <span className="step-kind">{track?.status === "visited" ? "Done" : track ? "Under way" : "Not reached"}</span>
        <h3>{node.name || node.id}</h3>
      </header>
      {node.description && <p className="step-text">{node.description}</p>}
      <p className="step-wait muted">{state}</p>
      {performer && performer !== "person" && <p className="muted small">It is not a person's: {performer === "worker" ? "a command runs it" : `it is done by ${performer === "engine" ? "Tracegate" : `a${/^[aeiou]/.test(performer) ? "n" : ""} ${performer}`}`}.</p>}
      {asks.length > 0 && (
        <div className="step-asks">
          <h4>It asks for</h4>
          <ul className="plain">
            {asks.map((k) => (
              <li key={k.name}>
                <strong>{k.description || k.name}</strong> <span className="muted small">{kinds[k.type ?? "artifact"] ?? k.type}{k.required === false ? ", optional" : ""}</span>
              </li>
            ))}
          </ul>
        </div>
      )}
      {handed.length > 0 && (
        <div className="step-uses">
          <h4>Handed in here</h4>
          <ul>
            {handed.map((d) => (
              <li key={d.id}>
                <strong>{d.ask}</strong> <ArtifactLink doc={d} /> <span className="muted small">{ago(d.created_at)}</span>
              </li>
            ))}
          </ul>
        </div>
      )}
      <p className="muted small">
        <Link to={`/processes/${item.process.id}`}>Edit this step in the process</Link>
      </p>
    </article>
  );
}

/** A run on its diagram: where it is, and beside it the step that is to do now, with what it
 * tells the person, what it asks for and its buttons. A step clicked on the diagram shows in the
 * same panel. Pause, resume and stop act on the whole run, while something of it goes by itself.
 * The item's own page (Details) has everything else: variables, jobs, checks, the full history. */
export function RunPage() {
  const { itemId = "" } = useParams();
  const client = useQueryClient();
  const [actor] = useActor();
  const meta = useQuery({ queryKey: ["meta"], queryFn: api.meta, staleTime: Infinity });
  const item = useQuery({
    queryKey: ["item", itemId],
    queryFn: () => api.item(itemId),
    refetchInterval: (query) => (query.state.data?.status === "completed" ? false : 2_000),
  });
  const processId = item.data?.process_id;
  const process = useQuery({ queryKey: ["process", processId], queryFn: () => api.process(processId!), enabled: !!processId });
  const history = useQuery({
    queryKey: ["history", itemId, item.data?.updated_at],
    queryFn: () => api.itemHistory(itemId),
    enabled: !!item.data,
  });
  const [selection, setSelection] = useState<Selection | null>(null);
  const refresh = () => {
    void client.invalidateQueries({ queryKey: ["item", itemId] });
    for (const key of ["history", "items", "overview", "documents"]) void client.invalidateQueries({ queryKey: [key] });
  };
  const done = (view: ItemView) => {
    client.setQueryData(["item", itemId], view);
    // The run moved on: the panel follows it to what is to do next.
    setSelection(null);
    refresh();
  };
  const rename = useMutation({ mutationFn: (name: string) => api.itemUpdate(itemId, { name, actor: actor || undefined }), onSuccess: done });

  const error = item.error ?? process.error ?? meta.error;
  if (error) {
    return (
      <div className="page">
        <ErrorBox error={error} />
        <Link to="/processes">Back to processes</Link>
      </div>
    );
  }
  if (!item.data || !process.data || !meta.data) return <div className="page muted">Loading…</div>;
  const it = item.data;
  const t = it.tracking;
  // A pinned run goes by its own snapshot of the diagram.
  const shown: Process = it.snapshot ? { ...process.data, graph: it.snapshot.graph } : process.data;
  const ended = it.status === "completed";
  const artifacts = it.artifacts ?? [];
  const closed = (history.data?.events ?? []).filter((e) => e.kind === "closed");
  // The step picked on the diagram; without one, the panel shows everything that is to do now.
  const picked = selection?.type === "node" ? shown.graph.nodes.find((n) => n.id === selection.id) : undefined;
  const here = picked ? t.actions.filter((a) => a.node_id === picked.id) : [];
  const actions = picked && here.length > 0 ? here : t.actions;
  const only = t.actions.length === 1 ? t.actions[0].node_id : undefined;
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
        : "To do now";

  return (
    <div className="workspace run-workspace">
      <div className="workspace-head">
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
          <span className="muted small" title={`${t.progress.visited} of ${t.progress.total} steps passed`}>
            {t.progress.percent}%
          </span>
        </div>
        <div className="head-actions">
          <RunControls run={it} automated={it.tracking.automated === true} onChanged={done} />
          <Link className="btn small" to={`/items/${it.id}`} title="Variables, jobs, checks and the full history of this run">
            Details
          </Link>
        </div>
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

      <div className="split">
        <div className="canvas-wrap">
          <Canvas
            graph={shown.graph}
            meta={meta.data}
            resolved={process.data.resolved}
            mode="track"
            reworkEdges={process.data.rework_edges}
            tracking={t}
            attachments={it.attachments}
            selection={selection ?? (only ? { type: "node", id: only } : null)}
            onSelect={setSelection}
          />
        </div>
        <aside className="side run-side" aria-label="The step">
          <div className="props">
            {picked && here.length === 0 ? (
              <>
                <StepInfo item={it} node={picked} process={shown} />
                {t.actions.length > 0 && (
                  <button className="link" onClick={() => setSelection(null)}>
                    Back to what is to do now ({t.actions.map((a) => a.node_name).join(", ")})
                  </button>
                )}
              </>
            ) : (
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
                {it.status === "in_progress" && t.actions.length === 0 && t.waiting.length === 0 && t.inside.length === 0 && <p className="muted">Nothing is open right now.</p>}
                {actions.map((a) => (
                  <StepCard key={a.visit_id} item={it} action={a} actor={actor} onDone={done} onChanged={refresh} />
                ))}
                {picked && here.length > 0 && t.actions.length > here.length && (
                  <button className="link" onClick={() => setSelection(null)}>
                    Show everything that is to do now
                  </button>
                )}
                {t.waiting.length > 0 && <p className="muted small">Waiting at a join: {[...new Set(t.waiting.map((w) => w.node_name))].join(", ")} (goes on when the other paths arrive).</p>}
                {t.problems.length > 0 && t.actions.every((a) => !a.problem) && (
                  <p className="step-problem" role="alert">
                    <Icon name="warn" size={14} /> {t.problems[0]} <Link to={`/items/${it.id}`}>Open the details</Link>
                  </p>
                )}
              </section>
            )}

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
        </aside>
      </div>
    </div>
  );
}
