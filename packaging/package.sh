#!/usr/bin/env bash
# Builds a candidate archive of Tracegate for one platform, from release binaries already built:
#   packaging/package.sh <platform> <binary> <out dir>
# <binary> is the `tracegate` program; the app, `tracegate-app`, is taken from beside it.
# <platform> names the archive: linux-x64, macos-x64 or windows-x64. The archive holds the app
# (Tracegate in a window of its own, with a tray icon), the `tracegate` program (the same desktop,
# from a terminal, in the browser), the built web UI (frontend/dist, built beforehand), the
# examples, README, LICENSE and NOTICE, in a directory tracegate-<version>-<platform>; next to it
# a .sha256 file. Windows gets a .zip, the others a .tar.gz. Nothing is signed.
# macOS gets Tracegate.app (the app, with `tracegate` beside it in Contents/MacOS, its UI and its
# icon, packaging/icons/tracegate.icns), with `tracegate` beside it a link to the program in it, for
# the terminal. On Windows the icon is in the programs themselves (their build.rs).
set -euo pipefail
ROOT=$(cd "$(dirname "$0")/.." && pwd)
PLATFORM=$1
BINARY=$2
OUT=$3
VERSION=$(sed -n '/^\[workspace.package\]/,/^\[/s/^version = "\(.*\)"/\1/p' "$ROOT/backend/Cargo.toml" | head -1)
NAME="tracegate-$VERSION-$PLATFORM"
[ -f "$ROOT/frontend/dist/index.html" ] || { echo "build the web UI first (frontend: npm run build)" >&2; exit 1; }
[ -f "$BINARY" ] || { echo "no binary at $BINARY" >&2; exit 1; }
APP_BINARY="$(dirname "$BINARY")/tracegate-app${BINARY##*/tracegate}"
[ -f "$APP_BINARY" ] || { echo "no app beside it, at $APP_BINARY" >&2; exit 1; }
mkdir -p "$OUT"
OUT=$(cd "$OUT" && pwd)
STAGE=$(mktemp -d)
trap 'rm -rf "$STAGE"' EXIT
mkdir -p "$STAGE/$NAME"
case "$PLATFORM" in
  macos-*)
    APP="$STAGE/$NAME/Tracegate.app/Contents"
    mkdir -p "$APP/MacOS" "$APP/Resources"
    cp "$APP_BINARY" "$APP/MacOS/tracegate-app"
    cp "$BINARY" "$APP/MacOS/tracegate"
    cp -R "$ROOT/frontend/dist" "$APP/Resources/ui"
    cp "$ROOT/packaging/icons/tracegate.icns" "$APP/Resources/"
    sed "s/@VERSION@/$VERSION/g" "$ROOT/packaging/macos/Info.plist" > "$APP/Info.plist"
    ln -s Tracegate.app/Contents/MacOS/tracegate "$STAGE/$NAME/tracegate"
    START_APP="
On macOS, Tracegate.app is the app (the first time: right-click it, Open, as it is not signed; or
allow it in System Settings, Privacy & Security). Its icon is in the menu bar." ;;
  windows-*)
    cp "$APP_BINARY" "$BINARY" "$STAGE/$NAME/"
    cp -R "$ROOT/frontend/dist" "$STAGE/$NAME/ui"
    START_APP="
On Windows, tracegate-app.exe is the app. Its icon is in the notification area (under the arrow
of the taskbar, the first time)." ;;
  *)
    cp "$APP_BINARY" "$BINARY" "$STAGE/$NAME/"
    cp -R "$ROOT/frontend/dist" "$STAGE/$NAME/ui"
    START_APP="
On Linux, ./tracegate-app is the app (it needs WebKitGTK 4.1: libwebkit2gtk-4.1-0). Its icon is in
the tray (on GNOME, with the AppIndicator extension, which Ubuntu has). packaging/install.sh in
the sources adds it to the applications menu." ;;
esac
cp -R "$ROOT/examples" "$STAGE/$NAME/examples"
cp "$ROOT/README.md" "$ROOT/LICENSE" "$ROOT/NOTICE" "$STAGE/$NAME/"
cat > "$STAGE/$NAME/START.txt" <<TXT
Tracegate $VERSION ($PLATFORM), a release candidate. Not signed.

Start the app: Tracegate in a window of its own, with an icon in the tray. It runs the workspace,
the commands of executable actions (on this machine, as you), the API and MCP for as long as it
runs. Closing its window keeps it running in the tray; "Quit Tracegate…" there stops it (it asks
first, and says how many commands run). "Start at login" there starts it at login, in the tray.
$START_APP

Or, from a terminal, the same desktop in the browser:
  ./tracegate --seed          (Windows: tracegate.exe --seed)
--seed adds the example templates (once is enough; tracegate-app takes it too). Its workspace is
in your application data (~/.local/share/tracegate/workspace, ~/Library/Application
Support/Tracegate/workspace, %LOCALAPPDATA%\Tracegate\workspace), the same for both; it does not open
the data directory of a version before 0.3. One of them runs a workspace at a time: starting
either again shows the one that runs.

See README.md.
TXT
cd "$STAGE"
case "$PLATFORM" in
  windows-*)
    ARCHIVE="$NAME.zip"
    if command -v 7z >/dev/null; then 7z a -tzip -bd "$OUT/$ARCHIVE" "$NAME" >/dev/null
    elif command -v zip >/dev/null; then zip -qr "$OUT/$ARCHIVE" "$NAME"
    else powershell -NoProfile -Command "Compress-Archive -Path '$NAME' -DestinationPath '$(cygpath -w "$OUT/$ARCHIVE" 2>/dev/null || echo "$OUT/$ARCHIVE")'"
    fi ;;
  *)
    ARCHIVE="$NAME.tar.gz"
    tar -czf "$OUT/$ARCHIVE" "$NAME" ;;
esac
cd "$OUT"
if command -v sha256sum >/dev/null; then sha256sum "$ARCHIVE" > "$ARCHIVE.sha256"; else shasum -a 256 "$ARCHIVE" > "$ARCHIVE.sha256"; fi
cat "$ARCHIVE.sha256"
