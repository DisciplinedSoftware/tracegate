import { useEffect, useState } from "react";
import { useQueryClient } from "@tanstack/react-query";
import { NavLink, Route, Routes } from "react-router-dom";
import { api, onUnauthorized } from "./api";
import { Decisions } from "./pages/Decisions";
import { ItemPage } from "./pages/ItemPage";
import { RunPage } from "./pages/RunPage";
import { Overview } from "./pages/Overview";
import { ProcessPage } from "./pages/ProcessPage";
import { Processes } from "./pages/Processes";
import { Sharing } from "./pages/Sharing";
import { BypassSettings } from "./pages/BypassSettings";
import { Campaigns } from "./pages/Campaigns";
import { ProjectProvider, ProjectSwitcher } from "./project";
import { ChatPanel } from "./chat";
import { ErrorBox, useActor } from "./util";
import { onTouchAsked, type StepUpAsked } from "./keys";

/** While the browser waits for a person's touch: whose key, and what it signs. */
function TouchPrompt() {
  const [asked, setAsked] = useState<StepUpAsked | null>(null);
  useEffect(() => onTouchAsked(setAsked), []);
  if (!asked) return null;
  return (
    <div className="touch-prompt" role="status" aria-live="polite">
      This change needs a touch of {asked.who}. Touch it when your browser asks.
      <pre>{asked.statement.trim()}</pre>
    </div>
  );
}

/** Shown when this browser has no session of the running desktop: it was opened without the
 * desktop's sign-in link, or the desktop was started again since. */
function TokenPrompt({ onDone }: { onDone: () => void }) {
  const [token, setToken] = useState("");
  const [error, setError] = useState<unknown>(null);
  const [busy, setBusy] = useState(false);
  const submit = async () => {
    setBusy(true);
    setError(null);
    try {
      await api.session(token.trim());
      onDone();
    } catch (e) {
      setError(e);
    } finally {
      setBusy(false);
    }
  };
  return (
    <div className="modal-backdrop">
      <div className="modal" role="dialog" aria-label="Access token">
        <header>
          <h2>Sign in to Tracegate</h2>
        </header>
        <form
          className="form"
          onSubmit={(e) => {
            e.preventDefault();
            if (token.trim()) void submit();
          }}
        >
          <p className="muted">
            Tracegate answers only the browser it signed in. Open Tracegate
            again from its launcher (or run <code>tracegate</code>): it opens
            this page signed in. Programs on this machine can use the access
            token of the current run, which is in <code>owner.json</code> in the
            workspace folder.
          </p>
          <label>
            Token
            <input
              type="password"
              value={token}
              onChange={(e) => setToken(e.target.value)}
              autoFocus
              autoComplete="current-password"
            />
          </label>
          <ErrorBox error={error} />
          <footer>
            <button className="btn primary" disabled={!token.trim() || busy}>
              Continue
            </button>
          </footer>
        </form>
      </div>
    </div>
  );
}

export function App() {
  const [actor, setActor] = useActor();
  const client = useQueryClient();
  const [locked, setLocked] = useState(false);
  const [chatShown, setChatShown] = useState(
    () => localStorage.getItem("tracegate.chat.shown") === "yes",
  );
  useEffect(() => onUnauthorized(() => setLocked(true)), []);
  useEffect(() => {
    localStorage.setItem("tracegate.chat.shown", chatShown ? "yes" : "no");
  }, [chatShown]);
  return (
    <ProjectProvider>
      <div className="shell">
        <header className="topbar">
          <NavLink to="/" className="brand" aria-label="Tracegate home">
            <svg viewBox="0 0 32 32" width="24" height="24" aria-hidden="true">
              <rect width="32" height="32" rx="7" fill="var(--accent)" />
              <path
                d="M5 16h7m8 0h7"
                stroke="#fff"
                strokeWidth="2.6"
                strokeLinecap="round"
              />
              <path
                d="M16 9l7 7-7 7-7-7z"
                fill="none"
                stroke="#fff"
                strokeWidth="2.6"
                strokeLinejoin="round"
              />
            </svg>
            Tracegate
          </NavLink>
          <ProjectSwitcher />
          <nav>
            <NavLink to="/" end>
              Status
            </NavLink>
            <NavLink to="/processes">Processes</NavLink>
            <NavLink to="/templates">Templates</NavLink>
            <NavLink to="/decisions">Decisions</NavLink>
            <NavLink to="/campaigns">Campaigns</NavLink>
            <NavLink to="/sharing">Sharing</NavLink>
            <NavLink to="/bypass">Bypass</NavLink>
          </nav>
          <button
            className={chatShown ? "chat-toggle active" : "chat-toggle"}
            aria-pressed={chatShown}
            onClick={() => setChatShown(!chatShown)}
            title="Author processes with Claude or GitHub Copilot"
          >
            Chat
          </button>
          <label
            className="actor"
            title="Recorded as the actor on the states you start or close and the notes and documents you add"
          >
            <span>Acting as</span>
            <input
              value={actor}
              onChange={(e) => setActor(e.target.value)}
              placeholder="your name"
            />
          </label>
        </header>
        <div className="body">
          <main>
            <Routes>
              <Route path="/" element={<Overview />} />
              <Route path="/processes" element={<Processes kind="process" />} />
              <Route
                path="/templates"
                element={<Processes kind="template" />}
              />
              <Route path="/processes/:processId" element={<ProcessPage />} />
              <Route path="/decisions" element={<Decisions />} />
              <Route path="/campaigns" element={<Campaigns />} />
              <Route path="/sharing" element={<Sharing />} />
              <Route path="/bypass" element={<BypassSettings />} />
              <Route path="/items/:itemId" element={<ItemPage />} />
              <Route path="/runs/:itemId" element={<RunPage />} />
              <Route
                path="*"
                element={
                  <div className="page">
                    <h1>Page not found</h1>
                  </div>
                }
              />
            </Routes>
          </main>
          {chatShown && <ChatPanel onHide={() => setChatShown(false)} />}
        </div>
        {locked && (
          <TokenPrompt
            onDone={() => {
              setLocked(false);
              void client.invalidateQueries();
            }}
          />
        )}
      </div>
      <TouchPrompt />
    </ProjectProvider>
  );
}
