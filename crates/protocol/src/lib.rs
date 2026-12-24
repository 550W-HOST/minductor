//! Shared protocol types and discovery helpers for Minductor.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::env;
use std::path::PathBuf;

pub const PROTOCOL_VERSION: u32 = 1;
pub const MINDUCTOR_VERSION: &str = env!("CARGO_PKG_VERSION");

/// Runtime state directory shared by the mod, daemon and CLI.
/// Follows XDG conventions and matches the Java mod's discovery logic:
/// `$XDG_RUNTIME_DIR/minductor`, else `$XDG_STATE_HOME/minductor`,
/// else `~/.local/state/minductor`. Never falls back to a temporary directory.
pub fn runtime_dir() -> PathBuf {
    if let Ok(dir) = env::var("XDG_RUNTIME_DIR") {
        if !dir.is_empty() {
            return PathBuf::from(dir).join("minductor");
        }
    }
    state_dir()
}

/// Persistent state directory (`$XDG_STATE_HOME/minductor`, else
/// `~/.local/state/minductor`) used as fallback when a runtime discovery file
/// does not exist yet (for example, a discovery file written by a Docker sandbox).
pub fn state_dir() -> PathBuf {
    if let Ok(dir) = env::var("XDG_STATE_HOME") {
        if !dir.is_empty() {
            return PathBuf::from(dir).join("minductor");
        }
    }
    let home = env::var("HOME").unwrap_or_else(|_| ".".to_string());
    PathBuf::from(home)
        .join(".local")
        .join("state")
        .join("minductor")
}

fn resolve_discovery(env_key: &str, filename: &str) -> PathBuf {
    if let Ok(path) = env::var(env_key) {
        if !path.is_empty() {
            return PathBuf::from(path);
        }
    }
    let primary = runtime_dir().join(filename);
    if primary.exists() {
        return primary;
    }
    let state = state_dir().join(filename);
    if state.exists() {
        return state;
    }
    primary
}

pub fn default_bridge_discovery() -> PathBuf {
    resolve_discovery("MINDUCTOR_DISCOVERY", "bridge.json")
}

pub fn default_daemon_discovery() -> PathBuf {
    resolve_discovery("MINDUCTOR_DAEMON_DISCOVERY", "daemon.json")
}

pub fn daemon_log_path() -> PathBuf {
    match env::var("MINDUCTOR_DAEMON_LOG") {
        Ok(path) if !path.is_empty() => PathBuf::from(path),
        _ => runtime_dir().join("daemon.log"),
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BridgeDiscovery {
    pub protocol_version: u32,
    pub mod_version: String,
    pub session_id: String,
    pub token: String,
    pub host: String,
    pub http_port: u16,
    pub pid: u32,
    pub mode: String,
    pub started_at: u64,
}

impl BridgeDiscovery {
    pub fn base_url(&self) -> String {
        format!("http://{}:{}", self.host, self.http_port)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DaemonDiscovery {
    pub protocol_version: u32,
    pub version: String,
    pub pid: u32,
    pub host: String,
    pub http_port: u16,
    pub token: String,
    pub started_at: u64,
}

impl DaemonDiscovery {
    pub fn base_url(&self) -> String {
        format!("http://{}:{}", self.host, self.http_port)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ApiErrorBody {
    pub ok: bool,
    pub error: ApiErrorInfo,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ApiErrorInfo {
    pub code: String,
    pub category: String,
    pub message: String,
    #[serde(default)]
    pub retryable: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolImage {
    pub mime_type: String,
    pub data: String,
    pub width: Option<u32>,
    pub height: Option<u32>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolResult {
    pub ok: bool,
    pub text: String,
    #[serde(default)]
    pub data: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image: Option<ToolImage>,
}

impl ToolResult {
    pub fn new(text: impl Into<String>, data: Value) -> Self {
        Self {
            ok: true,
            text: text.into(),
            data,
            image: None,
        }
    }

    pub fn with_image(mut self, image: ToolImage) -> Self {
        self.image = Some(image);
        self
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolSpec {
    pub name: String,
    pub category: String,
    pub summary: String,
    pub description: String,
    pub risk: String,
    pub input_schema: Value,
    #[serde(default)]
    pub examples: Vec<Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolCallRequest {
    pub name: String,
    #[serde(default)]
    pub args: Value,
    #[serde(default)]
    pub profile: Option<String>,
    #[serde(default)]
    pub include: Option<Vec<String>>,
    #[serde(default)]
    pub exclude: Option<Vec<String>>,
    /// Optional bridge session id (or discovery file stem) for multi-bridge routing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolSearchHit {
    pub name: String,
    pub category: String,
    pub summary: String,
    pub risk: String,
    pub score: i32,
}

/// Simple JSON error payload compatible with the mod's HTTP responses.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModErrorBody {
    pub error: ModErrorInfo,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModErrorInfo {
    pub code: String,
    pub message: String,
}
