/**
 * What each step of an item's diagram says beyond where the item is: a mandatory check and where it
 * stands, a result gone stale, a state waiting, a lock held or waited for, a loop paused by its
 * progress check, a run under way or failed, a request outside still open. One rule for the desktop (live) and the viewer (published), so both say the
 * same thing about the same step. Props in, words out: no requests.
 */

export type StepMarkKind = "mandatory" | "stale" | "waiting" | "lock" | "paused" | "run" | "request" | "bypass";

export interface StepMark {
  kind: StepMarkKind;
  /** The whole sentence, as read out and as the viewer writes it. */
  text: string;
  /** A word or two for a badge. */
  short: string;
}

export interface StepMarkInputs {
  gates?: { node_id: string; mandatory: boolean; state: string; cause?: string | null }[];
  waiting?: { node_id: string }[];
  loops?: { node_id: string; paused?: { detail: string } | null }[];
  jobs?: Record<string, { status: string }>;
  external?: { node_id?: string | null; status?: string }[];
  /** The bypasses asked for the item (`bypasses` of its gate report). */
  bypasses?: { node_id: string; state: string; holds?: boolean }[];
  /** What the item's work holds and waits for (resource_status, or the published `item:<id>/locks`). */
  locks?: {
    holds?: { node_id?: string | null; key: string; mode: string }[];
    waiting?: { node_id?: string | null; waits_for: string[] }[];
  } | null;
}

export function stepMarks(i: StepMarkInputs): Record<string, StepMark[]> {
  const out: Record<string, StepMark[]> = {};
  const mark = (node: string | null | undefined, m: StepMark) => {
    if (node) (out[node] ??= []).push(m);
  };
  for (const g of i.gates ?? []) {
    if (g.mandatory) mark(g.node_id, { kind: "mandatory", text: `⚑ mandatory: ${g.state.replace(/_/g, " ")}`, short: g.state.replace(/_/g, " ") });
  }
  // A result worked out from inputs that have changed since: it no longer counts.
  for (const g of i.gates ?? []) {
    if (g.state === "stale") mark(g.node_id, { kind: "stale", text: `↻ stale: ${g.cause || "an input changed"}`, short: "stale" });
  }
  // Let past by a person: said apart from any result, never as a pass.
  for (const b of i.bypasses ?? []) {
    if (b.holds) mark(b.node_id, { kind: "bypass", text: "⤼ bypassed: let past by a person, not accepted", short: "bypassed" });
    else if (b.state === "requested" || b.state === "confirmed") {
      mark(b.node_id, { kind: "bypass", text: `⤼ bypass ${b.state === "requested" ? "asked for" : "confirmed, to be approved"}`, short: "bypass asked" });
    }
  }
  for (const w of i.waiting ?? []) mark(w.node_id, { kind: "waiting", text: "⏳ waiting", short: "waiting" });
  for (const h of i.locks?.holds ?? []) mark(h.node_id, { kind: "lock", text: `🔒 holds ${h.key} (${h.mode})`, short: "holds" });
  for (const w of i.locks?.waiting ?? []) {
    mark(w.node_id, { kind: "lock", text: `🔒 waits: ${w.waits_for.join("; ") || "for a lock"}`, short: "waits" });
  }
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
