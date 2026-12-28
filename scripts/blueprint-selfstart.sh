#!/usr/bin/env bash
# Run the real headless simulation check for blueprints/impact-reactor-selfstart.msch
# on an isolated sandbox server + daemon (does not touch the shared dev server).
set -euo pipefail

REPO_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
TOOLCHAIN_HOME="${MINDUCTOR_TOOLCHAIN_HOME:-$HOME/.local/share/minductor}"
SIM_ROOT="${MINDUCTOR_BLUEPRINT_SIM_DIR:-$REPO_DIR/.minductor/blueprint-sim-isolated}"

if [[ -x "$TOOLCHAIN_HOME/tools/jdk-17/bin/java" ]]; then
  JDK_HOME="$TOOLCHAIN_HOME/tools/jdk-17"
elif [[ -n "${MINDUCTOR_JAVA_HOME:-}" && -x "$MINDUCTOR_JAVA_HOME/bin/java" ]]; then
  JDK_HOME="$MINDUCTOR_JAVA_HOME"
elif [[ -n "${JAVA_HOME:-}" && -x "$JAVA_HOME/bin/java" ]]; then
  JDK_HOME="$JAVA_HOME"
else
  JDK_HOME="$TOOLCHAIN_HOME/tools/jdk-17"
fi
SERVER_JAR="${MINDUCTOR_SERVER_JAR:-$TOOLCHAIN_HOME/mindustry/v160.9/server-release.jar}"
if [[ ! -x "$JDK_HOME/bin/java" || ! -f "$SERVER_JAR" ]]; then
  echo "[blueprint-sim] toolchain missing (JDK=$JDK_HOME server=$SERVER_JAR); run scripts/bootstrap.sh first" >&2
  exit 1
fi

rm -rf "$SIM_ROOT"
mkdir -p "$SIM_ROOT/home" "$SIM_ROOT/dev/run" "$SIM_ROOT/dev/logs"

export MINDUCTOR_HOME="$SIM_ROOT/home"
export MINDUCTOR_JAVA_HOME="$JDK_HOME"
export MINDUCTOR_SERVER_JAR="$SERVER_JAR"
export MINDUCTOR_MOD_JAR="$REPO_DIR/mod/build/minductor-mod.jar"
export MINDUCTOR_ENABLE_DEBUG=1
export MINDUCTOR_MAP="${MINDUCTOR_BLUEPRINT_MAP:-fortress}"
export MINDUCTOR_MODE=sandbox
export MINDUCTOR_PORT="${MINDUCTOR_BLUEPRINT_PORT:-47670}"
export MINDUCTOR_GAME_PORT="${MINDUCTOR_BLUEPRINT_GAME_PORT:-6581}"
export MINDUCTOR_DEV_DIR="$SIM_ROOT/dev"
export MINDUCTOR_DISCOVERY="$SIM_ROOT/dev/run/bridge.json"
export MINDUCTOR_BRIDGE_DISCOVERY="$MINDUCTOR_DISCOVERY"
export MINDUCTOR_DAEMON_DISCOVERY="$SIM_ROOT/dev/run/daemon.json"
export MINDUCTOR_DAEMON_LOG="$SIM_ROOT/dev/logs/daemon.log"
export MINDUCTOR_DAEMON_PORT="${MINDUCTOR_BLUEPRINT_DAEMON_PORT:-47671}"
export MINDUCTOR_DAEMON_BIN="$REPO_DIR/target/debug/minductord"
export MINDUCTOR_DAEMON_READ_ONLY=0

cleanup() {
  set +e
  "$REPO_DIR/target/debug/minductor" down >/dev/null 2>&1 || true
  bash "$REPO_DIR/scripts/stop-server.sh" >/dev/null 2>&1 || true
}
trap cleanup EXIT

echo "[blueprint-sim] building mod jar"
MINDUCTOR_JAVA_HOME="$JDK_HOME" MINDUCTOR_SERVER_JAR="$SERVER_JAR" bash "$REPO_DIR/mod/build.sh" >/dev/null
echo "[blueprint-sim] starting isolated headless server (http=${MINDUCTOR_PORT}, game=${MINDUCTOR_GAME_PORT})"
bash "$REPO_DIR/scripts/start-server.sh"
"$REPO_DIR/target/debug/minductor" status > "$SIM_ROOT/status.txt"
echo "[blueprint-sim] running real headless simulation"
python3 "$REPO_DIR/scripts/blueprint-selfstart.py"
