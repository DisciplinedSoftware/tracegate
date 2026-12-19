import type { StepMark } from "../execution/stepMarks";
import { useCallback, useEffect, useMemo, useRef, useState, type DragEvent } from "react";
import {
  Background,
  BackgroundVariant,
  ConnectionMode,
  Controls,
  MarkerType,
  MiniMap,
  ReactFlow,
  ReactFlowProvider,
  useReactFlow,
  Position,
  type Connection,
  type EdgeChangeset,
  type NodeChangeset,
  type NodeHandle,
} from "@xyflow/react";
import "@xyflow/react/dist/style.css";
import type { AttachmentCount, GEdge, GNode, Graph, Meta, NodeKind, Occupant, Resolved, Side, Tracking } from "../api";
import { shortId } from "../util";
import { useDrawing } from "./drawing";
import { TgEdgeView, edgeColor, type TgEdge, type TgEdgeData } from "./edges";
import { Shape, TgNodeView, type Mode, type TgNode } from "./nodes";
import { eventType, listensFor, roles, startsEventSub } from "./performer";
import { actionAt, dependents, fitFrames, flowAllowed, frameAt, isBoundary, isExpanded, moveDependents, onBorder, rectOf, removeNode } from "./structure";

export interface Selection {
  type: "node" | "edge";
  id: string;
}

interface Props {
  graph: Graph;
  meta: Meta;
  resolved: Record<string, Resolved>;
  mode: Mode;
  reworkEdges: string[];
  tracking?: Tracking;
  attachments: Record<string, AttachmentCount>;
  occupancy?: Record<string, Occupant[]>;
  selection: Selection | null;
  onSelect: (s: Selection | null) => void;
  /** Edit mode: called with the changed graph. */
  onChange?: (g: Graph) => void;
  /** View state only, never saved: sub-processes shown closed (what is inside them is hidden). */
  collapsed?: Set<string>;
  /** View state only: the sub-process worked on; the rest is dimmed and the view fits it. */
  focus?: string | null;
  /** View state only: steps chosen together (to group them). */
  chosen?: Set<string>;
  /** Track mode: what each step says beyond where the item is (stepMarks), by node id. */
  marks?: Record<string, StepMark[]>;
}

const nodeTypes = { tg: TgNodeView };
const edgeTypes = { tg: TgEdgeView };
const DRAG_TYPE = "application/tracegate-kind";

const PALETTE: { title: string; kinds: string[] }[] = [
  { title: "BPMN events", kinds: ["bpmn:startEvent", "bpmn:intermediateEvent", "bpmn:endEvent", "bpmn:boundaryEvent"] },
  { title: "BPMN actions", kinds: ["bpmn:task", "bpmn:subProcess", "bpmn:callActivity"] },
  { title: "BPMN gates", kinds: ["bpmn:exclusiveGateway", "bpmn:parallelGateway", "bpmn:inclusiveGateway", "bpmn:eventBasedGateway", "bpmn:complexGateway"] },
  { title: "BPMN artifacts", kinds: ["bpmn:dataObject", "bpmn:dataStore", "bpmn:textAnnotation", "bpmn:lane"] },
  {
    title: "Value stream (VSM)",
    kinds: ["vsm:process", "vsm:inventory", "vsm:supermarket", "vsm:supplier", "vsm:customer", "vsm:productionControl", "vsm:kaizen"],
  },
];

/** How big a handle is drawn (`.tg-handle`): centred on the middle of each side. */
const HANDLE = 9;

/** The four handles of a node, where the browser draws them: every one can start or end a flow. */
function sideHandles(w: number, h: number): NodeHandle[] {
  const half = HANDLE / 2;
  const at: [Position, number, number][] = [
    [Position.Top, w / 2 - half, -half],
    [Position.Right, w - half, h / 2 - half],
    [Position.Bottom, w / 2 - half, h - half],
    [Position.Left, -half, h / 2 - half],
  ];
  return at.map(([position, x, y]) => ({ id: position, type: "source", position, x, y, width: HANDLE, height: HANDLE }));
}

/** The edge without the detour the layout gave it: that was worked out for where things stood then. */
function withoutDetour(e: GEdge): GEdge {
  if (e.data?.detour === undefined) return e;
  const { detour: _gone, ...rest } = e.data;
  return { ...e, data: Object.keys(rest).length ? rest : undefined };
}

function newNode(kind: NodeKind, x: number, y: number): GNode {
  const base = kind.id.split(":")[1].replace(/[A-Z].*$/, "") || "node";
  const named = kind.category === "action" || kind.category === "container" || kind.id.startsWith("vsm:");
  return {
    id: shortId(base),
    kind: kind.id,
    name: named ? kind.label : undefined,
    position: { x: Math.round(x - kind.width / 2), y: Math.round(y - kind.height / 2) },
    size: kind.category === "container" ? { width: kind.width, height: kind.height } : undefined,
    data: kind.id === "bpmn:task" ? { task_type: "user" } : kind.id === "bpmn:boundaryEvent" ? { event_type: "timer", duration: "1h" } : undefined,
  };
}

function Palette({ meta, onAdd }: { meta: Meta; onAdd: (kind: NodeKind) => void }) {
  const kinds = useMemo(() => new Map(meta.node_kinds.map((k) => [k.id, k])), [meta]);
  return (
    <div className="palette">
      {PALETTE.map((group) => (
        <section key={group.title}>
          <h4>{group.title}</h4>
          <div className="palette-items">
            {group.kinds.map((id) => {
              const kind = kinds.get(id);
              if (!kind) return null;
              return (
                <button
                  key={id}
                  className="palette-item"
                  draggable
                  title={
                    id === "bpmn:boundaryEvent"
                      ? `${kind.description}\nDrag onto an action or sub-process, or select one and click.`
                      : id === "bpmn:subProcess"
                        ? `${kind.description}\nDrag onto the canvas, then drop steps onto it to put them inside.`
                        : `${kind.description}\nDrag onto the canvas, or click to add.`
                  }
                  onDragStart={(e) => {
                    e.dataTransfer.setData(DRAG_TYPE, id);
                    e.dataTransfer.effectAllowed = "copy";
                  }}
                  onClick={() => onAdd(kind)}
                >
                  <svg viewBox={`-2 -2 ${kind.width + 4} ${kind.height + 4}`} className={`mini kind-${id.replace(":", "-")}`}>
                    <Shape kind={id} w={kind.width} h={kind.height} data={{}} />
                  </svg>
                  <span>{kind.label}</span>
                </button>
              );
            })}
          </div>
        </section>
      ))}
    </div>
  );
}

function Inner(props: Props) {
  const { meta, resolved, mode, tracking, attachments, occupancy, selection, onSelect, onChange, collapsed, focus, chosen, marks } = props;
  const flow = useReactFlow();
  const wrapper = useRef<HTMLDivElement>(null);
  const editable = mode === "edit" && !!onChange;

  // Handlers read the latest graph and selection through refs, so several
  // changes delivered in one tick build on each other.
  const graphRef = useRef(props.graph);
  const selRef = useRef(selection);
  selRef.current = selection;
  const commit = useCallback(
    (g: Graph) => {
      graphRef.current = g;
      onChange?.(g);
    },
    [onChange],
  );
  const select = useCallback(
    (s: Selection | null) => {
      selRef.current = s;
      onSelect(s);
    },
    [onSelect],
  );

  const kinds = useMemo(() => new Map(meta.node_kinds.map((k) => [k.id, k])), [meta]);
  const rework = useMemo(() => new Set(props.reworkEdges), [props.reworkEdges]);
  // The picture is kept consistent: frames enclose their inner steps and boundary events sit on their
  // action. While a node is being dragged the frames hold still, so a step can be dragged out of one.
  const midDrag = useRef(new WeakSet<Graph>());
  const graph = useMemo(() => (midDrag.current.has(props.graph) ? props.graph : fitFrames(props.graph, kinds)), [props.graph, kinds]);
  graphRef.current = graph;
  // Lines and the places of names are the backend's to work out; while a node is being dragged it is not asked.
  const { drawing, current: drawn } = useDrawing(graph, midDrag.current.has(props.graph));
  const who = useMemo(() => roles(graph, meta, resolved), [graph, meta, resolved]);
  const [hint, setHint] = useState("");
  useEffect(() => {
    if (!hint) return;
    const t = window.setTimeout(() => setHint(""), 4500);
    return () => window.clearTimeout(t);
  }, [hint]);

  const nodes: TgNode[] = useMemo(() => {
    const depthOf = (n: GNode): number => {
      let d = 0;
      for (let at: GNode | undefined = n; at?.parent && d < 20; d++) at = graph.nodes.find((x) => x.id === at!.parent);
      return d;
    };
    const insideNow = new Set((tracking?.inside ?? []).map((v) => v.node_id));
    const byId = new Map(graph.nodes.map((n) => [n.id, n]));
    /** The frames around a node (and the action a boundary event sits on), nearest first. */
    const around = (n: GNode): string[] => {
      const out: string[] = [];
      for (let at = byId.get(n.attached_to ?? n.parent ?? ""); at && out.length < 50; at = byId.get(at.attached_to ?? at.parent ?? "")) out.push(at.id);
      return out;
    };
    return graph.nodes.map((n) => {
        const up = around(n);
        const hidden = !!collapsed && up.some((id) => collapsed.has(id) && byId.get(id)?.kind === "bpmn:subProcess");
        const outside = !!focus && n.id !== focus && !up.includes(focus);
        const kind = kinds.get(n.kind);
        const width = n.size?.width ?? kind?.width ?? 120;
        const height = n.size?.height ?? kind?.height ?? 60;
        const a = attachments[n.id];
        const lane = n.kind === "bpmn:lane";
        const expanded = n.kind === "bpmn:subProcess" && isExpanded(graph, n.id);
        // A boundary event that is listening right now: on a state the item is in, or on a sub-process it is inside.
        let armed: string | undefined;
        if (tracking && isBoundary(n)) {
          const option = tracking.actions.flatMap((x) => (x.action === "close" ? x.boundaries : [])).find((b) => b.node_id === n.id);
          const timer = tracking.jobs[n.id];
          const due = option?.due_at ?? (timer?.status === "queued" ? timer.due_at : null);
          if (due) armed = `Listening: fires at ${new Date(due).toLocaleString()}`;
          else if (option?.listens_for) armed = option.event_type === "multiple" ? `Listening for ${option.listens_for}` : `Listening for ${option.event_type} '${option.listens_for}'`;
          else if (option) armed = `Can take the item from '${graph.nodes.find((h) => h.id === n.attached_to)?.name ?? n.attached_to}' (${option.event_type})`;
          else if (n.attached_to && insideNow.has(n.attached_to) && eventType(n) !== "compensation") armed = `Listening${listensFor(n) ? ` for ${listensFor(n)}` : ""}`;
        }
        // The start event of an event sub-process that can start right now.
        const canStart = tracking?.event_subs?.find((s) => s.start_node_id === n.id);
        if (canStart) {
          armed = canStart.due_at
            ? `Starts '${canStart.name}' at ${new Date(canStart.due_at).toLocaleString()}`
            : canStart.event_type === "multiple"
              ? `Starts '${canStart.name}' on ${canStart.listens_for ?? "one of its events"}`
              : `Starts '${canStart.name}' on ${canStart.event_type}${canStart.listens_for ? ` '${canStart.listens_for}'` : ""}`;
        }
        // What the item is waiting for in this node right now (an active state wins over a pending one).
        const here = tracking?.actions.filter((x) => x.node_id === n.id) ?? [];
        const action = here.find((x) => x.action === "close") ?? here[0];
        return {
          id: n.id,
          type: "tg" as const,
          position: n.position ?? { x: 0, y: 0 },
          width,
          height,
          // The size and the handles are known here: given with the node, the lines do not wait for
          // the browser to measure it. (A node rebuilt after it was measured, as when its drawing
          // arrives, would otherwise lose its handles until measured again, and its lines with them.)
          measured: { width, height },
          handles: lane ? undefined : sideHandles(width, height),
          // Lanes at the very back, then frames (inner ones above outer ones), then steps, then boundary events.
          zIndex: lane ? -40 : expanded ? -20 + depthOf(n) : isBoundary(n) ? 6 : 0,
          hidden,
          className: [outside && "out-of-focus", chosen?.has(n.id) && "chosen", collapsed?.has(n.id) && "is-collapsed"].filter(Boolean).join(" ") || undefined,
          selected: selection?.type === "node" && selection.id === n.id,
          draggable: editable,
          deletable: editable,
          data: {
            node: n,
            kind,
            resolved: resolved[n.id],
            mode,
            width,
            height,
            track: tracking?.nodes[n.id],
            marks: marks?.[n.id],
            notes: a ? a.process_notes + a.item_notes : 0,
            documents: a ? a.process_documents + a.item_documents : 0,
            occupants: occupancy?.[n.id] ?? [],
            performer: who.performer[n.id],
            decides: who.decides[n.id] ?? false,
            job: action?.job ?? undefined,
            problem: action?.problem ?? undefined,
            expanded,
            runs: here.filter((x) => x.instance).length,
            armed,
            listener: startsEventSub(graph, n),
            namePlace: drawing?.names[n.id],
            badgesInward: drawing?.badges?.[n.id],
            // Boundary events on one action sit close together: their labels step down so they stay readable.
            stagger: isBoundary(n)
              ? graph.nodes.filter((b) => b.attached_to === n.attached_to && isBoundary(b) && (b.position?.x ?? 0) < (n.position?.x ?? 0)).length
              : 0,
          },
        };
      });
  }, [graph, kinds, attachments, selection, editable, resolved, mode, tracking, occupancy, who, drawing, collapsed, focus, chosen, marks]);

  const edges: TgEdge[] = useMemo(
    () =>
      graph.edges.map((e) => {
        const selected = selection?.type === "edge" && selection.id === e.id;
        const data: TgEdgeData = {
          edge: e,
          mode,
          count: tracking?.edges[e.id] ?? 0,
          rework: rework.has(e.id),
          fromGate: resolved[e.source]?.category === "gate",
          isDefault: who.defaults.has(e.id),
          onSelect: () => select({ type: "edge", id: e.id }),
          line: drawing?.lines[e.id],
          hops: drawing?.hops?.[e.id],
          places: drawing?.labels[e.id],
        };
        const color = edgeColor(data, selected);
        return {
          id: e.id,
          type: "tg" as const,
          source: e.source,
          target: e.target,
          sourceHandle: e.source_handle ?? "right",
          targetHandle: e.target_handle ?? "left",
          selected,
          deletable: editable,
          zIndex: data.count > 0 ? 2 : 1,
          markerEnd: e.kind === "bpmn:association" ? undefined : { type: MarkerType.ArrowClosed, color, width: 15, height: 15 },
          data,
        };
      }),
    [graph.edges, selection, mode, tracking, rework, resolved, editable, who, select, drawing],
  );

  const resizing = useRef(new Set<string>());
  const onNodesChange = useCallback(
    (changeset: NodeChangeset<TgNode>) => {
      const changes = [...changeset];
      let g = graphRef.current;
      let changed = false;
      let dragging = false;
      const patch = (id: string, f: (n: GNode) => GNode) => {
        g = { ...g, nodes: g.nodes.map((n) => (n.id === id ? f(n) : n)) };
        changed = true;
      };
      for (const c of changes) {
        if (c.type === "dimensions" && c.resizing !== undefined) {
          if (c.resizing) resizing.current.add(c.id);
          else resizing.current.delete(c.id);
        }
      }
      for (const c of changes) {
        if (c.type === "select") {
          if (c.selected) select({ type: "node", id: c.id });
          else if (selRef.current?.type === "node" && selRef.current.id === c.id) select(null);
        } else if (!editable) {
          continue;
        } else if (c.type === "position" && c.position) {
          const node = g.nodes.find((n) => n.id === c.id);
          if (!node) continue;
          // Until the drag has ended (and `onNodeDragStop` has said where the node now belongs), frames hold still.
          dragging = dragging || c.dragging !== undefined;
          let p = { x: Math.round(c.position.x), y: Math.round(c.position.y) };
          const host = isBoundary(node) ? g.nodes.find((n) => n.id === node.attached_to) : undefined;
          if (host) {
            // A boundary event slides along the border of its action.
            const me = rectOf(node, kinds);
            p = onBorder(rectOf(host, kinds), me, { x: p.x + me.width / 2, y: p.y + me.height / 2 });
          }
          const before = node.position ?? p;
          patch(c.id, (n) => ({ ...n, position: p }));
          // What is inside a frame, and what sits on an action, moves with it. Resizing a frame from its
          // top or left edge also moves its corner, but must leave the inner steps where they are.
          if (!resizing.current.has(c.id)) g = moveDependents(g, c.id, p.x - before.x, p.y - before.y);
          // A line the layout sent around something keeps that detour only while both its ends move together.
          if ((p.x !== before.x || p.y !== before.y) && g.edges.some((e) => e.data?.detour !== undefined)) {
            const together = dependents(g, c.id);
            together.add(c.id);
            g = { ...g, edges: g.edges.map((e) => (together.has(e.source) !== together.has(e.target) ? withoutDetour(e) : e)) };
          }
        } else if (c.type === "dimensions" && c.dimensions && c.resizing !== undefined) {
          const size = { width: Math.round(c.dimensions.width), height: Math.round(c.dimensions.height) };
          patch(c.id, (n) => ({ ...n, size }));
        } else if (c.type === "remove") {
          g = removeNode(g, c.id);
          changed = true;
          if (selRef.current && !g.nodes.some((n) => n.id === selRef.current!.id) && !g.edges.some((e) => e.id === selRef.current!.id)) select(null);
        }
      }
      if (!changed) return;
      if (dragging) midDrag.current.add(g);
      else g = fitFrames(g, kinds);
      commit(g);
    },
    [commit, editable, select, kinds],
  );

  // A step dropped inside a sub-process belongs to it; dragged out, it no longer does.
  const onNodeDragStop = useCallback(
    (_: unknown, dragged: TgNode) => {
      let g = graphRef.current;
      const node = g.nodes.find((n) => n.id === dragged.id);
      if (!node) return;
      const category = kinds.get(node.kind)?.category;
      if (!isBoundary(node) && category !== "container" && category !== "artifact") {
        const r = rectOf(node, kinds);
        const mine = dependents(g, node.id);
        mine.add(node.id);
        const frame = frameAt(g, kinds, { x: r.x + r.width / 2, y: r.y + r.height / 2 }, mine);
        if ((frame?.id ?? undefined) !== (node.parent ?? undefined)) {
          g = {
            ...g,
            // The boundary events on the step live where the step lives.
            nodes: g.nodes.map((n) => (n.id === node.id || n.attached_to === node.id ? { ...n, parent: frame?.id } : n)),
          };
        }
      }
      const fitted = fitFrames(g, kinds);
      if (fitted !== graphRef.current || midDrag.current.has(graphRef.current)) commit(fitted === graphRef.current ? { ...fitted } : fitted);
    },
    [commit, kinds],
  );

  const onEdgesChange = useCallback(
    (changes: EdgeChangeset<TgEdge>) => {
      let g = graphRef.current;
      let changed = false;
      for (const c of changes) {
        if (c.type === "select") {
          if (c.selected) select({ type: "edge", id: c.id });
          else if (selRef.current?.type === "edge" && selRef.current.id === c.id) select(null);
        } else if (editable && c.type === "remove") {
          g = { ...g, edges: g.edges.filter((e) => e.id !== c.id) };
          changed = true;
          if (selRef.current?.id === c.id) select(null);
        }
      }
      if (changed) commit(g);
    },
    [commit, editable, select],
  );

  const flowsItems = useCallback(
    (id: string) => {
      const kind = kinds.get(graphRef.current.nodes.find((n) => n.id === id)?.kind ?? "");
      return kind ? kind.category !== "artifact" && kind.category !== "container" : true;
    },
    [kinds],
  );

  const onConnect = useCallback(
    (c: Connection) => {
      const g = graphRef.current;
      if (!c.source || !c.target) return;
      const from = g.nodes.find((n) => n.id === c.source);
      const undo = !!from && isBoundary(from) && eventType(from) === "compensation";
      const edge: GEdge = {
        id: shortId("flow"),
        // An artifact cannot be part of the item flow, so it gets an association. So does the link from
        // a compensation boundary event to the action that undoes.
        kind: flowsItems(c.source) && flowsItems(c.target) && !undo ? "bpmn:sequenceFlow" : "bpmn:association",
        source: c.source,
        target: c.target,
        source_handle: (c.sourceHandle ?? "right") as Side,
        target_handle: (c.targetHandle ?? "left") as Side,
      };
      commit({ ...g, edges: [...g.edges, edge] });
      select({ type: "edge", id: edge.id });
    },
    [commit, flowsItems, select],
  );

  const onReconnect = useCallback(
    (old: TgEdge, c: Connection) => {
      const g = graphRef.current;
      if (!c.source || !c.target) return;
      commit({
        ...g,
        edges: g.edges.map((e) =>
          e.id === old.id
            ? {
                ...withoutDetour(e),
                source: c.source,
                target: c.target,
                source_handle: (c.sourceHandle ?? e.source_handle) as Side,
                target_handle: (c.targetHandle ?? e.target_handle) as Side,
              }
            : e,
        ),
      });
    },
    [commit],
  );

  const isValidConnection = useCallback(
    (c: Connection | TgEdge) => !!c.source && !!c.target && flowAllowed(graphRef.current, kinds, c.source, c.target),
    [kinds],
  );

  const addNode = useCallback(
    (kind: NodeKind, clientX: number, clientY: number, onto?: GNode) => {
      const p = flow.screenToFlowPosition({ x: clientX, y: clientY });
      let node = newNode(kind, p.x, p.y);
      const g = graphRef.current;
      if (kind.id === "bpmn:boundaryEvent") {
        const host = onto ?? actionAt(g, kinds, p);
        if (!host) {
          setHint("A boundary event sits on an action or a sub-process: drop it on one, or select one first.");
          return;
        }
        const r = rectOf(host, kinds);
        const taken = g.nodes.filter((n) => n.attached_to === host.id).length;
        const at = onto ? { x: r.x + r.width - 26 - taken * 42, y: r.y + r.height } : p;
        node = { ...node, attached_to: host.id, parent: host.parent, position: onBorder(r, kind, at) };
      } else if (kind.category !== "container" && kind.category !== "artifact") {
        const frame = frameAt(g, kinds, p, new Set());
        if (frame) node = { ...node, parent: frame.id };
      }
      // Lanes go first so they are drawn behind the rest.
      commit(fitFrames({ ...g, nodes: kind.category === "container" ? [node, ...g.nodes] : [...g.nodes, node] }, kinds));
      select({ type: "node", id: node.id });
    },
    [commit, flow, select, kinds],
  );

  const onDrop = useCallback(
    (e: DragEvent) => {
      const kind = kinds.get(e.dataTransfer.getData(DRAG_TYPE));
      if (!kind) return;
      e.preventDefault();
      addNode(kind, e.clientX, e.clientY);
    },
    [addNode, kinds],
  );

  const addAtCenter = useCallback(
    (kind: NodeKind) => {
      const rect = wrapper.current?.getBoundingClientRect();
      if (!rect) return;
      // Nudge successive additions so they do not stack exactly.
      const jitter = (graphRef.current.nodes.length % 6) * 18;
      // A boundary event added by a click goes onto the selected action.
      const picked = selRef.current?.type === "node" ? graphRef.current.nodes.find((n) => n.id === selRef.current!.id) : undefined;
      const onto = kind.id === "bpmn:boundaryEvent" && picked && kinds.get(picked.kind)?.category === "action" ? picked : undefined;
      if (kind.id === "bpmn:boundaryEvent" && !onto) {
        setHint("A boundary event sits on an action or a sub-process: drop it on one, or select one first.");
        return;
      }
      addNode(kind, rect.left + rect.width / 2 + jitter, rect.top + rect.height / 2 + jitter, onto);
    },
    [addNode, kinds],
  );

  // The rectangle around some nodes (all of them by default), from their positions and sizes.
  const boundsOf = useCallback(
    (ids?: string[]) => {
      let [x0, y0, x1, y1] = [Infinity, Infinity, -Infinity, -Infinity];
      for (const n of graphRef.current.nodes) {
        if (ids && !ids.includes(n.id)) continue;
        const kind = kinds.get(n.kind);
        const p = n.position ?? { x: 0, y: 0 };
        x0 = Math.min(x0, p.x);
        y0 = Math.min(y0, p.y);
        x1 = Math.max(x1, p.x + (n.size?.width ?? kind?.width ?? 120));
        y1 = Math.max(y1, p.y + (n.size?.height ?? kind?.height ?? 60));
      }
      return isFinite(x0) ? { x: x0, y: y0, width: Math.max(1, x1 - x0), height: Math.max(1, y1 - y0) } : null;
    },
    [kinds],
  );

  // First view: show everything when it stays readable. Otherwise keep a readable zoom and
  // start where it matters: on the item's current state, or on the beginning of the process.
  const [ready, setReady] = useState(false);
  const framed = useRef(false);
  useEffect(() => {
    if (!ready || framed.current) return;
    framed.current = true;
    const box = wrapper.current?.getBoundingClientRect();
    const bounds = boundsOf();
    if (!box || !bounds) return;
    const fit = Math.min((box.width - 80) / bounds.width, (box.height - 110) / bounds.height);
    const zoom = Math.max(0.62, Math.min(1.1, fit));
    const focus = [...(tracking?.current ?? []), ...(tracking?.pending ?? [])].map((v) => v.node_id);
    const target = (fit >= 0.62 || focus.length === 0 ? null : boundsOf(focus)) ?? bounds;
    if (fit >= 0.62 || focus.length > 0) {
      void flow.setCenter(target.x + target.width / 2, target.y + target.height / 2, { zoom });
    } else {
      const y = box.height / 2 - (bounds.y + bounds.height / 2) * zoom;
      void flow.setViewport({ x: 40 - bounds.x * zoom, y, zoom });
    }
  }, [ready, flow, tracking, boundsOf]);

  // Focus: the view fits the sub-process worked on.
  useEffect(() => {
    const box = wrapper.current?.getBoundingClientRect();
    const b = focus ? boundsOf([focus]) : null;
    if (!ready || !box || !b) return;
    const zoom = Math.max(0.3, Math.min(1.4, Math.min((box.width - 80) / b.width, (box.height - 110) / b.height)));
    void flow.setCenter(b.x + b.width / 2, b.y + b.height / 2, { zoom, duration: 300 });
  }, [focus, ready, flow, boundsOf]);

  // Tracking: bring the selected state into view when it is off screen (e.g. after the item moved on).
  const selectedNode = mode === "track" && selection?.type === "node" ? selection.id : null;
  useEffect(() => {
    const box = wrapper.current?.getBoundingClientRect();
    const b = selectedNode ? boundsOf([selectedNode]) : null;
    if (!ready || !box || !b) return;
    const v = flow.getViewport();
    const [left, top] = [b.x * v.zoom + v.x, b.y * v.zoom + v.y];
    const [right, bottom] = [left + b.width * v.zoom, top + b.height * v.zoom];
    if (left < 30 || top < 50 || right > box.width - 30 || bottom > box.height - 30) {
      void flow.setCenter(b.x + b.width / 2, b.y + b.height / 2, { zoom: v.zoom, duration: 350 });
    }
  }, [selectedNode, ready, flow, boundsOf]);

  return (
    <div className="canvas-root">
      {editable && <Palette meta={meta} onAdd={addAtCenter} />}
      <div className={`canvas mode-${mode}`} ref={wrapper} data-drawn={drawn ? "yes" : "no"}>
      <ReactFlow
        nodes={nodes}
        edges={edges}
        nodeTypes={nodeTypes}
        edgeTypes={edgeTypes}
        onNodesChange={onNodesChange}
        onEdgesChange={onEdgesChange}
        onConnect={editable ? onConnect : undefined}
        onReconnect={editable ? onReconnect : undefined}
        onNodeDragStop={editable ? onNodeDragStop : undefined}
        isValidConnection={isValidConnection}
        elevateNodesOnSelect={false}
        edgesReconnectable={editable}
        onInit={() => setReady(true)}
        onPaneClick={() => select(null)}
        onDrop={editable ? onDrop : undefined}
        onDragOver={
          editable
            ? (e) => {
                e.preventDefault();
                e.dataTransfer.dropEffect = "copy";
              }
            : undefined
        }
        connectionMode={ConnectionMode.Loose}
        nodesDraggable={editable}
        nodesConnectable={editable}
        elementsSelectable
        deleteKeyCode={editable ? ["Backspace", "Delete"] : null}
        multiSelectionKeyCode={null}
        selectionKeyCode={null}
        minZoom={0.15}
        maxZoom={2.5}
        proOptions={{ hideAttribution: false }}
      >
        <Background variant={BackgroundVariant.Dots} gap={20} size={1} />
        <Controls showInteractive={false} />
        <MiniMap pannable zoomable className="minimap" nodeColor="#98a2b3" nodeStrokeWidth={0} style={{ width: 170, height: 96 }} />
      </ReactFlow>
      {hint && (
        <div className="canvas-hint" role="status">
          {hint}
        </div>
      )}
      </div>
    </div>
  );
}

export function Canvas(props: Props) {
  return (
    <ReactFlowProvider>
      <Inner {...props} />
    </ReactFlowProvider>
  );
}
