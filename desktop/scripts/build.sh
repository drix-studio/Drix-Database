#!/usr/bin/env bash
# Build the desktop app. On macOS only the .app is built by default, because the .dmg
# step drives Finder via AppleScript and can stall waiting for a permission prompt.
# Pass --dmg to also build the disk image.
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/.."
bash scripts/prepare-sidecar.sh
if [ "$(uname -s)" = "Darwin" ]; then
  if [ "${1:-}" = "--dmg" ]; then npx tauri build --bundles app,dmg; else npx tauri build --bundles app; fi
else
  npx tauri build
fi
