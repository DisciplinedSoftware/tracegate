import { useEffect, useMemo, useState } from "react";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { Link } from "react-router-dom";
import { useProject } from "../project";
import { ResourcesPanel } from "../components/ResourcesPanel";
import {
  api,
  type Delivery,
  type OverviewRow,
  type Receiver,
  type StateRef,
  type StorageCollect,
  type StorageVerify,
  type Variables,
  type Workers,
} from "../api";
import { ErrorBox, Icon, ItemPill, Modal, Spinner, ago, duration, useActor } from "../util";

/** Who a state is waiting for, in a few words. */
function WaitsFor({ state }: { state: StateRef }) {
  if (state.status === "pending") return <span className="waits"><Icon name="hand" size={12} /> awaiting start</span>;
  if (state.status === "waiting") return <span className="waits">waiting at join</span>;
  if (state.recovery === "unresolved" || state.recovery === "blocked") {
    return (
      <span className="waits danger" title="A protected command may have had its effect and nothing says how it ended. Nothing runs it again by itself: a person reconciles it with evidence on the item's page.">
        <Icon name="warn" size={12} /> {state.recovery === "blocked" ? "blocked" : "in doubt: reconcile"}
      </span>
    );
  }
  if (state.request) {
    const r = state.request;
    const label =
      r.status === "pending"
        ? `waiting for a '${r.type}' responder`
        : r.status === "claimed"
          ? `taken by ${r.owner ?? "?"}, not acknowledged`
          : r.status === "running"
            ? `running outside${r.external_run_id ? ` as ${r.external_run_id}` : ""}`
            : r.status.replace("_", " ");
    const tone = r.recovery === "blocked" || r.status === "cancel_requested" ? "warn" : "";
    return (
      <span
        className={`waits ${tone}`}
        title="An external action: the request waits for a responder outside Tracegate. No worker is held and there is no time limit unless a timer boundary event says so."
      >
        <Icon name="external" size={12} /> {label}
      </span>
    );
  }
  if (state.job_status && state.performer !== "timer") {
    const tone = state.job_status === "failed" ? "danger" : state.job_status === "cancelled" ? "warn" : "";
    return (
      <span className={`waits ${tone}`}>
        {state.job_status === "running" ? <Spinner /> : <Icon name="gear" size={12} />} worker: {state.job_status}
      </span>
    );
  }
  if (state.performer === "timer") return <span className="waits"><Icon name="clock" size={12} /> timer</span>;
  if (state.child) {
    return (
      <span className="waits">
        <Icon name="call" size={12} /> called item <Link to={`/items/${state.child.item_id}`}>{state.child.name}</Link>
      </span>
    );
  }
  if (state.performer === "process") return <span className="waits"><Icon name="call" size={12} /> another process</span>;
  if (state.performer === "event") {
    const names = state.listens_for ?? [];
    return (
      <span className="waits">
        <Icon name="mail" size={12} /> {names.length ? names.map((n) => `'${n}'`).join(" or ") : "an event"}
      </span>
    );
  }
  if (state.performer === "person") return <span className="waits"><Icon name="person" size={12} /> a person</span>;
  if (state.performer === "worker") return <span className="waits"><Icon name="gear" size={12} /> worker</span>;
  if (state.performer === "engine") return <span className="waits danger"><Icon name="warn" size={12} /> not decided</span>;
  return null;
}

/** Workers and the queues they serve. */
function megabytes(n: number): string {
  if (n < 1024 * 1024) return `${(n / 1024).toFixed(1)} kB`;
  if (n < 1024 * 1024 * 1024) return `${(n / 1024 / 1024).toFixed(1)} MB`;
  return `${(n / 1024 / 1024 / 1024).toFixed(2)} GB`;
}

/**
 * What the stored files take, what is kept as evidence, and a cleanup that is always shown as a
 * dry run first: only content nothing refers to any more is removed.
 */
function StoragePanel() {
  const qc = useQueryClient();
  const usage = useQuery({ queryKey: ["storage"], queryFn: api.storageUsage, refetchInterval: 60_000 });
  const [plan, setPlan] = useState<StorageCollect | null>(null);
  const [check, setCheck] = useState<StorageVerify | null>(null);
  const preview = useMutation({ mutationFn: () => api.storageCollect(true), onSuccess: setPlan });
  const collect = useMutation({
    mutationFn: () => api.storageCollect(false),
    onSuccess: () => {
      setPlan(null);
      void qc.invalidateQueries({ queryKey: ["storage"] });
    },
  });
  const verify = useMutation({ mutationFn: api.storageVerify, onSuccess: setCheck });
  const u = usage.data;
  if (!u) return null;
  return (
    <section className="storage-panel" aria-label="Storage">
      <h2>
        Storage <span className="muted small">{megabytes(u.bytes)} in {u.blobs} file{u.blobs === 1 ? "" : "s"}</span>
      </h2>
      <p className="small">
        {megabytes(u.referenced.bytes)} kept for documents and evidence ({u.evidence_records} evidence record
        {u.evidence_records === 1 ? "" : "s"}, never removed); {megabytes(u.unreferenced.bytes)} no longer referred to
        {u.uploads.count > 0 ? `; ${u.uploads.count} unfinished upload${u.uploads.count === 1 ? "" : "s"} (${megabytes(u.uploads.bytes)})` : ""}.
      </p>
      {u.missing.length > 0 && (
        <p className="hint danger small">
          <Icon name="warn" size={13} /> {u.missing.length} stored file{u.missing.length === 1 ? " is" : "s are"} missing from the disk.
        </p>
      )}
      <div className="storage-actions">
        <button className="btn small" onClick={() => preview.mutate()} disabled={preview.isPending}>
          Check what cleanup would remove
        </button>
        <button className="btn small" onClick={() => verify.mutate()} disabled={verify.isPending}>
          {verify.isPending ? "Reading every file…" : "Verify stored files"}
        </button>
      </div>
      <ErrorBox error={preview.error ?? collect.error ?? verify.error} />
      {plan && (
        <div className="storage-plan" role="status">
          {plan.blobs.length === 0 && plan.uploads.length === 0 ? (
            <p className="small">Nothing to remove: every stored file is referred to, or was stored within the last hour.</p>
          ) : (
            <>
              <p className="small">
                Cleanup would remove {plan.blobs.length} file{plan.blobs.length === 1 ? "" : "s"} nothing refers to ({megabytes(plan.bytes)})
                {plan.uploads.length > 0 ? ` and ${plan.uploads.length} abandoned upload${plan.uploads.length === 1 ? "" : "s"}` : ""}.
              </p>
              <ul className="small mono">
                {plan.blobs.slice(0, 10).map((b) => (
                  <li key={b.sha256}>
                    {b.sha256.slice(0, 16)}… {megabytes(b.size)}
                  </li>
                ))}
              </ul>
              <button className="btn small danger" onClick={() => collect.mutate()} disabled={collect.isPending}>
                Remove them
              </button>
            </>
          )}
        </div>
      )}
      {check && (
        <p className={`small ${check.intact ? "" : "hint danger"}`} role="status">
          {check.intact
            ? `All ${check.checked} stored file${check.checked === 1 ? "" : "s"} still have their SHA-256.`
            : `${check.damaged.length} of ${check.checked} stored files are damaged or missing: ${check.damaged
                .map((d) => d.referred_by.join(", "))
                .join("; ")}.`}
        </p>
      )}
    </section>
  );
}

function WorkersPanel({ data }: { data: Workers }) {
  const online = data.workers.filter((w) => w.online);
  const queued = data.pools.reduce((n, p) => n + p.queued, 0);
  const unserved = data.pools.filter((p) => p.queued > 0 && p.workers_online === 0);
  if (data.workers.length === 0 && data.pools.length === 0) {
    return (
      <section className="workers-panel quiet">
        <h2>Workers</h2>
        <p className="muted small">
          No worker has asked for work yet. The commands of actions run on this computer, by Tracegate&rsquo;s own workers (every pool,
          unless Tracegate was started with <code>--pool</code>); none run when it was started with <code>--workers 0</code>.
        </p>
      </section>
    );
  }
  return (
    <section className="workers-panel">
      <h2>
        Workers <span className="muted small">{online.length} online{data.workers.length > online.length ? `, ${data.workers.length - online.length} offline` : ""}</span>
      </h2>
      {online.length === 0 && (
        <p className="hint danger small">
          <Icon name="warn" size={13} /> No worker of Tracegate is running{queued > 0 ? `: ${queued} queued job${queued > 1 ? "s" : ""} will not run until Tracegate is started with workers (not with --workers 0)` : ""}.
        </p>
      )}
      {online.length > 0 &&
        unserved.map((p) => (
          <p key={p.pool} className="hint danger small">
            <Icon name="warn" size={13} /> {p.queued} job{p.queued > 1 ? "s are" : " is"} queued for pool <code>{p.pool}</code>, which no worker serves: Tracegate was started with{" "}
            <code>--pool</code> for other pools only. Start it again without <code>--pool</code> (it then serves every pool), or with{" "}
            <code>--pool {p.pool}</code> too.
          </p>
        ))}
      <div className="workers-grid">
        <ul className="pool-list">
          {data.pools.map((p) => (
            <li key={p.pool} className={p.queued > 0 && p.workers_online === 0 ? "unserved" : ""}>
              <code>{p.pool}</code>
              <span title={p.oldest_queued_at ? `Oldest queued ${ago(p.oldest_queued_at)}` : undefined}>{p.queued} queued</span>
              <span>{p.running} running</span>
              <span className="muted">
                {p.workers_online} worker{p.workers_online === 1 ? "" : "s"} online
              </span>
            </li>
          ))}
        </ul>
        <ul className="worker-list">
          {data.workers.map((w) => (
            <li key={w.name} className={w.online ? "online" : "offline"} title={`${w.host || "unknown host"} · version ${w.version || "?"} · last seen ${ago(w.last_seen_at)}`}>
              <span className="dot" />
              <span className="strong">{w.name}</span>
              <span className="muted">{w.pools.includes("*") ? "every pool" : w.pools.join(", ")}</span>
              <span className="muted">{w.online ? (w.running.length ? `running ${w.running.map((r) => r.node_name).join(", ")}` : "idle") : `offline, last seen ${ago(w.last_seen_at)}`}</span>
            </li>
          ))}
        </ul>
      </div>
    </section>
  );
}

function States({ row }: { row: OverviewRow }) {
  const all = [...row.current, ...row.pending, ...row.waiting];
  if (row.status === "completed") return <span className="muted">Finished {ago(row.completed_at)}</span>;
  if (all.length === 0) return <span className="muted">–</span>;
  return (
    <div className="state-list">
      {(row.inside ?? []).length > 0 && <div className="muted small inside-hint">inside {[...new Set(row.inside)].join(", ")}</div>}
      {all.map((s) => (
        <div key={s.visit_id} className={`state state-${s.status}`}>
          <span className="state-name">
            {s.node_name}
            {s.instance ? <span className="muted"> #{s.instance.index + 1}</span> : null}
          </span>
          <WaitsFor state={s} />
          <span className="muted">{duration(s.seconds_in_state)}</span>
        </div>
      ))}
    </div>
  );
}

/** For trying things: send a message or a signal the way an outside system would. */
function SendDialog({ onClose }: { onClose: () => void }) {
  const client = useQueryClient();
  const [actor] = useActor();
  const [kind, setKind] = useState<"message" | "signal" | "condition">("message");
  const [name, setName] = useState("");
  const [key, setKey] = useState("");
  const [ttl, setTtl] = useState("");
  const [variables, setVariables] = useState("");
  const [bad, setBad] = useState("");
  const send = useMutation({
    mutationFn: (vars: Variables | undefined): Promise<Delivery> =>
      kind === "message"
        ? api.messagePublish({ name: name.trim(), key: key.trim() || undefined, variables: vars, ttl: ttl.trim() || undefined, actor: actor || undefined })
        : kind === "signal"
          ? api.signalPublish({ name: name.trim(), variables: vars, actor: actor || undefined })
          : api
              .conditionPublish({ variables: vars ?? {}, item_name: name.trim() || undefined, actor: actor || undefined })
              .then((r) => ({ delivered: r.started.length > 0, received_by: null, started: r.started })),
    onSuccess: () => {
      for (const k of ["overview", "items", "item", "history"]) void client.invalidateQueries({ queryKey: [k] });
    },
  });
  const submit = () => {
    setBad("");
    let vars: Variables | undefined;
    if (variables.trim()) {
      try {
        const parsed: unknown = JSON.parse(variables);
        if (typeof parsed !== "object" || parsed === null || Array.isArray(parsed)) throw new Error("not an object");
        vars = parsed as Variables;
      } catch {
        setBad('Variables must be a JSON object, e.g. {"amount": 10}.');
        return;
      }
    }
    send.mutate(vars);
  };
  const report = send.data;
  const receivers: Receiver[] = report ? (Array.isArray(report.received_by) ? report.received_by : report.received_by ? [report.received_by] : []) : [];
  return (
    <Modal title="Send a message or a signal" onClose={onClose}>
      <form
        className="form send-form"
        onSubmit={(e) => {
          e.preventDefault();
          if (name.trim() || kind === "condition") submit();
        }}
      >
        <div className="segmented" role="group" aria-label="What to send">
          <button type="button" className={kind === "message" ? "on" : ""} onClick={() => setKind("message")}>
            Message
          </button>
          <button type="button" className={kind === "signal" ? "on" : ""} onClick={() => setKind("signal")}>
            Signal
          </button>
          <button type="button" className={kind === "condition" ? "on" : ""} onClick={() => setKind("condition")}>
            Condition
          </button>
        </div>
        <p className="muted small">
          {kind === "message"
            ? "A message goes to the one state that waits for it, or starts the process that begins with it. It is not kept when nobody waits, unless it is given a time to be kept."
            : kind === "signal"
              ? "A signal goes to every state that waits for it, and starts every process that begins with it."
              : "Variables are offered to the processes that start on a condition: each one whose condition holds for them starts a new item with them."}
        </p>
        {kind === "condition" ? (
          <label>
            Item name <span className="muted">(optional: the name of the items this starts)</span>
            <input value={name} onChange={(e) => setName(e.target.value)} autoFocus aria-label="Item name" />
          </label>
        ) : (
          <label>
            Name
            <input className="mono" value={name} onChange={(e) => setName(e.target.value)} autoFocus spellCheck={false} aria-label="Name" />
          </label>
        )}
        {kind === "message" && (
          <>
            <label>
              Key <span className="muted">(optional: which waiting state is meant)</span>
              <input className="mono" value={key} onChange={(e) => setKey(e.target.value)} spellCheck={false} aria-label="Key" />
            </label>
            <label>
              Keep for <span className="muted">(optional: how long it is kept when nobody waits yet, e.g. 10m)</span>
              <input value={ttl} onChange={(e) => setTtl(e.target.value)} aria-label="Keep for" />
            </label>
          </>
        )}
        <label>
          Variables <span className="muted">{kind === "condition" ? "(a JSON object: what the conditions are looked at with)" : "(optional JSON object, set on the receiving item)"}</span>
          <textarea className="mono" rows={2} value={variables} onChange={(e) => setVariables(e.target.value)} spellCheck={false} aria-label="Variables" />
        </label>
        {bad && <div className="error-box">{bad}</div>}
        <ErrorBox error={send.error} />
        {report && (
          <div className={`delivery ${report.delivered ? "ok" : "none"}`} role="status">
            {!report.delivered &&
              (kind === "condition" ? (
                <p>No process starts on a condition that holds for these variables.</p>
              ) : report.kept ? (
                <p>Nobody is waiting for it yet. It is kept for the first state that comes to wait for it.</p>
              ) : (
                <p>Nobody was waiting for it. Nothing happened.</p>
              ))}
            {receivers.length > 0 && (
              <p>
                Received by{" "}
                {receivers.map((r, i) => (
                  <span key={`${r.item_id}-${r.node_id}`}>
                    {i > 0 ? ", " : ""}
                    <Link to={`/items/${r.item_id}`} onClick={onClose}>
                      {r.item_name}
                    </Link>{" "}
                    at {r.node_name}
                  </span>
                ))}
                .
              </p>
            )}
            {(report.remembered ?? []).map((r) => (
              <p key={`${r.process_id}-${r.node_id}-${r.key}`}>
                Remembered by <Link to={`/processes/${r.process_id}`} onClick={onClose}>{r.process_name}</Link> at {r.node_name}
                {r.key ? <> for <code>{r.key}</code></> : ""}: {r.arrived} of {r.of} events have come. The item starts with the last one.
              </p>
            ))}
            {report.started.length > 0 && (
              <p>
                Started{" "}
                {report.started.map((r, i) => (
                  <span key={r.item_id}>
                    {i > 0 ? ", " : ""}
                    <Link to={`/items/${r.item_id}`} onClick={onClose}>
                      {r.item_name}
                    </Link>{" "}
                    in {r.process_name}
                  </span>
                ))}
                .
              </p>
            )}
          </div>
        )}
        <footer>
          <button type="button" className="btn" onClick={onClose}>
            Close
          </button>
          <button className="btn primary" disabled={(kind !== "condition" && !name.trim()) || send.isPending}>
            <Icon name="send" size={14} /> Send
          </button>
        </footer>
      </form>
    </Modal>
  );
}

/** The status report: where every tracked item is right now. */
export function Overview() {
  const [processId, setProcessId] = useState("");
  const [status, setStatus] = useState("");
  const [search, setSearch] = useState("");
  const { projectId } = useProject();
  const overview = useQuery({
    queryKey: ["overview", processId, projectId],
    queryFn: () => api.overview(processId || undefined, projectId),
    refetchInterval: 8_000,
    enabled: !!projectId,
  });
  const processes = useQuery({
    queryKey: ["processes", "process", projectId],
    queryFn: () => api.processes("process", projectId),
    enabled: !!projectId,
  });
  // A process of another project is not one to filter on once the project changes.
  useEffect(() => setProcessId(""), [projectId]);
  const workers = useQuery({ queryKey: ["workers"], queryFn: api.workers, refetchInterval: 8_000 });
  const dependencies = useQuery({
    queryKey: ["dependencies", projectId],
    queryFn: () => api.dependencies(projectId),
    refetchInterval: 30_000,
    enabled: !!projectId,
  });
  const missing = (dependencies.data?.dependencies ?? []).filter((d) => !d.available);
  const [attention, setAttention] = useState(false);
  const [sending, setSending] = useState(false);

  const rows = useMemo(() => {
    const q = search.trim().toLowerCase();
    return (overview.data?.items ?? []).filter(
      (r) =>
        (!status || r.status === status) &&
        (!attention || r.problems.length > 0) &&
        (!q || [r.name, r.process_name, r.external_ref, ...r.current.map((c) => c.node_name)].some((t) => t.toLowerCase().includes(q))),
    );
  }, [overview.data, status, search, attention]);

  const s = overview.data?.summary;
  return (
    <div className="page">
      <div className="page-head">
        <div>
          <h1>Status</h1>
          <p className="muted">Where every tracked item is in its process.</p>
        </div>
        <div className="page-head-actions">
          {overview.data && <span className="muted small">Updated {ago(overview.data.generated_at)}</span>}
          <button className="btn small" onClick={() => setSending(true)} title="Send a message or a signal to waiting items, as an outside system would">
            <Icon name="send" size={14} /> Send message or signal
          </button>
        </div>
      </div>
      {sending && <SendDialog onClose={() => setSending(false)} />}
      <ErrorBox error={overview.error} />
      {missing.length > 0 && (
        <div className="banner problems dependencies" role="alert">
          <Icon name="warn" />
          <div>
            <strong>Not available on this machine</strong>
            <ul>
              {missing.map((d) => (
                <li key={`${d.kind}:${d.name}`}>
                  {d.kind === "program" ? "Program" : d.kind === "directory" ? "Directory" : "Pool"} <code>{d.name}</code>: {d.detail}. Needed by{" "}
                  {d.needed_by.map((n, i) => (
                    <span key={`${n.process_id}:${n.node_id}:${n.what}`}>
                      {i > 0 && ", "}
                      <Link to={`/processes/${n.process_id}`}>{n.process_name}</Link> ({n.node_name}, {n.what})
                    </span>
                  ))}
                  .
                </li>
              ))}
            </ul>
          </div>
        </div>
      )}

      {s && (
        <div className="tiles">
          <div className="tile">
            <span className="tile-value">{s.items}</span>
            <span className="tile-label">Items</span>
          </div>
          <div className="tile">
            <span className="tile-value">{s.by_status.in_progress}</span>
            <span className="tile-label">In progress</span>
          </div>
          <div className="tile">
            <span className="tile-value">{s.by_status.completed}</span>
            <span className="tile-label">Completed</span>
          </div>
          <div className="tile">
            <span className="tile-value">{s.by_status.not_started}</span>
            <span className="tile-label">Not started</span>
          </div>
          <div className="tile">
            <span className="tile-value">{s.rework_loops}</span>
            <span className="tile-label">Rework loops taken</span>
          </div>
          <button
            className={`tile tile-button ${s.needs_attention > 0 ? "alert" : ""} ${attention ? "on" : ""}`}
            onClick={() => setAttention((v) => !v)}
            aria-pressed={attention}
            title="Items the engine cannot move on by itself: a failed command, a gate it cannot decide, no worker. Click to show only these."
          >
            <span className="tile-value">{s.needs_attention}</span>
            <span className="tile-label">Needs attention</span>
          </button>
          {(s.in_doubt ?? 0) > 0 && (
            <div
              className="tile alert"
              title="Protected commands and external requests whose outcome is in doubt: nothing runs them again by itself. Open the item to reconcile each one with evidence (confirm, retry once, or block). Counted per state."
            >
              <span className="tile-value">{s.in_doubt}</span>
              <span className="tile-label">In doubt</span>
            </div>
          )}
          {(s.external_waiting ?? 0) > 0 && (
            <div
              className="tile"
              title="States waiting for work done outside Tracegate: requests pending, taken by a responder, or running outside. They hold no worker. Counted per request."
            >
              <span className="tile-value">{s.external_waiting}</span>
              <span className="tile-label">Waiting outside</span>
            </div>
          )}
        </div>
      )}
      {workers.data && <WorkersPanel data={workers.data} />}

      <div className="filters">
        <input type="search" placeholder="Search items, processes, states…" value={search} onChange={(e) => setSearch(e.target.value)} aria-label="Search" />
        <select value={processId} onChange={(e) => setProcessId(e.target.value)} aria-label="Process">
          <option value="">All processes</option>
          {processes.data?.map((p) => (
            <option key={p.id} value={p.id}>
              {p.name}
            </option>
          ))}
        </select>
        <select value={status} onChange={(e) => setStatus(e.target.value)} aria-label="Status">
          <option value="">Any status</option>
          <option value="in_progress">In progress</option>
          <option value="not_started">Not started</option>
          <option value="completed">Completed</option>
        </select>
      </div>

      {overview.data && rows.length === 0 ? (
        <div className="empty">
          {overview.data.items.length === 0 ? (
            <>
              <p>No items are being tracked yet.</p>
              <p className="muted">
                Create a process from a <Link to="/templates">template</Link>, then register an item in it.
              </p>
            </>
          ) : (
            <p>No item matches these filters.</p>
          )}
        </div>
      ) : (
        <div className="table-wrap">
          <table className="table">
            <thead>
              <tr>
                <th>Item</th>
                <th>Process</th>
                <th>Status</th>
                <th>Current state</th>
                <th>Progress</th>
                <th title="How many times the item went back along a rework loop">Rework</th>
                <th>Attached</th>
                <th>Last activity</th>
              </tr>
            </thead>
            <tbody>
              {rows.map((r) => (
                <tr key={r.item_id} className={r.problems.length > 0 ? "row-attention" : ""}>
                  <td>
                    <Link to={`/items/${r.item_id}`} className="strong">
                      {r.name}
                    </Link>
                    {r.problems.length > 0 && (
                      <span className="attention" title={r.problems.join("\n")}>
                        <Icon name="warn" size={13} /> needs attention
                      </span>
                    )}
                    {r.pinned && (
                      <span className="pinned-mark" title="Pinned: the item runs on a snapshot of the definitions it started with, whatever is edited since.">
                        pinned
                      </span>
                    )}
                    {r.external_ref && <div className="muted small ref">{r.external_ref}</div>}
                    {r.parent_item_id && (
                      <div className="muted small called-by">
                        <Icon name="call" size={11} /> called by <Link to={`/items/${r.parent_item_id}`}>{r.parent_name ?? "another item"}</Link>
                      </div>
                    )}
                  </td>
                  <td>
                    <Link to={`/processes/${r.process_id}`}>{r.process_name}</Link>
                  </td>
                  <td>
                    <ItemPill status={r.status} outcome={r.outcome} paused={r.paused} />
                  </td>
                  <td>
                    <States row={r} />
                    {[...new Set(r.problems)].map((p) => (
                      <div key={p} className="row-problem small">
                        {p}
                      </div>
                    ))}
                  </td>
                  <td>
                    <div className="progress" title={`${r.progress.visited} of ${r.progress.total} states passed`}>
                      <div className="bar">
                        <div style={{ width: `${r.progress.percent}%` }} />
                      </div>
                      <span>{r.progress.percent}%</span>
                    </div>
                  </td>
                  <td>{r.rework_count > 0 ? <span className="rework"><Icon name="loop" size={13} /> {r.rework_count}</span> : <span className="muted">0</span>}</td>
                  <td className="nowrap">
                    <span title="Notes"><Icon name="note" size={13} /> {r.notes}</span>{" "}
                    <span title="Documents"><Icon name="clip" size={13} /> {r.documents}</span>
                  </td>
                  <td className="nowrap muted" title={r.last_activity_at ?? ""}>
                    {ago(r.last_activity_at)}
                  </td>
                </tr>
              ))}
            </tbody>
          </table>
        </div>
      )}
      <ResourcesPanel />
      <StoragePanel />
    </div>
  );
}
