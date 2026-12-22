# Changelog

All notable changes to Minductor are documented here. The project is pre-1.0; APIs may evolve.

## [Unreleased]

### Added
- **Payload actions**: assistant unit type now uses `PayloadUnit` constructor with `payloadCapacity=1024`, `pickupUnits=true`, `allowedInPayloads=true` (fixes lazy agent type creation after content load). New `action.pickup_payload` (unit or building with native `Payloadc.pickup`, capacity/team/AI/allowedInPayloads/canPickup validation, `cannot_pickup_self`, `cannot_pickup`, `no_payload_capability`) and `action.drop_payload` (bounds, `Build.validPlace`/rotation/no-overlap or `Unit.canPass`, precise native `dropLastPayload` positioning using `World.toTile` rounding, `invalid_drop`, `out_of_bounds`, `no_payload`); payloadBefore/payloadAfter payload state exposed in `game.get_state` assistant and payload actions; timeout/cancel supported; e2e covers unit+building pickup/drop roundtrip and error paths.
- **Batch action**: `action.deconstruct_area {x,y,w,h,allowPartial?,timeoutTicks?}` queues up to 64 building targets within 64x64/4096-tile area with per-target validation/results/skipped list, `invalid_target`, `area_too_large`, `out_of_bounds`, empty-area done, timeout/plan cleanup; daemon tool + e2e. Tools 63→64 (payload 62-63, batch 64).
- **Multi-bridge hot reload**: `BridgeRegistry` periodically scans explicit `MINDUCTOR_BRIDGES` files and `MINDUCTOR_BRIDGES_DIR` `*.json` (`MINDUCTOR_BRIDGE_REFRESH_MS`, default 1000ms); adds new sessions/hubs, removes missing ones (abort upstream + `EventHub::mark_removed` ends SSE), restarts upstream on discovery mtime changes with session-aware hub reset; `POST /v1/sessions/refresh` (master token only) and CLI `sessions --refresh`; `/v1/sessions` reports per-token filtered sessions. Unit tests + e2e mock add/remove/refresh.
- **Scoped token enhancements**: per-token `rateLimit` (`<requests>/<seconds>`) checked before global limiter (429 + Retry-After); optional `sessions` allow-list (sessionId/discovery stem/`*`) enforced on `/v1/sessions`, `/v1/tools/call`, `/v1/events`, `/v1/stream` (403 `session_not_allowed` before quota consumption); clearer profile/include/exclude denial messages; master token remains full-access and required for session refresh unless scoped.
- **action.clear_factory_queue**: clears UnitFactory currentPlan (`-1`) or UnitAssembler payload queue/progress, returns before/after + factory state, rejects Reconstructor (`not_supported`) and non-factories (`not_factory`), requires same team + interaction range; daemon tool + e2e. Tools 60→61.
- **Daemon security**: read-only mode (`--read-only` / `MINDUCTOR_DAEMON_READ_ONLY=1`; write/admin tools return 403 `read_only`; CLI daemon/up and MCP flags); configurable sliding-window rate limit (`--rate-limit` / `MINDUCTOR_DAEMON_RATE_LIMIT=<requests>/<seconds>`, 429 + `retryable:true` + `Retry-After`, health/events/streams/sessions exempt); optional scoped tokens via `MINDUCTOR_DAEMON_TOKENS[_FILE]` (JSON `{token,profile?,include?,exclude?,readOnly?}`) with discovery master token compatibility. Unit tests + security daemon e2e.
- **Multi-bridge session routing**: `MINDUCTOR_BRIDGES` / `MINDUCTOR_BRIDGES_DIR` discovery lists, per-bridge event hubs/upstream tasks, `GET /v1/sessions`, optional `session` on ToolCallRequest and `/v1/events` / `/v1/stream` (sessionId or discovery stem; default primary preserved), `CURRENT_MOD` task-local dispatch routing; client/CLI (`sessions`, `--session`) and MCP `--session` options. E2E starts a mock second bridge and verifies `/v1/sessions`, tool/event routing and unknown-session 404.
- **entity.get_config_schema**: mod `/v1/config/schema` + client + daemon tool returning accepted config types, available item/liquid/block/unit/boolean options and currentConfig for safe `action.configure`. E2E verifies sorter schema and non-configurable block error.
- **MCP resource subscriptions / server-initiated notifications (Streamable HTTP)**: HTTP `initialize` advertises `resources.subscribe=true`; `resources/subscribe` / `resources/unsubscribe` for `minductor://events` (daemon `/v1/stream` background task, `notifications/resources/updated` + `notifications/message` per event, exponential reconnect) and `minductor://state` (1s poll + change detection). GET `/mcp` SSE now carries server-initiated `event: message` notifications plus keepalive; per-session bounded broadcast (128) with lagged-resource re-read hints; unsubscribe aborts tasks; DELETE closes SSE; permission checks against profile/include/exclude; stdio returns -32601 with explanation. Unit tests + e2e subscription/unsubscribe/session-stop checks.
- **game.set_rules (admin/debug)**: whitelisted rule updates with type/range validation and atomic application, returns updated rules snapshot identical to `game.get_rules`; admin-only (`debug` category) + `MINDUCTOR_ENABLE_DEBUG=1`; `rules.updated` event. E2E verifies update/restore + invalid field/type.
- **Schematic rotate/diff**: `schematic.rotate {base64, rotation 0..3}` (mod `/v1/schematics/rotate`, client method, `Schematics.rotate`) returns rotated base64 + info; `schematic.diff {a,b}` compares tiles (added/missing/changed block/rotation/config + dimension changes), with Rust unit tests. E2E verifies rotation change detection, identical schematics and invalid inputs.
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
  - Integration suite expanded to 27 checks (adding multi-bridge mock routing, security daemon read-only/rate-limit/scoped tokens, config schema, CLI sessions).

### Notes
- 64 daemon tools total.
- Desktop framebuffer still not exercised on a DISPLAY/GL machine in this environment (no `Xvfb`/`xvfb-run` and only the headless server jar are available); headless `view.get_frame` returns 501 as tested.
- Desktop framebuffer capture is compile-verified and unit-tested on the daemon parsing side, but not exercised on a machine with DISPLAY/GL in this batch.
- MCP server-initiated resource subscriptions are supported on Streamable HTTP only; stdio keeps request/response + resources/read and rejects `resources/subscribe` with -32601.
- `game.set_rules` is restricted to admin profile (`debug` category) and requires `MINDUCTOR_ENABLE_DEBUG=1`.

## [0.1.0] - 2026-12-22 (MVP series)

### Added
- Java 17 Mindustry mod bridge: loopback HTTP API + NDJSON event stream + discovery, game-thread dispatcher, op model, queries/content/actions/events.
- Rust daemon: canonical tool registry, search scoring, profiles/include/exclude filtering, tool dispatch, schematic/PNG/SVG/ASCII rendering, `/v1/events` & `/v1/stream`.
- Rust client (`ModClient`, `DaemonClient`, `ensure_daemon`), CLI (`daemon/status/doctor/api/state/view/mcp/up/down/tui`), MCP stdio server (search/hybrid/direct modes, resources/prompts).
- TUI debug console (ratatui/crossterm, map/inspector/actions/events/tools/help, keyboard + mouse, rendering save).
- Extended tools: military, logic/mlog/memory, schematic, tech tree/waves/rules, debug, TUI; scripts bootstrap/start/stop/smoke/integration/install; docs README/DESIGN/DEVELOPMENT.
