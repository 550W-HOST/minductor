# Remote servers, security and single-port mode

## SSH tunnel (recommended)

Keep the mod bound to `127.0.0.1:47600` on the remote server and copy its discovery file locally:

```bash
ssh user@host 'cat ~/.local/state/minductor/bridge.json' \
  > ~/.local/state/minductor/bridge.json

ssh -L 47600:127.0.0.1:47600 user@host
```

The mod writes discovery under `$XDG_RUNTIME_DIR/minductor/bridge.json`, `$XDG_STATE_HOME/minductor/bridge.json`, or `~/.local/state/minductor/bridge.json`. Set `MINDUCTOR_DISCOVERY=/path/to/bridge.json` on the server if it runs as another user. Clients check the runtime path first and fall back to `~/.local/state/minductor/bridge.json` when the runtime file does not exist.

## Exposing the control port

Only expose the bridge port behind a firewall and token. Prefer loopback + tunnel; if the bridge must bind externally, set:

```bash
MINDUCTOR_BIND=0.0.0.0
MINDUCTOR_PORT=47600
# discovery host written to bridge.json (use an address clients can reach)
MINDUCTOR_ADVERTISE_HOST=127.0.0.1
```

The token in `bridge.json` is a full-access credential for the bridge; rotate it with `MINDUCTOR_TOKEN` and restart the server.

## Single-port mode (experimental)

Some hosting panels expose only the game port. Start the server with:

```bash
MINDUCTOR_MOUNT_GAME_PORT=1
```

The game still binds the public TCP+UDP port directly. `MuxServer` inspects TCP accept connections, proxies HTTP method requests to the loopback HTTP bridge, and hands all other connections untouched to ArcNet's `acceptOperation`, preserving the real client IP and native UDP. Discovery points `httpPort` at the game port.

Limitations:

- Each new TCP connection waits up to ~200ms to classify HTTP vs game traffic (HTTP is classified immediately when request bytes arrive).
- Uses reflection against Mindustry v160.9 internals (`ArcNetProvider.server`, `arc.net.Server` fields/methods); a game update may require revalidation.
- A client that sends non-HTTP binary bytes before the game handshake is closed.
- HTTP still uses the discovery token.

## Daemon security

- Read-only: `--read-only` / `MINDUCTOR_DAEMON_READ_ONLY=1`; write/admin tools return `403 read_only`.
- Rate limit: `--rate-limit 10/1` / `MINDUCTOR_DAEMON_RATE_LIMIT=10/1` (`429` + `Retry-After`).
- Scoped tokens: `MINDUCTOR_DAEMON_TOKENS` / `MINDUCTOR_DAEMON_TOKENS_FILE` JSON array of `{token, profile?, include?, exclude?, readOnly?, rateLimit?, sessions?}`; the discovery master token remains full-access.
- Multiple bridges: `MINDUCTOR_BRIDGES` / `MINDUCTOR_BRIDGES_DIR` with hot reload (`MINDUCTOR_BRIDGE_REFRESH_MS`), `GET /v1/sessions`, `minductor sessions`, `--session`.

## Docker sandbox discovery

The included `docker-compose.yml` mounts `${HOME}/.local/state/minductor` into the container at `/state` and writes `bridge.json` there (with host-readable permissions), sets `MINDUCTOR_BIND=0.0.0.0` and `MINDUCTOR_ADVERTISE_HOST=127.0.0.1`, and maps `127.0.0.1:47600:47600`. Because clients fall back to `~/.local/state/minductor/bridge.json`, host `npx @puqing-works/minductor-mcp` works without extra env vars. Override the host state path with `MINDUCTOR_SANDBOX_STATE=/some/dir` if desired, and set `MINDUCTOR_DISCOVERY=/some/dir/bridge.json` in your environment accordingly.
