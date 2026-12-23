//! HTTP clients for the Mindustry mod bridge and minductor daemon.

use minductor_protocol::{
    daemon_log_path, default_bridge_discovery, default_daemon_discovery, ApiErrorBody,
    BridgeDiscovery, DaemonDiscovery, ModErrorBody, ToolCallRequest, ToolResult,
};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::time::Duration;

#[derive(Debug, thiserror::Error)]
pub enum ClientError {
    #[error("discovery error: {0}")]
    Discovery(String),
    #[error("io error: {0}")]
    Io(String),
    #[error("http error: {0}")]
    Http(#[from] reqwest::Error),
    #[error("api error ({status}) {code}: {message}")]
    Api {
        status: u16,
        code: String,
        category: String,
        message: String,
        retryable: bool,
    },
    #[error("parse error: {0}")]
    Parse(String),
}

impl ClientError {
    pub fn status(&self) -> Option<u16> {
        match self {
            ClientError::Api { status, .. } => Some(*status),
            _ => None,
        }
    }
    pub fn code(&self) -> Option<&str> {
        match self {
            ClientError::Api { code, .. } => Some(code.as_str()),
            _ => None,
        }
    }
    pub fn is_not_found(&self) -> bool {
        self.status() == Some(404)
    }
}

fn load_json<T: serde::de::DeserializeOwned>(path: &Path) -> Result<T, ClientError> {
    let text = std::fs::read_to_string(path)
        .map_err(|e| ClientError::Discovery(format!("{}: {e}", path.display())))?;
    serde_json::from_str(&text).map_err(|e| ClientError::Parse(format!("{}: {e}", path.display())))
}

fn enc(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        let c = b as char;
        if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '~') {
            out.push(c);
        } else {
            out.push_str(&format!("%{:02X}", b));
        }
    }
    out
}

fn parse_error(status: u16, text: &str) -> ClientError {
    if let Ok(body) = serde_json::from_str::<ApiErrorBody>(text) {
        return ClientError::Api {
            status,
            code: body.error.code,
            category: body.error.category,
            message: body.error.message,
            retryable: body.error.retryable,
        };
    }
    if let Ok(body) = serde_json::from_str::<ModErrorBody>(text) {
        let category = match status {
            400..=422 => "input",
            _ => "game",
        };
        return ClientError::Api {
            status,
            code: body.error.code,
            category: category.to_string(),
            message: body.error.message,
            retryable: status >= 500,
        };
    }
    ClientError::Api {
        status,
        code: format!("http_{status}"),
        category: if status >= 500 { "transport" } else { "input" }.to_string(),
        message: text.chars().take(500).collect(),
        retryable: status >= 500,
    }
}

async fn decode_response(resp: reqwest::Response) -> Result<Value, ClientError> {
    let status = resp.status();
    let bytes = resp.bytes().await?;
    if !status.is_success() {
        let text = String::from_utf8_lossy(&bytes);
        return Err(parse_error(status.as_u16(), &text));
    }
    serde_json::from_slice(&bytes).map_err(|e| {
        ClientError::Parse(format!(
            "invalid JSON response: {e}: {}",
            String::from_utf8_lossy(&bytes)
                .chars()
                .take(300)
                .collect::<String>()
        ))
    })
}

// ---------------------------------------------------------------------------
// ModClient
// ---------------------------------------------------------------------------

#[derive(Clone)]
pub struct ModClient {
    pub discovery: BridgeDiscovery,
    pub base_url: String,
    token: String,
    http: reqwest::Client,
    stream_http: reqwest::Client,
}

impl ModClient {
    pub fn from_env() -> Result<Self, ClientError> {
        Self::from_discovery(&default_bridge_discovery())
    }

    pub fn from_discovery(path: &Path) -> Result<Self, ClientError> {
        let discovery: BridgeDiscovery = load_json(path)?;
        Self::new(discovery)
    }

    pub fn new(discovery: BridgeDiscovery) -> Result<Self, ClientError> {
        let http = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(2))
            .timeout(Duration::from_secs(35))
            .build()?;
        let stream_http = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(2))
            .build()?;
        let base_url = discovery.base_url();
        let token = discovery.token.clone();
        Ok(Self {
            discovery,
            base_url,
            token,
            http,
            stream_http,
        })
    }

    fn auth(&self, builder: reqwest::RequestBuilder) -> reqwest::RequestBuilder {
        builder.bearer_auth(&self.token)
    }

    async fn get(&self, path: &str, query: &[(&str, String)]) -> Result<Value, ClientError> {
        let url = format!("{}{}", self.base_url, path);
        let mut req = self.auth(self.http.get(url));
        let q: Vec<(&str, &str)> = query.iter().map(|(k, v)| (*k, v.as_str())).collect();
        if !q.is_empty() {
            req = req.query(&q);
        }
        decode_response(req.send().await?).await
    }

    async fn post(&self, path: &str, body: Option<&Value>) -> Result<Value, ClientError> {
        let url = format!("{}{}", self.base_url, path);
        let req = self.auth(self.http.post(url));
        let req = match body {
            Some(v) => req.json(v),
            None => req,
        };
        decode_response(req.send().await?).await
    }

    pub async fn health(&self) -> Result<Value, ClientError> {
        self.get("/v1/health", &[]).await
    }
    pub async fn capabilities(&self) -> Result<Value, ClientError> {
        self.get("/v1/capabilities", &[]).await
    }
    pub async fn state(&self) -> Result<Value, ClientError> {
        self.get("/v1/state", &[]).await
    }
    pub async fn tile(&self, x: i32, y: i32) -> Result<Value, ClientError> {
        self.get("/v1/tile", &[("x", x.to_string()), ("y", y.to_string())])
            .await
    }
    #[allow(clippy::too_many_arguments)]
    pub async fn area(
        &self,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        tiles: bool,
        buildings: bool,
        units: bool,
    ) -> Result<Value, ClientError> {
        self.get(
            "/v1/area",
            &[
                ("x", x.to_string()),
                ("y", y.to_string()),
                ("w", w.to_string()),
                ("h", h.to_string()),
                ("tiles", if tiles { "1" } else { "0" }.to_string()),
                ("buildings", if buildings { "1" } else { "0" }.to_string()),
                ("units", if units { "1" } else { "0" }.to_string()),
            ],
        )
        .await
    }
    pub async fn content_list(
        &self,
        content_type: &str,
        query: &str,
        limit: i64,
        offset: i64,
    ) -> Result<Value, ClientError> {
        self.get(
            "/v1/content",
            &[
                ("type", content_type.to_string()),
                ("query", query.to_string()),
                ("limit", limit.to_string()),
                ("offset", offset.to_string()),
            ],
        )
        .await
    }
    pub async fn content_get(&self, content_type: &str, name: &str) -> Result<Value, ClientError> {
        self.get(
            &format!("/v1/content/{}/{}", enc(content_type), enc(name)),
            &[],
        )
        .await
    }
    pub async fn units(&self, team: &str, limit: i64, offset: i64) -> Result<Value, ClientError> {
        let mut q = vec![("limit", limit.to_string()), ("offset", offset.to_string())];
        if !team.is_empty() {
            q.push(("team", team.to_string()));
        }
        self.get("/v1/units", &q).await
    }
    pub async fn unit(&self, id: i64) -> Result<Value, ClientError> {
        self.get(&format!("/v1/units/{id}"), &[]).await
    }
    pub async fn buildings(
        &self,
        team: &str,
        limit: i64,
        offset: i64,
    ) -> Result<Value, ClientError> {
        let mut q = vec![("limit", limit.to_string()), ("offset", offset.to_string())];
        if !team.is_empty() {
            q.push(("team", team.to_string()));
        }
        self.get("/v1/buildings", &q).await
    }
    pub async fn building(&self, id: i64) -> Result<Value, ClientError> {
        self.get(&format!("/v1/buildings/{id}"), &[]).await
    }
    pub async fn config_schema(
        &self,
        building_id: Option<i64>,
        x: Option<i32>,
        y: Option<i32>,
        block: Option<&str>,
    ) -> Result<Value, ClientError> {
        let mut q = Vec::new();
        if let Some(id) = building_id {
            q.push(("buildingId", id.to_string()));
        }
        if let Some(x) = x {
            q.push(("x", x.to_string()));
        }
        if let Some(y) = y {
            q.push(("y", y.to_string()));
        }
        if let Some(block) = block {
            q.push(("block", block.to_string()));
        }
        self.get("/v1/config/schema", &q).await
    }
    pub async fn frame(
        &self,
        format: &str,
        width: Option<u32>,
        height: Option<u32>,
    ) -> Result<Value, ClientError> {
        let mut q = vec![("format", format.to_string())];
        if let Some(w) = width {
            q.push(("width", w.to_string()));
        }
        if let Some(h) = height {
            q.push(("height", h.to_string()));
        }
        self.get("/v1/frame", &q).await
    }
    pub async fn action(&self, body: &Value) -> Result<Value, ClientError> {
        self.post("/v1/actions", Some(body)).await
    }
    pub async fn actions(&self) -> Result<Value, ClientError> {
        self.get("/v1/actions", &[]).await
    }
    pub async fn action_get(&self, id: &str) -> Result<Value, ClientError> {
        self.get(&format!("/v1/actions/{}", enc(id)), &[]).await
    }
    pub async fn action_cancel(&self, id: &str) -> Result<Value, ClientError> {
        self.post(&format!("/v1/actions/{}/cancel", enc(id)), None)
            .await
    }
    pub async fn logic_processors(&self) -> Result<Value, ClientError> {
        self.get("/v1/logic/processors", &[]).await
    }
    pub async fn logic_processor(&self, id: i64) -> Result<Value, ClientError> {
        self.get(&format!("/v1/logic/processors/{id}"), &[]).await
    }
    pub async fn logic_set_code(&self, id: i64, code: &str) -> Result<Value, ClientError> {
        self.post(
            &format!("/v1/logic/processors/{id}/code"),
            Some(&json!({"code": code})),
        )
        .await
    }
    pub async fn logic_links(&self, id: i64) -> Result<Value, ClientError> {
        self.get(&format!("/v1/logic/processors/{id}/links"), &[])
            .await
    }
    pub async fn logic_set_links(&self, id: i64, links: &Value) -> Result<Value, ClientError> {
        self.post(
            &format!("/v1/logic/processors/{id}/links"),
            Some(&json!({"links": links})),
        )
        .await
    }
    pub async fn logic_validate(&self, code: &str, privileged: bool) -> Result<Value, ClientError> {
        self.post(
            "/v1/logic/validate",
            Some(&json!({"code": code, "privileged": privileged})),
        )
        .await
    }
    pub async fn logic_memories(&self) -> Result<Value, ClientError> {
        self.get("/v1/logic/memories", &[]).await
    }
    pub async fn logic_memory(&self, id: i64) -> Result<Value, ClientError> {
        self.get(&format!("/v1/logic/memories/{id}"), &[]).await
    }
    pub async fn logic_write_memory(
        &self,
        id: i64,
        index: i64,
        value: f64,
    ) -> Result<Value, ClientError> {
        self.post(
            &format!("/v1/logic/memories/{id}/write"),
            Some(&json!({"index": index, "value": value})),
        )
        .await
    }
    pub async fn schematic_info(
        &self,
        base64: &str,
        include_tiles: bool,
    ) -> Result<Value, ClientError> {
        self.post(
            "/v1/schematics/info",
            Some(&json!({"base64": base64, "includeTiles": include_tiles})),
        )
        .await
    }
    pub async fn schematic_rotate(
        &self,
        base64: &str,
        rotation: i64,
    ) -> Result<Value, ClientError> {
        self.post(
            "/v1/schematics/rotate",
            Some(&json!({"base64": base64, "rotation": rotation})),
        )
        .await
    }
    pub async fn schematic_create(&self, layout: &Value) -> Result<Value, ClientError> {
        self.post("/v1/schematics/create", Some(layout)).await
    }
    pub async fn schematic_export(
        &self,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        name: &str,
        description: &str,
    ) -> Result<Value, ClientError> {
        self.post(
            "/v1/schematics/export",
            Some(&json!({
                "x": x, "y": y, "w": w, "h": h,
                "name": name, "description": description
            })),
        )
        .await
    }
    pub async fn tech_tree(
        &self,
        query: &str,
        limit: i64,
        offset: i64,
    ) -> Result<Value, ClientError> {
        self.get(
            "/v1/tech",
            &[
                ("query", query.to_string()),
                ("limit", limit.to_string()),
                ("offset", offset.to_string()),
            ],
        )
        .await
    }
    pub async fn waves(&self) -> Result<Value, ClientError> {
        self.get("/v1/waves", &[]).await
    }
    pub async fn rules(&self) -> Result<Value, ClientError> {
        self.get("/v1/rules", &[]).await
    }
    pub async fn events(
        &self,
        since: i64,
        types: &str,
        timeout_ms: i64,
        max: i64,
    ) -> Result<Value, ClientError> {
        let mut q = vec![
            ("since", since.to_string()),
            ("timeoutMs", timeout_ms.to_string()),
            ("max", max.to_string()),
        ];
        if !types.is_empty() {
            q.push(("types", types.to_string()));
        }
        self.get("/v1/events", &q).await
    }

    /// Open the NDJSON event stream. Caller consumes `response.bytes_stream()`.
    pub async fn open_stream(
        &self,
        since: i64,
        types: &str,
        heartbeat_ms: i64,
        max_seconds: i64,
    ) -> Result<reqwest::Response, ClientError> {
        let mut q = vec![
            ("since", since.to_string()),
            ("heartbeatMs", heartbeat_ms.to_string()),
        ];
        if !types.is_empty() {
            q.push(("types", types.to_string()));
        }
        if max_seconds > 0 {
            q.push(("maxSeconds", max_seconds.to_string()));
        }
        let url = format!("{}/v1/stream", self.base_url);
        let qref: Vec<(&str, &str)> = q.iter().map(|(k, v)| (*k, v.as_str())).collect();
        let resp = self
            .auth(self.stream_http.get(url))
            .query(&qref)
            .send()
            .await?;
        let status = resp.status();
        if !status.is_success() {
            let text = resp.text().await.unwrap_or_default();
            return Err(parse_error(status.as_u16(), &text));
        }
        Ok(resp)
    }
}

// ---------------------------------------------------------------------------
// DaemonClient
// ---------------------------------------------------------------------------

#[derive(Clone)]
pub struct DaemonClient {
    pub discovery: DaemonDiscovery,
    pub base_url: String,
    token: String,
    http: reqwest::Client,
    stream_http: reqwest::Client,
}

impl DaemonClient {
    pub fn from_env() -> Result<Self, ClientError> {
        Self::from_discovery(&default_daemon_discovery())
    }

    pub fn from_discovery(path: &Path) -> Result<Self, ClientError> {
        let discovery: DaemonDiscovery = load_json(path)?;
        Self::new(discovery)
    }

    pub fn new(discovery: DaemonDiscovery) -> Result<Self, ClientError> {
        let http = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(2))
            .timeout(Duration::from_secs(40))
            .build()?;
        let stream_http = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(2))
            .build()?;
        let base_url = discovery.base_url();
        let token = discovery.token.clone();
        Ok(Self {
            discovery,
            base_url,
            token,
            http,
            stream_http,
        })
    }

    fn auth(&self, builder: reqwest::RequestBuilder) -> reqwest::RequestBuilder {
        builder.bearer_auth(&self.token)
    }

    async fn get(&self, path: &str, query: &[(&str, String)]) -> Result<Value, ClientError> {
        let url = format!("{}{}", self.base_url, path);
        let mut req = self.auth(self.http.get(url));
        let q: Vec<(&str, &str)> = query.iter().map(|(k, v)| (*k, v.as_str())).collect();
        if !q.is_empty() {
            req = req.query(&q);
        }
        decode_response(req.send().await?).await
    }

    pub async fn health(&self) -> Result<Value, ClientError> {
        self.get("/v1/health", &[]).await
    }

    pub async fn sessions(&self) -> Result<Value, ClientError> {
        self.get("/v1/sessions", &[]).await
    }

    pub async fn refresh_sessions(&self) -> Result<Value, ClientError> {
        let url = format!("{}/v1/sessions/refresh", self.base_url);
        let resp = self.auth(self.http.post(url)).send().await?;
        decode_response(resp).await
    }

    pub async fn tools(
        &self,
        profile: Option<&str>,
        include: &[String],
        exclude: &[String],
    ) -> Result<Value, ClientError> {
        let mut q = Vec::new();
        if let Some(p) = profile {
            q.push(("profile", p.to_string()));
        }
        if !include.is_empty() {
            q.push(("include", include.join(",")));
        }
        if !exclude.is_empty() {
            q.push(("exclude", exclude.join(",")));
        }
        self.get("/v1/tools", &q).await
    }

    pub async fn tool_describe(&self, name: &str) -> Result<Value, ClientError> {
        self.get(&format!("/v1/tools/{}", enc(name)), &[]).await
    }

    pub async fn search(
        &self,
        query: &str,
        category: Option<&str>,
        limit: Option<usize>,
        profile: Option<&str>,
        include: &[String],
        exclude: &[String],
    ) -> Result<Value, ClientError> {
        let mut q = vec![("q", query.to_string())];
        if let Some(c) = category {
            q.push(("category", c.to_string()));
        }
        if let Some(l) = limit {
            q.push(("limit", l.to_string()));
        }
        if let Some(p) = profile {
            q.push(("profile", p.to_string()));
        }
        if !include.is_empty() {
            q.push(("include", include.join(",")));
        }
        if !exclude.is_empty() {
            q.push(("exclude", exclude.join(",")));
        }
        self.get("/v1/tools/search", &q).await
    }

    pub async fn tool_call(&self, req: &ToolCallRequest) -> Result<ToolResult, ClientError> {
        let url = format!("{}/v1/tools/call", self.base_url);
        let resp = self.auth(self.http.post(url)).json(req).send().await?;
        let value = decode_response(resp).await?;
        serde_json::from_value(value)
            .map_err(|e| ClientError::Parse(format!("invalid ToolResult: {e}")))
    }

    pub async fn events(
        &self,
        since: i64,
        types: &str,
        timeout_ms: i64,
        max: i64,
    ) -> Result<Value, ClientError> {
        self.events_session(None, since, types, timeout_ms, max)
            .await
    }

    pub async fn events_session(
        &self,
        session: Option<&str>,
        since: i64,
        types: &str,
        timeout_ms: i64,
        max: i64,
    ) -> Result<Value, ClientError> {
        let mut q = vec![
            ("since", since.to_string()),
            ("timeoutMs", timeout_ms.to_string()),
            ("max", max.to_string()),
        ];
        if !types.is_empty() {
            q.push(("types", types.to_string()));
        }
        if let Some(s) = session {
            q.push(("session", s.to_string()));
        }
        self.get("/v1/events", &q).await
    }

    pub async fn open_stream(
        &self,
        since: i64,
        types: &str,
        heartbeat_ms: i64,
        max_seconds: i64,
    ) -> Result<reqwest::Response, ClientError> {
        self.open_stream_session(None, since, types, heartbeat_ms, max_seconds)
            .await
    }

    pub async fn open_stream_session(
        &self,
        session: Option<&str>,
        since: i64,
        types: &str,
        heartbeat_ms: i64,
        max_seconds: i64,
    ) -> Result<reqwest::Response, ClientError> {
        let mut q = vec![
            ("since", since.to_string()),
            ("heartbeatMs", heartbeat_ms.to_string()),
        ];
        if !types.is_empty() {
            q.push(("types", types.to_string()));
        }
        if max_seconds > 0 {
            q.push(("maxSeconds", max_seconds.to_string()));
        }
        if let Some(s) = session {
            q.push(("session", s.to_string()));
        }
        let url = format!("{}/v1/stream", self.base_url);
        let qref: Vec<(&str, &str)> = q.iter().map(|(k, v)| (*k, v.as_str())).collect();
        let resp = self
            .auth(self.stream_http.get(url))
            .query(&qref)
            .send()
            .await?;
        let status = resp.status();
        if !status.is_success() {
            let text = resp.text().await.unwrap_or_default();
            return Err(parse_error(status.as_u16(), &text));
        }
        Ok(resp)
    }
}

// ---------------------------------------------------------------------------
// Daemon auto-start
// ---------------------------------------------------------------------------

fn resolve_daemon_bin() -> Option<PathBuf> {
    if let Ok(p) = std::env::var("MINDUCTOR_DAEMON_BIN") {
        if !p.is_empty() {
            let pb = PathBuf::from(p);
            if pb.is_file() {
                return Some(pb);
            }
            return None;
        }
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            let sibling = dir.join("minductord");
            if sibling.is_file() {
                return Some(sibling);
            }
        }
    }
    if let Ok(path) = std::env::var("PATH") {
        for dir in std::env::split_paths(&path) {
            let cand = dir.join("minductord");
            if cand.is_file() {
                return Some(cand);
            }
        }
    }
    None
}

/// Ensure a daemon is running, spawning `minductord` if needed.
pub async fn ensure_daemon() -> Result<DaemonClient, ClientError> {
    let disc_path = default_daemon_discovery();
    if let Ok(client) = DaemonClient::from_discovery(&disc_path) {
        if let Ok(v) = client.health().await {
            if v.get("ok").and_then(|x| x.as_bool()).unwrap_or(false) {
                return Ok(client);
            }
        }
    }

    let bin = resolve_daemon_bin().ok_or_else(|| {
        ClientError::Discovery(
            "minductord binary not found (set MINDUCTOR_DAEMON_BIN or build workspace)".to_string(),
        )
    })?;
    let log_path = daemon_log_path();
    if let Some(parent) = log_path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let log = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&log_path)
        .map_err(|e| {
            ClientError::Io(format!(
                "cannot open daemon log {}: {e}",
                log_path.display()
            ))
        })?;
    let log_err = log
        .try_clone()
        .map_err(|e| ClientError::Io(format!("cannot clone log handle: {e}")))?;
    let child = std::process::Command::new(&bin)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::from(log))
        .stderr(std::process::Stdio::from(log_err))
        .spawn()
        .map_err(|e| {
            ClientError::Io(format!(
                "failed to spawn {}: {e} (log: {})",
                bin.display(),
                log_path.display()
            ))
        })?;
    let mut child = child;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(8);
    loop {
        if let Ok(Some(status)) = child.try_wait() {
            // One last discovery check in case another instance won the race.
            if let Ok(client) = DaemonClient::from_discovery(&disc_path) {
                if client.health().await.is_ok() {
                    return Ok(client);
                }
            }
            return Err(ClientError::Io(format!(
                "daemon exited early with {status} (log: {})",
                log_path.display()
            )));
        }
        if let Ok(client) = DaemonClient::from_discovery(&disc_path) {
            if let Ok(v) = client.health().await {
                if v.get("ok").and_then(|x| x.as_bool()).unwrap_or(false) {
                    return Ok(client);
                }
            }
        }
        if tokio::time::Instant::now() >= deadline {
            return Err(ClientError::Io(format!(
                "timed out waiting for daemon discovery {} (log: {})",
                disc_path.display(),
                log_path.display()
            )));
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
}
