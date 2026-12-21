// The authoring chat: Claude or GitHub Copilot, working on this workspace through Tracegate's
// public operations. Each change it wants to make waits here for the person to allow it.
// With each message goes what the person has on screen, so that "this process" means it.

import { useQuery, useQueryClient } from "@tanstack/react-query";
import { useEffect, useMemo, useRef, useState } from "react";
import { matchPath, useLocation } from "react-router-dom";
import {
  api,
  ApiError,
  type ChatEvent,
  type ChatSession,
  type ChatView,
} from "./api";
import { useProject } from "./project";

const STORED = "tracegate.chat";

/** The pages that show no single process or item, by their address: named as in the menu. */
const PAGES: Record<string, string> = {
  "/": "Status",
  "/processes": "Processes",
  "/templates": "Templates",
  "/decisions": "Decisions",
  "/campaigns": "Campaigns",
  "/sharing": "Sharing",
  "/bypass": "Bypass",
};

/** What the person has on screen, read from the address and the chosen project: `view` is sent
 * with each message, `about` says it in words. */
function useChatView(): { view: ChatView; about: string } {
  const { pathname } = useLocation();
  const { projectId, project, projects } = useProject();
  const processId = matchPath("/processes/:id", pathname)?.params.id;
  // An item has two pages: its details, and its run step by step.
  const itemId = (matchPath("/items/:id", pathname) ?? matchPath("/runs/:id", pathname))?.params.id;
  // The same queries as the pages': their names come from what the page has already loaded.
  const item = useQuery({
    queryKey: ["item", itemId],
    queryFn: () => api.item(itemId!),
    enabled: !!itemId,
  });
  const shownProcess = processId ?? item.data?.process_id;
  const process = useQuery({
    queryKey: ["process", shownProcess],
    queryFn: () => api.process(shownProcess!),
    enabled: !!shownProcess,
  });
  const page = PAGES[pathname];

  const view: ChatView = { project_id: projectId ?? undefined };
  if (itemId) view.item_id = itemId;
  else if (processId) view.process_id = processId;
  else if (page) view.page = page;

  // A process may be of another project than the chosen one; a template is of none.
  const template = process.data?.kind === "template";
  const owner =
    projects.find((p) => p.id === process.data?.project_id) ?? project;
  const parts: string[] = [];
  if (template) parts.push("Templates");
  else if (owner) parts.push(owner.name);
  if (itemId) {
    parts.push(item.data?.process.name ?? "a process");
    parts.push(item.data?.name ?? "this item");
  } else if (processId) {
    parts.push(process.data?.name ?? "this process");
  } else if (page) {
    parts.push(page);
  }
  return { view, about: parts.join(" › ") };
}

function brief(value: unknown): string {
  if (value === null || value === undefined) return "";
  const text =
    typeof value === "string" ? value : JSON.stringify(value, null, 2);
  return text.length > 1500 ? `${text.slice(0, 1500)}…` : text;
}

/** Consecutive pieces of an answer read as one message. */
type Shown =
  | { kind: "user"; text: string }
  | { kind: "answer"; text: string }
  | {
      kind: "call";
      id: string;
      name: string;
      input: unknown;
      changes: boolean;
      result?: { ok: boolean; output: string };
    }
  | {
      kind: "approval";
      id: string;
      name: string;
      input: unknown;
      decided?: boolean;
    }
  | { kind: "notice"; text: string }
  | { kind: "error"; text: string };

function arrange(events: ChatEvent[]): Shown[] {
  const shown: Shown[] = [];
  const calls = new Map<string, Extract<Shown, { kind: "call" }>>();
  const approvals = new Map<string, Extract<Shown, { kind: "approval" }>>();
  for (const e of events) {
    const last = shown[shown.length - 1];
    switch (e.type) {
      case "user":
        shown.push({ kind: "user", text: e.text });
        break;
      case "text":
        if (last?.kind === "answer") last.text += e.text;
        else shown.push({ kind: "answer", text: e.text });
        break;
      case "tool_call": {
        const call = {
          kind: "call" as const,
          id: e.id,
          name: e.name,
          input: e.input,
          changes: e.changes,
        };
        calls.set(e.id, call);
        shown.push(call);
        break;
      }
      case "tool_result": {
        const call = calls.get(e.id);
        if (call) call.result = { ok: e.ok, output: e.output };
        break;
      }
      case "approval": {
        const a = {
          kind: "approval" as const,
          id: e.id,
          name: e.name,
          input: e.input,
        };
        approvals.set(e.id, a);
        shown.push(a);
        break;
      }
      case "decided": {
        const a = approvals.get(e.id);
        if (a) a.decided = e.allowed;
        break;
      }
      case "notice":
        shown.push({ kind: "notice", text: e.text });
        break;
      case "error":
        shown.push({ kind: "error", text: e.message });
        break;
      case "done":
        break;
    }
  }
  return shown;
}

function Conversation({
  session,
  onClose,
}: {
  session: ChatSession;
  onClose: () => void;
}) {
  const client = useQueryClient();
  const [events, setEvents] = useState<ChatEvent[]>([]);
  const [busy, setBusy] = useState(session.busy);
  const [allowChanges, setAllowChanges] = useState(session.allow_changes);
  const [text, setText] = useState("");
  const [problem, setProblem] = useState<string | null>(null);
  const end = useRef<HTMLDivElement>(null);
  const { view, about } = useChatView();

  useEffect(() => {
    // The stream replays the conversation from its start each time it connects.
    const source = api.chatEvents(session.id);
    let seen: ChatEvent[] = [];
    source.onopen = () => {
      seen = [];
    };
    source.onmessage = (m) => {
      const event = JSON.parse(m.data) as ChatEvent;
      seen = [...seen, event];
      setEvents(seen);
      if (event.type === "user") setBusy(true);
      if (event.type === "done") {
        setBusy(false);
        // What the chat changed shows on the pages.
        void client.invalidateQueries();
      }
      if (event.type === "tool_result" && event.ok)
        void client.invalidateQueries();
    };
    source.onerror = () => {
      if (source.readyState === EventSource.CLOSED)
        setProblem("The conversation stopped answering.");
    };
    return () => source.close();
  }, [session.id, client]);

  const shown = useMemo(() => arrange(events), [events]);
  useEffect(() => {
    end.current?.scrollIntoView({ block: "end" });
  }, [shown.length, events.length]);

  const send = async () => {
    const said = text.trim();
    if (!said) return;
    setProblem(null);
    try {
      await api.chatSend(session.id, said, view);
      setText("");
      setBusy(true);
    } catch (e) {
      setProblem(e instanceof ApiError ? e.message : String(e));
    }
  };

  const decide = async (approval: string, allow: boolean) => {
    try {
      await api.chatDecide(session.id, approval, allow);
    } catch (e) {
      setProblem(e instanceof ApiError ? e.message : String(e));
    }
  };

  return (
    <>
      <div className="chat-log" aria-live="polite">
        {shown.length === 0 && (
          <p className="muted">
            Ask for a process, or a change to one. It reads your processes
            freely; each change waits for you here.
          </p>
        )}
        {shown.map((s, i) => {
          switch (s.kind) {
            case "user":
              return (
                <div key={i} className="chat-msg user">
                  {s.text}
                </div>
              );
            case "answer":
              return (
                <div key={i} className="chat-msg answer">
                  {s.text}
                </div>
              );
            case "call":
              return (
                <details
                  key={i}
                  className={`chat-call ${s.result ? (s.result.ok ? "ok" : "failed") : "running"}`}
                >
                  <summary>
                    <code>{s.name}</code>
                    {s.changes && <span className="tag">change</span>}
                    <span className="muted">
                      {s.result ? (s.result.ok ? "done" : "not done") : "…"}
                    </span>
                  </summary>
                  <pre>{brief(s.input)}</pre>
                  {s.result && <pre>{brief(s.result.output)}</pre>}
                </details>
              );
            case "approval":
              return (
                <div
                  key={i}
                  className="chat-approval"
                  role="group"
                  aria-label={`Change: ${s.name}`}
                >
                  <div>
                    Allow <code>{s.name}</code>?
                  </div>
                  <pre>{brief(s.input)}</pre>
                  {s.decided === undefined ? (
                    <div className="chat-row">
                      <button
                        className="btn primary"
                        onClick={() => void decide(s.id, true)}
                      >
                        Allow
                      </button>
                      <button
                        className="btn"
                        onClick={() => void decide(s.id, false)}
                      >
                        Decline
                      </button>
                    </div>
                  ) : (
                    <div className="muted">
                      {s.decided ? "Allowed" : "Declined"}
                    </div>
                  )}
                </div>
              );
            case "notice":
              return (
                <div key={i} className="chat-notice">
                  {s.text}
                </div>
              );
            case "error":
              return (
                <div key={i} className="chat-error" role="alert">
                  {s.text}
                </div>
              );
          }
        })}
        <div ref={end} />
      </div>
      {problem && (
        <div className="chat-error" role="alert">
          {problem}
        </div>
      )}
      <form
        className="chat-compose"
        onSubmit={(e) => {
          e.preventDefault();
          void send();
        }}
      >
        {about && (
          <div
            className="chat-about"
            title="What “this process”, “this item” or “here” mean to the chat: with each message it is told what this page shows"
          >
            About: {about}
          </div>
        )}
        <textarea
          aria-label="Message"
          value={text}
          placeholder={busy ? "Answering…" : "Make an onboarding process with…"}
          onChange={(e) => setText(e.target.value)}
          onKeyDown={(e) => {
            if (e.key === "Enter" && !e.shiftKey) {
              e.preventDefault();
              void send();
            }
          }}
        />
        <div className="chat-row">
          <label
            className="chat-check"
            title="Changes run without asking you, in this conversation only"
          >
            <input
              type="checkbox"
              checked={allowChanges}
              onChange={async (e) => {
                const allow = e.target.checked;
                setAllowChanges(allow);
                await api
                  .chatAllowChanges(session.id, allow)
                  .catch(() => setAllowChanges(!allow));
              }}
            />
            Make changes without asking
          </label>
          <span className="spacer" />
          <button className="btn" type="button" onClick={onClose}>
            New conversation
          </button>
          <button
            className="btn primary"
            type="submit"
            disabled={busy || !text.trim()}
          >
            Send
          </button>
        </div>
      </form>
    </>
  );
}

export function ChatPanel({ onHide }: { onHide: () => void }) {
  const providers = useQuery({
    queryKey: ["chat-providers"],
    queryFn: api.chatProviders,
    staleTime: 30_000,
  });
  const [session, setSession] = useState<ChatSession | null>(null);
  const [choice, setChoice] = useState<string>("");
  const [problem, setProblem] = useState<string | null>(null);
  const [starting, setStarting] = useState(false);

  // A conversation survives a reload of the page (not a restart of Tracegate).
  useEffect(() => {
    const id = sessionStorage.getItem(STORED);
    if (id)
      api
        .chatSession(id)
        .then(setSession)
        .catch(() => sessionStorage.removeItem(STORED));
  }, []);

  const list = providers.data ?? [];
  const chosen =
    list.find((p) => p.name === choice) ??
    list.find((p) => p.available) ??
    list[0];

  const start = async () => {
    if (!chosen) return;
    setProblem(null);
    setStarting(true);
    try {
      const s = await api.chatStart(chosen.name);
      sessionStorage.setItem(STORED, s.id);
      setSession(s);
    } catch (e) {
      setProblem(e instanceof ApiError ? e.message : String(e));
    } finally {
      setStarting(false);
    }
  };

  const close = async () => {
    if (session) await api.chatClose(session.id).catch(() => undefined);
    sessionStorage.removeItem(STORED);
    setSession(null);
  };

  return (
    <aside className="chat-panel" aria-label="Chat">
      <div className="chat-head">
        <strong>Chat</strong>
        {session && (
          <span className="muted">
            {list.find((p) => p.name === session.provider)?.title ??
              session.provider}
          </span>
        )}
        <span className="spacer" />
        <button
          className="icon-btn"
          aria-label="Hide the chat"
          onClick={onHide}
        >
          ×
        </button>
      </div>
      {session ? (
        <Conversation
          key={session.id}
          session={session}
          onClose={() => void close()}
        />
      ) : (
        <div className="chat-start">
          <label>
            With
            <select
              aria-label="Chat with"
              value={chosen?.name ?? ""}
              onChange={(e) => setChoice(e.target.value)}
            >
              {list.map((p) => (
                <option key={p.name} value={p.name}>
                  {p.title}
                  {p.available ? "" : " (not set up)"}
                </option>
              ))}
            </select>
          </label>
          {chosen && <p className="muted">{chosen.detail}</p>}
          {problem && (
            <div className="chat-error" role="alert">
              {problem}
            </div>
          )}
          <button
            className="btn primary"
            disabled={!chosen?.available || starting}
            onClick={() => void start()}
          >
            {starting ? "Starting…" : "Start a conversation"}
          </button>
          <p className="muted small">
            It works through the same operations as the API, and asks you before
            each change. Your Claude or Copilot sign-in stays with its own tool;
            Tracegate keeps none.
          </p>
        </div>
      )}
    </aside>
  );
}
