import { stepMarks } from "../execution/stepMarks";
import { useCallback, useEffect, useState, type ReactNode } from "react";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { Link, useNavigate, useParams, useSearchParams } from "react-router-dom";
import { api, type AvailableAction, type BoundaryOption, type EventSubOption, type GNode, type ItemView, type Job, type Process, type Variables, type Visit } from "../api";
import { eventType, listensFor, scriptOf, timerDuration, timerText } from "../diagram/performer";
import { Attachments } from "../components/Attachments";
import { JobRecovery, RequestPanel } from "../components/Recovery";
import { MandatoryChecks } from "../components/MandatoryChecks";
import { BypassPanel } from "../components/Bypass";
import { ProgressChecks } from "../components/ProgressChecks";
import { Canvas, type Selection } from "../diagram/Canvas";
import { StepTree, type Cursor } from "../execution/StepTree";
import { Timeline } from "../execution/Timeline";
import { ErrorBox, Icon, ItemPill, Spinner, StatusPill, ago, dateTime, duration, parseValue, showValue, until, useActor } from "../util";
import { RunControls } from "../components/RunControls";

/** The engine's own name in the trace; not a person. */
const ENGINE = "engine";

/** One item on its process diagram: where it is, the path it took, and what can be done next. */
export function ItemPage() {
  const { itemId = "" } = useParams();
  const client = useQueryClient();
  const navigate = useNavigate();
  const meta = useQuery({ queryKey: ["meta"], queryFn: api.meta, staleTime: Infinity });
  // Polled, so states closed by a worker, the API or MCP show up by themselves. Faster while work is under way.
  const item = useQuery({
    queryKey: ["item", itemId],
    queryFn: () => api.item(itemId),
    refetchInterval: (query) =>
      query.state.data?.tracking.actions.some((a) => (a.job && (a.job.status === "queued" || a.job.status === "running")) || a.child?.status === "in_progress")
        ? 1_500
        : 4_000,
  });
  const processId = item.data?.process_id;
  const process = useQuery({
    queryKey: ["process", processId],
    queryFn: () => api.process(processId!),
    enabled: !!processId,
  });
  // Paused loops, for the marks on the diagram (the same query as the progress panel's).
  const progress = useQuery({
    queryKey: ["progress", itemId, item.data?.updated_at],
    queryFn: () => api.itemProgress(itemId),
    enabled: !!item.data,
  });
  // The locks its work holds and waits for, for the marks on the diagram. Another item letting go
  // of a lock does not change this one, so it is asked again now and then while it runs.
  const locks = useQuery({
    queryKey: ["resources", itemId, item.data?.updated_at],
    queryFn: () => api.resourceStatus(itemId),
    enabled: !!item.data,
    refetchInterval: item.data?.status === "in_progress" ? 5000 : false,
  });
  const [selection, setSelection] = useState<Selection | null>(null);
  // `?visit=` links to one state of the item: the path of states from the top level to it.
  const [params, setParams] = useSearchParams();
  const visitPath = (params.get("visit") ?? "").split("/").filter(Boolean);
  const [tab, setTab] = useState<"now" | "variables" | "history" | "timeline">(visitPath.length ? "history" : "now");

  // The diagram was edited since it was loaded: fetch it again.
  const liveVersion = item.data?.process.version;
  const loadedVersion = process.data?.version;
  useEffect(() => {
    if (liveVersion !== undefined && loadedVersion !== undefined && liveVersion !== loadedVersion) {
      void client.invalidateQueries({ queryKey: ["process", processId] });
    }
  }, [client, liveVersion, loadedVersion, processId]);

  const remove = useMutation({
    mutationFn: () => api.itemDelete(itemId),
    onSuccess: () => {
      void client.invalidateQueries({ queryKey: ["overview"] });
      navigate("/");
    },
  });

  // The proof is saved as a file, named after the run.
  const proof = useMutation({
    mutationFn: () => api.itemProof(itemId),
    onSuccess: (bundle) => {
      const blob = new Blob([JSON.stringify(bundle, null, 2)], { type: "application/json" });
      const a = document.createElement("a");
      a.href = URL.createObjectURL(blob);
      const name = (item.data?.name ?? itemId).replace(/[^\w.-]+/g, "-");
      a.download = `proof-${name}.json`;
      a.click();
      URL.revokeObjectURL(a.href);
    },
  });

  const error = item.error ?? process.error ?? meta.error;
  if (error) {
    return (
      <div className="page">
        <ErrorBox error={error} />
        <Link to="/">Back to status</Link>
      </div>
    );
  }
  if (!item.data || !process.data || !meta.data) return <div className="page muted">Loading…</div>;
  const it = item.data;
  const t = it.tracking;
  // A pinned item runs on its own snapshot of the diagram: it is shown and acted on with that one.
  const shown: Process = it.snapshot ? { ...process.data, graph: it.snapshot.graph } : process.data;
  const selectedNode = selection?.type === "node" ? shown.graph.nodes.find((n) => n.id === selection.id) : undefined;
  const variableCount = Object.keys(it.variables ?? {}).length;

  return (
    <div className="workspace">
      <div className="workspace-head">
        <div className="title-row">
          <Link to="/" className="crumb">
            Status
          </Link>
          <span className="crumb-sep">/</span>
          <h1 className="title">{it.name}</h1>
          <ItemPill status={it.status} outcome={it.outcome} paused={it.paused} />
          <span className="muted small">
            in <Link to={`/processes/${it.process.id}`}>{it.process.name}</Link>
          </span>
          {it.parent && (
            <span className="muted small called-by">
              <Icon name="call" size={12} /> called by <Link to={`/items/${it.parent.item_id}`}>{it.parent.name}</Link>
              {it.parent.node_name ? ` · step ${it.parent.node_name}` : ""}
            </span>
          )}
        </div>
        <div className="head-facts">
          <span title={`${t.progress.visited} of ${t.progress.total} states passed`}>
            <strong>{t.progress.percent}%</strong> progress
          </span>
          <span className={t.rework_count ? "rework" : ""} title="Times the item went back along a rework loop">
            <Icon name="loop" size={13} /> <strong>{t.rework_count}</strong> rework
          </span>
          <span title={it.started_at ?? ""}>started {ago(it.started_at)}</span>
          {it.external_ref &&
            (/^https?:\/\//.test(it.external_ref) ? (
              <a href={it.external_ref} target="_blank" rel="noreferrer" className="ellipsis">
                <Icon name="external" size={13} /> {it.external_ref}
              </a>
            ) : (
              <span className="ellipsis">{it.external_ref}</span>
            ))}
          <RunControls run={it} automated={it.tracking.automated === true} />
          <Link className="btn small" to={`/runs/${it.id}`} title="Follow this run step by step: what is to do now, and what it asks for">
            Step by step
          </Link>
          <button
            className="btn small"
            disabled={proof.isPending}
            onClick={() => proof.mutate()}
            title="The journal of this run (every change, bound by hashes), its evidence and receipts: check it with `tracegate verify <file>`"
          >
            <Icon name="download" size={14} /> Export proof
          </button>
          <button className="btn small danger" onClick={() => confirm(`Delete '${it.name}' and its whole history?`) && remove.mutate()}>
            <Icon name="trash" size={14} /> Delete
          </button>
        </div>
      </div>
      <ErrorBox error={remove.error ?? proof.error} />
      {t.problems.length > 0 && (
        <div className="banner problems" role="alert">
          <Icon name="warn" />
          <div>
            <strong>This item needs a person.</strong>
            <ul>
              {[...new Set(t.problems)].map((p) => (
                <li key={p}>{p}</li>
              ))}
            </ul>
          </div>
        </div>
      )}

      {it.snapshot && <SnapshotBanner snapshot={it.snapshot} />}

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
            selection={selection}
            onSelect={setSelection}
            marks={stepMarks({
              gates: it.gates?.gates,
              bypasses: it.gates?.bypasses,
              waiting: t.waiting,
              loops: progress.data?.loops,
              jobs: t.jobs,
              external: it.external_requests,
              locks: locks.data,
            })}
          />
          <div className="legend" aria-label="Legend">
            <span><i className="swatch current" /> current state</span>
            {t.inside.length > 0 && <span><i className="swatch inside" /> in progress inside</span>}
            <span><i className="swatch pending" /> awaiting manual start</span>
            <span><i className="swatch done" /> traversed path</span>
            <span><i className="swatch todo" /> not reached</span>
            <span><i className="swatch not-taken" /> flow not taken</span>
            <span>⚑ mandatory check · ↻ stale result · ⤼ bypassed (not accepted) · 🔒 lock held or waited for · ⏸ loop paused · ↗ request outside</span>
            <span><Icon name="person" size={12} /> done by a person</span>
            <span><Icon name="gear" size={12} /> run by a worker</span>
            <span><Icon name="external" size={12} /> done outside</span>
            <span><Icon name="note" size={12} /> notes</span>
            <span><Icon name="clip" size={12} /> documents</span>
            <span><Icon name="loop" size={12} /> times entered</span>
          </div>
        </div>
        <aside className="side">
          <div className="tabs compact" role="tablist">
            <button role="tab" aria-selected={tab === "now"} className={tab === "now" ? "on" : ""} onClick={() => setTab("now")}>
              State
            </button>
            <button role="tab" aria-selected={tab === "variables"} className={tab === "variables" ? "on" : ""} onClick={() => setTab("variables")}>
              Variables{variableCount > 0 ? ` (${variableCount})` : ""}
            </button>
            <button role="tab" aria-selected={tab === "history"} className={tab === "history" ? "on" : ""} onClick={() => setTab("history")}>
              History
            </button>
            <button role="tab" aria-selected={tab === "timeline"} className={tab === "timeline" ? "on" : ""} onClick={() => setTab("timeline")}>
              Timeline
            </button>
          </div>
          {tab === "now" && (
            <div className="props">
              <NextActions item={it} process={shown} onSelectNode={(id) => setSelection({ type: "node", id })} />
              <hr />
              {selectedNode ? (
                <NodeDetails item={it} process={shown} nodeId={selectedNode.id} />
              ) : (
                <>
                  <p className="muted small">Select a state in the diagram to see its visits, notes and documents.</p>
                  <h3>About this item</h3>
                  {it.description && <p>{it.description}</p>}
                  <Attachments target={{ item_id: it.id }} nodeId="" label={it.name} />
                </>
              )}
            </div>
          )}
          {tab === "variables" && <VariablesPanel item={it} />}
          {tab === "history" && (
            <History
              itemId={it.id}
              onSelectNode={(id) => setSelection({ type: "node", id })}
              visit={visitPath}
              onVisit={(path, node) => {
                setParams({ visit: path.join("/") }, { replace: true });
                setSelection({ type: "node", id: node });
              }}
              refresh={it.updated_at}
            />
          )}
          {tab === "timeline" && <RunTimeline itemId={it.id} name={it.name} running={it.status === "in_progress"} refresh={it.updated_at} />}
        </aside>
      </div>
    </div>
  );
}

/** The run on one time line, kept current while it runs. */
function RunTimeline({ itemId, name, running, refresh }: { itemId: string; name: string; running: boolean; refresh: unknown }) {
  // Read again when the item changes (its end included), and every few seconds while it runs.
  const timeline = useQuery({
    queryKey: ["timeline", itemId, refresh],
    // The timeline it showed stays while the next is read, but never under another item.
    placeholderData: (previous) => (previous?.item_id === itemId ? previous : undefined),
    queryFn: () => api.itemTimeline(itemId),
    refetchInterval: running ? 5_000 : false,
  });
  return (
    <div className="props">
      <h3>Timeline</h3>
      <p className="muted small">When each state waited to be started and was under way, the attempts of its commands, and what it waited for: a lock or a slot held by other work, an outside answer, a mandatory check, a timer.</p>
      <ErrorBox error={timeline.error} />
      {timeline.data ? <Timeline data={timeline.data} until={timeline.data.now} label={`Timeline of ${name}`} /> : <Spinner />}
    </div>
  );
}

function NextActions(props: { item: ItemView; process: Process; onSelectNode: (id: string) => void }) {
  const { item, onSelectNode } = props;
  const client = useQueryClient();
  const [actor] = useActor();
  const refresh = () => {
    for (const key of ["overview", "history", "timeline", "notes", "documents", "items", "workers"]) void client.invalidateQueries({ queryKey: [key] });
  };
  const done = (view: ItemView) => {
    client.setQueryData(["item", item.id], view);
    // Follow the item: show the state it moved to.
    const next = view.tracking.current[0] ?? view.tracking.pending[0];
    if (next) onSelectNode(next.node_id);
    refresh();
  };
  const startItem = useMutation({ mutationFn: () => api.itemStart(item.id), onSuccess: done });

  if (item.status === "not_started") {
    return (
      <section className="next">
        <h3>Next</h3>
        <p className="muted">This item is registered but has not entered the process.</p>
        <button className="btn primary" onClick={() => startItem.mutate()} disabled={startItem.isPending}>
          <Icon name="play" size={14} /> Start the item
        </button>
        <ErrorBox error={startItem.error} />
      </section>
    );
  }
  const jobChanged = () => {
    void client.invalidateQueries({ queryKey: ["item", item.id] });
    refresh();
  };
  const called = item.tracking.children.length > 0 && <CalledItems item={item} />;
  const checks = (
    <>
      {item.gates?.strict && <MandatoryChecks item={item} gates={item.gates} actor={actor} onDone={done} />}
      <BypassPanel item={item} actor={actor} onDone={jobChanged} />
      {props.process.graph.nodes.some((n) => n.data?.progress) && <ProgressChecks item={item} actor={actor} onDone={jobChanged} />}
    </>
  );
  // Protected work in doubt and requests outside whose state is no longer open: still a person's to settle.
  const shownVisits = new Set(item.tracking.actions.map((a) => a.visit_id));
  const loose = Object.values(item.tracking.jobs).filter((j) => (j.recovery === "unresolved" || j.recovery === "blocked") && !shownVisits.has(j.visit_id));
  const looseRequests = (item.external_requests ?? []).filter(
    (r) => !shownVisits.has(r.visit_id ?? "") && (r.status === "claimed" || r.status === "running" || r.status === "cancel_requested"),
  );
  const settle = (loose.length > 0 || looseRequests.length > 0) && (
    <div className="in-doubt-list">
      <h4>
        <Icon name="warn" size={13} /> Still to settle
      </h4>
      {loose.map((j) => (
        <div key={j.id} className="action-card problem">
          <strong>{j.node_name}</strong>
          <JobRecovery job={j} itemId={item.id} actor={actor} onDone={jobChanged} />
        </div>
      ))}
      {looseRequests.map((r) => (
        <div key={r.id} className="action-card">
          <strong>{r.node_name}</strong>
          <RequestPanel request={r} itemId={item.id} actor={actor} onDone={jobChanged} />
        </div>
      ))}
    </div>
  );
  if (item.status === "completed") {
    return (
      <section className="next">
        <h3>{item.outcome === "stopped" ? "Stopped" : item.outcome === "cancelled" ? "Cancelled" : item.outcome?.startsWith("error:") ? "Ended by an error" : "Completed"}</h3>
        <p className="muted">
          {item.outcome === "stopped"
            ? `Stopped ${dateTime(item.completed_at)} by a person: what was open was cancelled, and nothing it left open counts as done.`
            : item.outcome === "cancelled"
            ? `Stopped ${dateTime(item.completed_at)}: the state that called this item was interrupted.`
            : item.outcome?.startsWith("error:")
              ? `Ended ${dateTime(item.completed_at)} in an error end event (${item.outcome.slice(6) || "no code"}) that nothing caught.`
              : `Finished ${dateTime(item.completed_at)} after ${item.tracking.rework_count} rework loop(s).`}
        </p>
        {checks}
        {settle}
        {called}
      </section>
    );
  }
  const waiting = item.tracking.waiting;
  return (
    <section className="next">
      <h3>Next</h3>
      {item.paused && (
        <p className="paused-note" role="status">
          <Icon name="pause" size={14} />{" "}
          {item.paused.inherited ? `Paused with the run that called it, '${item.paused.item_name}'` : `Paused${item.paused.paused_by ? ` by ${item.paused.paused_by}` : ""}`}
          {item.paused.reason ? `: ${item.paused.reason}` : ""}. Nothing of it starts, and no state can be started or closed, until it is resumed.
        </p>
      )}
      {item.tracking.actions.length === 0 && item.tracking.inside.length === 0 && waiting.length === 0 && (
        <p className="muted">Nothing is open right now.</p>
      )}
      {item.tracking.actions.filter((a) => (a.steps ?? []).length > 0).map((a) => (
        <AdHocCard key={a.visit_id} item={item} process={props.process} action={a} actor={actor} onDone={done} onSelectNode={onSelectNode} />
      ))}
      {item.tracking.actions.filter((a) => (a.steps ?? []).length === 0).map((a) => (
        <ActionCard
          key={a.visit_id}
          item={item}
          action={a}
          category={props.process.resolved[a.node_id]?.category ?? "action"}
          actor={actor}
          onDone={done}
          onJobChanged={jobChanged}
          onSelectNode={onSelectNode}
        />
      ))}
      {waiting.length > 0 && (
        <p className="muted small">
          Waiting at a join: {[...new Set(waiting.map((w) => w.node_name))].join(", ")} (continues when the other paths arrive).
        </p>
      )}
      {item.tracking.inside.some((v) => v.meta?.scope !== "adhoc") && (
        <InsideList item={item} process={props.process} actor={actor} onDone={done} onSelectNode={onSelectNode} />
      )}
      <CanStart item={item} actor={actor} onDone={done} onSelectNode={onSelectNode} />
      {checks}
      {settle}
      {called}
    </section>
  );
}

/** How a value from a list reads in one line. */
function brief(value: unknown): string {
  const text = typeof value === "string" ? value : JSON.stringify(value);
  return text.length > 40 ? `${text.slice(0, 39)}…` : text;
}

/** The buttons that take a boundary event's path by hand. */
function BoundaryButtons(props: { options: BoundaryOption[]; busy: boolean; onTake: (b: BoundaryOption) => void }) {
  if (props.options.length === 0) return null;
  return (
    <div className="boundaries">
      <span className="muted small">Boundary events</span>
      {props.options.map((b) => (
        <button
          key={b.node_id}
          className="btn small boundary-take"
          disabled={props.busy}
          title={
            (b.interrupting ? "Ends this state and takes the event's path." : "Adds the event's path; this state stays open.") +
            (b.due_at ? ` Its timer fires at ${new Date(b.due_at).toLocaleString()}.` : "") +
            (b.listens_for ? (b.event_type === "multiple" ? ` It listens for ${b.listens_for}.` : ` It listens for ${b.event_type} '${b.listens_for}'.`) : "")
          }
          onClick={() => {
            if (!b.interrupting || confirm(`Take '${b.name}' now? This ends the state it sits on and whatever runs for it.`)) props.onTake(b);
          }}
        >
          <Icon name={b.event_type === "timer" ? "clock" : b.event_type === "message" || b.event_type === "signal" ? "mail" : "bolt"} size={12} /> {b.name}
          {b.due_at ? <span className="muted"> · {until(b.due_at)}</span> : null}
          {!b.interrupting && <span className="muted"> · adds a path</span>}
        </button>
      ))}
    </div>
  );
}

/** The boundary events of a node, read from the diagram (for states the server lists no options for). */
function boundariesOf(process: Process, item: ItemView, nodeId: string): BoundaryOption[] {
  return process.graph.nodes
    .filter((n: GNode) => n.attached_to === nodeId && eventType(n) !== "compensation")
    .map((n) => {
      const timer = item.tracking.jobs[n.id];
      return {
        node_id: n.id,
        name: n.name || n.id,
        event_type: eventType(n),
        interrupting: n.data?.interrupting !== false,
        due_at: timer?.status === "queued" ? timer.due_at : null,
        listens_for: (eventType(n) === "multiple" ? listensFor(n) : listensFor(n).replace(/^\w+ '(.*)'$/, "$1")) || null,
      };
    });
}

/** The states that only hold others: sub-processes, multi-instance actions, compensations in progress. */
function InsideList(props: { item: ItemView; process: Process; actor: string; onDone: (v: ItemView) => void; onSelectNode: (id: string) => void }) {
  const { item, actor } = props;
  const who = actor || undefined;
  const stop = useMutation({ mutationFn: (visitId: string) => api.stateClose(item.id, visitId, [], who, undefined), onSuccess: props.onDone });
  const take = useMutation({ mutationFn: (x: { visit: string; boundary: string }) => api.boundaryTake(item.id, x.visit, x.boundary, who), onSuccess: props.onDone });
  const what = (v: Visit) => {
    const open = item.tracking.actions.filter((a) => a.instance && a.node_id === v.node_id).length;
    switch (v.meta?.scope) {
      case "multi":
        return `runs once per element: ${open} run${open === 1 ? "" : "s"} open`;
      case "loop":
        return "repeats while its condition holds";
      case "compensation":
        return "undoing what was completed";
      default:
        return "its inner steps are open";
    }
  };
  return (
    <div className="inside-list">
      <h4>Inside</h4>
      <ul>
        {item.tracking.inside.filter((v) => v.meta?.scope !== "adhoc").map((v) => (
          <li key={v.id}>
            <div className="inside-row">
              <button className="link strong" onClick={() => props.onSelectNode(v.node_id)} title="Show in the diagram">
                {v.node_name}
              </button>
              <span className="muted small">{what(v)}</span>
              <span className="spacer" />
              <button
                className="btn small"
                disabled={stop.isPending || take.isPending}
                title="Stops everything inside and moves the item on from here"
                onClick={() => confirm(`Stop everything inside '${v.node_name}' and close it?`) && stop.mutate(v.id)}
              >
                <Icon name="stop" size={12} /> Stop and close
              </button>
            </div>
            <BoundaryButtons
              // While completed work is being undone, the way out is already decided.
              options={v.meta?.scope === "compensation" ? [] : boundariesOf(props.process, item, v.node_id)}
              busy={stop.isPending || take.isPending}
              onTake={(b) => take.mutate({ visit: v.id, boundary: b.node_id })}
            />
          </li>
        ))}
      </ul>
      <ErrorBox error={stop.error ?? take.error} />
    </div>
  );
}

/** An open ad-hoc sub-process: its steps are started from here, in any order, as often as needed. */
function AdHocCard(props: { item: ItemView; process: Process; action: AvailableAction; actor: string; onDone: (v: ItemView) => void; onSelectNode: (id: string) => void }) {
  const { item, action: a, actor } = props;
  const who = actor || undefined;
  const [picked, setPicked] = useState<string[]>([]);
  // Starting a step keeps the view on the sub-process: more steps may follow.
  const client = useQueryClient();
  const start = useMutation({
    mutationFn: (step: string) => api.stepStart(item.id, a.visit_id, step, who),
    onSuccess: (view) => {
      client.setQueryData(["item", item.id], view);
      for (const key of ["overview", "history", "timeline", "items"]) void client.invalidateQueries({ queryKey: [key] });
    },
  });
  const close = useMutation({ mutationFn: (outcomes: string[]) => api.stateClose(item.id, a.visit_id, outcomes, who), onSuccess: props.onDone });
  const take = useMutation({ mutationFn: (boundary: string) => api.boundaryTake(item.id, a.visit_id, boundary, who), onSuccess: props.onDone });
  const busy = start.isPending || close.isPending || take.isPending;
  const node = props.process.graph.nodes.find((n) => n.id === a.node_id);
  const condition = typeof node?.data?.completion_condition === "string" ? node.data.completion_condition.trim() : "";
  const open = item.tracking.actions.filter((x) => item.tracking.current.some((v) => v.id === x.visit_id && v.scope_id === a.visit_id)).length;
  const outcomeLabel = (o: AvailableAction["outcomes"][number]) => (o.name ? `${o.name} → ${o.target_name}` : `→ ${o.target_name}`);
  const closeWith = (outcomes: string[]) => {
    if (confirm(`Close '${a.node_name}'?${open > 0 ? ` Its ${open} open step${open === 1 ? " is" : "s are"} cancelled.` : ""}`)) close.mutate(outcomes);
  };
  return (
    <div className="action-card adhoc">
      <button className="link strong" onClick={() => props.onSelectNode(a.node_id)} title="Show in the diagram">
        {a.node_name}
      </button>
      <StatusPill status="inside" />
      <WaitsFor icon={<Icon name="hand" size={14} />}>
        Ad-hoc: its steps are started here, in any order and as often as needed.{" "}
        {condition ? (
          <>
            It completes when <code>{condition}</code> holds after a step ended.
          </>
        ) : (
          "A person closes it when the work is done."
        )}
      </WaitsFor>
      {a.problem && (
        <WaitsFor icon={<Icon name="warn" size={14} />} tone="danger">
          {a.problem}
        </WaitsFor>
      )}
      <ul className="step-list">
        {a.steps.map((s) => (
          <li key={s.node_id}>
            <button className="link" onClick={() => props.onSelectNode(s.node_id)} title="Show in the diagram">
              {s.name}
            </button>
            <span className="muted small">{s.started === 0 ? "not started yet" : `started ${s.started} time${s.started === 1 ? "" : "s"}`}</span>
            <span className="spacer" />
            <button className="btn small" disabled={busy} aria-label={`Start ${s.name}`} onClick={() => start.mutate(s.node_id)}>
              <Icon name="play" size={12} /> Start
            </button>
          </li>
        ))}
      </ul>
      <div className="action-buttons">
        {a.choose === "none" && (
          <button className="btn small" disabled={busy} onClick={() => closeWith([])} title="Stops what is still open inside and moves the item on">
            <Icon name="check" size={13} /> Close{a.outcomes.length === 1 ? ` ${outcomeLabel(a.outcomes[0])}` : ""}
          </button>
        )}
        {a.choose === "one" &&
          a.outcomes.map((o) => (
            <button key={o.edge_id} className="btn small outcome" disabled={busy} onClick={() => closeWith([o.edge_id])}>
              Close {outcomeLabel(o)}
            </button>
          ))}
        {a.choose === "many" && (
          <>
            {a.outcomes.map((o) => (
              <label key={o.edge_id} className="check">
                <input type="checkbox" checked={picked.includes(o.edge_id)} onChange={(e) => setPicked((p) => (e.target.checked ? [...p, o.edge_id] : p.filter((x) => x !== o.edge_id)))} />
                {outcomeLabel(o)}
              </label>
            ))}
            <button className="btn small" disabled={busy || picked.length === 0} onClick={() => closeWith(picked)}>
              Close with selected
            </button>
          </>
        )}
      </div>
      <BoundaryButtons options={a.boundaries ?? []} busy={busy} onTake={(b) => take.mutate(b.node_id)} />
      <ErrorBox error={start.error ?? close.error ?? take.error} />
    </div>
  );
}

/** How an event sub-process that can start says what starts it. */
function startsOn(s: EventSubOption): ReactNode {
  switch (s.event_type) {
    case "timer":
      return s.due_at ? `its timer, at ${new Date(s.due_at).toLocaleString()} (${until(s.due_at)})` : "its timer";
    case "conditional":
      return (
        <>
          the condition <code>{s.listens_for}</code> becoming true
        </>
      );
    case "multiple":
      // Several definitions: the server says them in words ("signal ping, message poke", or joined by "and").
      return s.listens_for ?? "one of its events";
    case "error":
    case "escalation":
      return s.listens_for ? (
        <>
          {s.event_type} <code>{s.listens_for}</code>
        </>
      ) : (
        `any ${s.event_type}`
      );
    default:
      return (
        <>
          {s.event_type} <code>{s.listens_for}</code>
        </>
      );
  }
}

/** Event sub-processes that can start while the item is where it is. */
function CanStart({ item, actor, onDone, onSelectNode }: { item: ItemView; actor: string; onDone: (v: ItemView) => void; onSelectNode: (id: string) => void }) {
  const subs = item.tracking.event_subs ?? [];
  const client = useQueryClient();
  const start = useMutation({
    mutationFn: (s: EventSubOption) => api.eventSubStart(item.id, s.node_id, s.scope_visit_id, actor || undefined),
    onSuccess: (view, s) => {
      // One that runs beside the rest leaves the view where it is: it may be started again.
      if (s.interrupting) onDone(view);
      else {
        client.setQueryData(["item", item.id], view);
        for (const key of ["overview", "history", "timeline", "items"]) void client.invalidateQueries({ queryKey: [key] });
      }
    },
  });
  if (subs.length === 0) return null;
  const scopeName = (s: EventSubOption) => item.tracking.inside.find((v) => v.id === s.scope_visit_id)?.node_name;
  const where = (s: EventSubOption) => (s.scope_visit_id ? `'${scopeName(s) ?? "its sub-process"}'` : "the rest of the item");
  return (
    <div className="can-start">
      <h4>Can start</h4>
      <ul>
        {subs.map((s) => (
          <li key={`${s.scope_visit_id ?? ""}-${s.node_id}`} className="can-start-row">
            <Icon name={s.event_type === "timer" ? "clock" : s.event_type === "message" || s.event_type === "signal" ? "mail" : "bolt"} size={13} />{" "}
            <button className="link strong" onClick={() => onSelectNode(s.node_id)} title="Show in the diagram">
              {s.name}
            </button>{" "}
            <span className="muted">
              on {startsOn(s)} · {s.interrupting ? "interrupts" : "runs beside"} {where(s)}
            </span>
            {s.can_start !== false && (
              <>
                <span className="spacer" />
                <button
                  className="btn small"
                  disabled={start.isPending}
                  aria-label={`Start ${s.name}`}
                  title={s.interrupting ? `Starts it by hand, as if its event had happened: everything else in ${where(s)} is stopped` : "Starts it by hand, as if its event had happened"}
                  onClick={() => {
                    if (!s.interrupting || confirm(`Start '${s.name}' now? It stops everything else in ${where(s)}.`)) start.mutate(s);
                  }}
                >
                  <Icon name="play" size={12} /> Start
                </button>
              </>
            )}
          </li>
        ))}
      </ul>
      <ErrorBox error={start.error} />
    </div>
  );
}

function CalledItems({ item }: { item: ItemView }) {
  return (
    <div className="called-items">
      <h4>Called items</h4>
      <ul>
        {item.tracking.children.map((c) => (
          <li key={c.item_id}>
            <Link to={`/items/${c.item_id}`} className="strong">
              {c.name}
            </Link>{" "}
            <ItemPill status={c.status} outcome={c.outcome} />
          </li>
        ))}
      </ul>
    </div>
  );
}

function LogLink({ job, children }: { job: Job; children?: ReactNode }) {
  const url = api.jobLogUrl(job);
  if (!url) return null;
  return (
    <a href={url} target="_blank" rel="noreferrer" className="log-link">
      <Icon name="external" size={12} /> {children ?? "Log"}
    </a>
  );
}

/** One line saying who the state is waiting for. */
function WaitsFor({ icon, tone, children }: { icon: ReactNode; tone?: "warn" | "danger"; children: ReactNode }) {
  return (
    <div className={`waits-for ${tone ?? ""}`}>
      {icon}
      <span>{children}</span>
    </div>
  );
}

/** A pinned item: which snapshot it runs on, and which of its definitions were edited since. */
function SnapshotBanner({ snapshot }: { snapshot: NonNullable<ItemView["snapshot"]> }) {
  const changed = [...snapshot.processes, ...snapshot.decisions].filter((d) => d.changed_since);
  return (
    <div className="banner pinned" title={`SHA-256 of its manifest: ${snapshot.digest}. Each pinned definition is checked against its own SHA-256 before use.`}>
      <Icon name="copy" />
      <div>
        <strong>Pinned</strong> to the definitions it started with ({dateTime(snapshot.created_at)}, <code>{snapshot.digest.slice(0, 12)}</code>). The diagram
        here is that one.{" "}
        {changed.length === 0 ? (
          <span className="muted">Nothing was edited since.</span>
        ) : (
          <span>
            Edited since, without effect on this item:{" "}
            {changed
              .map((d) => (d.current_version != null ? `${d.name} (v${d.version} → v${d.current_version})` : `${d.name} (deleted)`))
              .join(", ")}
            .
          </span>
        )}
      </div>
    </div>
  );
}

function ActionCard(props: {
  item: ItemView;
  action: AvailableAction;
  category: string;
  actor: string;
  onDone: (v: ItemView) => void;
  onJobChanged: () => void;
  onSelectNode: (id: string) => void;
}) {
  const { item, action: a, actor } = props;
  const [note, setNote] = useState("");
  const [picked, setPicked] = useState<string[]>([]);
  const who = actor || undefined;
  const start = useMutation({ mutationFn: () => api.stateStart(item.id, a.visit_id, who), onSuccess: props.onDone });
  const close = useMutation({
    mutationFn: (how: { outcomes: string[]; variables?: Variables }) =>
      api.stateClose(item.id, a.visit_id, how.outcomes, who, note.trim() || undefined, how.variables),
    onSuccess: props.onDone,
  });
  const advance = useMutation({ mutationFn: () => api.itemAdvance(item.id, who), onSuccess: props.onDone });
  const take = useMutation({ mutationFn: (boundary: string) => api.boundaryTake(item.id, a.visit_id, boundary, who, note.trim() || undefined), onSuccess: props.onDone });
  const retry = useMutation({ mutationFn: (id: string) => api.jobRetry(id, who), onSuccess: props.onJobChanged });
  const cancel = useMutation({ mutationFn: (id: string) => api.jobCancel(id, who), onSuccess: props.onJobChanged });
  const busy = start.isPending || close.isPending || advance.isPending || retry.isPending || cancel.isPending || take.isPending;
  const hears = a.listens ?? [];
  const child = a.child;
  const outcomeLabel = (o: AvailableAction["outcomes"][number]) => (o.name ? `${o.name} → ${o.target_name}` : `→ ${o.target_name}`);

  const job = a.job;
  // A job that asks a worker for the conditions on the state's flows, which are written in a scripting language.
  const asking = job?.kind === "command" && job.spec?.conditions === true;
  // Or for a condition of the state itself: of its loop, of its completion, of the event it waits for.
  const own = asking && typeof job?.spec?.asks === "string" ? job.spec.asks : "";
  const asked = own === "loop" ? "its loop condition" : own === "completion" ? "its completion condition" : own ? "its condition" : "the conditions on its flows";
  const command = job?.kind === "command" ? job : null;
  const timer = job?.kind === "timer" ? job : null;
  const open = !!job && (job.status === "queued" || job.status === "running");
  // The command did not give a result: closing by hand has to say whether the work passed.
  // Not for a command with a result contract: only its result, or a reconciliation, may say how it went.
  const contracted = !!command?.spec?.result;
  const byHand = !!command && !asking && !contracted && command.status !== "succeeded" && a.choose === "none";
  const inDoubt = command?.recovery === "unresolved";
  const result = (ok: boolean): Variables => ({ [a.node_id]: { ok, manual: true, actor } });
  const tone = a.problem ? "problem" : a.action;
  // What the step asks a person to hand in and has not been given yet: closing is refused until then.
  // Artifacts not handed in yet, and what is ticked or answered with the close (on the run's page).
  const missing = (a.asks ?? []).filter((k) => k.required && ((k.type ?? "artifact") !== "artifact" || k.documents.length === 0)).map((k) => k.name);

  return (
    <div className={`action-card ${tone}`}>
      <button className="link strong" onClick={() => props.onSelectNode(a.node_id)} title="Show in the diagram">
        {a.node_name}
      </button>
      <StatusPill status={a.action === "start" ? "pending" : "active"} />
      {a.instance && (
        <div className="instance-line small">
          {a.instance.of === "loop" ? `Run ${a.instance.index + 1} of a loop` : `Run ${a.instance.index + 1} of ${a.instance.total ?? "?"}`}
          {a.instance.element !== undefined && a.instance.of === "multi" && (
            <>
              {" · "}
              <code title={JSON.stringify(a.instance.element)}>{brief(a.instance.element)}</code>
            </>
          )}
        </div>
      )}

      {a.action === "start" && (
        <WaitsFor icon={<Icon name="hand" size={14} />}>
          Waits for someone to start it{a.performer === "worker" ? "; a worker then runs its command" : ""}.
        </WaitsFor>
      )}
      {(a.asks ?? []).length > 0 && (
        <WaitsFor icon={<Icon name="upload" size={14} />} tone={missing.length > 0 ? "warn" : undefined}>
          {missing.length > 0 ? `Asks for ${missing.join(", ")} before it is closed` : `What it asks for (${(a.asks ?? []).map((k) => k.name).join(", ")}) is handed in`}:{" "}
          <Link to={`/runs/${item.id}`}>{missing.length > 0 ? "give it on the run's page" : "see it on the run's page"}</Link>.
        </WaitsFor>
      )}
      {a.action === "close" && command?.status === "queued" && (
        <>
          <WaitsFor icon={<Icon name="gear" size={14} />}>
            Waits for a worker{asking ? ` to evaluate ${asked}` : ""}: queued for pool <code>{command.pool}</code> {ago(command.created_at)}
            {command.attempt > 0 ? `, after ${command.attempt} attempt${command.attempt > 1 ? "s" : ""}` : ""}.
          </WaitsFor>
        </>
      )}
      {a.action === "close" && command?.status === "running" && (
        <WaitsFor icon={<Spinner />}>
          {asking ? "Worker" : "Running on worker"} <code>{command.worker}</code>
          {asking ? ` is evaluating ${asked}` : ""}, attempt {command.attempt} of {command.max_attempts}, since {ago(command.started_at)}.
        </WaitsFor>
      )}
      {a.action === "close" && command?.status === "failed" && (
        <WaitsFor icon={<Icon name="warn" size={14} />} tone="danger">
          {own
            ? own.startsWith("event")
              ? "A worker could not evaluate its condition. It is asked again when the variables change; retry, or close the state by hand."
              : `A worker could not evaluate ${asked}: retry, or close the state by hand to go on.`
            : asking
              ? "The conditions on its flows could not be evaluated: retry, or pick the outcome by hand."
              : inDoubt
                ? "A protected command may have had its effect, and nothing says how it ended."
                : "The command failed and waits for a person."}{" "}
          {command.error}
        </WaitsFor>
      )}
      {command && !asking && <JobRecovery key={`${command.id}-${command.recovery}`} job={command} itemId={item.id} actor={actor} onDone={props.onJobChanged} />}
      {a.request && <RequestPanel key={`${a.request.id}-${a.request.status}`} request={a.request} itemId={item.id} actor={actor} onDone={props.onJobChanged} />}
      {a.action === "close" && command?.status === "cancelled" && (
        <WaitsFor icon={<Icon name="stop" size={14} />} tone="warn">
          {own
            ? `Evaluating ${asked} was cancelled: retry, or close the state by hand.`
            : asking
              ? "Evaluating the conditions was cancelled; a person picks the outcome."
              : "The command was cancelled; the state waits for a person."}{" "}
          {command.error}
        </WaitsFor>
      )}
      {a.action === "close" && command?.status === "succeeded" && !a.problem && !asking && (
        <WaitsFor icon={<Icon name="person" size={14} />}>
          The command finished with exit code {command.exit_code}. A person picks where the item goes next.
        </WaitsFor>
      )}
      {a.action === "close" && timer && timer.status === "queued" && (
        <WaitsFor icon={<Icon name="clock" size={14} />}>
          Waits for its timer: fires at {timer.due_at ? new Date(timer.due_at).toLocaleTimeString() : "–"} ({until(timer.due_at)}).
        </WaitsFor>
      )}
      {a.action === "close" && timer && timer.status !== "queued" && timer.status !== "succeeded" && (
        <WaitsFor icon={<Icon name="warn" size={14} />} tone="danger">
          The timer did not move the item on. {timer.error}
        </WaitsFor>
      )}
      {a.action === "close" &&
        hears.map((h) => (
          <WaitsFor key={h.id} icon={<Icon name="mail" size={14} />}>
            Waits for {h.kind} <code>{h.name}</code>
            {h.key ? (
              <>
                {" with key "}
                <code>{h.key}</code>
              </>
            ) : null}
            {h.node_id !== a.node_id ? ` (${h.node_name})` : ""}.
          </WaitsFor>
        ))}
      {a.action === "close" && child && (
        <WaitsFor icon={<Icon name="call" size={14} />}>
          Waits for the called item <Link to={`/items/${child.item_id}`}>{child.name}</Link> <ItemPill status={child.status} outcome={child.outcome} />
        </WaitsFor>
      )}
      {a.action === "close" && !job && !a.problem && hears.length === 0 && !child && !a.request && (
        <WaitsFor icon={<Icon name={a.performer === "person" ? "person" : a.performer === "event" ? "mail" : "clock"} size={14} />}>
          {a.performer === "event"
            ? props.category === "gate"
              ? "Waits for the first of the events that follow it; a person can pick one."
              : "Waits until its condition holds, or a person says it happened."
            : props.category === "gate"
              ? "Manual decision: a person picks the outcome."
              : props.category === "event"
                ? "Waits for a person (or an API call) to say it happened."
                : "Manual action: a person does the work and closes it."}
        </WaitsFor>
      )}
      {a.problem && !(command?.status === "failed") && (
        <WaitsFor icon={<Icon name="warn" size={14} />} tone="danger">
          {a.problem}
        </WaitsFor>
      )}
      {job && <LogLink job={job}>Log of the last attempt</LogLink>}

      {a.action === "start" ? (
        <div className="action-buttons">
          <button className="btn primary small" onClick={() => start.mutate()} disabled={busy}>
            <Icon name="play" size={13} /> Start
          </button>
        </div>
      ) : (
        <>
          {job && (job.status === "failed" || job.status === "cancelled" || open) && (
            <div className="action-buttons">
              {(job.status === "failed" || job.status === "cancelled") && !job.recovery && (
                <button className="btn primary small" onClick={() => retry.mutate(job.id)} disabled={busy} title="Put the job back in the queue">
                  <Icon name="refresh" size={13} /> Retry
                </button>
              )}
              {open && command && (
                <button className="btn small" onClick={() => cancel.mutate(job.id)} disabled={busy} title="Stop the job; the state stays open">
                  <Icon name="stop" size={13} /> Cancel
                </button>
              )}
            </div>
          )}
          {a.problem && (!command || command.status === "succeeded") && (
            <div className="action-buttons">
              <button className="btn small" onClick={() => advance.mutate()} disabled={busy} title="Let the engine evaluate the conditions again">
                <Icon name="refresh" size={13} /> Check again
              </button>
            </div>
          )}
          <input className="note-input" value={note} onChange={(e) => setNote(e.target.value)} placeholder="Reason or remark (optional)" aria-label={`Note for closing ${a.node_name}`} />
          <div className="action-buttons">
            {byHand && (
              <>
                <span className="muted small by-hand">Close by hand, as</span>
                <button className="btn small" onClick={() => close.mutate({ outcomes: [], variables: result(true) })} disabled={busy} title={`Records ${a.node_id}.ok = true and moves the item on`}>
                  <Icon name="check" size={13} /> Passed
                </button>
                <button className="btn small" onClick={() => close.mutate({ outcomes: [], variables: result(false) })} disabled={busy} title={`Records ${a.node_id}.ok = false and moves the item on`}>
                  <Icon name="x" size={13} /> Failed
                </button>
              </>
            )}
            {!byHand && a.choose === "none" && (
              <button
                className={`btn small ${timer || hears.length > 0 || child ? "" : "primary"}`}
                onClick={() => {
                  if (child && child.status !== "completed" && !confirm(`Close '${a.node_name}' by hand? The called item '${child.name}' is cancelled.`)) return;
                  close.mutate({ outcomes: [] });
                }}
                disabled={busy}
                title={hears.length > 0 ? "Says the event happened, without a message" : child ? "Stops waiting for the called item" : undefined}
              >
                <Icon name="check" size={13} /> {timer ? "Close now" : hears.length > 0 ? "Deliver by hand" : child ? "Close by hand" : a.instance ? "Close this run" : "Close"}
                {a.outcomes.length === 1 && !a.instance ? ` ${outcomeLabel(a.outcomes[0])}` : ""}
              </button>
            )}
            {a.choose === "one" &&
              a.outcomes.map((o) => (
                <button key={o.edge_id} className="btn small outcome" onClick={() => close.mutate({ outcomes: [o.edge_id] })} disabled={busy}>
                  {outcomeLabel(o)}
                </button>
              ))}
            {a.choose === "many" && (
              <>
                {a.outcomes.map((o) => (
                  <label key={o.edge_id} className="check">
                    <input
                      type="checkbox"
                      checked={picked.includes(o.edge_id)}
                      onChange={(e) => setPicked((p) => (e.target.checked ? [...p, o.edge_id] : p.filter((x) => x !== o.edge_id)))}
                    />
                    {outcomeLabel(o)}
                  </label>
                ))}
                <button className="btn primary small" onClick={() => close.mutate({ outcomes: picked })} disabled={busy || picked.length === 0}>
                  Close with selected
                </button>
              </>
            )}
          </div>
          <BoundaryButtons options={a.boundaries ?? []} busy={busy} onTake={(b) => take.mutate(b.node_id)} />
        </>
      )}
      <ErrorBox error={start.error ?? close.error ?? advance.error ?? retry.error ?? cancel.error ?? take.error} />
    </div>
  );
}

/** What the process knows about the item: inputs, results of commands, values people set. */
function VariablesPanel({ item }: { item: ItemView }) {
  const client = useQueryClient();
  const [actor] = useActor();
  const [editing, setEditing] = useState<string | null>(null);
  const [draft, setDraft] = useState("");
  const [name, setName] = useState("");
  const [value, setValue] = useState("");
  const save = useMutation({
    mutationFn: (change: Variables) => api.itemUpdate(item.id, { variables: change, actor: actor || undefined }),
    onSuccess: (view) => {
      client.setQueryData(["item", item.id], view);
      setEditing(null);
      setName("");
      setValue("");
      void client.invalidateQueries({ queryKey: ["overview"] });
    },
  });
  const entries = Object.entries(item.variables ?? {}).sort(([a], [b]) => a.localeCompare(b));
  const pretty = (v: unknown) => (typeof v === "object" && v !== null ? JSON.stringify(v, null, 1) : showValue(v));
  return (
    <div className="props">
      <h3>Variables</h3>
      <p className="muted small">
        What the process knows about this item. Commands read them, conditions on gates decide with them. The result of a command is kept
        under the id of its action, e.g. <code>checks.ok</code>.
      </p>
      {entries.length === 0 && <p className="muted">No variable is set.</p>}
      <ul className="variables">
        {entries.map(([key, v]) => (
          <li key={key}>
            <div className="var-head">
              <code className="var-name">{key}</code>
              <span className="spacer" />
              <button
                className="icon-btn"
                aria-label={`Edit ${key}`}
                title="Edit"
                onClick={() => {
                  setEditing(editing === key ? null : key);
                  setDraft(typeof v === "object" && v !== null ? JSON.stringify(v, null, 1) : showValue(v));
                }}
              >
                <Icon name="code" size={14} />
              </button>
              <button
                className="icon-btn"
                aria-label={`Remove ${key}`}
                title="Remove"
                onClick={() => confirm(`Remove the variable '${key}'?`) && save.mutate({ [key]: null })}
              >
                <Icon name="trash" size={14} />
              </button>
            </div>
            {editing === key ? (
              <form
                className="var-edit"
                onSubmit={(e) => {
                  e.preventDefault();
                  save.mutate({ [key]: parseValue(draft) });
                }}
              >
                <textarea className="mono" value={draft} rows={Math.min(8, draft.split("\n").length + 1)} spellCheck={false} aria-label={`Value of ${key}`} onChange={(e) => setDraft(e.target.value)} autoFocus />
                <div className="action-buttons">
                  <button className="btn primary small" disabled={save.isPending}>
                    Save
                  </button>
                  <button type="button" className="btn small" onClick={() => setEditing(null)}>
                    Cancel
                  </button>
                </div>
              </form>
            ) : (
              <pre className="var-value mono">{pretty(v)}</pre>
            )}
          </li>
        ))}
      </ul>
      <form
        className="var-add"
        onSubmit={(e) => {
          e.preventDefault();
          if (name.trim() && value.trim() !== "") save.mutate({ [name.trim()]: parseValue(value) });
        }}
      >
        <h4>Set a variable</h4>
        <div className="var-row">
          <input className="var-key mono" value={name} placeholder="name" aria-label="Variable name" spellCheck={false} onChange={(e) => setName(e.target.value)} />
          <input className="mono" value={value} placeholder="value" aria-label="Variable value" spellCheck={false} onChange={(e) => setValue(e.target.value)} />
          <button className="btn small" disabled={!name.trim() || value.trim() === "" || save.isPending}>
            Set
          </button>
        </div>
        <p className="muted small">
          Numbers, <code>true</code>, <code>false</code> and JSON are taken as such; anything else is text. Gates waiting on a variable are
          decided as soon as it is set.
        </p>
      </form>
      <ErrorBox error={save.error} />
    </div>
  );
}

/** A job's state in a word. A command that ended with a non-zero exit code that counts as a result did not pass. */
function jobLabel(job: Job): [string, string] {
  if (job.kind === "command" && job.spec?.conditions && job.status === "succeeded") return ["conditions evaluated", "succeeded"];
  if (job.kind === "command" && job.status === "succeeded") return job.exit_code === 0 ? ["passed", "succeeded"] : ["did not pass", "cancelled"];
  if (job.kind === "timer" && job.status === "succeeded") return ["fired", "succeeded"];
  return [job.status, job.status];
}

function JobLine({ job }: { job: Job }) {
  const [label, tone] = jobLabel(job);
  const seconds = job.started_at && job.finished_at ? (new Date(job.finished_at).getTime() - new Date(job.started_at).getTime()) / 1000 : null;
  return (
    <li className={`job job-${job.status}`}>
      <div>
        <span className={`pill pill-job-${tone}`}>{label}</span>{" "}
        {job.kind === "timer" ? (
          <>timer, due {dateTime(job.due_at)}</>
        ) : (
          <>
            run {job.run}
            {job.attempt > 1 ? `, attempt ${job.attempt}` : ""}
            {job.worker ? (
              <>
                {" · worker "}
                <code>{job.worker}</code>
              </>
            ) : (
              <>
                {" · pool "}
                <code>{job.pool}</code>
              </>
            )}
            {job.exit_code !== null && ` · exit code ${job.exit_code}`}
            {seconds !== null && ` · ${seconds < 10 ? `${seconds.toFixed(1)}s` : duration(seconds)}`}
          </>
        )}{" "}
        <LogLink job={job} />
      </div>
      {job.error && <div className="job-error small">{job.error}</div>}
    </li>
  );
}

function NodeDetails({ item, process, nodeId }: { item: ItemView; process: Process; nodeId: string }) {
  const node = process.graph.nodes.find((n) => n.id === nodeId);
  const history = useQuery({ queryKey: ["history", item.id], queryFn: () => api.itemHistory(item.id), refetchInterval: 6_000 });
  if (!node) return null;
  const track = item.tracking.nodes[nodeId];
  const visits: Visit[] = (history.data?.visits ?? []).filter((v) => v.node_id === nodeId);
  const resolved = process.resolved[nodeId];
  const flows = resolved?.category !== "artifact" && resolved?.category !== "container";
  // Every job of this node, newest first; until the history has loaded, at least the latest one.
  const latest = item.tracking.jobs?.[nodeId];
  const fromHistory = (history.data?.jobs ?? []).filter((j) => j.node_id === nodeId);
  const jobs = [...(fromHistory.length ? fromHistory : latest ? [latest] : [])]
    .map((j) => (latest && j.id === latest.id ? latest : j))
    .reverse();
  const people = (v: Visit) => [...new Set([v.start_actor, v.close_actor].filter((a) => a && a !== ENGINE))];
  return (
    <section>
      <h3>{node.name || node.id}</h3>
      {node.description && <p className="muted">{node.description}</p>}
      {flows && (
        <>
          <p className="small">
            {track ? (
              <>
                <StatusPill status={track.status === "active" && track.holds_inner ? "inside" : track.status} /> entered {track.visits} time
                {track.visits > 1 ? "s" : ""}, {duration(track.total_seconds)} in total
                {track.interrupted > 0 ? `, interrupted ${track.interrupted} time${track.interrupted > 1 ? "s" : ""}` : ""}
              </>
            ) : (
              <span className="muted">Not reached yet.</span>
            )}
          </p>
          {(timerDuration(node) || listensFor(node)) && (
            <p className="small muted">
              <Icon name={timerDuration(node) ? "clock" : "mail"} size={12} />{" "}
              {timerDuration(node) ? `Fires ${timerText(node)}` : `Listens for ${listensFor(node)}`}
              {node.attached_to ? ` while '${process.graph.nodes.find((n) => n.id === node.attached_to)?.name ?? node.attached_to}' is open` : ""}
              {node.kind === "bpmn:boundaryEvent" ? (node.data?.interrupting === false ? "; does not interrupt it." : "; interrupts it.") : "."}
            </p>
          )}
          {node.run?.command && (
            <div className="command-box">
              <h4>
                <Icon name="gear" size={13} /> Command
              </h4>
              <pre className="mono">{node.run.command.trim()}</pre>
              <p className="muted small">
                Run by a worker of pool <code>{node.run.pool?.trim() || "default"}</code>
                {node.run.dir ? (
                  <>
                    {" in "}
                    <code>{node.run.dir}</code>
                  </>
                ) : null}
                {node.run.allow_failure ? "; a non-zero exit code is a result" : ""}. Its result is kept in the variable <code>{node.id}</code>.
              </p>
            </div>
          )}
          {scriptOf(node) && (
            <div className="command-box">
              <h4>
                <Icon name="gear" size={13} /> Script ({String(node.data?.script_format || "sh")})
              </h4>
              <pre className="mono">{scriptOf(node).trim()}</pre>
              <p className="muted small">
                Run by a worker of pool <code>{node.run?.pool?.trim() || "default"}</code>. What it writes to <code>$TG_OUTPUT</code> becomes variables; how the run went is
                kept in the variable <code>{node.id}</code>.
              </p>
            </div>
          )}
          {jobs.length > 0 && (
            <>
              <h4>{node.run?.command || scriptOf(node) ? "Runs" : "Jobs"}</h4>
              <ul className="jobs">
                {jobs.map((j) => (
                  <JobLine key={j.id} job={j} />
                ))}
              </ul>
            </>
          )}
          {visits.length > 0 && (
            <ol className="visits">
              {visits.map((v, i) => (
                <li key={v.id}>
                  <span className="visit-n">#{i + 1}</span>
                  <span>
                    {dateTime(v.started_at ?? v.entered_at)}
                    {v.closed_at ? ` · ${duration(v.duration_seconds)}` : v.status === "pending" ? " · awaiting start" : " · ongoing"}
                    {v.meta?.instance && <span className="muted"> · run {v.meta.instance.index + 1}{v.meta.instance.total ? ` of ${v.meta.instance.total}` : ""}</span>}
                    {v.outcome_label && <span className="outcome-tag">{v.outcome_label}</span>}
                    {v.meta?.ended && (
                      <span className="ended-tag" title={v.meta.why ?? ""}>
                        {v.meta.ended}
                      </span>
                    )}
                    {people(v).length > 0 && <span className="muted"> · {people(v).join(", ")}</span>}
                    {v.close_actor === ENGINE && <span className="by-engine"> · closed by the engine</span>}
                  </span>
                </li>
              ))}
            </ol>
          )}
        </>
      )}
      <Attachments target={{ item_id: item.id }} nodeId={nodeId} label={node.name || "this state"} />
    </section>
  );
}

function History(props: {
  itemId: string;
  onSelectNode: (id: string) => void;
  visit: string[];
  onVisit: (path: string[], node: string) => void;
  refresh: unknown;
}) {
  const { itemId, onSelectNode } = props;
  const history = useQuery({ queryKey: ["history", itemId], queryFn: () => api.itemHistory(itemId), refetchInterval: 6_000 });
  const events = [...(history.data?.events ?? [])].reverse();
  const loadSteps = useCallback(
    async (scope: string | null, cursor: Cursor, target?: string) => {
      const page = await api.itemTrace(itemId, scope, typeof cursor === "number" ? cursor : null, 200, target);
      return { visits: page.visits, next: page.next_after_seq, previous: page.has_previous ? { cursor: page.previous_after_seq } : undefined };
    },
    [itemId],
  );
  return (
    <div className="props">
      <h3>States</h3>
      <p className="muted small">What the item went through; a sub-process or a repeated action opens to show its own states.</p>
      <StepTree
        label="States"
        load={loadSteps}
        refresh={props.refresh}
        when={dateTime}
        selected={props.visit[props.visit.length - 1] ?? null}
        openFirst={props.visit.slice(0, -1)}
        onSelect={(row, path) => props.onVisit(path, row.node_id)}
        child={(item) => <Link to={`/items/${item}`}>its own item</Link>}
      />
      <h3>Trace</h3>
      <p className="muted small">Everything that happened to this item, newest first.</p>
      <ErrorBox error={history.error} />
      <ol className="timeline">
        {events.map((e, i) => (
          <li key={`${e.at}-${i}`} className={`event event-${e.kind}${/ was (interrupted|terminated|cancelled|error)\b/.test(e.text) ? " event-interrupted" : ""}`}>
            <span className="event-dot" />
            <div>
              <div className="event-text">
                {e.kind === "note" ? (
                  <>
                    <Icon name="note" size={13} /> {e.text}
                  </>
                ) : e.kind === "job" ? (
                  <>
                    <Icon name="gear" size={13} /> {e.text}
                  </>
                ) : e.kind === "event" ? (
                  <>
                    <Icon name="mail" size={13} /> {e.text}
                  </>
                ) : e.kind === "child" ? (
                  <>
                    <Icon name="call" size={13} /> {e.text}
                  </>
                ) : (
                  e.text
                )}
              </div>
              <div className="muted small">
                {dateTime(e.at)}
                {e.actor === ENGINE ? (
                  <span className="by-engine"> · by the engine</span>
                ) : e.actor ? (
                  <>
                    {" · "}
                    {e.kind === "job" ? "worker " : ""}
                    <span className="actor-name">{e.actor}</span>
                  </>
                ) : null}
                {e.node_id && (e.kind === "note" || e.kind === "document") && (
                  <>
                    {" · on "}
                    <button className="link" onClick={() => onSelectNode(e.node_id!)}>
                      {e.node_name ?? e.node_id}
                    </button>
                  </>
                )}
              </div>
            </div>
          </li>
        ))}
      </ol>
    </div>
  );
}
