# Minductor

**Let AI agents play Mindustry.**

Minductor is a control plane for Mindustry. It runs a small mod inside your Mindustry server and exposes the map, units, buildings, factories, Logic, schematics and more over MCP (Model Context Protocol), so AI clients like Claude, Cursor, or Codex can inspect and operate the game.

With Minductor, you can ask your AI agent to:

- Inspect the map, core position, resources, buildings, units, rules and tech tree
- Move, mine, build, deconstruct, repair, research and configure buildings with the assistant unit
- Manage factory plans (UnitFactory / UnitAssembler) and Payloads (pick up / drop units or buildings)
- Command friendly units to attack, follow or change stance
- Read and write mlog processors and memory cells/banks, and manage processor links
- Create, parse, export, rotate, diff and place `.msch` schematics
- Render the map as PNG / SVG / ASCII and subscribe to game events
- Watch and debug everything from a terminal TUI

> This README is for **users**. Architecture, protocol details and development workflow live in [DESIGN.md](DESIGN.md) and [docs/DEVELOPMENT.md](docs/DEVELOPMENT.md).

## Requirements

- Mindustry **v160.9** server (headless, Java 17; desktop Mindustry can load the same mod)
- An MCP-capable AI client
- Node.js **18+** (recommended for running the MCP server through `npx`; no Rust build needed)

To build or run Minductor from source, see “Run from source” at the bottom.

## Step 1: Install the mod on your Mindustry server

Get the mod jar (same jar for every platform):

```bash
npx -y @puqing-works/minductor-mcp --print-mod-jar
```

Copy the printed `minductor-mod.jar` into your Mindustry server's `mods/` or `config/mods/` directory and restart the server. You should see:

```text
[minductor] mod ready (v0.1.0), session=...
```

By default the mod opens a loopback control port on `127.0.0.1:47600` inside the server. If the game server and the MCP server/daemon run on the same machine, no extra port configuration is needed.

> To update the mod, replace `mods/minductor-mod.jar` and restart the server.

## Step 2: Configure your MCP client

Add this to your MCP client configuration (recommended: run via `npx`, no separate install):

```json
{
  "mcpServers": {
    "minductor": {
      "command": "npx",
      "args": ["-y", "@puqing-works/minductor-mcp", "--profile", "builder", "--mode", "hybrid"]
    }
  }
}
```

Or install it globally:

```bash
npm install -g @puqing-works/minductor-mcp
minductor-mcp --profile builder --mode hybrid
```

On first launch, the MCP server automatically starts its bundled `minductord` daemon and finds the in-game mod through the discovery file.

### Choose a profile

A profile controls which tools the agent can see. Smaller profiles use less context.

| Profile | Best for |
| --- | --- |
| `core` | Read-only state, waves, rules and events |
| `builder` (default) | Building, mining, repairing, schematics and map rendering |
| `commander` | Adds military command tools |
| `logic` | mlog processors, links and memory |
| `vision` | Map observation and rendering only |
| `full` | Everything except debug/admin tools |
| `admin` | Full toolset plus debug/rule tools (requires debug enabled on the server) |

Useful options:

- `--mode search|hybrid|direct`: default `hybrid` (meta tools + common hot tools); `search` saves the most context; `direct` exposes every tool in the profile
- `--include` / `--exclude`: filter by category or tool name, e.g. `--include action,world` or `--exclude debug`
- `--read-only` / `--rate-limit 10/1`: disable write tools or limit request rate
- `--session <id>`: choose a session when multiple game servers are connected
- `--http --port 8765 --token <secret>`: use MCP Streamable HTTP instead of stdio

## Step 3: Start talking to your agent

Once configured, just ask in natural language, for example:

- “Show me the current map and core location, and render it as PNG.”
- “Build a sorter next to the core and configure it to sort lead.”
- “Check my dagger factory plan and tell me why it isn't producing.”
- “Repair all damaged buildings.”
- “Read the mlog code of logic processor #5 and optimize it.”
- “Command all units to attack, and set their stance to hold.”

The agent uses `api_search` to find tools, then `api_describe` / `api_invoke` to inspect and call them.

MCP also exposes context resources the agent can read directly:

| Resource | Contents |
| --- | --- |
| `minductor://guide` | Usage guide and recommended workflows |
| `minductor://tools` | Tool index allowed by the current profile |
| `minductor://state` | Live game state snapshot |
| `minductor://events` | Recent game events |

## Build a layout in one call

With the mod and MCP tools built from this revision, use `action.build_batch` to queue a layout within the assistant's build range. For example, these arguments queue eight conveyors followed by a sorter in one operation.

```json
{
  "blocks": [
    {"block": "conveyor", "x": 100, "y": 70, "count": 8, "dx": 1},
    {"block": "sorter", "x": 108, "y": 70, "config": "lead"}
  ]
}
```

Coordinates are world tile anchors. Each entry can specify `rotation` (0–3), a scalar `config`, and a run of `count` copies spaced by `dx` and `dy` tiles. The defaults are one copy, zero rotation and zero spacing. Runs expand to at most 256 blocks across the entire request.

The mod checks footprints, existing queue conflicts, placement, range, campaign unlocks and total material cost before adding any plans. It returns one `opId`. Track that ID with `action.get` or `events.watch`, then check the area and building configurations. Construction uses the normal game queue. Preflight does not reserve materials or guarantee completion. Cancellation, failure and timeout remove pending plans owned by the operation and leave existing work in place. The default timeout is 2400 ticks, with `timeoutTicks: 0` disabling it.

To design a blueprint without touching the map, call `schematic.create` with local tile anchors and the layout dimensions.

```json
{
  "name": "Lead line", "w": 9, "h": 1,
  "blocks": [
    {"block": "conveyor", "x": 0, "y": 0, "count": 8, "dx": 1},
    {"block": "sorter", "x": 8, "y": 0, "config": "lead"}
  ]
}
```

The result includes metadata and a base64 `.msch` for `schematic.info` or `schematic.place`. Dimensions are 1–128 tiles per axis, with up to 128 distinct block types. Creation checks layout geometry without checking live terrain, resources or unlocks. It does not write a file.

## Remote servers

For a remote game server, keep the mod on its default loopback binding (`127.0.0.1:47600`) and connect through an SSH tunnel:

```bash
# Copy the remote discovery file to the same path locally (or set MINDUCTOR_DISCOVERY)
ssh user@host 'cat ~/.local/state/minductor/bridge.json' \
  > ~/.local/state/minductor/bridge.json

# Forward local port 47600 to the remote control port
ssh -L 47600:127.0.0.1:47600 user@host
```

Then configure your MCP client as usual. If the server runs as a different user, the discovery file may be under `/root/.local/state/minductor/bridge.json` or `$XDG_RUNTIME_DIR/minductor/bridge.json`; you can also set `MINDUCTOR_DISCOVERY=/path/to/bridge.json` when starting the server.

### When only the game port can be exposed

Some hosting panels only expose one port. In that case, start the Mindustry server with:

```bash
MINDUCTOR_MOUNT_GAME_PORT=1
```

The public game port will then serve both the game protocol and the HTTP control bridge, and discovery automatically points `httpPort` at the game port. This mode is **experimental**:

- Each new TCP connection waits up to about 200 ms while Minductor classifies it as HTTP or game traffic
- Game connections keep their real client IP (the original socket is handed directly to the game server); UDP is unchanged and native
- It relies on reflection into Mindustry v160.9 internals and may need maintenance after game updates
- Prefer a dedicated control port or an SSH tunnel when possible

## CLI quick reference

If you installed the npm package globally or built the CLI from source:

```bash
minductor status                      # daemon and mod status
minductor state                       # current game state
minductor doctor                      # environment diagnostics
minductor api search "build"          # search tools
minductor api call world.get_tile --args '{"x":116,"y":73}'
minductor view render --format png --out map.png
minductor api watch                   # watch the event stream
minductor sessions                    # list connected game servers
minductor tui                         # terminal debug console
minductor down                        # stop the daemon
```

`minductor tui` shows a live map, entity details, events and a tool-call panel with keyboard and mouse support:

- Arrow keys / WASD move the cursor; `+/-` zoom
- `g` jumps to the assistant, `c` jumps to the core
- `:` opens the tool search/invoke panel, `s` exports the map, `?` shows help, `q` quits

## Security and debugging

- **Loopback by default.** Do not expose the control port to untrusted networks.
- **Read-only mode:** start the daemon with `--read-only` (or set `MINDUCTOR_DAEMON_READ_ONLY=1`) to reject write calls with `read_only`.
- **Rate limiting:** `--rate-limit 10/1` or `MINDUCTOR_DAEMON_RATE_LIMIT=10/1`.
- **Scoped tokens:** `MINDUCTOR_DAEMON_TOKENS` / `MINDUCTOR_DAEMON_TOKENS_FILE` let you create tokens with their own profile, session allow-list, read-only flag and rate limit. See [docs/DEVELOPMENT.md](docs/DEVELOPMENT.md) for the JSON format.
- **Debug tools** (`debug.give`, `debug.spawn_unit`, `debug.set_health`, `game.set_rules`, etc.) are disabled by default. Enable them only on test servers with `MINDUCTOR_ENABLE_DEBUG=1` and use `--profile admin`.

## What Minductor can do

| Category | Capabilities |
| --- | --- |
| State & map | Game state, tiles, areas, units, buildings, rules, waves, tech tree |
| Assistant actions | Move, build, deconstruct, mine, repair, research, withdraw/deposit, configure buildings |
| Factories & payloads | Set/clear factory plans, pick up/drop units or buildings, batch area repair/deconstruct |
| Military | Attack, follow, command units, change stance |
| Logic | Read/write/validate mlog, processor links, memory cells/banks |
| Schematics | Create, parse, export, rotate, diff and place `.msch` files |
| View | Render PNG / SVG / ASCII maps; desktop frame capture (headless returns 501) |
| Events | Poll or stream operation and game events |

Use `api_search` in your AI client or `minductor api search --help` to explore the full tool list (67 tools).

## FAQ

**The agent says it cannot find the mod / daemon cannot connect**

1. Check the server log for `[minductor] mod ready`
2. Make sure the MCP server/daemon and the game server are on the same machine; for remote servers check the SSH tunnel and discovery path
3. Run `minductor doctor` (when built from source) for diagnostics

**Port `47600` is already in use**

Set `MINDUCTOR_PORT=47601` when starting the game server. The mod writes the new port to the discovery file, and the daemon/MCP server pick it up on reconnect.

**The client is connected but the tool list is empty**

Check `--profile`, `--include` and `--exclude` in your MCP configuration, or try `--profile builder`.

**I run multiple Mindustry instances**

Give each instance a different `MINDUCTOR_PORT` and discovery path (`MINDUCTOR_DISCOVERY`), then use `minductor sessions` or `--session` to choose one.

## Run from source (developers)

To modify or build Minductor locally:

```bash
scripts/bootstrap.sh          # Prepare JDK 17, Mindustry server jar and mod jar
source scripts/dev-env.sh     # Use discovery/log paths under .minductor/
scripts/start-server.sh       # Start the modded headless server
cargo build --workspace
./target/debug/minductor doctor
scripts/stop-server.sh
```

Development workflow, tests, the complete environment variable reference, single-port implementation details and release instructions:

- [DESIGN.md](DESIGN.md) — Architecture, protocol and design decisions
- [docs/DEVELOPMENT.md](docs/DEVELOPMENT.md) — Development workflow, environment variables, tests, packaging
- [CHANGELOG.md](CHANGELOG.md) — Change history

Current status: 67 tools, headless path verified end-to-end against real Mindustry v160.9; real desktop frame capture has not been tested in a display environment; OAuth and dynamic tokens are not implemented; npm packages are published as `@puqing-works/minductor-mcp@160.9.2` (version tracks Mindustry).
