//! TUI state model, pure rendering helpers, input editing and key handling.

use base64::Engine;
use crossterm::event::{
    KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};
use minductor_client::DaemonClient;
use minductor_protocol::{ToolImage, ToolResult, ToolSpec};
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::Color;
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::path::PathBuf;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

pub type Rgb = (u8, u8, u8);

#[derive(Debug, Clone)]
pub struct TuiOptions {
    pub refresh_ms: u64,
    pub width: i32,
    pub height: i32,
}

impl Default for TuiOptions {
    fn default() -> Self {
        Self {
            refresh_ms: 400,
            width: 36,
            height: 22,
        }
    }
}

impl TuiOptions {
    pub fn sanitized(&self) -> Self {
        let refresh_ms = self.refresh_ms.clamp(100, 5000);
        let w = self.width.clamp(8, 160);
        let mut h = self.height.clamp(6, 100);
        while w * h > 32768 && h > 6 {
            h -= 1;
        }
        Self {
            refresh_ms,
            width: w,
            height: h,
        }
    }
}

// ---------------------------------------------------------------------------
// Map snapshot parsing
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, Default)]
pub struct TileData {
    pub x: i32,
    pub y: i32,
    pub floor: String,
    pub overlay: String,
    pub block: String,
    pub solid: bool,
    pub drop: Option<String>,
}

#[derive(Clone, Debug, Default)]
pub struct BuildingData {
    pub id: i64,
    pub block: String,
    pub team: String,
    pub x: i32,
    pub y: i32,
    pub size: i32,
    pub health: f32,
    pub max_health: f32,
    pub enabled: bool,
}

#[derive(Clone, Debug, Default)]
pub struct UnitData {
    pub id: i64,
    pub unit_type: String,
    pub team: String,
    pub x: f32,
    pub y: f32,
    pub health: f32,
    pub max_health: f32,
    pub dead: bool,
    pub assistant: bool,
    pub flying: bool,
}

#[derive(Clone, Debug, Default)]
pub struct AreaData {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
    pub map_width: Option<i32>,
    pub map_height: Option<i32>,
    pub tiles: Vec<TileData>,
    pub buildings: Vec<BuildingData>,
    pub units: Vec<UnitData>,
}

fn as_i32(v: Option<&Value>) -> Option<i32> {
    v.and_then(|v| v.as_i64().or_else(|| v.as_f64().map(|f| f as i64)))
        .map(|v| v as i32)
}
fn as_i64(v: Option<&Value>) -> i64 {
    v.and_then(|v| v.as_i64().or_else(|| v.as_f64().map(|f| f as i64)))
        .unwrap_or(0)
}
fn as_f32(v: Option<&Value>) -> f32 {
    v.and_then(|v| v.as_f64()).unwrap_or(0.0) as f32
}
fn as_str(v: Option<&Value>) -> String {
    v.and_then(|v| v.as_str()).unwrap_or("").to_string()
}
fn as_bool(v: Option<&Value>, default: bool) -> bool {
    v.and_then(|v| v.as_bool()).unwrap_or(default)
}

pub fn parse_area(v: &Value) -> AreaData {
    let mut area = AreaData {
        x: as_i32(v.get("x")).unwrap_or(0),
        y: as_i32(v.get("y")).unwrap_or(0),
        w: as_i32(v.get("w")).unwrap_or(0),
        h: as_i32(v.get("h")).unwrap_or(0),
        map_width: as_i32(v.get("mapWidth")),
        map_height: as_i32(v.get("mapHeight")),
        ..Default::default()
    };
    if let Some(arr) = v.get("tiles").and_then(|v| v.as_array()) {
        for t in arr {
            area.tiles.push(TileData {
                x: as_i32(t.get("x")).unwrap_or(0),
                y: as_i32(t.get("y")).unwrap_or(0),
                floor: as_str(t.get("floor")),
                overlay: as_str(t.get("overlay")),
                block: as_str(t.get("block")),
                solid: as_bool(t.get("solid"), false),
                drop: t
                    .get("drop")
                    .and_then(|v| v.as_str())
                    .map(|s| s.to_string()),
            });
        }
    }
    if let Some(arr) = v.get("buildings").and_then(|v| v.as_array()) {
        for b in arr {
            let size = as_i32(b.get("size")).unwrap_or(1).max(1);
            area.buildings.push(BuildingData {
                id: as_i64(b.get("id")),
                block: as_str(b.get("block")),
                team: as_str(b.get("team")),
                x: as_i32(b.get("x")).unwrap_or(0),
                y: as_i32(b.get("y")).unwrap_or(0),
                size,
                health: as_f32(b.get("health")),
                max_health: as_f32(b.get("maxHealth")),
                enabled: as_bool(b.get("enabled"), true),
            });
        }
    }
    if let Some(arr) = v.get("units").and_then(|v| v.as_array()) {
        for u in arr {
            area.units.push(UnitData {
                id: as_i64(u.get("id")),
                unit_type: as_str(u.get("type")),
                team: as_str(u.get("team")),
                x: as_f32(u.get("x")),
                y: as_f32(u.get("y")),
                health: as_f32(u.get("health")),
                max_health: as_f32(u.get("maxHealth")),
                dead: as_bool(u.get("dead"), false),
                assistant: as_bool(u.get("assistant"), false),
                flying: as_bool(u.get("flying"), false),
            });
        }
    }
    area
}

// ---------------------------------------------------------------------------
// Palette / colors / cell mapping
// ---------------------------------------------------------------------------

pub fn hash_str(s: &str) -> u64 {
    let mut h: u64 = 0xcbf29ce484222325;
    for b in s.as_bytes() {
        h ^= *b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    h
}

pub fn hash_rgb(s: &str) -> Rgb {
    let h = hash_str(s);
    (
        60 + (h & 0x7f) as u8,
        60 + ((h >> 8) & 0x7f) as u8,
        60 + ((h >> 16) & 0x7f) as u8,
    )
}

pub fn mix_rgb(a: Rgb, b: Rgb, t: f32) -> Rgb {
    let t = t.clamp(0.0, 1.0);
    let f = |x: u8, y: u8| (x as f32 * (1.0 - t) + y as f32 * t).round() as u8;
    (f(a.0, b.0), f(a.1, b.1), f(a.2, b.2))
}

pub fn scale_rgb(c: Rgb, f: f32) -> Rgb {
    let f = |x: u8| (x as f32 * f).clamp(0.0, 255.0).round() as u8;
    (f(c.0), f(c.1), f(c.2))
}

pub fn floor_rgb(name: &str) -> Rgb {
    let n = name.to_ascii_lowercase();
    let has = |k: &str| n.contains(k);
    if has("water") || has("deep") || has("liquid") {
        (36, 116, 190)
    } else if has("sand") || has("dune") || has("beach") {
        (202, 184, 112)
    } else if has("snow") || has("ice") || has("frost") {
        (222, 236, 248)
    } else if has("grass") || has("moss") || has("jungle") || has("leaves") {
        (78, 150, 70)
    } else if has("lava") || has("slag") || has("molten") || has("magma") {
        (204, 78, 32)
    } else if has("space") || has("void") || has("dark") {
        (24, 26, 34)
    } else if has("basalt") || has("stone") || has("rock") {
        (102, 104, 110)
    } else if has("dirt") || has("mud") || has("soil") || has("ground") {
        (124, 98, 70)
    } else if has("metal") || has("tile") || has("wall") {
        (78, 82, 90)
    } else if has("oil") || has("tar") {
        (54, 48, 56)
    } else if n.is_empty() || has("air") {
        (62, 68, 76)
    } else {
        hash_rgb(&n)
    }
}

pub fn ore_rgb(name: &str) -> Rgb {
    let n = name.to_ascii_lowercase();
    let has = |k: &str| n.contains(k);
    if has("copper") {
        (240, 146, 70)
    } else if has("lead") {
        (154, 136, 176)
    } else if has("titanium") {
        (102, 208, 232)
    } else if has("thorium") {
        (236, 110, 210)
    } else if has("coal") {
        (66, 66, 76)
    } else if has("scrap") {
        (164, 164, 164)
    } else if has("beryllium") {
        (108, 214, 128)
    } else if has("tungsten") {
        (74, 174, 174)
    } else if has("crystal") || has("phase") || has("surge") {
        (174, 126, 240)
    } else if has("sand") {
        (210, 192, 110)
    } else {
        hash_rgb(&n)
    }
}

pub fn team_rgb(team: &str) -> Rgb {
    match team.to_ascii_lowercase().as_str() {
        "sharded" | "blue" => (74, 163, 255),
        "crux" | "red" => (255, 82, 82),
        "derelict" => (158, 158, 158),
        "green" => (74, 222, 128),
        "purple" => (190, 120, 230),
        "yellow" => (240, 200, 80),
        "orange" => (240, 140, 60),
        "pink" => (240, 120, 180),
        "cyan" => (80, 210, 220),
        other => hash_rgb(other),
    }
}

fn rgb(c: Rgb) -> Color {
    Color::Rgb(c.0, c.1, c.2)
}

pub fn has_ore(t: &TileData) -> bool {
    let o = t.overlay.trim();
    if !o.is_empty() && !o.eq_ignore_ascii_case("air") {
        return true;
    }
    matches!(&t.drop, Some(d) if !d.trim().is_empty() && !d.eq_ignore_ascii_case("air"))
}

pub fn ore_name(t: &TileData) -> String {
    let o = t.overlay.trim();
    if !o.is_empty() && !o.eq_ignore_ascii_case("air") {
        o.to_string()
    } else {
        t.drop.clone().unwrap_or_default()
    }
}

pub fn is_static_block(t: &TileData) -> bool {
    let b = t.block.trim();
    !(b.is_empty() || b.eq_ignore_ascii_case("air") || b.eq_ignore_ascii_case("construct"))
}

pub fn is_core_block(block: &str) -> bool {
    block.to_ascii_lowercase().contains("core")
}

pub fn building_symbol(block: &str) -> char {
    let b = block.to_ascii_lowercase();
    let has = |k: &str| b.contains(k);
    if has("core") {
        'C'
    } else if has("conveyor") || has("junction") || has("router") || has("sorter") || has("bridge")
    {
        '>'
    } else if has("drill") || has("extractor") || has("pump") {
        'D'
    } else if has("turret")
        || has("duo")
        || has("scatter")
        || has("hail")
        || has("wave")
        || has("arc")
    {
        'T'
    } else if has("wall") || has("door") {
        '#'
    } else if has("factory") || has("smelter") || has("mixer") || has("press") || has("kiln") {
        'F'
    } else if has("battery") || has("node") || has("solar") || has("generator") || has("tower") {
        'P'
    } else if has("vault") || has("container") || has("storage") || has("core") {
        'S'
    } else {
        'B'
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CellStyle {
    pub ch: char,
    pub fg: Color,
    pub bg: Color,
    pub bold: bool,
    pub dim: bool,
    pub reversed: bool,
}

pub fn compute_cell(
    tile: Option<&TileData>,
    building: Option<&BuildingData>,
    unit: Option<&UnitData>,
    is_cursor: bool,
) -> CellStyle {
    let mut style = CellStyle {
        ch: ' ',
        fg: rgb((58, 64, 72)),
        bg: rgb((16, 20, 24)),
        bold: false,
        dim: false,
        reversed: false,
    };

    if let Some(t) = tile {
        let floor = floor_rgb(&t.floor);
        style.bg = rgb(scale_rgb(floor, 0.22));
        style.fg = rgb(scale_rgb(floor, 0.9));
        let fl = t.floor.to_ascii_lowercase();
        let is_water = fl.contains("water") || fl.contains("deep") || fl.contains("liquid");
        if is_water {
            style.ch = '~';
            style.fg = rgb(mix_rgb(floor, (220, 240, 255), 0.25));
            style.bold = true;
        } else if t.floor.trim().is_empty() {
            style.ch = ' ';
        } else {
            style.ch = '·';
        }

        if has_ore(t) {
            style.ch = '*';
            style.fg = rgb(ore_rgb(&ore_name(t)));
            style.bold = true;
        }

        if is_static_block(t) && building.is_none() {
            style.ch = '#';
            style.fg = rgb((198, 204, 212));
            style.bg = rgb((54, 60, 68));
            style.bold = true;
        }
    }

    if let Some(b) = building {
        let team = team_rgb(&b.team);
        let core = is_core_block(&b.block);
        let bh = hash_str(&b.block);
        let tint = (
            40 + (bh & 0x3f) as u8,
            40 + ((bh >> 8) & 0x3f) as u8,
            40 + ((bh >> 16) & 0x3f) as u8,
        );
        let mut fg = mix_rgb(team, tint, 0.28);
        if core {
            fg = mix_rgb(fg, (255, 255, 255), 0.35);
        }
        if !b.enabled {
            fg = scale_rgb(fg, 0.55);
            style.dim = true;
        }
        style.ch = building_symbol(&b.block);
        style.fg = rgb(fg);
        style.bg = rgb(scale_rgb(team, if core { 0.30 } else { 0.20 }));
        style.bold = core || core && b.enabled;
    }

    if let Some(u) = unit {
        if u.assistant {
            style.ch = '@';
            style.fg = rgb((255, 236, 72));
            style.bg = rgb((58, 54, 12));
            style.bold = true;
            style.dim = false;
        } else if u.team.eq_ignore_ascii_case("sharded") || u.team.is_empty() {
            style.ch = '●';
            style.fg = rgb(mix_rgb(team_rgb(&u.team), (255, 255, 255), 0.25));
            style.bg = rgb(scale_rgb(team_rgb(&u.team), 0.20));
            style.bold = true;
            style.dim = false;
        } else {
            style.ch = '◆';
            style.fg = rgb(mix_rgb(team_rgb(&u.team), (255, 160, 160), 0.2));
            style.bg = rgb(scale_rgb(team_rgb(&u.team), 0.22));
            style.bold = true;
            style.dim = false;
        }
    }

    if is_cursor {
        style.reversed = true;
        style.bold = true;
    }
    style
}

/// Build the lookups used to render one viewport frame.
pub struct MapLookups<'a> {
    pub tiles: HashMap<(i32, i32), &'a TileData>,
    pub buildings: HashMap<(i32, i32), &'a BuildingData>,
    pub units: HashMap<(i32, i32), &'a UnitData>,
}

pub fn build_lookups(area: &AreaData) -> MapLookups<'_> {
    let mut tiles = HashMap::new();
    for t in &area.tiles {
        tiles.insert((t.x, t.y), t);
    }
    let mut buildings = HashMap::new();
    for b in &area.buildings {
        let size = b.size.clamp(1, 64);
        for dy in 0..size {
            for dx in 0..size {
                buildings.entry((b.x + dx, b.y + dy)).or_insert(b);
            }
        }
    }
    let mut units: HashMap<(i32, i32), &UnitData> = HashMap::new();
    for u in &area.units {
        if u.dead || !u.x.is_finite() || !u.y.is_finite() {
            continue;
        }
        let key = (u.x.floor() as i32, u.y.floor() as i32);
        match units.get(&key).copied() {
            None => {
                units.insert(key, u);
            }
            Some(existing) => {
                if (u.assistant && !existing.assistant)
                    || (!existing.assistant
                        && !u.team.eq_ignore_ascii_case("sharded")
                        && existing.team.eq_ignore_ascii_case("sharded"))
                {
                    units.insert(key, u);
                }
            }
        }
    }
    MapLookups {
        tiles,
        buildings,
        units,
    }
}

// ---------------------------------------------------------------------------
// Text input
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TextInput {
    pub chars: Vec<char>,
    pub cursor: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InputAction {
    None,
    Submit,
    Cancel,
}

impl TextInput {
    pub fn new(text: &str) -> Self {
        let chars: Vec<char> = text.chars().collect();
        let cursor = chars.len();
        Self { chars, cursor }
    }

    pub fn text(&self) -> String {
        self.chars.iter().collect()
    }

    #[allow(dead_code)]
    pub fn set(&mut self, text: &str) {
        self.chars = text.chars().collect();
        self.cursor = self.chars.len();
    }

    pub fn insert_char(&mut self, c: char) {
        let at = self.cursor.min(self.chars.len());
        self.chars.insert(at, c);
        self.cursor = at + 1;
    }

    pub fn backspace(&mut self) {
        if self.cursor > 0 {
            self.cursor -= 1;
            self.chars.remove(self.cursor);
        }
    }

    pub fn delete(&mut self) {
        if self.cursor < self.chars.len() {
            self.chars.remove(self.cursor);
        }
    }

    pub fn left(&mut self) {
        self.cursor = self.cursor.saturating_sub(1);
    }

    pub fn right(&mut self) {
        if self.cursor < self.chars.len() {
            self.cursor += 1;
        }
    }

    pub fn home(&mut self) {
        self.cursor = 0;
    }

    pub fn end(&mut self) {
        self.cursor = self.chars.len();
    }

    pub fn handle_key(&mut self, key: &KeyEvent) -> InputAction {
        if key.kind == KeyEventKind::Release {
            return InputAction::None;
        }
        match key.code {
            KeyCode::Enter => return InputAction::Submit,
            KeyCode::Esc => return InputAction::Cancel,
            KeyCode::Backspace => self.backspace(),
            KeyCode::Delete => self.delete(),
            KeyCode::Left => self.left(),
            KeyCode::Right => self.right(),
            KeyCode::Home => self.home(),
            KeyCode::End => self.end(),
            KeyCode::Char(c)
                if !key.modifiers.contains(KeyModifiers::CONTROL)
                    && !key.modifiers.contains(KeyModifiers::ALT) =>
            {
                self.insert_char(c);
            }
            _ => {}
        }
        InputAction::None
    }
}

// ---------------------------------------------------------------------------
// Tool/event filtering
// ---------------------------------------------------------------------------

pub fn score_tool(tool: &ToolSpec, tokens: &[String]) -> i32 {
    if tokens.is_empty() {
        return 1;
    }
    let name = tool.name.to_ascii_lowercase();
    let cat = tool.category.to_ascii_lowercase();
    let summary = tool.summary.to_ascii_lowercase();
    let desc = tool.description.to_ascii_lowercase();
    let name_flat = name.replace('.', " ");
    let mut score = 0;
    for tok in tokens {
        let mut s = 0;
        if name == *tok {
            s += 100;
        } else if name.contains(tok) {
            s += 40;
        }
        if name.split('.').any(|seg| seg == tok) {
            s += 30;
        }
        if name_flat.contains(tok) {
            s += 10;
        }
        if cat == *tok {
            s += 30;
        } else if cat.contains(tok) {
            s += 15;
        }
        if summary.contains(tok) {
            s += 12;
        }
        if desc.contains(tok) {
            s += 5;
        }
        if s == 0 {
            return 0;
        }
        score += s;
    }
    score
}

pub fn filter_tools<'a>(tools: &'a [ToolSpec], query: &str) -> Vec<&'a ToolSpec> {
    let tokens: Vec<String> = query
        .to_ascii_lowercase()
        .split_whitespace()
        .filter(|t| !t.is_empty())
        .map(|t| t.to_string())
        .collect();
    let mut scored: Vec<(i32, &ToolSpec)> = tools
        .iter()
        .filter_map(|t| {
            let s = score_tool(t, &tokens);
            if s > 0 {
                Some((s, t))
            } else {
                None
            }
        })
        .collect();
    scored.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.name.cmp(&b.1.name)));
    scored.into_iter().map(|(_, t)| t).collect()
}

pub fn prefill_tool_args(tool: &ToolSpec) -> String {
    if let Some(first) = tool.examples.first() {
        serde_json::to_string(first).unwrap_or_else(|_| "{}".to_string())
    } else {
        "{}".to_string()
    }
}

pub fn event_matches(filter: &str, typ: &str) -> bool {
    let filter = filter.trim();
    if filter.is_empty() {
        return true;
    }
    let typ_l = typ.to_ascii_lowercase();
    for raw in filter.split(',') {
        let p = raw.trim();
        if p.is_empty() {
            continue;
        }
        if p == "*" {
            return true;
        }
        let pl = p.to_ascii_lowercase();
        if let Some(prefix) = pl.strip_suffix('*') {
            if typ_l.starts_with(prefix) {
                return true;
            }
        } else if typ_l == pl || typ_l.contains(&pl) {
            return true;
        }
    }
    false
}

// ---------------------------------------------------------------------------
// App state
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tab {
    Details,
    Actions,
    Events,
    Tools,
    Help,
}

impl Tab {
    pub const ALL: [Tab; 5] = [
        Tab::Details,
        Tab::Actions,
        Tab::Events,
        Tab::Tools,
        Tab::Help,
    ];
    pub fn index(self) -> usize {
        Self::ALL.iter().position(|t| *t == self).unwrap_or(0)
    }
    pub fn from_index(i: usize) -> Self {
        Self::ALL[i.min(Self::ALL.len() - 1)]
    }
    pub fn next(self) -> Self {
        Self::from_index((self.index() + 1) % Self::ALL.len())
    }
    pub fn prev(self) -> Self {
        Self::from_index((self.index() + Self::ALL.len() - 1) % Self::ALL.len())
    }
    pub fn title(self) -> &'static str {
        match self {
            Tab::Details => "Details",
            Tab::Actions => "Actions",
            Tab::Events => "Events",
            Tab::Tools => "Tools",
            Tab::Help => "Help",
        }
    }
}

#[derive(Debug, Clone)]
pub struct ViewState {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
    pub map_w: i32,
    pub map_h: i32,
}

/// Screen-space rectangles computed from the terminal area, shared by drawing and mouse hits.
#[allow(dead_code)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UiLayout {
    pub header: Rect,
    pub main: Rect,
    pub map_area: Rect,
    pub side_area: Rect,
    pub footer: Rect,
    pub map_inner: Rect,
    pub map_legend_h: u16,
    pub sidebar_inner: Rect,
    pub sidebar_tabs_row: Rect,
    pub sidebar_content: Rect,
}

fn block_inner(rect: Rect) -> Rect {
    Rect {
        x: rect.x.saturating_add(1),
        y: rect.y.saturating_add(1),
        width: rect.width.saturating_sub(2),
        height: rect.height.saturating_sub(2),
    }
}

pub fn rect_contains(rect: Rect, x: u16, y: u16) -> bool {
    x >= rect.x
        && y >= rect.y
        && x < rect.x.saturating_add(rect.width)
        && y < rect.y.saturating_add(rect.height)
}

pub fn compute_layout(area: Rect) -> UiLayout {
    let chunks = Layout::vertical([
        Constraint::Length(4),
        Constraint::Min(3),
        Constraint::Length(3),
    ])
    .split(area);
    let header = chunks[0];
    let main = chunks[1];
    let footer = chunks[2];
    let (map_area, side_area) = if main.width >= 100 {
        let h = Layout::horizontal([Constraint::Percentage(58), Constraint::Percentage(42)])
            .split(main);
        (h[0], h[1])
    } else {
        let v =
            Layout::vertical([Constraint::Percentage(55), Constraint::Percentage(45)]).split(main);
        (v[0], v[1])
    };
    let map_inner = block_inner(map_area);
    let map_legend_h = if map_inner.height >= 4 { 1 } else { 0 };
    let sidebar_inner = block_inner(side_area);
    let sidebar_tabs_row = Rect {
        x: sidebar_inner.x,
        y: sidebar_inner.y,
        width: sidebar_inner.width,
        height: sidebar_inner.height.min(1),
    };
    let sidebar_content = Rect {
        x: sidebar_inner.x,
        y: sidebar_inner.y.saturating_add(1),
        width: sidebar_inner.width,
        height: sidebar_inner.height.saturating_sub(1),
    };
    UiLayout {
        header,
        main,
        map_area,
        side_area,
        footer,
        map_inner,
        map_legend_h,
        sidebar_inner,
        sidebar_tabs_row,
        sidebar_content,
    }
}

/// Screen rectangle actually covered by viewport tiles (excludes borders, legend and blank area).
pub fn map_cells_rect(layout: &UiLayout, view: &ViewState) -> Rect {
    let avail_h = layout.map_inner.height.saturating_sub(layout.map_legend_h);
    let cols = view.w.max(1).min(u16::MAX as i32) as u16;
    let rows = view.h.max(1).min(u16::MAX as i32) as u16;
    Rect {
        x: layout.map_inner.x,
        y: layout.map_inner.y,
        width: cols.min(layout.map_inner.width),
        height: rows.min(avail_h),
    }
}

pub fn tab_label(index: usize, tab: Tab) -> String {
    format!("{} {}", index + 1, tab.title())
}

/// Hit-test a mouse position against the sidebar tab row.
pub fn tab_at(layout: &UiLayout, col: u16, row: u16) -> Option<Tab> {
    let tabs = layout.sidebar_tabs_row;
    if tabs.height == 0 || tabs.width == 0 || row != tabs.y || !rect_contains(tabs, col, row) {
        return None;
    }
    let mut x = tabs.x;
    let right = tabs.x.saturating_add(tabs.width);
    for (i, tab) in Tab::ALL.iter().enumerate() {
        let width = tab_label(i, *tab).chars().count() as u16;
        let end = x.saturating_add(width);
        if col >= x && col < end && col < right {
            return Some(*tab);
        }
        x = end.saturating_add(1); // separator '│'
        if x >= right {
            break;
        }
    }
    None
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StreamStatus {
    Connecting,
    Connected,
    Reconnecting(String),
}

impl StreamStatus {
    pub fn label(&self) -> String {
        match self {
            StreamStatus::Connecting => "connecting".to_string(),
            StreamStatus::Connected => "connected".to_string(),
            StreamStatus::Reconnecting(e) => format!("reconnecting ({})", truncate_chars(e, 40)),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tone {
    Info,
    Ok,
    Error,
}

#[derive(Debug, Clone)]
pub struct Toast {
    pub text: String,
    pub tone: Tone,
    pub at: Instant,
}

impl Toast {
    pub fn visible(&self) -> bool {
        self.at.elapsed() < Duration::from_secs(8)
    }
}

#[derive(Debug, Clone)]
pub struct EventItem {
    pub seq: i64,
    pub tick: i64,
    pub typ: String,
    pub summary: String,
}

#[derive(Debug, Clone)]
pub enum Overlay {
    Help {
        scroll: u16,
    },
    Output {
        title: String,
        text: String,
        scroll: u16,
    },
    Confirm {
        title: String,
        message: String,
        action: ConfirmAction,
    },
    Prompt {
        title: String,
        prompt: String,
        input: TextInput,
        kind: PromptKind,
    },
    Palette(PaletteState),
}

#[derive(Debug, Clone)]
pub enum ConfirmAction {
    Deconstruct { x: i32, y: i32 },
    CancelOp { op_id: String },
    StartWave,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PromptKind {
    MoveTo,
    Build,
    ToolFilter,
    EventFilter,
}

#[derive(Debug, Clone)]
pub struct PaletteState {
    pub query: TextInput,
    pub selected: usize,
    pub phase: PalettePhase,
}

#[derive(Debug, Clone)]
pub enum PalettePhase {
    Search,
    Args { tool_name: String, args: TextInput },
}

#[derive(Debug, Clone)]
pub enum PendingCall {
    Tool {
        name: String,
        args: Value,
        label: String,
        show_popup: bool,
    },
    SaveRender {
        view: ViewState,
    },
}

#[derive(Debug, Default)]
pub struct KeyOutcome {
    pub quit: bool,
    pub refresh: bool,
    pub calls: Vec<PendingCall>,
}

pub struct RefreshResult {
    pub seq: u64,
    pub daemon_connected: bool,
    pub mod_connected: bool,
    pub health_error: Option<String>,
    pub state: Option<Value>,
    pub area: Option<AreaData>,
    pub actions: Option<Vec<Value>>,
    pub tools: Option<Vec<ToolSpec>>,
    pub used_view: Option<(i32, i32, i32, i32)>,
    pub last_error: Option<String>,
}

pub enum Msg {
    Input(crossterm::event::Event),
    Refresh(RefreshResult),
    StreamStatus(StreamStatus),
    StreamEvent(Value),
    ToolDone {
        label: String,
        result: Result<ToolResult, String>,
        show_popup: bool,
    },
    RenderSaved {
        result: Result<Vec<String>, String>,
    },
}

pub struct App {
    pub opts: TuiOptions,
    pub daemon: DaemonClient,
    pub daemon_connected: bool,
    pub mod_connected: bool,
    pub health_error: Option<String>,
    pub last_error: Option<String>,
    pub state: Option<Value>,
    pub area: Option<AreaData>,
    pub actions: Vec<Value>,
    pub tools: Vec<ToolSpec>,
    pub view: ViewState,
    pub view_initialized: bool,
    pub cursor: (i32, i32),
    pub cursor_initialized: bool,
    pub selected_tab: Tab,
    pub overlay: Option<Overlay>,
    pub tools_filter: String,
    pub tool_selected: usize,
    pub action_selected: usize,
    pub event_filter: String,
    pub events: Vec<EventItem>,
    pub events_scroll: usize,
    pub details_scroll: u16,
    pub help_scroll: u16,
    pub stream_status: StreamStatus,
    pub toast: Option<Toast>,
    pub refreshing: bool,
    pub pending_refresh: bool,
    pub refresh_requested: bool,
    pub last_refresh_label: String,
    pub seq: u64,
    pub last_applied_seq: u64,
}

impl App {
    pub fn new(opts: TuiOptions, daemon: DaemonClient) -> Self {
        let opts = opts.sanitized();
        let view = ViewState {
            x: 0,
            y: 0,
            w: opts.width,
            h: opts.height,
            map_w: 0,
            map_h: 0,
        };
        Self {
            opts,
            daemon,
            daemon_connected: false,
            mod_connected: false,
            health_error: None,
            last_error: None,
            state: None,
            area: None,
            actions: Vec::new(),
            tools: Vec::new(),
            view,
            view_initialized: false,
            cursor: (0, 0),
            cursor_initialized: false,
            selected_tab: Tab::Details,
            overlay: None,
            tools_filter: String::new(),
            tool_selected: 0,
            action_selected: 0,
            event_filter: String::new(),
            events: Vec::new(),
            events_scroll: 0,
            details_scroll: 0,
            help_scroll: 0,
            stream_status: StreamStatus::Connecting,
            toast: None,
            refreshing: false,
            pending_refresh: false,
            refresh_requested: false,
            last_refresh_label: String::new(),
            seq: 0,
            last_applied_seq: 0,
        }
    }

    pub fn toast(&mut self, tone: Tone, text: impl Into<String>) {
        self.toast = Some(Toast {
            text: text.into(),
            tone,
            at: Instant::now(),
        });
    }
    pub fn toast_ok(&mut self, text: impl Into<String>) {
        self.toast(Tone::Ok, text);
    }
    pub fn toast_error(&mut self, text: impl Into<String>) {
        self.toast(Tone::Error, text);
    }
    pub fn toast_info(&mut self, text: impl Into<String>) {
        self.toast(Tone::Info, text);
    }

    pub fn state_in_game(&self) -> bool {
        self.state
            .as_ref()
            .and_then(|s| s.get("inGame").and_then(|v| v.as_bool()))
            .unwrap_or(false)
    }

    pub fn state_paused(&self) -> bool {
        self.state
            .as_ref()
            .and_then(|s| s.get("paused").and_then(|v| v.as_bool()))
            .unwrap_or(false)
    }

    pub fn assistant_tile(&self) -> Option<(i32, i32)> {
        let a = self.state.as_ref()?.get("assistant")?.as_object()?;
        let x = a.get("x")?.as_f64()?;
        let y = a.get("y")?.as_f64()?;
        if !x.is_finite() || !y.is_finite() {
            return None;
        }
        Some((x.floor() as i32, y.floor() as i32))
    }

    pub fn core_center_tile(&self) -> Option<(i32, i32)> {
        let c = self.state.as_ref()?.get("core")?.as_object()?;
        let x = c.get("x")?.as_i64()? as i32;
        let y = c.get("y")?.as_i64()? as i32;
        let size = c.get("size").and_then(|v| v.as_i64()).unwrap_or(1) as i32;
        Some((x + size / 2, y + size / 2))
    }

    pub fn filtered_events(&self) -> Vec<&EventItem> {
        self.events
            .iter()
            .filter(|e| event_matches(&self.event_filter, &e.typ))
            .collect()
    }

    pub fn filtered_tools(&self) -> Vec<&ToolSpec> {
        filter_tools(&self.tools, &self.tools_filter)
    }

    pub fn push_event(&mut self, v: Value) {
        let typ = v
            .get("type")
            .and_then(|x| x.as_str())
            .unwrap_or("")
            .to_string();
        if typ == "heartbeat" || typ.is_empty() {
            return;
        }
        let seq = v.get("seq").and_then(|x| x.as_i64()).unwrap_or(0);
        let tick = v.get("tick").and_then(|x| x.as_i64()).unwrap_or(-1);
        let data = v.get("data").cloned().unwrap_or(Value::Null);
        self.events.push(EventItem {
            seq,
            tick,
            typ,
            summary: truncate_chars(&serde_json::to_string(&data).unwrap_or_default(), 120),
        });
        if self.events.len() > 400 {
            let excess = self.events.len() - 400;
            self.events.drain(0..excess);
        }
    }

    pub fn apply_refresh(&mut self, res: RefreshResult) {
        if res.seq > 0 && res.seq < self.last_applied_seq {
            self.refreshing = false;
            return;
        }
        if res.seq > self.last_applied_seq {
            self.last_applied_seq = res.seq;
        }
        self.refreshing = false;
        self.last_refresh_label = format_utc_hms();
        self.daemon_connected = res.daemon_connected;
        self.mod_connected = res.mod_connected;
        self.health_error = res.health_error;
        self.last_error = res.last_error;
        if let Some(tools) = res.tools {
            if self.tools.is_empty() {
                self.tools = tools;
                self.tool_selected = 0;
            }
        }
        if let Some(state) = res.state {
            if let Some(mw) = state.pointer("/map/width").and_then(|v| v.as_i64()) {
                if mw > 0 {
                    self.view.map_w = mw as i32;
                }
            }
            if let Some(mh) = state.pointer("/map/height").and_then(|v| v.as_i64()) {
                if mh > 0 {
                    self.view.map_h = mh as i32;
                }
            }
            self.state = Some(state);
            if !self.view_initialized {
                if let Some((x, y, w, h)) = res.used_view {
                    self.view.x = x;
                    self.view.y = y;
                    self.view.w = w;
                    self.view.h = h;
                    self.view_initialized = true;
                    if let Some(c) = self.assistant_tile() {
                        self.cursor = c;
                    } else if let Some(c) = self.core_center_tile() {
                        self.cursor = c;
                    } else {
                        self.cursor = (x + w / 2, y + h / 2);
                    }
                    self.cursor_initialized = true;
                }
            }
            if let Some(area) = res.area {
                self.area = Some(area);
            }
            if !self.state_in_game() {
                self.area = None;
            }
        } else {
            self.state = None;
            if !self.mod_connected {
                self.area = None;
            }
        }
        if let Some(actions) = res.actions {
            self.actions = actions;
            if self.actions.is_empty() {
                self.action_selected = 0;
            } else {
                self.action_selected = self.action_selected.min(self.actions.len() - 1);
            }
        }
    }

    pub fn take_refresh_request(&mut self) -> bool {
        std::mem::take(&mut self.refresh_requested)
    }

    pub fn on_tool_done(
        &mut self,
        label: String,
        result: Result<ToolResult, String>,
        show_popup: bool,
    ) {
        match result {
            Ok(res) => {
                let mut text = res.text.clone();
                if !res.data.is_null() && res.data != json!({}) {
                    text.push_str("\n\n");
                    text.push_str(&serde_json::to_string_pretty(&res.data).unwrap_or_default());
                }
                let mut saved_note = String::new();
                if let Some(img) = &res.image {
                    match save_tool_image(&label, img) {
                        Ok(path) => {
                            saved_note = format!(" [image saved: {}]", path.display());
                            text.push_str(&format!("\n\n[image saved: {}]", path.display()));
                        }
                        Err(e) => {
                            saved_note = format!(" [image save failed: {e}]");
                            text.push_str(&format!("\n\n[image save failed: {e}]"));
                        }
                    }
                }
                let first = truncate_chars(res.text.lines().next().unwrap_or("ok"), 80);
                self.toast_ok(format!("{label}: {first}{saved_note}"));
                if show_popup {
                    self.overlay = Some(Overlay::Output {
                        title: label,
                        text,
                        scroll: 0,
                    });
                }
            }
            Err(e) => {
                self.toast_error(format!("{label}: {}", truncate_chars(&e, 140)));
                if show_popup {
                    self.overlay = Some(Overlay::Output {
                        title: format!("{label} — error"),
                        text: e,
                        scroll: 0,
                    });
                }
            }
        }
        self.refresh_requested = true;
    }

    pub fn on_render_saved(&mut self, result: Result<Vec<String>, String>) {
        match result {
            Ok(paths) => {
                let msg = format!("saved {}", paths.join(", "));
                self.toast_ok(msg);
            }
            Err(e) => self.toast_error(format!("render save failed: {e}")),
        }
    }

    // -----------------------------------------------------------------------
    // Navigation and sidebar
    // -----------------------------------------------------------------------

    fn clamp_view(&mut self) {
        if self.view.map_w > 0 {
            self.view.w = self.view.w.min(self.view.map_w);
            self.view.x = self.view.x.clamp(0, (self.view.map_w - self.view.w).max(0));
        }
        if self.view.map_h > 0 {
            self.view.h = self.view.h.min(self.view.map_h);
            self.view.y = self.view.y.clamp(0, (self.view.map_h - self.view.h).max(0));
        }
        self.view.w = self.view.w.max(1);
        self.view.h = self.view.h.max(1);
    }

    fn ensure_cursor_visible(&mut self) {
        if self.cursor.0 < self.view.x {
            self.view.x = self.cursor.0;
        }
        if self.cursor.0 >= self.view.x + self.view.w {
            self.view.x = self.cursor.0 - self.view.w + 1;
        }
        if self.cursor.1 < self.view.y {
            self.view.y = self.cursor.1;
        }
        if self.cursor.1 >= self.view.y + self.view.h {
            self.view.y = self.cursor.1 - self.view.h + 1;
        }
        self.clamp_view();
    }

    fn move_cursor(&mut self, dx: i32, dy: i32, out: &mut KeyOutcome) {
        if !self.view_initialized {
            return;
        }
        let mut nx = self.cursor.0 + dx;
        let mut ny = self.cursor.1 + dy;
        if self.view.map_w > 0 {
            nx = nx.clamp(0, self.view.map_w - 1);
        }
        if self.view.map_h > 0 {
            ny = ny.clamp(0, self.view.map_h - 1);
        }
        if nx == self.cursor.0 && ny == self.cursor.1 {
            return;
        }
        self.cursor = (nx, ny);
        self.ensure_cursor_visible();
        out.refresh = true;
    }

    fn zoom(&mut self, delta: i32, out: &mut KeyOutcome) {
        if !self.view_initialized {
            return;
        }
        let max_w = if self.view.map_w > 0 {
            self.view.map_w.min(160)
        } else {
            160
        };
        let max_h = if self.view.map_h > 0 {
            self.view.map_h.min(100)
        } else {
            100
        };
        let w = (self.view.w + delta).clamp(8, max_w.max(8));
        let mut h = (self.view.h + delta).clamp(6, max_h.max(6));
        while w * h > 32768 && h > 6 {
            h -= 1;
        }
        if w == self.view.w && h == self.view.h {
            return;
        }
        self.view.w = w;
        self.view.h = h;
        self.ensure_cursor_visible();
        out.refresh = true;
    }

    fn center_on_tile(&mut self, x: i32, y: i32, out: &mut KeyOutcome) {
        if !self.view_initialized {
            self.toast_info("still waiting for game state...");
            return;
        }
        self.cursor = (x, y);
        self.cursor_initialized = true;
        self.view.x = x - self.view.w / 2;
        self.view.y = y - self.view.h / 2;
        self.clamp_view();
        out.refresh = true;
    }

    fn center_on_assistant(&mut self, out: &mut KeyOutcome) {
        if let Some((x, y)) = self.assistant_tile() {
            self.center_on_tile(x, y, out);
        } else if let Some((x, y)) = self.core_center_tile() {
            self.center_on_tile(x, y, out);
        } else {
            self.toast_info("no assistant/core position yet");
        }
    }

    fn center_on_core(&mut self, out: &mut KeyOutcome) {
        if let Some((x, y)) = self.core_center_tile() {
            self.center_on_tile(x, y, out);
        } else {
            self.toast_info("no core position yet");
        }
    }

    fn sidebar_down(&mut self) {
        match self.selected_tab {
            Tab::Actions => {
                if !self.actions.is_empty() {
                    self.action_selected = (self.action_selected + 1).min(self.actions.len() - 1);
                }
            }
            Tab::Tools => {
                let len = self.filtered_tools().len();
                if len > 0 {
                    self.tool_selected = (self.tool_selected + 1).min(len - 1);
                }
            }
            Tab::Events => {
                self.events_scroll = self.events_scroll.saturating_sub(1);
            }
            Tab::Details => self.details_scroll = self.details_scroll.saturating_add(1),
            Tab::Help => self.help_scroll = self.help_scroll.saturating_add(1),
        }
    }

    fn sidebar_up(&mut self) {
        match self.selected_tab {
            Tab::Actions => self.action_selected = self.action_selected.saturating_sub(1),
            Tab::Tools => self.tool_selected = self.tool_selected.saturating_sub(1),
            Tab::Events => self.events_scroll = self.events_scroll.saturating_add(1),
            Tab::Details => self.details_scroll = self.details_scroll.saturating_sub(1),
            Tab::Help => self.help_scroll = self.help_scroll.saturating_sub(1),
        }
    }

    fn open_palette(&mut self) {
        self.overlay = Some(Overlay::Palette(PaletteState {
            query: TextInput::default(),
            selected: 0,
            phase: PalettePhase::Search,
        }));
    }

    fn open_tool_direct(&mut self) {
        let selected = {
            let filtered = self.filtered_tools();
            filtered.get(self.tool_selected).map(|t| (*t).clone())
        };
        let Some(tool) = selected else {
            self.toast_info("no tool selected");
            return;
        };
        let args = prefill_tool_args(&tool);
        self.overlay = Some(Overlay::Palette(PaletteState {
            query: TextInput::default(),
            selected: self.tool_selected,
            phase: PalettePhase::Args {
                tool_name: tool.name.clone(),
                args: TextInput::new(&args),
            },
        }));
    }

    fn selected_action(&self) -> Option<&Value> {
        self.actions.get(self.action_selected)
    }

    fn sidebar_enter(&mut self, out: &mut KeyOutcome) {
        match self.selected_tab {
            Tab::Actions => {
                let op_id = self
                    .selected_action()
                    .and_then(|a| a.get("opId"))
                    .and_then(|v| v.as_str())
                    .map(|s| s.to_string());
                if let Some(op_id) = op_id {
                    out.calls.push(PendingCall::Tool {
                        name: "action.get".to_string(),
                        args: json!({ "opId": op_id }),
                        label: "action.get".to_string(),
                        show_popup: true,
                    });
                } else {
                    self.toast_info("no operation selected");
                }
            }
            Tab::Tools => self.open_tool_direct(),
            _ => {}
        }
    }

    // -----------------------------------------------------------------------
    // Key handling
    // -----------------------------------------------------------------------

    pub fn handle_key(&mut self, key: KeyEvent) -> KeyOutcome {
        let mut out = KeyOutcome::default();
        if key.kind == KeyEventKind::Release {
            return out;
        }
        if key.modifiers.contains(KeyModifiers::CONTROL)
            && matches!(key.code, KeyCode::Char('c') | KeyCode::Char('C'))
        {
            out.quit = true;
            return out;
        }
        if self.overlay.is_some() {
            self.handle_overlay_key(key, &mut out);
            return out;
        }

        match key.code {
            KeyCode::Char('q') => out.quit = true,
            KeyCode::Char('?') => self.overlay = Some(Overlay::Help { scroll: 0 }),
            KeyCode::Char('r') => {
                out.refresh = true;
                self.toast_info("refreshing...");
            }
            KeyCode::Tab => self.selected_tab = self.selected_tab.next(),
            KeyCode::BackTab => self.selected_tab = self.selected_tab.prev(),
            KeyCode::Char(c @ '1'..='5') => {
                self.selected_tab = Tab::from_index((c as u8 - b'1') as usize);
            }
            KeyCode::Left | KeyCode::Char('a') | KeyCode::Char('A') => {
                self.move_cursor(-1, 0, &mut out)
            }
            KeyCode::Right | KeyCode::Char('d') | KeyCode::Char('D') => {
                self.move_cursor(1, 0, &mut out)
            }
            KeyCode::Up | KeyCode::Char('w') => self.move_cursor(0, -1, &mut out),
            // Lowercase 's' is reserved for saving a render; Shift-S pans down.
            KeyCode::Down | KeyCode::Char('S') => self.move_cursor(0, 1, &mut out),
            KeyCode::Char('+') | KeyCode::Char('=') | KeyCode::PageUp => self.zoom(-4, &mut out),
            KeyCode::Char('-') | KeyCode::Char('_') | KeyCode::PageDown => self.zoom(4, &mut out),
            KeyCode::Char('g') => self.center_on_assistant(&mut out),
            KeyCode::Char('c') => self.center_on_core(&mut out),
            KeyCode::Char(':') | KeyCode::Char('t') | KeyCode::Char('/') => self.open_palette(),
            KeyCode::Char('m') => {
                let prefill = self
                    .assistant_tile()
                    .map(|(x, y)| format!("{}.5 {}", x, y + 1))
                    .unwrap_or_default();
                self.overlay = Some(Overlay::Prompt {
                    title: "Move assistant".to_string(),
                    prompt: "target tile x y [tolerance]".to_string(),
                    input: TextInput::new(&prefill),
                    kind: PromptKind::MoveTo,
                });
            }
            KeyCode::Char('b') => {
                self.overlay = Some(Overlay::Prompt {
                    title: "Build block".to_string(),
                    prompt: "block x y [rotation]".to_string(),
                    input: TextInput::new("conveyor "),
                    kind: PromptKind::Build,
                });
            }
            KeyCode::Char('x') => {
                if self.cursor_initialized {
                    let (x, y) = self.cursor;
                    self.overlay = Some(Overlay::Confirm {
                        title: "Deconstruct".to_string(),
                        message: format!("Queue deconstruct at tile ({x},{y})?"),
                        action: ConfirmAction::Deconstruct { x, y },
                    });
                } else {
                    self.toast_info("cursor not on a tile yet");
                }
            }
            KeyCode::Char('i') => {
                if self.cursor_initialized {
                    let (x, y) = self.cursor;
                    out.calls.push(PendingCall::Tool {
                        name: "action.mine".to_string(),
                        args: json!({"x": x, "y": y, "untilAmount": 1}),
                        label: "action.mine".to_string(),
                        show_popup: false,
                    });
                } else {
                    self.toast_info("cursor not on a tile yet");
                }
            }
            KeyCode::Char('p') => {
                let paused = self.state_paused();
                let (name, label) = if paused {
                    ("game.resume", "game.resume")
                } else {
                    ("game.pause", "game.pause")
                };
                out.calls.push(PendingCall::Tool {
                    name: name.to_string(),
                    args: json!({}),
                    label: label.to_string(),
                    show_popup: false,
                });
            }
            KeyCode::Char('n') | KeyCode::Char('W') => {
                self.overlay = Some(Overlay::Confirm {
                    title: "Start wave".to_string(),
                    message: "Trigger the next enemy wave now?".to_string(),
                    action: ConfirmAction::StartWave,
                });
            }
            KeyCode::Char('s') => {
                if self.view_initialized {
                    out.calls.push(PendingCall::SaveRender {
                        view: self.view.clone(),
                    });
                } else {
                    self.toast_info("no map view to render yet");
                }
            }
            KeyCode::Char('C') => {
                if self.selected_tab == Tab::Actions {
                    if let Some(op) = self.selected_action() {
                        let status = op.get("status").and_then(|v| v.as_str()).unwrap_or("");
                        let op_id = op.get("opId").and_then(|v| v.as_str()).unwrap_or("");
                        let kind = op.get("kind").and_then(|v| v.as_str()).unwrap_or("");
                        if status == "running" || status == "queued" {
                            self.overlay = Some(Overlay::Confirm {
                                title: "Cancel operation".to_string(),
                                message: format!("Cancel {op_id} ({kind}, {status})?"),
                                action: ConfirmAction::CancelOp {
                                    op_id: op_id.to_string(),
                                },
                            });
                        } else {
                            self.toast_info(format!("{op_id} is not running (status {status})"));
                        }
                    } else {
                        self.toast_info("no operation selected");
                    }
                } else {
                    self.toast_info("switch to Actions tab (2) to cancel an operation");
                }
            }
            KeyCode::Char('f') => match self.selected_tab {
                Tab::Events => {
                    self.overlay = Some(Overlay::Prompt {
                        title: "Event filter".to_string(),
                        prompt: "types / substring (comma separated, e.g. op.*,block.*)"
                            .to_string(),
                        input: TextInput::new(&self.event_filter),
                        kind: PromptKind::EventFilter,
                    });
                }
                Tab::Tools => {
                    self.overlay = Some(Overlay::Prompt {
                        title: "Tool filter".to_string(),
                        prompt: "keywords (name/category/summary)".to_string(),
                        input: TextInput::new(&self.tools_filter),
                        kind: PromptKind::ToolFilter,
                    });
                }
                _ => {}
            },
            KeyCode::Char('j') => self.sidebar_down(),
            KeyCode::Char('k') => self.sidebar_up(),
            KeyCode::Enter => self.sidebar_enter(&mut out),
            KeyCode::Esc => {
                self.toast = None;
            }
            _ => {}
        }
        out
    }

    pub fn handle_mouse(&mut self, mouse: MouseEvent, area: Rect) -> KeyOutcome {
        let mut out = KeyOutcome::default();
        let layout = compute_layout(area);
        if self.overlay.is_some() {
            match mouse.kind {
                MouseEventKind::ScrollUp => self.scroll_overlay(-1),
                MouseEventKind::ScrollDown => self.scroll_overlay(1),
                _ => {}
            }
            return out;
        }
        match mouse.kind {
            MouseEventKind::Down(MouseButton::Left) => {
                if let Some(tab) = tab_at(&layout, mouse.column, mouse.row) {
                    self.selected_tab = tab;
                    return out;
                }
                if self.view_initialized
                    && self.area.is_some()
                    && self.empty_state_message().is_empty()
                {
                    let cells = map_cells_rect(&layout, &self.view);
                    if rect_contains(cells, mouse.column, mouse.row) {
                        let mut tx = self.view.x + (mouse.column - cells.x) as i32;
                        let mut ty = self.view.y + (mouse.row - cells.y) as i32;
                        if self.view.map_w > 0 {
                            tx = tx.clamp(0, self.view.map_w - 1);
                        }
                        if self.view.map_h > 0 {
                            ty = ty.clamp(0, self.view.map_h - 1);
                        }
                        self.cursor = (tx, ty);
                        self.cursor_initialized = true;
                    }
                }
            }
            MouseEventKind::ScrollUp => {
                if rect_contains(layout.map_area, mouse.column, mouse.row) {
                    self.zoom(-4, &mut out);
                } else if rect_contains(layout.side_area, mouse.column, mouse.row) {
                    self.sidebar_up();
                }
            }
            MouseEventKind::ScrollDown => {
                if rect_contains(layout.map_area, mouse.column, mouse.row) {
                    self.zoom(4, &mut out);
                } else if rect_contains(layout.side_area, mouse.column, mouse.row) {
                    self.sidebar_down();
                }
            }
            _ => {}
        }
        out
    }

    fn scroll_overlay(&mut self, delta: i32) {
        let Some(overlay) = self.overlay.take() else {
            return;
        };
        match overlay {
            Overlay::Help { scroll } => {
                let next = if delta < 0 {
                    scroll.saturating_sub(1)
                } else {
                    scroll.saturating_add(1)
                };
                self.overlay = Some(Overlay::Help { scroll: next });
            }
            Overlay::Output {
                title,
                text,
                scroll,
            } => {
                let next = if delta < 0 {
                    scroll.saturating_sub(1)
                } else {
                    scroll.saturating_add(1)
                };
                self.overlay = Some(Overlay::Output {
                    title,
                    text,
                    scroll: next,
                });
            }
            Overlay::Palette(mut palette) => {
                if matches!(palette.phase, PalettePhase::Search) {
                    let query = palette.query.text();
                    let len = filter_tools(&self.tools, &query).len();
                    if len > 0 {
                        if delta < 0 {
                            palette.selected = palette.selected.saturating_sub(1);
                        } else {
                            palette.selected = (palette.selected + 1).min(len - 1);
                        }
                    }
                }
                self.overlay = Some(Overlay::Palette(palette));
            }
            other => self.overlay = Some(other),
        }
    }

    fn handle_overlay_key(&mut self, key: KeyEvent, out: &mut KeyOutcome) {
        let Some(overlay) = self.overlay.take() else {
            return;
        };
        match overlay {
            Overlay::Help { scroll } => {
                let next = match key.code {
                    KeyCode::Esc | KeyCode::Char('q') | KeyCode::Char('?') | KeyCode::Enter => None,
                    KeyCode::Up | KeyCode::Char('k') => Some(scroll.saturating_sub(1)),
                    KeyCode::Down | KeyCode::Char('j') => Some(scroll.saturating_add(1)),
                    KeyCode::PageUp => Some(scroll.saturating_sub(10)),
                    KeyCode::PageDown => Some(scroll.saturating_add(10)),
                    _ => Some(scroll),
                };
                if let Some(scroll) = next {
                    self.overlay = Some(Overlay::Help { scroll });
                }
            }
            Overlay::Output {
                title,
                text,
                mut scroll,
            } => match key.code {
                KeyCode::Esc | KeyCode::Char('q') | KeyCode::Enter => {}
                KeyCode::Up | KeyCode::Char('k') | KeyCode::PageUp => {
                    let step = if key.code == KeyCode::PageUp { 10 } else { 1 };
                    scroll = scroll.saturating_sub(step);
                    self.overlay = Some(Overlay::Output {
                        title,
                        text,
                        scroll,
                    });
                }
                KeyCode::Down | KeyCode::Char('j') | KeyCode::PageDown => {
                    let step = if key.code == KeyCode::PageDown { 10 } else { 1 };
                    scroll = scroll.saturating_add(step);
                    self.overlay = Some(Overlay::Output {
                        title,
                        text,
                        scroll,
                    });
                }
                _ => {
                    self.overlay = Some(Overlay::Output {
                        title,
                        text,
                        scroll,
                    })
                }
            },
            Overlay::Confirm {
                title,
                message,
                action,
            } => match key.code {
                KeyCode::Char('y') | KeyCode::Char('Y') | KeyCode::Enter => {
                    self.execute_confirmed(action, out);
                }
                KeyCode::Char('n') | KeyCode::Char('N') | KeyCode::Esc => {
                    self.toast_info("cancelled");
                }
                _ => {
                    self.overlay = Some(Overlay::Confirm {
                        title,
                        message,
                        action,
                    });
                }
            },
            Overlay::Prompt {
                title,
                prompt,
                mut input,
                kind,
            } => match input.handle_key(&key) {
                InputAction::Cancel => {}
                InputAction::Submit => {
                    self.submit_prompt(kind, input.text(), out);
                }
                InputAction::None => {
                    self.overlay = Some(Overlay::Prompt {
                        title,
                        prompt,
                        input,
                        kind,
                    });
                }
            },
            Overlay::Palette(mut palette) => {
                match &mut palette.phase {
                    PalettePhase::Search => match key.code {
                        KeyCode::Esc => {}
                        KeyCode::Up => {
                            palette.selected = palette.selected.saturating_sub(1);
                            self.overlay = Some(Overlay::Palette(palette));
                        }
                        KeyCode::Down => {
                            let query = palette.query.text();
                            let len = filter_tools(&self.tools, &query).len();
                            if len > 0 {
                                palette.selected = (palette.selected + 1).min(len - 1);
                            }
                            self.overlay = Some(Overlay::Palette(palette));
                        }
                        KeyCode::Enter => {
                            let query = palette.query.text();
                            let chosen = filter_tools(&self.tools, &query)
                                .get(palette.selected)
                                .map(|t| (*t).clone());
                            if let Some(tool) = chosen {
                                let args = prefill_tool_args(&tool);
                                palette.phase = PalettePhase::Args {
                                    tool_name: tool.name.clone(),
                                    args: TextInput::new(&args),
                                };
                                palette.selected = 0;
                                self.overlay = Some(Overlay::Palette(palette));
                            } else {
                                self.toast_info("no matching tool");
                            }
                        }
                        _ => match palette.query.handle_key(&key) {
                            InputAction::Cancel => {}
                            InputAction::Submit => {
                                self.overlay = Some(Overlay::Palette(palette));
                            }
                            InputAction::None => {
                                palette.selected = palette.selected.min(
                                    filter_tools(&self.tools, &palette.query.text())
                                        .len()
                                        .saturating_sub(1),
                                );
                                self.overlay = Some(Overlay::Palette(palette));
                            }
                        },
                    },
                    PalettePhase::Args { tool_name, args } => {
                        if key.code == KeyCode::Esc {
                            // Return to overlay closed (cancel).
                            return;
                        }
                        match args.handle_key(&key) {
                            InputAction::Cancel => {}
                            InputAction::Submit => {
                                let raw = args.text();
                                match serde_json::from_str::<Value>(&raw) {
                                    Ok(v) if v.is_object() => {
                                        let tool = tool_name.clone();
                                        out.calls.push(PendingCall::Tool {
                                            name: tool.clone(),
                                            args: v,
                                            label: tool,
                                            show_popup: true,
                                        });
                                    }
                                    Ok(_) => {
                                        self.toast_error("args must be a JSON object");
                                        self.overlay = Some(Overlay::Palette(palette));
                                    }
                                    Err(e) => {
                                        self.toast_error(format!("invalid JSON args: {e}"));
                                        self.overlay = Some(Overlay::Palette(palette));
                                    }
                                }
                            }
                            InputAction::None => {
                                self.overlay = Some(Overlay::Palette(palette));
                            }
                        }
                    }
                }
            }
        }
    }

    fn execute_confirmed(&mut self, action: ConfirmAction, out: &mut KeyOutcome) {
        match action {
            ConfirmAction::Deconstruct { x, y } => {
                out.calls.push(PendingCall::Tool {
                    name: "action.deconstruct".to_string(),
                    args: json!({"x": x, "y": y}),
                    label: "action.deconstruct".to_string(),
                    show_popup: false,
                });
            }
            ConfirmAction::CancelOp { op_id } => {
                out.calls.push(PendingCall::Tool {
                    name: "action.cancel".to_string(),
                    args: json!({"opId": op_id}),
                    label: "action.cancel".to_string(),
                    show_popup: false,
                });
            }
            ConfirmAction::StartWave => {
                out.calls.push(PendingCall::Tool {
                    name: "game.start_wave".to_string(),
                    args: json!({}),
                    label: "game.start_wave".to_string(),
                    show_popup: false,
                });
            }
        }
    }

    fn submit_prompt(&mut self, kind: PromptKind, text: String, out: &mut KeyOutcome) {
        let parts: Vec<&str> = text
            .split(|c: char| c == ',' || c.is_whitespace())
            .filter(|s| !s.is_empty())
            .collect();
        match kind {
            PromptKind::MoveTo => {
                if parts.len() < 2 {
                    self.toast_error("move_to requires: x y [tolerance]");
                    return;
                }
                let x = parts[0].parse::<f64>();
                let y = parts[1].parse::<f64>();
                match (x, y) {
                    (Ok(x), Ok(y)) => {
                        let mut args = json!({"x": x, "y": y});
                        if let Some(t) = parts.get(2) {
                            match t.parse::<f64>() {
                                Ok(tol) => args["tolerance"] = json!(tol),
                                Err(_) => {
                                    self.toast_error("invalid tolerance");
                                    return;
                                }
                            }
                        }
                        out.calls.push(PendingCall::Tool {
                            name: "action.move_to".to_string(),
                            args,
                            label: "action.move_to".to_string(),
                            show_popup: false,
                        });
                    }
                    _ => self.toast_error("invalid x/y numbers"),
                }
            }
            PromptKind::Build => {
                if parts.len() < 3 {
                    self.toast_error("build requires: block x y [rotation]");
                    return;
                }
                let block = parts[0].to_string();
                let x = parts[1].parse::<i64>();
                let y = parts[2].parse::<i64>();
                match (x, y) {
                    (Ok(x), Ok(y)) => {
                        let mut args = json!({"block": block, "x": x, "y": y});
                        if let Some(r) = parts.get(3) {
                            match r.parse::<i64>() {
                                Ok(rot) => args["rotation"] = json!(rot),
                                Err(_) => {
                                    self.toast_error("invalid rotation");
                                    return;
                                }
                            }
                        }
                        out.calls.push(PendingCall::Tool {
                            name: "action.build".to_string(),
                            args,
                            label: "action.build".to_string(),
                            show_popup: false,
                        });
                    }
                    _ => self.toast_error("invalid x/y integers"),
                }
            }
            PromptKind::ToolFilter => {
                self.tools_filter = text.trim().to_string();
                self.tool_selected = 0;
            }
            PromptKind::EventFilter => {
                self.event_filter = text.trim().to_string();
                self.events_scroll = 0;
            }
        }
    }

    // -----------------------------------------------------------------------
    // Text content helpers
    // -----------------------------------------------------------------------

    pub fn details_lines(&self) -> Vec<String> {
        let mut lines = Vec::new();
        let (cx, cy) = self.cursor;
        lines.push(format!("Cursor: ({cx}, {cy})"));
        if let Some(area) = &self.area {
            lines.push(format!(
                "Snapshot: ({},{}) {}x{} (map {}x{})",
                area.x,
                area.y,
                area.w,
                area.h,
                area.map_width.unwrap_or(self.view.map_w),
                area.map_height.unwrap_or(self.view.map_h)
            ));
            if let Some(tile) = area.tiles.iter().find(|t| t.x == cx && t.y == cy) {
                lines.push(format!(
                    "Tile: floor={} overlay={} block={} solid={} drop={}",
                    tile.floor,
                    if tile.overlay.is_empty() {
                        "-"
                    } else {
                        &tile.overlay
                    },
                    if tile.block.is_empty() {
                        "-"
                    } else {
                        &tile.block
                    },
                    tile.solid,
                    tile.drop.as_deref().unwrap_or("-")
                ));
                let mut tj = Map::new();
                tj.insert("x".into(), json!(tile.x));
                tj.insert("y".into(), json!(tile.y));
                tj.insert("floor".into(), json!(tile.floor));
                tj.insert("overlay".into(), json!(tile.overlay));
                tj.insert("block".into(), json!(tile.block));
                tj.insert("solid".into(), json!(tile.solid));
                if let Some(d) = &tile.drop {
                    tj.insert("drop".into(), json!(d));
                }
                lines.push("Tile JSON:".to_string());
                for l in serde_json::to_string_pretty(&Value::Object(tj))
                    .unwrap_or_default()
                    .lines()
                {
                    lines.push(format!("  {l}"));
                }
            } else {
                lines.push("Tile: (not in current snapshot)".to_string());
            }
            if let Some(b) = area
                .buildings
                .iter()
                .find(|b| cx >= b.x && cy >= b.y && cx < b.x + b.size && cy < b.y + b.size)
            {
                lines.push(format!(
                    "Building: #{} {} team={} size={} hp={}/{} enabled={}",
                    b.id, b.block, b.team, b.size, b.health, b.max_health, b.enabled
                ));
            } else {
                lines.push("Building: none".to_string());
            }
            if let Some(u) = area
                .units
                .iter()
                .find(|u| !u.dead && u.x.floor() as i32 == cx && u.y.floor() as i32 == cy)
            {
                lines.push(format!(
                    "Unit: #{} {} team={} pos=({:.2},{:.2}) hp={}/{} assistant={} fly={}",
                    u.id,
                    u.unit_type,
                    u.team,
                    u.x,
                    u.y,
                    u.health,
                    u.max_health,
                    u.assistant,
                    u.flying
                ));
            }
        } else {
            lines.push("Tile: no snapshot yet".to_string());
        }
        lines.push(format!(
            "Viewport: ({},{}) {}x{} map={}x{}",
            self.view.x, self.view.y, self.view.w, self.view.h, self.view.map_w, self.view.map_h
        ));
        if let Some(state) = &self.state {
            if let Some(a) = state.get("assistant").filter(|v| !v.is_null()) {
                let id = a.get("id").and_then(|v| v.as_i64()).unwrap_or(0);
                let tp = a.get("type").and_then(|v| v.as_str()).unwrap_or("");
                let x = a.get("x").and_then(|v| v.as_f64()).unwrap_or(0.0);
                let y = a.get("y").and_then(|v| v.as_f64()).unwrap_or(0.0);
                let hp = a.get("health").and_then(|v| v.as_f64()).unwrap_or(0.0);
                let mhp = a.get("maxHealth").and_then(|v| v.as_f64()).unwrap_or(0.0);
                lines.push(format!(
                    "Assistant: #{id} {tp} pos=({x:.2},{y:.2}) hp={hp:.0}/{mhp:.0}"
                ));
                if let Some(stack) = a.get("stack").filter(|v| !v.is_null()) {
                    lines.push(format!(
                        "Assistant stack: {}",
                        serde_json::to_string(stack).unwrap_or_default()
                    ));
                }
            } else {
                lines.push("Assistant: none".to_string());
            }
            if let Some(core) = state.get("core").filter(|v| !v.is_null()) {
                lines.push(format!(
                    "Core: {} at ({},{}) hp={}/{} items={}",
                    core.get("block").and_then(|v| v.as_str()).unwrap_or(""),
                    core.get("x").and_then(|v| v.as_i64()).unwrap_or(0),
                    core.get("y").and_then(|v| v.as_i64()).unwrap_or(0),
                    core.get("health").and_then(|v| v.as_f64()).unwrap_or(0.0),
                    core.get("maxHealth")
                        .and_then(|v| v.as_f64())
                        .unwrap_or(0.0),
                    core.get("items")
                        .map(|v| serde_json::to_string(v).unwrap_or_default())
                        .unwrap_or_else(|| "{}".to_string())
                ));
            }
        }
        lines.push(format!("Operations: {}", self.actions.len()));
        lines
    }

    pub fn empty_state_message(&self) -> String {
        if !self.daemon_connected {
            let detail = self
                .health_error
                .as_deref()
                .or(self.last_error.as_deref())
                .unwrap_or("daemon not reachable");
            return format!(
                "Daemon unavailable\n{detail}\n\nCheck MINDUCTOR_DAEMON_DISCOVERY or run `minductor up`"
            );
        }
        if !self.mod_connected {
            let detail = self
                .health_error
                .as_deref()
                .unwrap_or("mod bridge not connected");
            return format!(
                "Mindustry mod not connected\n{detail}\n\nStart the server: scripts/start-server.sh\nThen: source scripts/dev-env.sh"
            );
        }
        if self.state.is_none() {
            return "Waiting for game state...".to_string();
        }
        if !self.state_in_game() {
            return "No game running\nConnect to a map in the server console or use scripts/start-server.sh"
                .to_string();
        }
        if self.area.is_none() {
            let detail = self.last_error.as_deref().unwrap_or("");
            return format!("Waiting for area snapshot...\n{detail}");
        }
        String::new()
    }
}

pub fn help_lines() -> Vec<&'static str> {
    vec![
        "MINDUCTOR TUI — Human debug console",
        "",
        "Global",
        "  q / Ctrl-C       Quit and restore terminal",
        "  ?                Toggle this help overlay",
        "  r                Force refresh now",
        "  Tab / Shift-Tab  Next / previous sidebar tab",
        "  1..5             Jump: Details/Actions/Events/Tools/Help",
        "  : / t / /        Tool palette (search, describe, invoke)",
        "  m                Prompt move_to target x y [tolerance]",
        "  b                Prompt build: block x y [rotation]",
        "  x                Confirm deconstruct at cursor tile",
        "  i                Mine cursor tile (action.mine)",
        "  p                Pause / resume game",
        "  n / W(shift)     Confirm start_wave",
        "  s                Save map render (PNG/SVG/ASCII) to .minductor/artifacts/",
        "  f                Filter (Events type filter / Tools keyword filter)",
        "  C(shift)         Cancel selected running op (Actions tab, confirms)",
        "",
        "Mouse",
        "  Left click map   Move cursor to the clicked tile",
        "  Wheel on map     Zoom in (scroll up) / zoom out (scroll down)",
        "  Wheel on sidebar Scroll details/events/help or move list selection",
        "  Click tabs       Switch sidebar tab (Details/Actions/Events/Tools/Help)",
        "  Wheel in overlay Scroll help/output or move palette selection",
        "",
        "Map navigation",
        "  Arrows / W A D   Move cursor; pans viewport when cursor reaches the edge",
        "  S(shift) / Down  Same as Down (lowercase s is reserved for save)",
        "  + / = / PgUp     Zoom in  (smaller viewport tiles)",
        "  - / _ / PgDn     Zoom out (larger viewport tiles)",
        "  g                Center on assistant (fallback core)",
        "  c                Center on core",
        "",
        "Sidebar",
        "  j / k            Move selection or scroll",
        "  Enter            Actions: show op detail; Tools: edit args & invoke",
        "",
        "Overlays",
        "  Esc              Close overlay / cancel prompt",
        "  Enter            Submit prompt or run tool args JSON",
        "  y / n            Confirm / cancel dialogs",
        "",
        "Legend",
        "  ~ water   * ore   # wall   C core   B/>/D/T/F/P/S building",
        "  @ assistant   ● ally   ◆ enemy   reversed cell = cursor",
        "  · ground  (disabled buildings are dimmed)",
    ]
}

pub fn format_utc_hms() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let (_, _, _, h, m, s) = unix_to_utc(secs);
    format!("{h:02}:{m:02}:{s:02}")
}

pub fn format_utc_stamp() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let (y, mo, d, h, mi, s) = unix_to_utc(secs);
    format!("{y:04}{mo:02}{d:02}-{h:02}{mi:02}{s:02}")
}

fn unix_to_utc(secs: u64) -> (i64, u32, u32, u32, u32, u32) {
    let days = (secs / 86400) as i64;
    let rem = secs % 86400;
    let h = (rem / 3600) as u32;
    let mi = ((rem % 3600) / 60) as u32;
    let s = (rem % 60) as u32;
    // Howard Hinnant's civil_from_days algorithm.
    let z = days + 719468;
    let era = if z >= 0 { z } else { z - 146096 } / 146097;
    let doe = (z - era * 146097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let y = if m <= 2 { y + 1 } else { y };
    (y, m, d, h, mi, s)
}

pub fn artifacts_dir() -> PathBuf {
    if let Ok(dir) = std::env::var("MINDUCTOR_DEV_ARTIFACTS") {
        if !dir.is_empty() {
            return PathBuf::from(dir);
        }
    }
    if let Ok(dir) = std::env::var("MINDUCTOR_DEV_DIR") {
        if !dir.is_empty() {
            return PathBuf::from(dir).join("artifacts");
        }
    }
    std::env::current_dir()
        .unwrap_or_else(|_| PathBuf::from("."))
        .join(".minductor")
        .join("artifacts")
}

pub fn sanitize_file_part(s: &str) -> String {
    let out: String = s
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '-' | '_') {
                c
            } else {
                '-'
            }
        })
        .collect();
    if out.is_empty() {
        "tool".to_string()
    } else {
        out
    }
}

pub fn save_tool_image(label: &str, image: &ToolImage) -> Result<PathBuf, String> {
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(&image.data)
        .map_err(|e| format!("base64 decode: {e}"))?;
    let ext = match image.mime_type.as_str() {
        "image/png" => "png",
        "image/jpeg" => "jpg",
        "image/webp" => "webp",
        _ => "bin",
    };
    let dir = artifacts_dir();
    std::fs::create_dir_all(&dir).map_err(|e| format!("mkdir {}: {e}", dir.display()))?;
    let name = format!(
        "tui-{}-{}.{}",
        sanitize_file_part(label),
        format_utc_stamp(),
        ext
    );
    let path = dir.join(name);
    std::fs::write(&path, bytes).map_err(|e| format!("write {}: {e}", path.display()))?;
    Ok(path)
}

pub fn truncate_chars(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        s.to_string()
    } else {
        let mut out: String = s.chars().take(max.saturating_sub(1)).collect();
        out.push('…');
        out
    }
}

// Small helper used by the worker to build an existing-tile JSON object.
#[allow(dead_code)]
pub fn tile_to_json(t: &TileData) -> Value {
    let mut m = Map::new();
    m.insert("x".into(), json!(t.x));
    m.insert("y".into(), json!(t.y));
    m.insert("floor".into(), json!(t.floor));
    m.insert("overlay".into(), json!(t.overlay));
    m.insert("block".into(), json!(t.block));
    m.insert("solid".into(), json!(t.solid));
    if let Some(d) = &t.drop {
        m.insert("drop".into(), json!(d));
    }
    Value::Object(m)
}
