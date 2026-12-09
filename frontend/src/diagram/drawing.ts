import { useEffect, useMemo, useState } from "react";
import type { CSSProperties } from "react";
import { keepPreviousData, useQuery } from "@tanstack/react-query";
import { api, type Drawing, type Graph, type Place } from "../api";

/**
 * How the graph is drawn beyond its shapes, asked from the backend (`process_drawing`): the line of
 * every edge and where the names are written. The diagram decides none of that itself.
 * While `hold` is set (a node is being dragged) nothing is asked; what is known stays in use.
 * `current` says that what is returned belongs to the graph as it is now.
 */
export function useDrawing(graph: Graph, hold: boolean): { drawing: Drawing | undefined; current: boolean } {
  const key = useMemo(() => JSON.stringify({ nodes: graph.nodes, edges: graph.edges }), [graph]);
  const [asked, setAsked] = useState(key);
  useEffect(() => {
    if (hold || key === asked) return;
    // A name being typed or a frame being resized changes the graph many times a second.
    const timer = window.setTimeout(() => setAsked(key), 40);
    return () => window.clearTimeout(timer);
  }, [key, asked, hold]);
  const query = useQuery({
    queryKey: ["drawing", asked],
    queryFn: () => api.processDrawing(JSON.parse(asked) as Graph),
    staleTime: Infinity,
    gcTime: 30_000,
    retry: false,
    placeholderData: keepPreviousData,
  });
  return { drawing: query.data, current: asked === key && query.isSuccess && !query.isPlaceholderData };
}

type Point = [number, number];

/**
 * The backend's line for an edge, laid onto where the edge's two ends are on the canvas right now.
 * Undefined when the line no longer fits (an end was moved since it was worked out); a line whose
 * two ends moved together (a frame being dragged with its inner steps) moves with them.
 */
export function fitLine(line: Point[] | undefined, sx: number, sy: number, tx: number, ty: number): Point[] | undefined {
  if (!line || line.length < 2) return undefined;
  const [a, b] = [line[0], line[line.length - 1]];
  const [dx, dy] = [sx - a[0], sy - a[1]];
  if (Math.abs(tx - b[0] - dx) > 3 || Math.abs(ty - b[1] - dy) > 3) return undefined;
  const pts = line.map(([x, y]): Point => [x + dx, y + dy]);
  // The ends are where the canvas has them, to the fraction of a pixel; the stretches next to them stay straight.
  const snap = (end: number, next: number, to: Point) => {
    if (pts.length > 2) {
      if (Math.abs(pts[end][0] - pts[next][0]) < 0.5) pts[next] = [to[0], pts[next][1]];
      else pts[next] = [pts[next][0], to[1]];
    }
    pts[end] = to;
  };
  snap(0, 1, [sx, sy]);
  snap(pts.length - 1, pts.length - 2, [tx, ty]);
  return pts;
}

/** How high the arch is by which a flow hops over another, in pixels. */
const HOP = 5;

/**
 * An SVG path through the corner points, with the corners rounded. At each of the `hops` that
 * lies on a level stretch, clear of its corners, the line rises in a small arch: there it crosses
 * another flow, which it has nothing to do with.
 */
export function pathThrough(pts: Point[], radius = 7, hops: Point[] = []): string {
  // The arches on the stretch from a to b, in the order the line meets them.
  const arches = (a: Point, b: Point): string => {
    if (Math.abs(a[1] - b[1]) > 0.6) return "";
    const [lo, hi] = [Math.min(a[0], b[0]) + radius + HOP, Math.max(a[0], b[0]) - radius - HOP];
    const forward = b[0] > a[0];
    const on = hops.filter((h) => Math.abs(h[1] - a[1]) < 1.5 && h[0] >= lo - 0.5 && h[0] <= hi + 0.5).map((h) => h[0]);
    on.sort((p, q) => (forward ? p - q : q - p));
    let out = "";
    let last = Infinity;
    for (const x of on) {
      if (Math.abs(x - last) < 2 * HOP + 1) continue; // two crossings side by side: one arch does not fit beside the other
      const [from, to] = forward ? [x - HOP, x + HOP] : [x + HOP, x - HOP];
      out += `L${from} ${a[1]}A${HOP} ${HOP} 0 0 ${forward ? 1 : 0} ${to} ${a[1]}`;
      last = x;
    }
    return out;
  };
  let d = `M${pts[0][0]} ${pts[0][1]}`;
  for (let i = 1; i < pts.length - 1; i++) {
    const [p, c, n] = [pts[i - 1], pts[i], pts[i + 1]];
    const before = Math.hypot(c[0] - p[0], c[1] - p[1]);
    const after = Math.hypot(n[0] - c[0], n[1] - c[1]);
    const r = Math.min(radius, before / 2, after / 2);
    d += arches(p, c);
    if (r < 0.5) {
      d += `L${c[0]} ${c[1]}`;
      continue;
    }
    const from: Point = [c[0] + ((p[0] - c[0]) / before) * r, c[1] + ((p[1] - c[1]) / before) * r];
    const to: Point = [c[0] + ((n[0] - c[0]) / after) * r, c[1] + ((n[1] - c[1]) / after) * r];
    d += `L${from[0]} ${from[1]}Q${c[0]} ${c[1]} ${to[0]} ${to[1]}`;
  }
  const last = pts[pts.length - 1];
  return `${d}${arches(pts[pts.length - 2], last)}L${last[0]} ${last[1]}`;
}

/** How a text box is hung on its point: `bottom-left` puts its lower left corner there, `top` the middle of its upper edge. */
export function hang(anchor: string): { shift: string; align: CSSProperties["textAlign"] } {
  const x = anchor.endsWith("left") ? "0" : anchor.endsWith("right") ? "-100%" : "-50%";
  const y = anchor.startsWith("top") ? "0" : anchor.startsWith("bottom") ? "-100%" : "-50%";
  return { shift: `${x}, ${y}`, align: anchor.endsWith("left") ? "left" : anchor.endsWith("right") ? "right" : "center" };
}

/** The style that writes the name of a node where the backend placed it (relative to the node's corner). */
export function nameStyle(place: Place): CSSProperties {
  const { shift, align } = hang(place.anchor);
  // A name with no room for all of it is cut to the room it has (see `.label.cut`).
  const cut = place.room ? { width: place.room } : {};
  return { left: place.x, top: place.y, bottom: "auto", marginTop: 0, transform: `translate(${shift})`, textAlign: align, ...cut };
}
