use anyhow::{anyhow, Context, Result};
use base64::Engine;
use clap::{Parser, Subcommand};
use futures_util::StreamExt;
use minductor_client::{ensure_daemon, DaemonClient, ModClient};
use minductor_protocol::{
    default_bridge_discovery, default_daemon_discovery, BridgeDiscovery, DaemonDiscovery,
    ToolCallRequest,
};
use serde_json::{json, Value};
use std::path::PathBuf;

mod tui;

#[derive(Parser)]
#[command(
    name = "minductor",
    version,
    about = "Minductor CLI: Mindustry agent control plane"
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Run the minductor daemon in the foreground
    Daemon {
        #[arg(long)]
        port: Option<u16>,
        #[arg(long)]
        bind: Option<String>,
        #[arg(long)]
        discovery: Option<PathBuf>,
        /// Run read-only (write/admin tools return 403 read_only)
        #[arg(long)]
        read_only: bool,
        /// Rate limit tool calls: <requests>/<seconds>
        #[arg(long)]
        rate_limit: Option<String>,
        /// Comma-separated bridge discovery paths (multi-session routing)
        #[arg(long)]
        bridges: Option<String>,
        /// Directory scanned for *.json bridge discoveries (hot reload)
        #[arg(long)]
        bridges_dir: Option<PathBuf>,
    },
    /// List/refresh connected bridge sessions
    Sessions {
        #[arg(long)]
        json: bool,
        /// Trigger POST /v1/sessions/refresh before listing
        #[arg(long)]
        refresh: bool,
    },
    /// Show daemon and mod status
    Status {
        #[arg(long)]
        json: bool,
    },
    /// Check local environment and services
    Doctor,
    /// Search and invoke daemon tools
    Api {
        #[command(subcommand)]
        command: ApiCommand,
    },
    /// Shortcut for game.get_state
    State {
        #[arg(long)]
        json: bool,
        /// Optional bridge session id/discovery stem
        #[arg(long)]
        session: Option<String>,
    },
    /// Render a schematic map view
    View {
        #[command(subcommand)]
        command: ViewCommand,
    },
    /// Interactive human debug console (TUI)
    Tui {
        /// Refresh interval in milliseconds (100..5000)
        #[arg(long, default_value_t = 400, value_parser = clap::value_parser!(u64).range(100..=5000))]
        refresh_ms: u64,
        /// Initial viewport width in tiles
        #[arg(long, default_value_t = 36)]
        width: i32,
        /// Initial viewport height in tiles
        #[arg(long, default_value_t = 22)]
        height: i32,
    },
    /// Run the MCP server (stdio by default, or Streamable HTTP with --http)
    Mcp {
        #[command(flatten)]
        opts: minductor_mcp::McpOptions,
    },
    /// Ensure daemon is running and report mod availability
    Up {
        /// Start daemon in read-only mode when spawning
        #[arg(long)]
        read_only: bool,
        /// Daemon rate limit <requests>/<seconds> when spawning
        #[arg(long)]
        rate_limit: Option<String>,
    },
    /// Stop the daemon using its discovery pid
    Down,
}

#[derive(Subcommand)]
enum ApiCommand {
    /// Search tools by keyword
    Search {
        query: String,
        #[arg(long)]
        category: Option<String>,
        #[arg(long)]
        limit: Option<usize>,
        #[arg(long)]
        json: bool,
    },
    /// Describe a tool
    Describe {
        name: String,
        #[arg(long)]
        json: bool,
    },
    /// Call a tool
    Call {
        name: String,
        #[arg(long)]
        args: Option<String>,
        #[arg(long)]
        args_file: Option<PathBuf>,
        #[arg(long)]
        json: bool,
        #[arg(long)]
        out: Option<PathBuf>,
        /// Optional bridge session id/discovery stem
        #[arg(long)]
        session: Option<String>,
    },
    /// Stream events from the daemon
    Watch {
        #[arg(long)]
        types: Option<String>,
        #[arg(long, default_value_t = -1)]
        since: i64,
        #[arg(long)]
        json: bool,
        #[arg(long, default_value_t = 0)]
        max_seconds: i64,
        #[arg(long, default_value_t = 10000)]
        heartbeat_ms: i64,
        /// Optional bridge session id/discovery stem
        #[arg(long)]
        session: Option<String>,
    },
}

#[derive(Subcommand)]
enum ViewCommand {
    /// Render a map view to a file
    Render {
        #[arg(long)]
        x: Option<i32>,
        #[arg(long)]
        y: Option<i32>,
        #[arg(long)]
        w: Option<i32>,
        #[arg(long)]
        h: Option<i32>,
        #[arg(long)]
        scale: Option<u32>,
        #[arg(long, default_value = "png")]
        format: String,
        #[arg(long)]
        grid: bool,
        #[arg(long)]
        out: Option<PathBuf>,
        /// Optional bridge session id/discovery stem
        #[arg(long)]
        session: Option<String>,
    },
}

#[tokio::main]
async fn main() {
    let cli = Cli::parse();
    if let Err(err) = run(cli).await {
        eprintln!("error: {err:#}");
        std::process::exit(1);
    }
}

async fn run(cli: Cli) -> Result<()> {
    match cli.command {
        Command::Daemon {
            port,
            bind,
            discovery,
            read_only,
            rate_limit,
            bridges,
            bridges_dir,
        } => {
            let mut opts = minductor_daemon::DaemonOptions::default();
            if let Some(p) = port {
                opts.port = p;
            }
            if let Some(b) = bind {
                opts.bind = b;
            }
            if let Some(d) = discovery {
                opts.discovery_path = d;
            }
            if read_only {
                opts.read_only = true;
            }
            if let Some(rl) = rate_limit {
                opts.rate_limit = Some(rl);
            }
            if let Some(list) = bridges {
                opts.bridges = list
                    .split(',')
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(PathBuf::from)
                    .collect();
            }
            if let Some(dir) = bridges_dir {
                opts.bridges_dir = Some(dir);
            }
            minductor_daemon::run_daemon(opts).await?;
            Ok(())
        }
        Command::Sessions { json, refresh } => {
            let daemon = ensure_daemon().await?;
            if refresh {
                let report = daemon.refresh_sessions().await?;
                if json {
                    println!("{}", serde_json::to_string_pretty(&report)?);
                    return Ok(());
                }
                let added = report
                    .pointer("/refresh/added")
                    .and_then(|v| v.as_array())
                    .map(|a| a.len())
                    .unwrap_or(0);
                let removed = report
                    .pointer("/refresh/removed")
                    .and_then(|v| v.as_array())
                    .map(|a| a.len())
                    .unwrap_or(0);
                let updated = report
                    .pointer("/refresh/updated")
                    .and_then(|v| v.as_array())
                    .map(|a| a.len())
                    .unwrap_or(0);
                println!(
                    "sessions refreshed: +{added} -{removed} ~{updated} (total {})",
                    report.get("count").and_then(|v| v.as_u64()).unwrap_or(0)
                );
            }
            let value = daemon.sessions().await?;
            if json {
                println!("{}", serde_json::to_string_pretty(&value)?);
            } else {
                let count = value.get("count").and_then(|v| v.as_u64()).unwrap_or(0);
                let default_id = value
                    .get("defaultSession")
                    .and_then(|v| v.as_str())
                    .unwrap_or("?");
                println!("sessions: {count} (default={default_id})");
                if let Some(sessions) = value.get("sessions").and_then(|v| v.as_array()) {
                    for s in sessions {
                        let id = s.get("id").and_then(|v| v.as_str()).unwrap_or("?");
                        let sid = s.get("sessionId").and_then(|v| v.as_str()).unwrap_or("-");
                        let connected = s
                            .get("connected")
                            .and_then(|v| v.as_bool())
                            .unwrap_or(false);
                        let map = s.get("map").and_then(|v| v.as_str()).unwrap_or("-");
                        let mode = s.get("mode").and_then(|v| v.as_str()).unwrap_or("-");
                        let pid = s.get("pid").and_then(|v| v.as_u64()).unwrap_or(0);
                        let primary = if s.get("primary").and_then(|v| v.as_bool()).unwrap_or(false)
                        {
                            "*"
                        } else {
                            " "
                        };
                        println!("{primary} {id} sessionId={sid} connected={connected} map={map} mode={mode} pid={pid}");
                    }
                }
            }
            Ok(())
        }
        Command::Status { json } => {
            let daemon = ensure_daemon().await.context("ensure daemon")?;
            let health = daemon.health().await.context("daemon health")?;
            if json {
                println!("{}", serde_json::to_string_pretty(&health)?);
                return Ok(());
            }
            let pid = health
                .pointer("/daemon/pid")
                .and_then(|v| v.as_u64())
                .unwrap_or(0);
            let ver = health
                .pointer("/daemon/version")
                .and_then(|v| v.as_str())
                .unwrap_or("?");
            let uptime = health
                .pointer("/daemon/uptimeSeconds")
                .and_then(|v| v.as_u64())
                .unwrap_or(0);
            println!("daemon: ok pid={pid} version={ver} uptime={uptime}s");
            let connected = health
                .pointer("/mod/connected")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            if connected {
                let mh = health
                    .pointer("/mod/health")
                    .cloned()
                    .unwrap_or(Value::Null);
                let in_game = mh.get("inGame").and_then(|v| v.as_bool()).unwrap_or(false);
                let map = mh.get("gameVersion").and_then(|v| v.as_str()).unwrap_or("");
                let tick = mh.get("tick").and_then(|v| v.as_i64()).unwrap_or(-1);
                let mode = mh.get("mode").and_then(|v| v.as_str()).unwrap_or("");
                let paused = mh.get("paused").and_then(|v| v.as_bool()).unwrap_or(false);
                println!(
                    "mod: connected inGame={in_game} map={map} mode={mode} tick={tick} paused={paused}"
                );
            } else {
                let err = health
                    .pointer("/mod/error")
                    .and_then(|v| v.as_str())
                    .unwrap_or("mod not connected");
                println!("mod: disconnected ({err})");
            }
            Ok(())
        }
        Command::Doctor => run_doctor().await,
        Command::Api { command } => run_api(command).await,
        Command::State { json, session } => {
            let daemon = ensure_daemon().await?;
            let result = daemon
                .tool_call(&ToolCallRequest {
                    name: "game.get_state".into(),
                    args: json!({}),
                    profile: None,
                    include: None,
                    exclude: None,
                    session,
                })
                .await?;
            if json {
                println!("{}", serde_json::to_string_pretty(&result)?);
            } else {
                println!("{}", result.text);
                if !result.data.is_null() {
                    println!("{}", serde_json::to_string_pretty(&result.data)?);
                }
            }
            Ok(())
        }
        Command::View { command } => run_view(command).await,
        Command::Tui {
            refresh_ms,
            width,
            height,
        } => {
            tui::run_tui(tui::core::TuiOptions {
                refresh_ms,
                width,
                height,
            })
            .await
        }
        Command::Mcp { opts } => minductor_mcp::run(opts).await,
        Command::Up {
            read_only,
            rate_limit,
        } => {
            if read_only {
                std::env::set_var("MINDUCTOR_DAEMON_READ_ONLY", "1");
            }
            if let Some(rl) = rate_limit {
                std::env::set_var("MINDUCTOR_DAEMON_RATE_LIMIT", rl);
            }
            let daemon = ensure_daemon().await?;
            let health = daemon.health().await?;
            let pid = health
                .pointer("/daemon/pid")
                .and_then(|v| v.as_u64())
                .unwrap_or(0);
            println!("daemon: ok pid={pid}");
            let mut connected = false;
            for attempt in 0..4 {
                match ModClient::from_env() {
                    Ok(modc) => match modc.health().await {
                        Ok(h) => {
                            connected = true;
                            let map = h.get("gameVersion").and_then(|v| v.as_str()).unwrap_or("");
                            let mode = h.get("mode").and_then(|v| v.as_str()).unwrap_or("");
                            println!("mod: connected map={map} mode={mode}");
                            break;
                        }
                        Err(e) => {
                            if attempt == 3 {
                                eprintln!("mod: not reachable ({e})");
                            }
                        }
                    },
                    Err(e) => {
                        if attempt == 3 {
                            eprintln!("mod: not reachable ({e})");
                        }
                    }
                }
                if attempt < 3 {
                    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
                }
            }
            if !connected {
                eprintln!(
                    "hint: start the modded server with scripts/start-server.sh or run the Mindustry mod manually, then retry `minductor status`"
                );
            }
            Ok(())
        }
        Command::Down => {
            let path = default_daemon_discovery();
            if !path.exists() {
                println!("daemon: not running (no discovery at {})", path.display());
                return Ok(());
            }
            let disc: DaemonDiscovery = serde_json::from_str(
                &std::fs::read_to_string(&path)
                    .with_context(|| format!("read {}", path.display()))?,
            )
            .with_context(|| format!("parse {}", path.display()))?;
            let pid = disc.pid;
            if pid <= 1 {
                return Err(anyhow!("invalid daemon pid {} in discovery", disc.pid));
            }
            #[cfg(unix)]
            let signalled = {
                let rc = unsafe { libc::kill(pid as i32, libc::SIGTERM) };
                if rc != 0 {
                    let err = std::io::Error::last_os_error();
                    println!("daemon: pid {pid} not signalled ({err}); removing stale discovery");
                    false
                } else {
                    println!("daemon: sent SIGTERM to pid {pid}");
                    true
                }
            };
            #[cfg(windows)]
            let signalled = {
                let ok = std::process::Command::new("taskkill")
                    .args(["/PID", &pid.to_string(), "/T", "/F"])
                    .stdout(std::process::Stdio::null())
                    .stderr(std::process::Stdio::null())
                    .status()
                    .map(|status| status.success())
                    .unwrap_or(false);
                if ok {
                    println!("daemon: terminated pid {pid}");
                } else {
                    println!("daemon: pid {pid} not signalled; removing stale discovery");
                }
                ok
            };
            #[cfg(not(any(unix, windows)))]
            let signalled = {
                println!("daemon: pid {pid} cannot be signalled on this platform; removing stale discovery");
                false
            };
            if !signalled {
                let _ = std::fs::remove_file(&path);
                return Ok(());
            }
            for _ in 0..20 {
                tokio::time::sleep(std::time::Duration::from_millis(100)).await;
                if !path.exists() {
                    break;
                }
            }
            Ok(())
        }
    }
}

async fn run_api(command: ApiCommand) -> Result<()> {
    let daemon = ensure_daemon().await?;
    match command {
        ApiCommand::Search {
            query,
            category,
            limit,
            json,
        } => {
            let value = daemon
                .search(&query, category.as_deref(), limit, None, &[], &[])
                .await?;
            if json {
                println!("{}", serde_json::to_string_pretty(&value)?);
            } else if let Some(hits) = value.get("hits").and_then(|v| v.as_array()) {
                if hits.is_empty() {
                    println!("no matches for '{query}'");
                }
                for hit in hits {
                    let name = hit.get("name").and_then(|v| v.as_str()).unwrap_or("?");
                    let cat = hit.get("category").and_then(|v| v.as_str()).unwrap_or("");
                    let risk = hit.get("risk").and_then(|v| v.as_str()).unwrap_or("");
                    let summary = hit.get("summary").and_then(|v| v.as_str()).unwrap_or("");
                    let score = hit.get("score").and_then(|v| v.as_i64()).unwrap_or(0);
                    println!("{name} [{cat}/{risk}] ({score}) - {summary}");
                }
            }
            Ok(())
        }
        ApiCommand::Describe { name, json } => {
            let value = daemon.tool_describe(&name).await?;
            if json {
                println!("{}", serde_json::to_string_pretty(&value)?);
            } else if let Some(tool) = value.get("tool") {
                let name = tool.get("name").and_then(|v| v.as_str()).unwrap_or("?");
                let cat = tool.get("category").and_then(|v| v.as_str()).unwrap_or("");
                let risk = tool.get("risk").and_then(|v| v.as_str()).unwrap_or("");
                println!("{name} [{cat}/{risk}]");
                println!(
                    "summary: {}",
                    tool.get("summary").and_then(|v| v.as_str()).unwrap_or("")
                );
                println!(
                    "description: {}",
                    tool.get("description")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                );
                println!(
                    "inputSchema: {}",
                    serde_json::to_string_pretty(tool.get("inputSchema").unwrap_or(&Value::Null))?
                );
            } else {
                println!("{}", serde_json::to_string_pretty(&value)?);
            }
            Ok(())
        }
        ApiCommand::Call {
            name,
            args,
            args_file,
            json,
            out,
            session,
        } => {
            let args_value = if let Some(path) = args_file {
                let text = std::fs::read_to_string(&path)
                    .with_context(|| format!("read args file {}", path.display()))?;
                serde_json::from_str::<Value>(&text).context("parse args file JSON")?
            } else if let Some(raw) = args {
                serde_json::from_str::<Value>(&raw).context("parse --args JSON")?
            } else {
                json!({})
            };
            let result = daemon
                .tool_call(&ToolCallRequest {
                    name,
                    args: args_value,
                    profile: None,
                    include: None,
                    exclude: None,
                    session,
                })
                .await?;
            if let Some(out_path) = out {
                if let Some(image) = &result.image {
                    let bytes = base64::engine::general_purpose::STANDARD
                        .decode(&image.data)
                        .context("decode image base64")?;
                    std::fs::write(&out_path, bytes)
                        .with_context(|| format!("write {}", out_path.display()))?;
                } else {
                    let mut body = result.text.clone();
                    if !result.data.is_null() {
                        body.push('\n');
                        body.push_str(&serde_json::to_string_pretty(&result.data)?);
                    }
                    body.push('\n');
                    std::fs::write(&out_path, body)
                        .with_context(|| format!("write {}", out_path.display()))?;
                }
                println!("saved to {}", out_path.display());
                if json {
                    println!("{}", serde_json::to_string_pretty(&result)?);
                }
            } else if json {
                println!("{}", serde_json::to_string_pretty(&result)?);
            } else {
                println!("{}", result.text);
                if !result.data.is_null() && result.data != json!({}) {
                    println!("{}", serde_json::to_string_pretty(&result.data)?);
                }
                if let Some(image) = &result.image {
                    println!("[image {} {} bytes]", image.mime_type, image.data.len());
                }
            }
            Ok(())
        }
        ApiCommand::Watch {
            types,
            since,
            json,
            max_seconds,
            heartbeat_ms,
            session,
        } => {
            let resp = daemon
                .open_stream_session(
                    session.as_deref(),
                    since,
                    types.as_deref().unwrap_or(""),
                    heartbeat_ms,
                    max_seconds,
                )
                .await?;
            let mut stream = resp.bytes_stream();
            let mut buf = Vec::new();
            while let Some(chunk) = stream.next().await {
                let chunk = chunk.context("read stream")?;
                buf.extend_from_slice(&chunk);
                while let Some(pos) = buf.iter().position(|b| *b == b'\n') {
                    let line: Vec<u8> = buf.drain(..=pos).collect();
                    let text = String::from_utf8_lossy(&line);
                    let trimmed = text.trim();
                    if trimmed.is_empty() {
                        continue;
                    }
                    if json {
                        println!("{trimmed}");
                    } else if let Ok(v) = serde_json::from_str::<Value>(trimmed) {
                        let seq = v.get("seq").and_then(|x| x.as_i64()).unwrap_or(0);
                        let typ = v.get("type").and_then(|x| x.as_str()).unwrap_or("?");
                        let ts = v.get("ts").and_then(|x| x.as_i64()).unwrap_or(0);
                        let data = v.get("data").cloned().unwrap_or_else(|| json!({}));
                        println!("#{seq} {typ} ts={ts} {}", serde_json::to_string(&data)?);
                    } else {
                        println!("{trimmed}");
                    }
                }
            }
            Ok(())
        }
    }
}

async fn run_view(command: ViewCommand) -> Result<()> {
    match command {
        ViewCommand::Render {
            x,
            y,
            w,
            h,
            scale,
            format,
            grid,
            out,
            session,
        } => {
            let daemon = ensure_daemon().await?;
            let mut args = json!({
                "format": format.to_ascii_lowercase(),
                "grid": grid,
                "highlightAssistant": true
            });
            if let Some(v) = x {
                args["x"] = json!(v);
            }
            if let Some(v) = y {
                args["y"] = json!(v);
            }
            if let Some(v) = w {
                args["w"] = json!(v);
            }
            if let Some(v) = h {
                args["h"] = json!(v);
            }
            if let Some(v) = scale {
                args["scale"] = json!(v);
            }
            let result = daemon
                .tool_call(&ToolCallRequest {
                    name: "view.render_map".into(),
                    args,
                    profile: None,
                    include: None,
                    exclude: None,
                    session,
                })
                .await?;
            let fmt = format.to_ascii_lowercase();
            let ext = match fmt.as_str() {
                "svg" => "svg",
                "ascii" | "text" => "txt",
                _ => "png",
            };
            let out_path = out.unwrap_or_else(|| PathBuf::from(format!("minductor-map.{ext}")));
            if fmt == "png" {
                let image = result
                    .image
                    .as_ref()
                    .ok_or_else(|| anyhow!("daemon returned no PNG image"))?;
                let bytes = base64::engine::general_purpose::STANDARD
                    .decode(&image.data)
                    .context("decode PNG base64")?;
                std::fs::write(&out_path, bytes)
                    .with_context(|| format!("write {}", out_path.display()))?;
            } else if fmt == "svg" {
                let svg = result
                    .data
                    .get("svg")
                    .and_then(|v| v.as_str())
                    .ok_or_else(|| anyhow!("daemon returned no SVG data"))?;
                std::fs::write(&out_path, svg)
                    .with_context(|| format!("write {}", out_path.display()))?;
            } else {
                let ascii = result
                    .data
                    .get("ascii")
                    .and_then(|v| v.as_str())
                    .ok_or_else(|| anyhow!("daemon returned no ASCII data"))?;
                std::fs::write(&out_path, format!("{ascii}\n"))
                    .with_context(|| format!("write {}", out_path.display()))?;
            }
            println!("{}", result.text);
            println!("saved to {}", out_path.display());
            Ok(())
        }
    }
}

fn pass(label: &str, ok: bool, detail: &str) -> bool {
    println!(
        "{} {} - {}",
        if ok { "PASS" } else { "FAIL" },
        label,
        detail
    );
    ok
}

async fn run_doctor() -> Result<()> {
    let home = std::env::var("MINDUCTOR_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|_| {
            PathBuf::from(std::env::var("HOME").unwrap_or_else(|_| ".".into()))
                .join(".local/share/minductor")
        });
    let java_home = std::env::var("MINDUCTOR_JAVA_HOME")
        .or_else(|_| std::env::var("JAVA_HOME"))
        .map(PathBuf::from)
        .unwrap_or_else(|_| home.join("tools/jdk-17"));
    let java_bin = java_home.join("bin/java");
    let javac_bin = java_home.join("bin/javac");
    let jdk_ok = pass(
        "jdk17",
        java_bin.is_file() && javac_bin.is_file(),
        &format!("{}", java_home.display()),
    );

    let server_jar = std::env::var("MINDUCTOR_SERVER_JAR")
        .map(PathBuf::from)
        .unwrap_or_else(|_| home.join("mindustry/v160.9/server-release.jar"));
    let server_ok = pass(
        "server-jar",
        server_jar.is_file(),
        &format!("{}", server_jar.display()),
    );

    let mod_jar = std::env::var("MINDUCTOR_MOD_JAR")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from("mod/build/minductor-mod.jar"));
    let mod_jar_ok = pass(
        "mod-jar",
        mod_jar.is_file(),
        &format!("{}", mod_jar.display()),
    );

    let disc_path = default_bridge_discovery();
    let core_ok = jdk_ok && server_ok && mod_jar_ok;
    match std::fs::read_to_string(&disc_path)
        .map_err(|e| e.to_string())
        .and_then(|s| serde_json::from_str::<BridgeDiscovery>(&s).map_err(|e| e.to_string()))
    {
        Ok(_) => match ModClient::from_env() {
            Ok(client) => match client.health().await {
                Ok(h) => {
                    let map = h.get("gameVersion").and_then(|v| v.as_str()).unwrap_or("");
                    let mode = h.get("mode").and_then(|v| v.as_str()).unwrap_or("");
                    pass(
                        "mod-health",
                        true,
                        &format!(
                            "{} inGame={} map={map} mode={mode}",
                            disc_path.display(),
                            h.get("inGame").and_then(|v| v.as_bool()).unwrap_or(false)
                        ),
                    );
                }
                Err(e) => {
                    pass(
                        "mod-health",
                        false,
                        &format!("{}: {e}", disc_path.display()),
                    );
                }
            },
            Err(e) => {
                pass(
                    "mod-health",
                    false,
                    &format!("{}: {e}", disc_path.display()),
                );
            }
        },
        Err(e) => {
            pass(
                "mod-discovery",
                false,
                &format!("{}: {e}", disc_path.display()),
            );
        }
    }
    let daemon_path = default_daemon_discovery();
    match DaemonClient::from_discovery(&daemon_path) {
        Ok(client) => match client.health().await {
            Ok(h) => {
                let pid = h
                    .pointer("/daemon/pid")
                    .and_then(|v| v.as_u64())
                    .unwrap_or(0);
                pass(
                    "daemon-health",
                    true,
                    &format!("{} pid={pid}", daemon_path.display()),
                );
            }
            Err(e) => {
                pass(
                    "daemon-health",
                    false,
                    &format!("{}: {e} (run `minductor up`)", daemon_path.display()),
                );
            }
        },
        Err(e) => {
            pass(
                "daemon-health",
                false,
                &format!("{}: {e} (run `minductor up`)", daemon_path.display()),
            );
        }
    }

    if !core_ok {
        return Err(anyhow!("core dependencies failed"));
    }
    Ok(())
}
