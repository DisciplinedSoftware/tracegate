// What sits on what and what is inside what. Every position is an absolute canvas coordinate, so the
// editor itself keeps things together: the steps of a sub-process move with its frame, and a boundary
// event stays on the border of its action.
import type { GNode, Graph, NodeKind } from "../api";

export type Kinds = Map<string, NodeKind>;
export interface Rect {
  x: number;
  y: number;
  width: number;
  height: number;
}

/** Room a frame keeps around its inner steps; more at the top, for its name. */
export const FRAME_PAD = { side: 30, top: 44, bottom: 34 };
/** The least room between the border of a frame and what is inside it. */
const FRAME_GAP = 8;

export function rectOf(n: GNode, kinds: Kinds): Rect {
  const kind = kinds.get(n.kind);
  const p = n.position ?? { x: 0, y: 0 };
  return { x: p.x, y: p.y, width: n.size?.width ?? kind?.width ?? 120, height: n.size?.height ?? kind?.height ?? 60 };
}

export const isBoundary = (n: GNode) => n.kind === "bpmn:boundaryEvent";

/** A sub-process drawn as a frame around its inner steps. */
export function isExpanded(graph: Graph, id: string): boolean {
  return graph.nodes.some((n) => n.parent === id);
}

/** Everything that goes where `id` goes: what is inside it and what sits on it, to any depth. */
export function dependents(graph: Graph, id: string): Set<string> {
  const out = new Set<string>();
  let grew = true;
  while (grew) {
    grew = false;
    for (const n of graph.nodes) {
      if (out.has(n.id) || n.id === id) continue;
      const on = [n.parent, n.attached_to].some((link) => link !== undefined && (link === id || out.has(link)));
      if (on) {
        out.add(n.id);
        grew = true;
      }
    }
  }
  return out;
}

/** Removes a node with what is inside it, what sits on it, and every connection of those. */
export function removeNode(graph: Graph, id: string): Graph {
  const gone = dependents(graph, id);
  gone.add(id);
  return {
    nodes: graph.nodes.filter((n) => !gone.has(n.id)),
    edges: graph.edges.filter((e) => !gone.has(e.source) && !gone.has(e.target)),
  };
}

/** Moves what belongs to `id` by the same amount. */
export function moveDependents(graph: Graph, id: string, dx: number, dy: number): Graph {
  if (dx === 0 && dy === 0) return graph;
  const with_ = dependents(graph, id);
  if (with_.size === 0) return graph;
  return {
    ...graph,
    nodes: graph.nodes.map((n) =>
      with_.has(n.id) && n.position ? { ...n, position: { x: Math.round(n.position.x + dx), y: Math.round(n.position.y + dy) } } : n,
    ),
  };
}

/** The top-left corner that puts an event of the given size on the border of `host`, nearest to `center`. */
export function onBorder(host: Rect, size: { width: number; height: number }, center: { x: number; y: number }): { x: number; y: number } {
  const cx = Math.min(host.x + host.width, Math.max(host.x, center.x));
  const cy = Math.min(host.y + host.height, Math.max(host.y, center.y));
  const edges: [number, number, number][] = [
    [Math.abs(cy - host.y), cx, host.y],
    [Math.abs(cy - (host.y + host.height)), cx, host.y + host.height],
    [Math.abs(cx - host.x), host.x, cy],
    [Math.abs(cx - (host.x + host.width)), host.x + host.width, cy],
  ];
  edges.sort((a, b) => a[0] - b[0]);
  const [, x, y] = edges[0];
  return { x: Math.round(x - size.width / 2), y: Math.round(y - size.height / 2) };
}

/** The innermost sub-process whose area contains the point, leaving out some nodes. */
export function frameAt(graph: Graph, kinds: Kinds, point: { x: number; y: number }, exclude: Set<string>): GNode | undefined {
  let best: GNode | undefined;
  let area = Infinity;
  for (const n of graph.nodes) {
    if (n.kind !== "bpmn:subProcess" || exclude.has(n.id)) continue;
    const r = rectOf(n, kinds);
    const inside = point.x >= r.x && point.x <= r.x + r.width && point.y >= r.y && point.y <= r.y + r.height;
    if (inside && r.width * r.height < area) {
      best = n;
      area = r.width * r.height;
    }
  }
  return best;
}

/** The action or sub-process under a point, innermost first; where a boundary event can be put. */
export function actionAt(graph: Graph, kinds: Kinds, point: { x: number; y: number }, margin = 14): GNode | undefined {
  let best: GNode | undefined;
  let area = Infinity;
  for (const n of graph.nodes) {
    if (kinds.get(n.kind)?.category !== "action") continue;
    const r = rectOf(n, kinds);
    const inside = point.x >= r.x - margin && point.x <= r.x + r.width + margin && point.y >= r.y - margin && point.y <= r.y + r.height + margin;
    if (inside && r.width * r.height < area) {
      best = n;
      area = r.width * r.height;
    }
  }
  return best;
}

function depth(graph: Graph, n: GNode): number {
  let d = 0;
  let at: GNode | undefined = n;
  const seen = new Set<string>();
  while (at?.parent && !seen.has(at.id)) {
    seen.add(at.id);
    at = graph.nodes.find((x) => x.id === at!.parent);
    d += 1;
  }
  return d;
}

/**
 * Makes the picture consistent: every frame encloses its inner steps (frames only grow), and every
 * boundary event sits on the border of its action. Returns the same graph when nothing had to move.
 */
export function fitFrames(graph: Graph, kinds: Kinds): Graph {
  const nodes = new Map(graph.nodes.map((n) => [n.id, n]));
  let changed = false;
  const frames = graph.nodes.filter((n) => n.kind === "bpmn:subProcess" && isExpanded(graph, n.id)).sort((a, b) => depth(graph, b) - depth(graph, a));
  for (const frame of frames) {
    let [x0, y0, x1, y1] = [Infinity, Infinity, -Infinity, -Infinity];
    for (const child of nodes.values()) {
      if (child.parent !== frame.id) continue;
      const r = rectOf(child, kinds);
      x0 = Math.min(x0, r.x);
      y0 = Math.min(y0, r.y);
      x1 = Math.max(x1, r.x + r.width);
      y1 = Math.max(y1, r.y + r.height);
    }
    if (!isFinite(x0)) continue;
    const now = nodes.get(frame.id)!;
    const r = rectOf(now, kinds);
    // A frame that was never given a size is drawn around its steps, with room for its name. One
    // that has a size is left alone as long as it encloses them, and only grows when it does not.
    const sized = !!now.size;
    const pad = sized ? { side: FRAME_GAP, top: FRAME_GAP, bottom: FRAME_GAP } : FRAME_PAD;
    const need = { x0: x0 - pad.side, y0: y0 - pad.top, x1: x1 + pad.side, y1: y1 + pad.bottom };
    const nx0 = sized ? Math.min(r.x, need.x0) : need.x0;
    const ny0 = sized ? Math.min(r.y, need.y0) : need.y0;
    const nx1 = sized ? Math.max(r.x + r.width, need.x1) : need.x1;
    const ny1 = sized ? Math.max(r.y + r.height, need.y1) : need.y1;
    const next = { x: Math.round(nx0), y: Math.round(ny0), width: Math.round(nx1 - nx0), height: Math.round(ny1 - ny0) };
    if (!sized || next.x !== r.x || next.y !== r.y || next.width !== r.width || next.height !== r.height) {
      nodes.set(frame.id, { ...now, position: { x: next.x, y: next.y }, size: { width: next.width, height: next.height } });
      changed = true;
    }
  }
  for (const n of graph.nodes) {
    if (!isBoundary(n) || !n.attached_to) continue;
    const host = nodes.get(n.attached_to);
    if (!host) continue;
    const me = rectOf(nodes.get(n.id)!, kinds);
    const snapped = onBorder(rectOf(host, kinds), me, { x: me.x + me.width / 2, y: me.y + me.height / 2 });
    if (Math.abs(snapped.x - me.x) > 1 || Math.abs(snapped.y - me.y) > 1) {
      nodes.set(n.id, { ...nodes.get(n.id)!, position: snapped });
      changed = true;
    }
  }
  return changed ? { ...graph, nodes: graph.nodes.map((n) => nodes.get(n.id)!) } : graph;
}

/** Whether a flow may run between two nodes: not across the border of a sub-process, not into a boundary event. */
export function flowAllowed(graph: Graph, kinds: Kinds, source: string, target: string): boolean {
  const a = graph.nodes.find((n) => n.id === source);
  const b = graph.nodes.find((n) => n.id === target);
  if (!a || !b) return false;
  const flows = (n: GNode) => {
    const c = kinds.get(n.kind)?.category;
    return c !== "artifact" && c !== "container";
  };
  if (!flows(a) || !flows(b)) return true; // an association: informational, allowed anywhere
  if (isBoundary(a) && a.data?.event_type === "compensation") return true; // an association to the undoing action
  if (isBoundary(b)) return false;
  const scope = (n: GNode) => (isBoundary(n) ? graph.nodes.find((h) => h.id === n.attached_to)?.parent : n.parent) ?? "";
  return scope(a) === scope(b);
}
