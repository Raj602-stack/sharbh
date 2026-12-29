//! Agent Client Protocol (`srx acp`) JSON-RPC 2.0 server over NDJSON `stdin`/`stdout`.
//!
//! Enables external ACP hosts (Zed, JetBrains, Android Studio, VS Code) to drive Sharbh
//! directly with plan mode, session forking, slash commands, MCP, browser, and sandbox support.

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::io::{self, BufRead, BufReader, Write};
use std::path::{Component, Path, PathBuf};

/// Maximum byte size accepted for one JSON-RPC line (`1 MiB`).
pub const MAX_ACP_LINE_BYTES: usize = 1_048_576;
/// Maximum concurrent live sessions tracked by [`AcpServer`].
pub const MAX_ACP_SESSIONS: usize = 256;
/// Maximum additional directories allowed per session (`config.add_dirs + request addDirs`).
pub const MAX_ACP_ADD_DIRS: usize = 32;
/// Maximum UTF-8 byte length allowed for `cwd` or `addDirs` entries.
pub const MAX_ACP_PATH_BYTES: usize = 4_096;
/// Maximum UTF-8 byte length allowed for a prompt string.
pub const MAX_ACP_PROMPT_BYTES: usize = 512 * 1024;
/// Maximum UTF-8 byte length allowed for a browser navigation URL.
pub const MAX_ACP_URL_BYTES: usize = 4_096;

use srx_proto::is_invisible_or_control as is_unsafe_acp_char;

fn is_unsafe_prompt_char(c: char) -> bool {
    c == '\0' || srx_proto::is_invisible_format(c)
}

fn validate_acp_path(field: &str, raw: &str) -> Result<String, String> {
    if raw.trim().is_empty() {
        return Err(format!("{field} must not be empty"));
    }
    if raw.len() > MAX_ACP_PATH_BYTES {
        return Err(format!("{field} exceeds {MAX_ACP_PATH_BYTES} bytes"));
    }
    if raw.chars().any(is_unsafe_acp_char) {
        return Err(format!(
            "{field} contains forbidden control or BiDi characters"
        ));
    }
    if Path::new(raw)
        .components()
        .any(|c| matches!(c, Component::ParentDir))
    {
        return Err(format!("{field} must not contain '..' traversal"));
    }
    Ok(raw.to_owned())
}

fn validate_acp_slug(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 64 {
        return Err("slug must be 1..=64 bytes".to_owned());
    }
    if !trimmed
        .bytes()
        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'_')
    {
        return Err(
            "slug must contain only lowercase ASCII letters, digits, '-', or '_'".to_owned(),
        );
    }
    Ok(trimmed.to_owned())
}

fn validate_acp_profile(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 64 {
        return Err("profile must be 1..=64 bytes".to_owned());
    }
    if !trimmed
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        return Err("profile must contain only ASCII letters, digits, '-', or '_'".to_owned());
    }
    Ok(trimmed.to_owned())
}

fn validate_acp_thinking_level(raw: &str) -> Result<String, String> {
    let norm = raw.trim().to_ascii_lowercase();
    if matches!(
        norm.as_str(),
        "off" | "minimal" | "low" | "medium" | "high" | "xhigh"
    ) {
        Ok(norm)
    } else {
        Err(format!("Unsupported thinkingLevel '{raw}'"))
    }
}

fn validate_acp_http_url(raw: &str) -> Result<(), String> {
    if raw.trim().is_empty() {
        return Err("url must not be empty".to_owned());
    }
    if raw.len() > MAX_ACP_URL_BYTES {
        return Err(format!("url exceeds {MAX_ACP_URL_BYTES} bytes"));
    }
    if raw.chars().any(is_unsafe_acp_char) {
        return Err("url contains forbidden control or BiDi characters".to_owned());
    }
    let lower = raw.to_ascii_lowercase();
    let rest = if let Some(r) = lower.strip_prefix("https://") {
        r
    } else if let Some(r) = lower.strip_prefix("http://") {
        r
    } else {
        return Err("url must use http:// or https:// scheme".to_owned());
    };
    let host = rest.split(['/', '?', '#']).next().unwrap_or("");
    if host.is_empty() {
        return Err("url must include a non-empty host".to_owned());
    }
    Ok(())
}

/// Reads at most `max_bytes` into `buf` until `\n` or EOF.
/// Returns `Ok(None)` on clean EOF, `Ok(Some(false))` for normal lines,
/// and `Ok(Some(true))` after discarding the remainder of an oversized line.
fn read_bounded_line<R: BufRead>(
    br: &mut R,
    buf: &mut Vec<u8>,
    max_bytes: usize,
) -> io::Result<Option<bool>> {
    buf.clear();
    let mut oversized = false;
    let mut saw_any = false;
    loop {
        let available = br.fill_buf()?;
        if available.is_empty() {
            return if saw_any {
                Ok(Some(oversized))
            } else {
                Ok(None)
            };
        }
        saw_any = true;
        if let Some(pos) = available.iter().position(|&b| b == b'\n') {
            let chunk = &available[..=pos];
            if !oversized {
                if buf.len().saturating_add(chunk.len()) <= max_bytes.saturating_add(1) {
                    buf.extend_from_slice(chunk);
                } else {
                    oversized = true;
                    buf.clear();
                }
            }
            let consumed = pos + 1;
            br.consume(consumed);
            return Ok(Some(oversized));
        }
        let chunk_len = available.len();
        if !oversized {
            if buf.len().saturating_add(chunk_len) <= max_bytes.saturating_add(1) {
                buf.extend_from_slice(available);
            } else {
                oversized = true;
                buf.clear();
            }
        }
        br.consume(chunk_len);
    }
}

/// JSON-RPC error code: parse error.
pub const JSONRPC_PARSE_ERROR: i32 = -32700;

fn is_valid_confined_rel_path(path: &str) -> bool {
    !path.is_empty()
        && path.len() <= 4096
        && path.trim() == path
        && !path.starts_with(['/', '\\'])
        && !path.contains(['\\', ':'])
        && !path.chars().any(srx_proto::is_invisible_or_control)
        && !path
            .split('/')
            .any(|seg| seg.is_empty() || seg == "." || seg == "..")
}

fn is_valid_optional_worktree_id(raw: &str) -> bool {
    raw.is_empty()
        || (raw.len() <= 128
            && raw.trim() == raw
            && !raw.starts_with('-')
            && raw != "."
            && !raw.contains("..")
            && raw
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-')))
}

fn parse_optional_worktree_id(params: &Value) -> Result<String, &'static str> {
    match params.get("worktree_id") {
        None | Some(Value::Null) => Ok(String::new()),
        Some(Value::String(s)) if is_valid_optional_worktree_id(s) => Ok(s.clone()),
        _ => Err("invalid worktree_id"),
    }
}

fn parse_bounded_u64_param(
    params: &Value,
    key: &str,
    min: u64,
    max: u64,
    default: u64,
) -> Result<u64, String> {
    match params.get(key) {
        None | Some(Value::Null) => Ok(default),
        Some(v) => v
            .as_u64()
            .filter(|&n| (min..=max).contains(&n))
            .ok_or_else(|| format!("{key} must be an integer in {min}..={max}")),
    }
}
/// JSON-RPC error code: invalid request.
pub const JSONRPC_INVALID_REQUEST: i32 = -32600;
/// JSON-RPC error code: method not found.
pub const JSONRPC_METHOD_NOT_FOUND: i32 = -32601;
/// JSON-RPC error code: invalid params.
pub const JSONRPC_INVALID_PARAMS: i32 = -32602;
/// Official ACP error code: authentication required.
pub const ACP_ERR_AUTH_REQUIRED: i32 = -32001;
/// Official ACP error code: resource not found.
pub const ACP_ERR_RESOURCE_NOT_FOUND: i32 = -32002;
/// Official ACP error code: policy denied.
pub const ACP_ERR_POLICY_DENIED: i32 = -32003;
/// Official ACP error code: session busy.
pub const ACP_ERR_SESSION_BUSY: i32 = -32004;

fn push_acp_ag_ui_event(state_dir: &Path, event: srx_proto::AgUiSurfaceEvent) {
    let req = srx_proto::ProtocolSurfaceIngestReq {
        a2a_task: None,
        ag_ui_event: Some(event),
        lsp_diag: None,
    };
    let _ = crate::client::rpc_call::<_, srx_proto::ProtocolSurfaceSnapshotResp>(
        state_dir,
        srx_proto::SocketPlane::Client,
        srx_proto::CMD_PROTOCOL_SURFACE_INGEST,
        &req,
    );
}

/// Maps a daemon RPC error string to an official ACP JSON-RPC error code.
pub fn map_daemon_error_code(err: &str) -> i32 {
    let lower = err.to_ascii_lowercase();
    if lower.contains("auth") || lower.contains("unauthorized") {
        ACP_ERR_AUTH_REQUIRED
    } else if lower.contains("not found") || lower.contains("unknown") {
        ACP_ERR_RESOURCE_NOT_FOUND
    } else if lower.contains("denied") || lower.contains("policy") || lower.contains("forbidden") {
        ACP_ERR_POLICY_DENIED
    } else if lower.contains("busy") || lower.contains("in progress") {
        ACP_ERR_SESSION_BUSY
    } else {
        JSONRPC_INVALID_PARAMS
    }
}

/// Configuration passed when launching `srx acp`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AcpServerConfig {
    pub state_dir: Option<PathBuf>,
    pub sandbox: bool,
    pub add_dirs: Vec<PathBuf>,
}

/// Live session tracked by [`AcpServer`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AcpSessionState {
    pub session_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub daemon_session_id: Option<String>,
    pub cwd: String,
    pub mode: String,
    pub model: String,
    pub thinking_level: String,
    pub sandbox: bool,
    pub add_dirs: Vec<String>,
    pub cancelled: bool,
    pub turn_count: u32,
}

#[derive(Debug, Deserialize)]
struct JsonRpcIncoming {
    #[allow(dead_code)]
    jsonrpc: Option<String>,
    id: Option<Value>,
    method: String,
    #[serde(default)]
    params: Value,
}

/// Stateful NDJSON ACP server handler (supports official ACP v1 and legacy v2).
#[derive(Debug)]
pub struct AcpServer {
    config: AcpServerConfig,
    sessions: BTreeMap<String, AcpSessionState>,
    next_session_seq: u64,
    official_schema: bool,
}

impl AcpServer {
    /// Creates a new [`AcpServer`] with the supplied configuration.
    pub fn new(config: AcpServerConfig) -> Self {
        Self {
            config,
            sessions: BTreeMap::new(),
            next_session_seq: 1,
            official_schema: false,
        }
    }

    fn extract_prompt_text(val: Option<&Value>) -> Result<String, String> {
        let Some(raw) = val else {
            return Ok(String::new());
        };
        match raw {
            Value::String(s) => Ok(s.clone()),
            Value::Array(blocks) => {
                let mut parts = Vec::new();
                for block in blocks {
                    if block.get("type").and_then(Value::as_str) == Some("text")
                        && let Some(text) = block.get("text").and_then(Value::as_str)
                    {
                        parts.push(text);
                    }
                }
                Ok(parts.join("\n"))
            }
            _ => Err("prompt must be a string or ContentBlock array".to_owned()),
        }
    }

    fn alloc_session_id(&mut self) -> String {
        let id = format!("acp-{}", self.next_session_seq);
        self.next_session_seq = self.next_session_seq.saturating_add(1);
        id
    }

    fn ok_response(id: Option<Value>, result: Value) -> Value {
        json!({
            "jsonrpc": "2.0",
            "id": id.unwrap_or(Value::Null),
            "result": result,
        })
    }

    fn err_response(id: Option<Value>, code: i32, message: impl Into<String>) -> Value {
        json!({
            "jsonrpc": "2.0",
            "id": id.unwrap_or(Value::Null),
            "error": {
                "code": code,
                "message": message.into(),
            }
        })
    }

    /// Processes one NDJSON request line and returns zero or more NDJSON output lines
    /// (notifications followed by the JSON-RPC response).
    pub fn handle_line(&mut self, raw_line: &str) -> Vec<Value> {
        if raw_line.len() > MAX_ACP_LINE_BYTES {
            return vec![Self::err_response(
                None,
                JSONRPC_INVALID_REQUEST,
                format!("ACP frame exceeds {MAX_ACP_LINE_BYTES} bytes"),
            )];
        }
        // JSON-RPC 2.0: -32700 is only for invalid JSON; valid JSON that is not a
        // request object (for example `[]` or `{"id":1}`) is an Invalid Request.
        let raw: Value = match serde_json::from_str(raw_line) {
            Ok(v) => v,
            Err(e) => {
                return vec![Self::err_response(
                    None,
                    JSONRPC_PARSE_ERROR,
                    format!("Parse error: {e}"),
                )];
            }
        };
        let raw_id = raw.get("id").cloned();
        let req: JsonRpcIncoming = match serde_json::from_value(raw) {
            Ok(r) => r,
            Err(e) => {
                return vec![Self::err_response(
                    raw_id,
                    JSONRPC_INVALID_REQUEST,
                    format!("Invalid Request: {e}"),
                )];
            }
        };
        let id = req.id.clone();
        if req.jsonrpc.as_deref().is_some_and(|v| v != "2.0") {
            return vec![Self::err_response(
                id,
                JSONRPC_INVALID_REQUEST,
                "jsonrpc version must be '2.0'",
            )];
        }
        match req.method.as_str() {
            "initialize" => {
                if req
                    .params
                    .get("protocolVersion")
                    .and_then(Value::as_u64)
                    .is_some()
                {
                    self.official_schema = true;
                }
                if self.official_schema {
                    vec![Self::ok_response(
                        id,
                        json!({
                            "protocolVersion": srx_proto::ACP_PROTOCOL_VERSION,
                            "agentInfo": {
                                "name": "srx",
                                "title": "Sharbh",
                                "version": env!("CARGO_PKG_VERSION"),
                            },
                            "agentCapabilities": {
                                "loadSession": false,
                                "promptCapabilities": {
                                    "embeddedContext": true,
                                    "image": false,
                                    "audio": false,
                                },
                                "mcpCapabilities": {
                                    "http": true,
                                    "sse": false,
                                },
                            },
                            "_meta": {
                                "sharbh": {
                                    "planMode": true,
                                    "sessionFork": true,
                                    "slashCommands": true,
                                    "sandbox": true,
                                    "modes": ["Build", "Plan", "General", "Explore"],
                                }
                            }
                        }),
                    )]
                } else {
                    vec![Self::ok_response(
                        id,
                        json!({
                            "protocolVersion": "2.0",
                            "serverInfo": {
                                "name": "srx",
                                "version": env!("CARGO_PKG_VERSION"),
                            },
                            "capabilities": {
                                "planMode": true,
                                "sessionFork": true,
                                "slashCommands": true,
                                "mcp": true,
                                "browser": true,
                                "sandbox": true,
                                "settings": true,
                                "subagents": true,
                                "learn": true,
                                "schedules": true,
                                "modes": ["Build", "Plan", "General", "Explore"],
                            }
                        }),
                    )]
                }
            }
            "session/new" => {
                if self.sessions.len() >= MAX_ACP_SESSIONS {
                    return vec![Self::err_response(
                        id,
                        JSONRPC_INVALID_REQUEST,
                        format!("Maximum ACP session limit ({MAX_ACP_SESSIONS}) reached"),
                    )];
                }
                let raw_cwd = req.params.get("cwd").and_then(Value::as_str).unwrap_or(".");
                let cwd = match validate_acp_path("cwd", raw_cwd) {
                    Ok(c) => c,
                    Err(msg) => {
                        return vec![Self::err_response(id, JSONRPC_INVALID_PARAMS, msg)];
                    }
                };
                let mut add_dirs: Vec<String> = self
                    .config
                    .add_dirs
                    .iter()
                    .map(|p| p.to_string_lossy().into_owned())
                    .collect();
                if let Some(arr) = req.params.get("addDirs").and_then(Value::as_array) {
                    if add_dirs.len().saturating_add(arr.len()) > MAX_ACP_ADD_DIRS {
                        return vec![Self::err_response(
                            id,
                            JSONRPC_INVALID_PARAMS,
                            format!("addDirs exceeds limit of {MAX_ACP_ADD_DIRS}"),
                        )];
                    }
                    for v in arr {
                        let Some(s) = v.as_str() else {
                            return vec![Self::err_response(
                                id,
                                JSONRPC_INVALID_PARAMS,
                                "addDirs entries must be strings",
                            )];
                        };
                        match validate_acp_path("addDirs", s) {
                            Ok(clean) => add_dirs.push(clean),
                            Err(msg) => {
                                return vec![Self::err_response(id, JSONRPC_INVALID_PARAMS, msg)];
                            }
                        }
                    }
                }
                let requested_sandbox = req.params.get("sandbox").and_then(Value::as_bool);
                if self.config.sandbox && requested_sandbox == Some(false) {
                    return vec![Self::err_response(
                        id,
                        JSONRPC_INVALID_PARAMS,
                        "Cannot disable server-enforced sandbox",
                    )];
                }
                let sandbox = self.config.sandbox || requested_sandbox.unwrap_or(false);
                let sid = self.alloc_session_id();
                let daemon_session_id = self.config.state_dir.as_ref().and_then(|dir| {
                    crate::client::rpc_call::<_, srx_proto::ChatSessionRecord>(
                        dir,
                        srx_proto::SocketPlane::Client,
                        srx_proto::CMD_CHAT_SESSION_CREATE,
                        &srx_proto::ChatSessionCreateReq {
                            agent_mode: Some("Build".to_owned()),
                            ..Default::default()
                        },
                    )
                    .ok()
                    .map(|rec| rec.session_id)
                });
                self.sessions.insert(
                    sid.clone(),
                    AcpSessionState {
                        session_id: sid.clone(),
                        daemon_session_id,
                        cwd,
                        mode: "Build".to_owned(),
                        model: "local-default".to_owned(),
                        thinking_level: "high".to_owned(),
                        sandbox,
                        add_dirs,
                        cancelled: false,
                        turn_count: 0,
                    },
                );
                vec![Self::ok_response(
                    id,
                    json!({
                        "sessionId": sid,
                        "mode": "Build",
                        "sandbox": sandbox,
                    }),
                )]
            }
            "session/prompt" => {
                let Some(sid) = req.params.get("sessionId").and_then(Value::as_str) else {
                    return vec![Self::err_response(
                        id,
                        JSONRPC_INVALID_PARAMS,
                        "Missing sessionId",
                    )];
                };
                let prompt = match Self::extract_prompt_text(req.params.get("prompt")) {
                    Ok(p) => p,
                    Err(msg) => {
                        return vec![Self::err_response(id, JSONRPC_INVALID_PARAMS, msg)];
                    }
                };
                if prompt.len() > MAX_ACP_PROMPT_BYTES {
                    return vec![Self::err_response(
                        id,
                        JSONRPC_INVALID_PARAMS,
                        format!("prompt exceeds {MAX_ACP_PROMPT_BYTES} bytes"),
                    )];
                }
                if prompt.chars().any(is_unsafe_prompt_char) {
                    return vec![Self::err_response(
                        id,
                        JSONRPC_INVALID_PARAMS,
                        "prompt contains forbidden NUL or BiDi characters",
                    )];
                }
                let Some(sess) = self.sessions.get_mut(sid) else {
                    return vec![Self::err_response(
                        id,
                        JSONRPC_INVALID_PARAMS,
                        format!("Unknown sessionId '{sid}'"),
                    )];
                };
                sess.cancelled = false;
                sess.turn_count = sess.turn_count.saturating_add(1);
                let run_id = format!("acp-{sid}-t{}", sess.turn_count);
                if let Some(ref dir) = self.config.state_dir {
                    push_acp_ag_ui_event(
                        dir,
                        srx_proto::AgUiSurfaceEvent::RunStarted {
                            thread_id: sid.to_owned(),
                            run_id: run_id.clone(),
                        },
                    );
                }
                let trimmed = prompt.trim();
                let is_local_cmd = trimmed.starts_with("/fast")
                    || trimmed.starts_with("/compact")
                    || trimmed.starts_with("/learn");
                let daemon_reply = if !is_local_cmd
                    && let Some(ref dir) = self.config.state_dir
                    && let Some(ref dsid) = sess.daemon_session_id
                {
                    let req_payload = srx_proto::ChatPromptReq {
                        session_id: dsid.clone(),
                        prompt: trimmed.to_owned(),
                        delivery: srx_proto::InboxDeliveryMode::Steer,
                        agent_mode: if trimmed.starts_with("/plan") {
                            "Plan".to_owned()
                        } else {
                            sess.mode.clone()
                        },
                        model_id: Some(sess.model.clone()),
                        attachments: Vec::new(),
                        btw: trimmed.starts_with("/btw"),
                    };
                    match crate::client::rpc_call::<_, srx_proto::ChatPromptResp>(
                        dir,
                        srx_proto::SocketPlane::Client,
                        srx_proto::CMD_CHAT_PROMPT,
                        &req_payload,
                    ) {
                        Ok(resp) => Some(resp.assistant_text),
                        Err(e) => {
                            push_acp_ag_ui_event(
                                dir,
                                srx_proto::AgUiSurfaceEvent::RunError {
                                    message: "acp turn failed".to_owned(),
                                    code: Some("ACP_TURN_FAILED".to_owned()),
                                },
                            );
                            return vec![Self::err_response(id, map_daemon_error_code(&e), e)];
                        }
                    }
                } else {
                    None
                };
                let mut frames = Vec::new();
                if self.official_schema {
                    if trimmed.starts_with("/plan") {
                        sess.mode = "Plan".to_owned();
                        frames.push(json!({
                            "jsonrpc": "2.0",
                            "method": "session/update",
                            "params": {
                                "sessionId": sid,
                                "update": {
                                    "sessionUpdate": "current_mode_update",
                                    "currentModeId": "Plan",
                                }
                            }
                        }));
                        let plan_text = daemon_reply
                            .unwrap_or_else(|| format!("Planning mode active for: {trimmed}"));
                        frames.push(json!({
                            "jsonrpc": "2.0",
                            "method": "session/update",
                            "params": {
                                "sessionId": sid,
                                "update": {
                                    "sessionUpdate": "plan",
                                    "entries": [{
                                        "content": plan_text,
                                        "priority": "medium",
                                        "status": "pending",
                                    }],
                                }
                            }
                        }));
                    } else {
                        let text = daemon_reply.unwrap_or_else(|| {
                            if trimmed.starts_with("/btw") {
                                trimmed.strip_prefix("/btw").unwrap_or("").trim().to_owned()
                            } else {
                                format!(
                                    "[{} mode] Received prompt ({} chars)",
                                    sess.mode,
                                    trimmed.len()
                                )
                            }
                        });
                        frames.push(json!({
                            "jsonrpc": "2.0",
                            "method": "session/update",
                            "params": {
                                "sessionId": sid,
                                "update": {
                                    "sessionUpdate": "agent_message_chunk",
                                    "content": { "type": "text", "text": text },
                                }
                            }
                        }));
                    }
                } else if trimmed.starts_with("/plan") {
                    sess.mode = "Plan".to_owned();
                    frames.push(json!({
                        "jsonrpc": "2.0",
                        "method": "session/update",
                        "params": {
                            "sessionId": sid,
                            "update": "mode_change",
                            "mode": "Plan",
                        }
                    }));
                    let plan_text = daemon_reply
                        .unwrap_or_else(|| format!("Planning mode active for: {trimmed}"));
                    frames.push(json!({
                        "jsonrpc": "2.0",
                        "method": "session/update",
                        "params": {
                            "sessionId": sid,
                            "update": "plan_update",
                            "text": plan_text,
                        }
                    }));
                } else if trimmed.starts_with("/fast") {
                    sess.mode = "Build".to_owned();
                    frames.push(json!({
                        "jsonrpc": "2.0",
                        "method": "session/update",
                        "params": {
                            "sessionId": sid,
                            "update": "mode_change",
                            "mode": "Build",
                        }
                    }));
                } else if trimmed.starts_with("/btw") {
                    let btw_text = daemon_reply.unwrap_or_else(|| {
                        trimmed.strip_prefix("/btw").unwrap_or("").trim().to_owned()
                    });
                    frames.push(json!({
                        "jsonrpc": "2.0",
                        "method": "session/update",
                        "params": {
                            "sessionId": sid,
                            "update": "side_question",
                            "readOnly": true,
                            "text": btw_text,
                        }
                    }));
                } else if trimmed.starts_with("/compact") {
                    frames.push(json!({
                        "jsonrpc": "2.0",
                        "method": "session/update",
                        "params": {
                            "sessionId": sid,
                            "update": "compaction_requested",
                        }
                    }));
                } else if trimmed.starts_with("/learn") {
                    frames.push(json!({
                        "jsonrpc": "2.0",
                        "method": "session/update",
                        "params": {
                            "sessionId": sid,
                            "update": "learn_proposal_ready",
                            "text": trimmed.strip_prefix("/learn").unwrap_or("").trim(),
                        }
                    }));
                } else {
                    let msg_text = daemon_reply.unwrap_or_else(|| {
                        format!(
                            "[{} mode] Received prompt ({} chars)",
                            sess.mode,
                            trimmed.len()
                        )
                    });
                    frames.push(json!({
                        "jsonrpc": "2.0",
                        "method": "session/update",
                        "params": {
                            "sessionId": sid,
                            "update": "agent_message_chunk",
                            "text": msg_text,
                        }
                    }));
                }
                frames.push(Self::ok_response(
                    id,
                    json!({
                        "sessionId": sid,
                        "stopReason": "end_turn",
                        "mode": sess.mode,
                        "turn": sess.turn_count,
                    }),
                ));
                if let Some(ref dir) = self.config.state_dir {
                    push_acp_ag_ui_event(
                        dir,
                        srx_proto::AgUiSurfaceEvent::RunFinished {
                            thread_id: sid.to_owned(),
                            run_id,
                        },
                    );
                }
                frames
            }
            "session/set_mode" => {
                let Some(sid) = req.params.get("sessionId").and_then(Value::as_str) else {
                    return vec![Self::err_response(
                        id,
                        JSONRPC_INVALID_PARAMS,
                        "Missing sessionId",
                    )];
                };
                let Some(mode) = req.params.get("mode").and_then(Value::as_str) else {
                    return vec![Self::err_response(
                        id,
                        JSONRPC_INVALID_PARAMS,
                        "Missing mode",
                    )];
                };
                if !matches!(mode, "Build" | "Plan" | "General" | "Explore") {
                    return vec![Self::err_response(
                        id,
                        JSONRPC_INVALID_PARAMS,
                        format!("Unsupported mode '{mode}'"),
                    )];
                }
                let Some(sess) = self.sessions.get_mut(sid) else {
                    return vec![Self::err_response(
                        id,
                        JSONRPC_INVALID_PARAMS,
                        format!("Unknown sessionId '{sid}'"),
                    )];
                };
                sess.mode = mode.to_owned();
                if let Some(ref dir) = self.config.state_dir
                    && let Some(ref dsid) = sess.daemon_session_id
                {
                    let _ = crate::client::rpc_call::<_, srx_proto::ChatSessionRecord>(
                        dir,
                        srx_proto::SocketPlane::Client,
                        srx_proto::CMD_CHAT_SESSION_UPDATE,
                        &srx_proto::ChatSessionUpdateReq {
                            session_id: dsid.clone(),
                            title: None,
                            archived: None,
                            agent_mode: Some(mode.to_owned()),
                        },
                    );
                }
                let update_frame = if self.official_schema {
                    json!({
                        "jsonrpc": "2.0",
                        "method": "session/update",
                        "params": {
                            "sessionId": sid,
                            "update": {
                                "sessionUpdate": "current_mode_update",
                                "currentModeId": mode,
                            }
                        }
                    })
                } else {
                    json!({
                        "jsonrpc": "2.0",
                        "method": "session/update",
                        "params": {
                            "sessionId": sid,
                            "update": "mode_change",
                            "mode": mode,
                        }
                    })
                };
                vec![
                    update_frame,
                    Self::ok_response(id, json!({ "sessionId": sid, "mode": mode })),
                ]
            }
            "session/set_model" => {
                let Some(sid) = req.params.get("sessionId").and_then(Value::as_str) else {
                    return vec![Self::err_response(
                        id,
                        JSONRPC_INVALID_PARAMS,
                        "Missing sessionId",
                    )];
                };
                let Some(model) = req.params.get("model").and_then(Value::as_str) else {
                    return vec![Self::err_response(
                        id,
                        JSONRPC_INVALID_PARAMS,
                        "Missing model",
                    )];
                };
                let thinking = req
                    .params
                    .get("thinkingLevel")
                    .and_then(Value::as_str)
                    .unwrap_or("high");
                let thinking_level = match validate_acp_thinking_level(thinking) {
                    Ok(t) => t,
                    Err(msg) => {
                        return vec![Self::err_response(id, JSONRPC_INVALID_PARAMS, msg)];
                    }
                };
                if model.trim().is_empty()
                    || model.len() > 96
                    || model.chars().any(is_unsafe_acp_char)
                {
                    return vec![Self::err_response(
                        id,
                        JSONRPC_INVALID_PARAMS,
                        "Invalid model identifier",
                    )];
                }
                let Some(sess) = self.sessions.get_mut(sid) else {
                    return vec![Self::err_response(
                        id,
                        JSONRPC_INVALID_PARAMS,
                        format!("Unknown sessionId '{sid}'"),
                    )];
                };
                sess.model = model.trim().to_owned();
                sess.thinking_level = thinking_level;
                vec![Self::ok_response(
                    id,
                    json!({
                        "sessionId": sid,
                        "model": sess.model,
                        "thinkingLevel": sess.thinking_level,
                    }),
                )]
            }
            "settings/get" => {
                let val = if let Some(ref dir) = self.config.state_dir {
                    crate::client::rpc_call_empty::<srx_proto::AntigravitySettingsDto>(
                        dir,
                        srx_proto::SocketPlane::Client,
                        srx_proto::CMD_SETTINGS_GET,
                    )
                    .ok()
                    .and_then(|s| serde_json::to_value(s).ok())
                } else {
                    None
                }
                .unwrap_or_else(|| {
                    serde_json::to_value(srx_proto::AntigravitySettingsDto::default())
                        .unwrap_or_else(
                            |_| json!({ "preset": "request_review", "sandbox_enabled": true }),
                        )
                });
                vec![Self::ok_response(id, val)]
            }
            "settings/update" => {
                let update_req: srx_proto::AntigravitySettingsUpdateReq =
                    match serde_json::from_value(req.params.clone()) {
                        Ok(r) => r,
                        Err(e) => {
                            return vec![Self::err_response(
                                id,
                                JSONRPC_INVALID_PARAMS,
                                format!("Invalid settings update params: {e}"),
                            )];
                        }
                    };
                if self.config.sandbox && update_req.sandbox_enabled == Some(false) {
                    return vec![Self::err_response(
                        id,
                        JSONRPC_INVALID_PARAMS,
                        "Cannot disable server-enforced sandbox",
                    )];
                }
                if let Some(ref wm) = update_req.work_mode {
                    let norm = wm.trim().to_ascii_lowercase();
                    if wm.chars().any(srx_proto::is_invisible_or_control)
                        || !matches!(norm.as_str(), "software_engineering" | "knowledge_work")
                    {
                        return vec![Self::err_response(
                            id,
                            JSONRPC_INVALID_PARAMS,
                            "Invalid work_mode; expected software_engineering or knowledge_work",
                        )];
                    }
                }
                let val = if let Some(ref dir) = self.config.state_dir {
                    crate::client::rpc_call::<_, srx_proto::AntigravitySettingsDto>(
                        dir,
                        srx_proto::SocketPlane::Client,
                        srx_proto::CMD_SETTINGS_UPDATE,
                        &update_req,
                    )
                    .ok()
                    .and_then(|s| serde_json::to_value(s).ok())
                } else {
                    None
                }
                .unwrap_or_else(|| {
                    let mut dto = srx_proto::AntigravitySettingsDto::default();
                    if let Some(m) = update_req.active_model {
                        dto.active_model = m;
                    }
                    if let Some(t) = update_req.thinking_level {
                        dto.thinking_level = t;
                    }
                    if let Some(p) = update_req.preset {
                        dto.preset = p;
                    }
                    if let Some(sb) = update_req.sandbox_enabled {
                        dto.sandbox_enabled = sb;
                    }
                    if let Some(wm) = update_req.work_mode {
                        dto.work_mode = wm.trim().to_ascii_lowercase();
                    }
                    if let Some(muted) = update_req.browser_tab_muted {
                        dto.browser_tab_muted = muted;
                    }
                    serde_json::to_value(dto).unwrap_or_else(|_| json!({}))
                });
                vec![Self::ok_response(id, val)]
            }
            "subagent/message" => {
                let msg_req: srx_proto::SubagentMessageReq =
                    match serde_json::from_value(req.params.clone()) {
                        Ok(r) => r,
                        Err(e) => {
                            return vec![Self::err_response(
                                id,
                                JSONRPC_INVALID_PARAMS,
                                format!("Invalid subagent/message params: {e}"),
                            )];
                        }
                    };
                let val = if let Some(ref dir) = self.config.state_dir {
                    crate::client::rpc_call::<_, srx_proto::SubagentMessageResp>(
                        dir,
                        srx_proto::SocketPlane::Client,
                        srx_proto::CMD_SUBAGENT_MESSAGE,
                        &msg_req,
                    )
                    .ok()
                    .and_then(|r| serde_json::to_value(r).ok())
                } else {
                    None
                }
                .unwrap_or_else(|| {
                    json!({
                        "conversation_id": msg_req.conversation_id,
                        "inbox_len": 1,
                    })
                });
                vec![Self::ok_response(id, val)]
            }
            "learn/apply" => {
                let apply_req: srx_proto::LearnApplyReq =
                    match serde_json::from_value(req.params.clone()) {
                        Ok(r) => r,
                        Err(e) => {
                            return vec![Self::err_response(
                                id,
                                JSONRPC_INVALID_PARAMS,
                                format!("Invalid learn/apply params: {e}"),
                            )];
                        }
                    };
                let slug = match validate_acp_slug(&apply_req.slug) {
                    Ok(s) => s,
                    Err(msg) => {
                        return vec![Self::err_response(id, JSONRPC_INVALID_PARAMS, msg)];
                    }
                };
                if !matches!(apply_req.kind.as_str(), "rule" | "skill") {
                    return vec![Self::err_response(
                        id,
                        JSONRPC_INVALID_PARAMS,
                        "kind must be 'rule' or 'skill'",
                    )];
                }
                let val = if let Some(ref dir) = self.config.state_dir {
                    match crate::client::rpc_call::<_, srx_proto::LearnApplyResp>(
                        dir,
                        srx_proto::SocketPlane::Client,
                        srx_proto::CMD_LEARN_APPLY,
                        &apply_req,
                    ) {
                        Ok(r) => serde_json::to_value(r).unwrap_or_else(|_| json!({})),
                        Err(e) => {
                            return vec![Self::err_response(id, JSONRPC_INVALID_PARAMS, e)];
                        }
                    }
                } else {
                    json!({
                        "target_rel_path": format!(".agents/rules/{slug}.md"),
                        "bytes_written": 0,
                        "content_sha256_hex": apply_req.confirmed_sha256_hex,
                        "offline": true,
                    })
                };
                vec![Self::ok_response(id, val)]
            }
            "schedule/create" => {
                let sched_req: srx_proto::ScheduleCreateReq =
                    match serde_json::from_value(req.params.clone()) {
                        Ok(r) => r,
                        Err(e) => {
                            return vec![Self::err_response(
                                id,
                                JSONRPC_INVALID_PARAMS,
                                format!("Invalid schedule/create params: {e}"),
                            )];
                        }
                    };
                let val = if let Some(ref dir) = self.config.state_dir {
                    match crate::client::rpc_call::<_, srx_proto::ScheduleRecord>(
                        dir,
                        srx_proto::SocketPlane::Client,
                        srx_proto::CMD_SCHEDULE_CREATE,
                        &sched_req,
                    ) {
                        Ok(r) => serde_json::to_value(r).unwrap_or_else(|_| json!({})),
                        Err(e) => {
                            return vec![Self::err_response(id, JSONRPC_INVALID_PARAMS, e)];
                        }
                    }
                } else {
                    json!({
                        "automation_id": "offline",
                        "cron_expr": sched_req.cron_expr.unwrap_or_default(),
                        "prompt_text": sched_req.prompt_text,
                        "enabled": sched_req.enabled,
                        "offline": true,
                    })
                };
                vec![Self::ok_response(id, val)]
            }
            "schedule/toggle" => {
                let toggle_req: srx_proto::ScheduleToggleReq =
                    match serde_json::from_value(req.params.clone()) {
                        Ok(r) => r,
                        Err(e) => {
                            return vec![Self::err_response(
                                id,
                                JSONRPC_INVALID_PARAMS,
                                format!("Invalid schedule/toggle params: {e}"),
                            )];
                        }
                    };
                let val = if let Some(ref dir) = self.config.state_dir {
                    match crate::client::rpc_call::<_, srx_proto::ScheduleRecord>(
                        dir,
                        srx_proto::SocketPlane::Client,
                        srx_proto::CMD_SCHEDULE_TOGGLE,
                        &toggle_req,
                    ) {
                        Ok(r) => serde_json::to_value(r).unwrap_or_else(|_| json!({})),
                        Err(e) => {
                            return vec![Self::err_response(id, JSONRPC_INVALID_PARAMS, e)];
                        }
                    }
                } else {
                    json!({
                        "automation_id": toggle_req.automation_id,
                        "enabled": toggle_req.enabled,
                        "offline": true,
                    })
                };
                vec![Self::ok_response(id, val)]
            }
            "schedule/run_now" => {
                let run_req: srx_proto::ScheduleIdReq =
                    match serde_json::from_value(req.params.clone()) {
                        Ok(r) => r,
                        Err(e) => {
                            return vec![Self::err_response(
                                id,
                                JSONRPC_INVALID_PARAMS,
                                format!("Invalid schedule/run_now params: {e}"),
                            )];
                        }
                    };
                let val = if let Some(ref dir) = self.config.state_dir {
                    match crate::client::rpc_call::<_, srx_proto::ScheduleRecord>(
                        dir,
                        srx_proto::SocketPlane::Client,
                        srx_proto::CMD_SCHEDULE_RUN_NOW,
                        &run_req,
                    ) {
                        Ok(r) => serde_json::to_value(r).unwrap_or_else(|_| json!({})),
                        Err(e) => {
                            return vec![Self::err_response(id, JSONRPC_INVALID_PARAMS, e)];
                        }
                    }
                } else {
                    json!({
                        "automation_id": run_req.automation_id,
                        "triggered": true,
                        "offline": true,
                    })
                };
                vec![Self::ok_response(id, val)]
            }
            "schedule/delete" => {
                let del_req: srx_proto::ScheduleIdReq =
                    match serde_json::from_value(req.params.clone()) {
                        Ok(r) => r,
                        Err(e) => {
                            return vec![Self::err_response(
                                id,
                                JSONRPC_INVALID_PARAMS,
                                format!("Invalid schedule/delete params: {e}"),
                            )];
                        }
                    };
                let val = if let Some(ref dir) = self.config.state_dir {
                    match crate::client::rpc_call::<_, Value>(
                        dir,
                        srx_proto::SocketPlane::Client,
                        srx_proto::CMD_SCHEDULE_DELETE,
                        &del_req,
                    ) {
                        Ok(v) => v,
                        Err(e) => {
                            return vec![Self::err_response(id, JSONRPC_INVALID_PARAMS, e)];
                        }
                    }
                } else {
                    json!({
                        "automation_id": del_req.automation_id,
                        "deleted": true,
                        "offline": true,
                    })
                };
                vec![Self::ok_response(id, val)]
            }
            "browser/open" => {
                let open_req: srx_proto::BrowserOpenReq =
                    match serde_json::from_value(req.params.clone()) {
                        Ok(r) => r,
                        Err(e) => {
                            return vec![Self::err_response(
                                id,
                                JSONRPC_INVALID_PARAMS,
                                format!("Invalid browser/open params: {e}"),
                            )];
                        }
                    };
                if let Err(msg) = validate_acp_profile(&open_req.profile) {
                    return vec![Self::err_response(id, JSONRPC_INVALID_PARAMS, msg)];
                }
                let val = if let Some(ref dir) = self.config.state_dir {
                    match crate::client::rpc_call::<_, Value>(
                        dir,
                        srx_proto::SocketPlane::Client,
                        srx_proto::CMD_BROWSER_OPEN,
                        &open_req,
                    ) {
                        Ok(v) => v,
                        Err(e) => {
                            return vec![Self::err_response(id, JSONRPC_INVALID_PARAMS, e)];
                        }
                    }
                } else {
                    json!({
                        "profile": open_req.profile,
                        "opened": true,
                        "offline": true,
                    })
                };
                vec![Self::ok_response(id, val)]
            }
            "browser/add_to_chat" => {
                let add_req: srx_proto::BrowserAddToChatReq =
                    match serde_json::from_value(req.params.clone()) {
                        Ok(r) => r,
                        Err(e) => {
                            return vec![Self::err_response(
                                id,
                                JSONRPC_INVALID_PARAMS,
                                format!("Invalid browser/add_to_chat params: {e}"),
                            )];
                        }
                    };
                let val = if let Some(ref dir) = self.config.state_dir {
                    match crate::client::rpc_call::<_, srx_proto::BrowserSelectionPayload>(
                        dir,
                        srx_proto::SocketPlane::Client,
                        srx_proto::CMD_BROWSER_ADD_TO_CHAT,
                        &add_req,
                    ) {
                        Ok(v) => serde_json::to_value(v).unwrap_or_else(|_| json!({})),
                        Err(e) => {
                            return vec![Self::err_response(id, JSONRPC_INVALID_PARAMS, e)];
                        }
                    }
                } else {
                    json!({
                        "handle": add_req.handle,
                        "offline": true,
                    })
                };
                vec![Self::ok_response(id, val)]
            }
            "browser/logs" => {
                let logs_req: srx_proto::BrowserLogsReq =
                    match serde_json::from_value(req.params.clone()) {
                        Ok(r) => r,
                        Err(e) => {
                            return vec![Self::err_response(
                                id,
                                JSONRPC_INVALID_PARAMS,
                                format!("Invalid browser/logs params: {e}"),
                            )];
                        }
                    };
                let val = if let Some(ref dir) = self.config.state_dir {
                    match crate::client::rpc_call::<_, srx_proto::BrowserLogsPayload>(
                        dir,
                        srx_proto::SocketPlane::Client,
                        srx_proto::CMD_BROWSER_LOGS,
                        &logs_req,
                    ) {
                        Ok(v) => serde_json::to_value(v).unwrap_or_else(|_| json!({})),
                        Err(e) => {
                            return vec![Self::err_response(id, JSONRPC_INVALID_PARAMS, e)];
                        }
                    }
                } else {
                    json!({
                        "console_lines": [],
                        "network_lines": [],
                        "offline": true,
                    })
                };
                vec![Self::ok_response(id, val)]
            }
            "browser/navigate" => {
                let nav_req: srx_proto::BrowserNavigateReq =
                    match serde_json::from_value(req.params.clone()) {
                        Ok(r) => r,
                        Err(e) => {
                            return vec![Self::err_response(
                                id,
                                JSONRPC_INVALID_PARAMS,
                                format!("Invalid browser/navigate params: {e}"),
                            )];
                        }
                    };
                if let Err(msg) = validate_acp_http_url(&nav_req.url) {
                    return vec![Self::err_response(id, JSONRPC_INVALID_PARAMS, msg)];
                }
                let val = if let Some(ref dir) = self.config.state_dir {
                    match crate::client::rpc_call::<_, Value>(
                        dir,
                        srx_proto::SocketPlane::Client,
                        srx_proto::CMD_BROWSER_NAVIGATE,
                        &nav_req,
                    ) {
                        Ok(v) => v,
                        Err(e) => {
                            return vec![Self::err_response(id, JSONRPC_INVALID_PARAMS, e)];
                        }
                    }
                } else {
                    json!({
                        "frame_epoch": 1,
                        "url": nav_req.url,
                        "offline": true,
                    })
                };
                vec![Self::ok_response(id, val)]
            }
            "browser/act" => {
                let act_req: srx_proto::BrowserActReq =
                    match serde_json::from_value(req.params.clone()) {
                        Ok(r) => r,
                        Err(e) => {
                            return vec![Self::err_response(
                                id,
                                JSONRPC_INVALID_PARAMS,
                                format!("Invalid browser/act params: {e}"),
                            )];
                        }
                    };
                let val = if let Some(ref dir) = self.config.state_dir {
                    match crate::client::rpc_call::<_, Value>(
                        dir,
                        srx_proto::SocketPlane::Client,
                        srx_proto::CMD_BROWSER_ACT,
                        &act_req,
                    ) {
                        Ok(v) => v,
                        Err(e) => {
                            return vec![Self::err_response(id, JSONRPC_INVALID_PARAMS, e)];
                        }
                    }
                } else {
                    json!({ "ok": true, "offline": true })
                };
                vec![Self::ok_response(id, val)]
            }
            "session/list" => {
                let list: Vec<&AcpSessionState> = self.sessions.values().collect();
                vec![Self::ok_response(id, json!({ "sessions": list }))]
            }
            "usage/get" => {
                let val = if let Some(ref dir) = self.config.state_dir {
                    crate::client::rpc_call_empty::<srx_proto::UsageSummaryResp>(
                        dir,
                        srx_proto::SocketPlane::Client,
                        srx_proto::CMD_USAGE_SUMMARY,
                    )
                    .ok()
                    .and_then(|u| serde_json::to_value(u).ok())
                } else {
                    None
                }
                .unwrap_or_else(|| {
                    json!({
                        "active_model": "offline",
                        "prompt_tokens": 0,
                        "completion_tokens": 0,
                        "active_sessions": self.sessions.len(),
                        "active_schedules": 0,
                        "circuit_breaker_state": "offline",
                    })
                });
                vec![Self::ok_response(id, val)]
            }
            "schedule/list" => {
                let val = if let Some(ref dir) = self.config.state_dir {
                    crate::client::rpc_call_empty::<Vec<srx_proto::ScheduleRecord>>(
                        dir,
                        srx_proto::SocketPlane::Client,
                        srx_proto::CMD_SCHEDULE_LIST,
                    )
                    .ok()
                    .and_then(|rows| serde_json::to_value(rows).ok())
                } else {
                    None
                }
                .unwrap_or_else(|| json!([]));
                vec![Self::ok_response(id, json!({ "schedules": val }))]
            }
            "browser/snapshot" => {
                let raw_profile = req
                    .params
                    .get("profile")
                    .and_then(Value::as_str)
                    .unwrap_or("default");
                let profile = match validate_acp_profile(raw_profile) {
                    Ok(p) => p,
                    Err(msg) => {
                        return vec![Self::err_response(id, JSONRPC_INVALID_PARAMS, msg)];
                    }
                };
                let val = if let Some(ref dir) = self.config.state_dir {
                    crate::client::rpc_call::<_, srx_proto::BrowserSnapshotPayload>(
                        dir,
                        srx_proto::SocketPlane::Client,
                        srx_proto::CMD_BROWSER_SNAPSHOT,
                        &srx_proto::BrowserSnapshotReq {
                            profile: profile.clone(),
                            max_tokens: 1500,
                        },
                    )
                    .ok()
                    .and_then(|s| serde_json::to_value(s).ok())
                } else {
                    None
                }
                .unwrap_or_else(|| json!({ "profile": profile, "frame_epoch": 1, "elements": [] }));
                vec![Self::ok_response(id, val)]
            }
            "browser/resize" => {
                let raw_profile = req
                    .params
                    .get("profile")
                    .and_then(Value::as_str)
                    .unwrap_or("default");
                let profile = match validate_acp_profile(raw_profile) {
                    Ok(p) => p,
                    Err(msg) => {
                        return vec![Self::err_response(id, JSONRPC_INVALID_PARAMS, msg)];
                    }
                };
                let width = match parse_bounded_u64_param(&req.params, "width", 1, 4096, 1280)
                    .and_then(|v| u32::try_from(v).map_err(|_| "invalid width".to_owned()))
                {
                    Ok(w) => w,
                    Err(msg) => {
                        return vec![Self::err_response(id, JSONRPC_INVALID_PARAMS, msg)];
                    }
                };
                let height = match parse_bounded_u64_param(&req.params, "height", 1, 4096, 720)
                    .and_then(|v| u32::try_from(v).map_err(|_| "invalid height".to_owned()))
                {
                    Ok(h) => h,
                    Err(msg) => {
                        return vec![Self::err_response(id, JSONRPC_INVALID_PARAMS, msg)];
                    }
                };
                let val = if let Some(ref dir) = self.config.state_dir {
                    match crate::client::rpc_call::<_, srx_proto::BrowserViewportResp>(
                        dir,
                        srx_proto::SocketPlane::Client,
                        srx_proto::CMD_BROWSER_RESIZE,
                        &srx_proto::BrowserResizeReq {
                            profile: profile.clone(),
                            width,
                            height,
                        },
                    ) {
                        Ok(r) => match serde_json::to_value(r) {
                            Ok(v) => v,
                            Err(e) => {
                                return vec![Self::err_response(
                                    id,
                                    JSONRPC_INVALID_PARAMS,
                                    e.to_string(),
                                )];
                            }
                        },
                        Err(e) => {
                            return vec![Self::err_response(id, JSONRPC_INVALID_PARAMS, e)];
                        }
                    }
                } else {
                    json!({ "profile": profile, "width": width, "height": height, "frame_epoch": 1 })
                };
                vec![Self::ok_response(id, val)]
            }
            "browser/input" => {
                let raw_profile = req
                    .params
                    .get("profile")
                    .and_then(Value::as_str)
                    .unwrap_or("default");
                let profile = match validate_acp_profile(raw_profile) {
                    Ok(p) => p,
                    Err(msg) => {
                        return vec![Self::err_response(id, JSONRPC_INVALID_PARAMS, msg)];
                    }
                };
                let frame_epoch = req
                    .params
                    .get("frame_epoch")
                    .and_then(Value::as_u64)
                    .unwrap_or(0);
                let kind = req
                    .params
                    .get("kind")
                    .and_then(Value::as_str)
                    .unwrap_or("click")
                    .trim()
                    .to_ascii_lowercase();
                if !matches!(kind.as_str(), "click" | "type" | "key" | "scroll" | "pinch") {
                    return vec![Self::err_response(
                        id,
                        JSONRPC_INVALID_PARAMS,
                        "kind must be click, type, key, scroll, or pinch",
                    )];
                }
                let payload_json = req
                    .params
                    .get("payload_json")
                    .and_then(Value::as_str)
                    .unwrap_or("{}")
                    .to_owned();
                if payload_json.len() > 4096
                    || payload_json.chars().any(srx_proto::is_invisible_or_control)
                {
                    return vec![Self::err_response(
                        id,
                        JSONRPC_INVALID_PARAMS,
                        "payload_json exceeds 4096 bytes or contains control/invisible characters",
                    )];
                }
                let val = if let Some(ref dir) = self.config.state_dir {
                    match crate::client::rpc_call::<_, srx_proto::BrowserInputResp>(
                        dir,
                        srx_proto::SocketPlane::Client,
                        srx_proto::CMD_BROWSER_INPUT,
                        &srx_proto::BrowserInputReq {
                            profile: profile.clone(),
                            frame_epoch,
                            kind,
                            payload_json,
                        },
                    ) {
                        Ok(r) => match serde_json::to_value(r) {
                            Ok(v) => v,
                            Err(e) => {
                                return vec![Self::err_response(
                                    id,
                                    JSONRPC_INVALID_PARAMS,
                                    e.to_string(),
                                )];
                            }
                        },
                        Err(e) => {
                            return vec![Self::err_response(id, JSONRPC_INVALID_PARAMS, e)];
                        }
                    }
                } else {
                    json!({ "profile": profile, "frame_epoch": frame_epoch, "accepted": false, "detail": "offline" })
                };
                vec![Self::ok_response(id, val)]
            }
            "browser/history" => {
                let raw_profile = req
                    .params
                    .get("profile")
                    .and_then(Value::as_str)
                    .unwrap_or("default");
                let profile = match validate_acp_profile(raw_profile) {
                    Ok(p) => p,
                    Err(msg) => {
                        return vec![Self::err_response(id, JSONRPC_INVALID_PARAMS, msg)];
                    }
                };
                let action = req
                    .params
                    .get("action")
                    .and_then(Value::as_str)
                    .unwrap_or("reload")
                    .trim()
                    .to_ascii_lowercase();
                if !matches!(action.as_str(), "list" | "back" | "forward" | "reload") {
                    return vec![Self::err_response(
                        id,
                        JSONRPC_INVALID_PARAMS,
                        "action must be list, back, forward, or reload",
                    )];
                }
                let val = if let Some(ref dir) = self.config.state_dir {
                    match crate::client::rpc_call::<_, srx_proto::BrowserHistoryResp>(
                        dir,
                        srx_proto::SocketPlane::Client,
                        srx_proto::CMD_BROWSER_HISTORY,
                        &srx_proto::BrowserHistoryReq {
                            profile: profile.clone(),
                            action,
                        },
                    ) {
                        Ok(r) => match serde_json::to_value(r) {
                            Ok(v) => v,
                            Err(e) => {
                                return vec![Self::err_response(
                                    id,
                                    JSONRPC_INVALID_PARAMS,
                                    e.to_string(),
                                )];
                            }
                        },
                        Err(e) => {
                            return vec![Self::err_response(id, JSONRPC_INVALID_PARAMS, e)];
                        }
                    }
                } else {
                    json!({ "profile": profile, "index": 0, "entries": [], "frame_epoch": 1 })
                };
                vec![Self::ok_response(id, val)]
            }
            "browser/close" => {
                let raw_profile = req
                    .params
                    .get("profile")
                    .and_then(Value::as_str)
                    .unwrap_or("default");
                let profile = match validate_acp_profile(raw_profile) {
                    Ok(p) => p,
                    Err(msg) => {
                        return vec![Self::err_response(id, JSONRPC_INVALID_PARAMS, msg)];
                    }
                };
                let val = if let Some(ref dir) = self.config.state_dir {
                    match crate::client::rpc_call::<_, srx_proto::BrowserCloseResp>(
                        dir,
                        srx_proto::SocketPlane::Client,
                        srx_proto::CMD_BROWSER_CLOSE,
                        &srx_proto::BrowserCloseReq {
                            profile: profile.clone(),
                        },
                    ) {
                        Ok(r) => match serde_json::to_value(r) {
                            Ok(v) => v,
                            Err(e) => {
                                return vec![Self::err_response(
                                    id,
                                    JSONRPC_INVALID_PARAMS,
                                    e.to_string(),
                                )];
                            }
                        },
                        Err(e) => {
                            return vec![Self::err_response(id, JSONRPC_INVALID_PARAMS, e)];
                        }
                    }
                } else {
                    json!({ "profile": profile, "closed": false })
                };
                vec![Self::ok_response(id, val)]
            }
            "design/overlay" => {
                let toggle_req = srx_proto::DesignOverlayToggleReq {
                    toggle_modes: req
                        .params
                        .get("toggle_modes")
                        .and_then(Value::as_array)
                        .map(|arr| {
                            arr.iter()
                                .filter_map(Value::as_str)
                                .map(str::to_owned)
                                .collect()
                        })
                        .unwrap_or_default(),
                    reset: req
                        .params
                        .get("reset")
                        .and_then(Value::as_bool)
                        .unwrap_or(false),
                    grid_columns: req
                        .params
                        .get("grid_columns")
                        .and_then(Value::as_u64)
                        .and_then(|v| u16::try_from(v).ok()),
                    grid_gutter_px: req
                        .params
                        .get("grid_gutter_px")
                        .and_then(Value::as_u64)
                        .and_then(|v| u16::try_from(v).ok()),
                    grid_margin_px: req
                        .params
                        .get("grid_margin_px")
                        .and_then(Value::as_u64)
                        .and_then(|v| u16::try_from(v).ok()),
                    grid_baseline_px: req
                        .params
                        .get("grid_baseline_px")
                        .and_then(Value::as_u64)
                        .and_then(|v| u16::try_from(v).ok()),
                };
                let val = if let Some(ref dir) = self.config.state_dir {
                    match crate::client::rpc_call::<_, srx_proto::DesignOverlayStateResp>(
                        dir,
                        srx_proto::SocketPlane::Client,
                        srx_proto::CMD_DESIGN_OVERLAY_STATE,
                        &toggle_req,
                    ) {
                        Ok(r) => match serde_json::to_value(r) {
                            Ok(v) => v,
                            Err(e) => {
                                return vec![Self::err_response(
                                    id,
                                    JSONRPC_INVALID_PARAMS,
                                    e.to_string(),
                                )];
                            }
                        },
                        Err(e) => {
                            return vec![Self::err_response(id, JSONRPC_INVALID_PARAMS, e)];
                        }
                    }
                } else {
                    json!({
                        "alignment": false,
                        "grid": false,
                        "dimensions": false,
                        "grid_columns": 12,
                        "grid_gutter_px": 16,
                        "grid_margin_px": 24,
                        "grid_baseline_px": 8,
                        "active_shortcuts": []
                    })
                };
                vec![Self::ok_response(id, val)]
            }
            "design/sourcemap" => {
                let map_rel_path = req
                    .params
                    .get("map_rel_path")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                if map_rel_path.is_empty()
                    || map_rel_path.starts_with('/')
                    || map_rel_path.contains('\\')
                    || map_rel_path.contains("..")
                {
                    return vec![Self::err_response(
                        id,
                        JSONRPC_INVALID_PARAMS,
                        "invalid map_rel_path",
                    )];
                }
                let sm_req = srx_proto::DesignSourcemapResolveReq {
                    worktree_id: req
                        .params
                        .get("worktree_id")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_owned(),
                    map_rel_path: map_rel_path.to_owned(),
                    generated_line: req
                        .params
                        .get("generated_line")
                        .and_then(Value::as_u64)
                        .and_then(|v| u32::try_from(v).ok())
                        .unwrap_or(0),
                    generated_column: req
                        .params
                        .get("generated_column")
                        .and_then(Value::as_u64)
                        .and_then(|v| u32::try_from(v).ok())
                        .unwrap_or(0),
                };
                let val = if let Some(ref dir) = self.config.state_dir {
                    match crate::client::rpc_call::<_, srx_proto::DesignSourcemapResolveResp>(
                        dir,
                        srx_proto::SocketPlane::Client,
                        srx_proto::CMD_DESIGN_SOURCEMAP_RESOLVE,
                        &sm_req,
                    ) {
                        Ok(r) => match serde_json::to_value(r) {
                            Ok(v) => v,
                            Err(e) => {
                                return vec![Self::err_response(
                                    id,
                                    JSONRPC_INVALID_PARAMS,
                                    e.to_string(),
                                )];
                            }
                        },
                        Err(e) => {
                            return vec![Self::err_response(id, JSONRPC_INVALID_PARAMS, e)];
                        }
                    }
                } else {
                    json!({ "found": false })
                };
                vec![Self::ok_response(id, val)]
            }
            "media/stat" => {
                let rel_path = req
                    .params
                    .get("rel_path")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                if !is_valid_confined_rel_path(rel_path) {
                    return vec![Self::err_response(
                        id,
                        JSONRPC_INVALID_PARAMS,
                        "invalid rel_path",
                    )];
                }
                let worktree_id = match parse_optional_worktree_id(&req.params) {
                    Ok(wt) => wt,
                    Err(msg) => return vec![Self::err_response(id, JSONRPC_INVALID_PARAMS, msg)],
                };
                let stat_req = srx_proto::MediaStatRangeReq {
                    worktree_id,
                    rel_path: rel_path.to_owned(),
                };
                let val = if let Some(ref dir) = self.config.state_dir {
                    match crate::client::rpc_call::<_, srx_proto::MediaStatRangeResp>(
                        dir,
                        srx_proto::SocketPlane::Client,
                        srx_proto::CMD_MEDIA_STAT_RANGE,
                        &stat_req,
                    ) {
                        Ok(r) => match serde_json::to_value(r) {
                            Ok(v) => v,
                            Err(e) => {
                                return vec![Self::err_response(
                                    id,
                                    JSONRPC_INVALID_PARAMS,
                                    e.to_string(),
                                )];
                            }
                        },
                        Err(e) => {
                            return vec![Self::err_response(id, JSONRPC_INVALID_PARAMS, e)];
                        }
                    }
                } else {
                    json!({
                        "rel_path": rel_path,
                        "mime_type": "application/octet-stream",
                        "size_bytes": 0,
                        "inline_preview_allowed": false,
                        "os_handoff_required": true,
                        "token_id": serde_json::Value::Null
                    })
                };
                vec![Self::ok_response(id, val)]
            }
            "media/preview" => {
                let rel_path = req
                    .params
                    .get("rel_path")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                if !is_valid_confined_rel_path(rel_path) {
                    return vec![Self::err_response(
                        id,
                        JSONRPC_INVALID_PARAMS,
                        "invalid rel_path",
                    )];
                }
                let max_width =
                    match parse_bounded_u64_param(&req.params, "max_width", 1, 2048, 512)
                        .and_then(|v| u32::try_from(v).map_err(|_| "invalid max_width".to_owned()))
                    {
                        Ok(w) => w,
                        Err(msg) => {
                            return vec![Self::err_response(id, JSONRPC_INVALID_PARAMS, msg)];
                        }
                    };
                let max_height =
                    match parse_bounded_u64_param(&req.params, "max_height", 1, 2048, 512)
                        .and_then(|v| u32::try_from(v).map_err(|_| "invalid max_height".to_owned()))
                    {
                        Ok(h) => h,
                        Err(msg) => {
                            return vec![Self::err_response(id, JSONRPC_INVALID_PARAMS, msg)];
                        }
                    };
                let page_index =
                    match parse_bounded_u64_param(&req.params, "page_index", 0, 4096, 0).and_then(
                        |v| usize::try_from(v).map_err(|_| "invalid page_index".to_owned()),
                    ) {
                        Ok(p) => p,
                        Err(msg) => {
                            return vec![Self::err_response(id, JSONRPC_INVALID_PARAMS, msg)];
                        }
                    };
                let worktree_id = match parse_optional_worktree_id(&req.params) {
                    Ok(wt) => wt,
                    Err(msg) => return vec![Self::err_response(id, JSONRPC_INVALID_PARAMS, msg)],
                };
                let preview_req = srx_proto::MediaRenderPreviewReq {
                    worktree_id,
                    rel_path: rel_path.to_owned(),
                    max_width,
                    max_height,
                    page_index,
                };
                let val = if let Some(ref dir) = self.config.state_dir {
                    match crate::client::rpc_call::<_, srx_proto::MediaRenderPreviewResp>(
                        dir,
                        srx_proto::SocketPlane::Client,
                        srx_proto::CMD_MEDIA_RENDER_PREVIEW,
                        &preview_req,
                    ) {
                        Ok(r) => match serde_json::to_value(r) {
                            Ok(v) => v,
                            Err(e) => {
                                return vec![Self::err_response(
                                    id,
                                    JSONRPC_INVALID_PARAMS,
                                    e.to_string(),
                                )];
                            }
                        },
                        Err(e) => {
                            return vec![Self::err_response(id, JSONRPC_INVALID_PARAMS, e)];
                        }
                    }
                } else {
                    json!({
                        "rel_path": rel_path,
                        "format": "offline",
                        "width": 0,
                        "height": 0,
                        "png_bytes": 0,
                        "blake3_hex": "",
                        "os_handoff_required": true
                    })
                };
                vec![Self::ok_response(id, val)]
            }
            "subagent/list" => {
                let val = if let Some(ref dir) = self.config.state_dir {
                    crate::client::rpc_call_empty::<Vec<srx_proto::SubagentDto>>(
                        dir,
                        srx_proto::SocketPlane::Client,
                        srx_proto::CMD_SUBAGENT_LIST,
                    )
                    .ok()
                    .and_then(|rows| serde_json::to_value(rows).ok())
                } else {
                    None
                }
                .unwrap_or_else(|| json!([]));
                vec![Self::ok_response(id, json!({ "subagents": val }))]
            }
            "subagent/spawn" => {
                let type_name = req
                    .params
                    .get("type_name")
                    .and_then(Value::as_str)
                    .unwrap_or("research")
                    .to_owned();
                let role = req
                    .params
                    .get("role")
                    .and_then(Value::as_str)
                    .unwrap_or("Helper")
                    .to_owned();
                let prompt = req
                    .params
                    .get("prompt")
                    .and_then(Value::as_str)
                    .unwrap_or("Assist task")
                    .to_owned();
                if type_name.trim().is_empty()
                    || type_name.len() > 128
                    || type_name.chars().any(is_unsafe_acp_char)
                {
                    return vec![Self::err_response(
                        id,
                        JSONRPC_INVALID_PARAMS,
                        "Invalid subagent type_name",
                    )];
                }
                if role.trim().is_empty()
                    || role.len() > 128
                    || role.chars().any(is_unsafe_acp_char)
                {
                    return vec![Self::err_response(
                        id,
                        JSONRPC_INVALID_PARAMS,
                        "Invalid subagent role",
                    )];
                }
                if prompt.len() > MAX_ACP_PROMPT_BYTES || prompt.chars().any(is_unsafe_prompt_char)
                {
                    return vec![Self::err_response(
                        id,
                        JSONRPC_INVALID_PARAMS,
                        "Invalid subagent prompt",
                    )];
                }
                let val = if let Some(ref dir) = self.config.state_dir {
                    crate::client::rpc_call::<_, srx_proto::SubagentDto>(
                        dir,
                        srx_proto::SocketPlane::Client,
                        srx_proto::CMD_SUBAGENT_SPAWN,
                        &srx_proto::SubagentSpawnReq {
                            type_name: type_name.clone(),
                            role: role.clone(),
                            prompt,
                            workspace_mode: None,
                        },
                    )
                    .ok()
                    .and_then(|s| serde_json::to_value(s).ok())
                } else {
                    None
                }
                .unwrap_or_else(|| {
                    json!({
                        "conversation_id": "sa-offline",
                        "type_name": type_name,
                        "role": role,
                        "state": "offline",
                        "workspace_mode": "inherit",
                        "inbox_len": 1,
                        "created_ns": 0,
                    })
                });
                vec![Self::ok_response(id, val)]
            }
            "subagent/kill" => {
                let conversation_id = req
                    .params
                    .get("conversation_id")
                    .and_then(Value::as_str)
                    .map(str::to_owned);
                let kill_all = req
                    .params
                    .get("kill_all")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let val = if let Some(ref dir) = self.config.state_dir {
                    crate::client::rpc_call::<_, srx_proto::SubagentKillResp>(
                        dir,
                        srx_proto::SocketPlane::Client,
                        srx_proto::CMD_SUBAGENT_KILL,
                        &srx_proto::SubagentKillReq {
                            conversation_id,
                            kill_all,
                        },
                    )
                    .ok()
                    .and_then(|r| serde_json::to_value(r).ok())
                } else {
                    None
                }
                .unwrap_or_else(|| json!({ "killed_count": 0 }));
                vec![Self::ok_response(id, val)]
            }
            "customization/list" => {
                let val = if let Some(ref dir) = self.config.state_dir {
                    crate::client::rpc_call_empty::<srx_proto::CustomizationListResp>(
                        dir,
                        srx_proto::SocketPlane::Client,
                        srx_proto::CMD_CUSTOMIZATION_LIST,
                    )
                    .ok()
                    .and_then(|c| serde_json::to_value(c).ok())
                } else {
                    None
                }
                .unwrap_or_else(|| {
                    json!({
                        "rules": [],
                        "skills": [],
                        "plugins": [],
                        "mcp_servers": [],
                        "hooks": [],
                        "sidecars": [],
                    })
                });
                vec![Self::ok_response(id, val)]
            }
            "learn/draft" => {
                let kind = req
                    .params
                    .get("kind")
                    .and_then(Value::as_str)
                    .unwrap_or("rule")
                    .to_owned();
                if !matches!(kind.as_str(), "rule" | "skill") {
                    return vec![Self::err_response(
                        id,
                        JSONRPC_INVALID_PARAMS,
                        "kind must be 'rule' or 'skill'",
                    )];
                }
                let raw_slug = req
                    .params
                    .get("slug")
                    .and_then(Value::as_str)
                    .unwrap_or("draft");
                let slug = match validate_acp_slug(raw_slug) {
                    Ok(s) => s,
                    Err(msg) => {
                        return vec![Self::err_response(id, JSONRPC_INVALID_PARAMS, msg)];
                    }
                };
                let title = req
                    .params
                    .get("title")
                    .and_then(Value::as_str)
                    .unwrap_or("Draft Rule")
                    .to_owned();
                let body = req
                    .params
                    .get("body")
                    .and_then(Value::as_str)
                    .unwrap_or("Review before apply.")
                    .to_owned();
                let val = if let Some(ref dir) = self.config.state_dir {
                    crate::client::rpc_call::<_, srx_proto::LearnDraftResp>(
                        dir,
                        srx_proto::SocketPlane::Client,
                        srx_proto::CMD_LEARN_DRAFT,
                        &srx_proto::LearnDraftReq {
                            kind: kind.clone(),
                            slug: slug.clone(),
                            title: title.clone(),
                            body: body.clone(),
                        },
                    )
                    .ok()
                    .and_then(|d| serde_json::to_value(d).ok())
                } else {
                    None
                }
                .unwrap_or_else(|| {
                    let target = if kind == "skill" {
                        format!(".agents/skills/{slug}/SKILL.md")
                    } else {
                        format!(".agents/rules/{slug}.md")
                    };
                    json!({
                        "kind": kind,
                        "slug": slug,
                        "target_rel_path": target,
                        "markdown": format!("# {title}\n\n{body}\n"),
                        "content_sha256_hex": "0".repeat(64),
                        "redaction_count": 0,
                    })
                });
                vec![Self::ok_response(id, val)]
            }
            "session/fork" => {
                if self.sessions.len() >= MAX_ACP_SESSIONS {
                    return vec![Self::err_response(
                        id,
                        JSONRPC_INVALID_REQUEST,
                        format!("Maximum ACP session limit ({MAX_ACP_SESSIONS}) reached"),
                    )];
                }
                let Some(sid) = req.params.get("sessionId").and_then(Value::as_str) else {
                    return vec![Self::err_response(
                        id,
                        JSONRPC_INVALID_PARAMS,
                        "Missing sessionId",
                    )];
                };
                let Some(parent) = self.sessions.get(sid).cloned() else {
                    return vec![Self::err_response(
                        id,
                        JSONRPC_INVALID_PARAMS,
                        format!("Unknown sessionId '{sid}'"),
                    )];
                };
                let turn_index = req
                    .params
                    .get("turnIndex")
                    .and_then(Value::as_u64)
                    .and_then(|n| u32::try_from(n).ok());
                let new_id = self.alloc_session_id();
                self.sessions.insert(
                    new_id.clone(),
                    AcpSessionState {
                        session_id: new_id.clone(),
                        turn_count: turn_index.unwrap_or(parent.turn_count),
                        ..parent
                    },
                );
                vec![Self::ok_response(
                    id,
                    json!({
                        "sessionId": new_id,
                        "parentSessionId": sid,
                        "turnIndex": turn_index,
                    }),
                )]
            }
            "session/cancel" => {
                if id.is_none() {
                    if let Some(sid) = req.params.get("sessionId").and_then(Value::as_str)
                        && let Some(sess) = self.sessions.get_mut(sid)
                    {
                        sess.cancelled = true;
                        if let Some(ref dir) = self.config.state_dir
                            && let Some(ref dsid) = sess.daemon_session_id
                        {
                            let _ = crate::client::rpc_call::<_, Value>(
                                dir,
                                srx_proto::SocketPlane::Client,
                                srx_proto::CMD_CHAT_INTERRUPT,
                                &srx_proto::ChatSessionIdReq {
                                    session_id: dsid.clone(),
                                },
                            );
                        }
                    }
                    return Vec::new();
                }
                if let Some(sid) = req.params.get("sessionId").and_then(Value::as_str)
                    && let Some(sess) = self.sessions.get_mut(sid)
                {
                    sess.cancelled = true;
                    if let Some(ref dir) = self.config.state_dir
                        && let Some(ref dsid) = sess.daemon_session_id
                    {
                        let _ = crate::client::rpc_call::<_, Value>(
                            dir,
                            srx_proto::SocketPlane::Client,
                            srx_proto::CMD_CHAT_INTERRUPT,
                            &srx_proto::ChatSessionIdReq {
                                session_id: dsid.clone(),
                            },
                        );
                    }
                    return vec![Self::ok_response(id, json!({ "cancelled": true }))];
                }
                vec![Self::err_response(
                    id,
                    JSONRPC_INVALID_PARAMS,
                    "Unknown or missing sessionId",
                )]
            }
            // JSON-RPC 2.0: never reply to a notification (a message without an `id`).
            _ if id.is_none() => Vec::new(),
            other => vec![Self::err_response(
                id,
                JSONRPC_METHOD_NOT_FOUND,
                format!("Method not found: {other}"),
            )],
        }
    }

    /// Runs the ACP server loop over arbitrary buffered reader/writer streams.
    pub fn serve_streams<R: BufRead, W: Write>(
        &mut self,
        reader: R,
        mut writer: W,
    ) -> io::Result<()> {
        let mut buf = Vec::new();
        let mut br = reader;
        while let Some(oversized) = read_bounded_line(&mut br, &mut buf, MAX_ACP_LINE_BYTES)? {
            if oversized {
                let err = Self::err_response(
                    None,
                    JSONRPC_INVALID_REQUEST,
                    format!("ACP frame exceeds {MAX_ACP_LINE_BYTES} bytes"),
                );
                let encoded = serde_json::to_string(&err)
                    .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
                writeln!(writer, "{encoded}")?;
                writer.flush()?;
                continue;
            }
            let Ok(text) = std::str::from_utf8(&buf) else {
                let err =
                    Self::err_response(None, JSONRPC_PARSE_ERROR, "ACP frame must be valid UTF-8");
                let encoded = serde_json::to_string(&err)
                    .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
                writeln!(writer, "{encoded}")?;
                writer.flush()?;
                continue;
            };
            let trimmed = text.trim();
            if trimmed.is_empty() {
                continue;
            }
            for frame in self.handle_line(trimmed) {
                let encoded = serde_json::to_string(&frame)
                    .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
                writeln!(writer, "{encoded}")?;
            }
            writer.flush()?;
        }
        Ok(())
    }
}

/// Runs `srx acp` over standard input and output.
pub fn run_acp_stdio(config: AcpServerConfig) -> io::Result<()> {
    let stdin = io::stdin();
    let stdout = io::stdout();
    let mut server = AcpServer::new(config);
    server.serve_streams(BufReader::new(stdin.lock()), stdout.lock())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn acp_lifecycle_and_errors() -> Result<(), Box<dyn std::error::Error>> {
        let input = [
            r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}"#,
            r#"{"jsonrpc":"2.0","id":2,"method":"session/new","params":{"cwd":"/repo"}}"#,
            r#"{"jsonrpc":"2.0","id":3,"method":"session/set_mode","params":{"sessionId":"acp-1","mode":"Explore"}}"#,
            r#"{"jsonrpc":"2.0","id":4,"method":"session/prompt","params":{"sessionId":"acp-1","prompt":"/plan refactor module"}}"#,
            r#"{"jsonrpc":"2.0","id":5,"method":"session/fork","params":{"sessionId":"acp-1","turnIndex":1}}"#,
            r#"{"jsonrpc":"2.0","id":6,"method":"unknown/op","params":{}}"#,
            r#"{"jsonrpc":"2.0","id":7,"method":"session/list","params":{}}"#,
            r#"{"jsonrpc":"2.0","id":8,"method":"usage/get","params":{}}"#,
            r#"{"jsonrpc":"2.0","id":9,"method":"schedule/list","params":{}}"#,
            r#"{"jsonrpc":"2.0","id":10,"method":"browser/snapshot","params":{"profile":"default"}}"#,
            r#"{"jsonrpc":"2.0","id":11,"method":"session/prompt","params":{"sessionId":"acp-1","prompt":"/btw check lock"}}"#,
            r#"{"jsonrpc":"2.0","id":12,"method":"subagent/list","params":{}}"#,
            r#"{"jsonrpc":"2.0","id":13,"method":"customization/list","params":{}}"#,
            r#"{"jsonrpc":"2.0","id":14,"method":"learn/draft","params":{"kind":"rule","slug":"demo","title":"Demo","body":"Keep tests fast."}}"#,
            r#"{"jsonrpc":"2.0","id":15,"method":"session/set_model","params":{"sessionId":"acp-1","model":"gemini-4-neon","thinkingLevel":"xhigh"}}"#,
            r#"{"jsonrpc":"2.0","id":16,"method":"settings/get","params":{}}"#,
            r#"{"jsonrpc":"2.0","id":17,"method":"settings/update","params":{"preset":"strict","sandbox_enabled":true}}"#,
            r#"{"jsonrpc":"2.0","id":18,"method":"subagent/message","params":{"conversation_id":"sa-1","message":"status check"}}"#,
            r##"{"jsonrpc":"2.0","id":19,"method":"learn/apply","params":{"kind":"rule","slug":"demo","markdown":"# Demo\n","confirmed_sha256_hex":"0000000000000000000000000000000000000000000000000000000000000000"}}"##,
            r#"{"jsonrpc":"2.0","id":20,"method":"schedule/create","params":{"repo_root":"/repo","cron_expr":"0 * * * *","prompt_text":"check","enabled":true}}"#,
            r#"{"jsonrpc":"2.0","id":21,"method":"browser/navigate","params":{"profile":"default","url":"https://example.com"}}"#,
            r#"not-json"#,
        ]
        .join("\n")
            + "\n";

        let mut server = AcpServer::new(AcpServerConfig {
            state_dir: None,
            sandbox: true,
            add_dirs: Vec::new(),
        });
        let mut out = Vec::new();
        server.serve_streams(Cursor::new(input.as_bytes()), &mut out)?;
        let text = String::from_utf8(out)?;
        let lines: Vec<Value> = text
            .lines()
            .map(serde_json::from_str)
            .collect::<Result<Vec<_>, _>>()?;

        assert!(
            lines
                .iter()
                .any(|v| v["id"] == 1 && v["result"]["capabilities"]["planMode"] == true)
        );
        assert!(
            lines
                .iter()
                .any(|v| v["id"] == 2 && v["result"]["sessionId"] == "acp-1")
        );
        assert!(
            lines
                .iter()
                .any(|v| v["id"] == 3 && v["result"]["mode"] == "Explore")
        );
        assert!(
            lines
                .iter()
                .any(|v| v["method"] == "session/update" && v["params"]["update"] == "plan_update")
        );
        assert!(
            lines
                .iter()
                .any(|v| v["id"] == 5 && v["result"]["sessionId"] == "acp-2")
        );
        assert!(
            lines
                .iter()
                .any(|v| v["id"] == 6 && v["error"]["code"] == JSONRPC_METHOD_NOT_FOUND)
        );
        assert!(lines.iter().any(|v| {
            v["id"] == 7
                && v["result"]["sessions"]
                    .as_array()
                    .is_some_and(|a| a.len() == 2)
        }));
        assert!(
            lines
                .iter()
                .any(|v| v["id"] == 8 && v["result"]["circuit_breaker_state"] == "offline")
        );
        assert!(
            lines
                .iter()
                .any(|v| v["id"] == 9 && v["result"]["schedules"].is_array())
        );
        assert!(
            lines
                .iter()
                .any(|v| v["id"] == 10 && v["result"]["profile"] == "default")
        );
        assert!(lines.iter().any(|v| {
            v["method"] == "session/update" && v["params"]["update"] == "side_question"
        }));
        assert!(
            lines
                .iter()
                .any(|v| v["id"] == 12 && v["result"]["subagents"].is_array())
        );
        assert!(
            lines
                .iter()
                .any(|v| v["id"] == 13 && v["result"]["skills"].is_array())
        );
        assert!(lines.iter().any(|v| {
            v["id"] == 14 && v["result"]["target_rel_path"] == ".agents/rules/demo.md"
        }));
        assert!(
            lines
                .iter()
                .any(|v| v["id"] == 15 && v["result"]["model"] == "gemini-4-neon")
        );
        assert!(
            lines
                .iter()
                .any(|v| v["id"] == 16 && v["result"]["sandbox_enabled"] == true)
        );
        assert!(
            lines
                .iter()
                .any(|v| v["id"] == 17 && v["result"]["preset"] == "strict")
        );
        assert!(
            lines
                .iter()
                .any(|v| v["id"] == 18 && v["result"]["conversation_id"] == "sa-1")
        );
        assert!(
            lines
                .iter()
                .any(|v| v["id"] == 19 && v["result"]["target_rel_path"] == ".agents/rules/demo.md")
        );
        assert!(
            lines
                .iter()
                .any(|v| v["id"] == 20 && v["result"]["prompt_text"] == "check")
        );
        assert!(
            lines
                .iter()
                .any(|v| v["id"] == 21 && v["result"]["url"] == "https://example.com")
        );
        assert!(
            lines
                .iter()
                .any(|v| v["error"]["code"] == JSONRPC_PARSE_ERROR)
        );
        Ok(())
    }

    #[test]
    fn acp_hardening_bounds_sandbox_and_input_validation() -> Result<(), Box<dyn std::error::Error>>
    {
        let mut server = AcpServer::new(AcpServerConfig {
            state_dir: None,
            sandbox: true,
            add_dirs: Vec::new(),
        });

        // Oversized line returns INVALID_REQUEST and subsequent valid line still succeeds.
        let mut stream_in = "x".repeat(MAX_ACP_LINE_BYTES + 128);
        stream_in.push('\n');
        stream_in.push_str(r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}"#);
        stream_in.push('\n');
        let mut out = Vec::new();
        server.serve_streams(Cursor::new(stream_in.as_bytes()), &mut out)?;
        let out_lines: Vec<Value> = String::from_utf8(out)?
            .lines()
            .map(serde_json::from_str)
            .collect::<Result<Vec<_>, _>>()?;
        assert_eq!(out_lines.len(), 2);
        assert_eq!(out_lines[0]["error"]["code"], JSONRPC_INVALID_REQUEST);
        assert_eq!(out_lines[1]["id"], 1);

        // Invalid jsonrpc version rejected.
        let bad_ver = server.handle_line(r#"{"jsonrpc":"1.0","id":2,"method":"initialize"}"#);
        assert_eq!(bad_ver[0]["error"]["code"], JSONRPC_INVALID_REQUEST);

        // Sandbox downgrade rejected in session/new and settings/update.
        let sd1 = server.handle_line(
            r#"{"jsonrpc":"2.0","id":3,"method":"session/new","params":{"cwd":"/repo","sandbox":false}}"#,
        );
        assert_eq!(sd1[0]["error"]["code"], JSONRPC_INVALID_PARAMS);
        let sd2 = server.handle_line(
            r#"{"jsonrpc":"2.0","id":4,"method":"settings/update","params":{"sandbox_enabled":false}}"#,
        );
        assert_eq!(sd2[0]["error"]["code"], JSONRPC_INVALID_PARAMS);

        // cwd / addDirs traversal and BiDi rejected; MAX_ACP_ADD_DIRS enforced.
        let bad_cwd = server.handle_line(
            r#"{"jsonrpc":"2.0","id":5,"method":"session/new","params":{"cwd":"/repo/../etc"}}"#,
        );
        assert_eq!(bad_cwd[0]["error"]["code"], JSONRPC_INVALID_PARAMS);
        let bidi_cwd = server.handle_line(
            "{\"jsonrpc\":\"2.0\",\"id\":6,\"method\":\"session/new\",\"params\":{\"cwd\":\"/repo/a\u{202E}b\"}}",
        );
        assert_eq!(bidi_cwd[0]["error"]["code"], JSONRPC_INVALID_PARAMS);
        let many_dirs: Vec<String> = (0..=MAX_ACP_ADD_DIRS).map(|i| format!("/d/{i}")).collect();
        let many_req = json!({
            "jsonrpc": "2.0",
            "id": 7,
            "method": "session/new",
            "params": { "cwd": "/repo", "addDirs": many_dirs }
        });
        assert_eq!(
            server.handle_line(&many_req.to_string())[0]["error"]["code"],
            JSONRPC_INVALID_PARAMS
        );

        // Valid session created for set_model check.
        let ok_new = server.handle_line(
            r#"{"jsonrpc":"2.0","id":8,"method":"session/new","params":{"cwd":"/repo"}}"#,
        );
        let sid = ok_new[0]["result"]["sessionId"]
            .as_str()
            .ok_or("missing sessionId")?
            .to_owned();
        let bad_think = json!({
            "jsonrpc": "2.0",
            "id": 9,
            "method": "session/set_model",
            "params": { "sessionId": sid, "model": "local", "thinkingLevel": "turbo" }
        });
        assert_eq!(
            server.handle_line(&bad_think.to_string())[0]["error"]["code"],
            JSONRPC_INVALID_PARAMS
        );
        let bad_model = json!({
            "jsonrpc": "2.0",
            "id": 10,
            "method": "session/set_model",
            "params": { "sessionId": sid, "model": "bad\u{202E}m", "thinkingLevel": "high" }
        });
        assert_eq!(
            server.handle_line(&bad_model.to_string())[0]["error"]["code"],
            JSONRPC_INVALID_PARAMS
        );

        // Slug traversal, bad browser URL scheme, and bad profile rejected.
        let bad_draft = server.handle_line(
            r#"{"jsonrpc":"2.0","id":11,"method":"learn/draft","params":{"kind":"rule","slug":"../evil"}}"#,
        );
        assert_eq!(bad_draft[0]["error"]["code"], JSONRPC_INVALID_PARAMS);
        let bad_apply = server.handle_line(
            r#"{"jsonrpc":"2.0","id":12,"method":"learn/apply","params":{"kind":"rule","slug":"../evil","markdown":"x","confirmed_sha256_hex":"0000000000000000000000000000000000000000000000000000000000000000"}}"#,
        );
        assert_eq!(bad_apply[0]["error"]["code"], JSONRPC_INVALID_PARAMS);
        for bad_url in ["javascript:alert(1)", "file:///etc/passwd", "https://"] {
            let nav = json!({
                "jsonrpc": "2.0",
                "id": 13,
                "method": "browser/navigate",
                "params": { "profile": "default", "url": bad_url }
            });
            assert_eq!(
                server.handle_line(&nav.to_string())[0]["error"]["code"],
                JSONRPC_INVALID_PARAMS
            );
        }
        let bad_prof = server.handle_line(
            r#"{"jsonrpc":"2.0","id":14,"method":"browser/snapshot","params":{"profile":"../p"}}"#,
        );
        assert_eq!(bad_prof[0]["error"]["code"], JSONRPC_INVALID_PARAMS);

        // Session cap enforced on session/new and session/fork.
        for _ in 1..MAX_ACP_SESSIONS {
            let r = server.handle_line(
                r#"{"jsonrpc":"2.0","id":15,"method":"session/new","params":{"cwd":"/repo"}}"#,
            );
            assert!(r[0]["result"].is_object());
        }
        let over_new = server.handle_line(
            r#"{"jsonrpc":"2.0","id":16,"method":"session/new","params":{"cwd":"/repo"}}"#,
        );
        assert_eq!(over_new[0]["error"]["code"], JSONRPC_INVALID_REQUEST);
        let over_fork = json!({
            "jsonrpc": "2.0",
            "id": 17,
            "method": "session/fork",
            "params": { "sessionId": sid }
        });
        assert_eq!(
            server.handle_line(&over_fork.to_string())[0]["error"]["code"],
            JSONRPC_INVALID_REQUEST
        );
        Ok(())
    }

    #[test]
    fn official_acp_v1_handshake_content_blocks_and_cancel_notification() {
        assert_eq!(ACP_ERR_AUTH_REQUIRED, -32001);
        assert_eq!(ACP_ERR_RESOURCE_NOT_FOUND, -32002);
        assert_eq!(ACP_ERR_POLICY_DENIED, -32003);
        assert_eq!(ACP_ERR_SESSION_BUSY, -32004);

        let mut server = AcpServer::new(AcpServerConfig {
            state_dir: None,
            sandbox: true,
            add_dirs: Vec::new(),
        });
        let init = server.handle_line(
            r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":1,"clientCapabilities":{}}}"#,
        );
        assert_eq!(init.len(), 1);
        assert_eq!(init[0]["result"]["protocolVersion"], 1);
        assert_eq!(init[0]["result"]["agentInfo"]["name"], "srx");
        assert!(init[0]["result"]["agentCapabilities"].is_object());
        assert!(init[0]["result"]["_meta"]["sharbh"].is_object());

        let created = server.handle_line(
            r#"{"jsonrpc":"2.0","id":2,"method":"session/new","params":{"cwd":"/repo"}}"#,
        );
        let sid = created[0]["result"]["sessionId"]
            .as_str()
            .unwrap_or_default()
            .to_owned();
        let prompt_req = json!({
            "jsonrpc": "2.0",
            "id": 3,
            "method": "session/prompt",
            "params": {
                "sessionId": sid,
                "prompt": [
                    { "type": "text", "text": "hello" },
                    { "type": "text", "text": "world" }
                ]
            }
        });
        let frames = server.handle_line(&prompt_req.to_string());
        assert!(frames.iter().any(|f| {
            f["method"] == "session/update"
                && f["params"]["update"]["sessionUpdate"] == "agent_message_chunk"
                && f["params"]["update"]["content"]["type"] == "text"
        }));
        assert!(
            frames
                .iter()
                .any(|f| f["id"] == 3 && f["result"].is_object())
        );

        let cancel = json!({
            "jsonrpc": "2.0",
            "method": "session/cancel",
            "params": { "sessionId": sid }
        });
        let cancel_frames = server.handle_line(&cancel.to_string());
        assert!(cancel_frames.is_empty());
        assert!(server.sessions.get(&sid).is_some_and(|s| s.cancelled));
    }

    #[test]
    fn daemon_error_mapping_and_session_state_roundtrip() -> Result<(), Box<dyn std::error::Error>>
    {
        assert_eq!(
            map_daemon_error_code("unauthorized token"),
            ACP_ERR_AUTH_REQUIRED
        );
        assert_eq!(
            map_daemon_error_code("session not found"),
            ACP_ERR_RESOURCE_NOT_FOUND
        );
        assert_eq!(
            map_daemon_error_code("policy denied"),
            ACP_ERR_POLICY_DENIED
        );
        assert_eq!(
            map_daemon_error_code("turn already in progress"),
            ACP_ERR_SESSION_BUSY
        );
        assert_eq!(map_daemon_error_code("bad input"), JSONRPC_INVALID_PARAMS);

        let st = AcpSessionState {
            session_id: "acp-1".to_owned(),
            daemon_session_id: Some("01900000-0000-7000-8000-000000000001".to_owned()),
            cwd: "/repo".to_owned(),
            mode: "Build".to_owned(),
            model: "local-default".to_owned(),
            thinking_level: "high".to_owned(),
            sandbox: true,
            add_dirs: Vec::new(),
            cancelled: false,
            turn_count: 1,
        };
        let encoded = serde_json::to_string(&st)?;
        let decoded: AcpSessionState = serde_json::from_str(&encoded)?;
        assert_eq!(decoded, st);
        Ok(())
    }

    #[test]
    fn acp_browser_viewport_and_design_methods_fallback_and_validate() {
        let mut server = AcpServer::new(AcpServerConfig {
            state_dir: None,
            sandbox: true,
            add_dirs: Vec::new(),
        });
        for method in [
            "browser/resize",
            "browser/input",
            "browser/history",
            "browser/close",
        ] {
            let bad = json!({
                "jsonrpc": "2.0",
                "id": 100,
                "method": method,
                "params": { "profile": "../bad" }
            });
            assert_eq!(
                server.handle_line(&bad.to_string())[0]["error"]["code"],
                JSONRPC_INVALID_PARAMS
            );
            let ok = json!({
                "jsonrpc": "2.0",
                "id": 101,
                "method": method,
                "params": { "profile": "default", "width": 800, "height": 600, "action": "back" }
            });
            assert!(server.handle_line(&ok.to_string())[0]["result"].is_object());
        }
        let oversized_payload = "x".repeat(4097);
        for (method, params) in [
            (
                "browser/resize",
                json!({ "profile": "default", "width": 0, "height": 720 }),
            ),
            (
                "browser/resize",
                json!({ "profile": "default", "width": 1280, "height": 4097 }),
            ),
            (
                "browser/input",
                json!({ "profile": "default", "kind": "teleport" }),
            ),
            (
                "browser/input",
                json!({ "profile": "default", "kind": "key", "payload_json": "a\nb" }),
            ),
            (
                "browser/input",
                json!({ "profile": "default", "kind": "type", "payload_json": oversized_payload }),
            ),
            (
                "browser/history",
                json!({ "profile": "default", "action": "clear_all" }),
            ),
        ] {
            let bad = json!({
                "jsonrpc": "2.0",
                "id": 105,
                "method": method,
                "params": params
            });
            assert_eq!(
                server.handle_line(&bad.to_string())[0]["error"]["code"],
                JSONRPC_INVALID_PARAMS
            );
        }
        let list_ok = json!({
            "jsonrpc": "2.0",
            "id": 106,
            "method": "browser/history",
            "params": { "profile": "default", "action": "list" }
        });
        assert!(server.handle_line(&list_ok.to_string())[0]["result"].is_object());
        let ov = json!({
            "jsonrpc": "2.0",
            "id": 102,
            "method": "design/overlay",
            "params": { "toggle_modes": ["A"] }
        });
        assert_eq!(
            server.handle_line(&ov.to_string())[0]["result"]["grid_columns"],
            12
        );
        let bad_sm = json!({
            "jsonrpc": "2.0",
            "id": 103,
            "method": "design/sourcemap",
            "params": { "map_rel_path": "../secret.map" }
        });
        assert_eq!(
            server.handle_line(&bad_sm.to_string())[0]["error"]["code"],
            JSONRPC_INVALID_PARAMS
        );
        let ok_sm = json!({
            "jsonrpc": "2.0",
            "id": 104,
            "method": "design/sourcemap",
            "params": { "map_rel_path": "dist/app.js.map", "generated_line": 1, "generated_column": 2 }
        });
        assert_eq!(
            server.handle_line(&ok_sm.to_string())[0]["result"]["found"],
            false
        );
    }

    #[test]
    fn acp_jsonrpc_invalid_request_and_unknown_notification() {
        let mut server = AcpServer::new(AcpServerConfig::default());
        // Invalid JSON stays a Parse error.
        let parse = server.handle_line("not-json");
        assert_eq!(parse[0]["error"]["code"], JSONRPC_PARSE_ERROR);
        // Valid JSON that is not a request is an Invalid Request and keeps its id.
        let no_method = server.handle_line(r#"{"jsonrpc":"2.0","id":1}"#);
        assert_eq!(no_method[0]["id"], 1);
        assert_eq!(no_method[0]["error"]["code"], JSONRPC_INVALID_REQUEST);
        let array = server.handle_line("[]");
        assert_eq!(array[0]["error"]["code"], JSONRPC_INVALID_REQUEST);
        // An unknown notification gets no reply; the same method with an id still does.
        assert!(server.handle_line(r#"{"jsonrpc":"2.0","method":"$/foo"}"#).is_empty());
        let unknown = server.handle_line(r#"{"jsonrpc":"2.0","id":2,"method":"$/foo"}"#);
        assert_eq!(unknown[0]["error"]["code"], JSONRPC_METHOD_NOT_FOUND);
    }

    #[test]
    fn acp_media_stat_preview_and_settings_work_mode_validation() {
        let mut server = AcpServer::new(AcpServerConfig {
            state_dir: None,
            sandbox: true,
            add_dirs: Vec::new(),
        });

        let ok_set = json!({
            "jsonrpc": "2.0",
            "id": 201,
            "method": "settings/update",
            "params": { "work_mode": "knowledge_work", "browser_tab_muted": true }
        });
        let res = &server.handle_line(&ok_set.to_string())[0]["result"];
        assert_eq!(res["work_mode"], "knowledge_work");
        assert_eq!(res["browser_tab_muted"], true);

        let bad_set = json!({
            "jsonrpc": "2.0",
            "id": 202,
            "method": "settings/update",
            "params": { "work_mode": "invalid_mode" }
        });
        assert_eq!(
            server.handle_line(&bad_set.to_string())[0]["error"]["code"],
            JSONRPC_INVALID_PARAMS
        );

        let ok_stat = json!({
            "jsonrpc": "2.0",
            "id": 203,
            "method": "media/stat",
            "params": { "rel_path": "docs/spec.pdf" }
        });
        let stat_res = &server.handle_line(&ok_stat.to_string())[0]["result"];
        assert_eq!(stat_res["rel_path"], "docs/spec.pdf");
        assert_eq!(stat_res["os_handoff_required"], true);

        for bad_path in ["../secret.pdf", "/etc/passwd"] {
            let bad_stat = json!({
                "jsonrpc": "2.0",
                "id": 204,
                "method": "media/stat",
                "params": { "rel_path": bad_path }
            });
            assert_eq!(
                server.handle_line(&bad_stat.to_string())[0]["error"]["code"],
                JSONRPC_INVALID_PARAMS
            );
        }

        let ok_prev = json!({
            "jsonrpc": "2.0",
            "id": 205,
            "method": "media/preview",
            "params": { "rel_path": "docs/spec.pdf", "max_width": 512, "max_height": 512, "page_index": 2 }
        });
        let prev_res = &server.handle_line(&ok_prev.to_string())[0]["result"];
        assert_eq!(prev_res["rel_path"], "docs/spec.pdf");
        assert_eq!(prev_res["format"], "offline");

        for bad_params in [
            json!({ "rel_path": "../secret.pdf" }),
            json!({ "rel_path": "docs/spec\u{E0041}.pdf" }),
            json!({ "rel_path": "docs/spec\u{200B}.pdf" }),
            json!({ "rel_path": " docs/spec.pdf" }),
            json!({ "rel_path": "docs/spec.pdf", "max_width": 0 }),
            json!({ "rel_path": "docs/spec.pdf", "max_width": "512" }),
            json!({ "rel_path": "docs/spec.pdf", "max_height": -1 }),
            json!({ "rel_path": "docs/spec.pdf", "max_height": 9999 }),
            json!({ "rel_path": "docs/spec.pdf", "page_index": 5000 }),
            json!({ "rel_path": "docs/spec.pdf", "page_index": "0" }),
            json!({ "rel_path": "docs/spec.pdf", "worktree_id": "../wt" }),
            json!({ "rel_path": "docs/spec.pdf", "worktree_id": 42 }),
        ] {
            let bad_prev = json!({
                "jsonrpc": "2.0",
                "id": 206,
                "method": "media/preview",
                "params": bad_params
            });
            assert_eq!(
                server.handle_line(&bad_prev.to_string())[0]["error"]["code"],
                JSONRPC_INVALID_PARAMS
            );
        }
        let bad_msg = server.handle_line(&bad_set.to_string())[0]["error"]["message"]
            .as_str()
            .unwrap_or("")
            .to_owned();
        assert!(!bad_msg.contains("invalid_mode"));
    }

    #[test]
    fn acp_char_guards_match_canonical_invisible_scalars_and_prompt_allows_newlines() {
        assert!(!is_unsafe_prompt_char('\n'));
        assert!(!is_unsafe_prompt_char('\t'));
        for ch in [
            '\u{00AD}',
            '\u{034F}',
            '\u{180E}',
            '\u{200B}',
            '\u{3164}',
            '\u{FFA0}',
            '\u{FFF9}',
            '\u{E0001}',
        ] {
            assert!(
                is_unsafe_acp_char(ch),
                "expected unsafe ACP char for U+{:04X}",
                ch as u32
            );
            assert!(
                is_unsafe_prompt_char(ch),
                "expected unsafe prompt char for U+{:04X}",
                ch as u32
            );
        }
    }
}
