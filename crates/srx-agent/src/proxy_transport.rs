//! Loopback-only incremental OpenAI and Anthropic SSE transport for `srx-agent` (`CHAT_STREAM_V1`).

use crate::AgentToolCall;
use crate::loop_exec::extract_tool_calls;
use srx_policy::StreamingTokenRedactor;
use srx_proto::ChatErrorCode;
use std::collections::BTreeMap;
use std::net::IpAddr;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

/// Default idle timeout between consecutive SSE bytes (`60 s`).
pub const SSE_IDLE_TIMEOUT: Duration = Duration::from_secs(60);

/// Default maximum wall-clock duration for one streaming completion (`300 s`).
pub const SSE_MAX_DURATION: Duration = Duration::from_secs(300);

const MAX_HEADER_BYTES: usize = 64 * 1024;
const MAX_LINE_BYTES: usize = 1024 * 1024;
const MAX_ERROR_BODY_BYTES: usize = 64 * 1024;
const READ_BUF_BYTES: usize = 8 * 1024;

/// Wire protocol dialect for streaming SSE chat completions.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StreamProtocol {
    OpenAi,
    Anthropic,
}

/// Target loopback backend configuration for one streaming turn.
#[derive(Clone, Debug)]
pub struct StreamingBackendConfig {
    pub host: String,
    pub port: u16,
    pub path: String,
    pub protocol: StreamProtocol,
    pub model_id: String,
    pub provider_header: Option<String>,
    pub credential_slot: Option<String>,
    pub receipt_header: Option<String>,
}

/// One scrubbed incremental delta emitted while streaming.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StreamDelta {
    Text(String),
    Reasoning(String),
}

/// Error returned by [`stream_chat_turn`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StreamTurnError {
    pub code: ChatErrorCode,
    pub detail: String,
}

/// Aggregated result of one completed streaming turn.
#[derive(Clone, Debug, Default)]
pub struct StreamTurnResult {
    pub assistant_text: String,
    pub reasoning_text: String,
    pub tool_calls: Vec<AgentToolCall>,
    pub redactions: u32,
}

/// Rejects any non-loopback host before opening a TCP socket.
pub fn validate_loopback_host(host: &str) -> Result<(), StreamTurnError> {
    let trimmed = host.trim().trim_start_matches('[').trim_end_matches(']');
    if trimmed.eq_ignore_ascii_case("localhost") {
        return Ok(());
    }
    if let Ok(ip) = trimmed.parse::<IpAddr>()
        && ip.is_loopback()
    {
        return Ok(());
    }
    Err(StreamTurnError {
        code: ChatErrorCode::EgressBlocked,
        detail: format!("non-loopback backend host rejected: {host}"),
    })
}

/// Maps HTTP status codes to structured [`ChatErrorCode`] values.
pub fn map_http_status_error(status: u16, body: &str) -> StreamTurnError {
    let snippet: String = body.trim().chars().take(240).collect();
    let code = match status {
        401 | 403 => ChatErrorCode::AuthInvalid,
        408 | 504 => ChatErrorCode::SseIdleTimeout,
        429 => ChatErrorCode::RateLimited,
        _ => ChatErrorCode::ProviderError,
    };
    let detail = if snippet.is_empty() {
        format!("backend returned HTTP {status}")
    } else {
        format!("backend returned HTTP {status}: {snippet}")
    };
    StreamTurnError { code, detail }
}

/// Sends an HTTP/1.1 POST request to a loopback endpoint and parses SSE deltas incrementally.
pub async fn stream_chat_turn<F>(
    cfg: &StreamingBackendConfig,
    body_bytes: &[u8],
    idle_timeout: Duration,
    max_duration: Duration,
    mut on_delta: F,
) -> Result<StreamTurnResult, StreamTurnError>
where
    F: FnMut(StreamDelta),
{
    validate_loopback_host(&cfg.host)?;
    let addr = format!("{}:{}", cfg.host, cfg.port);
    let mut stream = tokio::time::timeout(idle_timeout, TcpStream::connect(&addr))
        .await
        .map_err(|_| StreamTurnError {
            code: ChatErrorCode::SseIdleTimeout,
            detail: format!("connect {addr} timed out"),
        })?
        .map_err(|e| StreamTurnError {
            code: ChatErrorCode::ProviderError,
            detail: format!("connect {addr} failed: {e}"),
        })?;

    let request = build_http_request(cfg, body_bytes)?;
    tokio::time::timeout(idle_timeout, async {
        stream.write_all(&request).await?;
        stream.flush().await
    })
    .await
    .map_err(|_| StreamTurnError {
        code: ChatErrorCode::SseIdleTimeout,
        detail: "write request timed out".to_owned(),
    })?
    .map_err(|e| StreamTurnError {
        code: ChatErrorCode::ProviderError,
        detail: format!("write request failed: {e}"),
    })?;

    let deadline = tokio::time::Instant::now() + max_duration;
    let mut raw_buf = Vec::with_capacity(READ_BUF_BYTES);
    let (status, is_chunked, header_end) =
        read_http_headers(&mut stream, &mut raw_buf, idle_timeout, deadline).await?;
    let initial_body = raw_buf.split_off(header_end);

    if !(200..300).contains(&status) {
        let mut err_bytes = initial_body;
        while err_bytes.len() < MAX_ERROR_BODY_BYTES {
            let mut chunk = [0u8; 2048];
            let n = match tokio::time::timeout(idle_timeout, stream.read(&mut chunk)).await {
                Ok(Ok(n)) => n,
                _ => break,
            };
            if n == 0 {
                break;
            }
            let take = n.min(MAX_ERROR_BODY_BYTES - err_bytes.len());
            err_bytes.extend_from_slice(&chunk[..take]);
        }
        let body_text = String::from_utf8_lossy(&err_bytes);
        return Err(map_http_status_error(status, &body_text));
    }

    let mut decoder = ChunkedDecoder::new(is_chunked);
    let mut sse = SseParser::new(cfg.protocol);
    let mut result = StreamTurnResult::default();
    let mut text_redactor = StreamingTokenRedactor::new();
    let mut reasoning_redactor = StreamingTokenRedactor::new();

    if !initial_body.is_empty() {
        let decoded = decoder.push(&initial_body)?;
        sse.feed(
            &decoded,
            &mut text_redactor,
            &mut reasoning_redactor,
            &mut result,
            &mut on_delta,
        );
    }

    let mut read_buf = [0u8; READ_BUF_BYTES];
    while !sse.done && !decoder.eof {
        let now = tokio::time::Instant::now();
        if now >= deadline {
            return Err(StreamTurnError {
                code: ChatErrorCode::SseMaxDuration,
                detail: "streaming response exceeded max duration".to_owned(),
            });
        }
        let wait = idle_timeout.min(deadline.saturating_duration_since(now));
        let n = tokio::time::timeout(wait, stream.read(&mut read_buf))
            .await
            .map_err(|_| StreamTurnError {
                code: ChatErrorCode::SseIdleTimeout,
                detail: "streaming response timed out waiting for bytes".to_owned(),
            })?
            .map_err(|e| StreamTurnError {
                code: ChatErrorCode::ProviderError,
                detail: format!("read response failed: {e}"),
            })?;
        if n == 0 {
            break;
        }
        let decoded = decoder.push(&read_buf[..n])?;
        if !decoded.is_empty() {
            sse.feed(
                &decoded,
                &mut text_redactor,
                &mut reasoning_redactor,
                &mut result,
                &mut on_delta,
            );
        }
    }

    sse.finish(
        &mut text_redactor,
        &mut reasoning_redactor,
        &mut result,
        &mut on_delta,
    );
    result.redactions = text_redactor
        .redaction_count()
        .saturating_add(reasoning_redactor.redaction_count());
    if result.tool_calls.is_empty() && !result.assistant_text.is_empty() {
        result.tool_calls = extract_tool_calls(&result.assistant_text);
    }
    Ok(result)
}

fn sanitize_header_value(raw: &str) -> Result<String, StreamTurnError> {
    if raw.contains('\r') || raw.contains('\n') || raw.contains('\0') {
        return Err(StreamTurnError {
            code: ChatErrorCode::ProviderError,
            detail: "invalid control character in HTTP header value".to_owned(),
        });
    }
    Ok(raw.to_owned())
}

fn build_http_request(
    cfg: &StreamingBackendConfig,
    body_bytes: &[u8],
) -> Result<Vec<u8>, StreamTurnError> {
    let path = sanitize_header_value(&cfg.path)?;
    let host = sanitize_header_value(&cfg.host)?;
    let mut head = format!(
        "POST {path} HTTP/1.1\r\n\
         Host: {host}:{port}\r\n\
         Content-Type: application/json\r\n\
         Accept: text/event-stream\r\n\
         Content-Length: {len}\r\n\
         Connection: close\r\n",
        port = cfg.port,
        len = body_bytes.len()
    );
    if let Some(ref provider) = cfg.provider_header {
        let val = sanitize_header_value(provider)?;
        head.push_str(&format!("X-Srx-Provider: {val}\r\n"));
    }
    if let Some(ref slot) = cfg.credential_slot {
        let val = sanitize_header_value(slot)?;
        head.push_str(&format!("X-Srx-Credential-Slot: {val}\r\n"));
    }
    if let Some(ref receipt) = cfg.receipt_header {
        let val = sanitize_header_value(receipt)?;
        head.push_str(&format!("X-Srx-Declassification-Receipt: {val}\r\n"));
    }
    head.push_str("\r\n");
    let mut req = Vec::with_capacity(head.len() + body_bytes.len());
    req.extend_from_slice(head.as_bytes());
    req.extend_from_slice(body_bytes);
    Ok(req)
}

async fn read_http_headers(
    stream: &mut TcpStream,
    buf: &mut Vec<u8>,
    idle_timeout: Duration,
    deadline: tokio::time::Instant,
) -> Result<(u16, bool, usize), StreamTurnError> {
    let mut chunk = [0u8; 2048];
    loop {
        if let Some(pos) = find_header_end(buf) {
            let header_text = String::from_utf8_lossy(&buf[..pos]);
            let mut lines = header_text.split("\r\n");
            let status_line = lines.next().unwrap_or("");
            let status = status_line
                .split_whitespace()
                .nth(1)
                .and_then(|s| s.parse::<u16>().ok())
                .ok_or_else(|| StreamTurnError {
                    code: ChatErrorCode::ProviderError,
                    detail: format!("invalid HTTP status line: {status_line}"),
                })?;
            let is_chunked = lines.any(|line| {
                if let Some((k, v)) = line.split_once(':') {
                    k.trim().eq_ignore_ascii_case("transfer-encoding")
                        && v.to_ascii_lowercase().contains("chunked")
                } else {
                    false
                }
            });
            return Ok((status, is_chunked, pos + 4));
        }
        if buf.len() >= MAX_HEADER_BYTES {
            return Err(StreamTurnError {
                code: ChatErrorCode::ProviderError,
                detail: "HTTP response headers exceeded 64 KiB cap".to_owned(),
            });
        }
        let now = tokio::time::Instant::now();
        if now >= deadline {
            return Err(StreamTurnError {
                code: ChatErrorCode::SseMaxDuration,
                detail: "timed out reading HTTP response headers".to_owned(),
            });
        }
        let wait = idle_timeout.min(deadline.saturating_duration_since(now));
        let n = tokio::time::timeout(wait, stream.read(&mut chunk))
            .await
            .map_err(|_| StreamTurnError {
                code: ChatErrorCode::SseIdleTimeout,
                detail: "idle timeout reading HTTP response headers".to_owned(),
            })?
            .map_err(|e| StreamTurnError {
                code: ChatErrorCode::ProviderError,
                detail: format!("read HTTP headers failed: {e}"),
            })?;
        if n == 0 {
            return Err(StreamTurnError {
                code: ChatErrorCode::ProviderError,
                detail: "EOF before HTTP response headers finished".to_owned(),
            });
        }
        buf.extend_from_slice(&chunk[..n]);
    }
}

fn find_header_end(buf: &[u8]) -> Option<usize> {
    buf.windows(4).position(|w| w == b"\r\n\r\n")
}

struct ChunkedDecoder {
    enabled: bool,
    eof: bool,
    buf: Vec<u8>,
    remaining: Option<usize>,
}

impl ChunkedDecoder {
    fn new(enabled: bool) -> Self {
        Self {
            enabled,
            eof: false,
            buf: Vec::new(),
            remaining: None,
        }
    }

    fn push(&mut self, input: &[u8]) -> Result<Vec<u8>, StreamTurnError> {
        if !self.enabled {
            return Ok(input.to_vec());
        }
        self.buf.extend_from_slice(input);
        let mut out = Vec::new();
        loop {
            if let Some(rem) = self.remaining {
                if rem == 0 {
                    if self.buf.len() < 2 {
                        break;
                    }
                    if &self.buf[..2] == b"\r\n" {
                        self.buf.drain(..2);
                        self.remaining = None;
                        continue;
                    }
                    return Err(StreamTurnError {
                        code: ChatErrorCode::ProviderError,
                        detail: "invalid chunk terminator in chunked response".to_owned(),
                    });
                }
                let take = rem.min(self.buf.len());
                if take == 0 {
                    break;
                }
                out.extend_from_slice(&self.buf[..take]);
                self.buf.drain(..take);
                self.remaining = Some(rem - take);
            } else {
                let Some(pos) = self.buf.windows(2).position(|w| w == b"\r\n") else {
                    break;
                };
                let size_line = String::from_utf8_lossy(&self.buf[..pos]);
                let hex = size_line.split(';').next().unwrap_or("").trim();
                let size = usize::from_str_radix(hex, 16).map_err(|_| StreamTurnError {
                    code: ChatErrorCode::ProviderError,
                    detail: format!("invalid chunk size: {hex}"),
                })?;
                self.buf.drain(..pos + 2);
                if size == 0 {
                    self.eof = true;
                    break;
                }
                self.remaining = Some(size);
            }
        }
        Ok(out)
    }
}

#[derive(Default)]
struct PartialToolCall {
    id: String,
    name: String,
    args_json: String,
}

struct SseParser {
    protocol: StreamProtocol,
    line_buf: Vec<u8>,
    event_name: Option<String>,
    data_lines: Vec<String>,
    done: bool,
    tools: BTreeMap<usize, PartialToolCall>,
}

impl SseParser {
    fn new(protocol: StreamProtocol) -> Self {
        Self {
            protocol,
            line_buf: Vec::new(),
            event_name: None,
            data_lines: Vec::new(),
            done: false,
            tools: BTreeMap::new(),
        }
    }

    fn feed<F>(
        &mut self,
        bytes: &[u8],
        text_redactor: &mut StreamingTokenRedactor,
        reasoning_redactor: &mut StreamingTokenRedactor,
        result: &mut StreamTurnResult,
        on_delta: &mut F,
    ) where
        F: FnMut(StreamDelta),
    {
        for &b in bytes {
            if b == b'\n' {
                let mut line = std::mem::take(&mut self.line_buf);
                if line.last() == Some(&b'\r') {
                    line.pop();
                }
                let text = String::from_utf8_lossy(&line);
                self.handle_line(&text, text_redactor, reasoning_redactor, result, on_delta);
            } else if self.line_buf.len() < MAX_LINE_BYTES {
                self.line_buf.push(b);
            }
        }
    }

    fn finish<F>(
        &mut self,
        text_redactor: &mut StreamingTokenRedactor,
        reasoning_redactor: &mut StreamingTokenRedactor,
        result: &mut StreamTurnResult,
        on_delta: &mut F,
    ) where
        F: FnMut(StreamDelta),
    {
        if !self.line_buf.is_empty() {
            let mut line = std::mem::take(&mut self.line_buf);
            if line.last() == Some(&b'\r') {
                line.pop();
            }
            let text = String::from_utf8_lossy(&line);
            self.handle_line(&text, text_redactor, reasoning_redactor, result, on_delta);
        }
        if !self.data_lines.is_empty() {
            self.dispatch_event(text_redactor, reasoning_redactor, result, on_delta);
        }
        let rem_text = text_redactor.finish();
        if !rem_text.is_empty() {
            result.assistant_text.push_str(&rem_text);
            on_delta(StreamDelta::Text(rem_text));
        }
        let rem_reason = reasoning_redactor.finish();
        if !rem_reason.is_empty() {
            result.reasoning_text.push_str(&rem_reason);
            on_delta(StreamDelta::Reasoning(rem_reason));
        }
        for (_idx, partial) in std::mem::take(&mut self.tools) {
            if partial.name.is_empty() {
                continue;
            }
            let args = if partial.args_json.trim().is_empty() {
                serde_json::json!({})
            } else {
                serde_json::from_str(&partial.args_json).unwrap_or_else(|_| serde_json::json!({}))
            };
            result.tool_calls.push(AgentToolCall {
                id: if partial.id.is_empty() {
                    uuid::Uuid::now_v7().to_string()
                } else {
                    partial.id
                },
                name: partial.name,
                arguments: args,
            });
        }
    }

    fn handle_line<F>(
        &mut self,
        line: &str,
        text_redactor: &mut StreamingTokenRedactor,
        reasoning_redactor: &mut StreamingTokenRedactor,
        result: &mut StreamTurnResult,
        on_delta: &mut F,
    ) where
        F: FnMut(StreamDelta),
    {
        if line.is_empty() {
            self.dispatch_event(text_redactor, reasoning_redactor, result, on_delta);
            return;
        }
        if line.starts_with(':') {
            return;
        }
        if let Some(ev) = line.strip_prefix("event:") {
            self.event_name = Some(ev.trim().to_owned());
            return;
        }
        if let Some(data) = line.strip_prefix("data:") {
            self.data_lines.push(data.trim_start().to_owned());
        }
    }

    fn dispatch_event<F>(
        &mut self,
        text_redactor: &mut StreamingTokenRedactor,
        reasoning_redactor: &mut StreamingTokenRedactor,
        result: &mut StreamTurnResult,
        on_delta: &mut F,
    ) where
        F: FnMut(StreamDelta),
    {
        let ev = self.event_name.take();
        if self.data_lines.is_empty() {
            return;
        }
        let payload = self.data_lines.join("\n");
        self.data_lines.clear();
        if payload.trim() == "[DONE]" {
            self.done = true;
            return;
        }
        let Ok(val) = serde_json::from_str::<serde_json::Value>(&payload) else {
            return;
        };
        match self.protocol {
            StreamProtocol::OpenAi => {
                self.parse_openai(&val, text_redactor, reasoning_redactor, result, on_delta);
            }
            StreamProtocol::Anthropic => {
                self.parse_anthropic(
                    ev.as_deref(),
                    &val,
                    text_redactor,
                    reasoning_redactor,
                    result,
                    on_delta,
                );
            }
        }
    }

    fn parse_openai<F>(
        &mut self,
        val: &serde_json::Value,
        text_redactor: &mut StreamingTokenRedactor,
        reasoning_redactor: &mut StreamingTokenRedactor,
        result: &mut StreamTurnResult,
        on_delta: &mut F,
    ) where
        F: FnMut(StreamDelta),
    {
        let Some(choices) = val.get("choices").and_then(|v| v.as_array()) else {
            return;
        };
        for choice in choices {
            let Some(delta) = choice.get("delta") else {
                continue;
            };
            if let Some(content) = delta.get("content").and_then(|v| v.as_str()) {
                let safe = text_redactor.push_str(content);
                if !safe.is_empty() {
                    result.assistant_text.push_str(&safe);
                    on_delta(StreamDelta::Text(safe));
                }
            }
            if let Some(reasoning) = delta
                .get("reasoning_content")
                .or_else(|| delta.get("thinking"))
                .and_then(|v| v.as_str())
            {
                let safe = reasoning_redactor.push_str(reasoning);
                if !safe.is_empty() {
                    result.reasoning_text.push_str(&safe);
                    on_delta(StreamDelta::Reasoning(safe));
                }
            }
            if let Some(tc_arr) = delta.get("tool_calls").and_then(|v| v.as_array()) {
                for tc in tc_arr {
                    let idx = tc.get("index").and_then(|v| v.as_u64()).unwrap_or(0) as usize;
                    let entry = self.tools.entry(idx).or_default();
                    if let Some(id) = tc.get("id").and_then(|v| v.as_str()) {
                        entry.id = id.to_owned();
                    }
                    if let Some(func) = tc.get("function") {
                        if let Some(name) = func.get("name").and_then(|v| v.as_str()) {
                            entry.name.push_str(name);
                        }
                        if let Some(args) = func.get("arguments").and_then(|v| v.as_str()) {
                            entry.args_json.push_str(args);
                        }
                    }
                }
            }
        }
    }

    fn parse_anthropic<F>(
        &mut self,
        event_name: Option<&str>,
        val: &serde_json::Value,
        text_redactor: &mut StreamingTokenRedactor,
        reasoning_redactor: &mut StreamingTokenRedactor,
        result: &mut StreamTurnResult,
        on_delta: &mut F,
    ) where
        F: FnMut(StreamDelta),
    {
        let kind = event_name
            .or_else(|| val.get("type").and_then(|v| v.as_str()))
            .unwrap_or("");
        match kind {
            "content_block_start" => {
                let idx = val.get("index").and_then(|v| v.as_u64()).unwrap_or(0) as usize;
                if let Some(block) = val.get("content_block")
                    && block.get("type").and_then(|v| v.as_str()) == Some("tool_use")
                {
                    let entry = self.tools.entry(idx).or_default();
                    if let Some(id) = block.get("id").and_then(|v| v.as_str()) {
                        entry.id = id.to_owned();
                    }
                    if let Some(name) = block.get("name").and_then(|v| v.as_str()) {
                        entry.name = name.to_owned();
                    }
                }
            }
            "content_block_delta" => {
                let idx = val.get("index").and_then(|v| v.as_u64()).unwrap_or(0) as usize;
                let Some(delta) = val.get("delta") else {
                    return;
                };
                match delta.get("type").and_then(|v| v.as_str()).unwrap_or("") {
                    "text_delta" => {
                        if let Some(text) = delta.get("text").and_then(|v| v.as_str()) {
                            let safe = text_redactor.push_str(text);
                            if !safe.is_empty() {
                                result.assistant_text.push_str(&safe);
                                on_delta(StreamDelta::Text(safe));
                            }
                        }
                    }
                    "thinking_delta" => {
                        if let Some(text) = delta.get("thinking").and_then(|v| v.as_str()) {
                            let safe = reasoning_redactor.push_str(text);
                            if !safe.is_empty() {
                                result.reasoning_text.push_str(&safe);
                                on_delta(StreamDelta::Reasoning(safe));
                            }
                        }
                    }
                    "input_json_delta" => {
                        if let Some(part) = delta.get("partial_json").and_then(|v| v.as_str()) {
                            let entry = self.tools.entry(idx).or_default();
                            entry.args_json.push_str(part);
                        }
                    }
                    _ => {}
                }
            }
            "message_stop" => {
                self.done = true;
            }
            _ => {}
        }
    }
}
