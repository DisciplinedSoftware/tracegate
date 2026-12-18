#!/usr/bin/env bash
# Sets the version of the build: packaging/stamp-version.sh <major.minor.build>
# Writes it in backend/Cargo.toml ([workspace.package], which every crate of the workspace takes)
# and in backend/Cargo.lock (each tracegate crate), so that `tracegate --version`, the health
# endpoint and the archive names carry it. Used by the release workflow, on its checkout.
set -euo pipefail
ROOT=$(cd "$(dirname "$0")/.." && pwd)
VERSION=$1
[[ "$VERSION" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]] || { echo "not a version: $VERSION" >&2; exit 1; }
V="$VERSION" perl -0pi -e 's/(\[workspace\.package\]\nversion = ")[^"]*/${1}$ENV{V}/ or die "no [workspace.package] version in $ARGV\n"' \
  "$ROOT/backend/Cargo.toml"
V="$VERSION" perl -0pi -e '(s/(name = "tracegate(?:-[a-z]+)?"\nversion = ")[^"]*/${1}$ENV{V}/g) >= 4 or die "not every tracegate crate in $ARGV\n"' \
  "$ROOT/backend/Cargo.lock"
grep -A1 '^\[workspace.package\]' "$ROOT/backend/Cargo.toml"
grep -A1 '^name = "tracegate' "$ROOT/backend/Cargo.lock"
