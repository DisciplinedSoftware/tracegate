#!/usr/bin/env bash
# Checks a candidate archive the way a user would start it: unpack it, start Tracegate with its
# UI and the examples on a scratch workspace (without a browser), and ask it for its version, its
# health, its UI and the seeded templates, with the access token of that run.
#   packaging/smoke.sh <archive> [port]
set -euo pipefail
ARCHIVE=$1
PORT=${2:-8799}
WORK=$(mktemp -d)
cleanup() {
  [ -n "${SERVER:-}" ] && kill "$SERVER" 2>/dev/null || true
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
echo "smoke: $(basename "$ARCHIVE") starts, serves its UI and the examples"
