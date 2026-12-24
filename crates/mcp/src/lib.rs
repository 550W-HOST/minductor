//! Minimal MCP stdio server for Minductor (newline-delimited JSON-RPC 2.0).

use axum::body::Bytes;
use axum::extract::{Query, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use clap::Args;
use futures_util::StreamExt;
use minductor_client::{ensure_daemon, ClientError, DaemonClient};
use minductor_protocol::{ToolCallRequest, ToolResult, ToolSpec};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::sync::{broadcast, mpsc};

#[derive(Debug, Clone, Args)]
pub struct McpOptions {
    /// Tool profile exposed by the server (core, builder, commander, logic, vision, full, admin)
    #[arg(long, default_value = "builder")]
    pub profile: String,
    /// Comma-separated categories or tool names to include
    #[arg(long)]
    pub include: Option<String>,
    /// Comma-separated categories or tool names to exclude
    #[arg(long)]
    pub exclude: Option<String>,
    /// Tool exposure mode: search, hybrid or direct
    #[arg(long, default_value = "hybrid")]
    pub mode: String,
    /// MCP server name reported in serverInfo
    #[arg(long, default_value = "minductor")]
    pub name: String,
    /// Serve MCP Streamable HTTP instead of stdio (POST/GET/DELETE /mcp)
    #[arg(long)]
    pub http: bool,
    /// Bind address for HTTP transport
    #[arg(long, default_value = "127.0.0.1")]
    pub bind: String,
    /// Port for HTTP transport
    #[arg(long, default_value_t = 8765)]
    pub port: u16,
    /// Optional bearer token for HTTP transport (defaults to MINDUCTOR_MCP_TOKEN)
    #[arg(long)]
    pub token: Option<String>,
    /// Optional bridge session id (or discovery file stem) for multi-bridge routing
    #[arg(long)]
    pub session: Option<String>,
    /// Start/require a read-only daemon (sets MINDUCTOR_DAEMON_READ_ONLY=1 when spawning)
    #[arg(long)]
    pub read_only: bool,
    /// Daemon rate limit <requests>/<seconds> (sets MINDUCTOR_DAEMON_RATE_LIMIT when spawning)
    #[arg(long)]
    pub rate_limit: Option<String>,
}

fn split_list(s: &Option<String>) -> Vec<String> {
    s.as_deref()
        .unwrap_or("")
        .split(',')
        .map(|x| x.trim().to_string())
        .filter(|x| !x.is_empty())
        .collect()
}

fn mcp_name(canonical: &str) -> String {
    canonical.replace('.', "_")
}

const META_TOOLS: &[&str] = &["api_search", "api_describe", "api_invoke"];

const HOT_TOOLS: &[&str] = &[
    "game.get_state",
    "world.get_tile",
    "world.query_area",
    "action.get",
    "action.move_to",
    "action.build",
    "action.build_batch",
    "schematic.create",
    "events.watch",
    "view.render_map",
];

const GUIDE: &str = r#"# Minductor usage guide

Minductor controls Mindustry (v160.9; headless dedicated server is the primary verified target, the same mod also compiles for desktop) through a Java mod bridge, a Rust daemon and this MCP server. The daemon exposes 67 tools.

## How to call tools

Search first, then inspect, then invoke:

1. `api_search` with keywords (for example `build conveyor`, `attack unit`, `tech tree`, `schematic`) returns candidate tools.
2. `api_describe` with the canonical dotted name returns the full input schema and examples.
3. `api_invoke` with `{"name": "<canonical name>", "args": { ... }}` executes the tool.
   In direct/hybrid mode some hot tools are exposed directly with underscores (`game_get_state`, `action_build`, ...).

The canonical tool name is `<category>.<action>` (for example `world.query_area`, `action.build`, `military.attack`, `logic.set_code`, `schematic.place`). `api_*` accepts dotted or underscored names.

## Coordinates and core concepts

- All coordinates are in **tiles** (1 tile = 8 world pixels). Tile queries use integer tile coordinates; units and `move_to` use float tile coordinates. The world size comes from `game.get_state` (`map.width` x `map.height`).
- The agent controls an **assistant unit** spawned at the team core. `assistant` actions move/mine/build/attack/follow it.
- Write actions are **asynchronous operations**: `action.move_to`, `action.build`, `action.deconstruct`, `action.mine`, `action.attack`, `action.follow`, `schematic.place`, etc. return `{opId, kind, status, progress, data}`. Poll with `action.get` (`{"opId": "op-1"}`) or watch `op.*` events; cancel with `action.cancel`.
- Prefer `action.build_batch` over per-tile calls: `{"blocks":[{"block":"conveyor","x":112,"y":73,"count":4,"dx":1}]}` queues four in-range blocks with one opId. Up to 256 blocks after expansion. Check the final area, including configs. Use `schematic.create` with the same blocks in local coordinates and `w`, `h` for a base64 blueprint without building.
- Typical loop: `game.get_state` -> `world.query_area` around the assistant/core -> choose an action -> poll `action.get` until `done`/`failed` -> verify with `world.get_tile` / `game.get_state` or `view.render_map`.
- `action.get` / `action.cancel` accept `opId` or `op_id`.
- Possession: `action.possess` switches control to a same-team `playerControllable` unit (`rules.possessionAllowed` must be true); `action.release` restores the target's original controller and the parked assistant body (or respawns at a core).
- Events: `events.watch` takes `{since?, types?, timeoutMs?, max?}`; `since=-1` means only new events, `since=0` replays the ring buffer. Events are served by the daemon event hub (single upstream mod stream, multi-subscriber ring buffer, sessionId-aware reconnect/gap); responses include `sessionId`. Event types include `world.load`, `wave.start`, `block.built`, `block.broken`, `unit.spawn`, `unit.destroy`, `op.created`, `op.progress`, `op.done`, `op.failed`, `op.cancelled`, `tech.researched`, `factory.plan`.
- Rendering: `view.render_map` returns a PNG image (inline image content) or ASCII/SVG schematic; defaults to a 40x30 viewport centered on the assistant/core. Use `format: "ascii"` for a token-light map or `png` for visual inspection. `view.get_frame` is unsupported on headless servers (501); on the desktop mod it captures the live framebuffer as PNG/JPEG/RGBA.
- mlog: `logic.validate_mlog` checks code; `logic.list_processors` / `logic.get_processor` / `logic.set_code` inspect and program logic processor buildings; `logic.get_links` / `logic.set_links` inspect or replace a processor's links (target buildings must be within range; linkMap is rebuilt).
- Schematics: `schematic.export` turns an area into base64 `.msch`; `schematic.info` decodes it; `schematic.place` places it (top-left x,y; default queues BuildPlans for the assistant, `instant: true` requires the server to be started with `MINDUCTOR_ENABLE_DEBUG=1`).
- Economy: `action.withdraw` / `action.deposit` transfer items between a building (default team core) and the assistant; `action.configure` sets sorter/switch configs.
- Schematics: `schematic.rotate` rotates a base64 schematic by 0..3 quarter turns (returns new base64 + info/tiles); `schematic.diff` compares two schematics tile-by-tile (added/missing/changed block/rotation/config + dimension changes).
- Repair/research/factories: `action.repair` heals a damaged friendly building via the assistant's native healing; `action.research` checks tech prerequisites/costs (waived in sandbox/infinite resources) and unlocks content; `action.set_factory_plan` selects a UnitFactory/UnitAssembler plan; `action.clear_factory_queue` clears the active factory plan/queue; `entity.get_building` includes enriched power/status/factory queue fields; `entity.get_config_schema` returns accepted config types/options/currentConfig for configurable buildings or blocks.
- Payload/batch: the assistant uses the vanilla Mega unit type (a built-in `PayloadUnit`, payload capacity 256, pickupUnits=true) so unmodded clients can render it safely. `action.pickup_payload` picks up a same-team allowed AI unit or pickupable building with native Payloadc mechanics; `action.drop_payload` validates tile/bounds/placement (or unit passability) and drops the last payload with native dropLastPayload, returning remaining payloadAfter/payloadsAfter; both return payloadBefore/payloadAfter and errors `no_payload_capability`, `no_payload`, `cannot_pickup`, `cannot_pickup_self`, `invalid_drop`, `out_of_bounds`. `action.deconstruct_area` queues up to 64 building targets in a ≤64x64/4096-tile area with optional `allowPartial` and per-target results. `action.repair_area {x,y,w,h,allowPartial?,timeoutTicks?}` collects damaged friendly building origins in a ≤64x64/4096-tile area (up to 64 targets), skips healthy buildings as `full_health` and wrong-team/invalid ones as `wrong_team`/`invalid_building` (non-`full_health` skips fail with 422 `invalid_target` unless `allowPartial=true`), moves/heals each target with native healing to full health, and returns per-target healthBefore/healthMax/healthAfter/status plus skipped list; empty/no-damage areas finish immediately with count 0.
- Military: `military.attack` targets a unit/building/position; `military.follow` follows a unit; `military.command_units` commands team units (move/stop/repair/rebuild/mine/assist); `military.set_stance` sets stance.
- Debug tools (`debug.give`, `debug.spawn_unit`, `debug.damage_building`, `debug.set_health`, instant schematic placement) are disabled by default and require the headless server to have `MINDUCTOR_ENABLE_DEBUG=1`; otherwise they return 403 `debug_disabled`.
- `game.set_rules` (admin/debug profile + `MINDUCTOR_ENABLE_DEBUG=1`) updates whitelisted rules (infiniteResources, waveTimer, waves, waveSending, airUseSpawns, wavesSpawnAtCores, attackMode, randomWaveAI, unitCapVariable, hideSpawns, disableUnitCap, possessionAllowed, unitCap, winWave, waveSpacing, initialWaveSpacing, buildCostMultiplier, unitBuildSpeedMultiplier, unitMineSpeedMultiplier) with type/range validation and returns the updated rules snapshot.
- `view.get_frame` captures the desktop framebuffer as PNG/JPEG/RGBA via the desktop mod; headless servers return 501 unsupported (use `view.render_map` instead).

## Profiles and modes

MCP launch arguments pick a profile (`--profile core|builder|commander|logic|vision|full|admin`), optional `--include/--exclude` and exposure mode (`--mode search|hybrid|direct`). Only tools allowed by the profile are visible/callable. `admin` adds `debug.*`; `commander` adds `military.*`; `logic` adds `logic.*`; `builder`/`commander` include `schematic.*`; `full`/`admin` include everything except/all including debug.

## MCP transports

The standalone server can also be installed via npm (`npx -y @puqing-works/minductor-mcp --profile builder --mode hybrid`), which bundles the MCP binary, sibling `minductord`, the `minductor` CLI/TUI, and `minductor-mod.jar` for supported platforms. For single-port hosting, starting the game server with `MINDUCTOR_MOUNT_GAME_PORT=1` mounts the mod's HTTP bridge onto the game port itself (experimental TCP/UDP multiplexer; discovery points at the game port). The server exposes the same tool/resource/profile surface over newline-delimited JSON-RPC on stdio (default) or Streamable HTTP with `minductor mcp --http --bind 127.0.0.1 --port 8765 [--token TOKEN]`. HTTP uses `POST /mcp` (JSON or SSE via Accept/`?stream=1`), `GET /mcp` (SSE keepalive + server-initiated notifications, optional `?maxSeconds=N`), `DELETE /mcp` (terminate session), `Mcp-Session-Id` session headers, optional Bearer auth (`--token`/`MINDUCTOR_MCP_TOKEN`), and `GET /health`.

Over HTTP, `initialize` advertises `resources.subscribe=true`; `resources/subscribe` / `resources/unsubscribe` support `minductor://events` (consumes daemon `/v1/stream`, emits `notifications/resources/updated` + `notifications/message` per event) and `minductor://state` (1s poll + change detection). Slow clients get a `lagged` updated notice instead of blocking; unsubscribing aborts the task and session DELETE closes the SSE stream. stdio mode does not support server-initiated subscriptions (`resources/subscribe` returns -32601).

Security/multi-bridge launch options: `--read-only` and `--rate-limit <requests>/<seconds>` set/verify the daemon's read-only and rate-limit settings; `--session <sessionId|discovery-stem>` routes all tool calls and event subscriptions to that bridge session. The daemon supports `MINDUCTOR_DAEMON_READ_ONLY`, `MINDUCTOR_DAEMON_RATE_LIMIT`, `MINDUCTOR_DAEMON_TOKENS[_FILE]` (scoped tokens with profile/include/exclude/readOnly/rateLimit/sessions), `MINDUCTOR_BRIDGES` / `MINDUCTOR_BRIDGES_DIR` (multi-bridge with hot reload, `MINDUCTOR_BRIDGE_REFRESH_MS`, `POST /v1/sessions/refresh`) and `GET /v1/sessions`; read-only rejects write/admin tools with 403 `read_only`, session restrictions return 403 `session_not_allowed`, and rate limits return 429 + `Retry-After`.

## TUI (for humans)

`minductor tui` starts an interactive terminal debug console (map, inspector, action/event/tool panels, tool search, quick actions). Press `?` inside the TUI for keybindings.
"#;

struct Server {
    opts: McpOptions,
    include: Vec<String>,
    exclude: Vec<String>,
    mode: String,
    daemon: DaemonClient,
    tools: Vec<ToolSpec>,
    /// exposed MCP name -> canonical dotted tool name
    exposed: HashMap<String, String>,
}

impl Server {
    async fn new(opts: McpOptions) -> anyhow::Result<Self> {
        if opts.read_only {
            std::env::set_var("MINDUCTOR_DAEMON_READ_ONLY", "1");
        }
        if let Some(spec) = &opts.rate_limit {
            std::env::set_var("MINDUCTOR_DAEMON_RATE_LIMIT", spec);
        }
        let mode = opts.mode.trim().to_ascii_lowercase();
        if !matches!(mode.as_str(), "search" | "hybrid" | "direct") {
            anyhow::bail!(
                "invalid --mode '{}': expected search, hybrid or direct",
                opts.mode
            );
        }
        let include = split_list(&opts.include);
        let exclude = split_list(&opts.exclude);
        let daemon = ensure_daemon()
            .await
            .map_err(|e| anyhow::anyhow!("daemon: {e}"))?;
        if opts.read_only || opts.rate_limit.is_some() {
            let health = daemon
                .health()
                .await
                .map_err(|e| anyhow::anyhow!("failed to verify daemon security options: {e}"))?;
            if opts.read_only
                && !health
                    .pointer("/daemon/readOnly")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false)
            {
                anyhow::bail!("requested --read-only but the running daemon is not read-only; restart it with MINDUCTOR_DAEMON_READ_ONLY=1 or stop it first");
            }
            if let Some(spec) = &opts.rate_limit {
                let limit = health.pointer("/daemon/rateLimit");
                if limit.is_none() || limit == Some(&Value::Null) {
                    anyhow::bail!("requested --rate-limit '{spec}' but the running daemon has no rate limit configured; restart it with MINDUCTOR_DAEMON_RATE_LIMIT={spec} or stop it first");
                }
            }
        }
        let value = daemon
            .tools(Some(&opts.profile), &include, &exclude)
            .await
            .map_err(|e| {
                anyhow::anyhow!("failed to load tools for profile '{}': {e}", opts.profile)
            })?;
        let tools: Vec<ToolSpec> = value
            .get("tools")
            .cloned()
            .map(serde_json::from_value)
            .transpose()?
            .unwrap_or_default();
        let mut exposed = HashMap::new();
        match mode.as_str() {
            "search" => {}
            "direct" => {
                for t in &tools {
                    exposed.insert(mcp_name(&t.name), t.name.clone());
                }
            }
            "hybrid" => {
                for t in &tools {
                    if HOT_TOOLS.contains(&t.name.as_str()) {
                        exposed.insert(mcp_name(&t.name), t.name.clone());
                    }
                }
            }
            _ => {}
        }
        eprintln!(
            "[minductor-mcp] ready: profile={} mode={} tools={} exposed={}",
            opts.profile,
            mode,
            tools.len(),
            exposed.len()
        );
        Ok(Self {
            opts,
            include,
            exclude,
            mode,
            daemon,
            tools,
            exposed,
        })
    }

    fn meta_schema(name: &str) -> Value {
        match name {
            "api_search" => json!({
                "type": "object",
                "properties": {
                    "query": {"type": "string", "description": "Keywords describing the capability you need"},
                    "category": {"type": "string", "description": "Optional category filter"},
                    "limit": {"type": "integer", "description": "Maximum hits", "default": 10}
                },
                "required": ["query"]
            }),
            "api_describe" => json!({
                "type": "object",
                "properties": {
                    "name": {"type": "string", "description": "Tool name (dot or underscore form)"}
                },
                "required": ["name"]
            }),
            "api_invoke" => json!({
                "type": "object",
                "properties": {
                    "name": {"type": "string", "description": "Tool name (dot or underscore form)"},
                    "args": {"type": "object", "description": "Tool arguments"}
                },
                "required": ["name"]
            }),
            _ => json!({"type": "object", "properties": {}}),
        }
    }

    fn meta_description(name: &str) -> &'static str {
        match name {
            "api_search" => "Search the Minductor tool catalog by keywords. Search first, then describe or invoke.",
            "api_describe" => "Describe a Minductor tool: summary, schema and examples.",
            "api_invoke" => "Invoke a Minductor tool by canonical name with JSON arguments.",
            _ => "",
        }
    }

    fn list_tools(&self) -> Value {
        let mut tools_out: Vec<Value> = Vec::new();
        for meta in META_TOOLS {
            tools_out.push(json!({
                "name": meta,
                "description": Self::meta_description(meta),
                "inputSchema": Self::meta_schema(meta)
            }));
        }
        if self.mode != "search" {
            for t in &self.tools {
                let name = mcp_name(&t.name);
                if !self.exposed.contains_key(&name) {
                    continue;
                }
                tools_out.push(json!({
                    "name": name,
                    "description": format!("[{}] {}", t.category, t.description),
                    "inputSchema": t.input_schema
                }));
            }
        }
        json!({"tools": tools_out})
    }

    fn canonical_arg_name(&self, raw: &str) -> String {
        if self.tools.iter().any(|t| t.name == raw) {
            return raw.to_string();
        }
        let alt = raw.replace('_', ".");
        if self.tools.iter().any(|t| t.name == alt) {
            return alt;
        }
        raw.to_string()
    }

    async fn call_tool(&self, name: &str, args: &Value) -> Result<Value, String> {
        match name {
            "api_search" => self.tool_search(args).await,
            "api_describe" => self.tool_describe(args).await,
            "api_invoke" => self.tool_invoke(args).await,
            other => {
                let canonical = self
                    .exposed
                    .get(other)
                    .cloned()
                    .unwrap_or_else(|| self.canonical_arg_name(other));
                if self.mode == "search" && !self.exposed.contains_key(other) {
                    return Err(format!("tool '{other}' is not exposed in search mode"));
                }
                let req = ToolCallRequest {
                    name: canonical,
                    args: args.clone(),
                    profile: Some(self.opts.profile.clone()),
                    include: Some(self.include.clone()),
                    exclude: Some(self.exclude.clone()),
                    session: self.opts.session.clone(),
                };
                match self.daemon.tool_call(&req).await {
                    Ok(result) => Ok(format_result(&result)),
                    Err(e) => Err(client_error_text(&e)),
                }
            }
        }
    }

    fn resource_list() -> Value {
        json!({
            "resources": [
                {
                    "uri": "minductor://guide",
                    "name": "Minductor usage guide",
                    "description": "How to search, describe and invoke Minductor tools; coordinates, operations, events, rendering and profiles.",
                    "mimeType": "text/markdown"
                },
                {
                    "uri": "minductor://tools",
                    "name": "Allowed tool catalog",
                    "description": "Tools allowed by this MCP server's profile/include/exclude filters (compact index).",
                    "mimeType": "application/json"
                },
                {
                    "uri": "minductor://state",
                    "name": "Live game state",
                    "description": "Current game state snapshot via game.get_state (requires the tool to be allowed by the profile).",
                    "mimeType": "application/json"
                },
                {
                    "uri": "minductor://events",
                    "name": "Recent events",
                    "description": "Recent events from the mod event ring buffer via events.watch (requires the tool to be allowed).",
                    "mimeType": "application/json"
                }
            ]
        })
    }

    fn tools_resource(&self) -> Value {
        let tools: Vec<Value> = self
            .tools
            .iter()
            .map(|t| {
                json!({
                    "name": t.name,
                    "mcpName": mcp_name(&t.name),
                    "category": t.category,
                    "risk": t.risk,
                    "summary": t.summary,
                    "exposed": self.exposed.values().any(|v| v == &t.name),
                })
            })
            .collect();
        json!({
            "profile": self.opts.profile,
            "mode": self.mode,
            "count": tools.len(),
            "tools": tools,
        })
    }

    fn tool_allowed(&self, name: &str) -> bool {
        self.tools.iter().any(|t| t.name == name)
    }

    async fn call_live_tool_result(&self, name: &str, args: Value) -> Result<ToolResult, String> {
        let req = ToolCallRequest {
            name: name.to_string(),
            args,
            profile: Some(self.opts.profile.clone()),
            include: Some(self.include.clone()),
            exclude: Some(self.exclude.clone()),
            session: self.opts.session.clone(),
        };
        self.daemon
            .tool_call(&req)
            .await
            .map_err(|e| client_error_text(&e))
    }

    async fn read_live_tool(&self, name: &str, args: Value) -> Result<String, String> {
        let result = self.call_live_tool_result(name, args).await?;
        let mut text = result.text;
        if !result.data.is_null() && result.data != json!({}) {
            if !text.is_empty() {
                text.push('\n');
            }
            text.push_str(&serde_json::to_string(&result.data).unwrap_or_default());
        }
        Ok(text)
    }

    async fn tool_search(&self, args: &Value) -> Result<Value, String> {
        let query = args
            .get("query")
            .and_then(|v| v.as_str())
            .ok_or_else(|| "api_search requires a 'query' string".to_string())?;
        let category = args.get("category").and_then(|v| v.as_str());
        let limit = args
            .get("limit")
            .and_then(|v| v.as_u64())
            .map(|v| v as usize);
        let value = self
            .daemon
            .search(
                query,
                category,
                limit,
                Some(&self.opts.profile),
                &self.include,
                &self.exclude,
            )
            .await
            .map_err(|e| client_error_text(&e))?;
        let hits = value.get("hits").cloned().unwrap_or_else(|| json!([]));
        let mut lines = Vec::new();
        if let Some(arr) = hits.as_array() {
            for hit in arr {
                let name = hit.get("name").and_then(|v| v.as_str()).unwrap_or("?");
                let cat = hit.get("category").and_then(|v| v.as_str()).unwrap_or("");
                let risk = hit.get("risk").and_then(|v| v.as_str()).unwrap_or("");
                let summary = hit.get("summary").and_then(|v| v.as_str()).unwrap_or("");
                let score = hit.get("score").and_then(|v| v.as_i64()).unwrap_or(0);
                lines.push(format!("{name} [{cat}/{risk}] ({score}) - {summary}"));
            }
        }
        let text = if lines.is_empty() {
            format!("No tools matched '{query}'.")
        } else {
            let mut t = lines.join("\n");
            t.push_str(&format!(
                "\n{}",
                serde_json::to_string(&hits).unwrap_or_default()
            ));
            t
        };
        Ok(text_result(text, false))
    }

    async fn tool_describe(&self, args: &Value) -> Result<Value, String> {
        let raw = args
            .get("name")
            .and_then(|v| v.as_str())
            .ok_or_else(|| "api_describe requires a 'name' string".to_string())?;
        let canonical = self.canonical_arg_name(raw);
        let value = self
            .daemon
            .tool_describe(&canonical)
            .await
            .map_err(|e| client_error_text(&e))?;
        let tool = value.get("tool").cloned().unwrap_or(value);
        let name = tool
            .get("name")
            .and_then(|v| v.as_str())
            .unwrap_or(&canonical);
        let summary = tool.get("summary").and_then(|v| v.as_str()).unwrap_or("");
        let text = format!(
            "{name}: {summary}\n{}",
            serde_json::to_string(&tool).unwrap_or_default()
        );
        Ok(text_result(text, false))
    }

    async fn tool_invoke(&self, args: &Value) -> Result<Value, String> {
        let raw = args
            .get("name")
            .and_then(|v| v.as_str())
            .ok_or_else(|| "api_invoke requires a 'name' string".to_string())?;
        let canonical = self.canonical_arg_name(raw);
        let call_args = args.get("args").cloned().unwrap_or_else(|| json!({}));
        let req = ToolCallRequest {
            name: canonical,
            args: call_args,
            profile: Some(self.opts.profile.clone()),
            include: Some(self.include.clone()),
            exclude: Some(self.exclude.clone()),
            session: self.opts.session.clone(),
        };
        match self.daemon.tool_call(&req).await {
            Ok(result) => Ok(format_result(&result)),
            Err(e) => Err(client_error_text(&e)),
        }
    }
}

fn client_error_text(e: &ClientError) -> String {
    match e {
        ClientError::Api {
            status,
            code,
            message,
            ..
        } => {
            format!("tool error ({status} {code}): {message}")
        }
        other => format!("tool error: {other}"),
    }
}

fn text_result(text: String, is_error: bool) -> Value {
    json!({
        "content": [{"type": "text", "text": text}],
        "isError": is_error
    })
}

fn format_result(result: &ToolResult) -> Value {
    let mut text = result.text.clone();
    if !result.data.is_null() && result.data != json!({}) {
        if let Ok(compact) = serde_json::to_string(&result.data) {
            if !text.is_empty() {
                text.push('\n');
            }
            text.push_str(&compact);
        }
    }
    let mut content = vec![json!({"type": "text", "text": text})];
    if let Some(image) = &result.image {
        content.push(json!({
            "type": "image",
            "data": image.data,
            "mimeType": image.mime_type
        }));
    }
    json!({
        "content": content,
        "isError": !result.ok
    })
}

fn rpc_result(id: Value, result: Value) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "result": result})
}

fn rpc_error(id: Value, code: i64, message: &str) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}})
}

async fn handle_message(
    server: &Server,
    msg: &Value,
    subscriptions_supported: bool,
) -> Option<Value> {
    let id = msg.get("id").cloned();
    let method = msg.get("method").and_then(|v| v.as_str()).unwrap_or("");
    // Notifications have no id; ignore them.
    let id = match id {
        Some(id) => id,
        None => return None,
    };
    let params = msg.get("params").cloned().unwrap_or_else(|| json!({}));
    match method {
        "initialize" => {
            let protocol = params
                .get("protocolVersion")
                .and_then(|v| v.as_str())
                .unwrap_or("2024-11-05")
                .to_string();
            Some(rpc_result(
                id,
                json!({
                    "protocolVersion": protocol,
                    "capabilities": {
                        "tools": {"listChanged": false},
                        "resources": {"subscribe": subscriptions_supported, "listChanged": false},
                        "prompts": {"listChanged": false}
                    },
                    "serverInfo": {"name": server.opts.name, "version": "0.1.0"},
                    "instructions": "Minductor exposes Mindustry control tools. Search first with api_search, inspect a tool with api_describe, then execute with api_invoke (or call directly exposed tools). Profiles and mode are fixed by server launch arguments. Read resource minductor://guide for the full usage guide, minductor://state for live state, minductor://events for recent events and minductor://tools for the allowed tool index."
                }),
            ))
        }
        "ping" => Some(rpc_result(id, json!({}))),
        "tools/list" => Some(rpc_result(id, server.list_tools())),
        "tools/call" => {
            let name = params.get("name").and_then(|v| v.as_str()).unwrap_or("");
            let args = params
                .get("arguments")
                .cloned()
                .unwrap_or_else(|| json!({}));
            if name.is_empty() {
                return Some(rpc_error(id, -32602, "tools/call requires params.name"));
            }
            match server.call_tool(name, &args).await {
                Ok(result) => Some(rpc_result(id, result)),
                Err(text) => Some(rpc_result(id, text_result(text, true))),
            }
        }
        "resources/subscribe" | "resources/unsubscribe" => {
            if subscriptions_supported {
                Some(rpc_error(
                    id,
                    -32600,
                    "Resource subscriptions are handled by the Streamable HTTP transport",
                ))
            } else {
                Some(rpc_error(
                    id,
                    -32601,
                    "Resource subscriptions require the Streamable HTTP transport in this build",
                ))
            }
        }
        "resources/list" => Some(rpc_result(id, Server::resource_list())),
        "resources/read" => {
            let uri = params.get("uri").and_then(|v| v.as_str()).unwrap_or("");
            match uri {
                "minductor://guide" => Some(rpc_result(
                    id,
                    json!({"contents": [{"uri": uri, "mimeType": "text/markdown", "text": GUIDE}]}),
                )),
                "minductor://tools" => Some(rpc_result(
                    id,
                    json!({"contents": [{"uri": uri, "mimeType": "application/json", "text": serde_json::to_string(&server.tools_resource()).unwrap_or_default()}]}),
                )),
                "minductor://state" => {
                    match server.read_live_tool("game.get_state", json!({})).await {
                        Ok(text) => Some(rpc_result(
                            id,
                            json!({"contents": [{"uri": uri, "mimeType": "application/json", "text": text}]}),
                        )),
                        Err(err) => Some(rpc_error(id, -32603, &err)),
                    }
                }
                "minductor://events" => match server
                    .read_live_tool(
                        "events.watch",
                        json!({"since": 0, "timeoutMs": 0, "max": 50}),
                    )
                    .await
                {
                    Ok(text) => Some(rpc_result(
                        id,
                        json!({"contents": [{"uri": uri, "mimeType": "application/json", "text": text}]}),
                    )),
                    Err(err) => Some(rpc_error(id, -32603, &err)),
                },
                other => Some(rpc_error(id, -32602, &format!("Unknown resource: {other}"))),
            }
        }
        "prompts/list" => Some(rpc_result(
            id,
            json!({
                "prompts": [{
                    "name": "mindustry_task",
                    "description": "Plan and execute a Mindustry task using Minductor tools",
                    "arguments": [{
                        "name": "goal",
                        "description": "The in-game goal or question to accomplish",
                        "required": true
                    }]
                }]
            }),
        )),
        "prompts/get" => {
            let name = params.get("name").and_then(|v| v.as_str()).unwrap_or("");
            if name != "mindustry_task" {
                return Some(rpc_error(id, -32602, &format!("Unknown prompt: {name}")));
            }
            let goal = params
                .get("arguments")
                .and_then(|v| v.get("goal"))
                .and_then(|v| v.as_str())
                .unwrap_or("Inspect the current Mindustry game state and summarize the situation.");
            let text = format!(
                "You are operating Mindustry through Minductor (profile: {}, mode: {}).\nGoal: {goal}\n\nWorkflow: read minductor://guide if needed; call game.get_state and query relevant areas; discover tools with api_search and inspect schemas with api_describe; execute actions with api_invoke (or direct tools) and poll action.get/events.watch until operations finish; verify the result with world.get_tile / game.get_state / view.render_map. Do not claim a building/order succeeded without verifying it. Avoid destructive or debug actions unless required and permitted.",
                server.opts.profile, server.mode
            );
            Some(rpc_result(
                id,
                json!({
                    "description": "Mindustry task prompt with search-first Minductor workflow",
                    "messages": [{
                        "role": "user",
                        "content": {"type": "text", "text": text}
                    }]
                }),
            ))
        }
        other => Some(rpc_error(id, -32601, &format!("Method not found: {other}"))),
    }
}

/// Public entry point: dispatches to HTTP transport when `--http` is set,
/// otherwise preserves the newline-delimited stdio transport.
pub async fn run(opts: McpOptions) -> anyhow::Result<()> {
    if opts.http {
        run_http(opts).await
    } else {
        run_stdio(opts).await
    }
}

// ---------------------------------------------------------------------------
// MCP Streamable HTTP transport (minimal spec implementation)
// ---------------------------------------------------------------------------

struct HttpSession {
    last_used: Mutex<Instant>,
    notifier: broadcast::Sender<Value>,
    subscriptions: Mutex<HashSet<String>>,
    tasks: Mutex<HashMap<String, tokio::task::JoinHandle<()>>>,
    closed: AtomicBool,
}

impl HttpSession {
    fn new() -> Arc<Self> {
        let (notifier, _rx) = broadcast::channel(128);
        Arc::new(Self {
            last_used: Mutex::new(Instant::now()),
            notifier,
            subscriptions: Mutex::new(HashSet::new()),
            tasks: Mutex::new(HashMap::new()),
            closed: AtomicBool::new(false),
        })
    }

    fn touch(&self) {
        *self.last_used.lock().unwrap() = Instant::now();
    }

    fn idle_since(&self) -> Instant {
        *self.last_used.lock().unwrap()
    }

    fn is_closed(&self) -> bool {
        self.closed.load(Ordering::SeqCst)
    }

    fn notify(&self, value: Value) {
        let _ = self.notifier.send(value);
    }

    fn is_subscribed(&self, uri: &str) -> bool {
        self.subscriptions.lock().unwrap().contains(uri)
    }

    fn subscribe(&self, uri: &str) -> bool {
        self.subscriptions.lock().unwrap().insert(uri.to_string())
    }

    fn unsubscribe(&self, uri: &str) -> bool {
        let removed = self.subscriptions.lock().unwrap().remove(uri);
        if let Some(handle) = self.tasks.lock().unwrap().remove(uri) {
            handle.abort();
        }
        removed
    }

    fn register_task(&self, uri: &str, handle: tokio::task::JoinHandle<()>) {
        if let Some(old) = self.tasks.lock().unwrap().insert(uri.to_string(), handle) {
            old.abort();
        }
    }

    fn close(&self) {
        self.closed.store(true, Ordering::SeqCst);
        let handles: Vec<_> = self
            .tasks
            .lock()
            .unwrap()
            .drain()
            .map(|(_, handle)| handle)
            .collect();
        for handle in handles {
            handle.abort();
        }
        self.subscriptions.lock().unwrap().clear();
        self.notify(json!({
            "jsonrpc": "2.0",
            "method": "notifications/minductor/session_closed",
            "params": {}
        }));
    }
}

struct HttpState {
    server: Arc<Server>,
    token: Option<String>,
    sessions: Mutex<HashMap<String, Arc<HttpSession>>>,
}

fn new_session_id() -> String {
    use std::io::Read;
    let mut bytes = [0u8; 16];
    if let Ok(mut f) = std::fs::File::open("/dev/urandom") {
        if f.read_exact(&mut bytes).is_ok() {
            return bytes.iter().map(|b| format!("{b:02x}")).collect();
        }
    }
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    format!("{:032x}", nanos ^ ((std::process::id() as u128) << 64))
}

fn is_loopback_bind(bind: &str) -> bool {
    matches!(bind.trim(), "127.0.0.1" | "localhost" | "::1" | "[::1]")
}

fn header_session(headers: &HeaderMap) -> Option<String> {
    headers
        .get("mcp-session-id")
        .and_then(|v| v.to_str().ok())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

fn check_http_auth(state: &HttpState, headers: &HeaderMap) -> Result<(), Response> {
    let Some(token) = &state.token else {
        return Ok(());
    };
    let expected = format!("Bearer {token}");
    let provided = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .trim();
    if provided == expected {
        Ok(())
    } else {
        Err(Response::builder()
            .status(StatusCode::UNAUTHORIZED)
            .header(header::WWW_AUTHENTICATE, "Bearer realm=\"minductor-mcp\"")
            .header(header::CONTENT_TYPE, "application/json")
            .body(axum::body::Body::from(
                json!({"error": {"code": "unauthorized", "message": "Missing or invalid bearer token"}})
                    .to_string(),
            ))
            .unwrap())
    }
}

fn wants_sse(headers: &HeaderMap, stream: Option<&String>) -> bool {
    if let Some(flag) = stream {
        let f = flag.trim().to_ascii_lowercase();
        if f == "1" || f == "true" || f == "yes" {
            return true;
        }
        if f == "0" || f == "false" || f == "no" {
            return false;
        }
    }
    headers
        .get(header::ACCEPT)
        .and_then(|v| v.to_str().ok())
        .map(|a| a.contains("text/event-stream") && !a.contains("application/json"))
        .unwrap_or(false)
}

fn http_json(status: StatusCode, value: &Value, session: Option<&str>) -> Response {
    let mut builder = Response::builder()
        .status(status)
        .header(header::CONTENT_TYPE, "application/json");
    if let Some(sid) = session {
        builder = builder.header("mcp-session-id", sid);
    }
    builder
        .body(axum::body::Body::from(
            serde_json::to_string(value).unwrap_or_default(),
        ))
        .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())
}

fn respond_rpc(
    resp: &Value,
    session_id: Option<&str>,
    headers: &HeaderMap,
    query: &HashMap<String, String>,
) -> Response {
    if wants_sse(headers, query.get("stream")) {
        let data = serde_json::to_string(resp).unwrap_or_else(|_| "{}".to_string());
        let body = format!("event: message\ndata: {data}\n\n");
        let mut builder = Response::builder()
            .status(StatusCode::OK)
            .header(header::CONTENT_TYPE, "text/event-stream")
            .header(header::CACHE_CONTROL, "no-cache");
        if let Some(sid) = session_id {
            builder = builder.header("mcp-session-id", sid);
        }
        builder
            .body(axum::body::Body::from(body))
            .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())
    } else {
        http_json(StatusCode::OK, resp, session_id)
    }
}

fn http_text(status: StatusCode, text: &str) -> Response {
    (status, text.to_string()).into_response()
}

fn rpc_http_error(status: StatusCode, code: i64, message: &str) -> Response {
    http_json(
        status,
        &json!({"jsonrpc": "2.0", "id": null, "error": {"code": code, "message": message}}),
        None,
    )
}

fn get_session(state: &HttpState, sid: &str) -> Option<Arc<HttpSession>> {
    state.sessions.lock().unwrap().get(sid).cloned()
}

fn prune_sessions(state: &HttpState) {
    let mut sessions = state.sessions.lock().unwrap();
    let cutoff = Instant::now() - Duration::from_secs(2 * 60 * 60);
    sessions.retain(|_, session| session.idle_since() >= cutoff && !session.is_closed());
}

fn subscription_tool_for_uri(uri: &str) -> Option<&'static str> {
    match uri {
        "minductor://events" => Some("events.watch"),
        "minductor://state" => Some("game.get_state"),
        _ => None,
    }
}

fn resources_updated_notification(uri: &str) -> Value {
    json!({
        "jsonrpc": "2.0",
        "method": "notifications/resources/updated",
        "params": {"uri": uri}
    })
}

fn message_notification(logger: &str, data: Value) -> Value {
    json!({
        "jsonrpc": "2.0",
        "method": "notifications/message",
        "params": {"level": "info", "logger": logger, "data": data}
    })
}

fn truncate_json(value: &Value, max: usize) -> String {
    let s = serde_json::to_string(value).unwrap_or_default();
    if s.chars().count() <= max {
        s
    } else {
        let mut out: String = s.chars().take(max).collect();
        out.push('…');
        out
    }
}

fn state_fingerprint(state: &Value) -> String {
    serde_json::to_string(state).unwrap_or_default()
}

fn state_notification_summary(state: &Value) -> Value {
    json!({
        "uri": "minductor://state",
        "inGame": state.get("inGame").cloned().unwrap_or(Value::Bool(false)),
        "map": state.pointer("/map/name").cloned().unwrap_or(Value::Null),
        "tick": state.get("tick").cloned().unwrap_or(Value::Null),
        "wave": state.get("wave").cloned().unwrap_or(Value::Null),
        "paused": state.get("paused").cloned().unwrap_or(Value::Null),
        "assistantId": state.pointer("/assistant/id").cloned().unwrap_or(Value::Null),
    })
}

async fn events_subscription_loop(server: Arc<Server>, session: Arc<HttpSession>, uri: String) {
    let mut since: i64 = -1;
    let mut backoff_ms: u64 = 500;
    loop {
        if session.is_closed() || !session.is_subscribed(&uri) {
            return;
        }
        if let Ok(resp) = server
            .daemon
            .open_stream_session(server.opts.session.as_deref(), since, "", 10000, 0)
            .await
        {
            backoff_ms = 500;
            let mut stream = resp.bytes_stream();
            let mut buf: Vec<u8> = Vec::new();
            while let Some(chunk) = stream.next().await {
                if session.is_closed() || !session.is_subscribed(&uri) {
                    return;
                }
                let Ok(bytes) = chunk else { break };
                buf.extend_from_slice(&bytes);
                while let Some(pos) = buf.iter().position(|b| *b == b'\n') {
                    let line: Vec<u8> = buf.drain(..=pos).collect();
                    let text = String::from_utf8_lossy(&line);
                    let trimmed = text.trim();
                    if trimmed.is_empty() {
                        continue;
                    }
                    if let Ok(event) = serde_json::from_str::<Value>(trimmed) {
                        let typ = event.get("type").and_then(|v| v.as_str()).unwrap_or("");
                        if typ == "heartbeat" {
                            continue;
                        }
                        if let Some(seq) = event.get("seq").and_then(|v| v.as_i64()) {
                            since = since.max(seq);
                        }
                        session.notify(resources_updated_notification(&uri));
                        let summary = json!({
                            "uri": uri,
                            "seq": event.get("seq").cloned().unwrap_or(Value::Null),
                            "tick": event.get("tick").cloned().unwrap_or(Value::Null),
                            "type": typ,
                            "summary": truncate_json(
                                &event.get("data").cloned().unwrap_or(Value::Null),
                                200
                            ),
                        });
                        session.notify(message_notification("minductor.events", summary));
                    }
                }
            }
        }
        if session.is_closed() || !session.is_subscribed(&uri) {
            return;
        }
        tokio::time::sleep(Duration::from_millis(backoff_ms)).await;
        backoff_ms = (backoff_ms * 2).min(5000);
    }
}

async fn state_subscription_loop(server: Arc<Server>, session: Arc<HttpSession>, uri: String) {
    let mut last: Option<String> = None;
    loop {
        if session.is_closed() || !session.is_subscribed(&uri) {
            return;
        }
        match server
            .call_live_tool_result("game.get_state", json!({}))
            .await
        {
            Ok(result) => {
                let fingerprint = state_fingerprint(&result.data);
                if let Some(previous) = &last {
                    if previous != &fingerprint {
                        session.notify(resources_updated_notification(&uri));
                        session.notify(message_notification(
                            "minductor.state",
                            state_notification_summary(&result.data),
                        ));
                    }
                }
                last = Some(fingerprint);
            }
            Err(_) => {
                last = None;
            }
        }
        tokio::time::sleep(Duration::from_millis(1000)).await;
    }
}

fn spawn_subscription_task(
    server: Arc<Server>,
    session: Arc<HttpSession>,
    uri: String,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        match uri.as_str() {
            "minductor://events" => events_subscription_loop(server, session, uri).await,
            "minductor://state" => state_subscription_loop(server, session, uri).await,
            _ => {}
        }
    })
}

async fn http_health(State(state): State<Arc<HttpState>>) -> Response {
    let sessions = state.sessions.lock().unwrap().len();
    Json(json!({"ok": true, "transport": "streamable-http", "sessions": sessions})).into_response()
}

async fn http_post(
    State(state): State<Arc<HttpState>>,
    headers: HeaderMap,
    Query(query): Query<HashMap<String, String>>,
    body: Bytes,
) -> Response {
    if let Err(resp) = check_http_auth(&state, &headers) {
        return resp;
    }
    let msg: Value = match serde_json::from_slice(&body) {
        Ok(v) => v,
        Err(e) => {
            return rpc_http_error(
                StatusCode::BAD_REQUEST,
                -32700,
                &format!("Parse error: {e}"),
            )
        }
    };
    if !msg.is_object() {
        return rpc_http_error(
            StatusCode::BAD_REQUEST,
            -32600,
            "JSON-RPC request must be a single object",
        );
    }
    let method = msg
        .get("method")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let has_id = msg.get("id").is_some();
    let is_initialize = method == "initialize";
    let session_header = header_session(&headers);

    let session: Option<Arc<HttpSession>>;
    let sid = if is_initialize {
        let sid = new_session_id();
        prune_sessions(&state);
        let new_session = HttpSession::new();
        state
            .sessions
            .lock()
            .unwrap()
            .insert(sid.clone(), new_session.clone());
        session = Some(new_session);
        Some(sid)
    } else {
        let Some(sid) = session_header else {
            return rpc_http_error(
                StatusCode::BAD_REQUEST,
                -32000,
                "Missing Mcp-Session-Id header; initialize first",
            );
        };
        let Some(existing) = get_session(&state, &sid) else {
            return rpc_http_error(
                StatusCode::NOT_FOUND,
                -32001,
                "Unknown or terminated MCP session; initialize again",
            );
        };
        existing.touch();
        session = Some(existing);
        Some(sid)
    };
    let sid_ref = sid.as_deref();

    if !has_id {
        if method.starts_with("notifications/") {
            let mut builder = Response::builder().status(StatusCode::ACCEPTED);
            if let Some(sid) = sid_ref {
                builder = builder.header("mcp-session-id", sid);
            }
            return builder
                .body(axum::body::Body::empty())
                .unwrap_or_else(|_| StatusCode::ACCEPTED.into_response());
        }
        return rpc_http_error(StatusCode::ACCEPTED, -32600, "Notification without method");
    }

    if method == "resources/subscribe" || method == "resources/unsubscribe" {
        let Some(sess) = session.as_ref() else {
            return rpc_http_error(StatusCode::INTERNAL_SERVER_ERROR, -32603, "Missing session");
        };
        let uri = msg
            .get("params")
            .and_then(|p| p.get("uri"))
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let Some(tool_name) = subscription_tool_for_uri(&uri) else {
            let resp = rpc_error(
                msg.get("id").cloned().unwrap_or(Value::Null),
                -32602,
                &format!("Unknown or unsupported resource subscription: {uri}"),
            );
            return respond_rpc(&resp, sid_ref, &headers, &query);
        };
        if !state.server.tool_allowed(tool_name) {
            let resp = rpc_error(
                msg.get("id").cloned().unwrap_or(Value::Null),
                -32003,
                &format!(
                    "Tool '{tool_name}' for resource '{uri}' is not allowed by the active profile/filter"
                ),
            );
            return respond_rpc(&resp, sid_ref, &headers, &query);
        }
        if method == "resources/subscribe" {
            if sess.subscribe(&uri) {
                let handle =
                    spawn_subscription_task(state.server.clone(), sess.clone(), uri.clone());
                sess.register_task(&uri, handle);
            }
        } else {
            sess.unsubscribe(&uri);
        }
        let resp = rpc_result(msg.get("id").cloned().unwrap_or(Value::Null), json!({}));
        return respond_rpc(&resp, sid_ref, &headers, &query);
    }

    let Some(resp) = handle_message(&state.server, &msg, true).await else {
        return http_text(StatusCode::ACCEPTED, "");
    };
    respond_rpc(&resp, sid_ref, &headers, &query)
}

async fn http_get(
    State(state): State<Arc<HttpState>>,
    headers: HeaderMap,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    if let Err(resp) = check_http_auth(&state, &headers) {
        return resp;
    }
    let Some(sid) = header_session(&headers) else {
        return rpc_http_error(
            StatusCode::BAD_REQUEST,
            -32000,
            "Missing Mcp-Session-Id header; initialize first",
        );
    };
    let Some(session) = get_session(&state, &sid) else {
        return rpc_http_error(
            StatusCode::NOT_FOUND,
            -32001,
            "Unknown or terminated MCP session; initialize again",
        );
    };
    session.touch();
    let max_seconds = query
        .get("maxSeconds")
        .and_then(|v| v.parse::<u64>().ok())
        .unwrap_or(0)
        .min(300);
    let mut notif_rx = session.notifier.subscribe();
    let (tx, rx) = mpsc::channel::<Result<Bytes, std::io::Error>>(64);
    let session_task = session.clone();
    tokio::spawn(async move {
        if tx
            .send(Ok(Bytes::from_static(b": connected\n\n")))
            .await
            .is_err()
        {
            return;
        }
        let started = Instant::now();
        let mut last_write = Instant::now();
        let interval = Duration::from_secs(10);
        loop {
            if session_task.is_closed() {
                break;
            }
            if max_seconds > 0 && started.elapsed() >= Duration::from_secs(max_seconds) {
                break;
            }
            let mut wait = interval;
            if max_seconds > 0 {
                wait = wait.min(Duration::from_secs(max_seconds).saturating_sub(started.elapsed()));
            }
            if wait.is_zero() {
                break;
            }
            tokio::select! {
                msg = notif_rx.recv() => {
                    match msg {
                        Ok(value) => {
                            if session_task.is_closed() {
                                break;
                            }
                            let data = serde_json::to_string(&value).unwrap_or_default();
                            let line = format!("event: message\ndata: {data}\n\n");
                            if tx.send(Ok(Bytes::from(line))).await.is_err() {
                                break;
                            }
                            last_write = Instant::now();
                        }
                        Err(broadcast::error::RecvError::Lagged(skipped)) => {
                            let uris: Vec<String> = session_task
                                .subscriptions
                                .lock()
                                .unwrap()
                                .iter()
                                .cloned()
                                .collect();
                            for uri in uris {
                                let ntf = json!({
                                    "jsonrpc": "2.0",
                                    "method": "notifications/resources/updated",
                                    "params": {"uri": uri, "reason": "lagged", "skipped": skipped}
                                });
                                let data = serde_json::to_string(&ntf).unwrap_or_default();
                                let line = format!("event: message\ndata: {data}\n\n");
                                if tx.send(Ok(Bytes::from(line))).await.is_err() {
                                    return;
                                }
                            }
                            last_write = Instant::now();
                        }
                        Err(broadcast::error::RecvError::Closed) => break,
                    }
                }
                _ = tokio::time::sleep(wait) => {
                    if session_task.is_closed() {
                        break;
                    }
                    if max_seconds > 0 && started.elapsed() >= Duration::from_secs(max_seconds) {
                        break;
                    }
                    if last_write.elapsed() >= interval {
                        if tx.send(Ok(Bytes::from_static(b": keepalive\n\n"))).await.is_err() {
                            break;
                        }
                        last_write = Instant::now();
                    }
                }
            }
        }
    });
    let stream = futures_util::stream::unfold(rx, |mut rx| async move {
        rx.recv().await.map(|item| (item, rx))
    });
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "text/event-stream")
        .header(header::CACHE_CONTROL, "no-cache")
        .header("mcp-session-id", sid)
        .body(axum::body::Body::from_stream(stream))
        .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())
}

async fn http_delete(State(state): State<Arc<HttpState>>, headers: HeaderMap) -> Response {
    if let Err(resp) = check_http_auth(&state, &headers) {
        return resp;
    }
    let Some(sid) = header_session(&headers) else {
        return rpc_http_error(
            StatusCode::BAD_REQUEST,
            -32000,
            "Missing Mcp-Session-Id header; initialize first",
        );
    };
    let removed = state.sessions.lock().unwrap().remove(&sid);
    if let Some(session) = removed {
        session.close();
        StatusCode::NO_CONTENT.into_response()
    } else {
        rpc_http_error(
            StatusCode::NOT_FOUND,
            -32001,
            "Unknown or terminated MCP session; initialize again",
        )
    }
}

fn bind_addr(bind: &str, port: u16) -> String {
    if bind.contains(':') && !bind.starts_with('[') {
        format!("[{bind}]:{port}")
    } else {
        format!("{bind}:{port}")
    }
}

pub async fn run_http(opts: McpOptions) -> anyhow::Result<()> {
    let token = opts.token.clone().or_else(|| {
        std::env::var("MINDUCTOR_MCP_TOKEN")
            .ok()
            .filter(|s| !s.is_empty())
    });
    if !is_loopback_bind(&opts.bind) && token.is_none() {
        anyhow::bail!(
            "refusing to bind MCP HTTP on non-loopback address '{}' without --token or MINDUCTOR_MCP_TOKEN",
            opts.bind
        );
    }
    if token.is_none() {
        eprintln!(
            "[minductor-mcp] HTTP auth disabled (loopback bind {}); set --token or MINDUCTOR_MCP_TOKEN to require Bearer auth",
            opts.bind
        );
    }
    let server = Arc::new(Server::new(opts.clone()).await?);
    let state = Arc::new(HttpState {
        server,
        token,
        sessions: Mutex::new(HashMap::new()),
    });
    let app = Router::new()
        .route("/mcp", post(http_post).get(http_get).delete(http_delete))
        .route("/health", get(http_health))
        .with_state(state);
    let listener = tokio::net::TcpListener::bind(bind_addr(&opts.bind, opts.port)).await?;
    let actual = listener.local_addr()?;
    eprintln!(
        "[minductor-mcp] Streamable HTTP listening on http://{actual}/mcp (profile={}, mode={}, auth={})",
        opts.profile,
        opts.mode,
        if opts.token.is_some() || std::env::var("MINDUCTOR_MCP_TOKEN").is_ok() {
            "bearer"
        } else {
            "none"
        }
    );
    let shutdown = async {
        let _ = tokio::signal::ctrl_c().await;
        eprintln!("[minductor-mcp] HTTP shutting down");
    };
    axum::serve(listener, app)
        .with_graceful_shutdown(shutdown)
        .await?;
    Ok(())
}

pub async fn run_stdio(opts: McpOptions) -> anyhow::Result<()> {
    let server = Server::new(opts).await?;
    let stdin = tokio::io::stdin();
    let mut stdout = tokio::io::stdout();
    let mut reader = BufReader::new(stdin).lines();
    while let Some(line) = reader.next_line().await? {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let msg: Value = match serde_json::from_str(trimmed) {
            Ok(v) => v,
            Err(e) => {
                let err = rpc_error(Value::Null, -32700, &format!("Parse error: {e}"));
                stdout.write_all(format!("{}\n", err).as_bytes()).await?;
                stdout.flush().await?;
                continue;
            }
        };
        // Batch requests (rare) are handled if array.
        if let Some(arr) = msg.as_array() {
            let mut out = Vec::new();
            for item in arr {
                if let Some(resp) = handle_message(&server, item, false).await {
                    out.push(resp);
                }
            }
            if !out.is_empty() {
                stdout
                    .write_all(format!("{}\n", Value::Array(out)).as_bytes())
                    .await?;
                stdout.flush().await?;
            }
            continue;
        }
        if let Some(resp) = handle_message(&server, &msg, false).await {
            stdout.write_all(format!("{}\n", resp).as_bytes()).await?;
            stdout.flush().await?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn session_ids_are_unique_and_hex() {
        let a = new_session_id();
        let b = new_session_id();
        assert_eq!(a.len(), 32);
        assert!(a.chars().all(|c| c.is_ascii_hexdigit()));
        assert_ne!(a, b);
    }

    #[test]
    fn loopback_bind_detection() {
        assert!(is_loopback_bind("127.0.0.1"));
        assert!(is_loopback_bind("localhost"));
        assert!(is_loopback_bind("::1"));
        assert!(!is_loopback_bind("0.0.0.0"));
        assert!(!is_loopback_bind("192.168.1.5"));
    }

    #[test]
    fn sse_negotiation_prefers_json_when_both_accepted() {
        let mut headers = HeaderMap::new();
        headers.insert(
            header::ACCEPT,
            "application/json, text/event-stream".parse().unwrap(),
        );
        assert!(!wants_sse(&headers, None));
        headers.insert(header::ACCEPT, "text/event-stream".parse().unwrap());
        assert!(wants_sse(&headers, None));
        assert!(wants_sse(&headers, Some(&"1".to_string())));
        assert!(!wants_sse(&headers, Some(&"0".to_string())));
    }

    #[test]
    fn subscription_uri_mapping_and_notification_shapes() {
        assert_eq!(
            subscription_tool_for_uri("minductor://events"),
            Some("events.watch")
        );
        assert_eq!(
            subscription_tool_for_uri("minductor://state"),
            Some("game.get_state")
        );
        assert_eq!(subscription_tool_for_uri("minductor://guide"), None);
        let updated = resources_updated_notification("minductor://events");
        assert_eq!(updated["method"], "notifications/resources/updated");
        assert_eq!(updated["params"]["uri"], "minductor://events");
        let msg = message_notification("minductor.events", json!({"seq": 1, "type": "op.created"}));
        assert_eq!(msg["method"], "notifications/message");
        assert_eq!(msg["params"]["logger"], "minductor.events");
    }

    #[test]
    fn state_fingerprint_detects_changes() {
        let a = json!({"tick": 1, "inGame": true, "resources": {"copper": 10}});
        let b = json!({"tick": 1, "inGame": true, "resources": {"copper": 11}});
        let c = json!({"tick": 2, "inGame": true, "resources": {"copper": 11}});
        assert_ne!(state_fingerprint(&a), state_fingerprint(&b));
        assert_ne!(state_fingerprint(&b), state_fingerprint(&c));
        let summary = state_notification_summary(&b);
        assert_eq!(summary["uri"], "minductor://state");
        assert_eq!(summary["tick"], 1);
    }

    #[tokio::test]
    async fn http_session_subscription_notify_unsubscribe_and_close() {
        let session = HttpSession::new();
        let mut rx = session.notifier.subscribe();
        assert!(session.subscribe("minductor://events"));
        assert!(session.is_subscribed("minductor://events"));
        session.notify(resources_updated_notification("minductor://events"));
        let got = tokio::time::timeout(Duration::from_millis(200), rx.recv())
            .await
            .expect("notification timeout")
            .expect("notification channel closed");
        assert_eq!(got["method"], "notifications/resources/updated");
        assert!(session.unsubscribe("minductor://events"));
        assert!(!session.is_subscribed("minductor://events"));
        session.notify(json!({"method": "test.after_close"}));
        session.close();
        assert!(session.is_closed());
        let mut saw_closed_notice = false;
        while let Ok(value) = rx.try_recv() {
            if value["method"] == "notifications/minductor/session_closed" {
                saw_closed_notice = true;
            }
        }
        assert!(saw_closed_notice);
    }

    #[test]
    fn http_auth_checks_bearer_token() {
        let opts = McpOptions {
            profile: "builder".into(),
            include: None,
            exclude: None,
            mode: "hybrid".into(),
            name: "minductor".into(),
            http: true,
            bind: "127.0.0.1".into(),
            port: 8765,
            token: Some("secret".into()),
            session: None,
            read_only: false,
            rate_limit: None,
        };
        let daemon = DaemonClient::new(minductor_protocol::DaemonDiscovery {
            protocol_version: 1,
            version: "test".into(),
            pid: 1,
            host: "127.0.0.1".into(),
            http_port: 1,
            token: "t".into(),
            started_at: 0,
        })
        .unwrap();
        // Build a minimal Server-like state without contacting daemon by using
        // the struct directly (tests inside this module can construct it).
        let server = Server {
            opts,
            include: Vec::new(),
            exclude: Vec::new(),
            mode: "hybrid".into(),
            daemon,
            tools: Vec::new(),
            exposed: HashMap::new(),
        };
        let state = HttpState {
            server: Arc::new(server),
            token: Some("secret".into()),
            sessions: Mutex::new(HashMap::new()),
        };
        let mut headers = HeaderMap::new();
        assert!(check_http_auth(&state, &headers).is_err());
        headers.insert(header::AUTHORIZATION, "Bearer wrong".parse().unwrap());
        assert!(check_http_auth(&state, &headers).is_err());
        headers.insert(header::AUTHORIZATION, "Bearer secret".parse().unwrap());
        assert!(check_http_auth(&state, &headers).is_ok());
    }
}
