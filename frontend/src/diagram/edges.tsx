import { Fragment, memo, type CSSProperties, type ReactNode } from "react";
import { BaseEdge, EdgeLabelRenderer, Position, getSmoothStepPath, useInternalNode, type Edge, type EdgeProps, type InternalNode } from "@xyflow/react";
import type { GEdge, Place } from "../api";
import { fitLine, hang, pathThrough } from "./drawing";
import type { Mode } from "./nodes";

export type TgEdgeData = {
  edge: GEdge;
  mode: Mode;
  /** Track mode: how many times the item travelled this edge. */
  count: number;
  /** The edge leads back to an earlier state (a rework loop). */
  rework: boolean;
  /** The label is a gate outcome and sits next to the gate. */
  fromGate: boolean;
  /** Taken when none of the gate's conditions is true. */
  isDefault: boolean;
  /** The line the backend worked out for the edge: its corner points. */
  line?: [number, number][];
  /** Where the backend lets this flow hop over another it crosses: points on `line`. */
  hops?: [number, number][];
  /** Where the backend put the name and the condition of the edge. */
  places?: Place[];
  /** Selects this edge; lets a click on the label do what a click on the line does. */
  onSelect?: () => void;
};

export type TgEdge = Edge<TgEdgeData, "tg">;

/** Colours used for both the stroke and the arrow head (markers cannot read CSS variables). */
export const EDGE_COLORS = {
  normal: "#667085",
  rework: "#d92d20",
  traversed: "#12925a",
  faded: "#b6bcc8",
  selected: "#2563eb",
};

export function edgeColor(data: Pick<TgEdgeData, "mode" | "count" | "rework">, selected: boolean): string {
  if (selected) return EDGE_COLORS.selected;
  if (data.mode === "track") return data.count > 0 ? EDGE_COLORS.traversed : EDGE_COLORS.faded;
  return data.rework ? EDGE_COLORS.rework : EDGE_COLORS.normal;
}

/** The middle of one side of a node as it stands on the canvas right now: where the backend's lines begin and end. */
function sidePoint(node: InternalNode | undefined, side: Position): [number, number] | undefined {
  if (!node) return undefined;
  const { x, y } = node.internals.positionAbsolute;
  const w = node.measured.width ?? node.width ?? 0;
  const h = node.measured.height ?? node.height ?? 0;
  if (side === Position.Left) return [x, y + h / 2];
  if (side === Position.Top) return [x + w / 2, y];
  if (side === Position.Bottom) return [x + w / 2, y + h];
  return [x + w, y + h / 2];
}

type Anchor = { x: number; y: number; shift: string; align: CSSProperties["textAlign"] };

/** Where an outcome label goes: beside the gate, clear of the line. `below` is the far side of the line. */
function nearSource(position: Position, x: number, y: number, below: boolean): Anchor {
  switch (position) {
    case Position.Right:
      return { x: x + 9, y: below ? y + 4 : y - 4, shift: below ? "0, 0" : "0, -100%", align: "left" };
    case Position.Left:
      return { x: x - 9, y: below ? y + 4 : y - 4, shift: below ? "-100%, 0" : "-100%, -100%", align: "right" };
    case Position.Bottom:
      return { x: x + 7, y: y + 7, shift: "0, 0", align: "left" };
    default:
      return { x: x + 7, y: y - 7, shift: "0, -100%", align: "left" };
  }
}

/** The BPMN mark of a default flow: a short slash across the line where it leaves its source. */
function defaultMark(position: Position, x: number, y: number): string {
  const d = 13;
  switch (position) {
    case Position.Right:
      return `M${x + d - 4} ${y + 6}L${x + d + 4} ${y - 6}`;
    case Position.Left:
      return `M${x - d - 4} ${y + 6}L${x - d + 4} ${y - 6}`;
    case Position.Bottom:
      return `M${x - 6} ${y + d + 4}L${x + 6} ${y + d - 4}`;
    default:
      return `M${x - 6} ${y - d + 4}L${x + 6} ${y - d - 4}`;
  }
}

export const TgEdgeView = memo(function TgEdgeView(props: EdgeProps<TgEdge>) {
  const { sourceX, sourceY, targetX, targetY, sourcePosition, targetPosition, data, selected, markerEnd } = props;
  const sourceNode = useInternalNode(props.source);
  const targetNode = useInternalNode(props.target);
  if (!data) return null;
  const { edge, mode, count } = data;
  // Loops that leave and arrive on the same side run outside the nodes; longer loops run further out
  // so that several loops into the same merge point stay apart.
  const sameSide = sourcePosition === targetPosition;
  const span = Math.abs(targetX - sourceX) + Math.abs(targetY - sourceY);
  // The layout says how far out a line runs that it sent around something (`data.detour`).
  const detour = Number(edge.data?.detour);
  const offset = sameSide ? (detour > 0 ? detour : 26 + Math.min(120, span * 0.05)) : 20;
  // The line and the places of the texts come from the backend. Until they are known, and while an
  // end is being dragged away from where they were worked out for, a plain stepped line stands in.
  const from = sidePoint(sourceNode, sourcePosition);
  const to = sidePoint(targetNode, targetPosition);
  const drawn = from && to ? fitLine(data.line, from[0], from[1], to[0], to[1]) : undefined;
  const shift = drawn && data.line ? [drawn[0][0] - data.line[0][0], drawn[0][1] - data.line[0][1]] : [0, 0];
  const [stepped, labelX, labelY] = getSmoothStepPath({
    sourceX,
    sourceY,
    sourcePosition,
    targetX,
    targetY,
    targetPosition,
    borderRadius: 7,
    offset,
  });
  const hops = (data.hops ?? []).map(([x, y]): [number, number] => [x + shift[0], y + shift[1]]);
  const path = drawn ? pathThrough(drawn, 7, hops) : stepped;
  const color = edgeColor(data, !!selected);
  const traversed = mode === "track" && count > 0;
  const kindClass = edge.kind.replace(":", "-");
  const dash: Record<string, string | undefined> = {
    "bpmn:messageFlow": "7 5",
    "bpmn:association": "2 4",
    "vsm:push": "11 6",
    "vsm:electronicInfo": "9 3 2 3",
  };
  const width: Record<string, number> = { "vsm:push": 4, "vsm:shipment": 5, "vsm:pull": 2.4 };
  const strokeWidth = (width[edge.kind] ?? 1.6) + (traversed ? 1.6 : 0) + (selected ? 0.6 : 0);
  // Following an item: a flow it never took is drawn faint and dashed (as the viewer draws it).
  const notTaken = mode === "track" && !traversed && (edge.kind === "bpmn:sequenceFlow" || edge.kind.startsWith("vsm:"));

  const name = edge.name ?? "";
  const text = [name, traversed && count > 1 ? `×${count}` : ""].filter(Boolean).join(" ");
  const condition = (edge.condition ?? "").trim();
  const state = `${traversed ? "traversed" : ""} ${mode === "track" && !traversed ? "faded" : ""}`;
  const title = [edge.description, condition && `Taken when: ${condition}`, data.isDefault && "Default: taken when no condition is true"]
    .filter(Boolean)
    .join("\n");
  // Beside a gate the name sits on one side of the line and the condition on the other. A horizontal
  // flow leaves little room before the next node, so the condition is cut to the gap (the tooltip has it whole).
  const horizontal = sourcePosition === Position.Right || sourcePosition === Position.Left;
  const room = horizontal && !sameSide ? Math.max(54, Math.abs(targetX - sourceX) - 10) : 170;
  const label = (anchor: Anchor, extra: string, content: ReactNode, maxWidth?: number) => (
    <div
      className={`tg-edge-label ${extra} ${state}`}
      data-edge={edge.id}
      style={{ transform: `translate(${anchor.shift}) translate(${anchor.x}px, ${anchor.y}px)`, color, textAlign: anchor.align, maxWidth }}
      title={title || undefined}
      onClick={data.onSelect}
    >
      {content}
    </div>
  );
  const middle: Anchor = { x: labelX, y: labelY, shift: "-50%, -50%", align: "left" };

  return (
    <>
      {mode === "track" && <title>{notTaken ? "Not taken" : `Taken ${count} time${count === 1 ? "" : "s"}`}</title>}
      <BaseEdge
        path={path}
        markerEnd={markerEnd}
        interactionWidth={18}
        className={`tg-edge ${kindClass}${notTaken ? " not-taken" : ""}`}
        style={{ stroke: color, strokeWidth, strokeDasharray: notTaken ? "5 4" : dash[edge.kind] }}
      />
      {data.isDefault && <path className="tg-edge-default" d={defaultMark(sourcePosition, drawn ? drawn[0][0] : sourceX, drawn ? drawn[0][1] : sourceY)} style={{ stroke: color }} />}
      {(text || condition) && (
        <EdgeLabelRenderer>
          {drawn && data.places ? (
            data.places.map((place, i) => {
              const { shift: hung, align } = hang(place.anchor);
              const anchor: Anchor = { x: place.x + shift[0], y: place.y + shift[1], shift: hung, align };
              const both = place.show === "both" || place.show === undefined;
              return (
                <Fragment key={i}>
                  {label(
                    anchor,
                    place.show === "name" ? "outcome" : place.show === "condition" ? "condition" : condition ? "stacked placed" : "placed",
                    <>
                      {place.show !== "condition" && text}
                      {both && condition && <span className="condition">{condition}</span>}
                      {place.show === "condition" && condition}
                    </>,
                    place.room,
                  )}
                </Fragment>
              );
            })
          ) : data.fromGate && horizontal ? (
            <>
              {text && label(nearSource(sourcePosition, sourceX, sourceY, false), "outcome", text)}
              {condition && label(nearSource(sourcePosition, sourceX, sourceY, true), "condition", condition, room)}
            </>
          ) : data.fromGate ? (
            // A flow leaving upwards or downwards has room beside it: name and condition stack there.
            label(
              nearSource(sourcePosition, sourceX, sourceY, false),
              "outcome",
              <>
                {text}
                {condition && <span className="condition">{condition}</span>}
              </>,
              room,
            )
          ) : (
            label(
              middle,
              condition ? "stacked" : "",
              <>
                {text}
                {condition && <span className="condition">{condition}</span>}
              </>,
            )
          )}
        </EdgeLabelRenderer>
      )}
    </>
  );
});
