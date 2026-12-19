/**
 * What each step of an item's diagram says beyond where the item is: a mandatory check and where it
 * stands, a state waiting, a loop paused by its progress check, a run under way or failed, a request
 * outside still open. One rule for the desktop (live) and the viewer (published), so both say the
 * same thing about the same step. Props in, words out: no requests.
 */

export type StepMarkKind = "mandatory" | "waiting" | "paused" | "run" | "request";

export interface StepMark {
  kind: StepMarkKind;
  /** The whole sentence, as read out and as the viewer writes it. */
  text: string;
  /** A word or two for a badge. */
  short: string;
}

export interface StepMarkInputs {
  gates?: { node_id: string; mandatory: boolean; state: string }[];
  waiting?: { node_id: string }[];
  loops?: { node_id: string; paused?: { detail: string } | null }[];
  jobs?: Record<string, { status: string }>;
  external?: { node_id?: string | null; status?: string }[];
}

export function stepMarks(i: StepMarkInputs): Record<string, StepMark[]> {
  const out: Record<string, StepMark[]> = {};
  const mark = (node: string | null | undefined, m: StepMark) => {
    if (node) (out[node] ??= []).push(m);
  };
  for (const g of i.gates ?? []) {
    if (g.mandatory) mark(g.node_id, { kind: "mandatory", text: `⚑ mandatory: ${g.state.replace(/_/g, " ")}`, short: g.state.replace(/_/g, " ") });
  }
  for (const w of i.waiting ?? []) mark(w.node_id, { kind: "waiting", text: "⏳ waiting", short: "waiting" });
  for (const l of i.loops ?? []) if (l.paused) mark(l.node_id, { kind: "paused", text: `⏸ paused: ${l.paused.detail}`, short: "paused" });
  // Runs and outside requests still under way, and runs that failed; finished ones say nothing.
  for (const [node, j] of Object.entries(i.jobs ?? {})) {
    if (["queued", "running", "failed"].includes(j.status)) mark(node, { kind: "run", text: `⚙ run ${j.status}`, short: j.status });
  }
  for (const r of i.external ?? []) {
    if (r.status && ["pending", "claimed", "running"].includes(r.status)) mark(r.node_id, { kind: "request", text: `↗ request ${r.status}`, short: r.status });
  }
  return out;
}

/** The marks as sentences, per step. */
export function markTexts(marks: Record<string, StepMark[]>): Record<string, string[]> {
  return Object.fromEntries(Object.entries(marks).map(([node, list]) => [node, list.map((m) => m.text)]));
}
