set shell := ["bash", "-euo", "pipefail", "-c"]

# Prepare local JDK 17, Mindustry server jar and mod jar (idempotent).
bootstrap:
    ./scripts/bootstrap.sh

# Build the Rust workspace.
build:
    cargo build --workspace

# Check Rust formatting.
fmt:
    cargo fmt --all -- --check

# Run clippy with warnings denied.
clippy:
    cargo clippy --workspace --all-targets -- -D warnings

# Run workspace tests.
test:
    cargo test --workspace

# Start the modded headless Mindustry server (project-local discovery under .minductor/).
start:
    ./scripts/start-server.sh

# Stop the project-local headless server.
stop:
    ./scripts/stop-server.sh

# Run the end-to-end smoke test (against the shared dev server).
smoke:
    ./scripts/smoke.sh

# Run the full isolated end-to-end integration suite (starts its own server).
integration:
    ./scripts/integration.sh

# Smoke-test single-port mount mode (HTTP bridge + game protocol on one TCP port).
mount-smoke:
    ./scripts/mount-smoke.sh

# Run the real headless simulation for blueprints/impact-reactor-selfstart.msch.
blueprint-sim:
    ./scripts/blueprint-selfstart.sh

# Run the full CI gate locally (fmt, clippy, tests, isolated integration).
ci:
    cargo fmt --all -- --check
    cargo clippy --workspace --all-targets -- -D warnings
    cargo test --workspace
    ./scripts/integration.sh

# Build release binaries and install them into ~/.local/bin (or MINDUCTOR_INSTALL_DIR).
install:
    ./scripts/install.sh

# Build and pack the npm MCP packages for the current host into .minductor/artifacts/npm.
npm-pack:
    ./scripts/npm-pack.sh

# Configure npm trusted publishing (GitHub Actions OIDC) for already-published packages.
npm-trust:
    ./scripts/npm-trust.sh

# Install locally packed npm tarballs into an isolated prefix and smoke-test the launcher.
npm-smoke:
    ./scripts/npm-smoke.sh

# Show the command to activate the development environment in this shell.
env:
    @echo 'source scripts/dev-env.sh'

# Remove project-local runtime state (does not touch toolchain cache or target/).
clean-dev:
    rm -rf .minductor
