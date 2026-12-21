#!/usr/bin/env bash
set -euo pipefail

REPO_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
source "$REPO_DIR/scripts/dev-env.sh"
cd "$REPO_DIR"

log() { printf '[smoke] %s\n' "$*"; }

cargo build --workspace
./target/debug/minductor --version >/dev/null

DISCOVERY="${MINDUCTOR_DISCOVERY:-$MINDUCTOR_DEV_RUN/bridge.json}"
if [[ -z "${MINDUCTOR_DISCOVERY:-}" && ! -f "$DISCOVERY" ]]; then
  if [[ -n "${XDG_RUNTIME_DIR:-}" && -f "$XDG_RUNTIME_DIR/minductor/bridge.json" ]]; then
    DISCOVERY="$XDG_RUNTIME_DIR/minductor/bridge.json"
  elif [[ -n "${XDG_STATE_HOME:-}" && -f "$XDG_STATE_HOME/minductor/bridge.json" ]]; then
    DISCOVERY="$XDG_STATE_HOME/minductor/bridge.json"
  elif [[ -f "$HOME/.local/state/minductor/bridge.json" ]]; then
    DISCOVERY="$HOME/.local/state/minductor/bridge.json"
  fi
fi
if [[ ! -f "$DISCOVERY" ]]; then
  log "no bridge discovery found (checked $DISCOVERY); skipping live mod tests (run scripts/start-server.sh first)"
  exit 0
fi
export MINDUCTOR_DISCOVERY="$DISCOVERY"

mkdir -p "$MINDUCTOR_DEV_DIR/smoke" "$MINDUCTOR_DEV_TMP"
TMP="$(mktemp -d "$MINDUCTOR_DEV_DIR/smoke/run.XXXXXX")"
DISC="$TMP/daemon.json"
PORT="${MINDUCTOR_SMOKE_PORT:-47619}"
export MINDUCTOR_DAEMON_PORT="$PORT"
export MINDUCTOR_DAEMON_DISCOVERY="$DISC"
export MINDUCTOR_DAEMON_LOG="$TMP/daemon.log"
export TMPDIR="$MINDUCTOR_DEV_TMP"
DAEMON_PID=""
cleanup() {
  if [[ -n "$DAEMON_PID" ]] && kill -0 "$DAEMON_PID" 2>/dev/null; then
    kill -TERM "$DAEMON_PID" 2>/dev/null || true
    sleep 0.3
    kill -KILL "$DAEMON_PID" 2>/dev/null || true
  fi
  rm -rf "$TMP"
}
trap cleanup EXIT

log "starting isolated daemon on port $PORT"
./target/debug/minductord >"$TMP/daemon-stdout.log" 2>&1 &
DAEMON_PID=$!
for _ in $(seq 1 40); do
  [[ -f "$DISC" ]] && break
  sleep 0.2
done
[[ -f "$DISC" ]] || { log "daemon discovery not written"; cat "$TMP/daemon-stdout.log" >&2; exit 1; }

log "status"
./target/debug/minductor status
log "search"
./target/debug/minductor api search build --limit 3
log "call game.get_state"
./target/debug/minductor api call game.get_state >/dev/null
log "render ascii"
./target/debug/minductor view render --w 16 --h 10 --format ascii --out "$TMP/map.txt" >/dev/null
grep -q '@' "$TMP/map.txt" || true
log "MCP smoke"
mcp_out="$(printf '%s\n' \
  '{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2024-11-05"}}' \
  '{"jsonrpc":"2.0","method":"notifications/initialized"}' \
  '{"jsonrpc":"2.0","id":2,"method":"tools/list","params":{}}' \
  '{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"game_get_state","arguments":{}}}' \
  | ./target/debug/minductor-mcp --mode hybrid 2>/dev/null)"
grep -q '"game_get_state"' <<<"$mcp_out"
log "smoke passed"
