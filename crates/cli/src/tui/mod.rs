//! Interactive human debug console (`minductor tui`).

pub mod core;
mod ui;

use anyhow::{Context, Result};
use base64::Engine;
use crossterm::cursor::{Hide, Show};
use crossterm::event::{DisableMouseCapture, EnableMouseCapture, Event, KeyEventKind};
use crossterm::execute;
use crossterm::terminal::{
    disable_raw_mode, enable_raw_mode, EnterAlternateScreen, LeaveAlternateScreen,
};
use futures_util::StreamExt;
use minductor_client::{ensure_daemon, DaemonClient};
use minductor_protocol::{ToolCallRequest, ToolResult, ToolSpec};
use ratatui::backend::CrosstermBackend;
use ratatui::Terminal;
use serde_json::json;
use std::io::{IsTerminal, Stdout, Write};
use std::time::Duration;
use tokio::sync::mpsc::{self, UnboundedSender};

use self::core::{
    artifacts_dir, format_utc_stamp, parse_area, App, Msg, PendingCall, RefreshResult,
    StreamStatus, TuiOptions, ViewState,
};
use self::ui::draw_ui;

struct TerminalGuard {
    terminal: Terminal<CrosstermBackend<Stdout>>,
}

impl TerminalGuard {
    fn enter() -> Result<Self> {
        let previous_hook = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            restore_terminal();
            previous_hook(info);
        }));
        enable_raw_mode().context("enable raw mode")?;
        let mut out = std::io::stdout();
        execute!(out, EnterAlternateScreen, EnableMouseCapture, Hide)
            .context("enter alternate screen")?;
        let backend = CrosstermBackend::new(std::io::stdout());
        let terminal = Terminal::new(backend).context("create terminal")?;
        Ok(Self { terminal })
    }
}

fn restore_terminal() {
    let _ = disable_raw_mode();
    let mut out = std::io::stdout();
    let _ = execute!(out, DisableMouseCapture, LeaveAlternateScreen, Show);
    let _ = out.flush();
}

impl Drop for TerminalGuard {
    fn drop(&mut self) {
        restore_terminal();
    }
}

#[derive(Clone, Debug)]
struct RefreshRequest {
    seq: u64,
    view: Option<(i32, i32, i32, i32)>,
    width: i32,
    height: i32,
    want_tools: bool,
}

async fn call_tool(
    daemon: &DaemonClient,
    name: &str,
    args: serde_json::Value,
) -> Result<ToolResult, String> {
    let req = ToolCallRequest {
        name: name.to_string(),
        args,
        profile: None,
        include: None,
        exclude: None,
        session: None,
    };
    match tokio::time::timeout(Duration::from_secs(5), daemon.tool_call(&req)).await {
        Ok(Ok(res)) => Ok(res),
        Ok(Err(e)) => Err(e.to_string()),
        Err(_) => Err(format!("{name} timed out after 5s")),
    }
}

fn compute_view(
    state: &serde_json::Value,
    requested: Option<(i32, i32, i32, i32)>,
    width: i32,
    height: i32,
    map_w: i32,
    map_h: i32,
) -> (i32, i32, i32, i32) {
    let max_w = map_w.clamp(1, 160);
    let max_h = map_h.clamp(1, 100);
    if let Some((rx, ry, rw, rh)) = requested {
        let mut w = rw.clamp(1, max_w);
        let mut h = rh.clamp(1, max_h);
        while w * h > 32768 && h > 1 {
            h -= 1;
        }
        while w * h > 32768 && w > 1 {
            w -= 1;
        }
        let x = rx.clamp(0, (map_w - w).max(0));
        let y = ry.clamp(0, (map_h - h).max(0));
        return (x, y, w, h);
    }
    let w = width.clamp(1, max_w);
    let mut h = height.clamp(1, max_h);
    while w * h > 32768 && h > 1 {
        h -= 1;
    }
    let (cx, cy) = state
        .get("assistant")
        .and_then(|a| {
            let x = a.get("x")?.as_f64()?;
            let y = a.get("y")?.as_f64()?;
            Some((x.floor() as i32, y.floor() as i32))
        })
        .or_else(|| {
            let c = state.get("core")?;
            let x = c.get("x")?.as_i64()? as i32;
            let y = c.get("y")?.as_i64()? as i32;
            let size = c.get("size").and_then(|v| v.as_i64()).unwrap_or(1) as i32;
            Some((x + size / 2, y + size / 2))
        })
        .unwrap_or((map_w / 2, map_h / 2));
    let x = (cx - w / 2).clamp(0, (map_w - w).max(0));
    let y = (cy - h / 2).clamp(0, (map_h - h).max(0));
    (x, y, w, h)
}

async fn do_refresh(daemon: DaemonClient, req: RefreshRequest) -> RefreshResult {
    let mut res = RefreshResult {
        seq: req.seq,
        daemon_connected: false,
        mod_connected: false,
        health_error: None,
        state: None,
        area: None,
        actions: None,
        tools: None,
        used_view: None,
        last_error: None,
    };

    let health = match tokio::time::timeout(Duration::from_secs(4), daemon.health()).await {
        Ok(Ok(v)) => v,
        Ok(Err(e)) => {
            res.health_error = Some(e.to_string());
            return res;
        }
        Err(_) => {
            res.health_error = Some("daemon health request timed out".to_string());
            return res;
        }
    };
    res.daemon_connected = true;

    if req.want_tools {
        if let Ok(Ok(v)) =
            tokio::time::timeout(Duration::from_secs(4), daemon.tools(None, &[], &[])).await
        {
            if let Some(arr) = v.get("tools").and_then(|x| x.as_array()) {
                let mut tools = Vec::new();
                for item in arr {
                    if let Ok(t) = serde_json::from_value::<ToolSpec>(item.clone()) {
                        tools.push(t);
                    }
                }
                if !tools.is_empty() {
                    res.tools = Some(tools);
                }
            }
        }
    }

    let connected = health
        .pointer("/mod/connected")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    res.mod_connected = connected;
    if !connected {
        res.health_error = health
            .pointer("/mod/error")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string())
            .or_else(|| Some("mod bridge is not connected".to_string()));
        return res;
    }

    match call_tool(&daemon, "game.get_state", json!({})).await {
        Ok(result) => {
            let state = result.data;
            let in_game = state
                .get("inGame")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            if in_game {
                let map_w = state
                    .pointer("/map/width")
                    .and_then(|v| v.as_i64())
                    .unwrap_or(256) as i32;
                let map_h = state
                    .pointer("/map/height")
                    .and_then(|v| v.as_i64())
                    .unwrap_or(256) as i32;
                if map_w > 0 && map_h > 0 {
                    let (x, y, w, h) =
                        compute_view(&state, req.view, req.width, req.height, map_w, map_h);
                    res.used_view = Some((x, y, w, h));
                    match call_tool(
                        &daemon,
                        "world.query_area",
                        json!({
                            "x": x, "y": y, "w": w, "h": h,
                            "tiles": true, "buildings": true, "units": true
                        }),
                    )
                    .await
                    {
                        Ok(area_result) => {
                            res.area = Some(parse_area(&area_result.data));
                        }
                        Err(e) => {
                            res.last_error = Some(format!("world.query_area: {e}"));
                        }
                    }
                }
            }
            if let Ok(actions_result) = call_tool(&daemon, "action.list", json!({})).await {
                res.actions = actions_result
                    .data
                    .get("actions")
                    .and_then(|v| v.as_array())
                    .cloned();
            }
            res.state = Some(state);
        }
        Err(e) => {
            res.last_error = Some(format!("game.get_state: {e}"));
        }
    }
    res
}

fn spawn_refresh(app: &mut App, tx: &UnboundedSender<Msg>) {
    if app.refreshing {
        app.pending_refresh = true;
        return;
    }
    app.refreshing = true;
    app.pending_refresh = false;
    app.seq += 1;
    let req = RefreshRequest {
        seq: app.seq,
        view: if app.view_initialized {
            Some((app.view.x, app.view.y, app.view.w, app.view.h))
        } else {
            None
        },
        width: app.opts.width,
        height: app.opts.height,
        want_tools: app.tools.is_empty(),
    };
    let daemon = app.daemon.clone();
    let tx = tx.clone();
    tokio::spawn(async move {
        let res = do_refresh(daemon, req).await;
        let _ = tx.send(Msg::Refresh(res));
    });
}

fn spawn_pending_call(daemon: &DaemonClient, tx: &UnboundedSender<Msg>, call: PendingCall) {
    match call {
        PendingCall::Tool {
            name,
            args,
            label,
            show_popup,
        } => {
            let daemon = daemon.clone();
            let tx = tx.clone();
            tokio::spawn(async move {
                let result = call_tool(&daemon, &name, args).await;
                let _ = tx.send(Msg::ToolDone {
                    label,
                    result,
                    show_popup,
                });
            });
        }
        PendingCall::SaveRender { view } => {
            let daemon = daemon.clone();
            let tx = tx.clone();
            tokio::spawn(async move {
                let result = save_render_task(&daemon, view).await;
                let _ = tx.send(Msg::RenderSaved { result });
            });
        }
    }
}

async fn save_render_task(daemon: &DaemonClient, view: ViewState) -> Result<Vec<String>, String> {
    let dir = artifacts_dir();
    std::fs::create_dir_all(&dir).map_err(|e| format!("create {}: {e}", dir.display()))?;
    let stamp = format_utc_stamp();
    let base = format!("tui-map-{stamp}");
    let max_dim = view.w.max(view.h).max(1);
    let scale = ((1600 / max_dim).clamp(4, 32)) as u32;

    let common = |format: &str| {
        json!({
            "x": view.x, "y": view.y, "w": view.w, "h": view.h,
            "scale": scale, "format": format, "grid": false, "highlightAssistant": true
        })
    };

    let mut saved = Vec::new();

    let png_res = call_tool(daemon, "view.render_map", common("png")).await?;
    let image = png_res
        .image
        .ok_or_else(|| "view.render_map PNG returned no image".to_string())?;
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(&image.data)
        .map_err(|e| format!("decode PNG base64: {e}"))?;
    let png_path = dir.join(format!("{base}.png"));
    std::fs::write(&png_path, bytes).map_err(|e| format!("write {}: {e}", png_path.display()))?;
    saved.push(png_path.display().to_string());

    let svg_res = call_tool(daemon, "view.render_map", common("svg")).await?;
    let svg = svg_res
        .data
        .get("svg")
        .and_then(|v| v.as_str())
        .ok_or_else(|| "view.render_map SVG returned no svg data".to_string())?;
    let svg_path = dir.join(format!("{base}.svg"));
    std::fs::write(&svg_path, svg).map_err(|e| format!("write {}: {e}", svg_path.display()))?;
    saved.push(svg_path.display().to_string());

    let ascii_res = call_tool(daemon, "view.render_map", common("ascii")).await?;
    let ascii = ascii_res
        .data
        .get("ascii")
        .and_then(|v| v.as_str())
        .ok_or_else(|| "view.render_map ASCII returned no ascii data".to_string())?;
    let txt_path = dir.join(format!("{base}.txt"));
    std::fs::write(&txt_path, format!("{ascii}\n"))
        .map_err(|e| format!("write {}: {e}", txt_path.display()))?;
    saved.push(txt_path.display().to_string());

    Ok(saved)
}

async fn stream_task(daemon: DaemonClient, tx: UnboundedSender<Msg>) {
    let mut since: i64 = 0;
    let mut backoff_ms: u64 = 500;
    loop {
        let _ = tx.send(Msg::StreamStatus(StreamStatus::Connecting));
        match daemon.open_stream(since, "", 5000, 0).await {
            Ok(resp) => {
                let _ = tx.send(Msg::StreamStatus(StreamStatus::Connected));
                backoff_ms = 500;
                let mut stream = resp.bytes_stream();
                let mut buf: Vec<u8> = Vec::new();
                let mut reason = "stream closed".to_string();
                while let Some(chunk) = stream.next().await {
                    match chunk {
                        Ok(bytes) => {
                            buf.extend_from_slice(&bytes);
                            while let Some(pos) = buf.iter().position(|b| *b == b'\n') {
                                let line: Vec<u8> = buf.drain(..=pos).collect();
                                let text = String::from_utf8_lossy(&line);
                                let trimmed = text.trim();
                                if trimmed.is_empty() {
                                    continue;
                                }
                                if let Ok(value) =
                                    serde_json::from_str::<serde_json::Value>(trimmed)
                                {
                                    if let Some(seq) = value.get("seq").and_then(|v| v.as_i64()) {
                                        if seq > since {
                                            since = seq;
                                        }
                                    }
                                    let _ = tx.send(Msg::StreamEvent(value));
                                }
                            }
                        }
                        Err(e) => {
                            reason = e.to_string();
                            break;
                        }
                    }
                }
                let _ = tx.send(Msg::StreamStatus(StreamStatus::Reconnecting(reason)));
            }
            Err(e) => {
                let _ = tx.send(Msg::StreamStatus(StreamStatus::Reconnecting(e.to_string())));
            }
        }
        tokio::time::sleep(Duration::from_millis(backoff_ms)).await;
        backoff_ms = (backoff_ms * 2).min(5000);
    }
}

pub async fn run_tui(opts: TuiOptions) -> Result<()> {
    if !std::io::stdin().is_terminal() || !std::io::stdout().is_terminal() {
        anyhow::bail!(
            "minductor tui requires an interactive terminal (TTY); stdin and stdout must be a TTY"
        );
    }
    let opts = opts.sanitized();
    let daemon = ensure_daemon().await.context("ensure daemon")?;
    let mut guard = TerminalGuard::enter()?;
    let (tx, mut rx) = mpsc::unbounded_channel::<Msg>();

    let input_tx = tx.clone();
    std::thread::spawn(move || {
        while let Ok(event) = crossterm::event::read() {
            if input_tx.send(Msg::Input(event)).is_err() {
                break;
            }
        }
    });

    let stream_handle = {
        let daemon = daemon.clone();
        let tx = tx.clone();
        tokio::spawn(async move {
            stream_task(daemon, tx).await;
        })
    };

    let mut app = App::new(opts, daemon);
    spawn_refresh(&mut app, &tx);
    let mut tick = tokio::time::interval(Duration::from_millis(app.opts.refresh_ms));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

    let loop_result: Result<()> = async {
        loop {
            guard.terminal.draw(|frame| draw_ui(frame, &app))?;
            tokio::select! {
                biased;
                maybe = rx.recv() => {
                    let Some(msg) = maybe else { break };
                    match msg {
                        Msg::Input(event) => {
                            let outcome = match event {
                                Event::Key(key) if key.kind != KeyEventKind::Release => {
                                    app.handle_key(key)
                                }
                                Event::Mouse(mouse) => {
                                    let (w, h) = crossterm::terminal::size().unwrap_or((120, 40));
                                    let area = ratatui::layout::Rect::new(0, 0, w, h);
                                    app.handle_mouse(mouse, area)
                                }
                                _ => Default::default(),
                            };
                            if outcome.quit {
                                break;
                            }
                            for call in outcome.calls {
                                spawn_pending_call(&app.daemon, &tx, call);
                            }
                            if outcome.refresh {
                                spawn_refresh(&mut app, &tx);
                            }
                        }
                        Msg::Refresh(result) => {
                            app.apply_refresh(result);
                            if app.pending_refresh {
                                app.pending_refresh = false;
                                spawn_refresh(&mut app, &tx);
                            }
                            if app.take_refresh_request() {
                                spawn_refresh(&mut app, &tx);
                            }
                        }
                        Msg::StreamStatus(status) => {
                            app.stream_status = status;
                        }
                        Msg::StreamEvent(value) => {
                            app.push_event(value);
                        }
                        Msg::ToolDone { label, result, show_popup } => {
                            app.on_tool_done(label, result, show_popup);
                            if app.take_refresh_request() {
                                spawn_refresh(&mut app, &tx);
                            }
                        }
                        Msg::RenderSaved { result } => {
                            app.on_render_saved(result);
                        }
                    }
                }
                _ = tick.tick() => {
                    if !app.refreshing {
                        spawn_refresh(&mut app, &tx);
                    }
                }
                _ = tokio::signal::ctrl_c() => {
                    break;
                }
            }
        }
        Ok(())
    }
    .await;

    stream_handle.abort();
    drop(guard);
    loop_result
}

#[cfg(test)]
mod tests;
