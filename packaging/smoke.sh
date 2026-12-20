#!/usr/bin/env bash
# Checks a candidate archive the way a user would start it: unpack it, start Tracegate with its
# UI and the examples on a scratch workspace (without a browser), and ask it for its version, its
# health, its UI and the seeded templates, with the access token of that run. Also that the programs
# carry their icon: on Windows in tracegate.exe and tracegate-app.exe (packaging/exe-icon.py reads
# it); on macOS that Tracegate.app is whole. Then the app, tracegate-app, started hidden (as at
# login) on a workspace of its own: it serves, shows its icon in the menu bar (macOS) or the
# notification area (Windows), shows its window with the UI when started again, and (but on Windows, where it is ended by force) stops when asked and
# lets the workspace go. On Linux without a display it is given one (Xvfb).
#   packaging/smoke.sh <archive> [port]
set -euo pipefail
ARCHIVE=$1
PORT=${2:-8799}
WORK=$(mktemp -d)
cleanup() {
  [ -n "${SERVER:-}" ] && kill "$SERVER" 2>/dev/null || true
  [ -n "${APP_PID:-}" ] && kill "$APP_PID" 2>/dev/null || true
  # Git Bash on Windows cannot signal a native program: end it by name there.
  if command -v taskkill >/dev/null 2>&1; then
    taskkill //F //IM tracegate.exe >/dev/null 2>&1 || true
    taskkill //F //IM tracegate-app.exe >/dev/null 2>&1 || true
    sleep 1
  fi
  [ -n "${XVFB_PID:-}" ] && kill "$XVFB_PID" 2>/dev/null || true
  rm -rf "$WORK" 2>/dev/null || true
}
trap cleanup EXIT
case "$ARCHIVE" in
  *.zip)
    # Native Windows programs need Windows paths; Git Bash has cygpath to give them.
    native() { if command -v cygpath >/dev/null 2>&1; then cygpath -w "$1"; else echo "$1"; fi; }
    if command -v 7z >/dev/null 2>&1; then 7z x -bd -y "-o$(native "$WORK")" "$(native "$ARCHIVE")" >/dev/null
    elif command -v unzip >/dev/null 2>&1; then unzip -q "$ARCHIVE" -d "$WORK"
    else powershell -NoProfile -Command "Expand-Archive -Path '$(native "$ARCHIVE")' -DestinationPath '$(native "$WORK")'"
    fi ;;
  *) tar -xzf "$ARCHIVE" -C "$WORK" ;;
esac
DIR=$(find "$WORK" -maxdepth 1 -type d -name 'tracegate-*' | head -1)
BIN="$DIR/tracegate"
[ -f "$BIN.exe" ] && BIN="$BIN.exe"
"$BIN" --version
URL="http://127.0.0.1:$PORT"
if curl -fs "$URL/api/health" >/dev/null 2>&1; then echo "something already answers on port $PORT" >&2; exit 1; fi
(cd "$DIR" && exec "$BIN" --data-dir "$WORK/data" --addr "127.0.0.1:$PORT" --seed --no-open >"$WORK/server.log" 2>&1) &
SERVER=$!
for _ in $(seq 100); do [ -f "$WORK/data/owner.json" ] && curl -fs "$URL/api/health" >/dev/null 2>&1 && break; sleep 0.2; done
HEALTH=$(curl -fs "$URL/api/health")
echo "$HEALTH"
echo "$HEALTH" | grep -q "\"version\":\"$("$BIN" --version | awk '{print $2}')\"" || { echo "the server is not the one unpacked" >&2; exit 1; }
curl -fs "$URL/" | grep -q '<div id="root">' || { echo "the UI is not served" >&2; cat "$WORK/server.log" >&2; exit 1; }
[ "$(curl -s -o /dev/null -w '%{http_code}' "$URL/api/templates")" = 401 ] || { echo "it answers without its token" >&2; exit 1; }
TOKEN=$(sed -n 's/.*"token": *"\([^"]*\)".*/\1/p' "$WORK/data/owner.json")
TEMPLATES=$(curl -fs -H "Authorization: Bearer $TOKEN" "$URL/api/templates")
for name in "Codebase port" "Evidence check (example)" "External batch (example)"; do
  echo "$TEMPLATES" | grep -q "$name" || { echo "template '$name' missing" >&2; exit 1; }
done
case "$ARCHIVE" in
  *.zip)
    PYTHON=$(command -v python3 || command -v python || command -v py || true)
    [ -n "$PYTHON" ] || { echo "no Python here to read the program's icon" >&2; exit 1; }
    "$PYTHON" "$(dirname "$0")/exe-icon.py" "$(native "$BIN")"
    "$PYTHON" "$(dirname "$0")/exe-icon.py" "$(native "$DIR/tracegate-app.exe")" ;;
esac
APP_BIN="$DIR/tracegate-app"
[ -f "$APP_BIN.exe" ] && APP_BIN="$APP_BIN.exe"
if [ -d "$DIR/Tracegate.app" ]; then
  APP="$DIR/Tracegate.app/Contents"
  plutil -lint "$APP/Info.plist"
  [ "$(plutil -extract CFBundleExecutable raw "$APP/Info.plist")" = tracegate-app ] || { echo "Info.plist names another program" >&2; exit 1; }
  [ -x "$APP/MacOS/tracegate-app" ] && [ -x "$APP/MacOS/tracegate" ] && [ -s "$APP/Resources/tracegate.icns" ] \
    && [ -f "$APP/Resources/ui/index.html" ] || { echo "Tracegate.app is not whole" >&2; exit 1; }
  # Started as the app is (by its path inside it).
  APP_BIN="$APP/MacOS/tracegate-app"
fi
[ -f "$APP_BIN" ] || { echo "no app in the archive" >&2; exit 1; }
if [ "$(uname -s)" = Linux ] && [ -z "${DISPLAY:-}" ]; then
  Xvfb :87 -nolisten tcp >/dev/null 2>&1 &
  XVFB_PID=$!
  export DISPLAY=:87
  sleep 1
fi
APP_PORT=$((PORT + 1))
(cd "$DIR" && exec "$APP_BIN" --data-dir "$WORK/app-data" --addr "127.0.0.1:$APP_PORT" --hidden >"$WORK/app.log" 2>&1) &
APP_PID=$!
for _ in $(seq 150); do [ -f "$WORK/app-data/owner.json" ] && curl -fs "http://127.0.0.1:$APP_PORT/api/health" >/dev/null 2>&1 && break; sleep 0.2; done
# Its log, kept beside its workspace (on Windows it has no console).
APP_LOG="$WORK/tracegate-app.log"
curl -fs "http://127.0.0.1:$APP_PORT/api/health" >/dev/null || { echo "the app does not answer" >&2; cat "$WORK/app.log" "$APP_LOG" >&2; exit 1; }
curl -fs "http://127.0.0.1:$APP_PORT/" | grep -q '<div id="root">' || { echo "the app does not serve its UI" >&2; cat "$APP_LOG" >&2; exit 1; }
case "$ARCHIVE" in
  *.zip) ICON="the icon is shown in the notification area" ;;
  *) [ -d "$DIR/Tracegate.app" ] && ICON="the icon is shown in the menu bar" || ICON="" ;;
esac
if [ -n "$ICON" ]; then
  for _ in $(seq 100); do grep -q "$ICON" "$APP_LOG" 2>/dev/null && break; sleep 0.2; done
  grep -q "$ICON" "$APP_LOG" || { echo "the app shows no icon" >&2; cat "$APP_LOG" >&2; exit 1; }
fi
# Started again, as from its launcher: the running app shows its window, signed in to its UI.
(cd "$DIR" && exec "$APP_BIN" --data-dir "$WORK/app-data" --addr "127.0.0.1:$APP_PORT") >"$WORK/app-again.log" 2>&1 \
  || { echo "the second start failed" >&2; cat "$WORK/app-again.log" >&2; exit 1; }
SHOWS="the window shows http://localhost:$APP_PORT/"
for _ in $(seq 150); do grep -q "$SHOWS" "$APP_LOG" 2>/dev/null && break; sleep 0.2; done
grep -q "$SHOWS" "$APP_LOG" || { echo "the app's window did not show its UI" >&2; cat "$APP_LOG" >&2; exit 1; }
echo "smoke: started again, the app showed its window with its UI"
case "$ARCHIVE" in
  *.zip)
    taskkill //F //IM tracegate-app.exe >/dev/null
    echo "smoke: the app serves, shows its icon in the notification area (ended by force)" ;;
  *)
    kill "$APP_PID"
    for _ in $(seq 100); do kill -0 "$APP_PID" 2>/dev/null || break; sleep 0.2; done
    if kill -0 "$APP_PID" 2>/dev/null; then echo "the app did not stop when asked" >&2; cat "$APP_LOG" >&2; kill -9 "$APP_PID"; exit 1; fi
    [ ! -f "$WORK/app-data/owner.json" ] || { echo "the app did not let its workspace go" >&2; cat "$APP_LOG" >&2; exit 1; }
    echo "smoke: the app serves${ICON:+, $ICON,} and stops when asked" ;;
esac
echo "smoke: $(basename "$ARCHIVE") starts, serves its UI and the examples"
