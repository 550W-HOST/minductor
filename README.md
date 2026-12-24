<div align="center">

# Minductor

**A context-efficient MCP control plane that lets AI agents play, build, and program in Mindustry.**

[![npm](https://img.shields.io/npm/v/@puqing-works/minductor-mcp)](https://www.npmjs.com/package/@puqing-works/minductor-mcp)
[![Mindustry](https://img.shields.io/badge/Mindustry-v160.9-orange)](#requirements)
[![License](https://img.shields.io/badge/License-MIT%20%2F%20GPL--3.0-blue)](#-license)

[Quickstart (Docker)](#-60-second-quickstart) · [Capabilities](#-what-your-agent-can-do) · [Architecture](DESIGN.md) · [简体中文](README.zh-CN.md)

<img src="docs/assets/demo-hero.svg" alt="Minductor: AI agent building a production line in Mindustry via MCP" width="880" />

</div>

## Why Minductor?

Most game-agent bridges dump dozens of raw APIs into the LLM context and leave the model to click tile by tile. Minductor splits the work between a lightweight **Java server mod** and a **Rust daemon / MCP server / renderer**:

- **Context-efficient MCP (67 tools, zero prompt bloat):** Progressive tool discovery (`api_search` → `api_describe` → `api_invoke`) plus role-based `--profile` presets (`builder`, `commander`, `logic`, `vision`, ...).
- **Batch-first construction:** Queue up to 256 blocks in one call (`action.build_batch`) with run-length encoding (`count` / `dx` / `dy`), footprint/cost preflight checks, and async `opId` tracking.
- **Full Mindustry depth:** Beyond moving and mining — read/write/validate `mlog` processors, manipulate memory banks, create/parse/rotate/diff `.msch` schematics, and command military squads.
- **Built-in vision & TUI:** Render maps to **PNG / SVG / ASCII** for multimodal models, and watch live state, events, and tool calls in `minductor tui`.
- **Vanilla-client friendly:** The in-game assistant uses the vanilla Mega unit type, so unmodded players can join and watch the AI work.

## Requirements

- Mindustry **v160.9** server (headless, Java 17) — or use the Docker sandbox below
- Node.js **18+** for the npm MCP server / CLI (no Rust build required)
- An MCP-capable AI client (Claude Code, Claude Desktop, Cursor, Codex, etc.)

---

## ⚡ 60-Second Quickstart

### Option A: Zero-setup Sandbox (Recommended)

Spin up a pre-configured headless Mindustry `v160.9` server with `minductor-mod.jar` already installed (and port `6567` published so you can join with your own game client and watch the AI live):

```bash
git clone https://github.com/550W-HOST/minductor.git
cd minductor && docker compose up -d --build
```

The container auto-hosts `fortress` in `sandbox` mode, exposes the mod bridge on `127.0.0.1:47600`, and writes discovery to `~/.local/state/minductor/bridge.json` on the host (so the MCP client below needs no extra environment variables). Join `localhost:6567` from your Mindustry desktop client to spectate. Use `docker compose logs -f` to follow server logs and `docker compose down` to stop.

Then add Minductor to your MCP client (Claude Code, Cursor, Codex, etc.):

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

### Option B: Existing Mindustry Server

<details>
<summary>Install the mod manually on an existing v160.9 server (Java 17 + Node.js 18+)</summary>

1. Print the bundled mod path and copy `minductor-mod.jar` into your server's `mods/` (or `config/mods/`):

   ```bash
   npx -y @puqing-works/minductor-mcp --print-mod-jar
   ```

2. Restart the server and confirm `[minductor] mod ready` in the logs (it listens on `127.0.0.1:47600` by default).
3. Configure your MCP client with the JSON snippet above. For remote servers see [docs/REMOTE.md](docs/REMOTE.md).

</details>

### 💬 Try These Prompts First

| Scenario | Example prompt |
| --- | --- |
| Inspect & render | "Find our core, locate the nearest copper and lead patches, and render the area as PNG." |
| Batch build | "Build a conveyor line with a lead sorter next to the core and verify it's flowing." |
| Factory debugging | "Check why our dagger factory isn't producing and fix the bottleneck." |
| mlog programming | "Read processor #5, explain what it does, and optimize its power-throttling logic." |
| Schematics | "Create a compact 9×1 lead sorting schematic, export it as .msch, and place it south of the core." |

---

## 🛠 What Your Agent Can Do

| Domain | Highlights |
| --- | --- |
| World & state | Map tiles/areas, core resources, buildings, units, rules, waves, tech tree |
| Building & schematics | Move, mine, repair, research, `action.build_batch`, `.msch` create/parse/rotate/diff/place |
| Factories & payloads | UnitFactory/UnitAssembler plans, pick up / drop units & buildings, area repair/deconstruct |
| Military | Squad commands, attack/follow targets, unit stances |
| Logic (mlog) | Read/write/validate processor code, manage links, read/write memory cells & banks |
| Observation & debug | PNG / SVG / ASCII rendering, event streaming, interactive terminal `minductor tui` |

### Profiles & Context Modes

Pick a `--profile` to match your task (`builder` is the default) and tune tool exposure with `--mode search|hybrid|direct`:

| Profile | Focus |
| --- | --- |
| `core` / `vision` | Read-only state & events / map rendering only |
| `builder` (default) | Construction, mining, repairs, schematics, rendering |
| `commander` | `builder` + military unit control |
| `logic` | mlog processors, links, and memory cells |
| `full` / `admin` | All gameplay tools / adds debug & rule tools (`MINDUCTOR_ENABLE_DEBUG=1`) |

See [docs/TOOLS.md](docs/TOOLS.md) for the full tool list and `build_batch` / `schematic.create` examples.

---

## 🖥 CLI & Terminal TUI

Install globally (`npm i -g @puqing-works/minductor-mcp`) to inspect, render, or debug from the terminal:

```bash
minductor tui                                  # Interactive map, live events & tool console
minductor status                               # Daemon and mod status
minductor doctor                               # Environment & bridge diagnostics
minductor view render --format png --out map.png
minductor api search "schematic"               # Browse all 67 tools
minductor api call world.get_tile --args '{"x":116,"y":73}'
minductor sessions                             # List connected game servers
```

`minductor tui` supports keyboard and mouse: arrow keys/WASD move the cursor, `+/-` zoom, `g`/`c` jump to assistant/core, `:` opens the tool search/invoke panel, `s` exports the map, `?` shows help, `q` quits.

> `minductor doctor` reports local toolchain checks (`jdk17`, `server-jar`, `mod-jar`) separately from live `mod-health` / `daemon-health`. When using npm + Docker/remote servers, the toolchain checks are expected to fail unless you also built the source toolchain; see [docs/FAQ.md](docs/FAQ.md).

---

## 🔒 Security, Remote Servers & Advanced Usage

By default, the mod binds only to loopback (`127.0.0.1:47600`) and disables all `debug.*` tools. Supports `--read-only`, `--rate-limit 10/1`, and scoped multi-session tokens (`MINDUCTOR_DAEMON_TOKENS`).

- Remote servers & SSH tunneling → [docs/REMOTE.md](docs/REMOTE.md) (includes experimental `MINDUCTOR_MOUNT_GAME_PORT=1` single-port multiplexing)
- Batch building & `.msch` JSON examples → [docs/TOOLS.md](docs/TOOLS.md)
- Troubleshooting & FAQ → [docs/FAQ.md](docs/FAQ.md)
- Architecture, protocol & building from source → [DESIGN.md](DESIGN.md) · [docs/DEVELOPMENT.md](docs/DEVELOPMENT.md)
- Changelog → [CHANGELOG.md](CHANGELOG.md)

---

## 📄 License

Minductor uses a split license:

- **`mod/`** (Java Mindustry mod): **GPL-3.0** — it links against and reflects into GPL-3.0 Mindustry. See [mod/LICENSE](mod/LICENSE) / [LICENSE-GPL-3.0](LICENSE-GPL-3.0).
- **`crates/`, `npm/`, `docs/`, `scripts/`** (Rust daemon, CLI, MCP server, renderer and tooling): **MIT** — separate OS processes communicating over the documented loopback HTTP/JSON protocol. See [LICENSE-MIT](LICENSE-MIT).
- See [LICENSE](LICENSE) for the directory boundary and [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md). npm packages include both license texts and a source link alongside the bundled `minductor-mod.jar`.

Current status: 67 tools, headless path verified end-to-end against real Mindustry v160.9 (32 e2e checks + single-port smoke); desktop real frame capture not tested in a display environment; OAuth and dynamic scoped tokens are not implemented. npm packages: `@puqing-works/minductor-mcp@160.9.4`.
