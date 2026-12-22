//! Minimal MCP stdio server for Minductor (newline-delimited JSON-RPC 2.0).

use clap::Args;
use minductor_client::{ensure_daemon, ClientError, DaemonClient};
use minductor_protocol::{ToolCallRequest, ToolResult, ToolSpec};
use serde_json::{json, Value};
use std::collections::HashMap;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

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
    "events.watch",
    "view.render_map",
];

const GUIDE: &str = r#"# Minductor usage guide

Minductor controls Mindustry (v160.8; headless dedicated server is the primary verified target, the same mod also compiles for desktop) through a Java mod bridge, a Rust daemon and this MCP server. The daemon exposes 50+ tools (52 in the current build).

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
- Write actions are **asynchronous operations**: `action.move_to`, `action.build`, `action.deconstruct`, `action.mine`, `action.attack`, `action.follow`, `action.schematic_place`, etc. return `{opId, kind, status, progress, data}`. Poll with `action.get` (`{"opId": "op-1"}`) or watch `op.*` events; cancel with `action.cancel`.
- Typical loop: `game.get_state` -> `world.query_area` around the assistant/core -> choose an action -> poll `action.get` until `done`/`failed` -> verify with `world.get_tile` / `game.get_state` or `view.render_map`.
- `action.get` / `action.cancel` accept `opId` or `op_id`.
- Events: `events.watch` takes `{since?, types?, timeoutMs?, max?}`; `since=-1` means only new events, `since=0` replays the ring buffer. Events are served by the daemon event hub (single upstream mod stream, multi-subscriber ring buffer, sessionId-aware reconnect/gap); responses include `sessionId`. Event types include `world.load`, `wave.start`, `block.built`, `block.broken`, `unit.spawn`, `unit.destroy`, `op.created`, `op.progress`, `op.done`, `op.failed`, `op.cancelled`, `tech.researched`, `factory.plan`.
- Rendering: `view.render_map` returns a PNG image (inline image content) or ASCII/SVG schematic; defaults to a 40x30 viewport centered on the assistant/core. Use `format: "ascii"` for a token-light map or `png` for visual inspection. `view.get_frame` is unsupported on headless servers (501); on the desktop mod it captures the live framebuffer as PNG/JPEG/RGBA.
- mlog: `logic.validate_mlog` checks code; `logic.list_processors` / `logic.get_processor` / `logic.set_code` inspect and program logic processor buildings.
- Schematics: `schematic.export` turns an area into base64 `.msch`; `schematic.info` decodes it; `schematic.place` places it (top-left x,y; default queues BuildPlans for the assistant, `instant: true` requires the server to be started with `MINDUCTOR_ENABLE_DEBUG=1`).
- Economy: `action.withdraw` / `action.deposit` transfer items between a building (default team core) and the assistant; `action.configure` sets sorter/switch configs.
- Repair/research/factories: `action.repair` heals a damaged friendly building via the assistant's native healing; `action.research` checks tech prerequisites/costs (waived in sandbox/infinite resources) and unlocks content; `action.set_factory_plan` selects a UnitFactory/UnitAssembler plan; `entity.get_building` includes enriched power/status/factory queue fields.
- Military: `military.attack` targets a unit/building/position; `military.follow` follows a unit; `military.command_units` commands team units (move/stop/repair/rebuild/mine/assist); `military.set_stance` sets stance.
- Debug tools (`debug.give`, `debug.spawn_unit`, `debug.damage_building`, `debug.set_health`, instant schematic placement) are disabled by default and require the headless server to have `MINDUCTOR_ENABLE_DEBUG=1`; otherwise they return 403 `debug_disabled`.
- `view.get_frame` captures the desktop framebuffer as PNG/JPEG/RGBA via the desktop mod; headless servers return 501 unsupported (use `view.render_map` instead).

## Profiles and modes

MCP launch arguments pick a profile (`--profile core|builder|commander|logic|vision|full|admin`), optional `--include/--exclude` and exposure mode (`--mode search|hybrid|direct`). Only tools allowed by the profile are visible/callable. `admin` adds `debug.*`; `commander` adds `military.*`; `logic` adds `logic.*`; `builder`/`commander` include `schematic.*`; `full`/`admin` include everything except/all including debug.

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

    async fn read_live_tool(&self, name: &str, args: Value) -> Result<String, String> {
        let req = ToolCallRequest {
            name: name.to_string(),
            args,
            profile: Some(self.opts.profile.clone()),
            include: Some(self.include.clone()),
            exclude: Some(self.exclude.clone()),
        };
        let result = self
            .daemon
            .tool_call(&req)
            .await
            .map_err(|e| client_error_text(&e))?;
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

async fn handle_message(server: &Server, msg: &Value) -> Option<Value> {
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
                        "resources": {"subscribe": false, "listChanged": false},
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
                if let Some(resp) = handle_message(&server, item).await {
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
        if let Some(resp) = handle_message(&server, &msg).await {
            stdout.write_all(format!("{}\n", resp).as_bytes()).await?;
            stdout.flush().await?;
        }
    }
    Ok(())
}
