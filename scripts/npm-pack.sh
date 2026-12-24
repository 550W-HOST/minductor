#!/usr/bin/env bash
# Build (if needed) and pack the npm MCP packages for the current host.
# Artifacts go to $MINDUCTOR_NPM_OUT_DIR (default .minductor/artifacts/npm).
set -euo pipefail

REPO_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
OUT_DIR="${MINDUCTOR_NPM_OUT_DIR:-$REPO_DIR/.minductor/artifacts/npm}"
MOD_JAR="${MINDUCTOR_MOD_JAR:-$REPO_DIR/mod/build/minductor-mod.jar}"
HOST="$(node -p 'process.platform + "-" + process.arch')"

log() { printf '[npm-pack] %s\n' "$*"; }

if [[ ! -f "$MOD_JAR" ]]; then
  log "mod jar missing; building mod jar"
  bash "$REPO_DIR/mod/build.sh"
fi
case "$HOST" in
  linux-x64|linux-arm64|darwin-x64|darwin-arm64|win32-x64) ;;
  *) echo "[npm-pack] unsupported host platform: $HOST" >&2; exit 1 ;;
esac

log "building release binaries for $HOST"
cargo build --release --manifest-path "$REPO_DIR/Cargo.toml" -p minductor-mcp -p minductor-daemon -p minductor-cli

rm -rf "$OUT_DIR"
mkdir -p "$OUT_DIR"
PLATFORM_DIR="$REPO_DIR/.minductor/tmp/npm-platform-package-$HOST"
node "$REPO_DIR/npm/scripts/make-platform-package.mjs" \
  --platform "$HOST" \
  --bin-dir "$REPO_DIR/target/release" \
  --mod-jar "$MOD_JAR" \
  --out-dir "$PLATFORM_DIR"

VERSION="$(node -p "require('$REPO_DIR/npm/minductor-mcp/package.json').version")"
log "packing @puqing-works/minductor-mcp@$VERSION and platform package $HOST"
npm pack "$REPO_DIR/npm/minductor-mcp" --pack-destination "$OUT_DIR" --silent
npm pack "$PLATFORM_DIR" --pack-destination "$OUT_DIR" --silent
rm -rf "$PLATFORM_DIR"

log "packed artifacts in $OUT_DIR:"
ls -1 "$OUT_DIR"
