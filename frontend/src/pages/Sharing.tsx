import { useEffect, useState } from "react";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { api, type SharePublication, type ShareFinding, type ShareReviewItem } from "../api";
import { useProject } from "../project";
import { ErrorBox, Modal, ago, dateTime, useActor } from "../util";

function bytes(n: number): string {
  if (n < 1024) return `${n} B`;
  if (n < 1024 * 1024) return `${(n / 1024).toFixed(1)} KB`;
  return `${(n / 1024 / 1024).toFixed(1)} MB`;
}

const STATE_TEXT: Record<SharePublication["state"], string> = {
  blocked: "Blocked by its checks: not sent",
  queued: "Queued",
  sending: "Sending",
  committed: "Published",
  superseded: "Replaced by a newer revision before it was sent",
  cancelled: "Cancelled",
  conflict: "Refused by the service: repair it",
};

/** Sharing a project with the optional publication service: private until turned on here. */
export function Sharing() {
  const { projectId, project } = useProject();
  const status = useQuery({
    queryKey: ["sharing", projectId],
    queryFn: () => api.shareStatus(projectId!),
    enabled: !!projectId,
    refetchInterval: 3000,
  });
  if (!projectId || !status.data) return <ErrorBox error={status.error} />;
  const s = status.data;
  return (
    <section className="page sharing" aria-label="Sharing">
      <header className="page-head">
        <h1>Sharing: {project?.name}</h1>
        <span className={s.shared ? "pill ok" : "pill"}>{s.shared ? "Shared" : "Private"}</span>
      </header>
      {s.shared ? <Shared projectId={projectId} /> : <TurnOn projectId={projectId} />}
    </section>
  );
}

function TurnOn({ projectId, serviceUrl }: { projectId: string; serviceUrl?: string }) {
  const client = useQueryClient();
  const [url, setUrl] = useState(serviceUrl ?? "");
  const [credential, setCredential] = useState("");
  const configure = useMutation({
    mutationFn: () => api.shareConfigure(projectId, url.trim(), credential.trim()),
    onSuccess: () => {
      setCredential("");
      void client.invalidateQueries({ queryKey: ["sharing", projectId] });
    },
  });
  return (
    <form
      className="form card"
      onSubmit={(e) => {
        e.preventDefault();
        configure.mutate();
      }}
    >
      {!serviceUrl && (
        <p className="muted">
          This project is private: nothing of it leaves this computer. Sharing sends complete revisions of it to a
          publication service, where people you give a private link can read them. The service shows; it never runs
          anything, and nothing comes back from it to change your work here.
        </p>
      )}
      <label>
        Publication service
        <input value={url} onChange={(e) => setUrl(e.target.value)} placeholder="https://share.example.org" required />
      </label>
      <label>
        Publisher credential
        <input
          type="password"
          value={credential}
          onChange={(e) => setCredential(e.target.value)}
          placeholder={serviceUrl ? "leave empty to keep the one kept for this service" : "tgp_… from the service's operator"}
          autoComplete="off"
        />
        <small className="muted">Checked with the service, then kept in the system's credential store, never in the workspace.</small>
      </label>
      <ErrorBox error={configure.error} />
      <footer>
        <button className="btn primary" disabled={!url.trim() || configure.isPending}>
          {serviceUrl ? "Save" : "Turn sharing on"}
        </button>
      </footer>
    </form>
  );
}

function Shared({ projectId }: { projectId: string }) {
  const client = useQueryClient();
  const [actor] = useActor();
  const s = useQuery({ queryKey: ["sharing", projectId], queryFn: () => api.shareStatus(projectId) }).data!;
  const refresh = () => void client.invalidateQueries({ queryKey: ["sharing", projectId] });
  const publish = useMutation({ mutationFn: () => api.sharePublishNow(projectId), onSuccess: refresh });
  // Links appear once the service knows the project, after its first revision.
  const published = s.last_published?.revision;
  useEffect(() => void client.invalidateQueries({ queryKey: ["share-links", projectId] }), [published, client, projectId]);
  const auto = useMutation({ mutationFn: (on: boolean) => api.shareAuto(projectId, on), onSuccess: refresh });
  const pause = useMutation({ mutationFn: (on: boolean) => api.sharePause(projectId, on), onSuccess: refresh });
  const stop = useMutation({ mutationFn: () => api.shareStop(projectId), onSuccess: refresh });
  const limit = useMutation({ mutationFn: (mb: number) => api.shareFileLimit(projectId, Math.round(mb * 1024 * 1024)), onSuccess: () => (setLimitMb(null), refresh()) });
  const [limitMb, setLimitMb] = useState<string | null>(null);
  const repair = useMutation({ mutationFn: () => api.shareRepair(projectId), onSuccess: refresh });
  const [editing, setEditing] = useState(false);
  const [preview, setPreview] = useState(false);
  const [withdraw, setWithdraw] = useState(false);
  const latest = s.publications?.[0];
  const blocked = latest?.state === "blocked" && latest.blocked_by && !Array.isArray(latest.blocked_by) ? latest.blocked_by : null;
  const conflict = s.publications?.find((p) => p.state === "conflict");
  return (
    <>
      <dl className="facts card" aria-label="Publication">
        <dt>Service</dt>
        <dd>
          {s.service_url}{" "}
          <button className="btn link" onClick={() => setEditing(true)}>
            Change
          </button>
        </dd>
        <dt>Credential</dt>
        <dd>{s.credential?.present ? `kept in ${s.credential.kept_in}` : (s.credential?.problem ?? "none kept: change the service settings")}</dd>
        <dt>Last published</dt>
        <dd>
          {s.last_published
            ? `revision ${s.last_published.revision}, ${ago(s.last_published.acked_at)} (${dateTime(s.last_published.acked_at)})`
            : "nothing yet"}
        </dd>
        <dt>Last successful sync</dt>
        <dd>{s.last_success_at ? dateTime(s.last_success_at) : "never"}</dd>
        <dt>Waiting to be sent</dt>
        <dd>{s.pending ?? 0}</dd>
        <dt>
          <label htmlFor="file-limit">Largest file published (MB)</label>
        </dt>
        <dd>
          <form
            className="inline"
            onSubmit={(e) => {
              e.preventDefault();
              if (limitMb !== null && limitMb.trim() !== "" && Number.isFinite(Number(limitMb))) limit.mutate(Number(limitMb));
            }}
          >
            <input
              id="file-limit"
              type="number"
              min={0}
              max={1024}
              step="any"
              value={limitMb ?? String(Math.round(((s.max_file_bytes ?? 10 * 1024 * 1024) / 1048576) * 100) / 100)}
              onChange={(e) => setLimitMb(e.target.value)}
            />{" "}
            <button className="btn small" type="submit" disabled={limitMb === null || limit.isPending}>
              Save
            </button>{" "}
            <span className="muted small">A larger file is listed in the revision, not sent; 0 sends no files.</span>
          </form>
        </dd>
        {s.last_error ? (
          <>
            <dt>Last problem</dt>
            <dd className="error-text">{s.last_error}</dd>
          </>
        ) : null}
      </dl>

      <div className="toolbar">
        <button className="btn primary" onClick={() => publish.mutate()} disabled={publish.isPending}>
          Publish now
        </button>
        <button className="btn" onClick={() => setPreview(true)}>
          Preview
        </button>
        <label className="check">
          <input type="checkbox" checked={!!s.auto} onChange={(e) => auto.mutate(e.target.checked)} />
          Enable automatic sharing
        </label>
        <label className="check">
          <input type="checkbox" checked={!!s.paused} onChange={(e) => pause.mutate(e.target.checked)} />
          Pause sending
        </label>
        <button className="btn" onClick={() => stop.mutate()} title="Turn automatic sharing off and cancel what is not sent yet">
          Stop sharing
        </button>
        <button className="btn danger" onClick={() => setWithdraw(true)}>
          Withdraw published material
        </button>
      </div>
      {publish.data && latest?.revision === publish.data.revision && latest.state !== "committed" && (
        <p className={publish.data.state === "blocked" ? "error-text" : "muted"}>{publish.data.message}</p>
      )}
      <ErrorBox error={publish.error ?? auto.error ?? pause.error ?? stop.error ?? limit.error} />

      {conflict && (
        <div className="card warn" role="alert">
          <p>
            Revision {conflict.revision} was refused: {conflict.last_error}
          </p>
          <button className="btn" onClick={() => repair.mutate()} disabled={repair.isPending}>
            Repair: publish a revision that follows what the service shows
          </button>
          <ErrorBox error={repair.error} />
        </div>
      )}
      {blocked && <Findings projectId={projectId} findings={blocked.findings} review={blocked.review} actor={actor} />}

      <Links projectId={projectId} />

      <h2>Revisions</h2>
      <table className="table" aria-label="Revisions">
        <thead>
          <tr>
            <th>Revision</th>
            <th>State</th>
            <th>Size</th>
            <th>Made</th>
            <th>Acknowledged</th>
          </tr>
        </thead>
        <tbody>
          {(s.publications ?? []).map((p) => (
            <tr key={p.seq}>
              <td>{p.revision}</td>
              <td>
                {STATE_TEXT[p.state]}
                {p.last_error && p.state !== "committed" ? <div className="muted small">{p.last_error}</div> : null}
              </td>
              <td>
                {p.objects} objects, {bytes(p.bytes)}
              </td>
              <td>{dateTime(p.created_at)}</td>
              <td>{p.acked_at ? dateTime(p.acked_at) : ""}</td>
            </tr>
          ))}
        </tbody>
      </table>

      {(s.requests ?? []).length > 0 && (
        <>
          <h2>Requests to the service</h2>
          <ul className="plain">
            {s.requests!.map((r) => (
              <li key={r.id}>
                {r.kind === "withdraw" ? "Withdraw the published material" : `Revoke link ${r.target}`}:{" "}
                {r.state === "done" ? `confirmed ${dateTime(r.done_at)}` : `pending, not yet confirmed by the service${r.last_error ? ` (${r.last_error})` : ""}`}
              </li>
            ))}
          </ul>
        </>
      )}

      {editing && (
        <Modal title="Publication service" onClose={() => setEditing(false)}>
          <TurnOn projectId={projectId} serviceUrl={s.service_url} />
        </Modal>
      )}
      {preview && <Preview projectId={projectId} onClose={() => setPreview(false)} />}
      {withdraw && <Withdraw projectId={projectId} onClose={() => setWithdraw(false)} />}
    </>
  );
}

function Findings({ projectId, findings, review, actor }: { projectId: string; findings: ShareFinding[]; review: ShareReviewItem[]; actor: string }) {
  const client = useQueryClient();
  const [reason, setReason] = useState("");
  const decide = useMutation({
    mutationFn: (v: { subject: string; decision: "publish" | "withhold" | "not_secret" }) =>
      api.shareReview(projectId, v.subject, v.decision, reason, actor),
    onSuccess: () => void client.invalidateQueries({ queryKey: ["sharing", projectId] }),
  });
  return (
    <div className="card warn" role="region" aria-label="What blocks publication">
      <p>
        The last revision was not sent. The service keeps showing the last good one. Correct what is listed and publish
        again, or decide on it here, with a reason.
      </p>
      <label>
        Reason
        <input value={reason} onChange={(e) => setReason(e.target.value)} placeholder="Why this decision is right" />
      </label>
      <ul className="plain">
        {findings.map((f) => (
          <li key={`${f.object}-${f.fingerprint ?? f.kind}`}>
            <strong>{f.kind}</strong> in {f.object}
            {f.field ? `, field ${f.field}` : ""} (starts with {f.excerpt}){f.detail ? `: ${f.detail}` : ""}
            {f.fingerprint && (
              <button
                className="btn small"
                disabled={!reason.trim()}
                onClick={() => decide.mutate({ subject: `finding:${f.fingerprint}`, decision: "not_secret" })}
              >
                Not a secret
              </button>
            )}
          </li>
        ))}
        {review.map((r) => (
          <li key={r.sha256}>
            <strong>{r.name || r.sha256.slice(0, 12)}</strong> ({bytes(r.size)}): {r.why}.{" "}
            <button className="btn small" disabled={!reason.trim()} onClick={() => decide.mutate({ subject: `blob:${r.sha256}`, decision: "publish" })}>
              Publish it
            </button>
            <button className="btn small" disabled={!reason.trim()} onClick={() => decide.mutate({ subject: `blob:${r.sha256}`, decision: "withhold" })}>
              Withhold it
            </button>
          </li>
        ))}
      </ul>
      <ErrorBox error={decide.error} />
    </div>
  );
}

function Preview({ projectId, onClose }: { projectId: string; onClose: () => void }) {
  const preview = useQuery({ queryKey: ["share-preview", projectId], queryFn: () => api.sharePreview(projectId) });
  const p = preview.data;
  return (
    <Modal title="What Publish now would send" onClose={onClose} wide>
      <ErrorBox error={preview.error} />
      {p && (
        <>
          <table className="table">
            <tbody>
              {Object.entries(p.parts).map(([part, v]) => (
                <tr key={part}>
                  <th>{part}</th>
                  <td>
                    {v.objects} objects, {bytes(v.bytes)}
                  </td>
                </tr>
              ))}
            </tbody>
          </table>
          <p className="muted">{p.excluded}</p>
          {p.blocked ? (
            <p className="error-text">
              It would be blocked: {p.findings.length} finding{p.findings.length === 1 ? "" : "s"}, {p.review.length} file
              {p.review.length === 1 ? "" : "s"} to review.
            </p>
          ) : (
            <p>Nothing blocks it.</p>
          )}
          {p.withheld.length > 0 && <p className="muted">Withheld: {p.withheld.map((w) => w.name || w.sha256.slice(0, 12)).join(", ")}</p>}
        </>
      )}
    </Modal>
  );
}

function Withdraw({ projectId, onClose }: { projectId: string; onClose: () => void }) {
  const client = useQueryClient();
  const withdraw = useMutation({
    mutationFn: () => api.shareWithdraw(projectId),
    onSuccess: () => void client.invalidateQueries({ queryKey: ["sharing", projectId] }),
  });
  return (
    <Modal title="Withdraw published material" onClose={onClose}>
      <p>
        The service stops showing every published revision of this project, its evidence and its links. Copies people
        already downloaded cannot be recalled. Your work here is not touched.
      </p>
      {withdraw.data && <p>{withdraw.data.message}</p>}
      <ErrorBox error={withdraw.error} />
      <footer>
        <button className="btn" onClick={onClose}>
          Close
        </button>
        {!withdraw.data && (
          <button className="btn danger" onClick={() => withdraw.mutate()} disabled={withdraw.isPending}>
            Withdraw
          </button>
        )}
      </footer>
    </Modal>
  );
}

function Links({ projectId }: { projectId: string }) {
  const client = useQueryClient();
  const links = useQuery({ queryKey: ["share-links", projectId], queryFn: () => api.shareLinks(projectId) });
  const [label, setLabel] = useState("");
  const [shown, setShown] = useState<{ address: string; note: string } | null>(null);
  const refresh = () => {
    void client.invalidateQueries({ queryKey: ["share-links", projectId] });
    void client.invalidateQueries({ queryKey: ["sharing", projectId] });
  };
  const create = useMutation({
    mutationFn: () => api.shareLinkCreate(projectId, label.trim()),
    onSuccess: (r) => {
      setShown(r);
      setLabel("");
      refresh();
    },
  });
  const rotate = useMutation({ mutationFn: (id: string) => api.shareLinkRotate(projectId, id), onSuccess: (r) => (setShown(r), refresh()) });
  const revoke = useMutation({ mutationFn: (id: string) => api.shareLinkRevoke(projectId, id), onSuccess: refresh });
  const pending = new Set((links.data?.pending ?? []).filter((r) => r.kind === "link_revoke").map((r) => r.target));
  return (
    <section aria-label="Links">
      <h2>Private links</h2>
      {links.data && !links.data.reachable && <p className="muted">The service cannot be reached: {links.data.problem}</p>}
      {shown && (
        <div className="card" role="status">
          <p>Give this address to the people who may read the published project. It is shown this once.</p>
          <input readOnly value={shown.address} aria-label="Link address" onFocus={(e) => e.target.select()} />
          <button className="btn small" onClick={() => void navigator.clipboard?.writeText(shown.address)}>
            Copy
          </button>
          <p className="muted small">{shown.note}</p>
        </div>
      )}
      <ul className="plain">
        {(links.data?.links ?? []).map((l) => (
          <li key={l.id}>
            {l.label || l.id} · made {dateTime(l.created_at)}
            {l.revoked_at ? (
              ` · revoked ${dateTime(l.revoked_at)}`
            ) : pending.has(l.id) ? (
              " · revocation pending: not yet confirmed by the service"
            ) : (
              <>
                {" "}
                <button className="btn small" onClick={() => rotate.mutate(l.id)}>
                  Replace
                </button>
                <button className="btn small danger" onClick={() => revoke.mutate(l.id)}>
                  Revoke
                </button>
              </>
            )}
          </li>
        ))}
      </ul>
      <form
        className="inline"
        onSubmit={(e) => {
          e.preventDefault();
          create.mutate();
        }}
      >
        <input value={label} onChange={(e) => setLabel(e.target.value)} placeholder="Who it is for (a reminder only)" aria-label="Link label" />
        <button className="btn" disabled={create.isPending}>
          Make a link
        </button>
      </form>
      {revoke.data && <p className="muted">{revoke.data.message}</p>}
      <ErrorBox error={create.error ?? rotate.error ?? revoke.error} />
    </section>
  );
}
