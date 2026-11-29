#!/usr/bin/env bash
# Start the DrixDB server (and the Studio, which it serves at the same address).
#
#   ./start.sh                      start on http://127.0.0.1:7070 (settings from drix.toml)
#   ./start.sh --lan                listen on all interfaces so phones on your Wi-Fi can connect
#   ./start.sh --port 8080          use another port
#   ./start.sh --data-dir ./mydb    use another database directory
#   ./start.sh --admin-password X   set the admin password when a new database is created
#   ./start.sh --dev                also run the Studio dev server with hot reload (port 5173)
#   ./start.sh --desktop            open the desktop app (it starts its own local database)
#   ./start.sh --help
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
cd "$ROOT"

if [ -t 1 ]; then
  BOLD=$'\033[1m'; DIM=$'\033[2m'; RED=$'\033[31m'; GREEN=$'\033[32m'; YELLOW=$'\033[33m'; RESET=$'\033[0m'
else
  BOLD=""; DIM=""; RED=""; GREEN=""; YELLOW=""; RESET=""
fi
fail() { printf '%serror:%s %s\n' "$RED" "$RESET" "$1" >&2; exit 1; }

ARGS=()
HOST=""
PORT=""
DEV=0
DESKTOP=0

while [ $# -gt 0 ]; do
  case "$1" in
    --lan) HOST="0.0.0.0"; shift ;;
    --host) [ $# -ge 2 ] || fail "--host needs a value"; HOST="$2"; shift 2 ;;
    --port|-p) [ $# -ge 2 ] || fail "--port needs a value"; PORT="$2"; shift 2 ;;
    --data-dir|-d) [ $# -ge 2 ] || fail "--data-dir needs a value"; ARGS+=(--data-dir "$2"); shift 2 ;;
    --config|-c) [ $# -ge 2 ] || fail "--config needs a value"; ARGS+=(--config "$2"); shift 2 ;;
    --admin-password) [ $# -ge 2 ] || fail "--admin-password needs a value"; ARGS+=(--admin-password "$2"); shift 2 ;;
    --dev) DEV=1; shift ;;
    --desktop) DESKTOP=1; shift ;;
    -h|--help) sed -n '2,11p' "$0" | sed 's/^# \{0,1\}//'; exit 0 ;;
    *) fail "unknown option: $1 (see --help)" ;;
  esac
done

# ---------------------------------------------------------------- desktop app
if [ "$DESKTOP" = 1 ]; then
  BUNDLE="$ROOT/desktop/src-tauri/target/release/bundle"
  if [ -d "$BUNDLE/macos/Drix DB.app" ]; then
    open "$BUNDLE/macos/Drix DB.app"
  elif [ -x "$ROOT/desktop/src-tauri/target/release/drix-desktop" ]; then
    nohup "$ROOT/desktop/src-tauri/target/release/drix-desktop" >/dev/null 2>&1 &
  else
    fail "the desktop app is not built yet. Run ./install.sh --desktop first."
  fi
  printf '%s✓%s Drix DB is opening. It uses a server on port 7070 if one is running, otherwise it starts its own local database.\n' "$GREEN" "$RESET"
  exit 0
fi

# ---------------------------------------------------------------- find drixd
if [ -x "$ROOT/target/release/drixd" ]; then
  DRIXD="$ROOT/target/release/drixd"
elif command -v drixd >/dev/null 2>&1; then
  DRIXD="$(command -v drixd)"
else
  fail "drixd is not built yet. Run ./install.sh first."
fi

# Warn when the binary is older than the source (forgot to rebuild after changes).
if [ "$DRIXD" = "$ROOT/target/release/drixd" ] && [ -n "$(find "$ROOT/crates" "$ROOT/studio/src" -newer "$DRIXD" -type f 2>/dev/null | head -n1)" ]; then
  printf '%s!%s Source files changed since the last build. Run ./install.sh to rebuild.\n' "$YELLOW" "$RESET"
fi

# ---------------------------------------------------------------- resolve host/port for display
toml_value() { [ -f drix.toml ] && sed -n "s/^[[:space:]]*$1[[:space:]]*=[[:space:]]*\"\{0,1\}\([^\"#]*\)\"\{0,1\}.*/\1/p" drix.toml | head -n1 | tr -d ' ' || true; }
[ -n "$HOST" ] && ARGS+=(--host "$HOST")
[ -n "$PORT" ] && ARGS+=(--port "$PORT")
SHOW_HOST="${HOST:-$(toml_value host)}"; SHOW_HOST="${SHOW_HOST:-127.0.0.1}"
SHOW_PORT="${PORT:-$(toml_value port)}"; SHOW_PORT="${SHOW_PORT:-7070}"

if command -v lsof >/dev/null 2>&1 && lsof -iTCP:"$SHOW_PORT" -sTCP:LISTEN >/dev/null 2>&1; then
  fail "port $SHOW_PORT is already in use. Stop the other process or use --port <number>."
fi

lan_ip() {
  if command -v ipconfig >/dev/null 2>&1; then
    ipconfig getifaddr en0 2>/dev/null || ipconfig getifaddr en1 2>/dev/null || true
  elif command -v hostname >/dev/null 2>&1; then
    hostname -I 2>/dev/null | awk '{print $1}' || true
  fi
}

printf '\n%sDrixDB%s\n' "$BOLD" "$RESET"
if [ "$SHOW_HOST" = "0.0.0.0" ]; then
  printf '  Studio (this computer):  %shttp://127.0.0.1:%s%s\n' "$BOLD" "$SHOW_PORT" "$RESET"
  IP="$(lan_ip)"
  if [ -n "$IP" ]; then
    printf '  Studio (phone / Wi-Fi):  %shttp://%s:%s%s  %s→ open on your phone and "Add to Home Screen"%s\n' "$BOLD" "$IP" "$SHOW_PORT" "$RESET" "$DIM" "$RESET"
  fi
else
  printf '  Studio:  %shttp://%s:%s%s\n' "$BOLD" "$SHOW_HOST" "$SHOW_PORT" "$RESET"
fi
printf '  API:     http://%s:%s/v1\n' "$([ "$SHOW_HOST" = "0.0.0.0" ] && echo 127.0.0.1 || echo "$SHOW_HOST")" "$SHOW_PORT"
printf '  %sPress Ctrl+C to stop (the database is checkpointed on shutdown).%s\n\n' "$DIM" "$RESET"

# ---------------------------------------------------------------- run
if [ "$DEV" = 0 ]; then
  exec "$DRIXD" "${ARGS[@]+"${ARGS[@]}"}"
fi

# Dev mode: server in the background, Studio dev server in the foreground.
[ -d "$ROOT/studio/node_modules" ] || fail "Studio dependencies are missing. Run ./install.sh first."
"$DRIXD" "${ARGS[@]+"${ARGS[@]}"}" &
SERVER_PID=$!
cleanup() {
  kill -INT "$SERVER_PID" 2>/dev/null || true
  wait "$SERVER_PID" 2>/dev/null || true
}
trap cleanup EXIT INT TERM
sleep 1
kill -0 "$SERVER_PID" 2>/dev/null || fail "drixd failed to start (see the output above)."
printf '%s✓%s Studio dev server with hot reload: %shttp://localhost:5173%s\n\n' "$GREEN" "$RESET" "$BOLD" "$RESET"
cd "$ROOT/studio"
DRIX_API="http://127.0.0.1:$SHOW_PORT" npm run dev
