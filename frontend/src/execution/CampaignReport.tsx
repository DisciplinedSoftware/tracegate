import { useState, type ReactNode } from "react";

/**
 * A campaign report, as `report_campaign` gives it: the desktop shows it live, the viewer as it was
 * published. Props only: no requests and no actions. Every figure says what it is (its tooltip:
 * unit, denominator, exclusions, time basis) and opens to what it is made of.
 */

export interface Coverage {
  numerator: number;
  denominator: { kind: "known" | "at_least" | "empty"; value: number; why: string };
  value: number | null;
}

export interface ReportPart {
  counts: Record<string, number>;
  coverage: Coverage;
  remaining: { units: string; count: number }[];
  outcomes: { current: Record<string, number>; historical: Record<string, number> };
  time: { first_start: string | null; end: string | null; elapsed_seconds: number | null; task_seconds: number; open_runs: number };
  contributors?: Record<string, Record<string, unknown>[]>;
  key?: {
    campaign_id: string | null;
    campaign_name: string | null;
    project_id: string | null;
    project_name: string | null;
    process_id: string;
    process_name: string;
    revision: string;
    epoch: string;
  };
}

export interface CampaignReportData {
  as_of: string;
  scope: {
    campaign_id?: string | null;
    campaign_name?: string | null;
    project_id?: string | null;
    process_id?: string | null;
    archived?: boolean;
    /** A report of several projects: each one's figures, as of its own moment (and published revision). */
    projects?: { project_id: string; project_name: string; revision: number | null; as_of: string; runs: number }[];
  };
  totals: ReportPart;
  groups: ReportPart[];
  definitions: Record<string, Record<string, string>>;
}

const ACCEPTANCE: [string, string][] = [
  ["accepted", "Runs accepted"],
  ["partial", "Runs partly accepted"],
  ["bypassed", "Runs let past a step (bypassed)"],
  ["refused", "Runs refused"],
  ["blocked", "Runs blocked"],
  ["stale", "Runs stale"],
  ["pending", "Runs pending"],
  ["no_obligations", "Runs with no obligations"],
];
const OBLIGATIONS: [string, string][] = [
  ["accepted", "Accepted"],
  ["bypassed", "Bypassed (not accepted)"],
  ["bypassed_inside", "Bypassed in runs it called"],
  ["refused", "Refused"],
  ["stale", "Stale"],
  ["blocked", "Blocked"],
  ["cancelled", "Cancelled"],
  ["unproven", "No current result"],
  ["pending", "Pending"],
  ["undecided", "Not reached yet"],
  ["excluded", "Not applicable (alternative not taken)"],
];

function hours(s: number | null): string {
  if (s === null) return "unknown";
  if (s < 10) return `${s.toFixed(1)} s`;
  if (s < 90) return `${Math.round(s)} s`;
  if (s < 5400) return `${Math.round(s / 60)} min`;
  return `${(s / 3600).toFixed(1)} h`;
}

/** Coverage in words: a fraction when the denominator is known, never a percentage of the unknown. */
export function coverageText(c: Coverage): string {
  if (c.denominator.kind === "empty") return `none to cover (${c.denominator.why})`;
  if (c.denominator.kind === "at_least") return `${c.numerator} of at least ${c.denominator.value}: not known yet`;
  return `${c.numerator} of ${c.denominator.value} (${Math.round((c.value ?? 0) * 100)}%)`;
}

export function CampaignReport(props: {
  report: CampaignReportData;
  /** How to show a run (a link to it), or one state of it: `visit` is the path of states from the top level. */
  run: (itemId: string, label: string, visit?: string, projectId?: string) => ReactNode;
  /** Said above the figures: where they come from and as of when. */
  note?: ReactNode;
}) {
  const { report } = props;
  const d = report.definitions;
  const t = report.totals;
  const count = (p: ReportPart, k: string) => p.counts[k] ?? 0;
  const projects = report.scope.projects ?? [];
  const moments = new Set(projects.map((p) => p.as_of)).size > 1
    ? projects.map((p) => `${p.project_name}${p.revision ? ` (revision ${p.revision})` : ""}, ${new Date(p.as_of).toLocaleString()}`)
    : [];
  return (
    <div className="campaign-report">
      <p className="muted small" role="note">
        {props.note ?? null}{" "}
        {moments.length > 1
          ? `Each project is counted as of its own moment: ${moments.join("; ")}. Work still open is counted to that moment.`
          : `Counted as of ${new Date(report.as_of).toLocaleString()}: work still open is counted to that moment.`}
      </p>
      <dl className="report-cards" aria-label="Totals">
        <Card label="Runs" title={`${d.runs?.unit}. ${d.runs?.basis}`}>
          {count(t, "runs.total")}{" "}
          <span className="muted small">
            ({count(t, "runs.top_level")} started, {count(t, "runs.child")} called{count(t, "runs.archived") > 0 ? `, ${count(t, "runs.archived")} archived` : ""})
          </span>
        </Card>
        <Card label="Execution" title={d.runs?.execution ?? ""}>
          {count(t, "runs.status.completed")} completed · {count(t, "runs.status.in_progress")} in progress · {count(t, "runs.status.not_started")} not started
        </Card>
        <Card label="Obligation coverage" title={`${d.coverage?.numerator} / ${d.coverage?.denominator}. Unit: ${d.coverage?.unit}.`}>
          <span aria-label="Coverage">{coverageText(t.coverage)}</span>
        </Card>
        <Card label="Time" title={`Elapsed: ${d.time?.elapsed} Task time: ${d.time?.task}`}>
          {hours(t.time.elapsed_seconds)} elapsed · {hours(t.time.task_seconds)} of task time
        </Card>
      </dl>
      {report.groups.length === 0 && <p className="muted">No runs.</p>}
      {report.groups.map((g) => (
        <Group
          key={`${g.key?.campaign_id}/${g.key?.process_id}/${g.key?.revision}/${g.key?.epoch}`}
          group={g}
          definitions={d}
          run={props.run}
          withProject={!report.scope.project_id}
        />
      ))}
    </div>
  );
}

function Card(props: { label: string; title: string; children: ReactNode }) {
  return (
    <div className="report-card" title={props.title}>
      <dt>
        {props.label} <span aria-hidden="true">ⓘ</span>
      </dt>
      <dd>{props.children}</dd>
    </div>
  );
}

function Group(props: {
  group: ReportPart;
  definitions: Record<string, Record<string, string>>;
  run: (itemId: string, label: string, visit?: string, projectId?: string) => ReactNode;
  /** The report spans projects: each group says its own. */
  withProject: boolean;
}) {
  const { group: g, definitions: d } = props;
  const [open, setOpen] = useState<string | null>(null);
  const name = `${props.withProject && g.key?.project_name ? `${g.key.project_name} / ` : ""}${g.key?.process_name} ${g.key?.revision}, inputs ${g.key?.epoch}${g.key?.campaign_name ? ` (${g.key.campaign_name})` : ""}`;
  /** A figure that opens to what it is made of. */
  const figure = (key: string, label: string, title: string) => {
    const n = g.counts[key] ?? 0;
    const by = g.contributors?.[key] ?? [];
    return (
      <tr key={key}>
        <th scope="row" title={title}>
          {label}
        </th>
        <td>
          {n > 0 && by.length > 0 ? (
            <button className="btn link" aria-expanded={open === key} aria-label={`${label}: ${n}`} onClick={() => setOpen(open === key ? null : key)}>
              {n}
            </button>
          ) : (
            <span aria-label={`${label}: ${n}`}>{n}</span>
          )}
          {open === key && (
            <ul className="contributors" aria-label={`What makes ${label}`}>
              {by.map((c, i) => (
                <li key={i}>
                  {props.run(String(c.item_id), String(c.run ?? c.item_id), c.visit_path ? String(c.visit_path) : undefined, g.key?.project_id ?? undefined)}
                  {c.archived === true ? <span className="badge muted small"> · archived</span> : null}
                  {c.node_name ? <span> · {String(c.node_name)}</span> : null}
                  {c.receipt_id ? <span className="muted small"> · receipt {String(c.receipt_id)}</span> : null}
                  {c.attempt ? <span className="muted small"> · attempt {String(c.attempt)} ({String(c.status)})</span> : null}
                  {c.entries ? <span className="muted small"> · entered {String(c.entries)} times</span> : null}
                  {Array.isArray(c.waits_for) ? <span className="muted small"> · {(c.waits_for as string[]).join("; ")}</span> : null}
                  {typeof c.reason === "string" && c.reason ? <span className="muted small"> · {c.reason}</span> : null}
                  {typeof c.since === "string" ? <span className="muted small"> · since {new Date(c.since).toLocaleString()}</span> : null}
                </li>
              ))}
            </ul>
          )}
        </td>
      </tr>
    );
  };
  return (
    <section className="report-group" aria-label={name}>
      <h3>{name}</h3>
      <p>
        <strong>Coverage:</strong> <span title={`${d.coverage?.numerator} / ${d.coverage?.denominator}`}>{coverageText(g.coverage)}</span>
      </p>
      <div className="report-tables">
        <table className="table" aria-label={`Runs of ${name}`}>
          <caption>Runs</caption>
          <tbody>
            {figure("runs.total", "Runs", d.runs?.basis ?? "")}
            {figure("runs.child", "Called by another run", d.runs?.basis ?? "")}
            {figure("runs.archived", "Archived", d.runs?.basis ?? "")}
            {figure("runs.status.completed", "Completed", d.runs?.execution ?? "")}
            {figure("runs.status.in_progress", "In progress", d.runs?.execution ?? "")}
            {ACCEPTANCE.map(([k, label]) => figure(`runs.acceptance.${k}`, label, d["runs.acceptance"]?.rule ?? ""))}
          </tbody>
        </table>
        <table className="table" aria-label={`Obligations of ${name}`}>
          <caption>Obligations (mandatory actions)</caption>
          <tbody>
            {OBLIGATIONS.map(([k, label]) => figure(`obligations.${k}`, label, `${d.obligations?.unit}. ${d.obligations?.[k] ?? ""}`))}
            {figure("receipts.historical", "Earlier results (superseded or stale)", d.obligations?.historical ?? "")}
            {figure("evidence.bytes", "Accepted, evidence held", d.evidence?.rule ?? "")}
            {figure("evidence.citation", "Accepted, evidence cited only", d.evidence?.rule ?? "")}
            {figure("evidence.none", "Accepted, no evidence", d.evidence?.rule ?? "")}
          </tbody>
        </table>
        <table className="table" aria-label={`Work of ${name}`}>
          <caption>Work and waits</caption>
          <tbody>
            {figure("iterations.attempts", "Attempts", d.iterations?.attempts ?? "")}
            {figure("iterations.successful_attempts", "Successful attempts", d.iterations?.successful_attempts ?? "")}
            {figure("iterations.retries", "Retries", d.iterations?.retries ?? "")}
            {figure("iterations.failed_attempts", "Failed attempts", d.iterations?.failed_attempts ?? "")}
            {figure("iterations.rework_entries", "Rework", d.iterations?.rework_entries ?? "")}
            {figure("iterations.progress", "Rounds with progress", d.iterations?.progress ?? "")}
            {figure("iterations.no_progress", "Rounds without progress", d.iterations?.progress ?? "")}
            {figure("waits.locks", "Waiting for a lock or slot", d.waits?.basis ?? "")}
            {figure("waits.external", "Waiting outside", d.waits?.basis ?? "")}
            {figure("waits.gates", "Held back by a mandatory check", d.waits?.basis ?? "")}
            {figure("waits.timers", "Waiting for a timer", d.waits?.basis ?? "")}
          </tbody>
        </table>
      </div>
      <p className="small">
        <span title={d.remaining?.unit}>Remaining: {g.remaining.length ? g.remaining.map((r) => `${r.count} ${r.units}`).join(", ") : "none measured"}</span>
        {" · "}
        <span title={d.time?.elapsed}>{hours(g.time.elapsed_seconds)} elapsed</span>
        {" · "}
        <span title={d.time?.task}>{hours(g.time.task_seconds)} of task time</span>
        {" · "}
        Outcomes now: {Object.entries(g.outcomes.current).map(([k, v]) => `${k} ${v}`).join(", ") || "none"}; earlier results:{" "}
        {Object.entries(g.outcomes.historical).map(([k, v]) => `${k} ${v}`).join(", ") || "none"}
      </p>
    </section>
  );
}
