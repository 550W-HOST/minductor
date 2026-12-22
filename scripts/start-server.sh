#!/usr/bin/env bash
set -euo pipefail

REPO_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
source "$REPO_DIR/scripts/dev-env.sh"
RUNTIME="${MINDUCTOR_SERVER_RUNTIME:-$MINDUCTOR_HOME/runtime}"
JDK_HOME="${MINDUCTOR_JAVA_HOME:-${JAVA_HOME:-$MINDUCTOR_HOME/tools/jdk-17}}"
JAVA_BIN="$JDK_HOME/bin/java"
SERVER_JAR="${MINDUCTOR_SERVER_JAR:-$MINDUCTOR_HOME/mindustry/v160.9/server-release.jar}"
MOD_JAR="${MINDUCTOR_MOD_JAR:-$REPO_DIR/mod/build/minductor-mod.jar}"

MAP="${MINDUCTOR_MAP:-fortress}"
MODE="${MINDUCTOR_MODE:-sandbox}"
PORT="${MINDUCTOR_PORT:-47600}"
BIND="${MINDUCTOR_BIND:-127.0.0.1}"
GAME_PORT="${MINDUCTOR_GAME_PORT:-}"
DISCOVERY="${MINDUCTOR_DISCOVERY:-$MINDUCTOR_DEV_RUN/bridge.json}"

log() { printf '[start-server] %s\n' "$*"; }
fail() { printf '[start-server] ERROR: %s\n' "$*" >&2; exit 1; }

[[ -x "$JAVA_BIN" ]] || fail "java not found at $JAVA_BIN (run scripts/bootstrap.sh)"
[[ -f "$SERVER_JAR" ]] || fail "server jar not found at $SERVER_JAR (run scripts/bootstrap.sh)"

mkdir -p "$RUNTIME/config/mods" "$(dirname "$DISCOVERY")" "$MINDUCTOR_DEV_RUN" "$MINDUCTOR_DEV_LOGS"

if [[ ! -f "$MOD_JAR" ]]; then
  log "mod jar missing; building..."
  MINDUCTOR_JAVA_HOME="$JDK_HOME" MINDUCTOR_SERVER_JAR="$SERVER_JAR" bash "$REPO_DIR/mod/build.sh"
fi
cp -f "$MOD_JAR" "$RUNTIME/config/mods/minductor-mod.jar"

PID_FILE="$MINDUCTOR_DEV_RUN/server.pid"
if [[ -f "$PID_FILE" ]]; then
  old_pid="$(cat "$PID_FILE" 2>/dev/null || true)"
  if [[ "$old_pid" =~ ^[0-9]+$ ]] && kill -0 "$old_pid" 2>/dev/null; then
    log "server already running (pid $old_pid); not starting another"
    exit 0
  fi
  log "removing stale pid file"
  rm -f "$PID_FILE"
fi

LOG_FILE="$MINDUCTOR_DEV_LOGS/server.log"
log "starting Mindustry headless (map=$MAP mode=$MODE bind=$BIND port=$PORT${GAME_PORT:+ gamePort=$GAME_PORT})"
log "discovery=$DISCOVERY log=$LOG_FILE"
# Keep stdin open with an O_RDWR FIFO so the headless console does not see EOF.
# This avoids a lingering `sleep infinity` / pipe wrapper process.
FIFO="$MINDUCTOR_DEV_RUN/server.stdin"
rm -f "$FIFO"
mkfifo "$FIFO"
exec 9<>"$FIFO"
pushd "$RUNTIME" >/dev/null
env MINDUCTOR_DISCOVERY="$DISCOVERY" setsid "$JAVA_BIN" -jar "$SERVER_JAR" <&9 >>"$LOG_FILE" 2>&1 &
SERVER_PID=$!
popd >/dev/null
echo "$SERVER_PID" > "$PID_FILE"
exec 9>&-
if [[ -n "$GAME_PORT" ]]; then
  printf 'config port %s\nhost %s %s\n' "$GAME_PORT" "$MAP" "$MODE" > "$FIFO"
else
  printf 'host %s %s\n' "$MAP" "$MODE" > "$FIFO"
fi
log "launched pid $SERVER_PID"

deadline=$((SECONDS + 30))
while (( SECONDS < deadline )); do
  if ! kill -0 "$SERVER_PID" 2>/dev/null; then
    log "server process exited early; last log lines:"
    tail -n 40 "$LOG_FILE" >&2 || true
    rm -f "$PID_FILE"
    exit 1
  fi
  if [[ -f "$DISCOVERY" ]] && command -v python3 >/dev/null 2>&1; then
    info="$(python3 - "$DISCOVERY" "$SERVER_PID" <<'PY' 2>/dev/null || true
import json, sys
try:
    d = json.load(open(sys.argv[1]))
    if int(d.get('pid', -1)) == int(sys.argv[2]):
        print(d['host'], d['httpPort'], d['token'])
except Exception:
    pass
PY
)"
    if [[ -n "$info" ]]; then
      read -r dhost dport dtoken <<<"$info"
      probe_host="$dhost"
      [[ "$probe_host" == "0.0.0.0" || -z "$probe_host" ]] && probe_host="127.0.0.1"
      if curl -fsS --max-time 2 -H "Authorization: Bearer $dtoken" "http://$probe_host:$dport/v1/health" >/dev/null 2>&1; then
        log "server ready: discovery=$DISCOVERY pid=$SERVER_PID http=$probe_host:$dport"
        exit 0
      fi
    fi
  fi
  sleep 0.5
done

log "timed out after 30s waiting for bridge health; last log lines:"
tail -n 40 "$LOG_FILE" >&2 || true
exit 1
