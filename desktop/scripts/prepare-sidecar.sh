#!/usr/bin/env bash
# Builds drixd and places it where Tauri expects the bundled "sidecar" binary:
#   src-tauri/binaries/drixd-<target-triple>
set -euo pipefail
HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
ROOT="$(cd "$HERE/.." && pwd)"
TRIPLE="$(rustc -vV | sed -n 's/^host: //p')"
EXT=""
case "$TRIPLE" in *windows*) EXT=".exe" ;; esac
# A separate target directory: rebuilding must never overwrite target/release/drixd,
# because macOS kills a running program whose executable file is replaced.
SIDECAR_TARGET="$HERE/src-tauri/target/sidecar"
echo "Building drixd for ${TRIPLE}..."
(cd "$ROOT" && cargo build --release -p drix-server --target-dir "$SIDECAR_TARGET")
mkdir -p "$HERE/src-tauri/binaries"
cp "$SIDECAR_TARGET/release/drixd$EXT" "$HERE/src-tauri/binaries/drixd-$TRIPLE$EXT"
echo "Sidecar ready: src-tauri/binaries/drixd-$TRIPLE$EXT"
