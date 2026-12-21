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
                    "instructions": "Minductor exposes Mindustry control tools. Search first with api_search, inspect a tool with api_describe, then execute with api_invoke (or call directly exposed tools). Profiles and mode are fixed by server launch arguments."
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
        "resources/list" => Some(rpc_result(id, json!({"resources": []}))),
        "prompts/list" => Some(rpc_result(id, json!({"prompts": []}))),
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
