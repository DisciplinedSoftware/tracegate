#!/usr/bin/env bash
# Checks a candidate archive the way a user would start it: unpack it, start Tracegate with its
# UI and the examples on a scratch workspace (without a browser), and ask it for its version, its
# health, its UI and the seeded templates, with the access token of that run. Also that the program
# carries its icon: on Windows in tracegate.exe (packaging/exe-icon.py reads it); on macOS that
# Tracegate.app is whole, and that started from it, it shows its icon in the menu bar and stops
# when asked.
#   packaging/smoke.sh <archive> [port]
set -euo pipefail
ARCHIVE=$1
PORT=${2:-8799}
WORK=$(mktemp -d)
cleanup() {
  [ -n "${SERVER:-}" ] && kill "$SERVER" 2>/dev/null || true
  [ -n "${APP_PID:-}" ] && kill "$APP_PID" 2>/dev/null || true
  # Git Bash on Windows cannot signal a native program: end it by name there.
  if command -v taskkill >/dev/null 2>&1; then taskkill //F //IM tracegate.exe >/dev/null 2>&1 || true; sleep 1; fi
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
    "$PYTHON" "$(dirname "$0")/exe-icon.py" "$(native "$BIN")" ;;
esac
if [ -d "$DIR/Tracegate.app" ]; then
  APP="$DIR/Tracegate.app/Contents"
  plutil -lint "$APP/Info.plist"
  [ "$(plutil -extract CFBundleExecutable raw "$APP/Info.plist")" = tracegate ] || { echo "Info.plist names another program" >&2; exit 1; }
  [ -x "$APP/MacOS/tracegate" ] && [ -s "$APP/Resources/tracegate.icns" ] && [ -f "$APP/Resources/ui/index.html" ] \
    || { echo "Tracegate.app is not whole" >&2; exit 1; }
  # Started as the app is (by its path inside it), on a workspace of its own.
  APP_PORT=$((PORT + 1))
  "$APP/MacOS/tracegate" --data-dir "$WORK/app-data" --addr "127.0.0.1:$APP_PORT" --no-open >"$WORK/app.log" 2>&1 &
  APP_PID=$!
  for _ in $(seq 100); do grep -q "menu bar" "$WORK/app.log" && break; sleep 0.2; done
  grep -q "the icon is shown in the menu bar" "$WORK/app.log" || { echo "no icon in the menu bar" >&2; cat "$WORK/app.log" >&2; exit 1; }
  curl -fs "http://127.0.0.1:$APP_PORT/api/health" >/dev/null || { echo "the app does not answer" >&2; exit 1; }
  kill "$APP_PID"
  for _ in $(seq 50); do kill -0 "$APP_PID" 2>/dev/null || break; sleep 0.2; done
  if kill -0 "$APP_PID" 2>/dev/null; then echo "the app did not stop when asked" >&2; kill -9 "$APP_PID"; exit 1; fi
  echo "smoke: Tracegate.app shows its icon in the menu bar and stops when asked"
fi
echo "smoke: $(basename "$ARCHIVE") starts, serves its UI and the examples"
