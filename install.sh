#!/usr/bin/env bash
# Installs Tracegate for the current user on a Linux desktop:
#   the `tracegate` program          in ~/.cargo/bin (cargo install)
#   the web UI                       in ~/.local/share/tracegate/ui
#   a launcher "Tracegate"           in the applications menu
# The launcher starts the server on http://127.0.0.1:8787 with its data in
# ~/.local/share/tracegate/data, shows an icon in the tray and opens the UI in the browser.
# Started again while it runs, it only opens the UI.
#   --workers N   let the installed server run the commands of executable actions itself, with N
#                 workers, as you. Default 0: it runs no commands (start `tracegate worker` when
#                 you want them run).
#   --autostart   also start it (without opening the browser) when you log in
#   --uninstall   remove the program, the UI and the launcher; the data is left where it is
# Needs cargo and npm. Nothing is written outside your home directory.
set -euo pipefail
ROOT=$(cd "$(dirname "$0")" && pwd)
DATA_HOME=${XDG_DATA_HOME:-$HOME/.local/share}
CONFIG_HOME=${XDG_CONFIG_HOME:-$HOME/.config}
SHARE="$DATA_HOME/tracegate"
BIN="${CARGO_HOME:-$HOME/.cargo}/bin/tracegate"
LAUNCHER="$DATA_HOME/applications/tracegate.desktop"
AUTOSTART="$CONFIG_HOME/autostart/tracegate.desktop"
ICON="$DATA_HOME/icons/hicolor/scalable/apps/tracegate.svg"

WORKERS=0
AUTO=
UNINSTALL=
while [ $# -gt 0 ]; do
  case "$1" in
    --workers) WORKERS=${2:?--workers needs a number}; shift ;;
    --autostart) AUTO=yes ;;
    --uninstall) UNINSTALL=yes ;;
    *) echo "unknown option $1 (see the top of $0)" >&2; exit 2 ;;
  esac
  shift
done
case "$WORKERS" in ''|*[!0-9]*) echo "--workers needs a number" >&2; exit 2 ;; esac

if [ -n "$UNINSTALL" ]; then
  cargo uninstall tracegate 2>/dev/null || true
  rm -rf "$SHARE/ui"
  rm -f "$LAUNCHER" "$AUTOSTART" "$ICON"
  echo "Tracegate is removed. Its data is still in $SHARE/data."
  exit 0
fi

(cd "$ROOT/frontend" && { [ -d node_modules ] || npm install --no-fund --no-audit; } && npm run build --silent)
cargo install --path "$ROOT/backend" --locked

# A first installation gets the example templates; later ones leave the data alone.
[ -e "$SHARE/data" ] || FIRST=yes
mkdir -p "$SHARE/data" "$(dirname "$LAUNCHER")" "$(dirname "$ICON")"
[ -z "${FIRST:-}" ] || "$BIN" --data-dir "$SHARE/data" seed
rm -rf "$SHARE/ui"
cp -r "$ROOT/frontend/dist" "$SHARE/ui"
cp "$ROOT/frontend/public/favicon.svg" "$ICON"

entry() {
  cat <<ENTRY
[Desktop Entry]
Type=Application
Name=Tracegate
Comment=Map a process, run items through its gates, keep the trace
Exec="$BIN" --data-dir "$SHARE/data" serve --static-dir "$SHARE/ui" --workers $WORKERS --tray $1
Icon=tracegate
Terminal=false
Categories=Office;ProjectManagement;
ENTRY
}
entry --open > "$LAUNCHER"
if [ -n "$AUTO" ]; then
  mkdir -p "$(dirname "$AUTOSTART")"
  entry "" > "$AUTOSTART"
fi
command -v update-desktop-database >/dev/null && update-desktop-database "$(dirname "$LAUNCHER")" 2>/dev/null || true

echo "Tracegate $("$BIN" --version | cut -d' ' -f2) is installed."
echo "  Start it from the applications menu (\"Tracegate\"), or run:"
echo "    $(grep '^Exec=' "$LAUNCHER" | cut -d= -f2-)"
echo "  Its icon in the tray opens the UI and quits the server. Data: $SHARE/data"
[ "$WORKERS" -gt 0 ] || echo "  It runs no commands itself; ./install.sh --workers 1 makes it run those of executable actions."
