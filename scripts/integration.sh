#!/usr/bin/env bash
# Full end-to-end integration test on an isolated headless server + daemon.
# Everything lives under .minductor/integration/; the shared dev server is untouched.
set -euo pipefail

REPO_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
TOOLCHAIN_HOME="${MINDUCTOR_TOOLCHAIN_HOME:-$HOME/.local/share/minductor}"
INT_ROOT="${MINDUCTOR_INTEGRATION_DIR:-$REPO_DIR/.minductor/integration}"

# Local layout uses $TOOLCHAIN_HOME/tools/jdk-17; CI (setup-java) can provide
# JAVA_HOME instead. Both JDK layouts are supported.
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
if [[ ! -x "$JDK_HOME/bin/java" || ! -x "$JDK_HOME/bin/javac" || ! -f "$SERVER_JAR" ]]; then
  echo "[integration] toolchain missing (JDK=$JDK_HOME server=$SERVER_JAR); run scripts/bootstrap.sh first" >&2
  exit 1
fi

rm -rf "$INT_ROOT"
mkdir -p "$INT_ROOT/home" "$INT_ROOT/dev/run" "$INT_ROOT/dev/logs" "$INT_ROOT/artifacts"

export MINDUCTOR_HOME="$INT_ROOT/home"
export MINDUCTOR_JAVA_HOME="$JDK_HOME"
export MINDUCTOR_SERVER_JAR="$SERVER_JAR"
export MINDUCTOR_MOD_JAR="$REPO_DIR/mod/build/minductor-mod.jar"
export MINDUCTOR_ENABLE_DEBUG=1
export MINDUCTOR_PORT="${MINDUCTOR_INTEGRATION_PORT:-47630}"
export MINDUCTOR_GAME_PORT="${MINDUCTOR_INTEGRATION_GAME_PORT:-6568}"
export MINDUCTOR_DEV_DIR="$INT_ROOT/dev"
export MINDUCTOR_DISCOVERY="$INT_ROOT/dev/run/bridge.json"
export MINDUCTOR_DAEMON_DISCOVERY="$INT_ROOT/dev/run/daemon.json"
export MINDUCTOR_DAEMON_LOG="$INT_ROOT/dev/logs/daemon.log"
export MINDUCTOR_DAEMON_PORT="${MINDUCTOR_INTEGRATION_DAEMON_PORT:-47631}"
export MINDUCTOR_MCP_HTTP_PORT="${MINDUCTOR_INTEGRATION_MCP_PORT:-47640}"
export MINDUCTOR_MOCK_BRIDGE_DISCOVERY="$INT_ROOT/dev/run/mock-bridge.json"
export MINDUCTOR_MOCK_BRIDGE_PORT="${MINDUCTOR_INTEGRATION_MOCK_PORT:-47650}"
export MINDUCTOR_SECURITY_DAEMON_PORT="${MINDUCTOR_INTEGRATION_SECURITY_DAEMON_PORT:-47641}"
# Default daemon bridges: primary real bridge + a mock second bridge started by e2e.py.
export MINDUCTOR_BRIDGES="${MINDUCTOR_BRIDGES:-$MINDUCTOR_DISCOVERY,$MINDUCTOR_MOCK_BRIDGE_DISCOVERY}"
export MINDUCTOR_DAEMON_BIN="$REPO_DIR/target/debug/minductord"
export MINDUCTOR_REPO_DIR="$REPO_DIR"
export MINDUCTOR_INTEGRATION_ARTIFACTS="$INT_ROOT/artifacts"

log() { printf '[integration] %s\n' "$*"; }

cleanup() {
  set +e
  log "cleaning up isolated daemon and server"
  if [[ -x "$REPO_DIR/target/debug/minductor" ]]; then
    "$REPO_DIR/target/debug/minductor" down >/dev/null 2>&1 || true
  fi
  bash "$REPO_DIR/scripts/stop-server.sh" >/dev/null 2>&1 || true
}
trap cleanup EXIT

log "building mod jar"
MINDUCTOR_JAVA_HOME="$JDK_HOME" MINDUCTOR_SERVER_JAR="$SERVER_JAR" bash "$REPO_DIR/mod/build.sh" >/dev/null

log "building Rust workspace"
cargo build --workspace --manifest-path "$REPO_DIR/Cargo.toml"

log "starting isolated headless server (http=${MINDUCTOR_PORT}, game=${MINDUCTOR_GAME_PORT})"
bash "$REPO_DIR/scripts/start-server.sh"

log "starting isolated daemon (http=${MINDUCTOR_DAEMON_PORT})"
"$REPO_DIR/target/debug/minductor" status > "$INT_ROOT/artifacts/status.txt"

log "running e2e checks"
python3 "$REPO_DIR/scripts/e2e.py"

log "running single-port mount-mode smoke test"
bash "$REPO_DIR/scripts/mount-smoke.sh"

log "integration passed; artifacts kept at $INT_ROOT/artifacts"
