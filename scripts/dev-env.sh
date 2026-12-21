#!/usr/bin/env bash
# Source this file to configure the project-local development environment:
#
#   source scripts/dev-env.sh
#
# All development runtime state lives under ./.minductor/ (gitignored); the
# toolchain/cache (JDK, Mindustry server jar) lives under $MINDUCTOR_HOME.

_dev_script="${BASH_SOURCE[0]:-$0}"
MINDUCTOR_REPO_DIR="$(cd "$(dirname "$_dev_script")/.." && pwd)"
export MINDUCTOR_REPO_DIR
export MINDUCTOR_HOME="${MINDUCTOR_HOME:-$HOME/.local/share/minductor}"
export MINDUCTOR_DEV_DIR="${MINDUCTOR_DEV_DIR:-$MINDUCTOR_REPO_DIR/.minductor}"
export MINDUCTOR_DEV_RUN="$MINDUCTOR_DEV_DIR/run"
export MINDUCTOR_DEV_LOGS="$MINDUCTOR_DEV_DIR/logs"
export MINDUCTOR_DEV_TMP="$MINDUCTOR_DEV_DIR/tmp"
export MINDUCTOR_DEV_ARTIFACTS="$MINDUCTOR_DEV_DIR/artifacts"
export MINDUCTOR_DISCOVERY="${MINDUCTOR_DISCOVERY:-$MINDUCTOR_DEV_RUN/bridge.json}"
export MINDUCTOR_DAEMON_DISCOVERY="${MINDUCTOR_DAEMON_DISCOVERY:-$MINDUCTOR_DEV_RUN/daemon.json}"
export MINDUCTOR_DAEMON_LOG="${MINDUCTOR_DAEMON_LOG:-$MINDUCTOR_DEV_LOGS/daemon.log}"
if [[ -x "$MINDUCTOR_REPO_DIR/target/debug/minductord" || -z "${MINDUCTOR_DAEMON_BIN:-}" ]]; then
  export MINDUCTOR_DAEMON_BIN="${MINDUCTOR_DAEMON_BIN:-$MINDUCTOR_REPO_DIR/target/debug/minductord}"
fi
mkdir -p "$MINDUCTOR_DEV_RUN" "$MINDUCTOR_DEV_LOGS" "$MINDUCTOR_DEV_TMP" "$MINDUCTOR_DEV_ARTIFACTS"
unset _dev_script
