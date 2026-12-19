// A run on one time line: each step's time (waiting to be started, then under way), the attempts
// of its commands, and what it waited for (a lock or a slot, an outside answer, a mandatory check,
// a timer), with the runs it called when asked. Props only: the desktop and the viewer both draw it.
import { useLayoutEffect, useRef, useState } from "react";

export interface TimelineStep {
  visit_id: string;
  node_id: string;
  name: string;
  kind: string;
  status: string;
  entered_at: string;
  started_at: string | null;
  closed_at: string | null;
}
export interface TimelineAttempt {
  attempt_id: string;
  node_id: string;
  visit_id: string;
  attempt: number;
  status: string;
  started_at: string;
  finished_at: string | null;
  exit_code: number | null;
}
export type WaitKind = "lock" | "external" | "gate" | "timer";
export interface TimelineWait {
  id: string;
  kind: WaitKind;
  node_id: string;
  visit_id: string | null;
  reason: string;
  started_at: string;
  ended_at: string | null;
}
export interface TimelineRun {
  item_id: string;
  depth: number;
  name: string;
  called_by: { node_id: string; node_name: string | null } | null;
  other_project?: boolean;
  status?: string;
  started_at?: string;
  ended_at?: string | null;
  truncated?: boolean;
  steps?: TimelineStep[];
  attempts?: TimelineAttempt[];
  waits?: TimelineWait[];
}
export interface TimelineData {
  item_id: string;
  runs: TimelineRun[];
  /** Called runs past the size a timeline is cut at: counted, not drawn. */
  runs_left_out?: number;
}

const WAIT_COLOR: Record<WaitKind, string> = { lock: "#c2410c", external: "#2563eb", gate: "#9333ea", timer: "#0f766e" };
const WAIT_TEXT: Record<WaitKind, string> = {
  lock: "a lock or a slot",
  external: "an outside answer",
  gate: "a mandatory check",
  timer: "its time",
};
const ATTEMPT_COLOR: Record<string, string> = { succeeded: "#15803d", completed: "#15803d", running: "#0369a1" };

/** A duration, short: 850 ms, 12 s, 3 min 4 s, 2 h 5 min, 3 d 4 h. */
export function span(ms: number): string {
  if (ms < 1000) return `${Math.max(0, Math.round(ms))} ms`;
  const s = Math.round(ms / 1000);
  if (s < 60) return `${s} s`;
  const m = Math.floor(s / 60);
  if (m < 60) return s % 60 ? `${m} min ${s % 60} s` : `${m} min`;
  const h = Math.floor(m / 60);
  if (h < 48) return m % 60 ? `${h} h ${m % 60} min` : `${h} h`;
  const d = Math.floor(h / 24);
  return h % 24 ? `${d} d ${h % 24} h` : `${d} d`;
}

interface Bar {
  kind: "pending" | "step" | "attempt" | "wait";
  sub: string;
  from: number;
  to: number;
  title: string;
  color: string;
}
interface Row {
  key: string;
  label: string;
  depth: number;
  header: boolean;
  bars: Bar[];
}

const instant = (kind: string) => /startEvent|endEvent|Gateway/.test(kind);

function rows(runs: TimelineRun[], until: number): Row[] {
  const out: Row[] = [];
  const t = (iso: string | null | undefined) => (iso ? Date.parse(iso) : until);
  for (const run of runs) {
    const ended = !!run.ended_at;
    out.push({
      key: `run-${run.item_id}`,
      label: `${run.depth > 0 ? "↳ " : ""}${run.name}${run.other_project ? "" : ended ? "" : " (so far)"}${run.truncated ? ", first states only" : ""}`,
      depth: run.depth,
      header: true,
      bars: [],
    });
    if (run.other_project) continue;
    // One row per step, in the order first entered; a step entered again (a loop) adds bars.
    const order: string[] = [];
    const byNode = new Map<string, TimelineStep[]>();
    for (const s of run.steps ?? []) {
      if (!byNode.has(s.node_id)) {
        byNode.set(s.node_id, []);
        order.push(s.node_id);
      }
      byNode.get(s.node_id)!.push(s);
    }
    for (const node of order) {
      const visits = byNode.get(node)!;
      const attempts = (run.attempts ?? []).filter((a) => a.node_id === node);
      const waits = (run.waits ?? []).filter((w) => w.node_id === node);
      const open = visits.some((v) => !v.closed_at);
      if (instant(visits[0].kind) && !open && waits.length === 0) continue;
      const name = visits[0].name || node;
      const bars: Bar[] = [];
      for (const v of visits) {
        const entered = t(v.entered_at);
        const started = v.started_at ? t(v.started_at) : null;
        const closed = t(v.closed_at);
        if (started === null || started > entered) {
          const to = started ?? closed;
          bars.push({
            kind: "pending",
            sub: "",
            from: entered,
            to,
            title: `${name}: waited to be started ${span(to - entered)}${started === null && !v.closed_at ? " so far" : ""}`,
            color: "#94a3b8",
          });
        }
        if (started !== null) {
          bars.push({
            kind: "step",
            sub: v.status,
            from: started,
            to: closed,
            title: `${name}: ${v.closed_at ? "took" : "under way for"} ${span(closed - started)}`,
            color: v.closed_at ? "#64748b" : "#0ea5e9",
          });
        }
      }
      for (const a of attempts) {
        const from = t(a.started_at);
        const to = t(a.finished_at);
        bars.push({
          kind: "attempt",
          sub: a.status,
          from,
          to,
          title: `attempt ${a.attempt} of ${name}: ${a.status}${a.exit_code != null ? ` (exit ${a.exit_code})` : ""}, ${span(to - from)}${a.finished_at ? "" : " so far"}`,
          color: ATTEMPT_COLOR[a.status] ?? "#b91c1c",
        });
      }
      for (const w of waits) {
        const from = t(w.started_at);
        const to = t(w.ended_at);
        bars.push({
          kind: "wait",
          sub: w.kind,
          from,
          to,
          title: `${name} waited for ${WAIT_TEXT[w.kind] ?? w.kind} ${span(to - from)}${w.ended_at ? "" : " so far"}${w.reason ? `: ${w.reason}` : ""}`,
          color: WAIT_COLOR[w.kind] ?? "#475569",
        });
      }
      out.push({ key: `${run.item_id}-${node}`, label: `${name}${visits.length > 1 ? ` ×${visits.length}` : ""}`, depth: run.depth, header: false, bars });
    }
  }
  return out;
}

/** Ticks every 1 s … 7 d, about six across. */
function ticks(t0: number, t1: number): number[] {
  const steps = [1, 5, 15, 30, 60, 300, 900, 1800, 3600, 3 * 3600, 6 * 3600, 86400, 7 * 86400].map((s) => s * 1000);
  const step = steps.find((s) => (t1 - t0) / s <= 6) ?? steps[steps.length - 1];
  const out: number[] = [];
  for (let x = 0; x <= t1 - t0; x += step) out.push(x);
  return out;
}

const LABEL = 15;
const ROW = 40;
const HEADER = 22;
const AXIS = 22;

/**
 * `until`: where what is still open ends (now on the desktop, when a revision was taken in the
 * viewer). The runs a run called are shown when the reader asks.
 */
export function Timeline({ data, until, label }: { data: TimelineData; until: string; label: string }) {
  const [withChildren, setWithChildren] = useState(false);
  // Drawn at the width it is shown at, so that its text keeps its size.
  const box = useRef<HTMLDivElement>(null);
  const [W, setW] = useState(640);
  useLayoutEffect(() => {
    const el = box.current;
    if (!el) return;
    const fit = () => setW(Math.max(240, Math.round(el.getBoundingClientRect().width)));
    fit();
    const observer = new ResizeObserver(fit);
    observer.observe(el);
    return () => observer.disconnect();
  }, []);
  const end = Date.parse(until);
  const shown = data.runs.filter((r) => withChildren || r.depth === 0);
  const all = rows(shown, end);
  const bars = all.flatMap((r) => r.bars);
  const t0 = Math.min(...bars.map((b) => b.from), ...shown.filter((r) => r.started_at).map((r) => Date.parse(r.started_at!)), end);
  const t1 = Math.max(t0 + 1000, ...bars.map((b) => b.to));
  const x = (t: number) => ((t - t0) / (t1 - t0)) * (W - 8) + 4;
  let y = AXIS;
  const placed = all.map((r) => {
    const top = y;
    y += r.header ? HEADER : ROW;
    return { ...r, top };
  });
  const children = data.runs.length - data.runs.filter((r) => r.depth === 0).length + (data.runs_left_out ?? 0);
  const root = data.runs.find((r) => r.depth === 0);
  return (
    <figure className="tg-timeline" style={{ margin: 0 }}>
      <div style={{ display: "flex", gap: 12, alignItems: "baseline", flexWrap: "wrap" }}>
        <span className="muted small">
          {root?.ended_at ? "The whole run" : "The run so far"}, from {new Date(t0).toLocaleString()} ({span(t1 - t0)})
        </span>
        {withChildren && (data.runs_left_out ?? 0) > 0 && (
          <span className="muted small" data-left-out={data.runs_left_out}>
            {data.runs_left_out} more {data.runs_left_out === 1 ? "run" : "runs"} it called not drawn: a timeline is cut at 5,000 rows
          </span>
        )}
        {children > 0 && (
          <label className="small">
            <input type="checkbox" checked={withChildren} onChange={(e) => setWithChildren(e.target.checked)} /> With the runs it called ({children})
          </label>
        )}
      </div>
      <div ref={box} style={{ width: "100%" }} />
      <svg viewBox={`0 0 ${W} ${y + 4}`} width={W} height={y + 4} role="img" aria-label={label} style={{ display: "block", fontSize: 11 }}>
        <defs>
          <pattern id="tg-wait-hatch" width="6" height="6" patternUnits="userSpaceOnUse" patternTransform="rotate(45)">
            <rect width="3" height="6" fill="white" fillOpacity="0.35" />
          </pattern>
        </defs>
        {ticks(t0, t1).map((d) => (
          <g key={d}>
            <line x1={x(t0 + d)} x2={x(t0 + d)} y1={AXIS - 4} y2={y} stroke="currentColor" strokeOpacity={0.12} />
            <text x={x(t0 + d) + 2} y={AXIS - 8} fill="currentColor" fillOpacity={0.6}>
              {d === 0 ? "start" : `+${span(d)}`}
            </text>
          </g>
        ))}
        {placed.map((r) => (
          <g key={r.key} data-row={r.label}>
            <text x={4 + r.depth * 12} y={r.top + LABEL - 2} fill="currentColor" fontWeight={r.header ? 600 : 400}>
              {r.label}
            </text>
            {r.bars.map((b, i) => {
              const top = b.kind === "attempt" ? r.top + LABEL + 13 : b.kind === "wait" ? r.top + LABEL + 19 : r.top + LABEL + 1;
              const height = b.kind === "attempt" ? 5 : b.kind === "wait" ? 6 : 11;
              const left = x(b.from);
              return (
                <g key={i}>
                  <rect
                    data-kind={b.sub ? `${b.kind}-${b.sub}` : b.kind}
                    aria-label={b.title}
                    x={left}
                    y={top}
                    width={Math.max(2, x(b.to) - left)}
                    height={height}
                    rx={2}
                    fill={b.color}
                    fillOpacity={b.kind === "pending" ? 0.45 : 1}
                  >
                    <title>{b.title}</title>
                  </rect>
                  {b.kind === "wait" && <rect x={left} y={top} width={Math.max(2, x(b.to) - left)} height={height} fill="url(#tg-wait-hatch)" pointerEvents="none" />}
                </g>
              );
            })}
          </g>
        ))}
      </svg>
      <figcaption className="muted small" style={{ display: "flex", gap: 10, flexWrap: "wrap" }}>
        <span><Swatch color="#94a3b8" faded /> waiting to be started</span>
        <span><Swatch color="#0ea5e9" /> under way</span>
        <span><Swatch color="#64748b" /> done</span>
        <span><Swatch color="#15803d" /> attempt that succeeded</span>
        <span><Swatch color="#b91c1c" /> attempt that failed</span>
        {(Object.keys(WAIT_COLOR) as WaitKind[]).map((k) => (
          <span key={k}>
            <Swatch color={WAIT_COLOR[k]} /> waited for {WAIT_TEXT[k]}
          </span>
        ))}
      </figcaption>
    </figure>
  );
}

function Swatch({ color, faded }: { color: string; faded?: boolean }) {
  return <i style={{ display: "inline-block", width: 10, height: 10, borderRadius: 2, background: color, opacity: faded ? 0.45 : 1, verticalAlign: "middle" }} />;
}
