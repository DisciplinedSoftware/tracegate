#!/usr/bin/env bash
# Builds everything, starts the desktop (no window, one worker) on a throwaway workspace and runs
# the end-to-end checks against it: REST, MCP (HTTP and stdio, the latter through the running
# desktop), execution including a crash and restart of the desktop, and the browser UI.
# Every check is run with auth.mjs preloaded: its calls carry the access token of the current run.
#   E2E_PORT              port to use (default 8791)
#   E2E_TRAY_PORT         port of the app (tracegate-app) whose tray icon and window are checked
#                         (default 8794), on a session bus and a display of its own (xvfb-run or
#                         broadwayd); skipped, and says so, without them or python3-gi
#   E2E_BROWSER_CHANNEL   Playwright browser channel for the UI check (default chrome)
#   CAMUNDA_MODELER       path of the camunda-modeler program: the exports are then opened in it too
#                         (without a window). Not set: that check is skipped, and says so.
# With `groovy` on the PATH, conditions written in Groovy are evaluated for real; without, that
# part is skipped, and says so.
set -euo pipefail
ROOT=$(cd "$(dirname "$0")/.." && pwd)
PORT=${E2E_PORT:-8791}
WORK=$(mktemp -d -t tracegate-e2e-XXXXXX)
export TRACEGATE_URL="http://127.0.0.1:$PORT" E2E_DIR="$WORK"
BIN="$ROOT/backend/target/debug/tracegate"

(cd "$ROOT/backend" && cargo build --quiet)
(cd "$ROOT/backend" && cargo build --quiet --example feel_cli)
(cd "$ROOT/e2e/feel" && { [ -d node_modules/feelin ] || npm ci --no-fund --no-audit; })
(cd "$ROOT/frontend" && { [ -d node_modules ] || npm install --no-fund --no-audit; } && npm run build --silent)
(cd "$ROOT/e2e" && { [ -d node_modules/bpmn-js ] || npm install --no-fund --no-audit; })
# The viewer is read-only: the scripts it loads (its entry and what it imports) call nothing of the desktop.
viewer_js=$(grep -o 'assets/[A-Za-z0-9_-]*\.js' "$ROOT/frontend/dist/viewer.html" | sort -u)
for f in $viewer_js; do
  if grep -qE 'states/close|/api/processes|/api/items|processUpdate|itemTrace|/sharing/publish' "$ROOT/frontend/dist/$f"; then
    echo "the viewer's $f calls the desktop" >&2; exit 1
  fi
done

# The publication service of the sharing check: its publisher is made before the desktop starts,
# and its credential reaches the desktop through the environment, not the system's credential store.
SHARE_PORT=${E2E_SHARE_PORT:-8795}
SHARE_BIN="$ROOT/backend/target/debug/tracegate-share"
(cd "$ROOT/backend" && cargo build --quiet -p tracegate-share)
SHARE_ARGS=(--data-dir "$WORK/share" --addr "127.0.0.1:$SHARE_PORT" --viewer-dir "$ROOT/frontend/dist")
TRACEGATE_PUBLISHER_TOKEN=$("$SHARE_BIN" "${SHARE_ARGS[@]}" publisher add e2e | sed -n 's/^credential (shown once): //p')
export TRACEGATE_PUBLISHER_TOKEN E2E_SHARE_URL="http://127.0.0.1:$SHARE_PORT"
"$SHARE_BIN" "${SHARE_ARGS[@]}" 2>"$WORK/share.log" &
SHARE_PID=$!

# A secret the desktop holds, named like one: the checks before publication find it wherever it is.
export E2E_SAMPLE_SECRET="lantern-quiet-orchard-$RANDOM"
# Only the pool "default": the checks also see jobs of a pool nobody serves wait (by default every pool is served).
ARGS=(--data-dir "$WORK/data" --addr "127.0.0.1:$PORT" --ui "$ROOT/frontend/dist" --workers 1 --pool default --no-open
      --copilot "$ROOT/e2e/fake-copilot.mjs")
# How a check that crashes the desktop starts it again (desktop.mjs): the same program and arguments.
export E2E_BIN="$BIN" E2E_DATA_DIR="$WORK/data"
E2E_DESKTOP_ARGS=$(node -e 'console.log(JSON.stringify(process.argv.slice(1)))' -- "${ARGS[@]}")
export E2E_DESKTOP_ARGS
"$BIN" "${ARGS[@]}" --seed 2>"$WORK/desktop.log" &
# At the end, the desktop of the current run is stopped (a check may have started it again).
stop_desktop() {
  local pid
  pid=$(node -e 'try { console.log(require(process.argv[1]).pid) } catch {}' "$WORK/data/owner.json" 2>/dev/null || true)
  [ -n "$pid" ] && kill "$pid" 2>/dev/null || true
  kill "$SHARE_PID" 2>/dev/null || true
}
trap stop_desktop EXIT
for _ in $(seq 100); do [ -f "$WORK/data/owner.json" ] && curl -fs "$TRACEGATE_URL/api/health" >/dev/null && break; sleep 0.1; done

cd "$ROOT/e2e"
check() { node --import ./auth.mjs "$@"; }
echo "== REST";  check rest.mjs
echo "== MCP";   check mcp.mjs "$BIN" "$WORK/data"
echo "== EXEC";  check exec.mjs "$BIN"
echo "== ELEMENTS"; check elements.mjs
echo "== FULL";  check full.mjs
echo "== REST2"; check rest2.mjs
echo "== REST3"; check rest3.mjs
echo "== RELIABLE"; check reliable.mjs "$BIN"
echo "== BPMN";  check bpmn.mjs
echo "== FEEL";  node feel/run.mjs "$ROOT/backend/target/debug/examples/feel_cli"
echo "== UI";    check ui.mjs
echo "== MODELER"; check modeler.mjs
echo "== PROJECTS"; check projects.mjs
echo "== CHAT"; check chat.mjs
echo "== STORAGE"; check storage.mjs
echo "== GATES"; check gates.mjs
echo "== RESOURCES"; check resources.mjs
echo "== PROGRESS"; check progress.mjs
echo "== GUIDED"; check guided.mjs
echo "== SHARING"; check sharing.mjs
echo "== NESTED"; check nested.mjs
echo "== CAMPAIGN"; check campaign.mjs
echo "== MARKS"; check marks.mjs
echo "== PROOF"; check proof.mjs
echo "== TIMELINE"; check timeline.mjs
echo "== AS OF"; check asof.mjs
echo "== ARCHIVED"; check archived.mjs
echo "== ACROSS PROJECTS"; check crossproject.mjs
echo "== BYPASS"; check bypass.mjs
echo "== KEYS"; check keys.mjs
echo "== LOCAL SHARE"; check localshare.mjs
echo "== TRAY"
# The app (tracegate-app), on a session bus of its own that starts nothing (session-bus.conf), and on
# a display of its own: nothing shows up on the screen or the panel of whoever runs this.
APP="$ROOT/backend/target/debug/tracegate-app"
if ! command -v dbus-run-session >/dev/null || ! python3 -c 'import gi; gi.require_version("Gio", "2.0")' 2>/dev/null; then
  echo "tray: SKIPPED, this needs dbus-run-session and python3 with gi"
elif command -v xvfb-run >/dev/null; then
  env -u WAYLAND_DISPLAY xvfb-run -a dbus-run-session --config-file "$ROOT/e2e/session-bus.conf" -- python3 tray.py "$APP"
elif command -v broadwayd >/dev/null; then
  # GTK's Broadway: a display without a screen (seen, if at all, in a browser at its port).
  broadwayd :47 >/dev/null 2>&1 &
  BROADWAY_PID=$!
  sleep 1
  env -u DISPLAY -u WAYLAND_DISPLAY GDK_BACKEND=broadway BROADWAY_DISPLAY=:47 \
    dbus-run-session --config-file "$ROOT/e2e/session-bus.conf" -- python3 tray.py "$APP"
  kill "$BROADWAY_PID"
else
  echo "tray: SKIPPED, this needs a display of its own: xvfb-run (package xvfb) or broadwayd (GTK 3)"
fi
echo "== CAMUNDA MODELER"
if [ -n "${CAMUNDA_MODELER:-}" ]; then check camunda-modeler.mjs; else echo "camunda modeler: SKIPPED, CAMUNDA_MODELER does not name the program"; fi
echo "All end-to-end checks passed. Screenshots: $WORK/shots"
