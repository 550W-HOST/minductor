#!/usr/bin/env bash
set -euo pipefail

MOD_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
JDK_HOME="${MINDUCTOR_JAVA_HOME:-${JAVA_HOME:-$HOME/.local/share/minductor/tools/jdk-17}}"
SERVER_JAR="${MINDUCTOR_SERVER_JAR:-$HOME/.local/share/minductor/mindustry/v160.9/server-release.jar}"
OUT="$MOD_DIR/build"
CLASSES="$OUT/classes"

if [[ ! -x "$JDK_HOME/bin/javac" ]]; then
  echo "javac not found at $JDK_HOME/bin/javac; run scripts/bootstrap.sh first" >&2
  exit 1
fi
if [[ ! -f "$SERVER_JAR" ]]; then
  echo "server-release.jar not found at $SERVER_JAR; run scripts/bootstrap.sh first" >&2
  exit 1
fi

rm -rf "$CLASSES"
mkdir -p "$CLASSES"
find "$MOD_DIR/src" -name '*.java' -print0 | xargs -0 \
  "$JDK_HOME/bin/javac" --release 17 -Xlint:deprecation -cp "$SERVER_JAR" -d "$CLASSES"
cp "$MOD_DIR/mod.json" "$CLASSES/mod.json"
mkdir -p "$CLASSES/META-INF"
cp "$MOD_DIR/LICENSE" "$CLASSES/META-INF/LICENSE"
"$JDK_HOME/bin/jar" --create --file "$OUT/minductor-mod.jar" -C "$CLASSES" .
echo "built $OUT/minductor-mod.jar"
