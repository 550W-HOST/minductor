//! Daemon-side event hub: single upstream mod stream fan-out to many subscribers.
//!
//! The hub keeps a bounded ring buffer in memory and lets each `/v1/stream`
//! subscriber replay from its own cursor. Slow consumers therefore never block
//! the upstream mod connection; if they fall behind the ring they receive a
//! `stream.gap` event and jump to the oldest retained event.

use bytes::Bytes;
use futures_util::StreamExt;
use minductor_client::ModClient;
use serde_json::{json, Value};
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tokio::sync::{mpsc, watch};

const MAX_EVENTS: usize = 4096;

#[derive(Clone, Debug)]
struct StoredEvent {
    seq: i64,
    typ: String,
    value: Value,
}

#[derive(Default)]
struct HubState {
    session_id: Option<String>,
    session_generation: u64,
    events: VecDeque<StoredEvent>,
    latest_seq: i64,
    oldest_seq: i64,
    last_tick: i64,
    upstream_connected: bool,
    upstream_error: Option<String>,
    removed: bool,
}

pub struct EventHub {
    state: Mutex<HubState>,
    version: watch::Sender<u64>,
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

fn parse_types(raw: &str) -> Vec<String> {
    raw.split(',')
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect()
}

fn matches_types(types: &[String], typ: &str) -> bool {
    if types.is_empty() {
        return true;
    }
    for pattern in types {
        if pattern == "*" || pattern == typ {
            return true;
        }
        if let Some(prefix) = pattern.strip_suffix('*') {
            if typ.starts_with(prefix) {
                return true;
            }
        }
    }
    false
}

impl EventHub {
    pub fn new() -> Arc<Self> {
        let (tx, _rx) = watch::channel(0u64);
        Arc::new(Self {
            state: Mutex::new(HubState::default()),
            version: tx,
        })
    }

    fn bump(&self) {
        self.version.send_modify(|v| *v = v.wrapping_add(1));
    }

    pub fn subscribe(&self) -> watch::Receiver<u64> {
        self.version.subscribe()
    }

    pub fn set_upstream_status(&self, connected: bool, error: Option<String>) {
        {
            let mut st = self.state.lock().unwrap();
            if st.upstream_connected == connected && st.upstream_error == error {
                return;
            }
            st.upstream_connected = connected;
            st.upstream_error = error;
        }
        self.bump();
    }

    /// Identify the current mod session. A session change resets the ring
    /// buffer (mod seq restarts at 1) and wakes subscribers so they can emit a
    /// `stream.gap`/new-session notice.
    pub fn set_session(&self, session: impl Into<String>) -> bool {
        let session = session.into();
        {
            let mut st = self.state.lock().unwrap();
            if st.session_id.as_deref() == Some(session.as_str()) {
                return false;
            }
            st.session_id = Some(session);
            st.session_generation = st.session_generation.wrapping_add(1);
            st.events.clear();
            st.latest_seq = 0;
            st.oldest_seq = 0;
            st.last_tick = -1;
        }
        self.bump();
        true
    }

    pub fn latest_seq(&self) -> i64 {
        self.state.lock().unwrap().latest_seq
    }

    pub fn snapshot_status(&self) -> Value {
        let st = self.state.lock().unwrap();
        json!({
            "sessionId": st.session_id,
            "sessionGeneration": st.session_generation,
            "latestSeq": st.latest_seq,
            "oldestSeq": st.oldest_seq,
            "buffered": st.events.len(),
            "upstreamConnected": st.upstream_connected,
            "upstreamError": st.upstream_error,
            "removed": st.removed,
        })
    }

    /// Mark this hub as belonging to a removed bridge; active SSE subscribers
    /// terminate and status reflects the removal.
    pub fn mark_removed(&self) {
        {
            let mut st = self.state.lock().unwrap();
            st.removed = true;
            st.upstream_connected = false;
            st.upstream_error = Some("bridge session removed".to_string());
        }
        self.bump();
    }

    pub fn ingest(&self, mut event: Value) {
        let seq = event.get("seq").and_then(|v| v.as_i64()).unwrap_or(0);
        if seq <= 0 {
            return;
        }
        let typ = event
            .get("type")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let tick = event.get("tick").and_then(|v| v.as_i64()).unwrap_or(-1);
        {
            let mut st = self.state.lock().unwrap();
            if seq <= st.latest_seq {
                return;
            }
            let session = st.session_id.clone();
            if let Some(session) = session {
                if let Some(obj) = event.as_object_mut() {
                    obj.insert("sessionId".to_string(), json!(session));
                }
            }
            st.events.push_back(StoredEvent {
                seq,
                typ,
                value: event,
            });
            while st.events.len() > MAX_EVENTS {
                st.events.pop_front();
            }
            st.latest_seq = st.latest_seq.max(seq);
            st.oldest_seq = st.events.front().map(|e| e.seq).unwrap_or(0);
            if tick >= 0 {
                st.last_tick = tick;
            }
        }
        self.bump();
    }

    /// Batch/cursor read with long-poll wait, matching the mod's `/v1/events`
    /// semantics while serving from daemon memory.
    pub async fn batch(&self, since: i64, types_raw: &str, timeout_ms: i64, max: i64) -> Value {
        let types = parse_types(types_raw);
        let max = max.clamp(1, 500);
        let deadline = Instant::now() + Duration::from_millis(timeout_ms.clamp(0, 30000) as u64);
        let mut rx = self.version.subscribe();
        let initial = {
            let st = self.state.lock().unwrap();
            (
                if since < 0 { st.latest_seq } else { since },
                st.session_generation,
            )
        };
        let mut cursor = initial.0;
        let mut generation = initial.1;
        loop {
            let result = {
                let st = self.state.lock().unwrap();
                let session_changed = st.session_generation != generation;
                if session_changed {
                    generation = st.session_generation;
                    cursor = 0;
                }
                let oldest = st.oldest_seq;
                let gap = session_changed || (oldest > 0 && cursor < oldest - 1);
                let removed = st.removed;
                let mut matched: Vec<&StoredEvent> = st
                    .events
                    .iter()
                    .filter(|e| e.seq > cursor && matches_types(&types, &e.typ))
                    .collect();
                let more = matched.len() > max as usize;
                matched.truncate(max as usize);
                if !matched.is_empty() {
                    let events: Vec<Value> = matched.iter().map(|e| e.value.clone()).collect();
                    let count = events.len();
                    let out = json!({
                        "ok": true,
                        "sessionId": st.session_id,
                        "sessionGeneration": st.session_generation,
                        "latestSeq": st.latest_seq,
                        "oldestSeq": st.oldest_seq,
                        "since": cursor,
                        "gap": gap,
                        "count": count,
                        "more": more,
                        "upstreamConnected": st.upstream_connected,
                        "upstreamError": st.upstream_error,
                        "removed": removed,
                        "events": events,
                    });
                    Some((out, cursor))
                } else {
                    None
                }
            };
            if let Some((out, _)) = result {
                return out;
            }
            if Instant::now() >= deadline {
                let st = self.state.lock().unwrap();
                let oldest = st.oldest_seq;
                let gap = oldest > 0 && cursor < oldest - 1;
                return json!({
                    "ok": true,
                    "sessionId": st.session_id,
                    "sessionGeneration": st.session_generation,
                    "latestSeq": st.latest_seq,
                    "oldestSeq": oldest,
                    "since": cursor,
                    "gap": gap,
                    "count": 0,
                    "more": false,
                    "upstreamConnected": st.upstream_connected,
                    "upstreamError": st.upstream_error,
                    "events": [],
                });
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            let wait = remaining.min(Duration::from_millis(1000));
            tokio::select! {
                _ = rx.changed() => {}
                _ = tokio::time::sleep(wait) => {}
            }
            // If new events were filtered out, advance cursor to latest to avoid
            // repeatedly scanning them.
            let st = self.state.lock().unwrap();
            if st.session_generation == generation && cursor < st.latest_seq {
                let has_match = st
                    .events
                    .iter()
                    .any(|e| e.seq > cursor && matches_types(&types, &e.typ));
                if !has_match {
                    cursor = st.latest_seq;
                }
            }
        }
    }

    fn stream_line(value: &Value) -> Bytes {
        let mut line = serde_json::to_string(value).unwrap_or_else(|_| "{}".to_string());
        line.push('\n');
        Bytes::from(line)
    }

    /// Spawn a per-client stream writer reading from the shared ring buffer.
    pub fn spawn_stream(
        self: &Arc<Self>,
        since: i64,
        types_raw: &str,
        heartbeat_ms: i64,
        max_seconds: i64,
    ) -> mpsc::Receiver<Result<Bytes, std::io::Error>> {
        let hub = self.clone();
        let types = Arc::new(parse_types(types_raw));
        let (tx, rx) = mpsc::channel(32);
        tokio::spawn(async move {
            let mut ver = hub.subscribe();
            let started = Instant::now();
            let heartbeat = Duration::from_millis(heartbeat_ms.clamp(100, 60000) as u64);
            let max_duration = if max_seconds > 0 {
                Some(Duration::from_secs(max_seconds as u64))
            } else {
                None
            };
            let (mut cursor, mut last_session) = {
                let st = hub.state.lock().unwrap();
                (
                    if since < 0 { st.latest_seq } else { since },
                    st.session_id.clone(),
                )
            };
            let mut last_write = Instant::now();
            loop {
                if let Some(limit) = max_duration {
                    if started.elapsed() >= limit {
                        return;
                    }
                }
                let snapshot = {
                    let st = hub.state.lock().unwrap();
                    (
                        st.session_id.clone(),
                        st.latest_seq,
                        st.oldest_seq,
                        st.last_tick,
                        st.session_generation,
                        st.removed,
                        st.events
                            .iter()
                            .filter(|e| e.seq > cursor && matches_types(&types, &e.typ))
                            .cloned()
                            .collect::<Vec<StoredEvent>>(),
                    )
                };
                let (session, latest, oldest, tick, generation, removed, matched) = snapshot;
                if removed {
                    return;
                }
                if session != last_session {
                    let previous = last_session.take();
                    last_session = session.clone();
                    let gap = json!({
                        "seq": latest,
                        "ts": now_ms(),
                        "tick": tick,
                        "type": "stream.gap",
                        "sessionId": session,
                        "data": {
                            "reason": "session_changed",
                            "previousSessionId": previous,
                            "oldestSeq": oldest,
                            "latestSeq": latest,
                            "requestedSince": cursor,
                            "generation": generation,
                        }
                    });
                    if tx.send(Ok(Self::stream_line(&gap))).await.is_err() {
                        return;
                    }
                    cursor = 0;
                    last_write = Instant::now();
                    continue;
                }
                if oldest > 0 && cursor < oldest - 1 {
                    let gap = json!({
                        "seq": oldest - 1,
                        "ts": now_ms(),
                        "tick": tick,
                        "type": "stream.gap",
                        "sessionId": session,
                        "data": {
                            "reason": "buffer_overflow",
                            "oldestSeq": oldest,
                            "requestedSince": cursor,
                            "generation": generation,
                        }
                    });
                    if tx.send(Ok(Self::stream_line(&gap))).await.is_err() {
                        return;
                    }
                    cursor = oldest - 1;
                    last_write = Instant::now();
                    continue;
                }
                if !matched.is_empty() {
                    let mut bytes: Vec<u8> = Vec::new();
                    for event in matched {
                        if event.seq <= cursor {
                            continue;
                        }
                        if let Ok(mut line) = serde_json::to_string(&event.value) {
                            line.push('\n');
                            bytes.extend_from_slice(line.as_bytes());
                        }
                        cursor = event.seq;
                    }
                    if !bytes.is_empty() {
                        if tx.send(Ok(Bytes::from(bytes))).await.is_err() {
                            return;
                        }
                        last_write = Instant::now();
                    }
                    continue;
                }
                if cursor < latest {
                    cursor = latest;
                }
                let now = Instant::now();
                if let Some(limit) = max_duration {
                    if now.duration_since(started) >= limit {
                        return;
                    }
                }
                if now.duration_since(last_write) >= heartbeat {
                    let hb = json!({
                        "seq": latest,
                        "ts": now_ms(),
                        "tick": tick,
                        "type": "heartbeat",
                        "sessionId": session,
                        "data": {}
                    });
                    if tx.send(Ok(Self::stream_line(&hb))).await.is_err() {
                        return;
                    }
                    last_write = now;
                    continue;
                }
                let mut wait = heartbeat.saturating_sub(now.duration_since(last_write));
                if let Some(limit) = max_duration {
                    wait = wait.min(limit.saturating_sub(now.duration_since(started)));
                }
                if wait.is_zero() {
                    continue;
                }
                tokio::select! {
                    _ = ver.changed() => {}
                    _ = tokio::time::sleep(wait) => {}
                }
            }
        });
        rx
    }
}

/// Single upstream task for one bridge discovery file: keeps one mod
/// `/v1/stream` connection alive and feeds the daemon hub. Reconnects with
/// backoff and resets on session change.
pub async fn run_upstream_for_path(hub: Arc<EventHub>, path: std::path::PathBuf) {
    let mut backoff_ms: u64 = 500;
    let mut session_for_cursor: Option<String> = None;
    loop {
        let client = match ModClient::from_discovery(&path) {
            Ok(c) => c,
            Err(e) => {
                hub.set_upstream_status(false, Some(e.to_string()));
                tokio::time::sleep(Duration::from_millis(backoff_ms)).await;
                backoff_ms = (backoff_ms * 2).min(5000);
                continue;
            }
        };
        let session = client.discovery.session_id.clone();
        let changed = hub.set_session(session.clone());
        let since = if changed || session_for_cursor.as_deref() != Some(session.as_str()) {
            session_for_cursor = Some(session.clone());
            0
        } else {
            hub.latest_seq()
        };
        match client.open_stream(since, "", 10000, 0).await {
            Ok(resp) => {
                hub.set_upstream_status(true, None);
                backoff_ms = 500;
                let mut stream = resp.bytes_stream();
                let mut buf: Vec<u8> = Vec::new();
                let mut reason = "mod stream closed".to_string();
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
                                if let Ok(value) = serde_json::from_str::<Value>(trimmed) {
                                    let typ =
                                        value.get("type").and_then(|v| v.as_str()).unwrap_or("");
                                    if typ == "heartbeat" {
                                        continue;
                                    }
                                    hub.ingest(value);
                                }
                            }
                        }
                        Err(e) => {
                            reason = e.to_string();
                            break;
                        }
                    }
                }
                hub.set_upstream_status(false, Some(reason));
            }
            Err(e) => {
                hub.set_upstream_status(false, Some(e.to_string()));
            }
        }
        tokio::time::sleep(Duration::from_millis(backoff_ms)).await;
        backoff_ms = (backoff_ms * 2).min(5000);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ev(seq: i64, typ: &str) -> Value {
        json!({"seq": seq, "ts": seq * 1000, "tick": seq * 10, "type": typ, "data": {"seq": seq}})
    }

    #[test]
    fn session_reset_clears_ring_and_bumps_generation() {
        let hub = EventHub::new();
        assert!(hub.set_session("s1"));
        hub.ingest(ev(1, "world.load"));
        hub.ingest(ev(2, "op.created"));
        assert_eq!(hub.latest_seq(), 2);
        let before = hub.snapshot_status();
        assert_eq!(before["sessionId"], "s1");
        assert_eq!(before["buffered"], 2);
        assert!(!hub.set_session("s1"));
        assert!(hub.set_session("s2"));
        let after = hub.snapshot_status();
        assert_eq!(after["sessionId"], "s2");
        assert_eq!(after["latestSeq"], 0);
        assert_eq!(after["buffered"], 0);
        assert!(
            after["sessionGeneration"].as_u64().unwrap()
                > before["sessionGeneration"].as_u64().unwrap()
        );
        // New session seq restarts from 1.
        hub.ingest(ev(1, "world.load"));
        let st = hub.snapshot_status();
        assert_eq!(st["latestSeq"], 1);
        assert_eq!(st["oldestSeq"], 1);
    }

    #[test]
    fn ring_overflow_advances_oldest_and_keeps_bounded() {
        let hub = EventHub::new();
        hub.set_session("s");
        for i in 1..=(MAX_EVENTS as i64 + 100) {
            hub.ingest(ev(i, "tick"));
        }
        let st = hub.snapshot_status();
        assert_eq!(st["buffered"], MAX_EVENTS);
        assert_eq!(st["latestSeq"], MAX_EVENTS as i64 + 100);
        assert_eq!(st["oldestSeq"], 101);
    }

    #[test]
    fn ingest_adds_session_id_and_ignores_duplicates() {
        let hub = EventHub::new();
        hub.set_session("abc");
        hub.ingest(ev(1, "world.load"));
        hub.ingest(ev(1, "world.load"));
        hub.ingest(ev(2, "op.created"));
        let st = hub.snapshot_status();
        assert_eq!(st["latestSeq"], 2);
        assert_eq!(st["buffered"], 2);
    }

    #[tokio::test]
    async fn batch_supports_filters_since_and_gap() {
        let hub = EventHub::new();
        hub.set_session("sess");
        hub.ingest(ev(1, "op.created"));
        hub.ingest(ev(2, "block.built"));
        hub.ingest(ev(3, "op.progress"));
        // since=0 replays all
        let all = hub.batch(0, "", 0, 100).await;
        assert_eq!(all["count"], 3);
        assert_eq!(all["sessionId"], "sess");
        assert_eq!(all["gap"], false);
        // type filter op.*
        let ops = hub.batch(0, "op.*", 0, 100).await;
        assert_eq!(ops["count"], 2);
        assert_eq!(ops["events"][0]["type"], "op.created");
        // since=-1 means only new events
        let none = hub.batch(-1, "", 30, 100).await;
        assert_eq!(none["count"], 0);
        assert_eq!(none["since"], 3);
        // max + more
        let limited = hub.batch(0, "op.*", 0, 1).await;
        assert_eq!(limited["count"], 1);
        assert_eq!(limited["more"], true);
        // simulate overflow gap by manually setting old events beyond ring
        for i in 4..=(MAX_EVENTS as i64 + 5) {
            hub.ingest(ev(i, "filler"));
        }
        let gap = hub.batch(0, "filler", 0, 10).await;
        assert_eq!(gap["gap"], true);
        assert_eq!(gap["oldestSeq"], 6);
    }

    #[tokio::test]
    async fn two_stream_subscribers_receive_events_independently() {
        let hub = EventHub::new();
        hub.set_session("stream-s");
        hub.ingest(ev(1, "world.load"));
        let mut r1 = hub.spawn_stream(0, "", 200, 1);
        let mut r2 = hub.spawn_stream(0, "op.*", 200, 1);
        hub.ingest(ev(2, "op.created"));
        hub.ingest(ev(3, "block.built"));
        let c1 = tokio::time::timeout(Duration::from_millis(800), r1.recv())
            .await
            .expect("subscriber 1 timed out")
            .expect("subscriber 1 closed")
            .expect("bytes");
        let text1 = String::from_utf8_lossy(&c1);
        assert!(text1.contains("world.load"));
        let c2 = tokio::time::timeout(Duration::from_millis(800), r2.recv())
            .await
            .expect("subscriber 2 timed out")
            .expect("subscriber 2 closed")
            .expect("bytes");
        let text2 = String::from_utf8_lossy(&c2);
        assert!(text2.contains("op.created"));
        assert!(!text2.contains("block.built"));
    }
}
