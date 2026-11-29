#!/usr/bin/env bash
# DrixDB installer: checks requirements, builds the Studio and the server,
# and optionally installs the binaries and builds the desktop app.
#
#   ./install.sh                  build everything into ./target/release
#   ./install.sh --bin-dir DIR    also copy drixd and drix into DIR (e.g. ~/.local/bin)
#   ./install.sh --desktop        also build the Drix DB desktop app (Tauri, with a built-in database)
#   ./install.sh --help
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
BIN_DIR=""
DESKTOP=0

if [ -t 1 ]; then
  BOLD=$'\033[1m'; DIM=$'\033[2m'; RED=$'\033[31m'; GREEN=$'\033[32m'; YELLOW=$'\033[33m'; RESET=$'\033[0m'
else
  BOLD=""; DIM=""; RED=""; GREEN=""; YELLOW=""; RESET=""
fi
step() { printf '\n%s==>%s %s%s%s\n' "$YELLOW" "$RESET" "$BOLD" "$1" "$RESET"; }
ok()   { printf '  %s✓%s %s\n' "$GREEN" "$RESET" "$1"; }
fail() { printf '\n%serror:%s %s\n' "$RED" "$RESET" "$1" >&2; exit 1; }

usage() {
  sed -n '2,8p' "$0" | sed 's/^# \{0,1\}//'
  exit 0
}

while [ $# -gt 0 ]; do
  case "$1" in
    --bin-dir) [ $# -ge 2 ] || fail "--bin-dir needs a directory"; BIN_DIR="$2"; shift 2 ;;
    --bin-dir=*) BIN_DIR="${1#*=}"; shift ;;
    --desktop) DESKTOP=1; shift ;;
    -h|--help) usage ;;
    *) fail "unknown option: $1 (see --help)" ;;
  esac
done

cd "$ROOT"
printf '%sDrixDB installer%s\n' "$BOLD" "$RESET"

# ---------------------------------------------------------------- requirements
step "Checking requirements"
version_ge() { [ "$(printf '%s\n%s\n' "$2" "$1" | sort -V | head -n1)" = "$2" ]; }

if ! command -v cargo >/dev/null 2>&1; then
  fail "Rust is not installed. Install it with:
    curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh
  then open a new terminal and run ./install.sh again."
fi
RUST_VERSION="$(rustc --version | awk '{print $2}')"
version_ge "$RUST_VERSION" "1.80.0" || fail "Rust $RUST_VERSION is too old (need 1.80+). Run: rustup update"
ok "Rust $RUST_VERSION"

if ! command -v node >/dev/null 2>&1 || ! command -v npm >/dev/null 2>&1; then
  fail "Node.js is not installed (needed to build the Studio). Install Node 18+ from https://nodejs.org
  or with Homebrew: brew install node"
fi
NODE_VERSION="$(node --version | sed 's/^v//')"
version_ge "$NODE_VERSION" "18.0.0" || fail "Node $NODE_VERSION is too old (need 18+)."
ok "Node $NODE_VERSION"

# A running drixd would be killed by macOS when its binary is rebuilt in place.
if pgrep -f "$ROOT/target/release/drixd" >/dev/null 2>&1; then
  fail "drixd is running from target/release. Stop it first (Ctrl+C in the terminal running ./start.sh), then run ./install.sh again."
fi
ok "No running server will be affected"

# ---------------------------------------------------------------- studio
step "Building Drix DB (web app)"
cd "$ROOT/studio"
if [ -f package-lock.json ]; then npm ci --no-audit --no-fund --loglevel=error; else npm install --no-audit --no-fund --loglevel=error; fi
npm run build --silent >/dev/null
ok "Studio built into studio/dist"

# ---------------------------------------------------------------- server + cli
step "Building drixd (server) and drix (shell) — this takes a few minutes the first time"
cd "$ROOT"
cargo build --release -p drix-server -p drix-cli
ok "Binaries in target/release: drixd, drix"

# ---------------------------------------------------------------- config
if [ ! -f "$ROOT/drix.toml" ]; then
  cp "$ROOT/drix.example.toml" "$ROOT/drix.toml"
  ok "Created drix.toml from drix.example.toml"
else
  ok "Keeping existing drix.toml"
fi

# ---------------------------------------------------------------- install binaries
if [ -n "$BIN_DIR" ]; then
  step "Installing binaries into $BIN_DIR"
  BIN_DIR="${BIN_DIR/#\~/$HOME}"
  mkdir -p "$BIN_DIR"
  install -m 755 "$ROOT/target/release/drixd" "$BIN_DIR/drixd"
  install -m 755 "$ROOT/target/release/drix" "$BIN_DIR/drix"
  ok "Installed drixd and drix"
  case ":$PATH:" in
    *":$BIN_DIR:"*) ;;
    *) printf '  %s!%s %s is not on your PATH. Add this to your shell profile:\n      export PATH="%s:$PATH"\n' "$YELLOW" "$RESET" "$BIN_DIR" "$BIN_DIR" ;;
  esac
fi

# ---------------------------------------------------------------- desktop
if [ "$DESKTOP" = 1 ]; then
  step "Building the desktop app (Tauri)"
  cd "$ROOT/desktop"
  npm install --no-audit --no-fund --loglevel=error
  npm run build   # builds drixd as the bundled sidecar, then the app
  ok "Desktop app in desktop/src-tauri/target/release/bundle/ (open it with ./start.sh --desktop)"
  cd "$ROOT"
fi

# ---------------------------------------------------------------- done
printf '\n%s%sDrixDB is installed.%s\n\n' "$GREEN" "$BOLD" "$RESET"
printf '  Start the server:     %s./start.sh%s\n' "$BOLD" "$RESET"
printf '  Allow phone access:   %s./start.sh --lan%s\n' "$BOLD" "$RESET"
[ "$DESKTOP" = 1 ] && printf '  Open the desktop app: %s./start.sh --desktop%s\n' "$BOLD" "$RESET"
printf '  Load the demo data:   %s./target/release/drix -f examples/demo.sql%s\n' "$BOLD" "$RESET"
printf '  %sThe first start creates the admin user and prints its password once.%s\n\n' "$DIM" "$RESET"
