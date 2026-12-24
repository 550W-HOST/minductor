#!/usr/bin/env bash
# Entrypoint for the minductor Docker sandbox: start a headless Mindustry server
# with the mod pre-installed and auto-host a map so the MCP client can attach.
set -euo pipefail

JAVA_BIN="${JAVA_HOME:-/opt/java/openjdk}/bin/java"
SERVER_JAR="${MINDUCTOR_SERVER_JAR:-/opt/mindustry/server-release.jar}"
MOD_JAR="${MINDUCTOR_MOD_JAR:-/opt/mindustry/minductor-mod.jar}"
SERVER_DIR="${MINDUCTOR_SERVER_DIR:-/server}"
STATE_DIR="${MINDUCTOR_STATE_DIR:-/state}"
MAP="${MINDUCTOR_MAP:-fortress}"
MODE="${MINDUCTOR_MODE:-sandbox}"

mkdir -p "$SERVER_DIR/config/mods" "$STATE_DIR"
cp -f "$MOD_JAR" "$SERVER_DIR/config/mods/minductor-mod.jar"

export MINDUCTOR_DISCOVERY="${MINDUCTOR_DISCOVERY:-$STATE_DIR/bridge.json}"
export MINDUCTOR_BIND="${MINDUCTOR_BIND:-0.0.0.0}"
export MINDUCTOR_ADVERTISE_HOST="${MINDUCTOR_ADVERTISE_HOST:-127.0.0.1}"
export MINDUCTOR_PORT="${MINDUCTOR_PORT:-47600}"

# The mod writes discovery with 0600 permissions; relax it so a host-mounted
# directory can be read by the host MCP client/daemon, and keep state dir traversable.
(
  while true; do
    chmod 0755 "$STATE_DIR" 2>/dev/null || true
    if [ -f "$MINDUCTOR_DISCOVERY" ]; then
      chmod 0644 "$MINDUCTOR_DISCOVERY" 2>/dev/null || true
    fi
    sleep 0.2
  done
) &
WATCHER_PID=$!

cleanup() {
  kill "$WATCHER_PID" 2>/dev/null || true
  if [ -n "${SERVER_PID:-}" ]; then
    kill -TERM "$SERVER_PID" 2>/dev/null || true
    wait "$SERVER_PID" 2>/dev/null || true
  fi
}
trap cleanup TERM INT

cd "$SERVER_DIR"
FIFO="/run/mindustry.stdin"
rm -f "$FIFO"
mkfifo "$FIFO"
exec 9<>"$FIFO"
"$JAVA_BIN" -jar "$SERVER_JAR" <&9 &
SERVER_PID=$!
printf 'host %s %s\n' "$MAP" "$MODE" >&9
exec 9>&-
wait "$SERVER_PID"
