#!/usr/bin/env bash
# Builds a candidate archive of Tracegate for one platform, from a release binary already built:
#   packaging/package.sh <platform> <binary> <out dir>
# <platform> names the archive: linux-x64, macos-x64 or windows-x64. The archive holds the
# program, the built web UI (frontend/dist, built beforehand), the examples, README, LICENSE and
# NOTICE, in a directory tracegate-<version>-<platform>; next to it a .sha256 file. Windows gets
# a .zip, the others a .tar.gz. Nothing is signed.
set -euo pipefail
ROOT=$(cd "$(dirname "$0")/.." && pwd)
PLATFORM=$1
BINARY=$2
OUT=$3
VERSION=$(sed -n 's/^version = "\(.*\)"/\1/p' "$ROOT/backend/Cargo.toml" | head -1)
NAME="tracegate-$VERSION-$PLATFORM"
[ -f "$ROOT/frontend/dist/index.html" ] || { echo "build the web UI first (frontend: npm run build)" >&2; exit 1; }
[ -f "$BINARY" ] || { echo "no binary at $BINARY" >&2; exit 1; }
mkdir -p "$OUT"
OUT=$(cd "$OUT" && pwd)
STAGE=$(mktemp -d)
trap 'rm -rf "$STAGE"' EXIT
mkdir -p "$STAGE/$NAME"
cp "$BINARY" "$STAGE/$NAME/"
cp -R "$ROOT/frontend/dist" "$STAGE/$NAME/ui"
cp -R "$ROOT/examples" "$STAGE/$NAME/examples"
cp "$ROOT/README.md" "$ROOT/LICENSE" "$ROOT/NOTICE" "$STAGE/$NAME/"
cat > "$STAGE/$NAME/START.txt" <<TXT
Tracegate $VERSION ($PLATFORM), a release candidate. Not signed.

Run the server with the web UI and the example templates, its data in ./tracegate-data:
  ./tracegate serve --static-dir ui --seed          (Windows: tracegate.exe serve --static-dir ui --seed)
then open http://127.0.0.1:8787. Add --workers 1 to let it run the commands of executable actions.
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
