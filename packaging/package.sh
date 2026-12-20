#!/usr/bin/env bash
# Builds a candidate archive of Tracegate for one platform, from a release binary already built:
#   packaging/package.sh <platform> <binary> <out dir>
# <platform> names the archive: linux-x64, macos-x64 or windows-x64. The archive holds the
# program, the built web UI (frontend/dist, built beforehand), the examples, README, LICENSE and
# NOTICE, in a directory tracegate-<version>-<platform>; next to it a .sha256 file. Windows gets
# a .zip, the others a .tar.gz. Nothing is signed.
# macOS gets Tracegate.app (the program, its UI and its icon, packaging/icons/tracegate.icns), with
# `tracegate` beside it a link to the program in it, for the terminal. On Windows the icon is in
# the program itself (backend/desktop/build.rs).
set -euo pipefail
ROOT=$(cd "$(dirname "$0")/.." && pwd)
PLATFORM=$1
BINARY=$2
OUT=$3
VERSION=$(sed -n '/^\[workspace.package\]/,/^\[/s/^version = "\(.*\)"/\1/p' "$ROOT/backend/Cargo.toml" | head -1)
NAME="tracegate-$VERSION-$PLATFORM"
[ -f "$ROOT/frontend/dist/index.html" ] || { echo "build the web UI first (frontend: npm run build)" >&2; exit 1; }
[ -f "$BINARY" ] || { echo "no binary at $BINARY" >&2; exit 1; }
mkdir -p "$OUT"
OUT=$(cd "$OUT" && pwd)
STAGE=$(mktemp -d)
trap 'rm -rf "$STAGE"' EXIT
mkdir -p "$STAGE/$NAME"
case "$PLATFORM" in
  macos-*)
    APP="$STAGE/$NAME/Tracegate.app/Contents"
    mkdir -p "$APP/MacOS" "$APP/Resources"
    cp "$BINARY" "$APP/MacOS/tracegate"
    cp -R "$ROOT/frontend/dist" "$APP/Resources/ui"
    cp "$ROOT/packaging/icons/tracegate.icns" "$APP/Resources/"
    sed "s/@VERSION@/$VERSION/g" "$ROOT/packaging/macos/Info.plist" > "$APP/Info.plist"
    ln -s Tracegate.app/Contents/MacOS/tracegate "$STAGE/$NAME/tracegate"
    START_APP="
On macOS, open Tracegate.app (the first time: right-click it, Open, as it is not signed; or allow it
in System Settings, Privacy & Security). It runs in the menu bar: its icon there opens the UI and
quits Tracegate. The examples are added by starting it once from a terminal with --seed." ;;
  *)
    cp "$BINARY" "$STAGE/$NAME/"
    cp -R "$ROOT/frontend/dist" "$STAGE/$NAME/ui"
    START_APP="" ;;
esac
cp -R "$ROOT/examples" "$STAGE/$NAME/examples"
cp "$ROOT/README.md" "$ROOT/LICENSE" "$ROOT/NOTICE" "$STAGE/$NAME/"
cat > "$STAGE/$NAME/START.txt" <<TXT
Tracegate $VERSION ($PLATFORM), a release candidate. Not signed.

Start it, with the example templates the first time:
  ./tracegate --seed          (Windows: tracegate.exe --seed)
It opens Tracegate in the browser, signed in, and runs the commands of executable actions on this
machine, as you. Its workspace is in your application data (~/.local/share/tracegate/workspace,
~/Library/Application Support/Tracegate/workspace, %LOCALAPPDATA%\Tracegate\workspace); it does
not open the data directory of a version before 0.3. Run ./tracegate again to open it once more.
$START_APP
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
