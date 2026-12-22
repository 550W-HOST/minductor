#!/usr/bin/env bash
# Install the locally packed npm tarballs into an isolated prefix and smoke-test the launcher.
set -euo pipefail

REPO_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
OUT_DIR="${MINDUCTOR_NPM_OUT_DIR:-$REPO_DIR/.minductor/artifacts/npm}"
SMOKE_DIR="$REPO_DIR/.minductor/tmp/npm-smoke"
HOST="$(node -p 'process.platform + "-" + process.arch')"
VERSION="$(node -p "require('$REPO_DIR/npm/minductor-mcp/package.json').version")"

log() { printf '[npm-smoke] %s\n' "$*"; }

MAIN_NAME="$(node -p "require('$REPO_DIR/npm/minductor-mcp/package.json').name")"
MAIN_SLUG="${MAIN_NAME#@}"
MAIN_SLUG="${MAIN_SLUG//\//-}"
MAIN_TGZ="$OUT_DIR/$MAIN_SLUG-$VERSION.tgz"
PLATFORM_TGZ="$OUT_DIR/$MAIN_SLUG-$HOST-$VERSION.tgz"
[[ -f "$MAIN_TGZ" ]] || { echo "[npm-smoke] missing $MAIN_TGZ (run scripts/npm-pack.sh first)" >&2; exit 1; }
[[ -f "$PLATFORM_TGZ" ]] || { echo "[npm-smoke] missing $PLATFORM_TGZ (run scripts/npm-pack.sh first)" >&2; exit 1; }

rm -rf "$SMOKE_DIR"
mkdir -p "$SMOKE_DIR"
log "installing tarballs into $SMOKE_DIR"
npm install --prefix "$SMOKE_DIR" --no-audit --no-fund --loglevel=error --omit=optional "$PLATFORM_TGZ"
npm install --prefix "$SMOKE_DIR" --no-audit --no-fund --loglevel=error --omit=optional "$MAIN_TGZ"

LAUNCHER="$SMOKE_DIR/node_modules/$MAIN_NAME/bin/minductor-mcp.js"
[[ -f "$LAUNCHER" ]] || { echo "[npm-smoke] launcher missing at $LAUNCHER" >&2; exit 1; }

log "launcher --help"
HELP_OUT="$SMOKE_DIR/help.txt"
node "$LAUNCHER" --help > "$HELP_OUT"
grep -q -- '--profile' "$HELP_OUT"
grep -q -- '--http' "$HELP_OUT"

log "launcher --print-mod-jar"
JAR_PATH="$(node "$LAUNCHER" --print-mod-jar)"
[[ -f "$JAR_PATH" ]] || { echo "[npm-smoke] mod jar not found: $JAR_PATH" >&2; exit 1; }

log "launcher --print-platform"
PLATFORM_OUT="$(node "$LAUNCHER" --print-platform)"
[[ "$PLATFORM_OUT" == "$HOST" ]] || { echo "[npm-smoke] platform mismatch: $PLATFORM_OUT != $HOST" >&2; exit 1; }

rm -rf "$SMOKE_DIR"
log "smoke passed (help + bundled mod jar + platform resolution)"
