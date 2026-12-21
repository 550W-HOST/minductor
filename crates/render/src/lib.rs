//! Schematic renderer for Mindustry world snapshots.

use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use thiserror::Error;

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct AreaSnapshot {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
    #[serde(default)]
    pub tiles: Vec<TileInfo>,
    #[serde(default)]
    pub buildings: Vec<BuildingInfo>,
    #[serde(default)]
    pub units: Vec<UnitInfo>,
    #[serde(default)]
    pub map_width: Option<i32>,
    #[serde(default)]
    pub map_height: Option<i32>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct TileInfo {
    pub x: i32,
    pub y: i32,
    #[serde(default)]
    pub floor: String,
    #[serde(default)]
    pub overlay: String,
    #[serde(default)]
    pub block: String,
    #[serde(default)]
    pub solid: bool,
    #[serde(default)]
    pub drop: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BuildingInfo {
    pub id: i64,
    pub block: String,
    #[serde(default)]
    pub team: String,
    pub x: i32,
    pub y: i32,
    #[serde(default = "one")]
    pub size: i32,
    #[serde(default)]
    pub health: f32,
    #[serde(default)]
    pub max_health: f32,
    #[serde(default)]
    pub enabled: bool,
    #[serde(default)]
    pub efficiency: f32,
}

fn one() -> i32 {
    1
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct UnitInfo {
    pub id: i64,
    #[serde(rename = "type", default)]
    pub unit_type: String,
    #[serde(default)]
    pub team: String,
    pub x: f32,
    pub y: f32,
    #[serde(default)]
    pub health: f32,
    #[serde(default)]
    pub max_health: f32,
    #[serde(default)]
    pub dead: bool,
    #[serde(default)]
    pub assistant: bool,
    #[serde(default)]
    pub flying: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RenderFormat {
    Png,
    Svg,
    Ascii,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RenderOptions {
    #[serde(default = "default_scale")]
    pub scale: u32,
    #[serde(default)]
    pub grid: bool,
    #[serde(default = "default_true")]
    pub highlight_assistant: bool,
}

fn default_scale() -> u32 {
    12
}
fn default_true() -> bool {
    true
}

impl Default for RenderOptions {
    fn default() -> Self {
        Self {
            scale: 12,
            grid: false,
            highlight_assistant: true,
        }
    }
}

#[derive(Debug, Error)]
pub enum RenderError {
    #[error("invalid area or options: {0}")]
    Invalid(String),
    #[error("render failed: {0}")]
    Render(String),
}

/// Pixel dimensions of the PNG/SVG viewport.
pub fn dimensions(area: &AreaSnapshot, opts: &RenderOptions) -> (u32, u32) {
    let scale = opts.scale.clamp(4, 32);
    (area.w.max(1) as u32 * scale, area.h.max(1) as u32 * scale)
}

fn validate(area: &AreaSnapshot, opts: &RenderOptions) -> Result<u32, RenderError> {
    if area.w <= 0 || area.h <= 0 {
        return Err(RenderError::Invalid(
            "area width and height must be positive".into(),
        ));
    }
    if area.w > 400 || area.h > 400 {
        return Err(RenderError::Invalid(
            "area width/height must not exceed 400 tiles".into(),
        ));
    }
    let scale = opts.scale.clamp(4, 32);
    let pw = area.w as u64 * scale as u64;
    let ph = area.h as u64 * scale as u64;
    if pw > 1600 || ph > 1600 {
        return Err(RenderError::Invalid(format!(
            "render dimensions {pw}x{ph} exceed 1600 pixels"
        )));
    }
    Ok(scale)
}

// ---------------------------------------------------------------------------
// Colors
// ---------------------------------------------------------------------------

type Rgb = (u8, u8, u8);

fn hash_str(s: &str) -> u64 {
    let mut h: u64 = 0xcbf29ce484222325;
    for b in s.as_bytes() {
        h ^= *b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    h
}

fn hash_color(s: &str) -> Rgb {
    let h = hash_str(s);
    let r = 60 + (h & 0x7f) as u8;
    let g = 60 + ((h >> 8) & 0x7f) as u8;
    let b = 60 + ((h >> 16) & 0x7f) as u8;
    (r, g, b)
}

fn floor_color(name: &str) -> Rgb {
    let n = name.to_ascii_lowercase();
    let has = |k: &str| n.contains(k);
    if has("water") || has("deep") || has("liquid") {
        (32, 96, 168)
    } else if has("sand") || has("dune") || has("beach") {
        (196, 178, 108)
    } else if has("snow") || has("ice") || has("frost") {
        (218, 232, 244)
    } else if has("grass") || has("moss") || has("jungle") || has("leaves") {
        (72, 140, 66)
    } else if has("lava") || has("slag") || has("molten") || has("magma") {
        (190, 72, 28)
    } else if has("space") || has("void") || has("dark") {
        (16, 18, 24)
    } else if has("basalt") || has("stone") || has("rock") {
        (92, 94, 98)
    } else if has("dirt") || has("mud") || has("soil") || has("ground") {
        (112, 88, 62)
    } else if has("metal") || has("tile") || has("wall") {
        (70, 74, 80)
    } else if has("oil") || has("tar") {
        (40, 36, 42)
    } else if n.is_empty() || has("air") {
        (48, 54, 60)
    } else {
        hash_color(&n)
    }
}

fn ore_color(name: &str) -> Rgb {
    let n = name.to_ascii_lowercase();
    let has = |k: &str| n.contains(k);
    if has("copper") {
        (224, 136, 64)
    } else if has("lead") {
        (128, 112, 148)
    } else if has("titanium") {
        (92, 190, 214)
    } else if has("thorium") {
        (214, 92, 190)
    } else if has("coal") {
        (34, 34, 40)
    } else if has("scrap") {
        (140, 140, 140)
    } else if has("beryllium") {
        (96, 196, 112)
    } else if has("tungsten") {
        (64, 152, 152)
    } else if has("crystal") || has("phase") || has("surge") {
        (156, 110, 226)
    } else if has("sand") {
        (190, 172, 104)
    } else if has("spore") || has("plant") {
        (120, 90, 160)
    } else {
        hash_color(&n)
    }
}

fn team_color(team: &str) -> Rgb {
    match team.to_ascii_lowercase().as_str() {
        "sharded" => (74, 163, 255),
        "crux" => (255, 82, 82),
        "derelict" => (158, 158, 158),
        "green" => (74, 222, 128),
        "blue" => (74, 163, 255),
        "purple" => (190, 120, 230),
        "yellow" => (240, 200, 80),
        "orange" => (240, 140, 60),
        "pink" => (240, 120, 180),
        "cyan" => (80, 210, 220),
        other => hash_color(other),
    }
}

fn mix(a: Rgb, b: Rgb, t: f32) -> Rgb {
    let t = t.clamp(0.0, 1.0);
    let f = |x: u8, y: u8| (x as f32 * (1.0 - t) + y as f32 * t).round() as u8;
    (f(a.0, b.0), f(a.1, b.1), f(a.2, b.2))
}

fn shade(c: Rgb, factor: f32) -> Rgb {
    let f = |x: u8| (x as f32 * factor).clamp(0.0, 255.0).round() as u8;
    (f(c.0), f(c.1), f(c.2))
}

fn is_air_name(name: &str) -> bool {
    let n = name.trim();
    n.is_empty() || n.eq_ignore_ascii_case("air") || n.eq_ignore_ascii_case("null")
}

fn has_ore(t: &TileInfo) -> bool {
    let overlay = t.overlay.trim();
    if !overlay.is_empty() && !overlay.eq_ignore_ascii_case("air") {
        return true;
    }
    matches!(&t.drop, Some(d) if !is_air_name(d))
}

fn ore_name(t: &TileInfo) -> String {
    let o = t.overlay.trim();
    if !o.is_empty() && !o.eq_ignore_ascii_case("air") {
        o.to_string()
    } else {
        t.drop.clone().unwrap_or_default()
    }
}

fn is_static_block(t: &TileInfo) -> bool {
    let b = t.block.trim();
    !is_air_name(b) && !b.eq_ignore_ascii_case("construct")
}

fn is_core_block(block: &str) -> bool {
    block.to_ascii_lowercase().contains("core")
}

fn building_covered(area: &AreaSnapshot) -> HashSet<(i32, i32)> {
    let mut set = HashSet::new();
    for b in &area.buildings {
        let size = if b.size <= 0 { 1 } else { b.size.min(64) };
        for dy in 0..size {
            for dx in 0..size {
                set.insert((b.x + dx, b.y + dy));
            }
        }
    }
    set
}

fn tile_at(area: &AreaSnapshot, x: i32, y: i32) -> Option<&TileInfo> {
    area.tiles.iter().find(|t| t.x == x && t.y == y)
}

// ---------------------------------------------------------------------------
// PNG
// ---------------------------------------------------------------------------

struct Canvas {
    w: u32,
    h: u32,
    data: Vec<u8>,
}

impl Canvas {
    fn new(w: u32, h: u32, bg: Rgb) -> Self {
        let mut data = Vec::with_capacity((w * h * 4) as usize);
        for _ in 0..(w * h) {
            data.extend_from_slice(&[bg.0, bg.1, bg.2, 255]);
        }
        Self { w, h, data }
    }

    fn set(&mut self, x: i32, y: i32, c: Rgb) {
        if x < 0 || y < 0 || x >= self.w as i32 || y >= self.h as i32 {
            return;
        }
        let idx = ((y as u32 * self.w + x as u32) * 4) as usize;
        self.data[idx] = c.0;
        self.data[idx + 1] = c.1;
        self.data[idx + 2] = c.2;
        self.data[idx + 3] = 255;
    }

    fn rect(&mut self, x: i32, y: i32, w: i32, h: i32, c: Rgb) {
        if w <= 0 || h <= 0 {
            return;
        }
        for yy in y..(y + h) {
            for xx in x..(x + w) {
                self.set(xx, yy, c);
            }
        }
    }

    fn border(&mut self, x: i32, y: i32, w: i32, h: i32, c: Rgb) {
        if w <= 0 || h <= 0 {
            return;
        }
        self.rect(x, y, w, 1, c);
        self.rect(x, y + h - 1, w, 1, c);
        self.rect(x, y, 1, h, c);
        self.rect(x + w - 1, y, 1, h, c);
    }

    fn circle(&mut self, cx: f32, cy: f32, r: f32, c: Rgb) {
        if !cx.is_finite() || !cy.is_finite() || !r.is_finite() {
            return;
        }
        let r = r.max(0.0);
        let x0 = (cx - r).floor() as i32;
        let x1 = (cx + r).ceil() as i32;
        let y0 = (cy - r).floor() as i32;
        let y1 = (cy + r).ceil() as i32;
        let r2 = r * r;
        for yy in y0..=y1 {
            for xx in x0..=x1 {
                let dx = xx as f32 + 0.5 - cx;
                let dy = yy as f32 + 0.5 - cy;
                if dx * dx + dy * dy <= r2 {
                    self.set(xx, yy, c);
                }
            }
        }
    }

    fn ring(&mut self, cx: f32, cy: f32, r_outer: f32, r_inner: f32, c: Rgb) {
        if !cx.is_finite() || !cy.is_finite() || !r_outer.is_finite() {
            return;
        }
        let x0 = (cx - r_outer).floor() as i32;
        let x1 = (cx + r_outer).ceil() as i32;
        let y0 = (cy - r_outer).floor() as i32;
        let y1 = (cy + r_outer).ceil() as i32;
        let o2 = r_outer * r_outer;
        let i2 = r_inner.max(0.0) * r_inner.max(0.0);
        for yy in y0..=y1 {
            for xx in x0..=x1 {
                let dx = xx as f32 + 0.5 - cx;
                let dy = yy as f32 + 0.5 - cy;
                let d2 = dx * dx + dy * dy;
                if d2 <= o2 && d2 > i2 {
                    self.set(xx, yy, c);
                }
            }
        }
    }

    fn triangle(&mut self, cx: f32, cy: f32, r: f32, c: Rgb) {
        if !cx.is_finite() || !cy.is_finite() || !r.is_finite() {
            return;
        }
        let x0 = (cx - r).floor() as i32;
        let x1 = (cx + r).ceil() as i32;
        let y0 = (cy - r).floor() as i32;
        let y1 = (cy + r).ceil() as i32;
        for yy in y0..=y1 {
            for xx in x0..=x1 {
                let px = xx as f32 + 0.5;
                let py = yy as f32 + 0.5;
                // Upward triangle with apex at (cx, cy-r) and base at cy+r.
                let frac = ((py - (cy - r)) / (2.0 * r)).clamp(0.0, 1.0);
                let half = frac * r;
                if py >= cy - r && py <= cy + r && (px - cx).abs() <= half {
                    self.set(xx, yy, c);
                }
            }
        }
    }
}

/// Render a PNG schematic (works in headless mode; no game assets required).
pub fn render_png(area: &AreaSnapshot, opts: &RenderOptions) -> Result<Vec<u8>, RenderError> {
    let scale = validate(area, opts)?;
    let s = scale as i32;
    let pw = area.w as u32 * scale;
    let ph = area.h as u32 * scale;
    let mut canvas = Canvas::new(pw, ph, (0x10, 0x14, 0x18));
    let covered = building_covered(area);

    for tile in &area.tiles {
        let tx = tile.x - area.x;
        let ty = tile.y - area.y;
        if tx < 0 || ty < 0 || tx >= area.w || ty >= area.h {
            continue;
        }
        let px = tx * s;
        let py = ty * s;
        let base = floor_color(&tile.floor);
        canvas.rect(px, py, s, s, base);

        if has_ore(tile) {
            let oc = ore_color(&ore_name(tile));
            let h = hash_str(&format!("{}:{}:{}", tile.x, tile.y, ore_name(tile)));
            let spots = 2 + (h % 3) as i32;
            for i in 0..spots {
                let hh = hash_str(&format!("ore:{}:{}:{}", tile.x, tile.y, i));
                let radius = (s / 8).max(1);
                let ox = px + (hh % (s.max(1) as u64)) as i32;
                let oy = py + ((hh >> 16) % (s.max(1) as u64)) as i32;
                canvas.rect(ox, oy, radius, radius, oc);
            }
        }

        if is_static_block(tile) && !covered.contains(&(tile.x, tile.y)) {
            let dark = (42, 46, 52);
            let edge = (96, 102, 110);
            canvas.rect(px, py, s, s, dark);
            canvas.border(px, py, s, s, edge);
            // diagonal slash
            for k in 0..s {
                canvas.set(px + k, py + (s - 1 - k), edge);
            }
        }
    }

    if opts.grid && s >= 6 {
        let gc = (255, 255, 255);
        for gx in 0..=area.w {
            let x = (gx * s).min(pw as i32 - 1);
            for y in 0..(ph as i32) {
                if let Some(px) = canvas.pixel(x, y) {
                    canvas.set(x, y, mix(px, gc, 0.10));
                }
            }
        }
        for gy in 0..=area.h {
            let y = (gy * s).min(ph as i32 - 1);
            for x in 0..(pw as i32) {
                if let Some(px) = canvas.pixel(x, y) {
                    canvas.set(x, y, mix(px, gc, 0.10));
                }
            }
        }
    }

    // Buildings: larger first.
    let mut buildings: Vec<&BuildingInfo> = area.buildings.iter().collect();
    buildings.sort_by(|a, b| b.size.cmp(&a.size).then(a.id.cmp(&b.id)));
    for b in buildings {
        let size = if b.size <= 0 { 1 } else { b.size.min(64) };
        let px = (b.x - area.x) * s;
        let py = (b.y - area.y) * s;
        let bw = size * s;
        let bh = size * s;
        let tc = team_color(&b.team);
        let bh_hash = hash_str(&b.block);
        let block_tint = (
            40 + (bh_hash & 0x3f) as u8,
            40 + ((bh_hash >> 8) & 0x3f) as u8,
            40 + ((bh_hash >> 16) & 0x3f) as u8,
        );
        let mut fill = mix(tc, block_tint, 0.45);
        let core = is_core_block(&b.block);
        if core {
            fill = mix(fill, (255, 255, 255), 0.18);
        }
        if !b.enabled {
            fill = shade(fill, 0.5);
        }
        canvas.rect(px, py, bw, bh, fill);
        canvas.border(px, py, bw, bh, tc);
        if core {
            canvas.border(
                px + 2,
                py + 2,
                bw - 4,
                bh - 4,
                mix(tc, (255, 255, 255), 0.5),
            );
        }
        if b.max_health > 0.0 && b.health < b.max_health {
            let ratio = (b.health / b.max_health).clamp(0.0, 1.0);
            let bar_w = (bw - 2).max(1);
            let bar_h = (s / 5).max(1);
            let bx = px + 1;
            let by = py + 1;
            canvas.rect(bx, by, bar_w, bar_h, (32, 32, 32));
            canvas.rect(
                bx,
                by,
                ((bar_w as f32 * ratio).round() as i32).max(0),
                bar_h,
                (80, 220, 100),
            );
        }
    }

    // Units
    for u in &area.units {
        if u.dead || !u.x.is_finite() || !u.y.is_finite() {
            continue;
        }
        let tx = u.x - area.x as f32;
        let ty = u.y - area.y as f32;
        if tx < -1.0 || ty < -1.0 || tx > area.w as f32 + 1.0 || ty > area.h as f32 + 1.0 {
            continue;
        }
        let cx = tx * s as f32;
        let cy = ty * s as f32;
        let tc = team_color(&u.team);
        let r = ((s as f32) * 0.38).max(2.0);
        if u.flying {
            canvas.triangle(cx, cy, r, tc);
        } else {
            canvas.circle(cx, cy, r, tc);
        }
        if u.assistant && opts.highlight_assistant {
            canvas.ring(cx, cy, r + 2.5, r + 0.6, (255, 232, 60));
            canvas.circle(cx, cy, 1.5, (255, 255, 255));
        }
        if u.max_health > 0.0 && u.health < u.max_health {
            let ratio = (u.health / u.max_health).clamp(0.0, 1.0);
            let bar_w = (s * 2).max(6);
            let bar_h = (s / 5).max(1);
            let bx = (cx.round() as i32) - bar_w / 2;
            let by = (cy.round() as i32) - (r.ceil() as i32) - bar_h - 1;
            canvas.rect(bx, by, bar_w, bar_h, (32, 32, 32));
            canvas.rect(
                bx,
                by,
                ((bar_w as f32 * ratio).round() as i32).max(0),
                bar_h,
                (80, 220, 100),
            );
        }
    }

    let img = image::RgbaImage::from_raw(pw, ph, canvas.data)
        .ok_or_else(|| RenderError::Render("failed to create image buffer".into()))?;
    let mut out = Vec::new();
    {
        use std::io::Cursor;
        let mut cursor = Cursor::new(&mut out);
        img.write_to(&mut cursor, image::ImageFormat::Png)
            .map_err(|e| RenderError::Render(format!("PNG encode failed: {e}")))?;
    }
    Ok(out)
}

impl Canvas {
    fn pixel(&self, x: i32, y: i32) -> Option<Rgb> {
        if x < 0 || y < 0 || x >= self.w as i32 || y >= self.h as i32 {
            return None;
        }
        let idx = ((y as u32 * self.w + x as u32) * 4) as usize;
        Some((self.data[idx], self.data[idx + 1], self.data[idx + 2]))
    }
}

// ---------------------------------------------------------------------------
// SVG
// ---------------------------------------------------------------------------

fn xml_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            _ => out.push(c),
        }
    }
    out
}

fn hex(c: Rgb) -> String {
    format!("#{:02x}{:02x}{:02x}", c.0, c.1, c.2)
}

fn safe_i32(v: f32, fallback: i32) -> i32 {
    if v.is_finite() {
        v.round() as i32
    } else {
        fallback
    }
}

/// Render an SVG schematic.
pub fn render_svg(area: &AreaSnapshot, opts: &RenderOptions) -> Result<String, RenderError> {
    let scale = validate(area, opts)?;
    let s = scale as f32;
    let pw = area.w as u32 * scale;
    let ph = area.h as u32 * scale;
    let covered = building_covered(area);

    let mut svg = String::new();
    svg.push_str(&format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{pw}\" height=\"{ph}\" viewBox=\"0 0 {pw} {ph}\">\n"
    ));
    svg.push_str(&format!(
        "<rect x=\"0\" y=\"0\" width=\"{pw}\" height=\"{ph}\" fill=\"#101418\"/>\n"
    ));

    for tile in &area.tiles {
        let tx = tile.x - area.x;
        let ty = tile.y - area.y;
        if tx < 0 || ty < 0 || tx >= area.w || ty >= area.h {
            continue;
        }
        let px = tx as f32 * s;
        let py = ty as f32 * s;
        let base = floor_color(&tile.floor);
        svg.push_str(&format!(
            "<rect x=\"{px:.1}\" y=\"{py:.1}\" width=\"{s:.1}\" height=\"{s:.1}\" fill=\"{}\"/>\n",
            hex(base)
        ));
        if has_ore(tile) {
            let oc = ore_color(&ore_name(tile));
            let h = hash_str(&format!("{}:{}:{}", tile.x, tile.y, ore_name(tile)));
            let spots = 2 + (h % 3) as i32;
            for i in 0..spots {
                let hh = hash_str(&format!("ore:{}:{}:{}", tile.x, tile.y, i));
                let radius = (s / 8.0).max(1.0);
                let ox = px + (hh % (scale.max(1) as u64)) as f32;
                let oy = py + ((hh >> 16) % (scale.max(1) as u64)) as f32;
                svg.push_str(&format!(
                    "<rect x=\"{ox:.1}\" y=\"{oy:.1}\" width=\"{radius:.1}\" height=\"{radius:.1}\" fill=\"{}\"/>\n",
                    hex(oc)
                ));
            }
        }
        if is_static_block(tile) && !covered.contains(&(tile.x, tile.y)) {
            svg.push_str(&format!(
                "<rect x=\"{px:.1}\" y=\"{py:.1}\" width=\"{s:.1}\" height=\"{s:.1}\" fill=\"#2a2e34\" stroke=\"#60666e\" stroke-width=\"1\"/>\n"
            ));
            svg.push_str(&format!(
                "<line x1=\"{px:.1}\" y1=\"{:.1}\" x2=\"{:.1}\" y2=\"{py:.1}\" stroke=\"#60666e\" stroke-width=\"1\"/>\n",
                py + s,
                px + s
            ));
        }
    }

    if opts.grid && scale >= 6 {
        svg.push_str("<g stroke=\"#ffffff\" stroke-opacity=\"0.1\" stroke-width=\"1\">\n");
        for gx in 0..=area.w {
            let x = gx as f32 * s;
            svg.push_str(&format!(
                "<line x1=\"{x:.1}\" y1=\"0\" x2=\"{x:.1}\" y2=\"{ph}\"/>\n"
            ));
        }
        for gy in 0..=area.h {
            let y = gy as f32 * s;
            svg.push_str(&format!(
                "<line x1=\"0\" y1=\"{y:.1}\" x2=\"{pw}\" y2=\"{y:.1}\"/>\n"
            ));
        }
        svg.push_str("</g>\n");
    }

    let mut buildings: Vec<&BuildingInfo> = area.buildings.iter().collect();
    buildings.sort_by(|a, b| b.size.cmp(&a.size).then(a.id.cmp(&b.id)));
    for b in buildings {
        let size = if b.size <= 0 { 1 } else { b.size.min(64) };
        let px = (b.x - area.x) as f32 * s;
        let py = (b.y - area.y) as f32 * s;
        let bw = size as f32 * s;
        let bh = size as f32 * s;
        let tc = team_color(&b.team);
        let bh_hash = hash_str(&b.block);
        let block_tint = (
            40 + (bh_hash & 0x3f) as u8,
            40 + ((bh_hash >> 8) & 0x3f) as u8,
            40 + ((bh_hash >> 16) & 0x3f) as u8,
        );
        let mut fill = mix(tc, block_tint, 0.45);
        let core = is_core_block(&b.block);
        if core {
            fill = mix(fill, (255, 255, 255), 0.18);
        }
        if !b.enabled {
            fill = shade(fill, 0.5);
        }
        let title = xml_escape(&format!(
            "{} (type={}) id={} team={} at {},{} size={}",
            b.block, b.block, b.id, b.team, b.x, b.y, size
        ));
        svg.push_str(&format!("<g><title>{title}</title>"));
        svg.push_str(&format!(
            "<rect x=\"{px:.1}\" y=\"{py:.1}\" width=\"{bw:.1}\" height=\"{bh:.1}\" fill=\"{}\" stroke=\"{}\" stroke-width=\"2\"/>",
            hex(fill),
            hex(tc)
        ));
        if core {
            svg.push_str(&format!(
                "<rect x=\"{:.1}\" y=\"{:.1}\" width=\"{:.1}\" height=\"{:.1}\" fill=\"none\" stroke=\"{}\" stroke-width=\"1\"/>",
                px + 2.0,
                py + 2.0,
                (bw - 4.0).max(0.0),
                (bh - 4.0).max(0.0),
                hex(mix(tc, (255, 255, 255), 0.5))
            ));
        }
        if b.max_health > 0.0 && b.health < b.max_health {
            let ratio = (b.health / b.max_health).clamp(0.0, 1.0);
            let bar_w = (bw - 2.0).max(1.0);
            let bar_h = ((scale as f32) / 5.0).max(1.0);
            svg.push_str(&format!(
                "<rect x=\"{:.1}\" y=\"{:.1}\" width=\"{bar_w:.1}\" height=\"{bar_h:.1}\" fill=\"#222222\"/>",
                px + 1.0,
                py + 1.0
            ));
            svg.push_str(&format!(
                "<rect x=\"{:.1}\" y=\"{:.1}\" width=\"{:.1}\" height=\"{bar_h:.1}\" fill=\"#50dc64\"/>",
                px + 1.0,
                py + 1.0,
                bar_w * ratio
            ));
        }
        svg.push_str("</g>\n");
    }

    for u in &area.units {
        if u.dead || !u.x.is_finite() || !u.y.is_finite() {
            continue;
        }
        let tx = u.x - area.x as f32;
        let ty = u.y - area.y as f32;
        if tx < -1.0 || ty < -1.0 || tx > area.w as f32 + 1.0 || ty > area.h as f32 + 1.0 {
            continue;
        }
        let cx = tx * s;
        let cy = ty * s;
        let tc = team_color(&u.team);
        let r = ((scale as f32) * 0.38).max(2.0);
        let title = xml_escape(&format!(
            "{} (type={}) id={} team={} at {},{} health={}/{}",
            u.unit_type, u.unit_type, u.id, u.team, u.x, u.y, u.health, u.max_health
        ));
        svg.push_str(&format!("<g><title>{title}</title>"));
        if u.flying {
            svg.push_str(&format!(
                "<polygon points=\"{cx:.1},{:.1} {:.1},{:.1} {:.1},{:.1}\" fill=\"{}\"/>",
                cy - r,
                cx - r,
                cy + r,
                cx + r,
                cy + r,
                hex(tc)
            ));
        } else {
            svg.push_str(&format!(
                "<circle cx=\"{cx:.1}\" cy=\"{cy:.1}\" r=\"{r:.1}\" fill=\"{}\"/>",
                hex(tc)
            ));
        }
        if u.assistant && opts.highlight_assistant {
            svg.push_str(&format!(
                "<circle cx=\"{cx:.1}\" cy=\"{cy:.1}\" r=\"{:.1}\" fill=\"none\" stroke=\"#ffe83c\" stroke-width=\"2\"/>",
                r + 1.5
            ));
            svg.push_str(&format!(
                "<circle cx=\"{cx:.1}\" cy=\"{cy:.1}\" r=\"1.5\" fill=\"#ffffff\"/>"
            ));
        }
        if u.max_health > 0.0 && u.health < u.max_health {
            let ratio = (u.health / u.max_health).clamp(0.0, 1.0);
            let bar_w = (scale as f32 * 2.0).max(6.0);
            let bar_h = ((scale as f32) / 5.0).max(1.0);
            let bx = cx - bar_w / 2.0;
            let by = cy - r - bar_h - 1.0;
            svg.push_str(&format!(
                "<rect x=\"{bx:.1}\" y=\"{by:.1}\" width=\"{bar_w:.1}\" height=\"{bar_h:.1}\" fill=\"#222222\"/>"
            ));
            svg.push_str(&format!(
                "<rect x=\"{bx:.1}\" y=\"{by:.1}\" width=\"{:.1}\" height=\"{bar_h:.1}\" fill=\"#50dc64\"/>",
                bar_w * ratio
            ));
        }
        svg.push_str("</g>\n");
    }

    svg.push_str("</svg>\n");
    Ok(svg)
}

// ---------------------------------------------------------------------------
// ASCII
// ---------------------------------------------------------------------------

/// Render a compact ASCII schematic.
pub fn render_ascii(area: &AreaSnapshot, _opts: &RenderOptions) -> Result<String, RenderError> {
    if area.w <= 0 || area.h <= 0 {
        return Err(RenderError::Invalid(
            "area width and height must be positive".into(),
        ));
    }
    if area.w > 400 || area.h > 400 {
        return Err(RenderError::Invalid(
            "area width/height must not exceed 400 tiles".into(),
        ));
    }
    let w = area.w as usize;
    let h = area.h as usize;
    let mut grid = vec![vec!['.'; w]; h];

    let idx = |x: i32, y: i32| -> Option<(usize, usize)> {
        let tx = x - area.x;
        let ty = y - area.y;
        if tx < 0 || ty < 0 || tx >= area.w || ty >= area.h {
            None
        } else {
            Some((ty as usize, tx as usize))
        }
    };

    for tile in &area.tiles {
        if let Some((r, c)) = idx(tile.x, tile.y) {
            let floor = tile.floor.to_ascii_lowercase();
            let mut ch = if floor.contains("water") || floor.contains("deep") {
                '~'
            } else {
                '.'
            };
            if has_ore(tile) {
                ch = '*';
            }
            if is_static_block(tile) {
                ch = '#';
            }
            grid[r][c] = ch;
        }
    }

    for b in &area.buildings {
        let size = if b.size <= 0 { 1 } else { b.size.min(64) };
        let ch = if is_core_block(&b.block) { 'C' } else { 'B' };
        for dy in 0..size {
            for dx in 0..size {
                if let Some((r, c)) = idx(b.x + dx, b.y + dy) {
                    grid[r][c] = ch;
                }
            }
        }
    }

    // Units: assistant first (priority), then others.
    let mut units: Vec<&UnitInfo> = area
        .units
        .iter()
        .filter(|u| !u.dead && u.x.is_finite() && u.y.is_finite())
        .collect();
    units.sort_by_key(|u| if u.assistant { 0 } else { 1 });
    // Apply non-assistants first, then assistant, so assistant always wins.
    for pass in 0..2 {
        for u in &units {
            if (pass == 0 && u.assistant) || (pass == 1 && !u.assistant) {
                continue;
            }
            let tx = u.x.floor() as i32;
            let ty = u.y.floor() as i32;
            if let Some((r, c)) = idx(tx, ty) {
                let ch = if u.assistant {
                    '@'
                } else if u.team.eq_ignore_ascii_case("sharded") {
                    'u'
                } else {
                    'e'
                };
                grid[r][c] = ch;
            }
        }
    }

    let mut out = String::new();
    for row in grid {
        for ch in row {
            out.push(ch);
        }
        out.push('\n');
    }
    // Trim the trailing newline? Spec: "行用 \n 连接" -> join rows with \n.
    if out.ends_with('\n') {
        out.pop();
    }
    Ok(out)
}

// Keep unused helper warning-free
#[allow(dead_code)]
fn _safe_i32(v: f32) -> i32 {
    safe_i32(v, 0)
}

#[allow(dead_code)]
fn _tile_at(area: &AreaSnapshot, x: i32, y: i32) -> Option<&TileInfo> {
    tile_at(area, x, y)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_area() -> AreaSnapshot {
        let json = r#"{
          "x": 114, "y": 71, "w": 5, "h": 5, "mapWidth": 256, "mapHeight": 256,
          "tiles": [
            {"x":114,"y":71,"floor":"stone","overlay":"ore-copper","block":"air","solid":false,"drop":"copper"},
            {"x":115,"y":71,"floor":"water","overlay":"air","block":"air","solid":false},
            {"x":116,"y":71,"floor":"grass","overlay":"air","block":"stone-wall","solid":true},
            {"x":117,"y":71,"floor":"sand","overlay":"ore-lead","block":"air","solid":false},
            {"x":118,"y":71,"floor":"snow","overlay":"air","block":"air","solid":false}
          ],
          "buildings": [
            {"id":210,"block":"core-shard","team":"sharded","x":115,"y":72,"size":3,"health":1100,"maxHealth":1100,"enabled":true,"efficiency":1}
          ],
          "units": [
            {"id":225,"type":"alpha","team":"sharded","x":110.55,"y":73,"health":150,"maxHealth":150,"dead":false,"assistant":true,"flying":true}
          ]
        }"#;
        serde_json::from_str(json).unwrap()
    }

    #[test]
    fn dimensions_clamps_scale() {
        let area = AreaSnapshot {
            x: 0,
            y: 0,
            w: 10,
            h: 5,
            ..Default::default()
        };
        let opts = RenderOptions {
            scale: 100,
            ..Default::default()
        };
        assert_eq!(dimensions(&area, &opts), (320, 160));
        let opts = RenderOptions {
            scale: 1,
            ..Default::default()
        };
        assert_eq!(dimensions(&area, &opts), (40, 20));
    }

    #[test]
    fn deserializes_sample() {
        let area = sample_area();
        assert_eq!(area.tiles.len(), 5);
        assert_eq!(area.buildings.len(), 1);
        assert!(area.units[0].assistant);
    }

    #[test]
    fn invalid_area() {
        let area = AreaSnapshot {
            x: 0,
            y: 0,
            w: 0,
            h: 5,
            ..Default::default()
        };
        assert!(render_ascii(&area, &RenderOptions::default()).is_err());
        assert!(render_png(&area, &RenderOptions::default()).is_err());
        let big = AreaSnapshot {
            x: 0,
            y: 0,
            w: 401,
            h: 1,
            ..Default::default()
        };
        assert!(render_svg(&big, &RenderOptions::default()).is_err());
        let px_big = AreaSnapshot {
            x: 0,
            y: 0,
            w: 100,
            h: 100,
            ..Default::default()
        };
        let opts = RenderOptions {
            scale: 32,
            grid: false,
            highlight_assistant: true,
        };
        assert!(render_png(&px_big, &opts).is_err());
    }

    #[test]
    fn ascii_output() {
        let area = sample_area();
        let text = render_ascii(&area, &RenderOptions::default()).unwrap();
        let lines: Vec<&str> = text.split('\n').collect();
        assert_eq!(lines.len(), 5);
        assert!(lines[0].starts_with("*~#*"));
        // core covers rows 1..3, cols 1..3
        assert_eq!(lines[1].chars().nth(1), Some('C'));
        assert_eq!(lines[2].chars().nth(1), Some('C'));
        assert_eq!(lines[3].chars().nth(1), Some('C'));
    }

    #[test]
    fn ascii_assistant_outside_viewport_still_renders() {
        let area = sample_area();
        // assistant is at x=110.55, outside viewport 114..; no @ expected.
        let text = render_ascii(&area, &RenderOptions::default()).unwrap();
        assert!(!text.contains('@'));
        let mut a2 = area.clone();
        a2.units[0].x = 116.2;
        a2.units[0].y = 71.2;
        let t2 = render_ascii(&a2, &RenderOptions::default()).unwrap();
        assert_eq!(t2.split('\n').next().unwrap().chars().nth(2), Some('@'));
    }

    #[test]
    fn png_magic_and_size() {
        let area = sample_area();
        let opts = RenderOptions {
            scale: 8,
            grid: true,
            highlight_assistant: true,
        };
        let png = render_png(&area, &opts).unwrap();
        assert_eq!(&png[..8], &[0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a]);
        let img = image::load_from_memory(&png).unwrap();
        assert_eq!((img.width(), img.height()), (40, 40));
        // deterministic
        assert_eq!(png, render_png(&area, &opts).unwrap());
    }

    #[test]
    fn svg_contains_rect_and_title() {
        let mut area = sample_area();
        area.units[0].x = 116.2;
        area.units[0].y = 71.2;
        let svg = render_svg(&area, &RenderOptions::default()).unwrap();
        assert!(svg.starts_with("<svg"));
        assert!(svg.contains("viewBox=\"0 0 60 60\""));
        assert!(svg.contains("#101418"));
        assert!(svg.contains("<title>"));
        assert!(svg.contains("core-shard"));
        assert!(svg.contains("alpha"));
        assert!(!svg.contains("<script"));
    }

    #[test]
    fn handles_nan_and_missing_data() {
        let mut area = sample_area();
        area.units.push(UnitInfo {
            id: 9,
            unit_type: "x".into(),
            team: "crux".into(),
            x: f32::NAN,
            y: f32::INFINITY,
            ..Default::default()
        });
        assert!(render_png(&area, &RenderOptions::default()).is_ok());
        assert!(render_svg(&area, &RenderOptions::default()).is_ok());
        assert!(render_ascii(&area, &RenderOptions::default()).is_ok());
        let empty = AreaSnapshot {
            x: 0,
            y: 0,
            w: 2,
            h: 2,
            ..Default::default()
        };
        assert!(render_ascii(&empty, &RenderOptions::default()).unwrap() == "..\n..");
    }
}
