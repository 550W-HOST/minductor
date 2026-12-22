#!/usr/bin/env bash
# Build release binaries and install them into ~/.local/bin (or $MINDUCTOR_INSTALL_DIR).
set -euo pipefail

REPO_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
INSTALL_DIR="${MINDUCTOR_INSTALL_DIR:-$HOME/.local/bin}"
MINDUCTOR_HOME="${MINDUCTOR_HOME:-$HOME/.local/share/minductor}"

log() { printf '[install] %s\n' "$*"; }

MOD_JAR="${MINDUCTOR_MOD_JAR:-$REPO_DIR/mod/build/minductor-mod.jar}"
if [[ ! -f "$MOD_JAR" ]]; then
  log "mod jar missing; running bootstrap"
  bash "$REPO_DIR/scripts/bootstrap.sh"
fi

log "building release binaries"
cargo build --release --workspace --manifest-path "$REPO_DIR/Cargo.toml"

mkdir -p "$INSTALL_DIR" "$MINDUCTOR_HOME/mods"
for bin in minductor minductord minductor-mcp; do
  install -m 0755 "$REPO_DIR/target/release/$bin" "$INSTALL_DIR/$bin"
  log "installed $INSTALL_DIR/$bin"
done
install -m 0644 "$MOD_JAR" "$MINDUCTOR_HOME/mods/minductor-mod.jar"
log "copied mod jar to $MINDUCTOR_HOME/mods/minductor-mod.jar"

case ":$PATH:" in
  *":$INSTALL_DIR:"*) ;;
  *) log "NOTE: add $INSTALL_DIR to PATH to run 'minductor' directly" ;;
esac
log "done. Tools: minductor, minductord, minductor-mcp; mod jar: $MINDUCTOR_HOME/mods/minductor-mod.jar"
