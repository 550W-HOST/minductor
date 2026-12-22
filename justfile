set shell := ["bash", "-euo", "pipefail", "-c"]

# Prepare local JDK 17, Mindustry server jar and mod jar (idempotent).
bootstrap:
    ./scripts/bootstrap.sh

# Build the Rust workspace.
build:
    cargo build --workspace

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

# Build release binaries and install them into ~/.local/bin (or MINDUCTOR_INSTALL_DIR).
install:
    ./scripts/install.sh

# Show the command to activate the development environment in this shell.
env:
    @echo 'source scripts/dev-env.sh'

# Remove project-local runtime state (does not touch toolchain cache or target/).
clean-dev:
    rm -rf .minductor
