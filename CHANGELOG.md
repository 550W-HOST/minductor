# Changelog

All notable changes to Minductor are documented here. The project is pre-1.0; APIs may evolve.

## [Unreleased]

### Added
- **MCP Streamable HTTP transport**: `minductor mcp --http --bind --port --token` / `minductor-mcp --http ...` while keeping stdio compatible. Implements POST `/mcp` (JSON or SSE negotiated), GET `/mcp` (bounded SSE keepalive), DELETE `/mcp` session termination, `Mcp-Session-Id` lifecycle (400 missing/404 unknown), optional Bearer auth (`--token` / `MINDUCTOR_MCP_TOKEN`, loopback-only without token), and `GET /health`; all tools/resources/prompts and profile filters shared with stdio. Unit tests + e2e coverage on isolated port 47640.
- **Possession**: `action.possess {unitId}` and `action.release`; validates `rules.possessionAllowed`, team, self, player control and `playerControllable`, parks/restores home assistant body + controllers, cancels active ops, reports controller/target/home ids; `rules` snapshot exposes `possessionAllowed`, `unit` snapshots expose `controller`.
- **Logic processor links**: `logic.get_links {id}` and `logic.set_links {id, links}` (mod GET/POST `/v1/logic/processors/{id}/links`, client methods), validating target buildings/range/duplicate names, rebuilding `linkMap` and executor links; `logic.get_processor` also includes `linkMap`.
- **Game actions / queries**
  - `action.repair`: assistant moves into range and repairs damaged same-team buildings using the game's native `Building.heal()` rate; op reports healed/health/progress; supports timeout/cancel.
  - `action.research`: validates tech-tree prerequisite and research cost, deducts core items in campaign (waived in sandbox/infinite resources), unlocks content, records `rules.researched`, and emits `tech.researched`; `content.tech_tree` nodes now expose `researched` and `alwaysUnlocked`.
  - `action.set_factory_plan`: configure `UnitFactory`/`UnitAssembler` plan by index/tier/unit name; Reconstructor returns a clear `not_plan_configurable` explanation. `entity.get_building` now includes rotation, dead, configurable, potential/optional efficiency, status, category, power status/links, and `factory` state (plans/currentPlan/currentTier/progress/unit).
  - Debug (requires `MINDUCTOR_ENABLE_DEBUG=1`): `debug.damage_building`, `debug.set_health`.
- **Daemon event hub**
  - Single upstream mod stream feeds an in-memory ring buffer (4096 events) with multi-subscriber fan-out for `/v1/events`, `/v1/stream` and `events.watch`.
  - Per-subscriber cursors, `types` filtering, heartbeats, long-poll, replay, `stream.gap` on buffer overflow or session change, sessionId tagging, exponential reconnect backoff.
  - `/v1/health` reports hub status (`sessionId/latestSeq/oldestSeq/buffered/upstreamConnected/upstreamError`).
- **Desktop real frame capture**
  - mod `GET /v1/frame?format=png|jpeg|rgba&width=&height=` using libGDX `ScreenUtils`/`Pixmap` + `PixmapIO`/ImageIO; headless still returns 501 `unsupported`.
  - daemon `view.get_frame` returns `ToolResult.image` for PNG/JPEG or raw RGBA data; Rust unit tests cover frame response parsing.
- **Engineering**
  - `.github/workflows/ci.yml` (Temurin 17 + Rust fmt/clippy/test + Mindustry v160.8 server jar sha256 + isolated integration + artifact upload).
  - `just fmt`, `just clippy`, `just ci`; integration script supports `JAVA_HOME` (CI) and local `tools/jdk-17` layouts.
  - Integration suite expanded to 24 checks (repair/research/factory, possess/release, logic links, event hub multi-subscriber/heartbeat/filter, MCP stdio + Streamable HTTP, headless `view.get_frame` 501).

### Notes
- 56 daemon tools total.
- Desktop framebuffer capture is compile-verified and unit-tested on the daemon parsing side, but not exercised on a machine with DISPLAY/GL in this batch.
- MCP Streamable HTTP implements the core request/SSE/session/auth flow; server-initiated MCP notifications over GET SSE are keepalive-only in this batch.

## [0.1.0] - 2026-12-22 (MVP series)

### Added
- Java 17 Mindustry mod bridge: loopback HTTP API + NDJSON event stream + discovery, game-thread dispatcher, op model, queries/content/actions/events.
- Rust daemon: canonical tool registry, search scoring, profiles/include/exclude filtering, tool dispatch, schematic/PNG/SVG/ASCII rendering, `/v1/events` & `/v1/stream`.
- Rust client (`ModClient`, `DaemonClient`, `ensure_daemon`), CLI (`daemon/status/doctor/api/state/view/mcp/up/down/tui`), MCP stdio server (search/hybrid/direct modes, resources/prompts).
- TUI debug console (ratatui/crossterm, map/inspector/actions/events/tools/help, keyboard + mouse, rendering save).
- Extended tools: military, logic/mlog/memory, schematic, tech tree/waves/rules, debug, TUI; scripts bootstrap/start/stop/smoke/integration/install; docs README/DESIGN/DEVELOPMENT.
