#!/usr/bin/env bash
# Installs Tracegate for the current user on a Linux desktop:
#   the `tracegate` program          in ~/.cargo/bin (cargo install)
#   the web UI                       in ~/.local/share/tracegate/ui
#   a launcher "Tracegate"           in the applications menu
# The launcher starts Tracegate with its workspace in ~/.local/share/tracegate/workspace, shows an
# icon in the tray and opens the UI in the browser, signed in. Started again while it runs, it only
# opens the UI. It runs the commands of executable actions itself, on this machine, as you.
#   --workers N   how many commands it runs at once (default 2)
#   --stop        stop a running Tracegate without asking (see below)
#   --autostart   also start it (without opening the browser) when you log in
#   --uninstall   remove the program, the UI and the launcher; the workspace is left where it is
# A Tracegate that is running from an earlier installation would go on running the old version:
# the script names it and asks whether to stop it, and installs nothing when the answer is no.
# Where nobody can be asked (no terminal), it stops there too, unless --stop is given.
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

WORKERS=2
AUTO=
UNINSTALL=
STOP=
while [ $# -gt 0 ]; do
  case "$1" in
    --workers) WORKERS=${2:?--workers needs a number}; shift ;;
    --autostart) AUTO=yes ;;
    --stop) STOP=yes ;;
    --uninstall) UNINSTALL=yes ;;
    *) echo "unknown option $1 (see the top of $0)" >&2; exit 2 ;;
  esac
  shift
done
case "$WORKERS" in ''|*[!0-9]*) echo "--workers needs a number" >&2; exit 2 ;; esac

# The processes of this user that run the installed program (also one replaced since it started).
running() {
  local pid exe
  for pid in $(pgrep -u "$(id -u)" -x tracegate || true); do
    exe=$(readlink "/proc/$pid/exe" 2>/dev/null || true)
    [ "${exe% (deleted)}" = "$BIN" ] && echo "$pid"
  done
  return 0
}

# Asks to stop what is running, and stops it: asked to end, Tracegate finishes what it is
# answering and is gone within a few seconds (a command it was running is run again next time).
stop_running() {
  local pids pid answer
  pids=$(running)
  [ -n "$pids" ] || return 0
  echo "Tracegate is running:"
  for pid in $pids; do
    echo "  $pid  $(tr '\0' ' ' < "/proc/$pid/cmdline" 2>/dev/null)"
  done
  if [ -z "$STOP" ]; then
    if [ ! -t 0 ]; then
      echo "Stop it first, or run this with --stop. Nothing was changed." >&2
      exit 1
    fi
    read -r -p "Stop it and go on? [y/N] " answer
    case "$answer" in
      y|Y|yes|Yes) ;;
      *) echo "Nothing was changed."; exit 1 ;;
    esac
  fi
  # shellcheck disable=SC2086
  kill $pids 2>/dev/null || true
  for _ in $(seq 50); do
    [ -z "$(running)" ] && { echo "Stopped."; STOPPED=yes; return 0; }
    sleep 0.2
  done
  echo "It did not stop within 10 seconds (still running: $(running | tr '\n' ' ')). Nothing was changed." >&2
  exit 1
}

# The cargo packages installed that provide the program.
installed_packages() {
  cargo install --list 2>/dev/null | sed -n 's/^\(tracegate\(-desktop\)\{0,1\}\) v.*/\1/p'
}

stop_running

if [ -n "$UNINSTALL" ]; then
  # The program comes from the package tracegate-desktop; before 0.3 from the package tracegate.
  for package in $(installed_packages); do cargo uninstall "$package"; done
  rm -rf "$SHARE/ui"
  rm -f "$LAUNCHER" "$AUTOSTART" "$ICON"
  echo "Tracegate is removed. Its workspace is still in $SHARE/workspace."
  exit 0
fi

(cd "$ROOT/frontend" && { [ -d node_modules ] || npm install --no-fund --no-audit; } && npm run build --silent)
# The program of a version before 0.3 belongs to another package (tracegate): cargo would refuse
# to put this one in its place.
for package in $(installed_packages); do [ "$package" = tracegate-desktop ] || cargo uninstall "$package"; done
cargo install --path "$ROOT/backend/desktop" --locked

# A first installation gets the example templates; later ones leave the workspace alone.
[ -e "$SHARE/workspace/workspace.json" ] || FIRST=yes
mkdir -p "$(dirname "$LAUNCHER")" "$(dirname "$ICON")"
[ -z "${FIRST:-}" ] || "$BIN" --data-dir "$SHARE/workspace" seed
rm -rf "$SHARE/ui"
cp -r "$ROOT/frontend/dist" "$SHARE/ui"
cp "$ROOT/frontend/public/favicon.svg" "$ICON"

entry() {
  cat <<ENTRY
[Desktop Entry]
Type=Application
Name=Tracegate
Comment=Map a process, run items through its gates, keep the trace
Exec="$BIN" --data-dir "$SHARE/workspace" --ui "$SHARE/ui" --workers $WORKERS --tray $1
Icon=tracegate
Terminal=false
Categories=Office;ProjectManagement;
ENTRY
}
entry "" > "$LAUNCHER"
# A login entry from an earlier installation is kept, with this version's arguments.
[ -e "$AUTOSTART" ] && AUTO=yes
if [ -n "$AUTO" ]; then
  mkdir -p "$(dirname "$AUTOSTART")"
  entry --no-open > "$AUTOSTART"
fi
command -v update-desktop-database >/dev/null && update-desktop-database "$(dirname "$LAUNCHER")" 2>/dev/null || true

echo "Tracegate $("$BIN" --version | cut -d' ' -f2) is installed."
echo "  Start it from the applications menu (\"Tracegate\"), or run:"
echo "    $(grep '^Exec=' "$LAUNCHER" | cut -d= -f2-)"
echo "  Its icon in the tray opens the UI and quits it. Workspace: $SHARE/workspace"
[ -z "${STOPPED:-}" ] || echo "  The Tracegate that was running was stopped: start it again to use the new version."
[ ! -e "$SHARE/data" ] || echo "  $SHARE/data holds the data of a Tracegate before 0.3: this version does not open it."
