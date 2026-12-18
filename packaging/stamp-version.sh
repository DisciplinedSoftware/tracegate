#!/usr/bin/env bash
# Sets the version of the build: packaging/stamp-version.sh <major.minor.build>
# Writes it in backend/Cargo.toml and backend/Cargo.lock, so that `tracegate --version`, the
# health endpoint and the archive names carry it. Used by the release workflow, on its checkout.
set -euo pipefail
ROOT=$(cd "$(dirname "$0")/.." && pwd)
VERSION=$1
[[ "$VERSION" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]] || { echo "not a version: $VERSION" >&2; exit 1; }
for f in "$ROOT/backend/Cargo.toml" "$ROOT/backend/Cargo.lock"; do
  V="$VERSION" perl -0pi -e 's/(name = "tracegate"\nversion = ")[^"]*/${1}$ENV{V}/ or die "no tracegate version in $ARGV\n"' "$f"
done
grep -A1 '^name = "tracegate"' "$ROOT/backend/Cargo.toml" "$ROOT/backend/Cargo.lock"
