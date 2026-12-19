import type { StepMark } from "../execution/stepMarks";
import { memo, type CSSProperties, type ReactNode } from "react";
import { Handle, NodeResizer, Position, type Node, type NodeProps } from "@xyflow/react";
import type { GNode, Job, NodeKind, NodeTrack, Occupant, Performer, Place, Resolved } from "../api";
import { hang, nameStyle } from "./drawing";
import { Icon, Spinner } from "../util";
import { eventType, isMultiple, listensFor, scriptOf, severalText, subFlavour, throws, timerText } from "./performer";

/** The sign each kind of step mark wears as a badge. */
const BADGE_SIGN: Record<string, string> = { mandatory: "⚑", stale: "↻", lock: "🔒", paused: "⏸", request: "↗", waiting: "⏳", run: "⚙", bypass: "⤼" };

export type Mode = "edit" | "track";

export type TgNodeData = {
  node: GNode;
  kind: NodeKind | undefined;
  resolved: Resolved | undefined;
  mode: Mode;
  width: number;
  height: number;
  /** Track mode: how the item relates to this node. Undefined = never entered. */
  track?: NodeTrack;
  /** Track mode: what the step says beyond where the item is (the same marks as the viewer's). */
  marks?: StepMark[];
  notes: number;
  documents: number;
  occupants: Occupant[];
  /** Who does the work of the state. */
  performer: Performer | undefined;
  /** The engine picks the way out from conditions. */
  decides: boolean;
  /** Track mode: the work handed out for the item's current stay here. */
  job?: Job;
  /** Track mode: why the item is stuck here and needs a person. */
  problem?: string;
  /** A sub-process drawn as a frame around its inner steps. */
  expanded: boolean;
  /** Track mode: how many runs of a multi-instance action are open here. */
  runs: number;
  /** Track mode, boundary events: the event is listening on a state the item is in. The text says for what. */
  armed?: string;
  /** The start event of an event sub-process: entered only when its event happens. */
  listener?: boolean;
  /** Boundary events: how many others on the same action sit to the left; the label steps down by that much. */
  stagger: number;
  /** Where the backend put the name of an event or a gate; until that is known it sits in the usual place. */
  namePlace?: Place;
  /** By corner, where the backend hung a row of badges over or under the node, because a flow runs where it usually hangs. */
  badgesInward?: Record<string, Place>;
};

export type TgNode = Node<TgNodeData, "tg">;

const str = (v: unknown): string => (v === undefined || v === null ? "" : String(v));

/** The symbol inside an event. Events that wait are drawn in outline, events that act are filled. */
function EventGlyph({ type, cx, cy, filled }: { type: string; cx: number; cy: number; filled?: boolean }) {
  const cls = filled ? "glyph filled" : "glyph";
  switch (type) {
    case "message":
      return (
        <g className={cls}>
          <rect x={cx - 7} y={cy - 5} width={14} height={10} rx={1} />
          <path className={filled ? "glyph-inverse" : undefined} d={`M${cx - 7} ${cy - 5}l7 5.5 7-5.5`} />
        </g>
      );
    case "timer":
      return (
        <g className="glyph">
          <circle cx={cx} cy={cy} r={7} />
          <path d={`M${cx} ${cy - 4}v4l3 2`} />
        </g>
      );
    case "terminate":
      return <circle className="glyph-solid" cx={cx} cy={cy} r={7} />;
    case "signal":
      return <path className={cls} d={`M${cx} ${cy - 7}l7 12h-14z`} />;
    case "error":
      return <path className={cls} d={`M${cx - 6} ${cy + 6}l3.5-11 3.5 6 3-7.5-2.5 12-4-6z`} />;
    case "escalation":
      return <path className={cls} d={`M${cx} ${cy - 7}l5 13-5-5-5 5z`} />;
    case "compensation":
      return <path className={cls} d={`M${cx - 7} ${cy}l6-5v10zM${cx - 1} ${cy}l6-5v10z`} />;
    case "link":
      return <path className={cls} d={`M${cx - 7} ${cy - 2.5}h8v-3.5l6 6-6 6v-3.5h-8z`} />;
    case "cancel":
      return <path className={filled ? "glyph-cross filled" : "glyph-cross"} d={`M${cx - 5} ${cy - 5}l10 10M${cx + 5} ${cy - 5}l-10 10`} />;
    case "conditional":
      return (
        <g className="glyph">
          <rect x={cx - 5.5} y={cy - 6.5} width={11} height={13} />
          <path d={`M${cx - 3} ${cy - 3.5}h6M${cx - 3} ${cy - 0.5}h6M${cx - 3} ${cy + 2.5}h6`} />
        </g>
      );
    case "multiple": {
      // Several definitions, any of which is enough: BPMN's pentagon.
      const points = [0, 1, 2, 3, 4].map((i) => {
        const a = -Math.PI / 2 + (i * 2 * Math.PI) / 5;
        return `${cx + Math.cos(a) * 7.5},${cy + 0.6 + Math.sin(a) * 7.5}`;
      });
      return <polygon className={`${cls} glyph-multiple`} points={points.join(" ")} />;
    }
    case "parallelMultiple":
      // Several definitions, all of which are needed: BPMN's open plus.
      return (
        <path
          className="glyph glyph-parallel"
          d={`M${cx - 2} ${cy - 7}h4v5h5v4h-5v5h-4v-5h-5v-4h5z`}
        />
      );
    default:
      return null;
  }
}

/** The symbol an event carries: that of its one definition, or the mark for several. */
function glyphOf(kind: string, data: Record<string, unknown>, throwsIt: boolean): string {
  const several = Array.isArray(data.events) && data.events.some((d) => typeof d === "object" && d !== null);
  if (!several) return str(data.event_type);
  return data.parallel === true && !throwsIt && kind !== "bpmn:endEvent" ? "parallelMultiple" : "multiple";
}

export type ShapeFlags = { expanded?: boolean; throws?: boolean };

/** The marks at the bottom of an action: how often it runs, and whether it only undoes another. */
function ActivityMarks({ cx, h, data, collapsed }: { cx: number; h: number; data: Record<string, unknown>; collapsed?: boolean }) {
  const multi = data.multi_instance as { collection?: string; sequential?: boolean } | undefined;
  const looped = data.loop as { condition?: string } | undefined;
  const marks: string[] = [];
  if (looped?.condition) marks.push("loop");
  if (multi?.collection) marks.push(multi.sequential ? "sequential" : "parallel");
  if (data.for_compensation === true) marks.push("compensation");
  if (data.ad_hoc === true) marks.push("adhoc");
  if (collapsed) marks.push("collapsed");
  if (marks.length === 0) return null;
  const step = 16;
  const x0 = cx - ((marks.length - 1) * step) / 2;
  const y = h - 10;
  return (
    <g className="activity-marks">
      {marks.map((m, i) => {
        const x = x0 + i * step;
        switch (m) {
          case "loop":
            return <path key={m} className="shape-line" d={`M${x + 3.5} ${y + 3}a4.5 4.5 0 1 0-6.5 0M${x - 3} ${y + 0.5}v3h-3`} />;
          case "parallel":
            return <path key={m} className="mark-bars" d={`M${x - 4} ${y - 5}v10M${x} ${y - 5}v10M${x + 4} ${y - 5}v10`} />;
          case "sequential":
            return <path key={m} className="mark-bars" d={`M${x - 5} ${y - 4}h10M${x - 5} ${y}h10M${x - 5} ${y + 4}h10`} />;
          case "compensation":
            return <path key={m} className="shape-line" d={`M${x - 6} ${y}l5-4.5v9zM${x - 1} ${y}l5-4.5v9z`} />;
          case "adhoc":
            // The tilde of an ad-hoc sub-process.
            return <path key={m} className="mark-tilde" d={`M${x - 6} ${y + 2}q3-6 6-2t6-2`} />;
          default:
            return (
              <g key={m}>
                <rect className="shape-line" x={x - 6} y={y - 6} width={12} height={12} />
                <path className="shape-line" d={`M${x} ${y - 3}v6M${x - 3} ${y}h6`} />
              </g>
            );
        }
      })}
    </g>
  );
}

/** The outline of a node, drawn at its real pixel size. */
export function Shape({ kind, w, h, data, flags }: { kind: string; w: number; h: number; data: Record<string, unknown>; flags?: ShapeFlags }) {
  const cx = w / 2;
  const cy = h / 2;
  switch (kind) {
    case "bpmn:startEvent":
    case "bpmn:endEvent":
    case "bpmn:intermediateEvent":
    case "bpmn:boundaryEvent": {
      const r = Math.min(w, h) / 2 - 1.5;
      const double = kind === "bpmn:intermediateEvent" || kind === "bpmn:boundaryEvent";
      // A boundary event that does not interrupt its action is drawn with dashed rings, and so is
      // the start event of an event sub-process that runs beside the rest.
      const dashed = (kind === "bpmn:boundaryEvent" || kind === "bpmn:startEvent") && data.interrupting === false ? " dashed" : "";
      return (
        <>
          <circle className={(kind === "bpmn:endEvent" ? "shape thick" : "shape") + dashed} cx={cx} cy={cy} r={r} />
          {double && <circle className={"shape-line" + dashed} cx={cx} cy={cy} r={r - 3.2} />}
          <EventGlyph type={glyphOf(kind, data, !!flags?.throws)} cx={cx} cy={cy} filled={kind === "bpmn:endEvent" || !!flags?.throws} />
        </>
      );
    }
    case "bpmn:eventBasedGateway": {
      const r = Math.min(w, h) * 0.24;
      const points = [0, 1, 2, 3, 4].map((i) => {
        const a = -Math.PI / 2 + (i * 2 * Math.PI) / 5;
        return `${cx + Math.cos(a) * r * 0.62},${cy + Math.sin(a) * r * 0.62}`;
      });
      // As BPMN draws them: two rings for a gate inside the flow, one for a gate that creates the
      // item; a pentagon when the first event wins, an open plus when all of them are waited for.
      const creates = data.instantiate === true;
      const all = data.event_gate_type === "parallel";
      const p = r * 0.72;
      const q = p * 0.3;
      return (
        <>
          <path className="shape" d={`M${cx} 1L${w - 1} ${cy}L${cx} ${h - 1}L1 ${cy}Z`} />
          <circle className="shape-line" cx={cx} cy={cy} r={r + 2.5} />
          {!creates && <circle className="shape-line gate-inner-ring" cx={cx} cy={cy} r={r} />}
          {all ? (
            <path className="shape-line gate-all" d={`M${cx - q} ${cy - p}h${2 * q}v${p - q}h${p - q}v${2 * q}h${-(p - q)}v${p - q}h${-2 * q}v${-(p - q)}h${-(p - q)}v${-2 * q}h${p - q}z`} />
          ) : (
            <polygon className="shape-line gate-first" points={points.join(" ")} />
          )}
        </>
      );
    }
    case "bpmn:exclusiveGateway":
    case "bpmn:parallelGateway":
    case "bpmn:complexGateway":
    case "bpmn:inclusiveGateway": {
      const m = Math.min(w, h) * 0.16;
      return (
        <>
          <path className="shape" d={`M${cx} 1L${w - 1} ${cy}L${cx} ${h - 1}L1 ${cy}Z`} />
          {kind === "bpmn:exclusiveGateway" && (
            <path className="marker" d={`M${cx - m} ${cy - m}L${cx + m} ${cy + m}M${cx + m} ${cy - m}L${cx - m} ${cy + m}`} />
          )}
          {kind === "bpmn:parallelGateway" && (
            <path className="marker" d={`M${cx} ${cy - m * 1.5}V${cy + m * 1.5}M${cx - m * 1.5} ${cy}H${cx + m * 1.5}`} />
          )}
          {kind === "bpmn:inclusiveGateway" && <circle className="marker" cx={cx} cy={cy} r={m * 1.3} />}
          {kind === "bpmn:complexGateway" && (
            <path
              className="marker"
              d={`M${cx} ${cy - m * 1.5}V${cy + m * 1.5}M${cx - m * 1.5} ${cy}H${cx + m * 1.5}M${cx - m} ${cy - m}L${cx + m} ${cy + m}M${cx + m} ${cy - m}L${cx - m} ${cy + m}`}
            />
          )}
        </>
      );
    }
    case "bpmn:subProcess":
    case "bpmn:callActivity":
    {
      // An event sub-process has a dotted border, a transaction a double one.
      const dotted = kind === "bpmn:subProcess" && data.triggered_by_event === true ? " dotted" : "";
      const double = kind === "bpmn:subProcess" && data.transaction === true;
      if (flags?.expanded) {
        return (
          <>
            <rect className={`shape frame${dotted}`} x={1} y={1} width={w - 2} height={h - 2} rx={11} />
            {double && <rect className="shape-line frame-inner" x={5} y={5} width={w - 10} height={h - 10} rx={8} />}
            <ActivityMarks cx={cx} h={h} data={data} />
          </>
        );
      }
      return (
        <>
          <rect className={(kind === "bpmn:callActivity" ? "shape thick" : "shape") + dotted} x={1} y={1} width={w - 2} height={h - 2} rx={9} />
          {double && <rect className="shape-line frame-inner" x={4.5} y={4.5} width={w - 9} height={h - 9} rx={6} />}
          <ActivityMarks cx={cx} h={h} data={data} collapsed />
        </>
      );
    }
    case "bpmn:dataObject":
      return (
        <>
          <path className="shape" d={`M1 1H${w - 11}L${w - 1} 11V${h - 1}H1Z`} />
          <path className="shape-line" d={`M${w - 11} 1V11H${w - 1}`} />
        </>
      );
    case "bpmn:dataStore":
      return (
        <>
          <path className="shape" d={`M1 8V${h - 8}C1 ${h + 1} ${w - 1} ${h + 1} ${w - 1} ${h - 8}V8C${w - 1} -1 1 -1 1 8Z`} />
          <path className="shape-line" d={`M1 8C1 17 ${w - 1} 17 ${w - 1} 8M1 13C1 22 ${w - 1} 22 ${w - 1} 13`} />
        </>
      );
    case "bpmn:textAnnotation":
      return <path className="shape-line" d={`M12 1H1V${h - 1}H12`} />;
    case "bpmn:lane":
      return (
        <>
          <rect className="shape lane" x={1} y={1} width={w - 2} height={h - 2} />
          <path className="shape-line" d={`M30 1V${h - 1}`} />
        </>
      );
    case "vsm:process":
      return (
        <>
          <rect className="shape vsm" x={1} y={1} width={w - 2} height={h - 2} />
          <path className="shape-line" d={`M1 30H${w - 1}`} />
        </>
      );
    case "vsm:inventory":
      return (
        <>
          <path className="shape vsm" d={`M${cx} 2L${w - 2} ${h - 2}H2Z`} />
          <text className="glyph-text" x={cx} y={h - 9} textAnchor="middle">
            I
          </text>
        </>
      );
    case "vsm:supermarket":
      return <path className="shape-line thick" d={`M${w - 6} 2H6V${h - 2}H${w - 6}M6 ${h / 3 + 1}H${w - 6}M6 ${(h * 2) / 3 - 1}H${w - 6}`} />;
    case "vsm:supplier":
    case "vsm:customer": {
      const roof = h * 0.32;
      const step = (w - 2) / 3;
      return (
        <path
          className="shape vsm"
          d={`M1 ${h - 1}V${roof}L${1 + step} 1V${roof}L${1 + step * 2} 1V${roof}L${w - 1} 1V${h - 1}Z`}
        />
      );
    }
    case "vsm:productionControl":
      return (
        <>
          <rect className="shape vsm" x={1} y={1} width={w - 2} height={h - 2} />
          <path className="shape-line" d={`M1 22H${w - 1}`} />
        </>
      );
    case "vsm:kaizen": {
      const points: string[] = [];
      for (let i = 0; i < 24; i++) {
        const a = (Math.PI * 2 * i) / 24;
        const r = i % 2 === 0 ? 1 : 0.78;
        points.push(`${cx + Math.cos(a) * (cx - 1) * r},${cy + Math.sin(a) * (cy - 1) * r}`);
      }
      return <polygon className="shape kaizen" points={points.join(" ")} />;
    }
    default: {
      // bpmn:task and anything unknown
      return (
        <>
          <rect className="shape" x={1} y={1} width={w - 2} height={h - 2} rx={9} />
          <ActivityMarks cx={cx} h={h} data={data} />
        </>
      );
    }
  }
}

const VSM_FIELDS: [string, string][] = [
  ["cycle_time", "C/T"],
  ["changeover_time", "C/O"],
  ["uptime", "Uptime"],
  ["operators", "Ops"],
  ["wait_time", "Wait"],
  ["quantity", "Qty"],
];

/** The glyph that says who performs an action, with the explanation as its tooltip. */
function PerformerMark({ performer, node }: { performer: Performer | undefined; node: GNode }) {
  if (performer === "worker") {
    const pool = node.run?.pool?.trim() || "default";
    const what = scriptOf(node) ? `its ${str(node.data?.script_format) || "shell"} script` : "a command";
    return (
      <span className="performer performer-worker" title={`A worker runs ${what} here (pool '${pool}')`}>
        <Icon name="gear" size={12} />
      </span>
    );
  }
  if (performer === "external") {
    const ext = (node.data?.external ?? {}) as { type?: string; pool?: string };
    return (
      <span
        className="performer performer-process"
        title={`Done outside Tracegate: a '${str(ext.type) || "?"}' request (pool '${str(ext.pool) || "default"}') that a responder answers; no worker waits`}
      >
        <Icon name="external" size={12} />
      </span>
    );
  }
  if (performer === "person") {
    return (
      <span className="performer performer-person" title="Manual action: a person does the work and closes it">
        <Icon name="person" size={12} />
      </span>
    );
  }
  if (performer === "process") {
    return (
      <span className="performer performer-process" title={`Another process does the work: an item is sent through '${str(node.data?.called_process)}'`}>
        <Icon name="call" size={12} />
      </span>
    );
  }
  if (performer === "event") {
    return (
      <span className="performer performer-event" title={`Waits for ${listensFor(node) || "an event"}`}>
        <Icon name="mail" size={12} />
      </span>
    );
  }
  if (performer === "engine" && node.kind === "bpmn:task") {
    return (
      <span
        className="performer performer-engine"
        title={
          node.data?.decision
            ? "The engine evaluates the decision table here by itself"
            : node.data?.decision_ref
              ? `The engine evaluates the decision '${str(node.data.decision_ref)}' here by itself`
              : node.data?.task_type === "script" && str(node.data?.script_format).toLowerCase() === "feel"
                ? "The engine works out the FEEL expression here by itself"
            : node.data?.task_type === "send" && node.data?.message
              ? `The engine sends message '${str(node.data.message)}' here by itself`
              : "The engine sets variables here by itself"
        }
      >
        <Icon name="bolt" size={12} />
      </span>
    );
  }
  return null;
}

/** What an event is about, in a few words under its name: "after 10m", "message 'paid'", "error DISK". */
function eventNote(node: GNode): string {
  if (isMultiple(node)) return severalText(node);
  const wait = timerText(node);
  if (wait) return wait;
  const hears = listensFor(node);
  if (hears) return hears;
  const type = eventType(node);
  const data = node.data ?? {};
  if (type === "message" || type === "signal") return str(data[type]) ? `${throws(node) ? "sends" : type} '${str(data[type])}'` : "";
  if (type === "error" || type === "escalation") return str(data[type]) ? `${type} ${str(data[type])}` : "";
  if (type === "link") return str(data.link) ? `link '${str(data.link)}'` : "";
  if (type === "conditional") return str(data.condition) ? `when ${str(data.condition)}` : "";
  return "";
}

function Label({ kind, node, data, performer, expanded, stagger, place }: { kind: string; node: GNode; data: Record<string, unknown>; performer: Performer | undefined; expanded?: boolean; stagger?: number; place?: Place }) {
  const name = node.name ?? "";
  const taskType = str(data.task_type);
  if (expanded) {
    const flavour = subFlavour(node);
    const note: Record<string, [string, string]> = {
      event: ["event sub-process", "Started by its start event while the scope around it is open"],
      transaction: ["transaction", "A cancel end event inside undoes what was completed in it"],
      adhoc: ["ad-hoc", "Its steps are started in any order, any number of times"],
    };
    return (
      <div className="label frame-title">
        {name}
        {note[flavour] && (
          <span className="sub" title={note[flavour][1]}>
            {note[flavour][0]}
          </span>
        )}
      </div>
    );
  }
  switch (kind) {
    case "bpmn:intermediateEvent":
    case "bpmn:boundaryEvent":
    case "bpmn:startEvent":
    case "bpmn:endEvent": {
      const note = eventNote(node);
      return (
        <div
          className={`label outside ${place ? "placed" : "below"}${kind === "bpmn:boundaryEvent" ? " boundary-label" : ""}${place?.room ? " cut" : ""}`}
          style={place ? nameStyle(place) : stagger ? { marginTop: stagger * 25 } : undefined}
          title={place?.room ? [name, note].filter(Boolean).join(" · ") : undefined}
        >
          {name}
          {note && <span className="sub">{note}</span>}
        </div>
      );
    }
    case "bpmn:dataObject":
    case "bpmn:dataStore":
      return (
        <div className={`label outside ${place ? "placed" : "below"}`} style={place ? nameStyle(place) : undefined}>
          {name}
        </div>
      );
    case "vsm:inventory":
    case "vsm:supermarket": {
      const extra = [str(data.quantity), str(data.wait_time)].filter(Boolean).join(" · ");
      return (
        <div className={`label outside ${place ? "placed" : "below"}`} style={place ? nameStyle(place) : undefined}>
          {name}
          {extra && <span className="sub">{extra}</span>}
        </div>
      );
    }
    case "bpmn:exclusiveGateway":
    case "bpmn:parallelGateway":
    case "bpmn:inclusiveGateway":
    case "bpmn:eventBasedGateway":
    case "bpmn:complexGateway":
      return (
        <div className={`label outside ${place ? "placed" : "above"}`} style={place ? nameStyle(place) : undefined}>
          {name}
        </div>
      );
    case "bpmn:lane":
      return <div className="label lane-title">{name}</div>;
    case "bpmn:textAnnotation":
      return <div className="label annotation">{name}</div>;
    case "vsm:process": {
      const rows = VSM_FIELDS.filter(([key]) => str(data[key]) !== "");
      return (
        <div className="label vsm-box">
          <div className="vsm-title">
            <span className="vsm-performer">
              <PerformerMark performer={performer} node={node} />
            </span>
            {name}
          </div>
          <dl>
            {rows.map(([key, short]) => (
              <div key={key}>
                <dt>{short}</dt>
                <dd>{str(data[key])}</dd>
              </div>
            ))}
          </dl>
        </div>
      );
    }
    case "vsm:supplier":
    case "vsm:customer":
      return <div className="label inside low">{name}</div>;
    case "vsm:productionControl":
      return (
        <div className="label vsm-box">
          <div className="vsm-title small">{name}</div>
        </div>
      );
    default:
      return (
        <div className="label inside">
          <span className="task-type">
            <PerformerMark performer={performer} node={node} />
            {kind === "bpmn:callActivity"
              ? str(data.called_process)
                ? `calls ${str(data.called_process)}`
                : "call activity"
              : kind === "bpmn:subProcess"
                ? ({ event: "event sub-process", transaction: "transaction", adhoc: "ad-hoc sub-process", plain: "" } as const)[subFlavour(node)]
                : taskType
                  ? `${taskType === "businessRule" ? "business rule" : taskType} task${taskType === "receive" && data.instantiate === true ? " · start" : ""}`
                  : performer === "worker"
                    ? scriptOf(node)
                      ? "script"
                      : node.run?.protected
                        ? "protected command"
                        : "command"
                    : performer === "external"
                      ? `external · ${str((node.data?.external as { type?: string } | undefined)?.type)}`
                      : ""}
          </span>
          {name}
        </div>
      );
  }
}

const SIDES: [string, Position][] = [
  ["top", Position.Top],
  ["right", Position.Right],
  ["bottom", Position.Bottom],
  ["left", Position.Left],
];

function Badge({ className, title, children }: { className: string; title: string; children: ReactNode }) {
  return (
    <span className={`badge ${className}`} title={title}>
      {children}
    </span>
  );
}

export const TgNodeView = memo(function TgNodeView({ data, selected }: NodeProps<TgNode>) {
  const { node, mode, track, resolved, expanded } = data;
  const { width: w, height: h } = data;
  const nodeData = node.data ?? {};
  const isLane = node.kind === "bpmn:lane";
  const kindCategory = data.kind?.category ?? resolved?.category;
  const isFlow = kindCategory ? kindCategory !== "artifact" && kindCategory !== "container" : true;
  // Events that are only ever passed when they fire: boundary events, and the start of an event sub-process.
  const isBoundaryEvent = node.kind === "bpmn:boundaryEvent" || (node.kind === "bpmn:startEvent" && data.listener);
  const flavour = subFlavour(node);
  // A state that is open only because states inside it are is "inside", not "the current state".
  // And one that was only ever interrupted was not done.
  const tracked = !track
    ? "unvisited"
    : track.status === "active" && track.holds_inner
      ? "inside"
      : track.status === "visited" && track.interrupted >= track.visits && track.visits > 0
        ? "interrupted"
        : track.status;
  // A boundary event is only ever passed; until then it is neither reached nor unreached, it belongs to its action.
  const state = mode === "track" && isFlow ? (isBoundaryEvent && !track ? (data.armed ? "armed" : "idle") : tracked) : "";
  const taskType = node.kind === "bpmn:task" ? str(nodeData.task_type) : "";
  const { performer, job } = data;
  const category = data.kind?.category ?? resolved?.category;
  const isGate = category === "gate";
  // Tasks and VSM process boxes carry the performer inside; smaller symbols get a badge.
  const markInside = ["bpmn:task", "bpmn:subProcess", "bpmn:callActivity", "vsm:process"].includes(node.kind);
  const hears = isGate && performer === "event";
  const here = state === "active";
  const jobState = here && job ? job.status : "";
  const stuck = here && !!data.problem;
  const classes = [
    "tg-node",
    `kind-${node.kind.replace(":", "-")}`,
    taskType && `task-${taskType}`,
    state && `is-${state}`,
    selected && "is-selected",
    mode === "track" && !isFlow && "is-passive",
    w <= 60 && "is-small",
    stuck && "has-problem",
    expanded && "is-frame",
    node.kind === "bpmn:boundaryEvent" && "is-boundary",
    flavour !== "plain" && `sub-${flavour}`,
  ]
    .filter(Boolean)
    .join(" ");

  const manual = isFlow && resolved?.trigger === "manual";
  const attached = data.notes + data.documents;

  // A row of badges hangs on its corner, or where the backend moved it to.
  const moved = (corner: string): CSSProperties | undefined => {
    const place = data.badgesInward?.[corner];
    if (!place) return undefined;
    return { left: place.x, top: place.y, right: "auto", bottom: "auto", transform: `translate(${hang(place.anchor).shift})` };
  };
  return (
    <div
      className={classes}
      style={{ width: w, height: h }}
      title={node.description || undefined}
      aria-description={mode === "track" && data.marks?.length ? data.marks.map((m) => m.text).join("; ") : undefined}
    >
      {(isLane || expanded) && mode === "edit" && <NodeResizer isVisible={selected} minWidth={isLane ? 200 : 160} minHeight={100} />}
      {state === "active" && <span className="pulse" />}
      <svg width={w} height={h} className="outline">
        <Shape kind={node.kind} w={w} h={h} data={nodeData} flags={{ expanded, throws: throws(node) }} />
      </svg>
      <Label kind={node.kind} node={node} data={nodeData} performer={performer} expanded={expanded} stagger={data.stagger} place={data.namePlace} />

      <div className="badges top-right" style={moved("top-right")}>
        {data.notes > 0 && (
          <Badge className="attach" title={`${data.notes} note${data.notes > 1 ? "s" : ""}`}>
            <Icon name="note" size={11} />
            {data.notes}
          </Badge>
        )}
        {data.documents > 0 && (
          <Badge className="attach" title={`${data.documents} document${data.documents > 1 ? "s" : ""}`}>
            <Icon name="clip" size={11} />
            {data.documents}
          </Badge>
        )}
      </div>
      <div className="badges top-left" style={moved("top-left")}>
        {here && !stuck && (jobState === "" || jobState === "succeeded") && (
          <Badge className="state-active" title="The item is here now">
            <Icon name="play" size={10} />
            now
          </Badge>
        )}
        {job && jobState === "queued" && job.kind === "command" && !stuck && (
          <Badge className="job-queued" title={job.spec?.conditions ? `The item is here: a worker of pool '${job.pool}' is asked for the conditions on its flows` : `The item is here: its command is queued for a worker of pool '${job.pool}'`}>
            <Icon name="gear" size={11} />
            queued
          </Badge>
        )}
        {job && jobState === "queued" && job.kind === "timer" && !stuck && (
          <Badge className="job-queued" title={`The item is here: the timer fires at ${job.due_at ? new Date(job.due_at).toLocaleTimeString() : "its time"}`}>
            <Icon name="clock" size={11} />
            timer
          </Badge>
        )}
        {job && jobState === "running" && !stuck && (
          <Badge className="job-running" title={job.spec?.conditions ? `The item is here: worker '${job.worker ?? "?"}' is evaluating the conditions on its flows` : `The item is here: worker '${job.worker ?? "?"}' is running the command`}>
            <Spinner />
            running
          </Badge>
        )}
        {job && jobState === "cancelled" && !stuck && (
          <Badge className="job-queued" title="The item is here: the command was cancelled and the state waits for a person">
            cancelled
          </Badge>
        )}
        {stuck && (
          <Badge className="job-failed" title={data.problem ?? ""}>
            <Icon name="warn" size={11} />
            {jobState === "failed" ? "failed" : jobState === "queued" ? "no worker" : "stuck"}
          </Badge>
        )}
        {state === "pending" && (
          <Badge className="state-pending" title="Reached; waiting for a manual start">
            <Icon name="hand" size={11} />
            start
          </Badge>
        )}
        {state === "waiting" && (
          <Badge className="state-pending" title="Waiting for the other incoming paths">
            wait
          </Badge>
        )}
        {state === "inside" && (
          <Badge className="state-inside" title="The item is inside: the states within are open">
            <Icon name="play" size={10} />
            inside
          </Badge>
        )}
        {state === "visited" && (
          <Badge className="state-done" title={isBoundaryEvent ? "This event fired" : "Visited"}>
            <Icon name="check" size={11} />
          </Badge>
        )}
        {mode === "track" && track && track.interrupted > 0 && (state === "visited" || state === "interrupted") && (
          <Badge className="state-interrupted" title={`Interrupted ${track.interrupted} time${track.interrupted > 1 ? "s" : ""}: stopped before it was done`}>
            <Icon name="stop" size={10} />
          </Badge>
        )}
        {/* What the other badges do not say already: a mandatory check, a stale result, a lock, a paused loop, a request outside. */}
        {mode === "track" &&
          (data.marks ?? [])
            .filter((m) => ["mandatory", "stale", "lock", "paused", "request"].includes(m.kind))
            .map((m) => (
              <Badge key={m.text} className={`mark mark-${m.kind}`} title={m.text}>
                {BADGE_SIGN[m.kind]} {m.short}
              </Badge>
            ))}
        {state === "armed" && (
          <Badge className="state-armed" title={data.armed ?? ""}>
            <Icon name={eventType(node) === "timer" ? "clock" : "mail"} size={10} />
          </Badge>
        )}
      </div>
      <div className="badges bottom-left" style={moved("bottom-left")}>
        {manual && (
          <Badge className="manual" title="Manual start: waits until someone starts it">
            <Icon name="hand" size={11} />
          </Badge>
        )}
        {isGate && performer === "engine" && data.decides && (
          <Badge className="auto" title="The engine decides this gate from the conditions on its flows">
            <Icon name="bolt" size={10} />
            auto
          </Badge>
        )}
        {hears && (
          <Badge
            className="auto"
            title={
              (nodeData.event_gate_type === "parallel" ? "Waits for every one of the events that follow it" : "Waits for the first of the events that follow it") +
              (nodeData.instantiate === true ? "; the first of them creates the item" : "")
            }
          >
            <Icon name="mail" size={10} />
            {nodeData.event_gate_type === "parallel" ? "all" : "first"}
          </Badge>
        )}
        {isGate && performer === "worker" && (
          <Badge className="auto gate-worker" title="A worker evaluates the conditions on its flows, which are written in a scripting language; then the engine decides">
            <Icon name="gear" size={10} />
            auto
          </Badge>
        )}
        {isGate && performer === "person" && (
          <Badge className="manual" title="A person decides this gate">
            <Icon name="person" size={11} />
          </Badge>
        )}
        {!isGate && !markInside && performer === "worker" && (
          <Badge className="manual" title={`A worker runs a command here (pool '${node.run?.pool?.trim() || "default"}')`}>
            <Icon name="gear" size={11} />
          </Badge>
        )}
      </div>
      <div className="badges bottom-right" style={moved("bottom-right")}>
        {mode === "track" && data.runs > 1 && (
          <Badge className="runs" title={`${data.runs} runs of this action are open`}>
            ×{data.runs}
          </Badge>
        )}
        {mode === "track" && track && track.visits > 1 && (
          <Badge className="visits" title={`Entered ${track.visits} times (rework)`}>
            <Icon name="loop" size={10} />
            {track.visits}
          </Badge>
        )}
        {mode === "edit" && data.occupants.length > 0 && (
          <Badge
            className="occupancy"
            title={`Items here: ${data.occupants.map((o) => o.item_name).join(", ")}`}
          >
            <span className="dot" />
            {data.occupants.length}
          </Badge>
        )}
      </div>
      {attached > 0 && <span className="sr-only">{attached} attachments</span>}

      {!isLane &&
        SIDES.map(([id, position]) => (
          <Handle
            key={id}
            id={id}
            type="source"
            position={position}
            isConnectable={mode === "edit"}
            className={mode === "edit" ? "tg-handle" : "tg-handle hidden"}
          />
        ))}
    </div>
  );
});
