#!/usr/bin/env bash
# Smoked test for MINDUCTOR_MOUNT_GAME_PORT=1: HTTP bridge and game protocol share one TCP port.
# Runs an isolated headless server in .minductor/mount-smoke and cleans up afterward.
set -euo pipefail

REPO_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
TEST_ROOT="${MINDUCTOR_MOUNT_SMOKE_DIR:-$REPO_DIR/.minductor/mount-smoke}"
GAME_PORT="${MINDUCTOR_MOUNT_SMOKE_GAME_PORT:-6572}"
DAEMON_PORT="${MINDUCTOR_MOUNT_SMOKE_DAEMON_PORT:-47634}"
TOOLCHAIN_HOME="${MINDUCTOR_TOOLCHAIN_HOME:-$HOME/.local/share/minductor}"

if [[ -x "$TOOLCHAIN_HOME/tools/jdk-17/bin/java" ]]; then
  JDK_HOME="$TOOLCHAIN_HOME/tools/jdk-17"
elif [[ -n "${MINDUCTOR_JAVA_HOME:-}" && -x "$MINDUCTOR_JAVA_HOME/bin/java" ]]; then
  JDK_HOME="$MINDUCTOR_JAVA_HOME"
elif [[ -n "${JAVA_HOME:-}" && -x "$JAVA_HOME/bin/java" ]]; then
  JDK_HOME="$JAVA_HOME"
else
  JDK_HOME="$TOOLCHAIN_HOME/tools/jdk-17"
fi
SERVER_JAR="${MINDUCTOR_SERVER_JAR:-$TOOLCHAIN_HOME/mindustry/v160.8/server-release.jar}"
if [[ ! -x "$JDK_HOME/bin/java" || ! -f "$SERVER_JAR" ]]; then
  echo "[mount-smoke] toolchain missing (JDK=$JDK_HOME server=$SERVER_JAR); run scripts/bootstrap.sh first" >&2
  exit 1
fi

log() { printf '[mount-smoke] %s\n' "$*"; }

rm -rf "$TEST_ROOT"
mkdir -p "$TEST_ROOT/home" "$TEST_ROOT/dev/run" "$TEST_ROOT/dev/logs" "$TEST_ROOT/artifacts"

export MINDUCTOR_HOME="$TEST_ROOT/home"
export MINDUCTOR_JAVA_HOME="$JDK_HOME"
export MINDUCTOR_SERVER_JAR="$SERVER_JAR"
export MINDUCTOR_MOD_JAR="$REPO_DIR/mod/build/minductor-mod.jar"
export MINDUCTOR_ENABLE_DEBUG=1
export MINDUCTOR_MOUNT_GAME_PORT=1
export MINDUCTOR_PORT=47632
export MINDUCTOR_GAME_PORT="$GAME_PORT"
export MINDUCTOR_DEV_DIR="$TEST_ROOT/dev"
export MINDUCTOR_DISCOVERY="$TEST_ROOT/dev/run/bridge.json"
export MINDUCTOR_DAEMON_DISCOVERY="$TEST_ROOT/dev/run/daemon.json"
export MINDUCTOR_DAEMON_LOG="$TEST_ROOT/dev/logs/daemon.log"
export MINDUCTOR_DAEMON_PORT="$DAEMON_PORT"
export MINDUCTOR_DAEMON_BIN="$REPO_DIR/target/debug/minductord"
export MINDUCTOR_BRIDGES="$MINDUCTOR_DISCOVERY"

cleanup() {
  set +e
  if [[ -x "$REPO_DIR/target/debug/minductor" ]]; then
    "$REPO_DIR/target/debug/minductor" down >/dev/null 2>&1 || true
  fi
  bash "$REPO_DIR/scripts/stop-server.sh" >/dev/null 2>&1 || true
  rm -rf "$TEST_ROOT"
}
trap cleanup EXIT

log "starting isolated headless server with MINDUCTOR_MOUNT_GAME_PORT=1 (game/http port=$GAME_PORT)"
bash "$REPO_DIR/scripts/start-server.sh" > "$TEST_ROOT/start.log" 2>&1 || {
  cat "$TEST_ROOT/start.log" >&2
  exit 1
}

log "checking discovery points at the game port and HTTP health responds there"
python3 - "$MINDUCTOR_DISCOVERY" "$GAME_PORT" <<'PY'
import json, socket, sys, time, urllib.request
disc_path, game_port = sys.argv[1], int(sys.argv[2])
disc = json.load(open(disc_path))
if int(disc.get("httpPort", -1)) != game_port:
    raise SystemExit(f"discovery httpPort={disc.get('httpPort')} expected {game_port}")
base = f"http://127.0.0.1:{game_port}"
req = urllib.request.Request(base + "/v1/health", headers={"Authorization": "Bearer " + disc["token"]})
health = json.loads(urllib.request.urlopen(req, timeout=5).read().decode())
if not health.get("ok"):
    raise SystemExit(f"health not ok: {health}")
# Game TCP path on the same port must still emit ArcNet's RegisterTCP frame.
s = socket.create_connection(("127.0.0.1", game_port), timeout=5)
s.settimeout(3)
data = s.recv(64)
s.close()
if len(data) < 4 or data[0] != 0 or data[2] != 0xFE:
    raise SystemExit(f"unexpected game TCP greeting: {data.hex()}")
print(f"HTTP health + game greeting ok on port {game_port}")
PY

log "starting isolated daemon against mounted HTTP port"
"$REPO_DIR/target/debug/minductor" status > "$TEST_ROOT/status.txt" 2>&1 || {
  cat "$TEST_ROOT/status.txt" >&2
  exit 1
}

python3 - "$MINDUCTOR_DAEMON_DISCOVERY" <<'PY'
import json, sys, urllib.request
disc = json.load(open(sys.argv[1]))
base = f"http://{disc['host']}:{disc['httpPort']}"
req = urllib.request.Request(
    base + "/v1/tools/call",
    data=json.dumps({"name": "game.get_state", "args": {}}).encode(),
    headers={"Authorization": "Bearer " + disc["token"], "Content-Type": "application/json"},
    method="POST",
)
res = json.loads(urllib.request.urlopen(req, timeout=10).read().decode())
if not res.get("ok") or not res.get("data", {}).get("inGame"):
    raise SystemExit(f"game.get_state through mounted port failed: {res}")
print("daemon game.get_state via mounted game port ok")
PY

log "mount-mode smoke passed"
