#!/usr/bin/env bash
# Configure npm trusted publishing (GitHub Actions OIDC) for all Minductor npm packages.
# Run AFTER the first publish exists. Requires npm >= 11.5.1 (Node 24+) and an interactive
# login with 2FA/OTP (npm rejects bypass-2FA granular tokens for the trust API):
#   npm login --registry https://registry.npmjs.org
#   node24/npm scripts/npm-trust.sh [--dry-run]
set -euo pipefail

REPO_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
REGISTRY="https://registry.npmjs.org"
REPO_SLUG="${MINDUCTOR_NPM_REPO:-550W-HOST/minductor}"
WORKFLOW_FILE="${MINDUCTOR_NPM_WORKFLOW:-release.yml}"
VERSION="$(node -p "require('$REPO_DIR/npm/minductor-mcp/package.json').version")"
DRY_RUN=()
if [[ "${1:-}" == "--dry-run" ]]; then DRY_RUN=(--dry-run); fi

log() { printf '[npm-trust] %s\n' "$*"; }

if ! npm trust --help >/dev/null 2>&1; then
  echo "[npm-trust] this npm version has no 'npm trust' command; use Node 24+ / npm >= 11.5.1" >&2
  exit 1
fi

PACKAGES=(
  "@puqing-works/minductor-mcp-linux-x64"
  "@puqing-works/minductor-mcp-linux-arm64"
  "@puqing-works/minductor-mcp-darwin-x64"
  "@puqing-works/minductor-mcp-darwin-arm64"
  "@puqing-works/minductor-mcp-win32-x64"
  "@puqing-works/minductor-mcp"
)

for pkg in "${PACKAGES[@]}"; do
  if ! npm view "${pkg}@${VERSION}" version --registry "$REGISTRY" >/dev/null 2>&1; then
    log "skip $pkg@$VERSION (not published yet)"
    continue
  fi
  log "configuring trusted publisher for $pkg (repo=$REPO_SLUG workflow=$WORKFLOW_FILE)"
  npm trust github "$pkg" \
    --file "$WORKFLOW_FILE" \
    --repo "$REPO_SLUG" \
    --allow-publish \
    -y \
    --registry "$REGISTRY" \
    "${DRY_RUN[@]}"
done
log "done; future releases can publish via GitHub Actions OIDC without NPM_TOKEN"
