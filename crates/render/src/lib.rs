//! Schematic renderer for Mindustry world snapshots.
//!
//! This file is a contract stub: implement all functions below and keep the
//! public API stable for `minductor-daemon`.

use serde::{Deserialize, Serialize};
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
        Self { scale: 12, grid: false, highlight_assistant: true }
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

/// Render a PNG schematic (works in headless mode; no game assets required).
pub fn render_png(_area: &AreaSnapshot, _opts: &RenderOptions) -> Result<Vec<u8>, RenderError> {
    Err(RenderError::Render("not implemented yet".into()))
}

/// Render an SVG schematic.
pub fn render_svg(_area: &AreaSnapshot, _opts: &RenderOptions) -> Result<String, RenderError> {
    Err(RenderError::Render("not implemented yet".into()))
}

/// Render a compact ASCII schematic.
pub fn render_ascii(_area: &AreaSnapshot, _opts: &RenderOptions) -> Result<String, RenderError> {
    Err(RenderError::Render("not implemented yet".into()))
}
