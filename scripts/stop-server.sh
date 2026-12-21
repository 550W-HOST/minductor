#!/usr/bin/env bash
set -euo pipefail

REPO_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
source "$REPO_DIR/scripts/dev-env.sh"
if [[ -f "$MINDUCTOR_DEV_RUN/server.pid" ]]; then
  PID_FILE="$MINDUCTOR_DEV_RUN/server.pid"
else
  PID_FILE="$MINDUCTOR_HOME/runtime/server.pid"
fi

log() { printf '[stop-server] %s\n' "$*"; }

if [[ ! -f "$PID_FILE" ]]; then
  log "no pid file at $PID_FILE; nothing to do"
  exit 0
fi
pid="$(cat "$PID_FILE" 2>/dev/null || true)"
if [[ ! "$pid" =~ ^[0-9]+$ ]]; then
  log "invalid pid file; removing"
  rm -f "$PID_FILE"
  exit 0
fi
if ! kill -0 "$pid" 2>/dev/null; then
  log "process $pid is not running; removing stale pid file"
  rm -f "$PID_FILE"
  exit 0
fi

# Guard against stale pid reuse: only stop a Mindustry java process.
if [[ -r "/proc/$pid/cmdline" ]]; then
  if ! tr '\0' ' ' < "/proc/$pid/cmdline" | grep -Eq 'server-release\.jar|Mindustry|mindustry'; then
    log "pid $pid does not look like Mindustry (stale pid file); not killing"
    rm -f "$PID_FILE"
    exit 0
  fi
fi

pgid="$(ps -o pgid= -p "$pid" 2>/dev/null | tr -d ' ' || true)"
if [[ "$pgid" == "$pid" ]]; then
  log "sending TERM to process group -$pid"
  kill -TERM -- "-$pid" 2>/dev/null || true
else
  log "sending TERM to pid $pid"
  kill -TERM "$pid" 2>/dev/null || true
fi

for _ in $(seq 1 50); do
  if ! kill -0 "$pid" 2>/dev/null; then
    break
  fi
  sleep 0.2
done
if kill -0 "$pid" 2>/dev/null; then
  log "process $pid still alive; sending KILL"
  if [[ "$pgid" == "$pid" ]]; then
    kill -KILL -- "-$pid" 2>/dev/null || true
  fi
  kill -KILL "$pid" 2>/dev/null || true
fi
rm -f "$PID_FILE"
rm -f "$MINDUCTOR_DEV_RUN/server.stdin"
log "stopped server pid $pid"
