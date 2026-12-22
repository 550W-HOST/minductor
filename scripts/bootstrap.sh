#!/usr/bin/env bash
set -euo pipefail

REPO_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
MINDUCTOR_HOME="${MINDUCTOR_HOME:-$HOME/.local/share/minductor}"
JDK_HOME="$MINDUCTOR_HOME/tools/jdk-17"
SERVER_JAR="$MINDUCTOR_HOME/mindustry/v160.9/server-release.jar"
SERVER_SHA256="426719062d280a3c5cef02a203ea37d708b829873ea8055877932e10a651839d"
ADOPTIUM_URL="https://api.adoptium.net/v3/binary/latest/17/ga/linux/x64/jdk/hotspot/normal/eclipse"
GH_PROXY_URL="https://gh-proxy.com/https://github.com/Anuken/Mindustry/releases/download/v160.9/server-release.jar"
DIRECT_URL="https://github.com/Anuken/Mindustry/releases/download/v160.9/server-release.jar"

log() { printf '[bootstrap] %s\n' "$*"; }
fail() { printf '[bootstrap] ERROR: %s\n' "$*" >&2; exit 1; }

TMP_DIR="$MINDUCTOR_HOME/tmp"
mkdir -p "$MINDUCTOR_HOME/tools" "$(dirname "$SERVER_JAR")" "$TMP_DIR"

if [[ ! -x "$JDK_HOME/bin/javac" ]]; then
  log "JDK 17 missing at $JDK_HOME; downloading Adoptium JDK 17..."
  tmp_tar="$(mktemp "$TMP_DIR/jdk.XXXXXX.tar.gz")"
  trap 'rm -f "$tmp_tar"' EXIT
  curl -fL --retry 3 --connect-timeout 15 -o "$tmp_tar" "$ADOPTIUM_URL" \
    || fail "failed to download JDK from $ADOPTIUM_URL"
  rm -rf "$JDK_HOME"
  mkdir -p "$JDK_HOME"
  tar -xzf "$tmp_tar" --strip-components=1 -C "$JDK_HOME" \
    || fail "failed to extract JDK archive"
  rm -f "$tmp_tar"
  trap - EXIT
  [[ -x "$JDK_HOME/bin/javac" ]] || fail "JDK extraction did not produce $JDK_HOME/bin/javac"
  log "JDK 17 installed at $JDK_HOME"
else
  log "JDK 17 already present at $JDK_HOME"
fi

verify_server_jar() {
  [[ -f "$SERVER_JAR" ]] || return 1
  local actual
  actual="$(sha256sum "$SERVER_JAR" | awk '{print $1}')"
  [[ "$actual" == "$SERVER_SHA256" ]]
}

if verify_server_jar; then
  log "Mindustry server jar v160.9 already present (sha256 ok)"
else
  if [[ -f "$SERVER_JAR" ]]; then
    log "existing server jar has wrong checksum; re-downloading"
    rm -f "$SERVER_JAR"
  else
    log "Mindustry server jar v160.9 missing; downloading..."
  fi
  tmp_jar="$(mktemp "$TMP_DIR/server-release.XXXXXX.jar")"
  trap 'rm -f "$tmp_jar"' EXIT
  downloaded=0
  for url in "$GH_PROXY_URL" "$DIRECT_URL"; do
    log "trying $url"
    if curl -fL --retry 2 --connect-timeout 15 -o "$tmp_jar" "$url"; then
      downloaded=1
      break
    fi
    log "download failed from $url"
  done
  [[ "$downloaded" == "1" ]] || fail "failed to download Mindustry server jar"
  actual="$(sha256sum "$tmp_jar" | awk '{print $1}')"
  [[ "$actual" == "$SERVER_SHA256" ]] || fail "server jar sha256 mismatch: got $actual expected $SERVER_SHA256"
  mv -f "$tmp_jar" "$SERVER_JAR"
  trap - EXIT
  log "Mindustry server jar installed at $SERVER_JAR"
fi

export MINDUCTOR_JAVA_HOME="$JDK_HOME"
export MINDUCTOR_SERVER_JAR="$SERVER_JAR"
log "building mod jar with mod/build.sh..."
bash "$REPO_DIR/mod/build.sh"
log "bootstrap complete"
