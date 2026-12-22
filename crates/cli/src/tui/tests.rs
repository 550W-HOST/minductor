use super::core::*;
use super::ui::draw_ui;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use minductor_client::DaemonClient;
use minductor_protocol::{DaemonDiscovery, ToolResult, ToolSpec};
use ratatui::backend::TestBackend;
use ratatui::Terminal;
use serde_json::{json, Value};

fn dummy_daemon() -> DaemonClient {
    DaemonClient::new(DaemonDiscovery {
        protocol_version: 1,
        version: "test".to_string(),
        pid: 1,
        host: "127.0.0.1".to_string(),
        http_port: 1,
        token: "test-token".to_string(),
        started_at: 0,
    })
    .expect("dummy daemon client")
}

fn sample_tools() -> Vec<ToolSpec> {
    let value = json!([
        {
            "name": "game.get_state", "category": "game", "summary": "Get game state snapshot",
            "description": "Returns game state", "risk": "read",
            "inputSchema": {"type": "object", "properties": {}}, "examples": [{}]
        },
        {
            "name": "action.build", "category": "action", "summary": "Queue a build order",
            "description": "Queues construction of a block", "risk": "write",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "block": {"type": "string"},
                    "x": {"type": "integer"},
                    "y": {"type": "integer"}
                },
                "required": ["block", "x", "y"]
            },
            "examples": [{"block": "conveyor", "x": 112, "y": 73}]
        },
        {
            "name": "world.query_area", "category": "world", "summary": "Query a rectangular area",
            "description": "Returns tiles buildings units", "risk": "read",
            "inputSchema": {"type": "object", "properties": {}}, "examples": []
        },
        {
            "name": "entity.list_buildings", "category": "entity", "summary": "List buildings",
            "description": "Lists buildings with pagination", "risk": "read",
            "inputSchema": {"type": "object", "properties": {}}, "examples": []
        }
    ]);
    serde_json::from_value::<Vec<ToolSpec>>(value).expect("sample tools")
}

fn sample_state(in_game: bool) -> Value {
    json!({
        "inGame": in_game,
        "headless": true,
        "paused": false,
        "gameOver": false,
        "tick": 1234,
        "wave": 2,
        "team": "sharded",
        "map": {"name": "Fortress", "width": 256, "height": 256, "mode": "sandbox", "campaign": false},
        "rules": {"infiniteResources": true},
        "counts": {"units": 3, "buildings": 2, "players": 0},
        "core": {
            "id": 210, "block": "core-shard", "team": "sharded", "x": 116, "y": 73,
            "size": 3, "health": 1100, "maxHealth": 1100, "enabled": true,
            "items": {"copper": 100, "lead": 50}
        },
        "resources": {"copper": 100, "lead": 50},
        "assistant": {
            "id": 225, "type": "alpha", "team": "sharded", "x": 116.2, "y": 73.1,
            "health": 150, "maxHealth": 150, "dead": false, "flying": true, "assistant": true,
            "stack": {"item": "copper", "amount": 2}
        }
    })
}

fn sample_area() -> AreaData {
    let value = json!({
        "x": 110, "y": 70, "w": 12, "h": 8, "mapWidth": 256, "mapHeight": 256,
        "tiles": [
            {"x":110,"y":70,"floor":"water","overlay":"air","block":"air","solid":false},
            {"x":111,"y":70,"floor":"stone","overlay":"ore-copper","block":"air","solid":false,"drop":"copper"},
            {"x":112,"y":70,"floor":"grass","overlay":"air","block":"stone-wall","solid":true},
            {"x":113,"y":70,"floor":"sand","overlay":"ore-lead","block":"air","solid":false},
            {"x":114,"y":70,"floor":"snow","overlay":"air","block":"air","solid":false},
            {"x":116,"y":73,"floor":"stone","overlay":"ore-copper","block":"core-shard","solid":true},
            {"x":114,"y":72,"floor":"stone","overlay":"air","block":"conveyor","solid":true}
        ],
        "buildings": [
            {"id":210,"block":"core-shard","team":"sharded","x":116,"y":73,"size":3,"health":1100,"maxHealth":1100,"enabled":true},
            {"id":211,"block":"conveyor","team":"sharded","x":114,"y":72,"size":1,"health":45,"maxHealth":45,"enabled":true}
        ],
        "units": [
            {"id":225,"type":"alpha","team":"sharded","x":116.2,"y":73.1,"health":150,"maxHealth":150,"dead":false,"assistant":true,"flying":true},
            {"id":300,"type":"dagger","team":"crux","x":111.5,"y":70.5,"health":100,"maxHealth":100,"dead":false,"assistant":false,"flying":false}
        ]
    });
    parse_area(&value)
}

fn test_app() -> App {
    let opts = TuiOptions {
        refresh_ms: 400,
        width: 12,
        height: 8,
    };
    let mut app = App::new(opts, dummy_daemon());
    app.daemon_connected = true;
    app.mod_connected = true;
    app.state = Some(sample_state(true));
    app.area = Some(sample_area());
    app.tools = sample_tools();
    app.view = ViewState {
        x: 110,
        y: 70,
        w: 12,
        h: 8,
        map_w: 256,
        map_h: 256,
    };
    app.view_initialized = true;
    app.cursor = (116, 73);
    app.cursor_initialized = true;
    app.actions = vec![
        json!({"opId":"op-1","kind":"move_to","status":"done","progress":1.0,"createdTick":100}),
        json!({"opId":"op-2","kind":"build","status":"running","progress":0.4,"createdTick":120}),
    ];
    app.events = vec![
        EventItem {
            seq: 1,
            tick: 100,
            typ: "world.load".into(),
            summary: "{\"map\":\"Fortress\"}".into(),
        },
        EventItem {
            seq: 2,
            tick: 120,
            typ: "op.progress".into(),
            summary: "{\"opId\":\"op-2\"}".into(),
        },
    ];
    app.stream_status = StreamStatus::Connected;
    app.last_refresh_label = "12:00:00".into();
    app
}

fn buffer_text(terminal: &Terminal<TestBackend>) -> String {
    let buf = terminal.backend().buffer();
    let area = *buf.area();
    let mut out = String::new();
    for y in area.y..area.y + area.height {
        for x in area.x..area.x + area.width {
            let cell = buf.cell((x, y)).expect("cell in buffer");
            out.push_str(cell.symbol());
        }
        out.push('\n');
    }
    out
}

fn render_text(app: &App, w: u16, h: u16) -> String {
    let backend = TestBackend::new(w, h);
    let mut terminal = Terminal::new(backend).unwrap();
    terminal.draw(|frame| draw_ui(frame, app)).unwrap();
    buffer_text(&terminal)
}

#[test]
fn test_backend_renders_header_map_sidebar_and_footer() {
    let app = test_app();
    let text = render_text(&app, 120, 34);
    assert!(text.contains("MINDUCTOR TUI"), "missing header: {text}");
    assert!(text.contains("Fortress"));
    assert!(text.contains("wave:2"));
    assert!(text.contains("Map (110,70) 12x8"));
    assert!(text.contains("Details"));
    assert!(text.contains("Actions"));
    assert!(text.contains("Events"));
    assert!(text.contains("Tools"));
    assert!(text.contains("Help"));
    assert!(text.contains('@'), "assistant symbol missing");
    assert!(text.contains('C'), "core symbol missing");
    assert!(text.contains('◆'), "enemy symbol missing");
    assert!(text.contains("water"), "legend missing");
    assert!(text.contains("q quit"), "footer hints missing");
}

#[test]
fn test_small_terminal_and_overlays_do_not_panic() {
    let mut app = test_app();
    for (w, h) in [(40, 12), (20, 8), (100, 20)] {
        let text = render_text(&app, w, h);
        assert!(text.contains("MINDUCTOR") || w < 20);
    }
    app.overlay = Some(Overlay::Help { scroll: 0 });
    let text = render_text(&app, 80, 24);
    assert!(text.contains("Help") && text.contains("Global"));
    app.overlay = Some(Overlay::Prompt {
        title: "Build block".into(),
        prompt: "block x y [rotation]".into(),
        input: TextInput::new("conveyor 112 73"),
        kind: PromptKind::Build,
    });
    let text = render_text(&app, 80, 24);
    assert!(text.contains("Build block"));
    app.overlay = Some(Overlay::Palette(PaletteState {
        query: TextInput::new("build"),
        selected: 0,
        phase: PalettePhase::Search,
    }));
    let text = render_text(&app, 100, 30);
    assert!(text.contains("Tool palette"));
    assert!(text.contains("action.build"));
    app.overlay = Some(Overlay::Palette(PaletteState {
        query: TextInput::default(),
        selected: 0,
        phase: PalettePhase::Args {
            tool_name: "action.build".into(),
            args: TextInput::new("{\"block\":\"conveyor\",\"x\":112,\"y\":73}"),
        },
    }));
    let text = render_text(&app, 100, 30);
    assert!(text.contains("Invoke action.build"));
    assert!(text.contains("inputSchema"));
}

#[test]
fn test_map_symbols_and_palette_colors() {
    let water = floor_rgb("water");
    let sand = floor_rgb("sand");
    let grass = floor_rgb("grass");
    let lava = floor_rgb("lava");
    assert!(water.2 > water.0, "water should be blue");
    assert!(sand.0 > 150 && sand.1 > 150);
    assert!(grass.1 > grass.0);
    assert!(lava.0 > lava.2);
    assert_eq!(floor_rgb("stone"), floor_rgb("basalt-floor"));
    assert_ne!(floor_rgb("unknown-xyz"), floor_rgb("other-floor-abc"));

    let copper = ore_rgb("ore-copper");
    assert!(copper.0 > copper.2);

    assert_eq!(building_symbol("core-shard"), 'C');
    assert_eq!(building_symbol("conveyor"), '>');
    assert_eq!(building_symbol("duo"), 'T');
    assert_eq!(building_symbol("mystery-block"), 'B');

    let tile = TileData {
        x: 0,
        y: 0,
        floor: "water".into(),
        overlay: "ore-copper".into(),
        block: "air".into(),
        solid: false,
        drop: Some("copper".into()),
    };
    let cs = compute_cell(Some(&tile), None, None, false);
    assert_eq!(cs.ch, '*');
    assert!(cs.bold);

    let water_tile = TileData {
        floor: "deep-water".into(),
        overlay: "".into(),
        block: "air".into(),
        ..Default::default()
    };
    assert_eq!(compute_cell(Some(&water_tile), None, None, false).ch, '~');

    let wall_tile = TileData {
        floor: "stone".into(),
        overlay: "".into(),
        block: "stone-wall".into(),
        solid: true,
        ..Default::default()
    };
    assert_eq!(compute_cell(Some(&wall_tile), None, None, false).ch, '#');

    let core = BuildingData {
        id: 1,
        block: "core-shard".into(),
        team: "sharded".into(),
        x: 0,
        y: 0,
        size: 3,
        health: 1100.0,
        max_health: 1100.0,
        enabled: true,
    };
    let cs = compute_cell(Some(&wall_tile), Some(&core), None, false);
    assert_eq!(cs.ch, 'C');
    assert!(cs.bold);

    let disabled = BuildingData {
        enabled: false,
        ..core.clone()
    };
    assert!(compute_cell(Some(&wall_tile), Some(&disabled), None, false).dim);

    let unit = UnitData {
        id: 2,
        unit_type: "alpha".into(),
        team: "sharded".into(),
        x: 0.5,
        y: 0.5,
        health: 150.0,
        max_health: 150.0,
        dead: false,
        assistant: true,
        flying: true,
    };
    let cs = compute_cell(None, None, Some(&unit), true);
    assert_eq!(cs.ch, '@');
    assert!(cs.reversed);
    let enemy = UnitData {
        assistant: false,
        team: "crux".into(),
        ..unit
    };
    assert_eq!(compute_cell(None, None, Some(&enemy), false).ch, '◆');
}

#[test]
fn test_text_input_editing_and_key_actions() {
    let mut input = TextInput::new("abc");
    input.left();
    input.backspace();
    assert_eq!(input.text(), "ac");
    assert_eq!(input.cursor, 1);
    input.insert_char('x');
    assert_eq!(input.text(), "axc");
    assert_eq!(input.cursor, 2);
    input.home();
    input.insert_char('>');
    assert_eq!(input.text(), ">axc");
    input.end();
    input.left();
    input.delete();
    assert_eq!(input.text(), ">ax");
    input.insert_char('中');
    assert_eq!(input.text(), ">ax中");

    let enter = KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE);
    assert_eq!(input.handle_key(&enter), InputAction::Submit);
    let esc = KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE);
    assert_eq!(input.handle_key(&esc), InputAction::Cancel);
    let mut input2 = TextInput::new("");
    for c in "xy".chars() {
        input2.handle_key(&KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE));
    }
    input2.handle_key(&KeyEvent::new(KeyCode::Backspace, KeyModifiers::NONE));
    assert_eq!(input2.text(), "x");
    input2.set("reset");
    assert_eq!(input2.text(), "reset");
}

#[test]
fn test_tool_filter_scoring_and_matching() {
    let tools = sample_tools();
    let all = filter_tools(&tools, "");
    assert_eq!(all.len(), 4);

    let build = filter_tools(&tools, "build");
    assert_eq!(build[0].name, "action.build");
    assert!(build.iter().any(|t| t.name == "entity.list_buildings"));

    let world_area = filter_tools(&tools, "world area");
    assert_eq!(world_area.len(), 1);
    assert_eq!(world_area[0].name, "world.query_area");

    let none = filter_tools(&tools, "zzz-no-match");
    assert!(none.is_empty());

    let by_cat = filter_tools(&tools, "game");
    assert!(by_cat.iter().any(|t| t.name == "game.get_state"));
}

#[test]
fn test_event_filter_matches_patterns() {
    assert!(event_matches("", "op.created"));
    assert!(event_matches("*", "anything"));
    assert!(event_matches("op.*,block.*", "op.progress"));
    assert!(event_matches("op.*,block.*", "block.built"));
    assert!(!event_matches("op.*,block.*", "unit.spawn"));
    assert!(event_matches("wave", "wave.start"));
    assert!(event_matches("WAVE.START", "wave.start"));
    assert!(!event_matches("op.*", "world.load"));
}

#[test]
fn test_cursor_movement_pans_and_zoom_refreshes() {
    let mut app = test_app();
    app.cursor = (121, 77); // bottom-right corner of viewport 110..121 x 70..77
    let out = app.handle_key(KeyEvent::new(KeyCode::Right, KeyModifiers::NONE));
    assert!(out.refresh);
    assert_eq!(app.cursor, (122, 77));
    assert_eq!(app.view.x, 111);
    assert_eq!(app.view.y, 70);

    let out = app.handle_key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
    assert!(out.refresh);
    assert_eq!(app.cursor, (122, 78));
    assert_eq!(app.view.y, 71);

    // Lowercase s saves a render; Shift-S pans down.
    let out = app.handle_key(KeyEvent::new(KeyCode::Char('s'), KeyModifiers::NONE));
    assert!(matches!(
        out.calls.first(),
        Some(PendingCall::SaveRender { .. })
    ));
    let _out = app.handle_key(KeyEvent::new(KeyCode::Char('S'), KeyModifiers::SHIFT));
    assert_eq!(app.cursor, (122, 79));

    let old_w = app.view.w;
    let out = app.handle_key(KeyEvent::new(KeyCode::Char('+'), KeyModifiers::NONE));
    assert!(out.refresh);
    assert!(app.view.w < old_w);

    // Center on core (117,74).
    let out = app.handle_key(KeyEvent::new(KeyCode::Char('c'), KeyModifiers::NONE));
    assert!(out.refresh);
    assert_eq!(app.cursor, (117, 74));
    assert_eq!(app.view.x + app.view.w / 2, 117);
    assert_eq!(app.view.y + app.view.h / 2, 74);
}

#[test]
fn test_palette_prompt_and_confirm_key_flows() {
    let mut app = test_app();
    // Open palette and type a query.
    let _ = app.handle_key(KeyEvent::new(KeyCode::Char(':'), KeyModifiers::NONE));
    assert!(matches!(app.overlay, Some(Overlay::Palette(_))));
    for c in "build".chars() {
        let _ = app.handle_key(KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE));
    }
    let query = match &app.overlay {
        Some(Overlay::Palette(p)) => p.query.text(),
        _ => panic!("palette expected"),
    };
    assert_eq!(query, "build");
    // Enter -> args phase prefilled with example.
    let _ = app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    match &app.overlay {
        Some(Overlay::Palette(p)) => match &p.phase {
            PalettePhase::Args { tool_name, args } => {
                assert_eq!(tool_name, "action.build");
                assert!(args.text().contains("conveyor"));
            }
            _ => panic!("args phase expected"),
        },
        _ => panic!("palette expected"),
    }
    // Esc closes.
    let _ = app.handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
    assert!(app.overlay.is_none());

    // Move prompt parsing.
    app.overlay = Some(Overlay::Prompt {
        title: "Move".into(),
        prompt: "x y".into(),
        input: TextInput::new("112, 73.5"),
        kind: PromptKind::MoveTo,
    });
    let out = app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    assert!(app.overlay.is_none());
    assert_eq!(out.calls.len(), 1);
    match &out.calls[0] {
        PendingCall::Tool { name, args, .. } => {
            assert_eq!(name, "action.move_to");
            assert_eq!(args["x"], json!(112.0));
            assert_eq!(args["y"], json!(73.5));
        }
        _ => panic!("tool call expected"),
    }

    // Start wave confirm.
    let _ = app.handle_key(KeyEvent::new(KeyCode::Char('n'), KeyModifiers::NONE));
    assert!(matches!(app.overlay, Some(Overlay::Confirm { .. })));
    let out = app.handle_key(KeyEvent::new(KeyCode::Char('y'), KeyModifiers::NONE));
    assert!(
        matches!(out.calls.as_slice(), [PendingCall::Tool { name, .. }] if name == "game.start_wave")
    );
}

#[test]
fn test_tool_done_output_and_refresh_apply() {
    let mut app = test_app();
    let result = ToolResult {
        ok: true,
        text: "Tile (116,73) floor=stone".into(),
        data: json!({"x":116,"y":73,"floor":"stone"}),
        image: None,
    };
    app.on_tool_done("world.get_tile".into(), Ok(result), true);
    assert!(app.refresh_requested);
    assert!(app.take_refresh_request());
    match &app.overlay {
        Some(Overlay::Output { title, text, .. }) => {
            assert_eq!(title, "world.get_tile");
            assert!(text.contains("floor=stone"));
            assert!(text.contains("\"x\": 116"));
        }
        _ => panic!("output overlay expected"),
    }
    app.overlay = None;
    app.on_tool_done("action.build".into(), Err("boom".into()), false);
    assert!(app.overlay.is_none());
    assert!(app.toast.as_ref().unwrap().text.contains("boom"));

    // Fresh app applies first refresh and centres on assistant.
    let mut fresh = App::new(
        TuiOptions {
            refresh_ms: 400,
            width: 12,
            height: 8,
        },
        dummy_daemon(),
    );
    fresh.apply_refresh(RefreshResult {
        seq: 1,
        daemon_connected: true,
        mod_connected: true,
        health_error: None,
        state: Some(sample_state(true)),
        area: Some(sample_area()),
        actions: Some(vec![
            json!({"opId":"op-9","kind":"move_to","status":"done","progress":1}),
        ]),
        tools: Some(sample_tools()),
        used_view: Some((110, 68, 12, 10)),
        last_error: None,
    });
    assert!(fresh.view_initialized);
    assert_eq!(
        (fresh.view.x, fresh.view.y, fresh.view.w, fresh.view.h),
        (110, 68, 12, 10)
    );
    assert_eq!(fresh.cursor, (116, 73));
    assert_eq!(fresh.tools.len(), 4);
    assert_eq!(fresh.actions.len(), 1);
    assert!(fresh.area.is_some());
    assert!(!fresh.refreshing);

    // No game state clears map and shows clear empty state.
    let mut no_game = test_app();
    no_game.apply_refresh(RefreshResult {
        seq: 2,
        daemon_connected: true,
        mod_connected: true,
        health_error: None,
        state: Some(sample_state(false)),
        area: None,
        actions: None,
        tools: None,
        used_view: None,
        last_error: None,
    });
    assert!(no_game.area.is_none());
    assert!(no_game.empty_state_message().contains("No game running"));

    let mut offline = test_app();
    offline.daemon_connected = false;
    offline.mod_connected = false;
    offline.health_error = Some("connection refused".into());
    assert!(offline.empty_state_message().contains("Daemon unavailable"));

    let mut mod_down = test_app();
    mod_down.daemon_connected = true;
    mod_down.mod_connected = false;
    mod_down.health_error = Some("bridge missing".into());
    let msg = mod_down.empty_state_message();
    assert!(msg.contains("mod not connected"));
    assert!(msg.contains("scripts/start-server.sh"));
}

#[test]
fn test_mouse_click_selects_map_tile_and_sidebar_tab() {
    use crossterm::event::{MouseButton, MouseEvent, MouseEventKind};
    use ratatui::layout::Rect;

    let mut app = test_app();
    let area = Rect::new(0, 0, 120, 34);
    let layout = compute_layout(area);
    let cells = map_cells_rect(&layout, &app.view);
    assert!(
        cells.width >= 12 && cells.height >= 8,
        "map cells should cover viewport"
    );

    // Click at viewport offset (+2, +3) -> tile (110+2, 70+3).
    let click = MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: cells.x + 2,
        row: cells.y + 3,
        modifiers: KeyModifiers::NONE,
    };
    let _ = app.handle_mouse(click, area);
    assert_eq!(app.cursor, (112, 73));
    assert!(app.cursor_initialized);

    // Click in blank space of the map panel beyond the rendered viewport is ignored.
    let blank_x = cells.x + cells.width + 2;
    assert!(blank_x < layout.map_area.x + layout.map_area.width);
    let before = app.cursor;
    let blank_click = MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: blank_x,
        row: cells.y + 1,
        modifiers: KeyModifiers::NONE,
    };
    let _ = app.handle_mouse(blank_click, area);
    assert_eq!(app.cursor, before);

    // Click each sidebar tab at its rendered column.
    let tabs = layout.sidebar_tabs_row;
    assert!(tabs.height >= 1);
    for (i, tab) in Tab::ALL.iter().enumerate() {
        let width = tab_label(i, *tab).chars().count() as u16;
        let x = if i == 0 {
            tabs.x
        } else {
            let prev: u16 = (0..i)
                .map(|j| tab_label(j, Tab::ALL[j]).chars().count() as u16 + 1)
                .sum();
            tabs.x + prev
        };
        let click = MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: x + width.saturating_sub(1),
            row: tabs.y,
            modifiers: KeyModifiers::NONE,
        };
        app.selected_tab = Tab::Help;
        let _ = app.handle_mouse(click, area);
        assert_eq!(app.selected_tab, *tab, "click on tab {tab:?} failed");
        assert_eq!(tab_at(&layout, x, tabs.y), Some(*tab));
    }

    // A click outside the tab row (content area) does not switch tabs.
    app.selected_tab = Tab::Details;
    let content_click = MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: tabs.x + 1,
        row: tabs.y + 2,
        modifiers: KeyModifiers::NONE,
    };
    let _ = app.handle_mouse(content_click, area);
    assert_eq!(app.selected_tab, Tab::Details);
}

#[test]
fn test_mouse_wheel_zooms_map_and_scrolls_sidebar_and_overlays() {
    use crossterm::event::{MouseButton, MouseEvent, MouseEventKind};
    use ratatui::layout::Rect;

    let mut app = test_app();
    let area = Rect::new(0, 0, 120, 34);
    let layout = compute_layout(area);
    let map_x = layout.map_area.x + 3;
    let map_y = layout.map_area.y + 3;

    // Wheel up on map zooms in (viewport gets smaller), wheel down zooms out back.
    let w0 = app.view.w;
    let h0 = app.view.h;
    let up = MouseEvent {
        kind: MouseEventKind::ScrollUp,
        column: map_x,
        row: map_y,
        modifiers: KeyModifiers::NONE,
    };
    let out = app.handle_mouse(up, area);
    assert!(out.refresh);
    assert!(app.view.w < w0 && app.view.h < h0);
    let z1 = app.view.w;
    let down = MouseEvent {
        kind: MouseEventKind::ScrollDown,
        column: map_x,
        row: map_y,
        modifiers: KeyModifiers::NONE,
    };
    let out = app.handle_mouse(down, area);
    assert!(out.refresh);
    assert!(app.view.w > z1);
    assert_eq!(app.view.w, w0);
    assert!(app.view.h >= h0);

    // Wheel on sidebar scrolls/selects for the active tab.
    let sx = layout.side_area.x + 4;
    let sy = layout.side_area.y + 5;
    app.selected_tab = Tab::Actions;
    app.action_selected = 0;
    let wheel_down = MouseEvent {
        kind: MouseEventKind::ScrollDown,
        column: sx,
        row: sy,
        modifiers: KeyModifiers::NONE,
    };
    let _ = app.handle_mouse(wheel_down, area);
    assert_eq!(app.action_selected, 1);
    let wheel_up = MouseEvent {
        kind: MouseEventKind::ScrollUp,
        column: sx,
        row: sy,
        modifiers: KeyModifiers::NONE,
    };
    let _ = app.handle_mouse(wheel_up, area);
    assert_eq!(app.action_selected, 0);

    app.selected_tab = Tab::Events;
    app.events_scroll = 0;
    let _ = app.handle_mouse(wheel_up, area);
    assert_eq!(app.events_scroll, 1);
    let _ = app.handle_mouse(wheel_down, area);
    assert_eq!(app.events_scroll, 0);

    app.selected_tab = Tab::Details;
    app.details_scroll = 0;
    let _ = app.handle_mouse(wheel_down, area);
    assert_eq!(app.details_scroll, 1);
    let _ = app.handle_mouse(wheel_up, area);
    assert_eq!(app.details_scroll, 0);

    // Overlay wheel scrolls the overlay, left click does not change map selection.
    app.overlay = Some(Overlay::Help { scroll: 0 });
    let before_cursor = app.cursor;
    let _ = app.handle_mouse(wheel_down, area);
    match &app.overlay {
        Some(Overlay::Help { scroll }) => assert_eq!(*scroll, 1),
        _ => panic!("help overlay expected"),
    }
    let click = MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: map_x,
        row: map_y,
        modifiers: KeyModifiers::NONE,
    };
    let _ = app.handle_mouse(click, area);
    assert_eq!(app.cursor, before_cursor);
    assert!(matches!(app.overlay, Some(Overlay::Help { .. })));
}

#[test]
fn test_actions_events_counts_and_mouse_help() {
    let mut app = test_app();
    app.selected_tab = Tab::Actions;
    let text = render_text(&app, 120, 34);
    assert!(
        text.contains("ops 1/2"),
        "actions position/total missing: {text}"
    );

    app.selected_tab = Tab::Events;
    let text = render_text(&app, 120, 34);
    assert!(
        text.contains("1-2/2"),
        "events position/total missing: {text}"
    );

    let help = help_lines().join("\n");
    assert!(help.contains("Mouse"));
    assert!(help.contains("Left click map"));
    assert!(help.contains("Wheel on map"));
    assert!(help.contains("Click tabs"));
}
