import { useCallback, useEffect, useState, type ReactNode } from "react";
import { ApiError } from "./api";

export function duration(seconds: number | null | undefined): string {
  if (seconds === null || seconds === undefined || !isFinite(seconds)) return "–";
  const s = Math.max(0, Math.round(seconds));
  if (s < 60) return `${s}s`;
  const m = Math.floor(s / 60);
  if (m < 60) return `${m}m`;
  const h = Math.floor(m / 60);
  if (h < 48) return m % 60 ? `${h}h ${m % 60}m` : `${h}h`;
  const d = Math.floor(h / 24);
  return h % 24 ? `${d}d ${h % 24}h` : `${d}d`;
}

export function ago(iso: string | null | undefined): string {
  if (!iso) return "–";
  const seconds = (Date.now() - new Date(iso).getTime()) / 1000;
  if (seconds < 45) return "just now";
  return `${duration(seconds)} ago`;
}

export function dateTime(iso: string | null | undefined): string {
  if (!iso) return "–";
  return new Date(iso).toLocaleString(undefined, { dateStyle: "medium", timeStyle: "short" });
}

export function errorText(e: unknown): string {
  if (e instanceof ApiError) return e.message;
  if (e instanceof Error) return e.message;
  return String(e);
}

/** What someone typed for a variable: JSON when it reads as JSON, otherwise the text itself. */
export function parseValue(text: string): unknown {
  const t = text.trim();
  try {
    return JSON.parse(t);
  } catch {
    return text;
  }
}

/** A variable's value as editable text; the reverse of `parseValue`. */
export function showValue(value: unknown): string {
  if (typeof value === "string") {
    // A text that would read back as something else (a number, true, an object) keeps its quotes.
    return typeof parseValue(value) === "string" ? value : JSON.stringify(value);
  }
  return JSON.stringify(value);
}

/** Time until `iso`, e.g. "in 2m"; "now" when it has passed. */
export function until(iso: string | null | undefined): string {
  if (!iso) return "–";
  const seconds = (new Date(iso).getTime() - Date.now()) / 1000;
  return seconds <= 0 ? "now" : `in ${duration(seconds)}`;
}

export function Spinner() {
  return <span className="spinner" aria-hidden="true" />;
}

export function shortId(prefix: string): string {
  return `${prefix}_${Math.random().toString(36).slice(2, 7)}`;
}

/** The name people give themselves, sent as actor/author so the trace says who did what. Every
 * page that uses it follows the one name typed at the top, as it is typed. */
const actorListeners = new Set<(v: string) => void>();
export function useActor(): [string, (v: string) => void] {
  const [actor, setLocal] = useState(() => {
    try {
      return localStorage.getItem("tracegate.actor") ?? "";
    } catch {
      return "";
    }
  });
  useEffect(() => {
    actorListeners.add(setLocal);
    return () => void actorListeners.delete(setLocal);
  }, []);
  const setActor = useCallback((v: string) => {
    try {
      localStorage.setItem("tracegate.actor", v);
    } catch {
      /* storage unavailable: the name just is not remembered */
    }
    for (const l of actorListeners) l(v);
  }, []);
  return [actor, setActor];
}

export function Modal(props: { title: string; onClose: () => void; children: ReactNode; wide?: boolean }) {
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => e.key === "Escape" && props.onClose();
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  });
  return (
    <div className="modal-backdrop" onMouseDown={(e) => e.target === e.currentTarget && props.onClose()}>
      <div className={`modal ${props.wide ? "wide" : ""}`} role="dialog" aria-label={props.title}>
        <header>
          <h2>{props.title}</h2>
          <button className="icon-btn" onClick={props.onClose} aria-label="Close">
            <Icon name="x" />
          </button>
        </header>
        {props.children}
      </div>
    </div>
  );
}

export function ErrorBox({ error }: { error: unknown }) {
  if (!error) return null;
  return <div className="error-box">{errorText(error)}</div>;
}

export function StatusPill({ status }: { status: string }) {
  const label: Record<string, string> = {
    not_started: "Not started",
    in_progress: "In progress",
    completed: "Completed",
    active: "Active",
    pending: "Awaiting start",
    waiting: "Waiting at join",
    closed: "Closed",
    visited: "Visited",
    cancelled: "Cancelled",
    inside: "In progress inside",
  };
  return <span className={`pill pill-${status}`}>{label[status] ?? status}</span>;
}

/** How an item stands: its status, whether it is paused, or how it ended when not by reaching its end. */
export function ItemPill({ status, outcome, paused }: { status: string; outcome?: string | null; paused?: { paused_by: string; reason: string; inherited: boolean; item_name: string } | null }) {
  if (status === "completed" && outcome === "stopped") {
    return (
      <span className="pill pill-outcome-cancelled" title="A person stopped this run before it reached its end">
        Stopped
      </span>
    );
  }
  if (status === "in_progress" && paused) {
    const who = paused.inherited ? `with the run that called it, '${paused.item_name}'` : paused.paused_by ? `by ${paused.paused_by}` : "";
    return (
      <span className="pill pill-paused" title={`Paused ${who}${paused.reason ? `: ${paused.reason}` : ""}. Nothing of it starts until it is resumed.`.replace("  ", " ")}>
        Paused
      </span>
    );
  }
  if (status === "completed" && outcome === "cancelled") {
    return (
      <span className="pill pill-outcome-cancelled" title="The state that called this item was interrupted, so the item was stopped">
        Cancelled
      </span>
    );
  }
  if (status === "completed" && outcome?.startsWith("error:")) {
    return (
      <span className="pill pill-outcome-error" title="It ended in an error end event that nothing caught">
        Ended by error {outcome.slice(6) || "(no code)"}
      </span>
    );
  }
  return <StatusPill status={status} />;
}

const ICONS: Record<string, ReactNode> = {
  x: <path d="M5 5l10 10M15 5L5 15" />,
  plus: <path d="M10 4v12M4 10h12" />,
  note: (
    <>
      <path d="M5 3.5h10a1 1 0 011 1V12l-4.5 4.5H5a1 1 0 01-1-1v-11a1 1 0 011-1z" />
      <path d="M11.5 16.5V12H16M7 7.5h6M7 10.5h3" />
    </>
  ),
  clip: <path d="M14.5 9.5l-5 5a2.8 2.8 0 01-4-4l6-6a1.9 1.9 0 012.7 2.7l-5.8 5.8a1 1 0 01-1.4-1.4l5-5" />,
  check: <path d="M4.5 10.5l3.5 3.5 7.5-8" />,
  trash: <path d="M4 6h12M8 6V4h4v2M6 6l.7 10h6.6L14 6M8.5 9v4.5M11.5 9v4.5" />,
  download: <path d="M10 3.5v9M6.5 9l3.5 3.5L13.5 9M4 16h12" />,
  upload: <path d="M10 13V4M6.5 7.5L10 4l3.5 3.5M4 16h12" />,
  link: <path d="M8.5 11.5a3 3 0 004.2 0l2.3-2.3a3 3 0 00-4.2-4.2l-.8.8M11.5 8.5a3 3 0 00-4.2 0L5 10.8A3 3 0 009.2 15l.8-.8" />,
  hand: <path d="M7.5 10V4.8a1.1 1.1 0 012.2 0V9m0-3.4a1.1 1.1 0 012.2 0V9m0-2.4a1.1 1.1 0 012.2 0v5.2c0 2.6-1.8 4.7-4.4 4.7-2 0-3-.8-4-2.4l-1.9-3a1.1 1.1 0 011.8-1.2l1.9 2.1" />,
  play: <path d="M6.5 4.5v11l9-5.5z" />,
  pause: <path d="M7 4.5v11M13 4.5v11" />,
  loop: <path d="M15.5 8A6 6 0 004.6 7M4.5 4v3.2h3.2M4.5 12a6 6 0 0010.9 1M15.5 16v-3.2h-3.2" />,
  layout: <path d="M3.5 4.5h5v4h-5zM11.5 11.5h5v4h-5zM8.5 6.5h2a1.5 1.5 0 011.5 1.5v3.5" />,
  code: <path d="M7.5 6L3.5 10l4 4M12.5 6l4 4-4 4" />,
  refresh: <path d="M16 10a6 6 0 11-1.8-4.3M16 4v3.5h-3.5" />,
  copy: <path d="M7.5 7.5h8v8h-8zM4.5 12.5v-8h8" />,
  external: <path d="M11 4.5h4.5V9M15.5 4.5L9 11M13.5 11.5v4h-9v-9h4" />,
  warn: <path d="M10 3.5l7 12.5H3zM10 8.5v3.5M10 14.2v.100" />,
  person: <path d="M10 9.5a3 3 0 100-6 3 3 0 000 6zM4.5 16.5c.6-3 2.8-4.5 5.5-4.5s4.9 1.5 5.5 4.5" />,
  gear: (
    <>
      <path d="M10 5.2a4.8 4.8 0 100 9.6 4.8 4.8 0 000-9.6zM10 8.2a1.8 1.8 0 100 3.6 1.8 1.8 0 000-3.6z" />
      <path d="M10 2.8v2.4M10 14.8v2.4M2.8 10h2.4M14.8 10h2.4M4.9 4.9l1.7 1.7M13.4 13.4l1.7 1.7M4.9 15.1l1.7-1.7M13.4 6.6l1.7-1.7" />
    </>
  ),
  clock: <path d="M10 3.5a6.5 6.5 0 100 13 6.5 6.5 0 000-13zM10 6.5V10l2.5 1.5" />,
  bolt: <path d="M11 3L5 11h4l-1 6 6-8h-4z" />,
  stop: <path d="M6 6h8v8H6z" />,
  mail: <path d="M3.5 5.5h13v9h-13zM3.5 6l6.5 5 6.5-5" />,
  call: <path d="M4.5 4.5h11v11h-11zM7.5 10h5M10.5 7.8l2.2 2.2-2.2 2.2" />,
  send: <path d="M3.5 10l13-6-4.5 13-2.5-5.5zM9.5 11.5l7-7.5" />,
};

export function Icon({ name, size = 16 }: { name: keyof typeof ICONS | string; size?: number }) {
  return (
    <svg
      className="icon"
      width={size}
      height={size}
      viewBox="0 0 20 20"
      fill="none"
      stroke="currentColor"
      strokeWidth="1.6"
      strokeLinecap="round"
      strokeLinejoin="round"
      aria-hidden="true"
    >
      {ICONS[name]}
    </svg>
  );
}
