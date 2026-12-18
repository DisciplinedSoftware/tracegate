#!/usr/bin/env bash
# Builds everything, starts a server with one built-in worker on a throwaway data directory and
# runs the end-to-end checks against it: REST, MCP (HTTP and stdio), execution with separate
# worker processes, and the browser UI.
#   E2E_PORT              port to use (default 8791; the next two are used for other servers)
#   E2E_TRAY_PORT         port of the server whose tray icon is checked (default 8794), on a session
#                         bus of its own; skipped, and says so, without dbus-run-session or python3-gi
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

"$BIN" --data-dir "$WORK/data" serve --addr "127.0.0.1:$PORT" --static-dir "$ROOT/frontend/dist" --seed --workers 1 2>"$WORK/server.log" &
SERVER=$!
trap 'kill $SERVER 2>/dev/null || true' EXIT
for _ in $(seq 50); do curl -fs "$TRACEGATE_URL/api/health" >/dev/null && break; sleep 0.1; done

cd "$ROOT/e2e"
echo "== REST";  node rest.mjs
echo "== MCP";   node mcp.mjs "$BIN" "$WORK/data"
echo "== EXEC";  node exec.mjs "$BIN"
echo "== ELEMENTS"; node elements.mjs
echo "== FULL";  node full.mjs
echo "== REST2"; node rest2.mjs
echo "== REST3"; node rest3.mjs
echo "== RELIABLE"; node reliable.mjs "$BIN"
echo "== BPMN";  node bpmn.mjs
echo "== FEEL";  node feel/run.mjs "$ROOT/backend/target/debug/examples/feel_cli"
echo "== UI";    node ui.mjs
echo "== MODELER"; node modeler.mjs
echo "== TRAY"
# On a session bus of its own: nothing shows up on the panel of whoever runs this.
if command -v dbus-run-session >/dev/null && python3 -c 'import gi; gi.require_version("Gio", "2.0")' 2>/dev/null; then
  env -u DISPLAY -u WAYLAND_DISPLAY dbus-run-session -- python3 tray.py "$BIN"
else
  echo "tray: SKIPPED, this needs dbus-run-session and python3 with gi"
fi
echo "== CAMUNDA MODELER"
if [ -n "${CAMUNDA_MODELER:-}" ]; then node camunda-modeler.mjs; else echo "camunda modeler: SKIPPED, CAMUNDA_MODELER does not name the program"; fi
echo "All end-to-end checks passed. Screenshots: $WORK/shots"
