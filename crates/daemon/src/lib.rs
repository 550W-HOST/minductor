//! Minductor daemon: tool registry, filtering, dispatch, event hub and streaming.

mod events;

use axum::body::Body;
use axum::extract::{Extension, Path as AxumPath, Query, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use base64::Engine;
use minductor_client::{ClientError, DaemonClient, ModClient};
use minductor_protocol::{
    default_bridge_discovery, default_daemon_discovery, ApiErrorBody, ApiErrorInfo,
    BridgeDiscovery, DaemonDiscovery, ToolCallRequest, ToolImage, ToolResult, ToolSearchHit,
    ToolSpec, MINDUCTOR_VERSION, PROTOCOL_VERSION,
};
use minductor_render::{
    render_ascii, render_png, render_svg, AreaSnapshot, RenderError, RenderFormat, RenderOptions,
};
use serde::Deserialize;
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, BTreeSet, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[derive(Debug, Clone)]
pub struct DaemonOptions {
    pub bind: String,
    pub port: u16,
    pub discovery_path: PathBuf,
    pub read_only: bool,
    pub rate_limit: Option<String>,
    pub bridges: Vec<PathBuf>,
    pub bridges_dir: Option<PathBuf>,
    pub bridge_refresh_ms: u64,
    pub scoped_tokens: Option<String>,
}

fn env_bool(name: &str) -> bool {
    std::env::var(name)
        .map(|v| {
            matches!(
                v.trim().to_ascii_lowercase().as_str(),
                "1" | "true" | "yes" | "on"
            )
        })
        .unwrap_or(false)
}

fn discover_explicit_bridge_paths() -> Vec<PathBuf> {
    if let Ok(list) = std::env::var("MINDUCTOR_BRIDGES") {
        return list
            .split(',')
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
            .map(PathBuf::from)
            .collect();
    }
    Vec::new()
}

fn discover_bridges_dir() -> Option<PathBuf> {
    std::env::var("MINDUCTOR_BRIDGES_DIR")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
}

fn scoped_tokens_from_env() -> Option<String> {
    if let Ok(raw) = std::env::var("MINDUCTOR_DAEMON_TOKENS") {
        if !raw.trim().is_empty() {
            return Some(raw);
        }
    }
    if let Ok(path) = std::env::var("MINDUCTOR_DAEMON_TOKENS_FILE") {
        if !path.trim().is_empty() {
            return std::fs::read_to_string(path.trim()).ok();
        }
    }
    None
}

impl Default for DaemonOptions {
    fn default() -> Self {
        Self {
            bind: std::env::var("MINDUCTOR_DAEMON_BIND")
                .unwrap_or_else(|_| "127.0.0.1".to_string()),
            port: std::env::var("MINDUCTOR_DAEMON_PORT")
                .ok()
                .and_then(|s| s.parse().ok())
                .unwrap_or(47610),
            discovery_path: default_daemon_discovery(),
            read_only: env_bool("MINDUCTOR_DAEMON_READ_ONLY"),
            rate_limit: std::env::var("MINDUCTOR_DAEMON_RATE_LIMIT")
                .ok()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty()),
            bridges: {
                let explicit = discover_explicit_bridge_paths();
                let dir = discover_bridges_dir();
                if explicit.is_empty() && dir.is_none() {
                    vec![default_bridge_discovery()]
                } else {
                    explicit
                }
            },
            bridges_dir: discover_bridges_dir(),
            bridge_refresh_ms: std::env::var("MINDUCTOR_BRIDGE_REFRESH_MS")
                .ok()
                .and_then(|s| s.parse::<u64>().ok())
                .map(|v| v.clamp(200, 60000))
                .unwrap_or(1000),
            scoped_tokens: scoped_tokens_from_env(),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct RateLimitConfig {
    pub requests: u32,
    pub window_secs: f64,
}

impl RateLimitConfig {
    pub fn parse(spec: &str) -> Result<Self, String> {
        let (requests_raw, seconds_raw) = spec
            .trim()
            .split_once('/')
            .ok_or_else(|| "expected <requests>/<seconds>".to_string())?;
        let requests: u32 = requests_raw
            .trim()
            .parse()
            .map_err(|_| "invalid requests count".to_string())?;
        let window_secs: f64 = seconds_raw
            .trim()
            .parse()
            .map_err(|_| "invalid window seconds".to_string())?;
        if requests == 0 {
            return Err("requests must be > 0".to_string());
        }
        if !window_secs.is_finite() || window_secs <= 0.0 {
            return Err("seconds must be a positive finite number".to_string());
        }
        Ok(Self {
            requests,
            window_secs,
        })
    }
}

#[derive(Debug)]
pub struct RateLimiter {
    config: Option<RateLimitConfig>,
    hits: Mutex<VecDeque<Instant>>,
}

impl RateLimiter {
    pub fn new(spec: Option<&str>) -> Result<Self, String> {
        let config = match spec.map(str::trim).filter(|s| !s.is_empty()) {
            Some(spec) => Some(RateLimitConfig::parse(spec)?),
            None => None,
        };
        Ok(Self {
            config,
            hits: Mutex::new(VecDeque::new()),
        })
    }

    pub fn describe(&self) -> Option<Value> {
        self.config.as_ref().map(|c| {
            json!({
                "requests": c.requests,
                "seconds": c.window_secs,
                "windowSeconds": c.window_secs
            })
        })
    }

    pub fn check(&self) -> Result<(), Duration> {
        self.check_at(Instant::now())
    }

    fn check_at(&self, now: Instant) -> Result<(), Duration> {
        let Some(config) = &self.config else {
            return Ok(());
        };
        let window = Duration::from_secs_f64(config.window_secs);
        let mut hits = self.hits.lock().unwrap();
        while let Some(oldest) = hits.front().copied() {
            if now.duration_since(oldest) >= window {
                hits.pop_front();
            } else {
                break;
            }
        }
        if hits.len() >= config.requests as usize {
            let oldest = hits.front().copied().unwrap_or(now);
            let elapsed = now.duration_since(oldest);
            let retry = window.saturating_sub(elapsed);
            return Err(retry.max(Duration::from_millis(1)));
        }
        hits.push_back(now);
        Ok(())
    }
}

#[derive(Debug, Clone)]
struct TokenScope {
    is_master: bool,
    profile: Option<String>,
    include: Vec<String>,
    exclude: Vec<String>,
    read_only: bool,
    rate_limit: Option<Arc<RateLimiter>>,
    sessions: Option<Vec<String>>,
}

impl TokenScope {
    fn full() -> Self {
        Self {
            is_master: true,
            profile: None,
            include: Vec::new(),
            exclude: Vec::new(),
            read_only: false,
            rate_limit: None,
            sessions: None,
        }
    }
    fn filter(&self) -> Filter {
        Filter {
            profile: self.profile.clone(),
            include: self.include.clone(),
            exclude: self.exclude.clone(),
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ScopedTokenConfig {
    token: String,
    #[serde(default)]
    profile: Option<String>,
    #[serde(default)]
    include: Vec<String>,
    #[serde(default)]
    exclude: Vec<String>,
    #[serde(default)]
    read_only: bool,
    #[serde(default, alias = "rate_limit")]
    rate_limit: Option<String>,
    #[serde(default)]
    sessions: Option<Vec<String>>,
}

fn parse_scoped_tokens(raw: Option<&str>) -> anyhow::Result<Vec<(String, TokenScope)>> {
    let Some(raw) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(Vec::new());
    };
    let configs: Vec<ScopedTokenConfig> = serde_json::from_str(raw)
        .map_err(|e| anyhow::anyhow!("invalid scoped token config JSON: {e}"))?;
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for cfg in configs {
        let token = cfg.token.trim().to_string();
        if token.is_empty() {
            anyhow::bail!("scoped token entry has empty token");
        }
        if !seen.insert(token.clone()) {
            anyhow::bail!("duplicate scoped token entry");
        }
        if let Some(profile) = cfg
            .profile
            .as_deref()
            .map(str::trim)
            .filter(|p| !p.is_empty())
        {
            if profile_categories(profile).is_none() {
                anyhow::bail!("scoped token has unknown profile '{profile}'");
            }
        }
        let profile = cfg
            .profile
            .map(|p| p.trim().to_string())
            .filter(|p| !p.is_empty());
        let rate_limit = match cfg
            .rate_limit
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            Some(spec) => {
                Some(Arc::new(RateLimiter::new(Some(spec)).map_err(|e| {
                    anyhow::anyhow!("invalid token rateLimit '{spec}': {e}")
                })?))
            }
            None => None,
        };
        let sessions = cfg.sessions.map(|list| {
            list.into_iter()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect::<Vec<_>>()
        });
        out.push((
            token,
            TokenScope {
                is_master: false,
                profile,
                include: split_list(&cfg.include),
                exclude: split_list(&cfg.exclude),
                read_only: cfg.read_only,
                rate_limit,
                sessions,
            },
        ));
    }
    Ok(out)
}

struct BridgeEntry {
    id: String,
    path: PathBuf,
    primary: Arc<AtomicBool>,
    hub: Arc<events::EventHub>,
    mtime: Mutex<Option<std::time::SystemTime>>,
    task: Mutex<Option<tokio::task::JoinHandle<()>>>,
}

impl BridgeEntry {
    fn new(path: PathBuf, primary: bool) -> Arc<Self> {
        let id = path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("bridge")
            .to_string();
        let mtime = std::fs::metadata(&path)
            .ok()
            .and_then(|m| m.modified().ok());
        let entry = Arc::new(Self {
            id,
            path,
            primary: Arc::new(AtomicBool::new(primary)),
            hub: events::EventHub::new(),
            mtime: Mutex::new(mtime),
            task: Mutex::new(None),
        });
        entry.start_upstream();
        entry
    }

    fn start_upstream(self: &Arc<Self>) {
        let hub = self.hub.clone();
        let path = self.path.clone();
        let handle = tokio::spawn(async move {
            events::run_upstream_for_path(hub, path).await;
        });
        *self.task.lock().unwrap() = Some(handle);
    }

    fn stop_upstream(&self) {
        if let Some(handle) = self.task.lock().unwrap().take() {
            handle.abort();
        }
    }

    fn is_primary(&self) -> bool {
        self.primary.load(Ordering::SeqCst)
    }
}

fn read_bridge_discovery(path: &Path) -> Result<BridgeDiscovery, String> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    serde_json::from_str(&text).map_err(|e| format!("{}: {e}", path.display()))
}

#[derive(Debug, Default, Clone)]
struct RefreshReport {
    added: Vec<String>,
    removed: Vec<String>,
    updated: Vec<String>,
    count: usize,
}

impl RefreshReport {
    fn changed(&self) -> bool {
        !self.added.is_empty() || !self.removed.is_empty() || !self.updated.is_empty()
    }
    fn to_json(&self) -> Value {
        json!({
            "added": self.added,
            "removed": self.removed,
            "updated": self.updated,
            "count": self.count
        })
    }
}

struct BridgeRegistry {
    explicit: Vec<PathBuf>,
    dir: Option<PathBuf>,
    primary_path: Mutex<PathBuf>,
    entries: Mutex<Vec<Arc<BridgeEntry>>>,
}

fn scan_bridge_sources(explicit: &[PathBuf], dir: Option<&Path>) -> Vec<PathBuf> {
    let mut paths = Vec::new();
    let mut seen = HashSet::new();
    for path in explicit {
        if path.is_file() && seen.insert(path.clone()) {
            paths.push(path.clone());
        }
    }
    if let Some(dir) = dir {
        let mut found: Vec<PathBuf> = std::fs::read_dir(dir)
            .map(|rd| {
                rd.filter_map(|e| e.ok().map(|e| e.path()))
                    .filter(|p| {
                        p.is_file() && p.extension().and_then(|e| e.to_str()) == Some("json")
                    })
                    .collect()
            })
            .unwrap_or_default();
        found.sort();
        for path in found {
            if seen.insert(path.clone()) {
                paths.push(path);
            }
        }
    }
    paths
}

impl BridgeRegistry {
    fn new(explicit: Vec<PathBuf>, dir: Option<PathBuf>) -> Arc<Self> {
        let (explicit, dir) = if explicit.is_empty() && dir.is_none() {
            (vec![default_bridge_discovery()], None)
        } else {
            (explicit, dir)
        };
        let primary_hint = explicit
            .first()
            .cloned()
            .unwrap_or_else(default_bridge_discovery);
        let registry = Arc::new(Self {
            explicit,
            dir,
            primary_path: Mutex::new(primary_hint),
            entries: Mutex::new(Vec::new()),
        });
        registry.refresh();
        registry
    }

    fn refresh(&self) -> RefreshReport {
        let desired = scan_bridge_sources(&self.explicit, self.dir.as_deref());
        let desired_set: HashSet<PathBuf> = desired.iter().cloned().collect();
        let mut report = RefreshReport::default();
        let current = self.entries.lock().unwrap().clone();
        let mut kept: Vec<Arc<BridgeEntry>> = Vec::new();
        for entry in current {
            if desired_set.contains(&entry.path) {
                kept.push(entry);
            } else {
                entry.stop_upstream();
                entry.hub.mark_removed();
                report.removed.push(entry.id.clone());
            }
        }
        let mut next: Vec<Arc<BridgeEntry>> = Vec::new();
        for path in desired {
            if let Some(existing) = kept.iter().find(|e| e.path == path).cloned() {
                let mtime = std::fs::metadata(&path)
                    .ok()
                    .and_then(|m| m.modified().ok());
                let changed = {
                    let mut guard = existing.mtime.lock().unwrap();
                    if let Some(mtime) = mtime {
                        if let Some(previous) = *guard {
                            if previous != mtime {
                                *guard = Some(mtime);
                                true
                            } else {
                                false
                            }
                        } else {
                            *guard = Some(mtime);
                            false
                        }
                    } else {
                        false
                    }
                };
                if changed {
                    existing.stop_upstream();
                    existing.hub.set_upstream_status(
                        false,
                        Some("discovery changed; reconnecting".to_string()),
                    );
                    existing.start_upstream();
                    report.updated.push(existing.id.clone());
                }
                next.push(existing);
            } else {
                let entry = BridgeEntry::new(path, false);
                report.added.push(entry.id.clone());
                next.push(entry);
            }
        }
        let mut primary_guard = self.primary_path.lock().unwrap();
        if !next.iter().any(|e| e.path == *primary_guard) {
            if let Some(first) = next.first() {
                *primary_guard = first.path.clone();
            }
        }
        let primary_path = primary_guard.clone();
        for entry in &next {
            entry
                .primary
                .store(entry.path == primary_path, Ordering::SeqCst);
        }
        report.count = next.len();
        *self.entries.lock().unwrap() = next;
        report
    }

    fn entries(&self) -> Vec<Arc<BridgeEntry>> {
        self.entries.lock().unwrap().clone()
    }

    fn default_entry(&self) -> Option<Arc<BridgeEntry>> {
        let entries = self.entries();
        entries
            .iter()
            .find(|e| e.is_primary())
            .cloned()
            .or_else(|| entries.first().cloned())
    }

    fn resolve(&self, session: Option<&str>) -> Result<Arc<BridgeEntry>, ToolError> {
        let entries = self.entries();
        let requested = session.map(str::trim).filter(|s| !s.is_empty());
        let Some(requested) = requested else {
            return self.default_entry().ok_or_else(|| {
                ToolError::new(
                    503,
                    "no_bridge",
                    "transport",
                    "No bridge session is available",
                )
            });
        };
        if requested == "default" {
            return self.default_entry().ok_or_else(|| {
                ToolError::new(
                    503,
                    "no_bridge",
                    "transport",
                    "No bridge session is available",
                )
            });
        }
        for entry in &entries {
            if entry.id == requested {
                return Ok(entry.clone());
            }
            if let Ok(disc) = read_bridge_discovery(&entry.path) {
                if disc.session_id == requested {
                    return Ok(entry.clone());
                }
            }
        }
        Err(ToolError::new(
            404,
            "session_not_found",
            "input",
            format!("Unknown bridge session: {requested}"),
        ))
    }
}

fn session_allowed(scope: &TokenScope, entry: &BridgeEntry) -> Result<(), ToolError> {
    let Some(allowed) = &scope.sessions else {
        return Ok(());
    };
    let session_id = read_bridge_discovery(&entry.path)
        .ok()
        .map(|d| d.session_id);
    let matched = allowed.iter().any(|pattern| {
        pattern == "*"
            || pattern == &entry.id
            || pattern == entry.path.to_string_lossy().as_ref()
            || session_id.as_deref() == Some(pattern.as_str())
    });
    if matched {
        Ok(())
    } else {
        Err(ToolError::new(
            403,
            "session_not_allowed",
            "rule",
            format!(
                "Token scope does not allow session '{}' (allowed: {})",
                entry.id,
                allowed.join(",")
            ),
        ))
    }
}

tokio::task_local! {
    static CURRENT_MOD: ModClient;
}

#[derive(Clone)]
struct AppState {
    token: String,
    scoped_tokens: Vec<(String, TokenScope)>,
    read_only: bool,
    rate_limiter: Arc<RateLimiter>,
    started: Instant,
    version: &'static str,
    bridges: Arc<BridgeRegistry>,
}

impl AppState {
    fn authenticate(&self, token: &str) -> Option<TokenScope> {
        if token == self.token {
            return Some(TokenScope::full());
        }
        self.scoped_tokens
            .iter()
            .find(|(candidate, _)| candidate == token)
            .map(|(_, scope)| scope.clone())
    }
}

#[derive(Debug)]
struct ToolError {
    status: u16,
    code: String,
    category: String,
    message: String,
    retryable: bool,
}

impl ToolError {
    fn new(status: u16, code: &str, category: &str, message: impl Into<String>) -> Self {
        Self {
            status,
            code: code.to_string(),
            category: category.to_string(),
            message: message.into(),
            retryable: matches!(status, 502..=504),
        }
    }
    fn input(message: impl Into<String>) -> Self {
        Self::new(400, "invalid_input", "input", message)
    }
    fn not_found(message: impl Into<String>) -> Self {
        Self::new(404, "not_found", "input", message)
    }
    fn unsupported(message: impl Into<String>) -> Self {
        Self::new(501, "unsupported", "game", message)
    }
    fn internal(message: impl Into<String>) -> Self {
        Self::new(500, "internal_error", "internal", message)
    }
    fn transport(message: impl Into<String>) -> Self {
        Self::new(503, "mod_unavailable", "transport", message)
    }
    fn into_response(self) -> Response {
        error_response(
            self.status,
            &self.code,
            &self.category,
            &self.message,
            self.retryable,
        )
    }
}

impl From<ClientError> for ToolError {
    fn from(err: ClientError) -> Self {
        match err {
            ClientError::Api {
                status,
                code,
                message,
                retryable,
                ..
            } => {
                let (status, category) = match status {
                    400 => (400, "input"),
                    404 => (404, "input"),
                    409 | 422 => (status, if status == 409 { "game" } else { "rule" }),
                    503 => (503, "transport"),
                    500 => (500, "internal"),
                    s if s >= 500 => (s, "transport"),
                    s => (s, "input"),
                };
                let retryable = retryable || matches!(status, 502..=504);
                ToolError {
                    status,
                    code,
                    category: category.to_string(),
                    message,
                    retryable,
                }
            }
            ClientError::Discovery(m) => {
                ToolError::transport(format!("mod bridge unavailable: {m}"))
            }
            ClientError::Io(m) => ToolError::transport(format!("mod bridge io error: {m}")),
            ClientError::Http(e) => ToolError::transport(format!("mod bridge request failed: {e}")),
            ClientError::Parse(m) => {
                ToolError::transport(format!("mod bridge response error: {m}"))
            }
        }
    }
}

fn error_response(
    status: u16,
    code: &str,
    category: &str,
    message: &str,
    retryable: bool,
) -> Response {
    let body = ApiErrorBody {
        ok: false,
        error: ApiErrorInfo {
            code: code.to_string(),
            category: category.to_string(),
            message: message.to_string(),
            retryable,
        },
    };
    let status_code = StatusCode::from_u16(status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    (status_code, Json(body)).into_response()
}

fn json_ok(value: Value) -> Response {
    (StatusCode::OK, Json(value)).into_response()
}

// ---------------------------------------------------------------------------
// Tool registry
// ---------------------------------------------------------------------------

fn schema_object(properties: Value, required: Vec<&str>) -> Value {
    let mut obj = Map::new();
    obj.insert("type".into(), json!("object"));
    obj.insert("properties".into(), properties);
    if !required.is_empty() {
        obj.insert("required".into(), json!(required));
    }
    obj.insert("additionalProperties".into(), json!(false));
    Value::Object(obj)
}

fn prop(kind: &str, desc: &str) -> Value {
    json!({"type": kind, "description": desc})
}

fn prop_enum(kind: &str, desc: &str, values: &[&str]) -> Value {
    json!({"type": kind, "description": desc, "enum": values})
}

fn spec(
    name: &str,
    category: &str,
    summary: &str,
    description: &str,
    risk: &str,
    input_schema: Value,
    examples: Vec<Value>,
) -> ToolSpec {
    ToolSpec {
        name: name.to_string(),
        category: category.to_string(),
        summary: summary.to_string(),
        description: description.to_string(),
        risk: risk.to_string(),
        input_schema,
        examples,
    }
}

fn layout_blocks() -> Value {
    json!({
        "type": "array", "minItems": 1, "maxItems": 256,
        "description": "Up to 256 non-overlapping blocks after expansion. Entry i repeats at (x+i*dx, y+i*dy), i=0..count-1.",
        "items": schema_object(json!({
            "block": prop("string", "Block name"),
            "x": prop("integer", "Anchor tile x"),
            "y": prop("integer", "Anchor tile y"),
            "rotation": {"type":"integer", "minimum":0, "maximum":3, "default":0},
            "config": {"type":["string","integer","boolean","null"], "description":"Same scalar config as action.build"},
            "count": {"type":"integer", "minimum":1, "maximum":256, "default":1},
            "dx": {"type":"integer", "default":0},
            "dy": {"type":"integer", "default":0}
        }), vec!["block", "x", "y"])
    })
}

fn build_registry() -> Vec<ToolSpec> {
    let map_center_props = json!({
        "x": prop("integer", "Left tile x of viewport (defaults to center on assistant/core)"),
        "y": prop("integer", "Top tile y of viewport (defaults to center on assistant/core)"),
        "w": {"type": "integer", "description": "Viewport width in tiles", "default": 40},
        "h": {"type": "integer", "description": "Viewport height in tiles", "default": 30},
        "scale": {"type": "integer", "description": "Pixels per tile, clamped 4..32", "default": 12},
        "format": {"type": "string", "enum": ["png", "svg", "ascii"], "default": "png"},
        "grid": {"type": "boolean", "default": false},
        "highlightAssistant": {"type": "boolean", "default": true}
    });

    vec![
        spec(
            "session.ping", "session", "Ping the daemon",
            "Returns daemon liveness, version and pid. Useful to check the MCP/CLI connection.",
            "read",
            schema_object(json!({}), vec![]),
            vec![json!({})],
        ),
        spec(
            "game.get_state", "game", "Get game state snapshot",
            "Returns in-game state: tick, wave, paused, map, team, core, resources, counts and assistant.",
            "read",
            schema_object(json!({}), vec![]),
            vec![json!({})],
        ),
        spec(
            "game.pause", "game", "Pause the game",
            "Pauses the current game simulation.",
            "write",
            schema_object(json!({}), vec![]),
            vec![json!({})],
        ),
        spec(
            "game.resume", "game", "Resume the game",
            "Resumes the current game simulation.",
            "write",
            schema_object(json!({}), vec![]),
            vec![json!({})],
        ),
        spec(
            "game.start_wave", "game", "Start the next wave",
            "Triggers the next enemy wave immediately.",
            "write",
            schema_object(json!({}), vec![]),
            vec![json!({})],
        ),
        spec(
            "world.get_tile", "world", "Get one tile",
            "Returns floor, overlay, block, solid, drop and building info for a tile coordinate.",
            "read",
            schema_object(
                json!({
                    "x": prop("integer", "Tile x coordinate"),
                    "y": prop("integer", "Tile y coordinate")
                }),
                vec!["x", "y"],
            ),
            vec![json!({"x": 116, "y": 73})],
        ),
        spec(
            "world.query_area", "world", "Query a rectangular area",
            "Returns tiles, buildings and units inside a tile-coordinate rectangle (max 32768 tiles).",
            "read",
            schema_object(
                json!({
                    "x": prop("integer", "Left tile x"),
                    "y": prop("integer", "Top tile y"),
                    "w": prop("integer", "Width in tiles"),
                    "h": prop("integer", "Height in tiles"),
                    "tiles": {"type": "boolean", "default": true},
                    "buildings": {"type": "boolean", "default": true},
                    "units": {"type": "boolean", "default": true}
                }),
                vec!["x", "y", "w", "h"],
            ),
            vec![json!({"x": 112, "y": 70, "w": 8, "h": 6})],
        ),
        spec(
            "entity.list_units", "entity", "List units",
            "Lists living units with pagination, optionally filtered by team.",
            "read",
            schema_object(
                json!({
                    "team": prop("string", "Optional team name filter, e.g. sharded"),
                    "limit": {"type": "integer", "default": 100},
                    "offset": {"type": "integer", "default": 0}
                }),
                vec![],
            ),
            vec![json!({"team": "sharded", "limit": 20})],
        ),
        spec(
            "entity.get_unit", "entity", "Get a unit by id",
            "Returns details for a single living unit id.",
            "read",
            schema_object(json!({"id": prop("integer", "Unit id")}), vec!["id"]),
            vec![json!({"id": 225})],
        ),
        spec(
            "entity.list_buildings", "entity", "List buildings",
            "Lists buildings with pagination, optionally filtered by team.",
            "read",
            schema_object(
                json!({
                    "team": prop("string", "Optional team name filter"),
                    "limit": {"type": "integer", "default": 100},
                    "offset": {"type": "integer", "default": 0}
                }),
                vec![],
            ),
            vec![json!({"limit": 20})],
        ),
        spec(
            "entity.get_building", "entity", "Get a building by id",
            "Returns details for a single building id.",
            "read",
            schema_object(json!({"id": prop("integer", "Building id")}), vec!["id"]),
            vec![json!({"id": 210})],
        ),
        spec(
            "entity.get_config_schema", "entity", "Get building config schema/options",
            "Returns accepted config types and available options for a configurable building (by buildingId/x,y) or block name, plus currentConfig; used to configure sorters/switches/etc safely.",
            "read",
            schema_object(
                json!({
                    "buildingId": prop("integer", "Building id"),
                    "x": prop("integer", "Tile x"),
                    "y": prop("integer", "Tile y"),
                    "block": prop("string", "Block name to inspect schema without a building")
                }),
                vec![],
            ),
            vec![json!({"buildingId": 42}), json!({"block": "sorter"})],
        ),
        spec(
            "content.list", "content", "Search content catalog",
            "Lists/searches blocks, items, liquids or units by name or localized name.",
            "read",
            schema_object(
                json!({
                    "type": prop_enum("string", "Content type", &["blocks", "items", "liquids", "units"]),
                    "query": prop("string", "Case-insensitive substring query"),
                    "limit": {"type": "integer", "default": 50},
                    "offset": {"type": "integer", "default": 0}
                }),
                vec![],
            ),
            vec![json!({"type": "blocks", "query": "conveyor", "limit": 5})],
        ),
        spec(
            "content.get", "content", "Get content detail",
            "Returns detailed metadata for one block, item, liquid or unit by name.",
            "read",
            schema_object(
                json!({
                    "type": prop_enum("string", "Content type", &["blocks", "items", "liquids", "units"]),
                    "name": prop("string", "Content name, e.g. copper-conveyor")
                }),
                vec!["type", "name"],
            ),
            vec![json!({"type": "blocks", "name": "conveyor"})],
        ),
        spec(
            "action.move_to", "action", "Move assistant to a position",
            "Queues assistant movement to tile-space float coordinates. Returns an operation to poll.",
            "write",
            schema_object(
                json!({
                    "x": prop("number", "Target x in tiles"),
                    "y": prop("number", "Target y in tiles"),
                    "tolerance": prop("number", "Acceptance tolerance in tiles"),
                    "timeoutTicks": prop("integer", "Timeout in ticks")
                }),
                vec!["x", "y"],
            ),
            vec![json!({"x": 112.5, "y": 73.5})],
        ),
        spec(
            "action.build", "action", "Queue a build order",
            "Queues construction of a block at an integer tile coordinate for the assistant.",
            "write",
            schema_object(
                json!({
                    "block": prop("string", "Block name, e.g. conveyor"),
                    "x": prop("integer", "Tile x"),
                    "y": prop("integer", "Tile y"),
                    "rotation": {"type": "integer", "default": 0},
                    "config": {"description": "Optional block config (item/liquid/block name or scalar)"},
                    "timeoutTicks": {"type": "integer", "default": 1200}
                }),
                vec!["block", "x", "y"],
            ),
            vec![json!({"block": "conveyor", "x": 112, "y": 73, "rotation": 1})],
        ),
        spec(
            "action.build_batch", "action", "Queue a layout in one build operation",
            "Use world tile coordinates. All entries must be in build range and pass preflight before any are queued. Track one opId with action.get; cancellation does not undo completed blocks.",
            "write",
            schema_object(
                json!({
                    "blocks": layout_blocks(),
                    "timeoutTicks": {"type":"integer", "minimum":0, "maximum":14400, "default":2400}
                }),
                vec!["blocks"],
            ),
            vec![json!({"blocks":[{"block":"conveyor","x":112,"y":73,"count":4,"dx":1}]})],
        ),
        spec(
            "action.deconstruct", "action", "Queue a deconstruct order",
            "Queues deconstruction of a building at a tile coordinate.",
            "write",
            schema_object(
                json!({
                    "x": prop("integer", "Tile x"),
                    "y": prop("integer", "Tile y"),
                    "timeoutTicks": {"type": "integer", "default": 1200}
                }),
                vec!["x", "y"],
            ),
            vec![json!({"x": 112, "y": 73})],
        ),
        spec(
            "action.mine", "action", "Queue a mining order",
            "Queues mining of a resource tile until the requested amount is collected.",
            "write",
            schema_object(
                json!({
                    "x": prop("integer", "Tile x"),
                    "y": prop("integer", "Tile y"),
                    "untilAmount": {"type": "integer", "default": 1},
                    "timeoutTicks": {"type": "integer", "default": 1200}
                }),
                vec!["x", "y"],
            ),
            vec![json!({"x": 114, "y": 71, "untilAmount": 2})],
        ),
        spec(
            "action.stop", "action", "Stop current assistant work",
            "Stops movement/mining and cancels active move/mine operations.",
            "write",
            schema_object(json!({}), vec![]),
            vec![json!({})],
        ),
        spec(
            "action.get", "action", "Get operation status",
            "Returns the status/progress/data of an operation by opId (also accepts op_id).",
            "read",
            schema_object(
                json!({"opId": prop("string", "Operation id, e.g. op-1")}),
                vec!["opId"],
            ),
            vec![json!({"opId": "op-1"})],
        ),
        spec(
            "action.cancel", "action", "Cancel an operation",
            "Cancels a running operation by opId.",
            "write",
            schema_object(
                json!({"opId": prop("string", "Operation id")}),
                vec!["opId"],
            ),
            vec![json!({"opId": "op-1"})],
        ),
        spec(
            "action.list", "action", "List recent operations",
            "Lists recent operation records tracked by the mod.",
            "read",
            schema_object(json!({}), vec![]),
            vec![json!({})],
        ),
        spec(
            "action.respawn", "action", "Respawn the assistant at a core",
            "Removes the current assistant body and spawns a fresh one at the team core (or a specific coreId).",
            "write",
            schema_object(json!({
                "coreId": prop("integer", "Optional specific core building id")
            }), vec![]),
            vec![json!({})],
        ),
        spec(
            "action.configure", "action", "Configure a building",
            "Applies a configuration value to a nearby configurable building (e.g. sorter item, switch boolean).",
            "write",
            schema_object(
                json!({
                    "buildingId": prop("integer", "Target building id"),
                    "x": prop("integer", "Target tile x (alternative to buildingId)"),
                    "y": prop("integer", "Target tile y (alternative to buildingId)"),
                    "config": {"description": "Config value: item/liquid/block name, number, boolean or string"}
                }),
                vec!["config"],
            ),
            vec![json!({"x": 108, "y": 74, "config": "copper"})],
        ),
        spec(
            "action.withdraw", "action", "Withdraw items from a building/core",
            "Takes items from a building (defaults to the team core) into the assistant's inventory.",
            "write",
            schema_object(
                json!({
                    "item": prop("string", "Item name, e.g. copper"),
                    "amount": {"type": "integer", "default": 1},
                    "buildingId": prop("integer", "Optional source building id"),
                    "x": prop("integer", "Optional source tile x"),
                    "y": prop("integer", "Optional source tile y")
                }),
                vec!["item"],
            ),
            vec![json!({"item": "copper", "amount": 5})],
        ),
        spec(
            "action.deposit", "action", "Deposit items into a building/core",
            "Deposits items from the assistant's inventory into a building (defaults to the team core).",
            "write",
            schema_object(
                json!({
                    "amount": {"type": "integer", "description": "Amount to deposit (default: all carried)"},
                    "buildingId": prop("integer", "Optional target building id"),
                    "x": prop("integer", "Optional target tile x"),
                    "y": prop("integer", "Optional target tile y")
                }),
                vec![],
            ),
            vec![json!({"amount": 5})],
        ),
        spec(
            "action.repair", "action", "Repair a damaged friendly building",
            "Moves the assistant into interaction range and repairs a damaged same-team building using the game's native healing until full health, timeout or cancellation.",
            "write",
            schema_object(
                json!({
                    "buildingId": prop("integer", "Building id"),
                    "x": prop("integer", "Tile x of the building"),
                    "y": prop("integer", "Tile y of the building"),
                    "timeoutTicks": {"type": "integer", "default": 1200}
                }),
                vec![],
            ),
            vec![json!({"buildingId": 210}), json!({"x": 112, "y": 73, "timeoutTicks": 600})],
        ),
        spec(
            "action.repair_area", "action", "Repair damaged friendly buildings in an area",
            "Collects damaged same-team building origins inside {x,y,w,h} (max 64x64/4096 tiles, up to 64 targets), validates them, and sequentially moves/heals each to full health with native healing. allowPartial=true skips wrong-team/invalid targets; healthy buildings are reported in skipped with reason full_health. Returns per-target healthBefore/healthMax/healthAfter/status and skipped list.",
            "write",
            schema_object(
                json!({
                    "x": prop("integer", "Area left tile x"),
                    "y": prop("integer", "Area top tile y"),
                    "w": prop("integer", "Area width in tiles (<=64)"),
                    "h": prop("integer", "Area height in tiles (<=64)"),
                    "allowPartial": {"type": "boolean", "default": false},
                    "timeoutTicks": {"type": "integer", "default": 2400}
                }),
                vec!["x", "y", "w", "h"],
            ),
            vec![json!({"x": 108, "y": 70, "w": 8, "h": 8})],
        ),
        spec(
            "action.research", "action", "Research/unlock a tech tree content",
            "Validates tech-tree parent prerequisite and research cost, unlocks content and records research. In sandbox/infinite-resource rules the cost is waived; returns explicit costWaived/deducted fields.",
            "write",
            schema_object(
                json!({
                    "name": prop("string", "Content name, e.g. conveyor, router, duo")
                }),
                vec!["name"],
            ),
            vec![json!({"name": "conveyor"})],
        ),
        spec(
            "action.set_factory_plan", "action", "Set unit factory/assembler production plan",
            "Selects the current production plan of a UnitFactory or UnitAssembler by index/tier or unit type name; Reconstructor explains that upgrades follow payload units.",
            "write",
            schema_object(
                json!({
                    "buildingId": prop("integer", "Building id"),
                    "x": prop("integer", "Tile x of the factory"),
                    "y": prop("integer", "Tile y of the factory"),
                    "plan": prop("integer", "Plan index"),
                    "tier": prop("integer", "Assembler tier index"),
                    "unit": prop("string", "Unit type name to select")
                }),
                vec![],
            ),
            vec![json!({"buildingId": 42, "unit": "dagger"}), json!({"x": 114, "y": 73, "plan": 0})],
        ),
        spec(
            "action.possess", "action", "Possess a friendly controllable unit",
            "Switches assistant control to a same-team playerControllable unit (requires rules.possessionAllowed). The original assistant body/controller are parked and restored on release.",
            "write",
            schema_object(
                json!({
                    "unitId": prop("integer", "Unit id to possess")
                }),
                vec!["unitId"],
            ),
            vec![json!({"unitId": 123})],
        ),
        spec(
            "action.release", "action", "Release possessed unit and restore assistant",
            "Restores the possessed unit's original controller/AI and returns control to the parked assistant body (or respawns at a core if it was lost).",
            "write",
            schema_object(json!({}), vec![]),
            vec![json!({})],
        ),
        spec(
            "action.clear_factory_queue", "action", "Clear a factory production queue/plan",
            "Clears the active production plan/queue of a UnitFactory (currentPlan=-1) or UnitAssembler (payload queue + progress), returning before/after state; Reconstructor returns not_supported.",
            "write",
            schema_object(
                json!({
                    "buildingId": prop("integer", "Factory building id"),
                    "x": prop("integer", "Tile x of the factory"),
                    "y": prop("integer", "Tile y of the factory")
                }),
                vec![],
            ),
            vec![json!({"buildingId": 42})],
        ),
        spec(
            "action.pickup_payload", "action", "Pick up a unit or building payload",
            "Moves the assistant into interaction range and uses native Mindustry Payloadc mechanics to pick up a same-team allowed unit (pickupUnits=true) or pickupable building, validating payload capacity and agent payload capability.",
            "write",
            schema_object(
                json!({
                    "unitId": prop("integer", "Unit id to pick up"),
                    "buildingId": prop("integer", "Building id to pick up"),
                    "x": prop("integer", "Building tile x"),
                    "y": prop("integer", "Building tile y"),
                    "timeoutTicks": {"type": "integer", "default": 600}
                }),
                vec![],
            ),
            vec![json!({"unitId": 123}), json!({"buildingId": 42}), json!({"x": 112, "y": 73})],
        ),
        spec(
            "action.deconstruct_area", "action", "Queue deconstruct for an area",
            "Collects building origins inside {x,y,w,h} (max 64x64/4096 tiles, up to 64 targets), validates each target, and queues deconstruct BuildPlans as one op. allowPartial=true skips invalid/queued targets; returns per-target results and skipped list.",
            "write",
            schema_object(
                json!({
                    "x": prop("integer", "Area left tile x"),
                    "y": prop("integer", "Area top tile y"),
                    "w": prop("integer", "Area width in tiles (<=64)"),
                    "h": prop("integer", "Area height in tiles (<=64)"),
                    "allowPartial": {"type": "boolean", "default": false},
                    "timeoutTicks": {"type": "integer", "default": 2400}
                }),
                vec!["x", "y", "w", "h"],
            ),
            vec![json!({"x": 108, "y": 70, "w": 8, "h": 8})],
        ),
        spec(
            "action.drop_payload", "action", "Drop carried payload",
            "Moves the assistant to the target tile and drops its carried unit/building payload using native dropLastPayload, validating map bounds, block placement/non-overlap or unit passability and rotation.",
            "write",
            schema_object(
                json!({
                    "x": prop("integer", "Target tile x (defaults to assistant tile/position)"),
                    "y": prop("integer", "Target tile y"),
                    "rotation": {"type": "integer", "description": "Building rotation 0..3 (optional)"},
                    "timeoutTicks": {"type": "integer", "default": 600}
                }),
                vec![],
            ),
            vec![json!({"x": 112, "y": 73, "rotation": 0})],
        ),
        spec(
            "military.attack", "military", "Attack a unit, building or position",
            "Orders the assistant to attack a target unitId or buildingId, or fire at tile coordinates x,y. Operation completes when the target is destroyed (or when timeout elapses for position fire).",
            "write",
            schema_object(
                json!({
                    "unitId": prop("integer", "Target unit id"),
                    "buildingId": prop("integer", "Target building id"),
                    "x": prop("number", "Target position x in tiles (for position attack)"),
                    "y": prop("number", "Target position y in tiles (for position attack)"),
                    "timeoutTicks": {"type": "integer", "default": 1200}
                }),
                vec![],
            ),
            vec![json!({"unitId": 232}), json!({"x": 100, "y": 73, "timeoutTicks": 300})],
        ),
        spec(
            "military.follow", "military", "Follow a unit",
            "Orders the assistant to follow a unit at an optional tile distance until cancelled or the target disappears.",
            "write",
            schema_object(
                json!({
                    "unitId": prop("integer", "Unit id to follow"),
                    "distance": {"type": "number", "default": 3, "description": "Follow distance in tiles"},
                    "timeoutTicks": {"type": "integer", "default": 0, "description": "0 = no timeout"}
                }),
                vec!["unitId"],
            ),
            vec![json!({"unitId": 230, "distance": 3})],
        ),
        spec(
            "military.command_units", "military", "Command team units",
            "Issues a command (move/stop/repair/rebuild/mine/assist) to selected team units (defaults to all non-assistant team units).",
            "write",
            schema_object(
                json!({
                    "command": prop_enum("string", "Unit command", &["move", "stop", "repair", "rebuild", "mine", "assist"]),
                    "x": prop("number", "Optional target x in tiles"),
                    "y": prop("number", "Optional target y in tiles"),
                    "unitIds": {"type": "array", "items": {"type": "integer"}, "description": "Optional specific unit ids"},
                    "team": prop("string", "Optional team name filter, default assistant team")
                }),
                vec!["command"],
            ),
            vec![json!({"command": "move", "x": 105, "y": 73})],
        ),
        spec(
            "military.set_stance", "military", "Set unit stance",
            "Sets a stance (holdPosition/stop/holdFire/pursueTarget/patrol/ram/boost/mineAuto) on selected team units.",
            "write",
            schema_object(
                json!({
                    "stance": prop_enum("string", "Stance", &["holdPosition", "stop", "holdFire", "pursueTarget", "patrol", "ram", "boost", "mineAuto"]),
                    "unitIds": {"type": "array", "items": {"type": "integer"}, "description": "Optional specific unit ids"},
                    "team": prop("string", "Optional team name filter, default assistant team")
                }),
                vec!["stance"],
            ),
            vec![json!({"stance": "holdPosition"})],
        ),
        spec(
            "logic.list_processors", "logic", "List logic processors",
            "Lists logic processor buildings with ids, coordinates, code length, instruction and link counts.",
            "read",
            schema_object(json!({}), vec![]),
            vec![json!({})],
        ),
        spec(
            "logic.get_processor", "logic", "Get a logic processor",
            "Returns the processor code, links and runtime variables for a processor building id.",
            "read",
            schema_object(json!({"id": prop("integer", "Processor building id")}), vec!["id"]),
            vec![json!({"id": 227})],
        ),
        spec(
            "logic.set_code", "logic", "Load mlog code into a processor",
            "Validates and writes Mindustry Logic code into a logic processor building.",
            "write",
            schema_object(
                json!({
                    "id": prop("integer", "Processor building id"),
                    "code": prop("string", "mlog source code")
                }),
                vec!["id", "code"],
            ),
            vec![json!({"id": 227, "code": "print \"hello\"\nend"})],
        ),
        spec(
            "logic.get_links", "logic", "List processor links and link map",
            "Returns a logic processor's links (index/name/x/y/valid + resolved target building info) and linkMap name->index table.",
            "read",
            schema_object(json!({"id": prop("integer", "Processor building id")}), vec!["id"]),
            vec![json!({"id": 42})],
        ),
        spec(
            "logic.set_links", "logic", "Set processor links",
            "Replaces a logic processor's links from a list of {x,y,name?} tile targets within processor range; auto-generates unique names when omitted and rebuilds linkMap/executor links.",
            "write",
            schema_object(
                json!({
                    "id": prop("integer", "Processor building id"),
                    "links": {
                        "type": "array",
                        "description": "Target buildings {x,y,name?}",
                        "items": {
                            "type": "object",
                            "properties": {
                                "x": {"type": "integer"},
                                "y": {"type": "integer"},
                                "name": {"type": "string"}
                            },
                            "required": ["x", "y"]
                        }
                    }
                }),
                vec!["id", "links"],
            ),
            vec![json!({"id": 42, "links": [{"x": 112, "y": 73}]})],
        ),
        spec(
            "logic.validate_mlog", "logic", "Validate/compile mlog code",
            "Parses and assembles mlog code without changing any processor; reports validity and instruction count.",
            "read",
            schema_object(
                json!({
                    "code": prop("string", "mlog source code"),
                    "privileged": {"type": "boolean", "default": false}
                }),
                vec!["code"],
            ),
            vec![json!({"code": "print \"hello\"\nend"})],
        ),
        spec(
            "logic.list_memories", "logic", "List memory cells/banks",
            "Lists memory cell/bank buildings with ids, coordinates, team and capacity.",
            "read",
            schema_object(json!({}), vec![]),
            vec![json!({})],
        ),
        spec(
            "logic.read_memory", "logic", "Read memory values",
            "Returns the numeric and object arrays of a memory cell/bank building.",
            "read",
            schema_object(json!({"id": prop("integer", "Memory building id")}), vec!["id"]),
            vec![json!({"id": 240})],
        ),
        spec(
            "logic.write_memory", "logic", "Write a memory cell",
            "Writes a finite numeric value at a memory index (separate bank or memory cell building).",
            "write",
            schema_object(
                json!({
                    "id": prop("integer", "Memory building id"),
                    "index": prop("integer", "Memory index (0..capacity-1)"),
                    "value": prop("number", "Numeric value to store")
                }),
                vec!["id", "index", "value"],
            ),
            vec![json!({"id": 240, "index": 3, "value": 42})],
        ),
        spec(
            "debug.give", "debug", "Give items to core (debug)",
            "Debug action: adds items to the team core. Requires MINDUCTOR_ENABLE_DEBUG=1 on the server.",
            "admin",
            schema_object(
                json!({
                    "item": prop("string", "Item name"),
                    "amount": {"type": "integer", "default": 1}
                }),
                vec!["item"],
            ),
            vec![json!({"item": "copper", "amount": 50})],
        ),
        spec(
            "debug.spawn_unit", "debug", "Spawn units (debug)",
            "Debug action: spawns units (default crux dagger) near the assistant/core or at x,y. Requires MINDUCTOR_ENABLE_DEBUG=1.",
            "admin",
            schema_object(
                json!({
                    "type": {"type": "string", "default": "dagger"},
                    "team": {"type": "string", "default": "crux"},
                    "x": prop("number", "Optional center x in tiles"),
                    "y": prop("number", "Optional center y in tiles"),
                    "count": {"type": "integer", "default": 1, "description": "1..20"}
                }),
                vec![],
            ),
            vec![json!({"type": "dagger", "team": "crux", "x": 100, "y": 73})],
        ),
        spec(
            "debug.damage_building", "debug", "Damage a building (debug)",
            "Applies native damage to a building for repair/healing tests. Requires MINDUCTOR_ENABLE_DEBUG=1.",
            "write",
            schema_object(
                json!({
                    "buildingId": prop("integer", "Building id"),
                    "x": prop("integer", "Tile x"),
                    "y": prop("integer", "Tile y"),
                    "amount": {"type": "number", "default": 1}
                }),
                vec![],
            ),
            vec![json!({"buildingId": 42, "amount": 10})],
        ),
        spec(
            "debug.set_health", "debug", "Set a building's health (debug)",
            "Directly sets building health (1..maxHealth) for repair tests. Requires MINDUCTOR_ENABLE_DEBUG=1.",
            "write",
            schema_object(
                json!({
                    "buildingId": prop("integer", "Building id"),
                    "x": prop("integer", "Tile x"),
                    "y": prop("integer", "Tile y"),
                    "health": prop("number", "New health value")
                }),
                vec!["health"],
            ),
            vec![json!({"buildingId": 42, "health": 10})],
        ),
        spec(
            "game.get_waves", "game", "Get wave configuration",
            "Returns wave state and the current spawn groups (type, begin/end wave, spacing, max, unit amount, team, effect/payloads).",
            "read",
            schema_object(json!({}), vec![]),
            vec![json!({})],
        ),
        spec(
            "game.get_rules", "game", "Get game rules snapshot",
            "Returns rule flags and multipliers (infiniteResources, wave timer/spacing, unit caps/speeds, mode, teams, paused).",
            "read",
            schema_object(json!({}), vec![]),
            vec![json!({})],
        ),
        spec(
            "game.set_rules", "debug", "Update game rules (admin/debug)",
            "Updates whitelisted Mindustry rules (booleans, unitCap/winWave, spacing and multiplier ranges) on the game thread. Requires MINDUCTOR_ENABLE_DEBUG=1 and the admin/debug profile category; returns the updated rules snapshot identical to game.get_rules.",
            "admin",
            schema_object(
                json!({
                    "infiniteResources": {"type": "boolean"},
                    "waveTimer": {"type": "boolean"},
                    "waves": {"type": "boolean"},
                    "waveSending": {"type": "boolean"},
                    "airUseSpawns": {"type": "boolean"},
                    "wavesSpawnAtCores": {"type": "boolean"},
                    "attackMode": {"type": "boolean"},
                    "randomWaveAI": {"type": "boolean"},
                    "unitCapVariable": {"type": "boolean"},
                    "hideSpawns": {"type": "boolean"},
                    "disableUnitCap": {"type": "boolean"},
                    "possessionAllowed": {"type": "boolean"},
                    "unitCap": {"type": "integer", "minimum": 1, "maximum": 10000},
                    "winWave": {"type": "integer", "minimum": 0, "maximum": 100000},
                    "waveSpacing": {"type": "number", "minimum": 0, "maximum": 100000},
                    "initialWaveSpacing": {"type": "number", "minimum": 0, "maximum": 100000},
                    "buildCostMultiplier": {"type": "number", "minimum": 0, "maximum": 100},
                    "unitBuildSpeedMultiplier": {"type": "number", "minimum": 0, "maximum": 100},
                    "unitMineSpeedMultiplier": {"type": "number", "minimum": 0, "maximum": 100}
                }),
                vec![],
            ),
            vec![json!({"waveSpacing": 1800, "unitMineSpeedMultiplier": 2.0}), json!({"waves": false})],
        ),
        spec(
            "content.tech_tree", "content", "Query the tech tree",
            "Lists tech tree nodes with content names, requirements, objectives, children, parent and unlock state.",
            "read",
            schema_object(
                json!({
                    "query": prop("string", "Substring filter on content/node name or localized name"),
                    "limit": {"type": "integer", "default": 100},
                    "offset": {"type": "integer", "default": 0}
                }),
                vec![],
            ),
            vec![json!({"query": "conveyor", "limit": 10})],
        ),
        spec(
            "schematic.info", "schematic", "Decode schematic metadata",
            "Parses a base64 Mindustry schematic and returns name, size, requirements, tags, power and optional tile list.",
            "read",
            schema_object(
                json!({
                    "base64": prop("string", "Base64 .msch schematic string"),
                    "includeTiles": {"type": "boolean", "default": false}
                }),
                vec!["base64"],
            ),
            vec![json!({"base64": "<msch base64>", "includeTiles": true})],
        ),
        spec(
            "schematic.create", "schematic", "Encode a new layout as a base64 .msch",
            "Use zero-based local tile coordinates within w by h. Returns base64 and metadata without building, saving a file or checking terrain.",
            "read",
            schema_object(
                json!({
                    "blocks": layout_blocks(),
                    "w": {"type":"integer", "minimum":1, "maximum":128},
                    "h": {"type":"integer", "minimum":1, "maximum":128},
                    "name": prop("string", "Optional schematic name tag"),
                    "description": prop("string", "Optional description tag")
                }),
                vec!["blocks", "w", "h"],
            ),
            vec![json!({"w":4,"h":1,"blocks":[{"block":"conveyor","x":0,"y":0,"count":4,"dx":1}]})],
        ),
        spec(
            "schematic.export", "schematic", "Export area as a schematic",
            "Exports buildings whose origin is inside the given tile area into a base64 Mindustry schematic.",
            "read",
            schema_object(
                json!({
                    "x": prop("integer", "Area left tile x"),
                    "y": prop("integer", "Area top tile y"),
                    "w": prop("integer", "Area width in tiles (1..160)"),
                    "h": prop("integer", "Area height in tiles (1..160)"),
                    "name": prop("string", "Optional schematic name tag"),
                    "description": prop("string", "Optional description tag")
                }),
                vec!["x", "y", "w", "h"],
            ),
            vec![json!({"x": 109, "y": 71, "w": 8, "h": 6, "name": "demo"})],
        ),
        spec(
            "schematic.rotate", "schematic", "Rotate a schematic",
            "Returns a rotated base64 schematic plus full metadata/tiles. rotation is quarter turns 0..3.",
            "read",
            schema_object(
                json!({
                    "base64": prop("string", "Base64 .msch schematic string"),
                    "rotation": {"type": "integer", "minimum": 0, "maximum": 3, "description": "Quarter turns (0..3)"}
                }),
                vec!["base64", "rotation"],
            ),
            vec![json!({"base64": "<msch base64>", "rotation": 1})],
        ),
        spec(
            "schematic.diff", "schematic", "Diff two schematics tile by tile",
            "Compares two base64 schematics by tile coordinates: added, missing and changed tiles (block/rotation/config) plus dimension changes.",
            "read",
            schema_object(
                json!({
                    "a": prop("string", "Base schematic base64"),
                    "b": prop("string", "Target schematic base64")
                }),
                vec!["a", "b"],
            ),
            vec![json!({"a": "<base64 A>", "b": "<base64 B>"})],
        ),
        spec(
            "schematic.place", "schematic", "Place a schematic",
            "Places a base64 schematic with top-left corner at x,y. Default mode queues BuildPlans for the assistant; instant=true (requires debug enabled on the server) places immediately.",
            "write",
            schema_object(
                json!({
                    "base64": prop("string", "Base64 .msch schematic string"),
                    "x": prop("integer", "Top-left tile x"),
                    "y": prop("integer", "Top-left tile y"),
                    "rotation": {"type": "integer", "default": 0, "description": "Clockwise rotations 0..3"},
                    "instant": {"type": "boolean", "default": false, "description": "Requires MINDUCTOR_ENABLE_DEBUG=1"},
                    "timeoutTicks": {"type": "integer", "default": 2400}
                }),
                vec!["base64", "x", "y"],
            ),
            vec![json!({"base64": "<msch base64>", "x": 109, "y": 71})],
        ),
        spec(
            "events.watch", "events", "Fetch event batch / window",
            "Returns recent or new events from the mod event ring buffer with cursor semantics.",
            "read",
            schema_object(
                json!({
                    "since": {"type": "integer", "default": -1, "description": "-1 for latest, 0 for oldest"},
                    "types": {"description": "Event type filter, comma string or array of patterns"},
                    "timeoutMs": {"type": "integer", "default": 1000},
                    "max": {"type": "integer", "default": 100}
                }),
                vec![],
            ),
            vec![json!({"since": -1, "types": ["op.*", "block.*"], "timeoutMs": 500})],
        ),
        spec(
            "view.render_map", "view", "Render schematic map view",
            "Renders an area snapshot as PNG (inline image), SVG or ASCII. Defaults viewport 40x30 centered on assistant/core.",
            "read",
            schema_object(map_center_props, vec![]),
            vec![json!({"w": 40, "h": 30, "format": "ascii"}), json!({"format": "png", "scale": 10})],
        ),
        spec(
            "view.get_frame", "view", "Capture desktop framebuffer (PNG/JPEG/RGBA)",
            "Captures the live framebuffer via the desktop mod (libGDX ScreenUtils/Pixmap). Headless servers return 501 unsupported; desktop capture requires an active GL context and is not exercised in headless CI.",
            "read",
            schema_object(
                json!({
                    "format": {"type": "string", "enum": ["png", "jpeg", "rgba"], "default": "png"},
                    "width": {"type": "integer", "description": "Optional output width (clamped 1..4096)"},
                    "height": {"type": "integer", "description": "Optional output height (clamped 1..4096)"}
                }),
                vec![],
            ),
            vec![json!({"format": "png"}), json!({"format": "rgba", "width": 640, "height": 360})],
        ),
    ]
}

// ---------------------------------------------------------------------------
// Profiles / filters
// ---------------------------------------------------------------------------

const CORE_CATEGORIES: &[&str] = &["session", "game", "events"];
const BUILDER_EXTRA: &[&str] = &["world", "entity", "content", "action", "view", "schematic"];
const COMMANDER_EXTRA: &[&str] = &[
    "world",
    "entity",
    "content",
    "action",
    "view",
    "military",
    "schematic",
];
const LOGIC_EXTRA: &[&str] = &["world", "content", "logic", "schematic"];
const VISION_EXTRA: &[&str] = &["world", "view"];
const FULL_CATEGORIES: &[&str] = &[
    "session",
    "game",
    "world",
    "entity",
    "content",
    "action",
    "military",
    "events",
    "view",
    "logic",
    "schematic",
];
const DEBUG_CATEGORIES: &[&str] = &["debug"];

fn profile_categories(profile: &str) -> Option<Vec<&'static str>> {
    match profile.trim().to_ascii_lowercase().as_str() {
        "core" => Some(CORE_CATEGORIES.to_vec()),
        "builder" => {
            let mut v = CORE_CATEGORIES.to_vec();
            v.extend_from_slice(BUILDER_EXTRA);
            Some(v)
        }
        "commander" => {
            let mut v = CORE_CATEGORIES.to_vec();
            v.extend_from_slice(COMMANDER_EXTRA);
            Some(v)
        }
        "logic" => {
            let mut v = CORE_CATEGORIES.to_vec();
            v.extend_from_slice(LOGIC_EXTRA);
            Some(v)
        }
        "vision" => {
            let mut v = CORE_CATEGORIES.to_vec();
            v.extend_from_slice(VISION_EXTRA);
            Some(v)
        }
        "full" => Some(FULL_CATEGORIES.to_vec()),
        "admin" => {
            let mut v = FULL_CATEGORIES.to_vec();
            v.extend_from_slice(DEBUG_CATEGORIES);
            Some(v)
        }
        _ => None,
    }
}

#[derive(Debug, Clone, Default)]
struct Filter {
    profile: Option<String>,
    include: Vec<String>,
    exclude: Vec<String>,
}

impl Filter {
    fn describe(&self) -> String {
        format!(
            "profile={}, include=[{}], exclude=[{}]",
            self.profile.as_deref().unwrap_or("all"),
            self.include.join(","),
            self.exclude.join(",")
        )
    }
    fn matches_pattern(spec: &ToolSpec, pattern: &str) -> bool {
        let p = pattern.trim();
        if p.is_empty() {
            return false;
        }
        if p == "*" {
            return true;
        }
        if p == spec.name || p == spec.category {
            return true;
        }
        if let Some(prefix) = p.strip_suffix(".*") {
            return spec.name.starts_with(&format!("{prefix}."));
        }
        false
    }

    fn allows(&self, spec: &ToolSpec) -> Result<bool, ToolError> {
        let profile_ok = match &self.profile {
            None => true,
            Some(profile) => {
                let cats = profile_categories(profile).ok_or_else(|| {
                    ToolError::input(format!(
                        "unknown profile '{profile}' (expected core, builder, commander, logic, vision, full or admin)"
                    ))
                })?;
                cats.iter().any(|c| *c == spec.category)
            }
        };
        if !profile_ok {
            return Ok(false);
        }
        if !self.include.is_empty() && !self.include.iter().any(|p| Self::matches_pattern(spec, p))
        {
            return Ok(false);
        }
        if self.exclude.iter().any(|p| Self::matches_pattern(spec, p)) {
            return Ok(false);
        }
        Ok(true)
    }
}

fn split_list(items: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    for item in items {
        for part in item.split(',') {
            let t = part.trim();
            if !t.is_empty() {
                out.push(t.to_string());
            }
        }
    }
    out
}

fn filter_from_query(
    profile: Option<String>,
    include: Option<String>,
    exclude: Option<String>,
) -> Filter {
    Filter {
        profile: profile.and_then(|p| {
            let t = p.trim().to_string();
            if t.is_empty() {
                None
            } else {
                Some(t)
            }
        }),
        include: include.map(|s| split_list(&[s])).unwrap_or_default(),
        exclude: exclude.map(|s| split_list(&[s])).unwrap_or_default(),
    }
}

fn filter_tools<'a>(
    tools: &'a [ToolSpec],
    filter: &Filter,
) -> Result<Vec<&'a ToolSpec>, ToolError> {
    let mut out = Vec::new();
    for tool in tools {
        if filter.allows(tool)? {
            out.push(tool);
        }
    }
    Ok(out)
}

// ---------------------------------------------------------------------------
// HTTP handlers
// ---------------------------------------------------------------------------

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct ToolsQuery {
    profile: Option<String>,
    include: Option<String>,
    exclude: Option<String>,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct SearchQuery {
    q: Option<String>,
    category: Option<String>,
    limit: Option<usize>,
    profile: Option<String>,
    include: Option<String>,
    exclude: Option<String>,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct EventsQuery {
    since: Option<i64>,
    types: Option<String>,
    #[serde(alias = "timeout_ms")]
    timeout_ms: Option<i64>,
    max: Option<i64>,
    session: Option<String>,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct StreamQuery {
    since: Option<i64>,
    types: Option<String>,
    heartbeat_ms: Option<i64>,
    max_seconds: Option<i64>,
    session: Option<String>,
}

async fn auth_middleware(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    mut request: axum::extract::Request,
    next: axum::middleware::Next,
) -> Response {
    let auth = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .trim();
    let token = auth.strip_prefix("Bearer ").unwrap_or("");
    if let Some(scope) = state.authenticate(token) {
        request.extensions_mut().insert(scope);
        next.run(request).await
    } else {
        error_response(
            401,
            "unauthorized",
            "auth",
            "Missing or invalid bearer token",
            false,
        )
    }
}

async fn handle_health(State(state): State<Arc<AppState>>) -> Response {
    let uptime = state.started.elapsed().as_secs();
    let primary = state.bridges.default_entry();
    let (mod_info, events) = match &primary {
        Some(entry) => {
            let discovery_label = entry.path.to_string_lossy().to_string();
            let mod_info = match ModClient::from_discovery(&entry.path) {
                Ok(client) => match client.health().await {
                    Ok(health) => json!({
                        "connected": true,
                        "health": health,
                        "discovery": discovery_label
                    }),
                    Err(e) => json!({
                        "connected": false,
                        "error": e.to_string(),
                        "discovery": discovery_label
                    }),
                },
                Err(e) => json!({
                    "connected": false,
                    "error": e.to_string(),
                    "discovery": discovery_label
                }),
            };
            (mod_info, entry.hub.snapshot_status())
        }
        None => (
            json!({
                "connected": false,
                "error": "No bridge discovery configured or available",
            }),
            json!({"unavailable": true}),
        ),
    };
    json_ok(json!({
        "ok": true,
        "daemon": {
            "pid": std::process::id(),
            "version": state.version,
            "uptimeSeconds": uptime,
            "readOnly": state.read_only,
            "rateLimit": state.rate_limiter.describe()
        },
        "mod": mod_info,
        "events": events,
        "sessions": state.bridges.entries().len()
    }))
}

async fn handle_tools(
    State(state): State<Arc<AppState>>,
    Extension(scope): Extension<TokenScope>,
    Query(q): Query<ToolsQuery>,
) -> Response {
    let filter = filter_from_query(q.profile, q.include, q.exclude);
    let scope_filter = scope.filter();
    let tools = build_registry();
    match filter_tools(&tools, &scope_filter).and_then(|scoped| {
        let mut out = Vec::new();
        for tool in scoped {
            if filter.allows(tool)? {
                out.push(tool);
            }
        }
        Ok(out)
    }) {
        Ok(list) => {
            let mut out = json!({
                "ok": true,
                "count": list.len(),
                "tools": list,
                "readOnly": state.read_only || scope.read_only,
                "rateLimit": state.rate_limiter.describe()
            });
            if let Some(p) = &filter.profile {
                out["profile"] = json!(p);
            }
            json_ok(out)
        }
        Err(e) => e.into_response(),
    }
}

async fn handle_search(
    State(_state): State<Arc<AppState>>,
    Extension(scope): Extension<TokenScope>,
    Query(q): Query<SearchQuery>,
) -> Response {
    let filter = filter_from_query(q.profile, q.include, q.exclude);
    let scope_filter = scope.filter();
    let tools = build_registry();
    let allowed = match filter_tools(&tools, &scope_filter).and_then(|scoped| {
        let mut out = Vec::new();
        for tool in scoped {
            if filter.allows(tool)? {
                out.push(tool);
            }
        }
        Ok(out)
    }) {
        Ok(v) => v,
        Err(e) => return e.into_response(),
    };
    let query = q.q.unwrap_or_default().trim().to_ascii_lowercase();
    let tokens: Vec<&str> = query.split_whitespace().filter(|t| !t.is_empty()).collect();
    let category_filter = q.category.as_ref().map(|c| c.trim().to_ascii_lowercase());
    let limit = q.limit.unwrap_or(20).clamp(1, 100);

    let mut hits: Vec<ToolSearchHit> = Vec::new();
    for tool in allowed {
        if let Some(cf) = &category_filter {
            if !cf.is_empty() && tool.category.to_ascii_lowercase() != *cf {
                continue;
            }
        }
        let name = tool.name.to_ascii_lowercase();
        let cat = tool.category.to_ascii_lowercase();
        let summary = tool.summary.to_ascii_lowercase();
        let desc = tool.description.to_ascii_lowercase();
        let mut score: i32 = 0;
        if tokens.is_empty() {
            score = 1;
        } else {
            let mut matched_tokens = 0;
            for tok in &tokens {
                let mut s = 0;
                if name == *tok {
                    s += 100;
                } else if name.contains(tok) {
                    s += 40;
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
                // Also match dotted segments / underscore variants.
                let name_flat = name.replace('.', " ");
                if name_flat.contains(tok) {
                    s += 10;
                }
                if s > 0 {
                    matched_tokens += 1;
                    score += s;
                }
            }
            if matched_tokens == 0 || matched_tokens < tokens.len() {
                // Require all tokens for multi-word queries unless only one matched strongly.
                if tokens.len() > 1 {
                    score = if matched_tokens * 2 >= tokens.len() {
                        score / 2
                    } else {
                        0
                    };
                }
            }
        }
        if score > 0 {
            hits.push(ToolSearchHit {
                name: tool.name.clone(),
                category: tool.category.clone(),
                summary: tool.summary.clone(),
                risk: tool.risk.clone(),
                score,
            });
        }
    }
    hits.sort_by(|a, b| b.score.cmp(&a.score).then(a.name.cmp(&b.name)));
    hits.truncate(limit);
    json_ok(json!({"ok": true, "hits": hits}))
}

async fn handle_describe(
    State(_state): State<Arc<AppState>>,
    Extension(scope): Extension<TokenScope>,
    AxumPath(name): AxumPath<String>,
) -> Response {
    let tools = build_registry();
    let wanted = canonical_tool_name(&tools, &name);
    match tools.iter().find(|t| t.name == wanted) {
        Some(tool) => match scope.filter().allows(tool) {
            Ok(true) => json_ok(json!({"ok": true, "tool": tool})),
            Ok(false) => error_response(
                403,
                "tool_not_allowed",
                "rule",
                &format!("Tool '{}' is not allowed by this token scope", tool.name),
                false,
            ),
            Err(e) => e.into_response(),
        },
        None => error_response(
            404,
            "tool_not_found",
            "input",
            &format!("No such tool: {name}"),
            false,
        ),
    }
}

fn canonical_tool_name(tools: &[ToolSpec], name: &str) -> String {
    if tools.iter().any(|t| t.name == name) {
        return name.to_string();
    }
    let alt = name.replace('_', ".");
    if tools.iter().any(|t| t.name == alt) {
        return alt;
    }
    let alt2 = name.replace('-', "_").replace('_', ".");
    if tools.iter().any(|t| t.name == alt2) {
        return alt2;
    }
    name.to_string()
}

fn rate_limited_response(retry_after: Duration, label: &str) -> Response {
    let seconds = retry_after.as_secs_f64().ceil().max(1.0) as u64;
    let body = ApiErrorBody {
        ok: false,
        error: ApiErrorInfo {
            code: "rate_limited".to_string(),
            category: "rule".to_string(),
            message: format!("{label} rate limit exceeded; retry after {seconds}s"),
            retryable: true,
        },
    };
    Response::builder()
        .status(StatusCode::TOO_MANY_REQUESTS)
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::RETRY_AFTER, seconds.to_string())
        .body(Body::from(
            serde_json::to_string(&body).unwrap_or_else(|_| "{}".to_string()),
        ))
        .unwrap_or_else(|_| StatusCode::TOO_MANY_REQUESTS.into_response())
}

async fn handle_call(
    State(state): State<Arc<AppState>>,
    Extension(scope): Extension<TokenScope>,
    body: axum::body::Bytes,
) -> Response {
    let request: ToolCallRequest = match serde_json::from_slice(&body) {
        Ok(r) => r,
        Err(e) => {
            return error_response(
                400,
                "bad_json",
                "input",
                &format!("Invalid request JSON: {e}"),
                false,
            )
        }
    };
    let tools = build_registry();
    let canonical = canonical_tool_name(&tools, &request.name);
    let spec = match tools.iter().find(|t| t.name == canonical) {
        Some(s) => s,
        None => {
            return error_response(
                404,
                "tool_not_found",
                "input",
                &format!("No such tool: {}", request.name),
                false,
            )
        }
    };
    if (state.read_only || scope.read_only) && spec.risk != "read" {
        return error_response(
            403,
            "read_only",
            "rule",
            &format!(
                "Tool '{}' has risk '{}' and is disabled in read-only mode",
                spec.name, spec.risk
            ),
            false,
        );
    }
    match scope.filter().allows(spec) {
        Ok(true) => {}
        Ok(false) => {
            return error_response(
                403,
                "tool_not_allowed",
                "rule",
                &format!(
                    "Tool '{}' is not allowed by this token scope ({})",
                    spec.name,
                    scope.filter().describe()
                ),
                false,
            )
        }
        Err(e) => return e.into_response(),
    }
    let filter = Filter {
        profile: request.profile.clone().filter(|p| !p.trim().is_empty()),
        include: split_list(request.include.as_deref().unwrap_or(&[])),
        exclude: split_list(request.exclude.as_deref().unwrap_or(&[])),
    };
    match filter.allows(spec) {
        Ok(true) => {}
        Ok(false) => {
            return error_response(
                403,
                "tool_not_allowed",
                "rule",
                &format!(
                    "Tool '{}' is not allowed by the active profile/filter ({})",
                    spec.name,
                    filter.describe()
                ),
                false,
            )
        }
        Err(e) => return e.into_response(),
    }
    let args = if request.args.is_null() {
        json!({})
    } else {
        request.args
    };
    if !args.is_object() {
        return error_response(
            400,
            "invalid_input",
            "input",
            "args must be a JSON object",
            false,
        );
    }
    let entry = match state.bridges.resolve(request.session.as_deref()) {
        Ok(entry) => entry,
        Err(e) => return e.into_response(),
    };
    if let Err(e) = session_allowed(&scope, &entry) {
        return e.into_response();
    }
    if let Some(limiter) = &scope.rate_limit {
        if let Err(retry) = limiter.check() {
            return rate_limited_response(retry, "Token");
        }
    }
    if let Err(retry) = state.rate_limiter.check() {
        return rate_limited_response(retry, "Daemon");
    }
    let client = match ModClient::from_discovery(&entry.path) {
        Ok(client) => client,
        Err(e) => return ToolError::from(e).into_response(),
    };
    match CURRENT_MOD
        .scope(client, dispatch(&spec.name, &args, &entry.hub))
        .await
    {
        Ok(result) => {
            json_ok(serde_json::to_value(result).unwrap_or_else(|_| json!({"ok": false})))
        }
        Err(e) => e.into_response(),
    }
}
async fn handle_events(
    State(state): State<Arc<AppState>>,
    Extension(scope): Extension<TokenScope>,
    Query(q): Query<EventsQuery>,
) -> Response {
    let entry = match state.bridges.resolve(q.session.as_deref()) {
        Ok(entry) => entry,
        Err(e) => return e.into_response(),
    };
    if let Err(e) = session_allowed(&scope, &entry) {
        return e.into_response();
    }
    let since = q.since.unwrap_or(-1);
    let timeout_ms = q.timeout_ms.unwrap_or(0);
    let max = q.max.unwrap_or(100);
    let value = entry
        .hub
        .batch(since, q.types.as_deref().unwrap_or(""), timeout_ms, max)
        .await;
    json_ok(value)
}

async fn handle_stream(
    State(state): State<Arc<AppState>>,
    Extension(scope): Extension<TokenScope>,
    Query(q): Query<StreamQuery>,
) -> Response {
    let entry = match state.bridges.resolve(q.session.as_deref()) {
        Ok(entry) => entry,
        Err(e) => return e.into_response(),
    };
    if let Err(e) = session_allowed(&scope, &entry) {
        return e.into_response();
    }
    let rx = entry.hub.spawn_stream(
        q.since.unwrap_or(-1),
        q.types.as_deref().unwrap_or(""),
        q.heartbeat_ms.unwrap_or(10000),
        q.max_seconds.unwrap_or(0),
    );
    let stream = futures_util::stream::unfold(rx, |mut rx| async move {
        rx.recv().await.map(|item| (item, rx))
    });
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "application/x-ndjson; charset=utf-8")
        .header(header::CACHE_CONTROL, "no-cache")
        .header("X-Minductor-Event-Hub", "1")
        .body(Body::from_stream(stream))
        .unwrap_or_else(|_| {
            error_response(
                500,
                "internal_error",
                "internal",
                "failed to build stream",
                false,
            )
        })
}

async fn handle_sessions(
    State(state): State<Arc<AppState>>,
    Extension(scope): Extension<TokenScope>,
) -> Response {
    let mut sessions = Vec::new();
    let mut visible_primary_id: Option<String> = None;
    for entry in state.bridges.entries() {
        if session_allowed(&scope, &entry).is_err() {
            continue;
        }
        if entry.is_primary() {
            visible_primary_id = Some(entry.id.clone());
        }
        let discovery = read_bridge_discovery(&entry.path).ok();
        let (connected, health) = match ModClient::from_discovery(&entry.path) {
            Ok(client) => {
                match tokio::time::timeout(Duration::from_millis(1200), client.health()).await {
                    Ok(Ok(health)) => (true, Some(health)),
                    _ => (false, None),
                }
            }
            Err(_) => (false, None),
        };
        let session_id = discovery
            .as_ref()
            .map(|d| d.session_id.clone())
            .or_else(|| {
                health.as_ref().and_then(|h| {
                    h.get("sessionId")
                        .and_then(|v| v.as_str())
                        .map(str::to_string)
                })
            });
        sessions.push(json!({
            "id": entry.id,
            "sessionId": session_id,
            "primary": entry.is_primary(),
            "discovery": entry.path.to_string_lossy(),
            "connected": connected,
            "pid": discovery.as_ref().map(|d| d.pid)
                .or_else(|| health.as_ref().and_then(|h| h.get("pid").and_then(|v| v.as_u64()).map(|v| v as u32))),
            "mode": discovery.as_ref().map(|d| d.mode.clone())
                .or_else(|| health.as_ref().and_then(|h| h.get("mode").and_then(|v| v.as_str()).map(str::to_string))),
            "modVersion": discovery.as_ref().map(|d| d.mod_version.clone())
                .or_else(|| health.as_ref().and_then(|h| h.get("modVersion").and_then(|v| v.as_str()).map(str::to_string))),
            "map": health.as_ref().and_then(|h| h.get("gameVersion").and_then(|v| v.as_str()).map(str::to_string)),
            "inGame": health.as_ref().and_then(|h| h.get("inGame").and_then(|v| v.as_bool())),
            "paused": health.as_ref().and_then(|h| h.get("paused").and_then(|v| v.as_bool())),
            "tick": health.as_ref().and_then(|h| h.get("tick").and_then(|v| v.as_i64())),
            "hub": entry.hub.snapshot_status()
        }));
    }
    let default_session = visible_primary_id.or_else(|| {
        sessions
            .first()
            .and_then(|s| s.get("id"))
            .and_then(|v| v.as_str())
            .map(str::to_string)
    });
    json_ok(json!({
        "ok": true,
        "count": sessions.len(),
        "defaultSession": default_session,
        "tokenSessions": scope.sessions,
        "sessions": sessions
    }))
}

async fn handle_sessions_refresh(
    State(state): State<Arc<AppState>>,
    Extension(scope): Extension<TokenScope>,
) -> Response {
    if !scope.is_master {
        return error_response(
            403,
            "forbidden",
            "rule",
            "Session refresh requires the master daemon token",
            false,
        );
    }
    let report = state.bridges.refresh();
    json_ok(json!({
        "ok": true,
        "count": report.count,
        "refresh": report.to_json()
    }))
}

// ---------------------------------------------------------------------------
// Tool dispatch
// ---------------------------------------------------------------------------

fn arg_str(args: &Value, key: &str) -> Option<String> {
    args.get(key)
        .and_then(|v| v.as_str())
        .map(|s| s.to_string())
}
fn arg_i64(args: &Value, key: &str) -> Option<i64> {
    args.get(key).and_then(|v| match v {
        Value::Number(n) => n.as_i64().or_else(|| n.as_f64().map(|f| f as i64)),
        Value::String(s) => s.parse().ok(),
        _ => None,
    })
}
fn arg_f64(args: &Value, key: &str) -> Option<f64> {
    args.get(key).and_then(|v| match v {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => s.parse().ok(),
        _ => None,
    })
}
fn arg_bool(args: &Value, key: &str) -> Option<bool> {
    args.get(key).and_then(|v| match v {
        Value::Bool(b) => Some(*b),
        Value::String(s) => match s.to_ascii_lowercase().as_str() {
            "true" | "1" | "yes" => Some(true),
            "false" | "0" | "no" => Some(false),
            _ => None,
        },
        Value::Number(n) => n.as_i64().map(|x| x != 0),
        _ => None,
    })
}

/// Copy an optional argument (or one of its aliases) into an action body.
fn copy_arg(args: &Value, body: &mut Map<String, Value>, key: &str, aliases: &[&str]) {
    if let Some(v) = args.get(key) {
        if !v.is_null() {
            body.insert(key.to_string(), v.clone());
            return;
        }
    }
    for alias in aliases {
        if let Some(v) = args.get(*alias) {
            if !v.is_null() {
                body.insert(key.to_string(), v.clone());
                return;
            }
        }
    }
}
fn req_i64(args: &Value, key: &str) -> Result<i64, ToolError> {
    arg_i64(args, key)
        .ok_or_else(|| ToolError::input(format!("missing required integer argument: {key}")))
}
fn req_f64(args: &Value, key: &str) -> Result<f64, ToolError> {
    arg_f64(args, key)
        .ok_or_else(|| ToolError::input(format!("missing required numeric argument: {key}")))
}
fn req_str(args: &Value, key: &str) -> Result<String, ToolError> {
    arg_str(args, key)
        .ok_or_else(|| ToolError::input(format!("missing required string argument: {key}")))
}

async fn get_mod() -> Result<ModClient, ToolError> {
    if let Ok(client) = CURRENT_MOD.try_with(|c| c.clone()) {
        return Ok(client);
    }
    ModClient::from_env().map_err(ToolError::from)
}

fn state_summary(state: &Value) -> String {
    let in_game = state
        .get("inGame")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    if !in_game {
        return "No game running".to_string();
    }
    let map = state
        .pointer("/map/name")
        .and_then(|v| v.as_str())
        .unwrap_or("?");
    let wave = state.get("wave").and_then(|v| v.as_i64()).unwrap_or(0);
    let tick = state.get("tick").and_then(|v| v.as_i64()).unwrap_or(0);
    let paused = state
        .get("paused")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let team = state.get("team").and_then(|v| v.as_str()).unwrap_or("");
    let units = state
        .pointer("/counts/units")
        .and_then(|v| v.as_i64())
        .unwrap_or(0);
    let buildings = state
        .pointer("/counts/buildings")
        .and_then(|v| v.as_i64())
        .unwrap_or(0);
    let mut s = format!(
        "map={map} wave={wave} tick={tick} paused={paused} team={team} units={units} buildings={buildings}"
    );
    if let Some(a) = state.get("assistant") {
        if !a.is_null() {
            let ax = a.get("x").and_then(|v| v.as_f64()).unwrap_or(0.0);
            let ay = a.get("y").and_then(|v| v.as_f64()).unwrap_or(0.0);
            let id = a.get("id").and_then(|v| v.as_i64()).unwrap_or(0);
            s.push_str(&format!(" assistant=#{id}@({ax:.1},{ay:.1})"));
        }
    }
    if let Some(core) = state.get("core") {
        if !core.is_null() {
            let cx = core.get("x").and_then(|v| v.as_i64()).unwrap_or(0);
            let cy = core.get("y").and_then(|v| v.as_i64()).unwrap_or(0);
            s.push_str(&format!(" core=({cx},{cy})"));
        }
    }
    s
}

async fn dispatch(
    name: &str,
    args: &Value,
    hub: &Arc<events::EventHub>,
) -> Result<ToolResult, ToolError> {
    match name {
        "session.ping" => {
            let data = json!({
                "pong": true,
                "pid": std::process::id(),
                "version": MINDUCTOR_VERSION,
                "protocolVersion": PROTOCOL_VERSION
            });
            Ok(ToolResult::new(
                format!(
                    "pong from minductord {} (pid {})",
                    MINDUCTOR_VERSION,
                    std::process::id()
                ),
                data,
            ))
        }
        "game.get_state" => {
            let modc = get_mod().await?;
            let state = modc.state().await?;
            let text = format!("Game state: {}", state_summary(&state));
            Ok(ToolResult::new(text, state))
        }
        "game.pause" | "game.resume" | "game.start_wave" => {
            let modc = get_mod().await?;
            let kind = match name {
                "game.pause" => "pause",
                "game.resume" => "resume",
                _ => "start_wave",
            };
            let op = modc.action(&json!({"kind": kind})).await?;
            let status = op.get("status").and_then(|v| v.as_str()).unwrap_or("?");
            let op_id = op.get("opId").and_then(|v| v.as_str()).unwrap_or("?");
            Ok(ToolResult::new(
                format!("Action {kind} -> {status} ({op_id})"),
                op,
            ))
        }
        "world.get_tile" => {
            let x = req_i64(args, "x")?;
            let y = req_i64(args, "y")?;
            let modc = get_mod().await?;
            let tile = modc.tile(x as i32, y as i32).await?;
            let floor = tile.get("floor").and_then(|v| v.as_str()).unwrap_or("");
            let block = tile.get("block").and_then(|v| v.as_str()).unwrap_or("");
            let overlay = tile.get("overlay").and_then(|v| v.as_str()).unwrap_or("");
            let solid = tile.get("solid").and_then(|v| v.as_bool()).unwrap_or(false);
            Ok(ToolResult::new(
                format!(
                    "Tile ({x},{y}) floor={floor} overlay={overlay} block={block} solid={solid}"
                ),
                tile,
            ))
        }
        "world.query_area" => {
            let x = req_i64(args, "x")? as i32;
            let y = req_i64(args, "y")? as i32;
            let w = req_i64(args, "w")? as i32;
            let h = req_i64(args, "h")? as i32;
            let tiles = arg_bool(args, "tiles").unwrap_or(true);
            let buildings = arg_bool(args, "buildings").unwrap_or(true);
            let units = arg_bool(args, "units").unwrap_or(true);
            let modc = get_mod().await?;
            let area = modc.area(x, y, w, h, tiles, buildings, units).await?;
            let tc = area
                .get("tiles")
                .and_then(|v| v.as_array())
                .map(|a| a.len())
                .unwrap_or(0);
            let bc = area
                .get("buildings")
                .and_then(|v| v.as_array())
                .map(|a| a.len())
                .unwrap_or(0);
            let uc = area
                .get("units")
                .and_then(|v| v.as_array())
                .map(|a| a.len())
                .unwrap_or(0);
            Ok(ToolResult::new(
                format!("Area ({x},{y}) {w}x{h}: {tc} tiles, {bc} buildings, {uc} units"),
                area,
            ))
        }
        "entity.list_units" => {
            let team = arg_str(args, "team").unwrap_or_default();
            let limit = arg_i64(args, "limit").unwrap_or(100);
            let offset = arg_i64(args, "offset").unwrap_or(0);
            let modc = get_mod().await?;
            let data = modc.units(&team, limit, offset).await?;
            let total = data.get("total").and_then(|v| v.as_i64()).unwrap_or(0);
            let count = data.get("count").and_then(|v| v.as_i64()).unwrap_or(0);
            Ok(ToolResult::new(
                format!("Units: showing {count} of {total} (offset {offset})"),
                data,
            ))
        }
        "entity.get_unit" => {
            let id = req_i64(args, "id")?;
            let modc = get_mod().await?;
            let data = modc.unit(id).await?;
            let utype = data.get("type").and_then(|v| v.as_str()).unwrap_or("");
            let team = data.get("team").and_then(|v| v.as_str()).unwrap_or("");
            Ok(ToolResult::new(
                format!("Unit #{id} type={utype} team={team}"),
                data,
            ))
        }
        "entity.list_buildings" => {
            let team = arg_str(args, "team").unwrap_or_default();
            let limit = arg_i64(args, "limit").unwrap_or(100);
            let offset = arg_i64(args, "offset").unwrap_or(0);
            let modc = get_mod().await?;
            let data = modc.buildings(&team, limit, offset).await?;
            let total = data.get("total").and_then(|v| v.as_i64()).unwrap_or(0);
            let count = data.get("count").and_then(|v| v.as_i64()).unwrap_or(0);
            Ok(ToolResult::new(
                format!("Buildings: showing {count} of {total} (offset {offset})"),
                data,
            ))
        }
        "entity.get_building" => {
            let id = req_i64(args, "id")?;
            let modc = get_mod().await?;
            let data = modc.building(id).await?;
            let block = data.get("block").and_then(|v| v.as_str()).unwrap_or("");
            let team = data.get("team").and_then(|v| v.as_str()).unwrap_or("");
            Ok(ToolResult::new(
                format!("Building #{id} block={block} team={team}"),
                data,
            ))
        }
        "entity.get_config_schema" => {
            let building_id = arg_i64(args, "buildingId").or_else(|| arg_i64(args, "building_id"));
            let x = arg_i64(args, "x").map(|v| v as i32);
            let y = arg_i64(args, "y").map(|v| v as i32);
            let block = arg_str(args, "block");
            if building_id.is_none() && !(x.is_some() && y.is_some()) && block.is_none() {
                return Err(ToolError::input("provide buildingId, x/y or block"));
            }
            let modc = get_mod().await?;
            let data = modc
                .config_schema(building_id, x, y, block.as_deref())
                .await?;
            let block_name = data.get("block").and_then(|v| v.as_str()).unwrap_or("?");
            let types = data
                .get("acceptedTypes")
                .and_then(|v| v.as_array())
                .map(|a| {
                    a.iter()
                        .filter_map(|v| v.as_str())
                        .collect::<Vec<_>>()
                        .join(",")
                })
                .unwrap_or_default();
            Ok(ToolResult::new(
                format!("Config schema for {block_name}: accepts [{types}]"),
                data,
            ))
        }
        "content.list" => {
            let ctype = arg_str(args, "type").unwrap_or_else(|| "blocks".into());
            let query = arg_str(args, "query").unwrap_or_default();
            let limit = arg_i64(args, "limit").unwrap_or(50);
            let offset = arg_i64(args, "offset").unwrap_or(0);
            let modc = get_mod().await?;
            let data = modc.content_list(&ctype, &query, limit, offset).await?;
            let total = data.get("total").and_then(|v| v.as_i64()).unwrap_or(0);
            let count = data.get("count").and_then(|v| v.as_i64()).unwrap_or(0);
            Ok(ToolResult::new(
                format!("Content {ctype} query='{query}': showing {count} of {total}"),
                data,
            ))
        }
        "content.get" => {
            let ctype = req_str(args, "type")?;
            let cname = req_str(args, "name")?;
            let modc = get_mod().await?;
            let data = modc.content_get(&ctype, &cname).await?;
            let loc = data
                .get("localizedName")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            let kind = data.get("kind").and_then(|v| v.as_str()).unwrap_or("");
            Ok(ToolResult::new(
                format!("Content {kind} {cname} ({loc})"),
                data,
            ))
        }
        "action.move_to" => {
            let mut body = Map::new();
            body.insert("kind".into(), json!("move_to"));
            body.insert("x".into(), json!(req_f64(args, "x")?));
            body.insert("y".into(), json!(req_f64(args, "y")?));
            if let Some(v) = arg_f64(args, "tolerance") {
                body.insert("tolerance".into(), json!(v));
            }
            if let Some(v) =
                arg_i64(args, "timeoutTicks").or_else(|| arg_i64(args, "timeout_ticks"))
            {
                body.insert("timeoutTicks".into(), json!(v));
            }
            let modc = get_mod().await?;
            let op = modc.action(&Value::Object(body)).await?;
            let op_id = op.get("opId").and_then(|v| v.as_str()).unwrap_or("?");
            let status = op.get("status").and_then(|v| v.as_str()).unwrap_or("?");
            Ok(ToolResult::new(
                format!("move_to queued as {op_id} (status {status})"),
                op,
            ))
        }
        "action.build" => {
            let block = req_str(args, "block")?;
            let x = req_i64(args, "x")?;
            let y = req_i64(args, "y")?;
            let mut body = Map::new();
            body.insert("kind".into(), json!("build"));
            body.insert("block".into(), json!(block));
            body.insert("x".into(), json!(x));
            body.insert("y".into(), json!(y));
            if let Some(r) = arg_i64(args, "rotation") {
                body.insert("rotation".into(), json!(r));
            }
            if let Some(c) = args.get("config") {
                if !c.is_null() {
                    body.insert("config".into(), c.clone());
                }
            }
            if let Some(t) =
                arg_i64(args, "timeoutTicks").or_else(|| arg_i64(args, "timeout_ticks"))
            {
                body.insert("timeoutTicks".into(), json!(t));
            }
            let modc = get_mod().await?;
            let op = modc.action(&Value::Object(body)).await?;
            let op_id = op.get("opId").and_then(|v| v.as_str()).unwrap_or("?");
            Ok(ToolResult::new(
                format!("build {block} at ({x},{y}) queued as {op_id}"),
                op,
            ))
        }
        "action.build_batch" => {
            let mut body = Map::new();
            body.insert("kind".into(), json!("build_batch"));
            copy_arg(args, &mut body, "blocks", &[]);
            copy_arg(args, &mut body, "timeoutTicks", &["timeout_ticks"]);
            let op = get_mod().await?.action(&Value::Object(body)).await?;
            let op_id = op.get("opId").and_then(Value::as_str).unwrap_or("?");
            let count = op
                .pointer("/data/tileCount")
                .and_then(Value::as_u64)
                .unwrap_or(0);
            Ok(ToolResult::new(
                format!("Queued {count} blocks as {op_id}"),
                op,
            ))
        }
        "action.deconstruct" => {
            let x = req_i64(args, "x")?;
            let y = req_i64(args, "y")?;
            let mut body = Map::new();
            body.insert("kind".into(), json!("deconstruct"));
            body.insert("x".into(), json!(x));
            body.insert("y".into(), json!(y));
            if let Some(t) =
                arg_i64(args, "timeoutTicks").or_else(|| arg_i64(args, "timeout_ticks"))
            {
                body.insert("timeoutTicks".into(), json!(t));
            }
            let modc = get_mod().await?;
            let op = modc.action(&Value::Object(body)).await?;
            let op_id = op.get("opId").and_then(|v| v.as_str()).unwrap_or("?");
            Ok(ToolResult::new(
                format!("deconstruct ({x},{y}) queued as {op_id}"),
                op,
            ))
        }
        "action.mine" => {
            let x = req_i64(args, "x")?;
            let y = req_i64(args, "y")?;
            let mut body = Map::new();
            body.insert("kind".into(), json!("mine"));
            body.insert("x".into(), json!(x));
            body.insert("y".into(), json!(y));
            if let Some(v) = arg_i64(args, "untilAmount").or_else(|| arg_i64(args, "until_amount"))
            {
                body.insert("untilAmount".into(), json!(v));
            }
            if let Some(t) =
                arg_i64(args, "timeoutTicks").or_else(|| arg_i64(args, "timeout_ticks"))
            {
                body.insert("timeoutTicks".into(), json!(t));
            }
            let modc = get_mod().await?;
            let op = modc.action(&Value::Object(body)).await?;
            let op_id = op.get("opId").and_then(|v| v.as_str()).unwrap_or("?");
            Ok(ToolResult::new(
                format!("mine ({x},{y}) queued as {op_id}"),
                op,
            ))
        }
        "action.stop" => {
            let modc = get_mod().await?;
            let op = modc.action(&json!({"kind": "stop"})).await?;
            let op_id = op.get("opId").and_then(|v| v.as_str()).unwrap_or("?");
            Ok(ToolResult::new(format!("stop executed as {op_id}"), op))
        }
        "action.get" => {
            let op_id = arg_str(args, "opId")
                .or_else(|| arg_str(args, "op_id"))
                .ok_or_else(|| ToolError::input("missing required argument: opId"))?;
            let modc = get_mod().await?;
            let op = modc.action_get(&op_id).await?;
            let status = op.get("status").and_then(|v| v.as_str()).unwrap_or("?");
            let kind = op.get("kind").and_then(|v| v.as_str()).unwrap_or("?");
            let progress = op.get("progress").and_then(|v| v.as_f64()).unwrap_or(0.0);
            Ok(ToolResult::new(
                format!("Operation {op_id} kind={kind} status={status} progress={progress:.2}"),
                op,
            ))
        }
        "action.cancel" => {
            let op_id = arg_str(args, "opId")
                .or_else(|| arg_str(args, "op_id"))
                .ok_or_else(|| ToolError::input("missing required argument: opId"))?;
            let modc = get_mod().await?;
            let op = modc.action_cancel(&op_id).await?;
            let status = op.get("status").and_then(|v| v.as_str()).unwrap_or("?");
            Ok(ToolResult::new(
                format!("Operation {op_id} -> {status}"),
                op,
            ))
        }
        "action.list" => {
            let modc = get_mod().await?;
            let data = modc.actions().await?;
            let count = data.get("count").and_then(|v| v.as_i64()).unwrap_or(0);
            Ok(ToolResult::new(
                format!("{count} operations recorded"),
                data,
            ))
        }
        "events.watch" => {
            let since = arg_i64(args, "since").unwrap_or(-1);
            let types = match args.get("types") {
                Some(Value::String(s)) => s.clone(),
                Some(Value::Array(a)) => a
                    .iter()
                    .filter_map(|v| v.as_str())
                    .collect::<Vec<_>>()
                    .join(","),
                _ => String::new(),
            };
            let timeout_ms = arg_i64(args, "timeoutMs")
                .or_else(|| arg_i64(args, "timeout_ms"))
                .unwrap_or(1000);
            let max = arg_i64(args, "max").unwrap_or(100);
            let data = hub.batch(since, &types, timeout_ms, max).await;
            let count = data.get("count").and_then(|v| v.as_i64()).unwrap_or(0);
            let latest = data.get("latestSeq").and_then(|v| v.as_i64()).unwrap_or(0);
            let gap = data.get("gap").and_then(|v| v.as_bool()).unwrap_or(false);
            Ok(ToolResult::new(
                format!("Events: {count} returned, latestSeq={latest}, gap={gap}"),
                data,
            ))
        }
        "action.respawn" => {
            let mut body = Map::new();
            body.insert("kind".into(), json!("respawn"));
            copy_arg(args, &mut body, "coreId", &["core_id"]);
            let modc = get_mod().await?;
            let op = modc.action(&Value::Object(body)).await?;
            let op_id = op.get("opId").and_then(|v| v.as_str()).unwrap_or("?");
            let status = op.get("status").and_then(|v| v.as_str()).unwrap_or("?");
            Ok(ToolResult::new(
                format!("respawn queued as {op_id} (status {status})"),
                op,
            ))
        }
        "action.configure" => {
            let config = args
                .get("config")
                .cloned()
                .ok_or_else(|| ToolError::input("missing required argument: config"))?;
            let mut body = Map::new();
            body.insert("kind".into(), json!("configure"));
            copy_arg(args, &mut body, "buildingId", &["building_id"]);
            copy_arg(args, &mut body, "x", &[]);
            copy_arg(args, &mut body, "y", &[]);
            body.insert("config".into(), config);
            let modc = get_mod().await?;
            let op = modc.action(&Value::Object(body)).await?;
            let op_id = op.get("opId").and_then(|v| v.as_str()).unwrap_or("?");
            let block = op
                .pointer("/data/block")
                .and_then(|v| v.as_str())
                .unwrap_or("?");
            let cfg = op
                .pointer("/data/config")
                .and_then(|v| v.as_str())
                .unwrap_or("?");
            Ok(ToolResult::new(
                format!("configured {block} -> {cfg} ({op_id})"),
                op,
            ))
        }
        "action.withdraw" => {
            let item = req_str(args, "item")?;
            let mut body = Map::new();
            body.insert("kind".into(), json!("withdraw"));
            body.insert("item".into(), json!(item));
            copy_arg(args, &mut body, "amount", &[]);
            copy_arg(args, &mut body, "buildingId", &["building_id"]);
            copy_arg(args, &mut body, "x", &[]);
            copy_arg(args, &mut body, "y", &[]);
            let modc = get_mod().await?;
            let op = modc.action(&Value::Object(body)).await?;
            let op_id = op.get("opId").and_then(|v| v.as_str()).unwrap_or("?");
            let amount = op
                .pointer("/data/amount")
                .and_then(|v| v.as_i64())
                .unwrap_or(0);
            Ok(ToolResult::new(
                format!("withdrew {amount} {item} ({op_id})"),
                op,
            ))
        }
        "action.deposit" => {
            let mut body = Map::new();
            body.insert("kind".into(), json!("deposit"));
            copy_arg(args, &mut body, "amount", &[]);
            copy_arg(args, &mut body, "buildingId", &["building_id"]);
            copy_arg(args, &mut body, "x", &[]);
            copy_arg(args, &mut body, "y", &[]);
            let modc = get_mod().await?;
            let op = modc.action(&Value::Object(body)).await?;
            let op_id = op.get("opId").and_then(|v| v.as_str()).unwrap_or("?");
            let item = op
                .pointer("/data/item")
                .and_then(|v| v.as_str())
                .unwrap_or("?");
            let amount = op
                .pointer("/data/amount")
                .and_then(|v| v.as_i64())
                .unwrap_or(0);
            Ok(ToolResult::new(
                format!("deposited {amount} {item} ({op_id})"),
                op,
            ))
        }
        "action.repair" => {
            let mut body = Map::new();
            body.insert("kind".into(), json!("repair"));
            copy_arg(args, &mut body, "buildingId", &["building_id"]);
            copy_arg(args, &mut body, "x", &[]);
            copy_arg(args, &mut body, "y", &[]);
            copy_arg(args, &mut body, "timeoutTicks", &["timeout_ticks"]);
            if body.get("buildingId").is_none()
                && !(body.get("x").is_some() && body.get("y").is_some())
            {
                return Err(ToolError::input("provide buildingId or both x and y"));
            }
            let modc = get_mod().await?;
            let op = modc.action(&Value::Object(body)).await?;
            let op_id = op.get("opId").and_then(|v| v.as_str()).unwrap_or("?");
            let status = op.get("status").and_then(|v| v.as_str()).unwrap_or("?");
            Ok(ToolResult::new(
                format!("repair queued as {op_id} (status {status})"),
                op,
            ))
        }
        "action.repair_area" => {
            let x = req_i64(args, "x")?;
            let y = req_i64(args, "y")?;
            let w = req_i64(args, "w")?;
            let h = req_i64(args, "h")?;
            let mut body = Map::new();
            body.insert("kind".into(), json!("repair_area"));
            body.insert("x".into(), json!(x));
            body.insert("y".into(), json!(y));
            body.insert("w".into(), json!(w));
            body.insert("h".into(), json!(h));
            if let Some(v) =
                arg_bool(args, "allowPartial").or_else(|| arg_bool(args, "allow_partial"))
            {
                body.insert("allowPartial".into(), json!(v));
            }
            if let Some(t) =
                arg_i64(args, "timeoutTicks").or_else(|| arg_i64(args, "timeout_ticks"))
            {
                body.insert("timeoutTicks".into(), json!(t));
            }
            let modc = get_mod().await?;
            let op = modc.action(&Value::Object(body)).await?;
            let op_id = op.get("opId").and_then(|v| v.as_str()).unwrap_or("?");
            let count = op
                .pointer("/data/count")
                .and_then(|v| v.as_i64())
                .unwrap_or(0);
            let skipped = op
                .pointer("/data/skippedCount")
                .and_then(|v| v.as_i64())
                .unwrap_or(0);
            Ok(ToolResult::new(
                format!("repair_area ({count} targets, {skipped} skipped) -> {op_id}"),
                op,
            ))
        }
        "action.research" => {
            let name = arg_str(args, "name")
                .or_else(|| arg_str(args, "content"))
                .ok_or_else(|| ToolError::input("missing required argument: name"))?;
            let modc = get_mod().await?;
            let op = modc
                .action(&json!({"kind": "research", "name": name}))
                .await?;
            let status = op.get("status").and_then(|v| v.as_str()).unwrap_or("?");
            let waived = op
                .pointer("/data/costWaived")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let already = op
                .pointer("/data/alreadyResearched")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            Ok(ToolResult::new(
                format!("research {name} -> {status} (costWaived={waived}, alreadyResearched={already})"),
                op,
            ))
        }
        "action.set_factory_plan" => {
            let mut body = Map::new();
            body.insert("kind".into(), json!("set_factory_plan"));
            copy_arg(args, &mut body, "buildingId", &["building_id"]);
            copy_arg(args, &mut body, "x", &[]);
            copy_arg(args, &mut body, "y", &[]);
            copy_arg(args, &mut body, "plan", &[]);
            copy_arg(args, &mut body, "tier", &[]);
            copy_arg(args, &mut body, "unit", &[]);
            if body.get("buildingId").is_none()
                && !(body.get("x").is_some() && body.get("y").is_some())
            {
                return Err(ToolError::input("provide buildingId or both x and y"));
            }
            if body.get("plan").is_none()
                && body.get("tier").is_none()
                && body.get("unit").is_none()
            {
                return Err(ToolError::input("provide plan, tier or unit"));
            }
            let modc = get_mod().await?;
            let op = modc.action(&Value::Object(body)).await?;
            let op_id = op.get("opId").and_then(|v| v.as_str()).unwrap_or("?");
            let selected = op
                .pointer("/data/unit")
                .and_then(|v| v.as_str())
                .unwrap_or("?");
            Ok(ToolResult::new(
                format!("factory plan -> {selected} ({op_id})"),
                op,
            ))
        }
        "action.possess" => {
            let unit_id = arg_i64(args, "unitId")
                .or_else(|| arg_i64(args, "unit_id"))
                .ok_or_else(|| ToolError::input("missing required argument: unitId"))?;
            let modc = get_mod().await?;
            let op = modc
                .action(&json!({"kind": "possess", "unitId": unit_id}))
                .await?;
            let op_id = op.get("opId").and_then(|v| v.as_str()).unwrap_or("?");
            let status = op.get("status").and_then(|v| v.as_str()).unwrap_or("?");
            let utype = op
                .pointer("/data/type")
                .and_then(|v| v.as_str())
                .unwrap_or("?");
            Ok(ToolResult::new(
                format!("possess {utype} #{unit_id} -> {status} ({op_id})"),
                op,
            ))
        }
        "action.clear_factory_queue" => {
            let mut body = Map::new();
            body.insert("kind".into(), json!("clear_factory_queue"));
            copy_arg(args, &mut body, "buildingId", &["building_id"]);
            copy_arg(args, &mut body, "x", &[]);
            copy_arg(args, &mut body, "y", &[]);
            if body.get("buildingId").is_none()
                && !(body.get("x").is_some() && body.get("y").is_some())
            {
                return Err(ToolError::input("provide buildingId or both x and y"));
            }
            let modc = get_mod().await?;
            let op = modc.action(&Value::Object(body)).await?;
            let op_id = op.get("opId").and_then(|v| v.as_str()).unwrap_or("?");
            let before = op
                .pointer("/data/before/unit")
                .and_then(|v| v.as_str())
                .filter(|s| !s.is_empty());
            let text = match before {
                Some(unit) => format!("cleared factory queue (previous plan: {unit}, {op_id})"),
                None => format!("cleared factory queue ({op_id})"),
            };
            Ok(ToolResult::new(text, op))
        }
        "action.release" => {
            let modc = get_mod().await?;
            let op = modc.action(&json!({"kind": "release"})).await?;
            let status = op.get("status").and_then(|v| v.as_str()).unwrap_or("?");
            let assistant_id = op
                .pointer("/data/assistantId")
                .and_then(|v| v.as_i64())
                .unwrap_or(-1);
            Ok(ToolResult::new(
                format!("release -> {status} (assistant #{assistant_id})"),
                op,
            ))
        }
        "action.pickup_payload" => {
            let mut body = Map::new();
            body.insert("kind".into(), json!("pickup_payload"));
            copy_arg(args, &mut body, "unitId", &["unit_id"]);
            copy_arg(args, &mut body, "buildingId", &["building_id"]);
            copy_arg(args, &mut body, "x", &[]);
            copy_arg(args, &mut body, "y", &[]);
            copy_arg(args, &mut body, "timeoutTicks", &["timeout_ticks"]);
            let has_unit = body.get("unitId").is_some();
            let has_building = body.get("buildingId").is_some()
                || (body.get("x").is_some() && body.get("y").is_some());
            if !has_unit && !has_building {
                return Err(ToolError::input(
                    "provide unitId, buildingId or both x and y",
                ));
            }
            let modc = get_mod().await?;
            let op = modc.action(&Value::Object(body)).await?;
            let op_id = op.get("opId").and_then(|v| v.as_str()).unwrap_or("?");
            let status = op.get("status").and_then(|v| v.as_str()).unwrap_or("?");
            let target = op
                .pointer("/data/target")
                .and_then(|v| v.as_str())
                .unwrap_or("payload");
            Ok(ToolResult::new(
                format!("pickup_payload ({target}) queued as {op_id} (status {status})"),
                op,
            ))
        }
        "action.deconstruct_area" => {
            let x = req_i64(args, "x")?;
            let y = req_i64(args, "y")?;
            let w = req_i64(args, "w")?;
            let h = req_i64(args, "h")?;
            let mut body = Map::new();
            body.insert("kind".into(), json!("deconstruct_area"));
            body.insert("x".into(), json!(x));
            body.insert("y".into(), json!(y));
            body.insert("w".into(), json!(w));
            body.insert("h".into(), json!(h));
            if let Some(v) =
                arg_bool(args, "allowPartial").or_else(|| arg_bool(args, "allow_partial"))
            {
                body.insert("allowPartial".into(), json!(v));
            }
            if let Some(t) =
                arg_i64(args, "timeoutTicks").or_else(|| arg_i64(args, "timeout_ticks"))
            {
                body.insert("timeoutTicks".into(), json!(t));
            }
            let modc = get_mod().await?;
            let op = modc.action(&Value::Object(body)).await?;
            let op_id = op.get("opId").and_then(|v| v.as_str()).unwrap_or("?");
            let count = op
                .pointer("/data/count")
                .and_then(|v| v.as_i64())
                .unwrap_or(0);
            let skipped = op
                .pointer("/data/skippedCount")
                .and_then(|v| v.as_i64())
                .unwrap_or(0);
            Ok(ToolResult::new(
                format!("deconstruct_area ({count} targets, {skipped} skipped) -> {op_id}"),
                op,
            ))
        }
        "action.drop_payload" => {
            let mut body = Map::new();
            body.insert("kind".into(), json!("drop_payload"));
            copy_arg(args, &mut body, "x", &[]);
            copy_arg(args, &mut body, "y", &[]);
            copy_arg(args, &mut body, "rotation", &[]);
            copy_arg(args, &mut body, "timeoutTicks", &["timeout_ticks"]);
            let modc = get_mod().await?;
            let op = modc.action(&Value::Object(body)).await?;
            let op_id = op.get("opId").and_then(|v| v.as_str()).unwrap_or("?");
            let status = op.get("status").and_then(|v| v.as_str()).unwrap_or("?");
            let target = op
                .pointer("/data/target")
                .and_then(|v| v.as_str())
                .unwrap_or("payload");
            Ok(ToolResult::new(
                format!("drop_payload ({target}) queued as {op_id} (status {status})"),
                op,
            ))
        }
        "military.attack" => {
            let mut body = Map::new();
            body.insert("kind".into(), json!("attack"));
            copy_arg(args, &mut body, "unitId", &["unit_id"]);
            copy_arg(args, &mut body, "buildingId", &["building_id"]);
            copy_arg(args, &mut body, "x", &[]);
            copy_arg(args, &mut body, "y", &[]);
            copy_arg(args, &mut body, "timeoutTicks", &["timeout_ticks"]);
            let has_unit = body.get("unitId").is_some();
            let has_building = body.get("buildingId").is_some();
            let has_xy = body.get("x").is_some() && body.get("y").is_some();
            if !has_unit && !has_building && !has_xy {
                return Err(ToolError::input(
                    "provide unitId, buildingId, or both x and y",
                ));
            }
            let modc = get_mod().await?;
            let op = modc.action(&Value::Object(body)).await?;
            let op_id = op.get("opId").and_then(|v| v.as_str()).unwrap_or("?");
            let status = op.get("status").and_then(|v| v.as_str()).unwrap_or("?");
            Ok(ToolResult::new(
                format!("attack queued as {op_id} (status {status})"),
                op,
            ))
        }
        "military.follow" => {
            let unit_id = arg_i64(args, "unitId")
                .or_else(|| arg_i64(args, "unit_id"))
                .ok_or_else(|| ToolError::input("missing required argument: unitId"))?;
            let mut body = Map::new();
            body.insert("kind".into(), json!("follow"));
            body.insert("unitId".into(), json!(unit_id));
            copy_arg(args, &mut body, "distance", &[]);
            copy_arg(args, &mut body, "timeoutTicks", &["timeout_ticks"]);
            let modc = get_mod().await?;
            let op = modc.action(&Value::Object(body)).await?;
            let op_id = op.get("opId").and_then(|v| v.as_str()).unwrap_or("?");
            let status = op.get("status").and_then(|v| v.as_str()).unwrap_or("?");
            Ok(ToolResult::new(
                format!("follow #{unit_id} queued as {op_id} (status {status})"),
                op,
            ))
        }
        "military.command_units" => {
            let command = req_str(args, "command")?;
            let mut body = Map::new();
            body.insert("kind".into(), json!("command_units"));
            body.insert("command".into(), json!(command));
            copy_arg(args, &mut body, "x", &[]);
            copy_arg(args, &mut body, "y", &[]);
            copy_arg(args, &mut body, "unitIds", &["unit_ids"]);
            copy_arg(args, &mut body, "team", &[]);
            let modc = get_mod().await?;
            let op = modc.action(&Value::Object(body)).await?;
            let op_id = op.get("opId").and_then(|v| v.as_str()).unwrap_or("?");
            let count = op
                .pointer("/data/count")
                .and_then(|v| v.as_i64())
                .unwrap_or(0);
            Ok(ToolResult::new(
                format!("command {command} -> {count} unit(s) ({op_id})"),
                op,
            ))
        }
        "military.set_stance" => {
            let stance = req_str(args, "stance")?;
            let mut body = Map::new();
            body.insert("kind".into(), json!("set_stance"));
            body.insert("stance".into(), json!(stance));
            copy_arg(args, &mut body, "unitIds", &["unit_ids"]);
            copy_arg(args, &mut body, "team", &[]);
            let modc = get_mod().await?;
            let op = modc.action(&Value::Object(body)).await?;
            let op_id = op.get("opId").and_then(|v| v.as_str()).unwrap_or("?");
            let count = op
                .pointer("/data/count")
                .and_then(|v| v.as_i64())
                .unwrap_or(0);
            Ok(ToolResult::new(
                format!("stance {stance} -> {count} unit(s) ({op_id})"),
                op,
            ))
        }
        "logic.list_processors" => {
            let modc = get_mod().await?;
            let data = modc.logic_processors().await?;
            let count = data.get("count").and_then(|v| v.as_i64()).unwrap_or(0);
            let total = data.get("total").and_then(|v| v.as_i64()).unwrap_or(0);
            Ok(ToolResult::new(
                format!("Logic processors: {count} of {total}"),
                data,
            ))
        }
        "logic.get_processor" => {
            let id = req_i64(args, "id")?;
            let modc = get_mod().await?;
            let data = modc.logic_processor(id).await?;
            let code_len = data.get("codeLength").and_then(|v| v.as_i64()).unwrap_or(0);
            let instructions = data
                .get("instructions")
                .and_then(|v| v.as_i64())
                .unwrap_or(0);
            let links = data.get("links").and_then(|v| v.as_i64()).unwrap_or(0);
            Ok(ToolResult::new(
                format!("Processor #{id}: codeLength={code_len} instructions={instructions} links={links}"),
                data,
            ))
        }
        "logic.set_code" => {
            let id = req_i64(args, "id")?;
            let code = req_str(args, "code")?;
            let modc = get_mod().await?;
            let data = modc.logic_set_code(id, &code).await?;
            let instructions = data
                .get("instructions")
                .and_then(|v| v.as_i64())
                .unwrap_or(0);
            Ok(ToolResult::new(
                format!("Loaded mlog into processor #{id}: {instructions} instructions"),
                data,
            ))
        }
        "logic.get_links" => {
            let id = req_i64(args, "id")?;
            let modc = get_mod().await?;
            let data = modc.logic_links(id).await?;
            let count = data
                .get("links")
                .and_then(|v| v.as_array())
                .map(|a| a.len())
                .unwrap_or(0);
            Ok(ToolResult::new(
                format!("Processor #{id}: {count} link(s)"),
                data,
            ))
        }
        "logic.set_links" => {
            let id = req_i64(args, "id")?;
            let links = args
                .get("links")
                .cloned()
                .ok_or_else(|| ToolError::input("missing required argument: links"))?;
            if !links.is_array() {
                return Err(ToolError::input("links must be an array of {x,y,name?}"));
            }
            let modc = get_mod().await?;
            let data = modc.logic_set_links(id, &links).await?;
            let count = data
                .get("links")
                .and_then(|v| v.as_array())
                .map(|a| a.len())
                .unwrap_or(0);
            Ok(ToolResult::new(
                format!("Processor #{id}: links updated ({count})"),
                data,
            ))
        }
        "logic.validate_mlog" => {
            let code = req_str(args, "code")?;
            let privileged = arg_bool(args, "privileged").unwrap_or(false);
            let modc = get_mod().await?;
            let data = modc.logic_validate(&code, privileged).await?;
            let valid = data.get("valid").and_then(|v| v.as_bool()).unwrap_or(false);
            if valid {
                let instructions = data
                    .get("instructions")
                    .and_then(|v| v.as_i64())
                    .unwrap_or(0);
                Ok(ToolResult::new(
                    format!("mlog valid: {instructions} instructions"),
                    data,
                ))
            } else {
                let error = data
                    .get("error")
                    .and_then(|v| v.as_str())
                    .unwrap_or("invalid mlog");
                Ok(ToolResult::new(format!("mlog invalid: {error}"), data))
            }
        }
        "debug.give" => {
            let item = req_str(args, "item")?;
            let mut body = Map::new();
            body.insert("kind".into(), json!("give"));
            body.insert("item".into(), json!(item));
            copy_arg(args, &mut body, "amount", &[]);
            let modc = get_mod().await?;
            let op = modc.action(&Value::Object(body)).await?;
            let op_id = op.get("opId").and_then(|v| v.as_str()).unwrap_or("?");
            let total = op
                .pointer("/data/total")
                .and_then(|v| v.as_i64())
                .unwrap_or(0);
            Ok(ToolResult::new(
                format!("gave {item} (core total {total}, {op_id})"),
                op,
            ))
        }
        "debug.spawn_unit" => {
            let mut body = Map::new();
            body.insert("kind".into(), json!("spawn_unit"));
            copy_arg(args, &mut body, "type", &[]);
            copy_arg(args, &mut body, "team", &[]);
            copy_arg(args, &mut body, "x", &[]);
            copy_arg(args, &mut body, "y", &[]);
            copy_arg(args, &mut body, "count", &[]);
            let modc = get_mod().await?;
            let op = modc.action(&Value::Object(body)).await?;
            let op_id = op.get("opId").and_then(|v| v.as_str()).unwrap_or("?");
            let count = op
                .pointer("/data/count")
                .and_then(|v| v.as_i64())
                .unwrap_or(0);
            let utype = op
                .pointer("/data/type")
                .and_then(|v| v.as_str())
                .unwrap_or("?");
            Ok(ToolResult::new(
                format!("spawned {count} {utype} ({op_id})"),
                op,
            ))
        }
        "debug.damage_building" => {
            let mut body = Map::new();
            body.insert("kind".into(), json!("damage_building"));
            copy_arg(args, &mut body, "buildingId", &["building_id"]);
            copy_arg(args, &mut body, "x", &[]);
            copy_arg(args, &mut body, "y", &[]);
            copy_arg(args, &mut body, "amount", &["damage"]);
            if body.get("buildingId").is_none()
                && !(body.get("x").is_some() && body.get("y").is_some())
            {
                return Err(ToolError::input("provide buildingId or both x and y"));
            }
            let modc = get_mod().await?;
            let op = modc.action(&Value::Object(body)).await?;
            let op_id = op.get("opId").and_then(|v| v.as_str()).unwrap_or("?");
            let health = op
                .pointer("/data/health")
                .and_then(|v| v.as_f64())
                .unwrap_or(0.0);
            Ok(ToolResult::new(
                format!("damaged building -> health {health:.1} ({op_id})"),
                op,
            ))
        }
        "debug.set_health" => {
            let health = req_f64(args, "health")?;
            let mut body = Map::new();
            body.insert("kind".into(), json!("set_health"));
            body.insert("health".into(), json!(health));
            copy_arg(args, &mut body, "buildingId", &["building_id"]);
            copy_arg(args, &mut body, "x", &[]);
            copy_arg(args, &mut body, "y", &[]);
            if body.get("buildingId").is_none()
                && !(body.get("x").is_some() && body.get("y").is_some())
            {
                return Err(ToolError::input("provide buildingId or both x and y"));
            }
            let modc = get_mod().await?;
            let op = modc.action(&Value::Object(body)).await?;
            let op_id = op.get("opId").and_then(|v| v.as_str()).unwrap_or("?");
            let now = op
                .pointer("/data/health")
                .and_then(|v| v.as_f64())
                .unwrap_or(0.0);
            Ok(ToolResult::new(
                format!("set building health -> {now:.1} ({op_id})"),
                op,
            ))
        }
        "game.get_waves" => {
            let modc = get_mod().await?;
            let data = modc.waves().await?;
            let wave = data.get("wave").and_then(|v| v.as_i64()).unwrap_or(0);
            let spawns = data
                .get("spawns")
                .and_then(|v| v.as_array())
                .map(|a| a.len())
                .unwrap_or(0);
            Ok(ToolResult::new(
                format!("Wave {wave}, {spawns} spawn groups"),
                data,
            ))
        }
        "game.get_rules" => {
            let modc = get_mod().await?;
            let data = modc.rules().await?;
            let mode = data.get("mode").and_then(|v| v.as_str()).unwrap_or("?");
            let infinite = data
                .get("infiniteResources")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            Ok(ToolResult::new(
                format!("Rules: mode={mode} infiniteResources={infinite}"),
                data,
            ))
        }
        "game.set_rules" => {
            let mut body = Map::new();
            if let Some(obj) = args.as_object() {
                for (k, v) in obj {
                    if k == "kind" || v.is_null() {
                        continue;
                    }
                    body.insert(k.clone(), v.clone());
                }
            }
            if body.is_empty() {
                return Err(ToolError::input("provide at least one writable rule field"));
            }
            body.insert("kind".into(), json!("set_rules"));
            let modc = get_mod().await?;
            let op = modc.action(&Value::Object(body)).await?;
            let rules = op
                .pointer("/data/rules")
                .cloned()
                .ok_or_else(|| ToolError::internal("set_rules response missing rules snapshot"))?;
            let changed = op
                .pointer("/data/changed")
                .cloned()
                .unwrap_or_else(|| json!({}));
            Ok(ToolResult::new(
                format!(
                    "Rules updated: {}",
                    serde_json::to_string(&changed).unwrap_or_default()
                ),
                rules,
            ))
        }
        "content.tech_tree" => {
            let query = arg_str(args, "query").unwrap_or_default();
            let limit = arg_i64(args, "limit").unwrap_or(100);
            let offset = arg_i64(args, "offset").unwrap_or(0);
            let modc = get_mod().await?;
            let data = modc.tech_tree(&query, limit, offset).await?;
            let total = data.get("total").and_then(|v| v.as_i64()).unwrap_or(0);
            let count = data.get("count").and_then(|v| v.as_i64()).unwrap_or(0);
            Ok(ToolResult::new(
                format!("Tech tree query '{query}': showing {count} of {total}"),
                data,
            ))
        }
        "schematic.info" => {
            let base64 = req_str(args, "base64")?;
            let include_tiles = arg_bool(args, "includeTiles")
                .or_else(|| arg_bool(args, "include_tiles"))
                .unwrap_or(false);
            let modc = get_mod().await?;
            let data = modc.schematic_info(&base64, include_tiles).await?;
            let name = data.get("name").and_then(|v| v.as_str()).unwrap_or("");
            let w = data.get("width").and_then(|v| v.as_i64()).unwrap_or(0);
            let h = data.get("height").and_then(|v| v.as_i64()).unwrap_or(0);
            let count = data.get("tileCount").and_then(|v| v.as_i64()).unwrap_or(0);
            Ok(ToolResult::new(
                format!("Schematic '{name}' {w}x{h}, {count} tiles"),
                data,
            ))
        }
        "schematic.rotate" => {
            let base64 = req_str(args, "base64")?;
            let rotation = req_i64(args, "rotation")?;
            let modc = get_mod().await?;
            let data = modc.schematic_rotate(&base64, rotation).await?;
            let w = data.get("width").and_then(|v| v.as_i64()).unwrap_or(0);
            let h = data.get("height").and_then(|v| v.as_i64()).unwrap_or(0);
            let count = data.get("tileCount").and_then(|v| v.as_i64()).unwrap_or(0);
            Ok(ToolResult::new(
                format!("Rotated schematic by {rotation} quarter-turn(s): {w}x{h}, {count} tiles"),
                data,
            ))
        }
        "schematic.diff" => {
            let a = req_str(args, "a")?;
            let b = req_str(args, "b")?;
            let modc = get_mod().await?;
            let info_a = modc.schematic_info(&a, true).await?;
            let info_b = modc.schematic_info(&b, true).await?;
            let diff = diff_schematics(&info_a, &info_b)?;
            let same = diff.get("same").and_then(|v| v.as_bool()).unwrap_or(false);
            let changed = diff
                .pointer("/counts/changed")
                .and_then(|v| v.as_i64())
                .unwrap_or(0);
            let added = diff
                .pointer("/counts/added")
                .and_then(|v| v.as_i64())
                .unwrap_or(0);
            let missing = diff
                .pointer("/counts/missing")
                .and_then(|v| v.as_i64())
                .unwrap_or(0);
            Ok(ToolResult::new(
                if same {
                    "Schematics are identical".to_string()
                } else {
                    format!(
                        "Schematic diff: +{added} added, -{missing} missing, ~{changed} changed"
                    )
                },
                diff,
            ))
        }
        "schematic.create" => {
            let data = get_mod().await?.schematic_create(args).await?;
            let count = data.get("tileCount").and_then(Value::as_u64).unwrap_or(0);
            Ok(ToolResult::new(
                format!("Created schematic with {count} blocks"),
                data,
            ))
        }
        "schematic.export" => {
            let x = req_i64(args, "x")?;
            let y = req_i64(args, "y")?;
            let w = req_i64(args, "w")?;
            let h = req_i64(args, "h")?;
            let name = arg_str(args, "name").unwrap_or_default();
            let description = arg_str(args, "description").unwrap_or_default();
            let modc = get_mod().await?;
            let data = modc
                .schematic_export(x as i32, y as i32, w as i32, h as i32, &name, &description)
                .await?;
            let count = data.get("tileCount").and_then(|v| v.as_i64()).unwrap_or(0);
            let b64 = data.get("base64").and_then(|v| v.as_str()).unwrap_or("");
            Ok(ToolResult::new(
                format!(
                    "Exported schematic: {count} tiles, base64 {} chars",
                    b64.len()
                ),
                data,
            ))
        }
        "schematic.place" => {
            let base64 = req_str(args, "base64")?;
            let x = req_i64(args, "x")?;
            let y = req_i64(args, "y")?;
            let mut body = Map::new();
            body.insert("kind".into(), json!("schematic_place"));
            body.insert("base64".into(), json!(base64));
            body.insert("x".into(), json!(x));
            body.insert("y".into(), json!(y));
            copy_arg(args, &mut body, "rotation", &[]);
            copy_arg(args, &mut body, "instant", &[]);
            copy_arg(args, &mut body, "timeoutTicks", &["timeout_ticks"]);
            let modc = get_mod().await?;
            let op = modc.action(&Value::Object(body)).await?;
            let op_id = op.get("opId").and_then(|v| v.as_str()).unwrap_or("?");
            let status = op.get("status").and_then(|v| v.as_str()).unwrap_or("?");
            let count = op
                .pointer("/data/tileCount")
                .and_then(|v| v.as_i64())
                .unwrap_or(0);
            Ok(ToolResult::new(
                format!("schematic.place ({count} tiles) queued as {op_id} (status {status})"),
                op,
            ))
        }
        "logic.list_memories" => {
            let modc = get_mod().await?;
            let data = modc.logic_memories().await?;
            let count = data.get("count").and_then(|v| v.as_i64()).unwrap_or(0);
            let total = data.get("total").and_then(|v| v.as_i64()).unwrap_or(0);
            Ok(ToolResult::new(
                format!("Memory buildings: {count} of {total}"),
                data,
            ))
        }
        "logic.read_memory" => {
            let id = req_i64(args, "id")?;
            let modc = get_mod().await?;
            let data = modc.logic_memory(id).await?;
            let capacity = data.get("capacity").and_then(|v| v.as_i64()).unwrap_or(0);
            let numbers = data.get("numbers").and_then(|v| v.as_array());
            let nonzero = numbers
                .map(|arr| {
                    arr.iter()
                        .filter(|v| v.as_f64().map(|f| f != 0.0).unwrap_or(false))
                        .count()
                })
                .unwrap_or(0);
            Ok(ToolResult::new(
                format!("Memory #{id}: capacity={capacity}, {nonzero} non-zero index(es)"),
                data,
            ))
        }
        "logic.write_memory" => {
            let id = req_i64(args, "id")?;
            let index = req_i64(args, "index")?;
            let value = req_f64(args, "value")?;
            let modc = get_mod().await?;
            let data = modc.logic_write_memory(id, index, value).await?;
            Ok(ToolResult::new(
                format!("Memory #{id}[{index}] = {value}"),
                data,
            ))
        }
        "view.render_map" => render_map(args).await,
        "view.get_frame" => get_frame(args).await,
        other => Err(ToolError::not_found(format!("No such tool: {other}"))),
    }
}

fn schematic_tile_snapshot(tile: &Value) -> Value {
    let mut snap = Map::new();
    snap.insert("x".into(), tile.get("x").cloned().unwrap_or(json!(0)));
    snap.insert("y".into(), tile.get("y").cloned().unwrap_or(json!(0)));
    snap.insert(
        "block".into(),
        tile.get("block").cloned().unwrap_or(json!("")),
    );
    snap.insert(
        "rotation".into(),
        tile.get("rotation").cloned().unwrap_or(json!(0)),
    );
    if let Some(cfg) = tile.get("config") {
        if !cfg.is_null() {
            snap.insert("config".into(), cfg.clone());
        }
    }
    Value::Object(snap)
}

fn collect_schematic_tiles(info: &Value) -> Result<BTreeMap<(i64, i64), Value>, ToolError> {
    let tiles = info
        .get("tiles")
        .and_then(|v| v.as_array())
        .ok_or_else(|| ToolError::input("schematic info missing tiles array"))?;
    let mut map = BTreeMap::new();
    for tile in tiles {
        let x = tile.get("x").and_then(|v| v.as_i64()).unwrap_or(0);
        let y = tile.get("y").and_then(|v| v.as_i64()).unwrap_or(0);
        map.insert((y, x), schematic_tile_snapshot(tile));
    }
    Ok(map)
}

fn diff_schematics(a: &Value, b: &Value) -> Result<Value, ToolError> {
    let tiles_a = collect_schematic_tiles(a)?;
    let tiles_b = collect_schematic_tiles(b)?;
    let mut keys: BTreeSet<(i64, i64)> = BTreeSet::new();
    keys.extend(tiles_a.keys().copied());
    keys.extend(tiles_b.keys().copied());
    let mut added = Vec::new();
    let mut missing = Vec::new();
    let mut changed = Vec::new();
    let mut same = 0i64;
    for key in keys {
        match (tiles_a.get(&key), tiles_b.get(&key)) {
            (None, Some(tile_b)) => added.push(tile_b.clone()),
            (Some(tile_a), None) => missing.push(tile_a.clone()),
            (Some(tile_a), Some(tile_b)) => {
                let equal = tile_a.get("block") == tile_b.get("block")
                    && tile_a.get("rotation") == tile_b.get("rotation")
                    && tile_a.get("config").cloned().unwrap_or(Value::Null)
                        == tile_b.get("config").cloned().unwrap_or(Value::Null);
                if equal {
                    same += 1;
                } else {
                    changed.push(json!({
                        "x": key.1,
                        "y": key.0,
                        "a": tile_a,
                        "b": tile_b
                    }));
                }
            }
            (None, None) => {}
        }
    }
    let width_a = a.get("width").cloned().unwrap_or(json!(0));
    let width_b = b.get("width").cloned().unwrap_or(json!(0));
    let height_a = a.get("height").cloned().unwrap_or(json!(0));
    let height_b = b.get("height").cloned().unwrap_or(json!(0));
    let dimensions_changed = width_a != width_b || height_a != height_b;
    Ok(json!({
        "same": added.is_empty() && missing.is_empty() && changed.is_empty() && !dimensions_changed,
        "dimensionsChanged": dimensions_changed,
        "widthA": width_a,
        "heightA": height_a,
        "widthB": width_b,
        "heightB": height_b,
        "added": added,
        "missing": missing,
        "changed": changed,
        "counts": {
            "aTiles": tiles_a.len(),
            "bTiles": tiles_b.len(),
            "added": added.len(),
            "missing": missing.len(),
            "changed": changed.len(),
            "same": same
        }
    }))
}

fn frame_result_from_mod(data: Value) -> Result<ToolResult, ToolError> {
    let mime = data
        .get("mimeType")
        .and_then(|v| v.as_str())
        .unwrap_or("image/png")
        .to_string();
    let encoded = data
        .get("data")
        .and_then(|v| v.as_str())
        .ok_or_else(|| ToolError::internal("frame response is missing base64 data"))?
        .to_string();
    let width = data.get("width").and_then(|v| v.as_u64()).map(|v| v as u32);
    let height = data
        .get("height")
        .and_then(|v| v.as_u64())
        .map(|v| v as u32);
    let bytes = data.get("bytes").and_then(|v| v.as_u64()).unwrap_or(0);
    let format = data.get("format").and_then(|v| v.as_str()).unwrap_or("png");
    let mut result = ToolResult::new(
        format!(
            "Captured desktop frame {format} {}x{} ({mime}, {bytes} bytes)",
            width.unwrap_or(0),
            height.unwrap_or(0)
        ),
        data,
    );
    if mime.starts_with("image/") {
        result = result.with_image(ToolImage {
            mime_type: mime,
            data: encoded,
            width,
            height,
        });
    }
    Ok(result)
}

async fn get_frame(args: &Value) -> Result<ToolResult, ToolError> {
    let format = arg_str(args, "format").unwrap_or_else(|| "png".into());
    if !matches!(
        format.to_ascii_lowercase().as_str(),
        "png" | "jpeg" | "jpg" | "rgba" | "raw"
    ) {
        return Err(ToolError::input(format!(
            "unknown frame format '{format}' (expected png, jpeg or rgba)"
        )));
    }
    let width = arg_i64(args, "width").and_then(|v| (v > 0).then_some(v as u32));
    let height = arg_i64(args, "height").and_then(|v| (v > 0).then_some(v as u32));
    let modc = get_mod().await?;
    let data = match modc.frame(&format, width, height).await {
        Ok(v) => v,
        Err(ClientError::Api {
            status: 501,
            message,
            ..
        }) => return Err(ToolError::unsupported(message)),
        Err(e) => return Err(ToolError::from(e)),
    };
    frame_result_from_mod(data)
}

async fn render_map(args: &Value) -> Result<ToolResult, ToolError> {
    let format_str = arg_str(args, "format").unwrap_or_else(|| "png".into());
    let format = match format_str.to_ascii_lowercase().as_str() {
        "png" => RenderFormat::Png,
        "svg" => RenderFormat::Svg,
        "ascii" | "text" => RenderFormat::Ascii,
        other => {
            return Err(ToolError::input(format!(
                "unknown format '{other}' (expected png, svg or ascii)"
            )))
        }
    };
    let scale = arg_i64(args, "scale").unwrap_or(12).clamp(4, 32) as u32;
    let grid = arg_bool(args, "grid").unwrap_or(false);
    let highlight = arg_bool(args, "highlightAssistant")
        .or_else(|| arg_bool(args, "highlight_assistant"))
        .unwrap_or(true);

    let modc = get_mod().await?;
    let state = modc.state().await?;
    let map_w = state
        .pointer("/map/width")
        .and_then(|v| v.as_i64())
        .unwrap_or(256) as i32;
    let map_h = state
        .pointer("/map/height")
        .and_then(|v| v.as_i64())
        .unwrap_or(256) as i32;
    if map_w <= 0 || map_h <= 0 {
        return Err(ToolError::new(
            409,
            "no_game",
            "game",
            "No game running; cannot determine map dimensions",
        ));
    }

    let default_w = 40i32;
    let default_h = 30i32;
    let w = arg_i64(args, "w").unwrap_or(default_w as i64).max(1) as i32;
    let h = arg_i64(args, "h").unwrap_or(default_h as i64).max(1) as i32;
    let w = w.min(map_w).min(400);
    let h = h.min(map_h).min(400);

    let center = if let Some(a) = state.get("assistant").filter(|a| !a.is_null()) {
        (
            a.get("x")
                .and_then(|v| v.as_f64())
                .unwrap_or(map_w as f64 / 2.0),
            a.get("y")
                .and_then(|v| v.as_f64())
                .unwrap_or(map_h as f64 / 2.0),
        )
    } else if let Some(c) = state.get("core").filter(|c| !c.is_null()) {
        let cx = c
            .get("x")
            .and_then(|v| v.as_f64())
            .unwrap_or(map_w as f64 / 2.0);
        let cy = c
            .get("y")
            .and_then(|v| v.as_f64())
            .unwrap_or(map_h as f64 / 2.0);
        let size = c.get("size").and_then(|v| v.as_f64()).unwrap_or(1.0);
        (cx + size / 2.0, cy + size / 2.0)
    } else {
        (map_w as f64 / 2.0, map_h as f64 / 2.0)
    };

    let mut x =
        arg_i64(args, "x").unwrap_or_else(|| center.0.floor() as i64 - (w as i64) / 2) as i32;
    let mut y =
        arg_i64(args, "y").unwrap_or_else(|| center.1.floor() as i64 - (h as i64) / 2) as i32;
    x = x.clamp(0, (map_w - w).max(0));
    y = y.clamp(0, (map_h - h).max(0));

    let area_value = modc.area(x, y, w, h, true, true, true).await?;
    let snapshot: AreaSnapshot = serde_json::from_value(area_value)
        .map_err(|e| ToolError::internal(format!("failed to parse area snapshot: {e}")))?;
    let opts = RenderOptions {
        scale,
        grid,
        highlight_assistant: highlight,
    };

    let mut data = json!({
        "x": x, "y": y, "w": w, "h": h, "scale": scale,
        "format": format_str.to_ascii_lowercase(),
    });

    match format {
        RenderFormat::Png => {
            let bytes = render_png(&snapshot, &opts).map_err(map_render_error)?;
            let (pw, ph) = minductor_render::dimensions(&snapshot, &opts);
            let b64 = base64::engine::general_purpose::STANDARD.encode(&bytes);
            data["width"] = json!(pw);
            data["height"] = json!(ph);
            data["bytes"] = json!(bytes.len());
            let image = ToolImage {
                mime_type: "image/png".to_string(),
                data: b64,
                width: Some(pw),
                height: Some(ph),
            };
            Ok(ToolResult::new(
                format!(
                    "Rendered PNG {pw}x{ph} for area ({x},{y}) {w}x{h} scale={scale} ({} bytes)",
                    bytes.len()
                ),
                data,
            )
            .with_image(image))
        }
        RenderFormat::Svg => {
            let svg = render_svg(&snapshot, &opts).map_err(map_render_error)?;
            let (pw, ph) = minductor_render::dimensions(&snapshot, &opts);
            data["width"] = json!(pw);
            data["height"] = json!(ph);
            data["svg"] = json!(svg);
            Ok(ToolResult::new(
                format!("Rendered SVG {pw}x{ph} for area ({x},{y}) {w}x{h}"),
                data,
            ))
        }
        RenderFormat::Ascii => {
            let ascii = render_ascii(&snapshot, &opts).map_err(map_render_error)?;
            data["ascii"] = json!(ascii);
            data["width"] = json!(w);
            data["height"] = json!(h);
            Ok(ToolResult::new(ascii, data))
        }
    }
}

fn map_render_error(e: RenderError) -> ToolError {
    match e {
        RenderError::Invalid(m) => ToolError::new(400, "render_invalid", "input", m),
        RenderError::Render(m) => ToolError::internal(format!("render failed: {m}")),
    }
}

// ---------------------------------------------------------------------------
// Lifecycle
// ---------------------------------------------------------------------------

fn random_token() -> String {
    use std::io::Read;
    let mut bytes = [0u8; 32];
    if let Ok(mut f) = std::fs::File::open("/dev/urandom") {
        if f.read_exact(&mut bytes).is_ok() {
            return bytes.iter().map(|b| format!("{b:02x}")).collect();
        }
    }
    // Fallback: mix time and pid.
    let seed = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0)
        ^ (std::process::id() as u128) << 32;
    let mut x = seed;
    let mut out = String::new();
    for _ in 0..32 {
        x = x
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        out.push_str(&format!("{:02x}", (x >> 33) as u8));
    }
    out
}

fn write_discovery(path: &std::path::Path, disc: &DaemonDiscovery) -> anyhow::Result<()> {
    #[cfg(unix)]
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
        #[cfg(unix)]
        {
            let _ = std::fs::set_permissions(parent, std::fs::Permissions::from_mode(0o700));
        }
    }
    let text = serde_json::to_vec(disc)?;
    let tmp = path.with_extension(format!("json.tmp-{}", std::process::id()));
    {
        let mut opts = std::fs::OpenOptions::new();
        opts.create(true).truncate(true).write(true);
        #[cfg(unix)]
        opts.mode(0o600);
        use std::io::Write;
        let mut file = opts.open(&tmp)?;
        file.write_all(&text)?;
        file.sync_all()?;
    }
    #[cfg(unix)]
    {
        let _ = std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600));
    }
    std::fs::rename(&tmp, path)?;
    Ok(())
}

fn bind_addr(bind: &str, port: u16) -> String {
    if bind.contains(':') && !bind.starts_with('[') {
        format!("[{bind}]:{port}")
    } else {
        format!("{bind}:{port}")
    }
}

pub async fn run_daemon(opts: DaemonOptions) -> anyhow::Result<()> {
    let token = std::env::var("MINDUCTOR_DAEMON_TOKEN")
        .ok()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(random_token);
    let listener = tokio::net::TcpListener::bind(bind_addr(&opts.bind, opts.port)).await?;
    let actual_port = listener.local_addr()?.port();
    let disc_path = opts.discovery_path.clone();
    let discovery = DaemonDiscovery {
        protocol_version: PROTOCOL_VERSION,
        version: MINDUCTOR_VERSION.to_string(),
        pid: std::process::id(),
        host: opts.bind.clone(),
        http_port: actual_port,
        token: token.clone(),
        started_at: std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0),
    };
    write_discovery(&disc_path, &discovery)?;
    eprintln!(
        "[minductord] listening on {} (pid {}, discovery {})",
        discovery.base_url(),
        discovery.pid,
        disc_path.display()
    );

    let rate_limiter = RateLimiter::new(opts.rate_limit.as_deref())
        .map_err(|e| anyhow::anyhow!("invalid rate limit (expected <requests>/<seconds>): {e}"))?;
    let scoped_tokens = parse_scoped_tokens(opts.scoped_tokens.as_deref())?;
    let bridges = BridgeRegistry::new(opts.bridges.clone(), opts.bridges_dir.clone());
    let refresh_bridges = bridges.clone();
    let refresh_ms = opts.bridge_refresh_ms;
    tokio::spawn(async move {
        let mut ticker = tokio::time::interval(Duration::from_millis(refresh_ms));
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            ticker.tick().await;
            let report = refresh_bridges.refresh();
            if report.changed() {
                eprintln!(
                    "[minductord] bridge sessions refreshed: +{} -{} ~{} (total {})",
                    report.added.len(),
                    report.removed.len(),
                    report.updated.len(),
                    report.count
                );
            }
        }
    });
    let state = Arc::new(AppState {
        token: token.clone(),
        scoped_tokens,
        read_only: opts.read_only,
        rate_limiter: Arc::new(rate_limiter),
        started: Instant::now(),
        version: MINDUCTOR_VERSION,
        bridges,
    });

    let app = Router::new()
        .route("/v1/health", get(handle_health))
        .route("/v1/sessions", get(handle_sessions))
        .route("/v1/sessions/refresh", post(handle_sessions_refresh))
        .route("/v1/tools", get(handle_tools))
        .route("/v1/tools/search", get(handle_search))
        .route("/v1/tools/call", post(handle_call))
        .route("/v1/tools/{name}", get(handle_describe))
        .route("/v1/events", get(handle_events))
        .route("/v1/stream", get(handle_stream))
        .layer(axum::middleware::from_fn_with_state(
            state.clone(),
            auth_middleware,
        ))
        .with_state(state.clone());

    let shutdown = async {
        #[cfg(unix)]
        {
            use tokio::signal::unix::{signal, SignalKind};
            match signal(SignalKind::terminate()) {
                Ok(mut terminate) => {
                    tokio::select! {
                        _ = tokio::signal::ctrl_c() => {}
                        _ = terminate.recv() => {}
                    }
                }
                Err(_) => {
                    let _ = tokio::signal::ctrl_c().await;
                }
            }
        }
        #[cfg(not(unix))]
        {
            let _ = tokio::signal::ctrl_c().await;
        }
        eprintln!("[minductord] shutting down");
    };

    let serve_result = axum::serve(listener, app)
        .with_graceful_shutdown(shutdown)
        .await;

    // Clean up discovery if it still refers to us.
    if let Ok(text) = std::fs::read_to_string(&disc_path) {
        if let Ok(current) = serde_json::from_str::<DaemonDiscovery>(&text) {
            if current.pid == discovery.pid && current.token == discovery.token {
                let _ = std::fs::remove_file(&disc_path);
            }
        }
    }
    let _ = default_daemon_discovery;
    let _ = DaemonClient::from_discovery;
    serve_result?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frame_result_builds_tool_image_for_png() {
        let data = json!({
            "format": "png", "mimeType": "image/png", "encoding": "base64",
            "data": "iVBORw0KGgo=", "bytes": 8, "width": 320, "height": 180
        });
        let result = frame_result_from_mod(data).expect("frame result");
        let image = result.image.expect("image");
        assert_eq!(image.mime_type, "image/png");
        assert_eq!(image.width, Some(320));
        assert_eq!(image.height, Some(180));
        assert_eq!(image.data, "iVBORw0KGgo=");
        assert!(result.text.contains("320x180"));
    }

    #[test]
    fn frame_result_keeps_raw_rgba_without_image_block() {
        let data = json!({
            "format": "rgba", "mimeType": "application/octet-stream",
            "data": "AAAAAAA=", "bytes": 4, "width": 1, "height": 1
        });
        let result = frame_result_from_mod(data).expect("frame result");
        assert!(result.image.is_none());
        assert_eq!(result.data["format"], "rgba");
    }

    #[test]
    fn schematic_diff_detects_added_missing_changed_and_same() {
        let a = json!({
            "width": 2, "height": 2,
            "tiles": [
                {"x": 0, "y": 0, "block": "sorter", "rotation": 0, "config": "lead"},
                {"x": 1, "y": 0, "block": "conveyor", "rotation": 0},
                {"x": 0, "y": 1, "block": "duo", "rotation": 0}
            ]
        });
        let b = json!({
            "width": 3, "height": 2,
            "tiles": [
                {"x": 0, "y": 0, "block": "sorter", "rotation": 1, "config": "lead"},
                {"x": 1, "y": 0, "block": "conveyor", "rotation": 0},
                {"x": 2, "y": 1, "block": "router", "rotation": 0}
            ]
        });
        let diff = diff_schematics(&a, &b).unwrap();
        assert_eq!(diff["same"], false);
        assert_eq!(diff["dimensionsChanged"], true);
        assert_eq!(diff["counts"]["same"], 1);
        assert_eq!(diff["counts"]["changed"], 1);
        assert_eq!(diff["counts"]["added"], 1);
        assert_eq!(diff["counts"]["missing"], 1);
        let changed = &diff["changed"][0];
        assert_eq!(changed["x"], 0);
        assert_eq!(changed["y"], 0);
        assert_eq!(changed["a"]["rotation"], 0);
        assert_eq!(changed["b"]["rotation"], 1);
        assert_eq!(diff["added"][0]["block"], "router");
        assert_eq!(diff["missing"][0]["block"], "duo");
        let same = diff_schematics(&a, &a).unwrap();
        assert_eq!(same["same"], true);
        assert_eq!(same["counts"]["changed"], 0);
    }

    #[test]
    fn schematic_diff_detects_config_change() {
        let a = json!({"width": 1, "height": 1, "tiles": [{"x": 0, "y": 0, "block": "sorter", "rotation": 0, "config": "lead"}]});
        let b = json!({"width": 1, "height": 1, "tiles": [{"x": 0, "y": 0, "block": "sorter", "rotation": 0, "config": "copper"}]});
        let diff = diff_schematics(&a, &b).unwrap();
        assert_eq!(diff["same"], false);
        assert_eq!(diff["counts"]["changed"], 1);
        assert_eq!(diff["changed"][0]["a"]["config"], "lead");
        assert_eq!(diff["changed"][0]["b"]["config"], "copper");
    }

    #[test]
    fn rate_limit_config_parse_and_window() {
        assert!(RateLimitConfig::parse("2/1").is_ok());
        let cfg = RateLimitConfig::parse("2/1").unwrap();
        assert_eq!(cfg.requests, 2);
        assert!((cfg.window_secs - 1.0).abs() < 1e-9);
        assert!(RateLimitConfig::parse("0/1").is_err());
        assert!(RateLimitConfig::parse("2").is_err());
        assert!(RateLimitConfig::parse("2/-1").is_err());
        assert!(RateLimitConfig::parse("x/1").is_err());
    }

    #[test]
    fn rate_limiter_enforces_requests_and_retry_after() {
        let limiter = RateLimiter::new(Some("2/10")).unwrap();
        let base = Instant::now();
        assert!(limiter.check_at(base).is_ok());
        assert!(limiter.check_at(base + Duration::from_millis(100)).is_ok());
        let retry = limiter
            .check_at(base + Duration::from_millis(200))
            .expect_err("third request should be limited");
        assert!(retry > Duration::from_secs(9));
        assert!(retry <= Duration::from_secs(10));
        // After the window has passed, requests are allowed again.
        assert!(limiter.check_at(base + Duration::from_secs(11)).is_ok());
        assert!(RateLimiter::new(None).unwrap().check().is_ok());
        let disabled = RateLimiter::new(None).unwrap();
        assert!(disabled.describe().is_none());
        assert_eq!(limiter.describe().unwrap()["requests"], 2);
    }

    #[test]
    fn scoped_tokens_parse_and_validate_profiles() {
        let raw = r#"[
            {"token":"tok-ro","profile":"builder","include":["game.*"],"exclude":["action.*"],"readOnly":true},
            {"token":"tok-logic","profile":"logic"}
        ]"#;
        let parsed = parse_scoped_tokens(Some(raw)).unwrap();
        assert_eq!(parsed.len(), 2);
        assert_eq!(parsed[0].0, "tok-ro");
        assert!(parsed[0].1.read_only);
        assert_eq!(parsed[0].1.profile.as_deref(), Some("builder"));
        assert_eq!(parsed[1].1.profile.as_deref(), Some("logic"));
        assert!(parse_scoped_tokens(None).unwrap().is_empty());
        assert!(parse_scoped_tokens(Some("not json")).is_err());
        assert!(parse_scoped_tokens(Some(r#"[{"token":"x","profile":"nope"}]"#)).is_err());
        assert!(parse_scoped_tokens(Some(r#"[{"token":"x"},{"token":"x"}]"#)).is_err());
        let parsed_enh = parse_scoped_tokens(Some(
            r#"[{"token":"tok-lim","profile":"core","rateLimit":"1/2","sessions":["mock-session-0001","mock-bridge"]}]"#,
        ))
        .unwrap();
        assert!(parsed_enh[0].1.rate_limit.is_some());
        assert_eq!(parsed_enh[0].1.sessions.as_ref().unwrap().len(), 2);
        let scope = TokenScope {
            is_master: false,
            profile: Some("core".into()),
            include: Vec::new(),
            exclude: Vec::new(),
            read_only: true,
            rate_limit: Some(Arc::new(RateLimiter::new(Some("1/2")).unwrap())),
            sessions: Some(vec!["mock-bridge".into()]),
        };
        assert!(scope
            .filter()
            .allows(&spec(
                "game.get_state",
                "game",
                "s",
                "d",
                "read",
                json!({}),
                vec![]
            ))
            .unwrap());
        assert!(!scope
            .filter()
            .allows(&spec(
                "action.build",
                "action",
                "s",
                "d",
                "write",
                json!({}),
                vec![]
            ))
            .unwrap());
    }

    #[tokio::test]
    async fn token_rate_limit_and_session_restriction_helpers() {
        let dir = std::env::current_dir()
            .unwrap()
            .join(".minductor/tmp")
            .join(format!("unit-bridge-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let disc_path = dir.join("mock-bridge.json");
        std::fs::write(
            &disc_path,
            r#"{"protocolVersion":1,"modVersion":"t","sessionId":"sid-123","token":"t","host":"127.0.0.1","httpPort":1,"pid":1,"mode":"headless","startedAt":0}"#,
        )
        .unwrap();
        let entry = BridgeEntry::new(disc_path.clone(), true);
        entry.stop_upstream();
        let entry_ref = entry.as_ref();
        let mut scope = TokenScope::full();
        assert!(session_allowed(&scope, entry_ref).is_ok());
        scope.is_master = false;
        scope.sessions = Some(vec!["sid-123".into()]);
        assert!(session_allowed(&scope, entry_ref).is_ok());
        scope.sessions = Some(vec!["mock-bridge".into()]);
        assert!(session_allowed(&scope, entry_ref).is_ok());
        scope.sessions = Some(vec!["other".into()]);
        let err = session_allowed(&scope, entry_ref).unwrap_err();
        assert_eq!(err.status, 403);
        assert_eq!(err.code, "session_not_allowed");
        scope.rate_limit = Some(Arc::new(RateLimiter::new(Some("1/10")).unwrap()));
        assert!(scope.rate_limit.as_ref().unwrap().check().is_ok());
        assert!(scope.rate_limit.as_ref().unwrap().check().is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn bridge_registry_refresh_add_update_remove_single_entry() {
        let dir = std::env::current_dir()
            .unwrap()
            .join(".minductor/tmp")
            .join(format!("unit-registry-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("bridge.json");
        let make_disc = |sid: &str| {
            format!(
                r#"{{"protocolVersion":1,"modVersion":"t","sessionId":"{sid}","token":"t","host":"127.0.0.1","httpPort":1,"pid":1,"mode":"headless","startedAt":0}}"#
            )
        };
        std::fs::write(&path, make_disc("s1")).unwrap();
        let registry = BridgeRegistry::new(Vec::new(), Some(dir.clone()));
        // registry::new with explicit empty + dir set scans dir
        let entries = registry.entries();
        assert_eq!(entries.len(), 1);
        let first_id = entries[0].id.clone();
        assert_eq!(first_id, "bridge");
        let first = entries[0].clone();
        first.stop_upstream();
        // Resolve by session id and stem.
        assert_eq!(registry.resolve(Some("s1")).unwrap().id, "bridge");
        assert_eq!(registry.resolve(Some("bridge")).unwrap().id, "bridge");
        assert!(registry.resolve(Some("nope")).is_err());
        // Rewrite with a later mtime => updated report and reconnection task started.
        std::thread::sleep(Duration::from_millis(20));
        std::fs::write(&path, make_disc("s2")).unwrap();
        let report = registry.refresh();
        assert!(report.updated.contains(&"bridge".to_string()), "{report:?}");
        let entries = registry.entries();
        assert_eq!(entries.len(), 1);
        entries[0].stop_upstream();
        assert_eq!(registry.resolve(Some("s2")).unwrap().id, "bridge");
        // Remove file => removed and mark hub removed.
        std::fs::remove_file(&path).unwrap();
        let report = registry.refresh();
        assert!(report.removed.contains(&"bridge".to_string()), "{report:?}");
        assert_eq!(registry.entries().len(), 0);
        assert!(registry.default_entry().is_none());
        assert!(registry.resolve(Some("bridge")).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn frame_result_rejects_missing_data() {
        let err = frame_result_from_mod(json!({"format": "png"})).unwrap_err();
        assert_eq!(err.status, 500);
        assert_eq!(err.code, "internal_error");
    }
}
