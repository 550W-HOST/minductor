//! Ratatui drawing for the Minductor TUI.

use crate::tui::core::{
    build_lookups, compute_cell, compute_layout, filter_tools, help_lines, prefill_tool_args,
    tab_label, truncate_chars, App, Overlay, PalettePhase, Tab, TextInput, Tone,
};
use ratatui::layout::{Alignment, Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Clear, Paragraph, Wrap};
use ratatui::Frame;

const ACCENT: Color = Color::Rgb(86, 178, 255);
const MUTED: Color = Color::Rgb(130, 140, 150);
const PANEL_BORDER: Color = Color::Rgb(64, 92, 122);
const OK_COLOR: Color = Color::Rgb(96, 220, 120);
const ERR_COLOR: Color = Color::Rgb(255, 110, 110);
const WARN_COLOR: Color = Color::Rgb(250, 204, 90);
const SELECT_BG: Color = Color::Rgb(34, 62, 92);

pub fn draw_ui(frame: &mut Frame, app: &App) {
    let area = frame.area();
    if area.width == 0 || area.height == 0 {
        return;
    }
    let layout = compute_layout(area);
    draw_header(frame, layout.header, app);
    draw_map(frame, layout.map_area, app);
    draw_sidebar(frame, layout.side_area, app);
    draw_footer(frame, layout.footer, app);
    if app.overlay.is_some() {
        draw_overlay(frame, area, app);
    }
}

// ---------------------------------------------------------------------------
// Header / footer
// ---------------------------------------------------------------------------

fn draw_header(frame: &mut Frame, area: Rect, app: &App) {
    let block = Block::default()
        .borders(Borders::BOTTOM)
        .border_style(Style::default().fg(PANEL_BORDER));
    let inner = block.inner(area);
    frame.render_widget(block, area);
    if inner.width == 0 || inner.height == 0 {
        return;
    }

    let (daemon_txt, daemon_style) = if app.daemon_connected {
        (
            "online",
            Style::default().fg(OK_COLOR).add_modifier(Modifier::BOLD),
        )
    } else {
        (
            "offline",
            Style::default().fg(ERR_COLOR).add_modifier(Modifier::BOLD),
        )
    };
    let (mod_txt, mod_style) = if app.mod_connected {
        (
            "connected",
            Style::default().fg(OK_COLOR).add_modifier(Modifier::BOLD),
        )
    } else {
        (
            "disconnected",
            Style::default().fg(ERR_COLOR).add_modifier(Modifier::BOLD),
        )
    };

    let mut line1 = vec![
        Span::styled(
            " MINDUCTOR TUI ",
            Style::default()
                .fg(Color::Black)
                .bg(ACCENT)
                .add_modifier(Modifier::BOLD),
        ),
        Span::raw("  daemon:"),
        Span::styled(daemon_txt, daemon_style),
        Span::raw("  mod:"),
        Span::styled(mod_txt, mod_style),
        Span::raw("  updated:"),
        Span::styled(
            if app.last_refresh_label.is_empty() {
                "--:--:--".to_string()
            } else {
                app.last_refresh_label.clone()
            },
            Style::default().fg(MUTED),
        ),
    ];
    if app.refreshing {
        line1.push(Span::styled(
            "  refreshing…",
            Style::default().fg(WARN_COLOR),
        ));
    }
    if let Some(err) = &app.last_error {
        line1.push(Span::styled(
            format!("  ! {}", truncate_chars(err, 60)),
            Style::default().fg(ERR_COLOR),
        ));
    } else if let Some(err) = &app.health_error {
        if !app.mod_connected || !app.daemon_connected {
            line1.push(Span::styled(
                format!("  ! {}", truncate_chars(err, 60)),
                Style::default().fg(ERR_COLOR),
            ));
        }
    }

    let mut line2_spans = vec![Span::styled(" map:", Style::default().fg(MUTED))];
    if let Some(state) = &app.state {
        let map = state
            .pointer("/map/name")
            .and_then(|v| v.as_str())
            .unwrap_or("?");
        let mode = state
            .pointer("/map/mode")
            .and_then(|v| v.as_str())
            .unwrap_or("?");
        let wave = state.get("wave").and_then(|v| v.as_i64()).unwrap_or(0);
        let tick = state.get("tick").and_then(|v| v.as_i64()).unwrap_or(-1);
        let team = state.get("team").and_then(|v| v.as_str()).unwrap_or("?");
        let paused = state
            .get("paused")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        let units = state
            .pointer("/counts/units")
            .and_then(|v| v.as_i64())
            .unwrap_or(0);
        let buildings = state
            .pointer("/counts/buildings")
            .and_then(|v| v.as_i64())
            .unwrap_or(0);
        let in_game = state
            .get("inGame")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        if !in_game {
            line2_spans.push(Span::styled(
                "no game running",
                Style::default().fg(WARN_COLOR),
            ));
        } else {
            line2_spans.push(Span::styled(
                map.to_string(),
                Style::default().fg(ACCENT).add_modifier(Modifier::BOLD),
            ));
            line2_spans.push(Span::raw(format!(" [{mode}]  wave:")));
            line2_spans.push(Span::styled(
                wave.to_string(),
                Style::default()
                    .fg(Color::White)
                    .add_modifier(Modifier::BOLD),
            ));
            line2_spans.push(Span::raw(format!("  tick:{tick}  team:{team}  ")));
            line2_spans.push(Span::styled(
                if paused { "PAUSED" } else { "running" },
                Style::default()
                    .fg(if paused { WARN_COLOR } else { OK_COLOR })
                    .add_modifier(Modifier::BOLD),
            ));
            line2_spans.push(Span::raw(format!("  units:{units}  buildings:{buildings}")));
        }
    } else {
        line2_spans.push(Span::styled(
            "waiting for state…",
            Style::default().fg(MUTED),
        ));
    }

    let mut line3_spans: Vec<Span> = Vec::new();
    if let Some(state) = &app.state {
        if let Some(a) = state.get("assistant").filter(|v| !v.is_null()) {
            let id = a.get("id").and_then(|v| v.as_i64()).unwrap_or(0);
            let tp = a.get("type").and_then(|v| v.as_str()).unwrap_or("");
            let x = a.get("x").and_then(|v| v.as_f64()).unwrap_or(0.0);
            let y = a.get("y").and_then(|v| v.as_f64()).unwrap_or(0.0);
            let hp = a.get("health").and_then(|v| v.as_f64()).unwrap_or(0.0);
            let mhp = a.get("maxHealth").and_then(|v| v.as_f64()).unwrap_or(0.0);
            line3_spans.push(Span::styled(" assistant:", Style::default().fg(MUTED)));
            line3_spans.push(Span::styled(
                format!("#{id} {tp} ({x:.1},{y:.1}) hp {hp:.0}/{mhp:.0}"),
                Style::default().fg(Color::Rgb(255, 230, 90)),
            ));
        } else {
            line3_spans.push(Span::styled(" assistant: none", Style::default().fg(MUTED)));
        }
        let res = state
            .get("resources")
            .and_then(|v| v.as_object())
            .or_else(|| state.pointer("/core/items").and_then(|v| v.as_object()));
        line3_spans.push(Span::raw("  │  core:"));
        if let Some(items) = res {
            if items.is_empty() {
                line3_spans.push(Span::styled(" (empty)", Style::default().fg(MUTED)));
            } else {
                let mut pairs: Vec<(&String, i64)> = items
                    .iter()
                    .map(|(k, v)| (k, v.as_i64().unwrap_or(0)))
                    .collect();
                pairs.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(b.0)));
                for (k, v) in pairs.into_iter().take(7) {
                    line3_spans.push(Span::styled(
                        format!(" {k}={v}"),
                        Style::default().fg(Color::Rgb(150, 220, 180)),
                    ));
                }
            }
        } else {
            line3_spans.push(Span::styled(" -", Style::default().fg(MUTED)));
        }
    } else {
        line3_spans.push(Span::styled(
            " waiting for assistant / core data…",
            Style::default().fg(MUTED),
        ));
    }

    let lines = vec![
        Line::from(line1),
        Line::from(line2_spans),
        Line::from(line3_spans),
    ];
    frame.render_widget(Paragraph::new(lines), inner);
}

fn draw_footer(frame: &mut Frame, area: Rect, app: &App) {
    let block = Block::default()
        .borders(Borders::TOP)
        .border_style(Style::default().fg(PANEL_BORDER));
    let inner = block.inner(area);
    frame.render_widget(block, area);
    if inner.width == 0 || inner.height == 0 {
        return;
    }
    let hints = match app.selected_tab {
        Tab::Details => {
            "Tab tabs │ arrows/WASD pan │ +/- zoom │ g/c center │ : tools │ m b x i act │ p pause │ n wave │ s save │ ? help │ q quit"
        }
        Tab::Actions => {
            "Actions: j/k select │ Enter detail │ C cancel running │ Tab tabs │ : tools │ s save │ ? help │ q quit"
        }
        Tab::Events => {
            "Events: j/k scroll │ f type filter │ Tab tabs │ arrows/WASD pan │ : tools │ s save │ ? help │ q quit"
        }
        Tab::Tools => {
            "Tools: f filter │ j/k select │ Enter args+invoke │ : palette │ Tab tabs │ s save │ ? help │ q quit"
        }
        Tab::Help => {
            "Help: j/k scroll │ Tab tabs │ arrows/WASD pan │ : tools │ s save │ ? help │ q quit"
        }
    };
    let line1 = Line::from(Span::styled(hints, Style::default().fg(MUTED)));
    let line2 = if let Some(toast) = &app.toast {
        if toast.visible() {
            let (fg, prefix) = match toast.tone {
                Tone::Ok => (OK_COLOR, " ✓ "),
                Tone::Error => (ERR_COLOR, " ✗ "),
                Tone::Info => (WARN_COLOR, " ℹ "),
            };
            Line::from(Span::styled(
                format!("{prefix}{}", truncate_chars(&toast.text, 220)),
                Style::default().fg(fg).add_modifier(Modifier::BOLD),
            ))
        } else {
            idle_line(app)
        }
    } else {
        idle_line(app)
    };
    frame.render_widget(Paragraph::new(vec![line1, line2]), inner);
}

fn idle_line(app: &App) -> Line<'static> {
    let stream = app.stream_status.label();
    Line::from(vec![
        Span::styled(" stream:", Style::default().fg(MUTED)),
        Span::styled(
            stream,
            Style::default().fg(match app.stream_status {
                crate::tui::core::StreamStatus::Connected => OK_COLOR,
                crate::tui::core::StreamStatus::Connecting => WARN_COLOR,
                crate::tui::core::StreamStatus::Reconnecting(_) => ERR_COLOR,
            }),
        ),
        Span::styled(
            format!(
                "  │  view ({},{}) {}x{}  │  cursor ({},{})  │  {} tools, {} ops, {} events",
                app.view.x,
                app.view.y,
                app.view.w,
                app.view.h,
                app.cursor.0,
                app.cursor.1,
                app.tools.len(),
                app.actions.len(),
                app.events.len()
            ),
            Style::default().fg(MUTED),
        ),
    ])
}

// ---------------------------------------------------------------------------
// Map
// ---------------------------------------------------------------------------

fn draw_map(frame: &mut Frame, area: Rect, app: &App) {
    let title = if app.view_initialized {
        format!(
            " Map ({},{}) {}x{} │ cursor ({},{}) ",
            app.view.x, app.view.y, app.view.w, app.view.h, app.cursor.0, app.cursor.1
        )
    } else {
        " Map ".to_string()
    };
    let block = Block::default()
        .borders(Borders::ALL)
        .border_style(Style::default().fg(PANEL_BORDER))
        .title(Span::styled(
            title,
            Style::default().fg(ACCENT).add_modifier(Modifier::BOLD),
        ));
    let inner = block.inner(area);
    frame.render_widget(block, area);
    if inner.width == 0 || inner.height == 0 {
        return;
    }
    let legend_h = if inner.height >= 4 { 1 } else { 0 };
    let map_h = inner.height.saturating_sub(legend_h);
    if map_h == 0 {
        return;
    }
    let map_rect = Rect {
        x: inner.x,
        y: inner.y,
        width: inner.width,
        height: map_h,
    };

    let msg = app.empty_state_message();
    if !msg.is_empty() || app.area.is_none() {
        let text = if msg.is_empty() {
            "Waiting for area snapshot...".to_string()
        } else {
            msg
        };
        let p = Paragraph::new(text)
            .style(Style::default().fg(WARN_COLOR))
            .alignment(Alignment::Center)
            .wrap(Wrap { trim: false });
        frame.render_widget(p, map_rect);
    } else if let Some(area_data) = &app.area {
        let lookups = build_lookups(area_data);
        let rows = (app.view.h.max(1) as usize).min(map_h as usize);
        let cols = (app.view.w.max(1) as usize).min(inner.width as usize);
        let mut lines: Vec<Line> = Vec::with_capacity(rows);
        for row in 0..rows {
            let ty = app.view.y + row as i32;
            let mut spans: Vec<Span> = Vec::with_capacity(cols);
            for col in 0..cols {
                let tx = app.view.x + col as i32;
                let tile = lookups.tiles.get(&(tx, ty)).copied();
                let building = lookups.buildings.get(&(tx, ty)).copied();
                let unit = lookups.units.get(&(tx, ty)).copied();
                let is_cursor = app.cursor_initialized && app.cursor == (tx, ty);
                let cs = compute_cell(tile, building, unit, is_cursor);
                let mut st = Style::default().fg(cs.fg).bg(cs.bg);
                if cs.bold {
                    st = st.add_modifier(Modifier::BOLD);
                }
                if cs.dim {
                    st = st.add_modifier(Modifier::DIM);
                }
                if cs.reversed {
                    st = st.add_modifier(Modifier::REVERSED);
                }
                spans.push(Span::styled(cs.ch.to_string(), st));
            }
            lines.push(Line::from(spans));
        }
        frame.render_widget(Paragraph::new(lines), map_rect);
    }

    if legend_h > 0 {
        let rect = Rect {
            x: inner.x,
            y: inner.y + map_h,
            width: inner.width,
            height: 1,
        };
        frame.render_widget(Paragraph::new(legend_line()), rect);
    }
}

fn legend_line() -> Line<'static> {
    let mut spans: Vec<Span<'static>> = Vec::new();
    let entries: [(char, Color, &str); 9] = [
        ('~', Color::Rgb(70, 150, 230), "water"),
        ('*', Color::Rgb(240, 146, 70), "ore"),
        ('#', Color::Rgb(200, 206, 214), "wall"),
        ('C', Color::Rgb(255, 220, 90), "core"),
        ('B', Color::Rgb(110, 170, 240), "bldg"),
        ('@', Color::Rgb(255, 236, 72), "assistant"),
        ('●', Color::Rgb(96, 210, 140), "ally"),
        ('◆', Color::Rgb(255, 100, 100), "enemy"),
        ('█', Color::Rgb(220, 220, 220), "cursor"),
    ];
    for (ch, color, label) in entries {
        spans.push(Span::styled(
            ch.to_string(),
            Style::default().fg(color).add_modifier(Modifier::BOLD),
        ));
        spans.push(Span::styled(
            format!("{label} "),
            Style::default().fg(MUTED),
        ));
    }
    Line::from(spans)
}

// ---------------------------------------------------------------------------
// Sidebar
// ---------------------------------------------------------------------------

fn draw_sidebar(frame: &mut Frame, area: Rect, app: &App) {
    let block = Block::default()
        .borders(Borders::ALL)
        .border_style(Style::default().fg(PANEL_BORDER))
        .title(Span::styled(
            " Inspector ",
            Style::default().fg(ACCENT).add_modifier(Modifier::BOLD),
        ));
    let inner = block.inner(area);
    frame.render_widget(block, area);
    if inner.width == 0 || inner.height == 0 {
        return;
    }
    let rows = Layout::vertical([Constraint::Length(1), Constraint::Min(0)]).split(inner);
    frame.render_widget(Paragraph::new(tab_line(app.selected_tab)), rows[0]);
    let content = rows[1];
    if content.width == 0 || content.height == 0 {
        return;
    }
    match app.selected_tab {
        Tab::Details => draw_details(frame, content, app),
        Tab::Actions => draw_actions(frame, content, app),
        Tab::Events => draw_events(frame, content, app),
        Tab::Tools => draw_tools(frame, content, app),
        Tab::Help => draw_help(frame, content, app),
    }
}

fn tab_line(selected: Tab) -> Line<'static> {
    let mut spans = Vec::new();
    for (i, tab) in Tab::ALL.iter().enumerate() {
        if i > 0 {
            spans.push(Span::styled("│", Style::default().fg(PANEL_BORDER)));
        }
        let text = tab_label(i, *tab);
        if *tab == selected {
            spans.push(Span::styled(
                text,
                Style::default()
                    .fg(Color::Black)
                    .bg(ACCENT)
                    .add_modifier(Modifier::BOLD),
            ));
        } else {
            spans.push(Span::styled(text, Style::default().fg(MUTED)));
        }
    }
    Line::from(spans)
}

fn wrap_text_line(line: &str, width: usize) -> Vec<String> {
    if width == 0 {
        return vec![String::new()];
    }
    if line.is_empty() {
        return vec![String::new()];
    }
    let chars: Vec<char> = line.chars().collect();
    chars
        .chunks(width)
        .map(|chunk| chunk.iter().collect::<String>())
        .collect()
}

fn draw_details(frame: &mut Frame, area: Rect, app: &App) {
    let width = (area.width as usize).max(1);
    let mut lines: Vec<Line> = Vec::new();
    for raw in app.details_lines() {
        for piece in wrap_text_line(&raw, width) {
            lines.push(Line::from(Span::raw(piece)));
        }
    }
    let max_scroll = lines.len().saturating_sub(area.height as usize);
    let scroll = (app.details_scroll as usize).min(max_scroll) as u16;
    let p = Paragraph::new(lines).scroll((scroll, 0));
    frame.render_widget(p, area);
}

fn draw_actions(frame: &mut Frame, area: Rect, app: &App) {
    if app.actions.is_empty() {
        let p = Paragraph::new(
            "No operations yet.\nQueue one with m (move), b (build), x (deconstruct), i (mine).",
        )
        .style(Style::default().fg(MUTED))
        .wrap(Wrap { trim: false });
        frame.render_widget(p, area);
        return;
    }
    let (header_area, list_area) = if area.height >= 2 {
        let chunks = Layout::vertical([Constraint::Length(1), Constraint::Min(0)]).split(area);
        (Some(chunks[0]), chunks[1])
    } else {
        (None, area)
    };
    let height = list_area.height as usize;
    let total = app.actions.len();
    let selected = app.action_selected.min(total - 1);
    let start = if height > 0 && selected >= height {
        selected + 1 - height
    } else {
        0
    };
    let end = (start + height).min(total);
    if let Some(header) = header_area {
        let line = Line::from(vec![
            Span::styled(
                format!(" ops {}/{}", selected + 1, total),
                Style::default().fg(ACCENT).add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                if total > height && height > 0 {
                    format!("  visible {}-{}/{}", start + 1, end, total)
                } else {
                    format!("  total {}", total)
                },
                Style::default().fg(MUTED),
            ),
        ]);
        frame.render_widget(Paragraph::new(line), header);
    }
    if height == 0 || list_area.width == 0 {
        return;
    }
    let mut lines: Vec<Line> = Vec::new();
    for (i, op) in app.actions.iter().enumerate().skip(start).take(height) {
        let op_id = op.get("opId").and_then(|v| v.as_str()).unwrap_or("?");
        let kind = op.get("kind").and_then(|v| v.as_str()).unwrap_or("?");
        let status = op.get("status").and_then(|v| v.as_str()).unwrap_or("?");
        let progress = op.get("progress").and_then(|v| v.as_f64()).unwrap_or(0.0);
        let tick = op.get("createdTick").and_then(|v| v.as_i64()).unwrap_or(-1);
        let (status_color, mark) = match status {
            "done" => (OK_COLOR, "✓"),
            "running" | "queued" => (WARN_COLOR, "●"),
            "failed" => (ERR_COLOR, "✗"),
            _ => (MUTED, "○"),
        };
        let prefix = if i == selected { "▸ " } else { "  " };
        let spans = vec![
            Span::styled(
                prefix.to_string(),
                Style::default().fg(ACCENT).add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                format!("{op_id:<7} "),
                Style::default()
                    .fg(Color::White)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                format!("{kind:<16} "),
                Style::default().fg(Color::Rgb(170, 200, 230)),
            ),
            Span::styled(
                format!("{mark} {status:<9} "),
                Style::default().fg(status_color),
            ),
            Span::styled(
                format!("{:.0}% ", progress * 100.0),
                Style::default().fg(MUTED),
            ),
            Span::styled(format!("t{tick}"), Style::default().fg(MUTED)),
        ];
        let mut line = Line::from(spans);
        if i == selected {
            line = line.style(Style::default().bg(SELECT_BG));
        }
        lines.push(line);
    }
    frame.render_widget(Paragraph::new(lines), list_area);
}

fn draw_events(frame: &mut Frame, area: Rect, app: &App) {
    let rows = Layout::vertical([Constraint::Length(1), Constraint::Min(0)]).split(area);
    let status_color = match app.stream_status {
        crate::tui::core::StreamStatus::Connected => OK_COLOR,
        crate::tui::core::StreamStatus::Connecting => WARN_COLOR,
        crate::tui::core::StreamStatus::Reconnecting(_) => ERR_COLOR,
    };
    let filtered = app.filtered_events();
    let content = rows[1];
    let height = content.height as usize;
    let total = filtered.len();
    let max_scroll = total.saturating_sub(height);
    let scroll = app.events_scroll.min(max_scroll);
    let (start, end) = if total == 0 || height == 0 {
        (0, 0)
    } else {
        let start = total.saturating_sub(height + scroll);
        (start, (start + height).min(total))
    };
    let position = if total == 0 {
        "0/0".to_string()
    } else {
        format!("{}-{}/{}", start + 1, end, total)
    };
    let mut header_spans = vec![
        Span::styled(" stream:", Style::default().fg(MUTED)),
        Span::styled(app.stream_status.label(), Style::default().fg(status_color)),
        Span::styled(" filter:", Style::default().fg(MUTED)),
        Span::styled(
            if app.event_filter.is_empty() {
                "(all)".to_string()
            } else {
                app.event_filter.clone()
            },
            Style::default().fg(if app.event_filter.is_empty() {
                MUTED
            } else {
                WARN_COLOR
            }),
        ),
        Span::styled(format!("  {position}"), Style::default().fg(MUTED)),
    ];
    if app.events_scroll > 0 {
        header_spans.push(Span::styled(
            format!(" ▲{}", app.events_scroll),
            Style::default().fg(WARN_COLOR),
        ));
    }
    frame.render_widget(Paragraph::new(Line::from(header_spans)), rows[0]);
    if content.height == 0 {
        return;
    }
    if filtered.is_empty() {
        let p = Paragraph::new(if app.events.is_empty() {
            "Waiting for events… (stream connects automatically)\nPress f to filter by type, e.g. op.*,block.*"
        } else {
            "No events match the current filter.\nPress f to change or clear the type filter."
        })
        .style(Style::default().fg(MUTED))
        .wrap(Wrap { trim: false });
        frame.render_widget(p, content);
        return;
    }
    let mut lines: Vec<Line> = Vec::new();
    for ev in &filtered[start..end] {
        lines.push(Line::from(vec![
            Span::styled(format!("#{:<4} ", ev.seq), Style::default().fg(MUTED)),
            Span::styled(format!("t{:<7} ", ev.tick), Style::default().fg(MUTED)),
            Span::styled(
                format!("{:<18} ", truncate_chars(&ev.typ, 18)),
                Style::default().fg(ACCENT),
            ),
            Span::styled(
                ev.summary.clone(),
                Style::default().fg(Color::Rgb(190, 200, 210)),
            ),
        ]));
    }
    frame.render_widget(Paragraph::new(lines), content);
}

fn draw_tools(frame: &mut Frame, area: Rect, app: &App) {
    let rows = Layout::vertical([Constraint::Length(1), Constraint::Min(0)]).split(area);
    let filtered = app.filtered_tools();
    let filter_line = Line::from(vec![
        Span::styled(" filter:", Style::default().fg(MUTED)),
        Span::styled(
            if app.tools_filter.is_empty() {
                "(all)".to_string()
            } else {
                app.tools_filter.clone()
            },
            Style::default().fg(if app.tools_filter.is_empty() {
                MUTED
            } else {
                WARN_COLOR
            }),
        ),
        Span::styled(
            format!("  matches:{}  (f edit, Enter invoke)", filtered.len()),
            Style::default().fg(MUTED),
        ),
    ]);
    frame.render_widget(Paragraph::new(filter_line), rows[0]);
    let content = rows[1];
    if content.height == 0 {
        return;
    }
    if app.tools.is_empty() {
        let p =
            Paragraph::new("Tools not loaded yet.\nEnsure a daemon is running; press r to retry.")
                .style(Style::default().fg(MUTED))
                .wrap(Wrap { trim: false });
        frame.render_widget(p, content);
        return;
    }
    if filtered.is_empty() {
        let p = Paragraph::new("No tools match the filter.\nPress f to edit the filter.")
            .style(Style::default().fg(MUTED));
        frame.render_widget(p, content);
        return;
    }
    let height = content.height as usize;
    let selected = app.tool_selected.min(filtered.len() - 1);
    let start = if selected >= height {
        selected + 1 - height
    } else {
        0
    };
    let mut lines: Vec<Line> = Vec::new();
    for (i, tool) in filtered.iter().enumerate().skip(start).take(height) {
        let prefix = if i == selected { "▸ " } else { "  " };
        let risk_color = if tool.risk == "write" || tool.risk == "admin" {
            WARN_COLOR
        } else {
            OK_COLOR
        };
        let spans = vec![
            Span::styled(
                prefix.to_string(),
                Style::default().fg(ACCENT).add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                format!("{:<24} ", tool.name),
                Style::default()
                    .fg(Color::White)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                format!("{:<8} ", tool.category),
                Style::default().fg(Color::Rgb(150, 200, 240)),
            ),
            Span::styled(
                format!("{:<5} ", tool.risk),
                Style::default().fg(risk_color),
            ),
            Span::styled(tool.summary.clone(), Style::default().fg(MUTED)),
        ];
        let mut line = Line::from(spans);
        if i == selected {
            line = line.style(Style::default().bg(SELECT_BG));
        }
        lines.push(line);
    }
    frame.render_widget(Paragraph::new(lines), content);
}

fn draw_help(frame: &mut Frame, area: Rect, app: &App) {
    let lines: Vec<Line> = help_lines()
        .into_iter()
        .map(|l| {
            if l.starts_with("MINDUCTOR") {
                Line::from(Span::styled(
                    l,
                    Style::default().fg(ACCENT).add_modifier(Modifier::BOLD),
                ))
            } else if l.ends_with(':') && !l.starts_with(' ') {
                Line::from(Span::styled(
                    l,
                    Style::default().fg(WARN_COLOR).add_modifier(Modifier::BOLD),
                ))
            } else {
                Line::from(Span::raw(l))
            }
        })
        .collect();
    let p = Paragraph::new(lines).scroll((app.help_scroll, 0));
    frame.render_widget(p, area);
}

// ---------------------------------------------------------------------------
// Overlays
// ---------------------------------------------------------------------------

fn centered_rect(area: Rect, pw: u32, ph: u32) -> Rect {
    let w = ((area.width as u32 * pw / 100).max(1) as u16).min(area.width);
    let h = ((area.height as u32 * ph / 100).max(1) as u16).min(area.height);
    Rect {
        x: area.x + (area.width.saturating_sub(w)) / 2,
        y: area.y + (area.height.saturating_sub(h)) / 2,
        width: w,
        height: h,
    }
}

fn popup_block(title: &str) -> Block<'static> {
    Block::default()
        .borders(Borders::ALL)
        .border_style(Style::default().fg(ACCENT))
        .title(Span::styled(
            format!(" {title} "),
            Style::default().fg(ACCENT).add_modifier(Modifier::BOLD),
        ))
}

fn input_line(label: &str, input: &TextInput) -> Line<'static> {
    let mut spans: Vec<Span<'static>> = vec![Span::styled(
        format!("{label}: "),
        Style::default().fg(ACCENT).add_modifier(Modifier::BOLD),
    )];
    let cursor = input.cursor.min(input.chars.len());
    let before: String = input.chars[..cursor].iter().collect();
    if !before.is_empty() {
        spans.push(Span::styled(before, Style::default().fg(Color::White)));
    }
    if cursor < input.chars.len() {
        let at = input.chars[cursor].to_string();
        let after: String = input.chars[cursor + 1..].iter().collect();
        spans.push(Span::styled(
            at,
            Style::default()
                .fg(Color::Black)
                .bg(ACCENT)
                .add_modifier(Modifier::BOLD),
        ));
        if !after.is_empty() {
            spans.push(Span::styled(after, Style::default().fg(Color::White)));
        }
    } else {
        spans.push(Span::styled(
            " ",
            Style::default()
                .fg(Color::Black)
                .bg(ACCENT)
                .add_modifier(Modifier::BOLD),
        ));
    }
    Line::from(spans)
}

fn draw_overlay(frame: &mut Frame, area: Rect, app: &App) {
    let Some(overlay) = &app.overlay else { return };
    match overlay {
        Overlay::Help { scroll } => {
            let rect = centered_rect(area, 78, 82);
            let block = popup_block("Help — press ? or Esc to close");
            let inner = block.inner(rect);
            frame.render_widget(Clear, rect);
            frame.render_widget(block, rect);
            if inner.width == 0 || inner.height == 0 {
                return;
            }
            let lines: Vec<Line> = help_lines()
                .into_iter()
                .map(|l| {
                    if l.starts_with("MINDUCTOR") {
                        Line::from(Span::styled(
                            l,
                            Style::default().fg(ACCENT).add_modifier(Modifier::BOLD),
                        ))
                    } else if l.ends_with(':') && !l.starts_with(' ') {
                        Line::from(Span::styled(
                            l,
                            Style::default().fg(WARN_COLOR).add_modifier(Modifier::BOLD),
                        ))
                    } else {
                        Line::from(Span::raw(l))
                    }
                })
                .collect();
            frame.render_widget(Paragraph::new(lines).scroll((*scroll, 0)), inner);
        }
        Overlay::Output {
            title,
            text,
            scroll,
        } => {
            let rect = centered_rect(area, 82, 80);
            let block = popup_block(&format!("{title} — Esc closes · j/k scroll"));
            let inner = block.inner(rect);
            frame.render_widget(Clear, rect);
            frame.render_widget(block, rect);
            if inner.width == 0 || inner.height == 0 {
                return;
            }
            let lines: Vec<Line> = text
                .lines()
                .map(|l| Line::from(Span::raw(l.to_string())))
                .collect();
            frame.render_widget(
                Paragraph::new(lines)
                    .wrap(Wrap { trim: false })
                    .scroll((*scroll, 0)),
                inner,
            );
        }
        Overlay::Confirm { title, message, .. } => {
            let rect = centered_rect(area, 62, 26);
            let block = popup_block(title);
            let inner = block.inner(rect);
            frame.render_widget(Clear, rect);
            frame.render_widget(block, rect);
            if inner.width == 0 || inner.height == 0 {
                return;
            }
            let lines = vec![
                Line::from(""),
                Line::from(Span::styled(
                    message.clone(),
                    Style::default()
                        .fg(Color::White)
                        .add_modifier(Modifier::BOLD),
                )),
                Line::from(""),
                Line::from(vec![
                    Span::styled(
                        "  [y / Enter] ",
                        Style::default().fg(OK_COLOR).add_modifier(Modifier::BOLD),
                    ),
                    Span::raw("confirm    "),
                    Span::styled(
                        "[n / Esc] ",
                        Style::default().fg(ERR_COLOR).add_modifier(Modifier::BOLD),
                    ),
                    Span::raw("cancel"),
                ]),
            ];
            frame.render_widget(
                Paragraph::new(lines)
                    .alignment(Alignment::Center)
                    .wrap(Wrap { trim: false }),
                inner,
            );
        }
        Overlay::Prompt {
            title,
            prompt,
            input,
            ..
        } => {
            let rect = centered_rect(area, 74, 30);
            let block = popup_block(&format!("{title} — Enter submit · Esc cancel"));
            let inner = block.inner(rect);
            frame.render_widget(Clear, rect);
            frame.render_widget(block, rect);
            if inner.width == 0 || inner.height == 0 {
                return;
            }
            let lines = vec![
                Line::from(Span::styled(prompt.clone(), Style::default().fg(MUTED))),
                Line::from(""),
                input_line(">", input),
                Line::from(""),
                Line::from(Span::styled(
                    "Enter submit   Esc cancel",
                    Style::default().fg(MUTED),
                )),
            ];
            frame.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }), inner);
        }
        Overlay::Palette(palette) => match &palette.phase {
            PalettePhase::Search => {
                let rect = centered_rect(area, 88, 82);
                let block =
                    popup_block("Tool palette — search · ↑/↓ select · Enter args · Esc close");
                let inner = block.inner(rect);
                frame.render_widget(Clear, rect);
                frame.render_widget(block, rect);
                if inner.width == 0 || inner.height == 0 {
                    return;
                }
                let rows = Layout::vertical([
                    Constraint::Length(2),
                    Constraint::Min(3),
                    Constraint::Length(7),
                ])
                .split(inner);
                let query = palette.query.text();
                let filtered = filter_tools(&app.tools, &query);
                let query_line = input_line("Search", &palette.query);
                frame.render_widget(
                    Paragraph::new(vec![
                        query_line,
                        Line::from(Span::styled(
                            format!(
                                " {} matches · type keywords (name, category, summary) · Enter selects",
                                filtered.len()
                            ),
                            Style::default().fg(MUTED),
                        )),
                    ]),
                    rows[0],
                );
                let list_area = rows[1];
                if list_area.height > 0 {
                    if filtered.is_empty() {
                        frame.render_widget(
                            Paragraph::new(
                                "No matching tools. Try another keyword or clear the search.",
                            )
                            .style(Style::default().fg(MUTED)),
                            list_area,
                        );
                    } else {
                        let h = list_area.height as usize;
                        let selected = palette.selected.min(filtered.len() - 1);
                        let start = if selected >= h { selected + 1 - h } else { 0 };
                        let mut lines = Vec::new();
                        for (i, tool) in filtered.iter().enumerate().skip(start).take(h) {
                            let prefix = if i == selected { "▸ " } else { "  " };
                            let risk_color = if tool.risk == "write" || tool.risk == "admin" {
                                WARN_COLOR
                            } else {
                                OK_COLOR
                            };
                            let spans = vec![
                                Span::styled(prefix.to_string(), Style::default().fg(ACCENT)),
                                Span::styled(
                                    format!("{:<26} ", tool.name),
                                    Style::default()
                                        .fg(Color::White)
                                        .add_modifier(Modifier::BOLD),
                                ),
                                Span::styled(
                                    format!("{:<8} ", tool.category),
                                    Style::default().fg(Color::Rgb(150, 200, 240)),
                                ),
                                Span::styled(
                                    format!("{:<5} ", tool.risk),
                                    Style::default().fg(risk_color),
                                ),
                                Span::styled(tool.summary.clone(), Style::default().fg(MUTED)),
                            ];
                            let mut line = Line::from(spans);
                            if i == selected {
                                line = line.style(Style::default().bg(SELECT_BG));
                            }
                            lines.push(line);
                        }
                        frame.render_widget(Paragraph::new(lines), list_area);
                    }
                }
                let preview_area = rows[2];
                if preview_area.height > 0 {
                    if let Some(tool) =
                        filtered.get(palette.selected.min(filtered.len().saturating_sub(1)))
                    {
                        let schema = serde_json::to_string(&tool.input_schema).unwrap_or_default();
                        let example = prefill_tool_args(tool);
                        let lines = vec![
                            Line::from(vec![
                                Span::styled("Selected: ", Style::default().fg(MUTED)),
                                Span::styled(
                                    tool.name.clone(),
                                    Style::default().fg(ACCENT).add_modifier(Modifier::BOLD),
                                ),
                                Span::styled(
                                    format!("  [{} / {}]", tool.category, tool.risk),
                                    Style::default().fg(MUTED),
                                ),
                            ]),
                            Line::from(Span::styled(
                                tool.description.clone(),
                                Style::default().fg(Color::Rgb(210, 218, 226)),
                            )),
                            Line::from(Span::styled(
                                format!("schema: {}", truncate_chars(&schema, 180)),
                                Style::default().fg(MUTED),
                            )),
                            Line::from(Span::styled(
                                format!("prefilled args: {}", truncate_chars(&example, 180)),
                                Style::default().fg(OK_COLOR),
                            )),
                        ];
                        frame.render_widget(
                            Paragraph::new(lines).wrap(Wrap { trim: false }),
                            preview_area,
                        );
                    }
                }
            }
            PalettePhase::Args { tool_name, args } => {
                let rect = centered_rect(area, 84, 78);
                let block = popup_block(&format!("Invoke {tool_name} — Enter run · Esc cancel"));
                let inner = block.inner(rect);
                frame.render_widget(Clear, rect);
                frame.render_widget(block, rect);
                if inner.width == 0 || inner.height == 0 {
                    return;
                }
                let tool = app.tools.iter().find(|t| t.name == *tool_name);
                let mut lines: Vec<Line> = Vec::new();
                if let Some(tool) = tool {
                    lines.push(Line::from(vec![
                        Span::styled("Tool: ", Style::default().fg(MUTED)),
                        Span::styled(
                            tool.name.clone(),
                            Style::default().fg(ACCENT).add_modifier(Modifier::BOLD),
                        ),
                        Span::styled(
                            format!("  [{} / {}]", tool.category, tool.risk),
                            Style::default().fg(MUTED),
                        ),
                    ]));
                    lines.push(Line::from(Span::styled(
                        tool.summary.clone(),
                        Style::default().fg(Color::White),
                    )));
                    lines.push(Line::from(Span::styled(
                        tool.description.clone(),
                        Style::default().fg(Color::Rgb(200, 208, 216)),
                    )));
                    lines.push(Line::from(""));
                    lines.push(Line::from(Span::styled(
                        "inputSchema:",
                        Style::default().fg(WARN_COLOR).add_modifier(Modifier::BOLD),
                    )));
                    let schema_lines: Vec<String> =
                        serde_json::to_string_pretty(&tool.input_schema)
                            .unwrap_or_default()
                            .lines()
                            .take(12)
                            .map(|l| l.to_string())
                            .collect();
                    for l in schema_lines {
                        lines.push(Line::from(Span::styled(
                            format!("  {l}"),
                            Style::default().fg(MUTED),
                        )));
                    }
                } else {
                    lines.push(Line::from(Span::styled(
                        format!("Tool not in cached catalog: {tool_name}"),
                        Style::default().fg(WARN_COLOR),
                    )));
                }
                lines.push(Line::from(""));
                lines.push(Line::from(Span::styled(
                    "Edit JSON args (single line):",
                    Style::default().fg(WARN_COLOR).add_modifier(Modifier::BOLD),
                )));
                lines.push(input_line("args", args));
                lines.push(Line::from(""));
                lines.push(Line::from(Span::styled(
                    "Enter = invoke daemon /v1/tools/call   Esc = cancel",
                    Style::default().fg(MUTED),
                )));
                frame.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }), inner);
            }
        },
    }
}
