//! Opt-in OTLP exporter mapped to `semconv-genai-dev` (`v1.42.0`, zero phone-home default).

use crate::error::TelemetryError;
use crate::scrub::scrub_span_event;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use srx_proto::{AdeSpanEvent, SpanBucket};

/// Explicit opt-in configuration for OTLP export.
/// Ignores ambient `OTEL_EXPORTER_OTLP_*` environment variables unless `enabled == true`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OtlpExportConfig {
    pub enabled: bool,
    pub endpoint: Option<String>,
    pub include_prompt_text: bool,
}

fn bucket_name(bucket: SpanBucket) -> &'static str {
    match bucket {
        SpanBucket::Llm => "llm",
        SpanBucket::RemoteCompute => "remote_compute",
        SpanBucket::Queue => "queue",
        SpanBucket::HumanWait => "human_wait",
        SpanBucket::LocalTool => "local_tool",
        SpanBucket::OfflineTransferIo => "offline_transfer_io",
        SpanBucket::ProximityRadio => "proximity_radio",
        SpanBucket::MeshOffload => "mesh_offload",
        SpanBucket::IdentitySync => "identity_sync",
    }
}

fn map_semconv_key(key: &str) -> &str {
    match key {
        "operation" => "gen_ai.operation.name",
        "provider_name" => "gen_ai.provider.name",
        "request_model" => "gen_ai.request.model",
        "response_model" => "gen_ai.response.model",
        "input_tokens" => "gen_ai.usage.input_tokens",
        "cached_input_tokens" => "gen_ai.usage.cache_read.input_tokens",
        "cache_creation_input_tokens" => "gen_ai.usage.cache_creation.input_tokens",
        "output_tokens" => "gen_ai.usage.output_tokens",
        "target_id" => "srx.compute.target_id",
        "platform" => "srx.compute.platform",
        "error_type" => "error.type",
        other => other,
    }
}

fn hex_encode(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

/// Maps one scrubbed [`AdeSpanEvent`] into a `semconv-genai-dev` OTLP JSON span object.
pub fn map_span_to_otlp_json(
    event: &AdeSpanEvent,
    include_prompt_text: bool,
    stamp_policy_applied: bool,
) -> Value {
    let (clean, _hits) = scrub_span_event(event, include_prompt_text, stamp_policy_applied);
    let mut attributes = vec![
        json!({ "key": "gen_ai.operation.name", "value": { "stringValue": clean.operation } }),
        json!({ "key": "srx.span.bucket", "value": { "stringValue": bucket_name(clean.bucket) } }),
    ];
    // OTLP attribute keys must be unique; keep the first value for each mapped key.
    let mut emitted = std::collections::BTreeSet::new();
    emitted.insert("gen_ai.operation.name".to_owned());
    emitted.insert("srx.span.bucket".to_owned());
    for (k, v) in clean.attrs {
        let mapped = map_semconv_key(&k);
        if !emitted.insert(mapped.to_owned()) {
            continue;
        }
        let value = if matches!(
            mapped,
            "gen_ai.usage.input_tokens"
                | "gen_ai.usage.output_tokens"
                | "gen_ai.usage.cache_read.input_tokens"
                | "gen_ai.usage.cache_creation.input_tokens"
        ) && let Ok(parsed) = v.trim().parse::<i64>()
        {
            json!({ "intValue": parsed.to_string() })
        } else {
            json!({ "stringValue": v })
        };
        attributes.push(json!({ "key": mapped, "value": value }));
    }
    let mut span = json!({
        "traceId": hex_encode(&clean.trace_id),
        "spanId": hex_encode(&clean.span_id),
        "name": clean.operation,
        "startTimeUnixNano": clean.start_unix_ns.to_string(),
        "endTimeUnixNano": clean.end_unix_ns.to_string(),
        "status": { "code": if clean.status_ok { 1 } else { 2 } },
        "attributes": attributes,
    });
    if let Some(parent) = clean.parent_span_id
        && let Some(obj) = span.as_object_mut()
    {
        obj.insert(
            "parentSpanId".to_owned(),
            Value::String(hex_encode(&parent)),
        );
    }
    span
}

/// Maximum permitted byte length for an OTLP exporter endpoint URL.
pub const MAX_OTLP_ENDPOINT_BYTES: usize = 512;
/// Maximum spans permitted in a single OTLP export batch.
pub const MAX_OTLP_BATCH_SPANS: usize = 4_096;
/// Maximum HTTP response body size accepted from loopback OTLP collector/proxy (`64 KiB`).
pub const MAX_OTLP_HTTP_RESPONSE_BYTES: usize = 64 * 1024;

/// Sends a scrubbed opt-in OTLP/HTTP JSON trace batch strictly through a loopback `srx-proxy` socket.
pub fn send_otlp_batch_http(
    config: &OtlpExportConfig,
    events: &[AdeSpanEvent],
    proxy_addr: std::net::SocketAddr,
    timeout: std::time::Duration,
) -> Result<u16, TelemetryError> {
    use std::io::{Read, Write};
    if !proxy_addr.ip().is_loopback() || proxy_addr.port() == 0 {
        return Err(TelemetryError::InvalidConfig(
            "OTLP HTTP proxy_addr must be a loopback socket".to_owned(),
        ));
    }
    let batch = export_otlp_batch(config, events)?;
    let (host, path) = config
        .endpoint
        .as_deref()
        .and_then(|ep| {
            ep.strip_prefix("https://")
                .or_else(|| ep.strip_prefix("http://"))
        })
        .map_or_else(
            || (proxy_addr.to_string(), "/v1/traces".to_owned()),
            |rest| match rest.find('/') {
                Some(idx) => {
                    let h = rest[..idx].to_owned();
                    let p = if rest[idx..].is_empty() {
                        "/v1/traces".to_owned()
                    } else {
                        rest[idx..].to_owned()
                    };
                    (h, p)
                }
                None => (rest.to_owned(), "/v1/traces".to_owned()),
            },
        );
    let body = serde_json::to_vec(&batch)
        .map_err(|e| TelemetryError::InvalidConfig(format!("serialize OTLP batch failed: {e}")))?;
    let head = format!(
        "POST {path} HTTP/1.1\r\nHost: {host}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    let mut stream = std::net::TcpStream::connect_timeout(&proxy_addr, timeout)
        .map_err(|e| TelemetryError::InvalidConfig(format!("connect OTLP proxy failed: {e}")))?;
    let _ = stream.set_read_timeout(Some(timeout));
    let _ = stream.set_write_timeout(Some(timeout));
    stream
        .write_all(head.as_bytes())
        .and_then(|()| stream.write_all(&body))
        .and_then(|()| stream.flush())
        .map_err(|e| {
            TelemetryError::InvalidConfig(format!("write OTLP HTTP request failed: {e}"))
        })?;
    let mut raw = Vec::new();
    stream
        .take((MAX_OTLP_HTTP_RESPONSE_BYTES + 1) as u64)
        .read_to_end(&mut raw)
        .map_err(|e| {
            TelemetryError::InvalidConfig(format!("read OTLP HTTP response failed: {e}"))
        })?;
    if raw.len() > MAX_OTLP_HTTP_RESPONSE_BYTES {
        return Err(TelemetryError::InvalidConfig(
            "OTLP HTTP response exceeded 64 KiB cap".to_owned(),
        ));
    }
    let first_line = raw
        .split(|&b| b == b'\n')
        .next()
        .and_then(|l| std::str::from_utf8(l).ok())
        .unwrap_or("");
    let status: u16 = first_line
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse().ok())
        .ok_or_else(|| {
            TelemetryError::InvalidConfig("malformed OTLP HTTP status line".to_owned())
        })?;
    if (200..300).contains(&status) {
        Ok(status)
    } else {
        Err(TelemetryError::InvalidConfig(format!(
            "OTLP HTTP export failed with status {status}"
        )))
    }
}

fn is_non_canonical_numeric_ipv4(host: &str) -> bool {
    let labels: Vec<&str> = host.split('.').collect();
    if labels.is_empty() {
        return false;
    }
    let looks_numeric = labels.iter().all(|l| {
        !l.is_empty()
            && (l.bytes().all(|b| b.is_ascii_digit())
                || ((l.starts_with("0x") || l.starts_with("0X"))
                    && l.len() > 2
                    && l[2..].bytes().all(|b| b.is_ascii_hexdigit())))
    });
    if !looks_numeric {
        return false;
    }
    if labels.len() != 4 {
        return true;
    }
    labels.iter().any(|l| {
        l.starts_with("0x")
            || l.starts_with("0X")
            || (l.len() > 1 && l.starts_with('0'))
            || l.parse::<u8>().is_err()
    })
}

fn is_valid_otlp_hostname(host: &str) -> bool {
    if let Ok(ip) = host.parse::<std::net::Ipv4Addr>() {
        return !ip.is_unspecified();
    }
    if host.starts_with('.') || host.ends_with('.') {
        return false;
    }
    let labels: Vec<&str> = host.split('.').collect();
    if labels.is_empty() {
        return false;
    }
    for label in &labels {
        if label.is_empty()
            || label.len() > 63
            || label.starts_with('-')
            || label.ends_with('-')
            || !label
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        {
            return false;
        }
    }
    let last = labels[labels.len() - 1];
    !last.bytes().all(|b| b.is_ascii_digit())
}

fn parse_otlp_host_port(authority: &str) -> Option<(&str, Option<u16>)> {
    if authority.is_empty() {
        return None;
    }
    let (host, port_opt) = if let Some(after_open) = authority.strip_prefix('[') {
        let (v6, tail) = after_open.split_once(']')?;
        if v6.contains('%') {
            return None;
        }
        let ip = v6.parse::<std::net::Ipv6Addr>().ok()?;
        if ip.is_unspecified() {
            return None;
        }
        if tail.is_empty() {
            (v6, None)
        } else {
            let p = tail.strip_prefix(':')?;
            (v6, Some(p))
        }
    } else if let Some((h, p)) = authority.split_once(':') {
        if p.contains(':') {
            return None;
        }
        (h, Some(p))
    } else {
        (authority, None)
    };
    if host.is_empty()
        || host.len() > 253
        || host == "."
        || host == ".."
        || is_non_canonical_numeric_ipv4(host)
    {
        return None;
    }
    if !host.contains(':') && !is_valid_otlp_hostname(host) {
        return None;
    }
    let port = match port_opt {
        None => None,
        Some(p) => {
            if p.is_empty() || p.starts_with('0') || !p.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            let parsed = p.parse::<u16>().ok()?;
            if parsed == 0 {
                return None;
            }
            Some(parsed)
        }
    };
    Some((host, port))
}

/// Validates an opt-in OTLP endpoint (HTTPS remote or loopback HTTP only, no embedded credentials).
pub fn validate_otlp_endpoint(endpoint: &str) -> Result<(), TelemetryError> {
    if endpoint.is_empty()
        || endpoint.len() > MAX_OTLP_ENDPOINT_BYTES
        || !endpoint.is_ascii()
        || endpoint.bytes().any(|b| {
            b.is_ascii_control()
                || b.is_ascii_whitespace()
                || matches!(b, b'@' | b'\\' | b'?' | b'#')
        })
    {
        return Err(TelemetryError::InvalidConfig(
            "invalid OTLP endpoint URL".to_owned(),
        ));
    }
    if let Some(rest) = endpoint.strip_prefix("https://") {
        let authority = rest.split('/').next().unwrap_or("");
        if parse_otlp_host_port(authority).is_none() {
            return Err(TelemetryError::InvalidConfig(
                "OTLP https endpoint has invalid host or port".to_owned(),
            ));
        }
        return Ok(());
    }
    if let Some(rest) = endpoint.strip_prefix("http://") {
        let authority = rest.split('/').next().unwrap_or("");
        let Some((host, _port)) = parse_otlp_host_port(authority) else {
            return Err(TelemetryError::InvalidConfig(
                "OTLP http endpoint has invalid host or port".to_owned(),
            ));
        };
        if matches!(host, "127.0.0.1" | "localhost" | "::1") {
            return Ok(());
        }
        return Err(TelemetryError::InvalidConfig(
            "OTLP plaintext http:// endpoint allowed only on loopback".to_owned(),
        ));
    }
    Err(TelemetryError::InvalidConfig(
        "OTLP endpoint must use https:// or loopback http://".to_owned(),
    ))
}

/// Builds a scrubbed OTLP JSON batch only when `config.enabled == true`.
/// Always ignores ambient `OTEL_EXPORTER_OTLP_*` variables when disabled.
pub fn export_otlp_batch(
    config: &OtlpExportConfig,
    events: &[AdeSpanEvent],
) -> Result<Value, TelemetryError> {
    if !config.enabled {
        return Err(TelemetryError::OptInRequired);
    }
    if let Some(ep) = config.endpoint.as_deref() {
        validate_otlp_endpoint(ep)?;
    }
    if events.len() > MAX_OTLP_BATCH_SPANS {
        return Err(TelemetryError::InvalidConfig(format!(
            "OTLP batch span count {} exceeds {MAX_OTLP_BATCH_SPANS}",
            events.len()
        )));
    }
    let spans: Vec<Value> = events
        .iter()
        .map(|ev| map_span_to_otlp_json(ev, config.include_prompt_text, true))
        .collect();
    Ok(json!({
        "resourceSpans": [{
            "resource": {
                "attributes": [{
                    "key": "service.name",
                    "value": { "stringValue": "srx" }
                }]
            },
            "scopeSpans": [{
                "scope": { "name": "srx-telemetry", "version": env!("CARGO_PKG_VERSION") },
                "spans": spans
            }]
        }]
    }))
}

#[cfg(test)]
mod tests {
    use super::map_semconv_key;

    #[test]
    fn maps_cache_usage_keys_to_genai_semconv() {
        assert_eq!(
            map_semconv_key("cached_input_tokens"),
            "gen_ai.usage.cache_read.input_tokens"
        );
        assert_eq!(
            map_semconv_key("cache_creation_input_tokens"),
            "gen_ai.usage.cache_creation.input_tokens"
        );
    }

    #[test]
    fn omits_none_parent_span_id_and_encodes_token_counts_as_int_value() {
        let mut ev = srx_proto::AdeSpanEvent {
            trace_id: [1u8; 16],
            span_id: [2u8; 8],
            parent_span_id: None,
            change_id: None,
            session_id: srx_proto::SessionId([3u8; 16]),
            bucket: srx_proto::SpanBucket::Llm,
            operation: "chat".to_owned(),
            start_unix_ns: 10,
            end_unix_ns: 20,
            status_ok: true,
            dropped_spans_total: 0,
            attrs: vec![
                ("input_tokens".to_owned(), "128".to_owned()),
                ("output_tokens".to_owned(), "64".to_owned()),
                ("cached_input_tokens".to_owned(), "32".to_owned()),
                ("cache_creation_input_tokens".to_owned(), "16".to_owned()),
                ("provider_name".to_owned(), "openai".to_owned()),
            ],
        };
        let span = super::map_span_to_otlp_json(&ev, false, true);
        assert!(span.get("parentSpanId").is_none());
        let attrs = span["attributes"].as_array().cloned().unwrap_or_default();
        assert!(attrs.iter().any(|a| {
            a["key"] == "gen_ai.usage.input_tokens" && a["value"]["intValue"] == "128"
        }));
        assert!(attrs.iter().any(|a| {
            a["key"] == "gen_ai.usage.output_tokens" && a["value"]["intValue"] == "64"
        }));
        assert!(attrs.iter().any(|a| {
            a["key"] == "gen_ai.usage.cache_read.input_tokens" && a["value"]["intValue"] == "32"
        }));
        assert!(attrs.iter().any(|a| {
            a["key"] == "gen_ai.usage.cache_creation.input_tokens" && a["value"]["intValue"] == "16"
        }));
        assert!(attrs.iter().any(|a| {
            a["key"] == "gen_ai.provider.name" && a["value"]["stringValue"] == "openai"
        }));

        ev.parent_span_id = Some([0xabu8; 8]);
        let with_parent = super::map_span_to_otlp_json(&ev, false, true);
        assert_eq!(with_parent["parentSpanId"], "abababababababab");
    }

    #[test]
    fn emits_each_attribute_key_once() {
        let ev = srx_proto::AdeSpanEvent {
            trace_id: [1u8; 16],
            span_id: [2u8; 8],
            parent_span_id: None,
            change_id: None,
            session_id: srx_proto::SessionId([3u8; 16]),
            bucket: srx_proto::SpanBucket::Llm,
            operation: "chat".to_owned(),
            start_unix_ns: 10,
            end_unix_ns: 20,
            status_ok: true,
            dropped_spans_total: 0,
            attrs: vec![
                ("operation".to_owned(), "other".to_owned()),
                ("gen_ai.operation.name".to_owned(), "again".to_owned()),
                ("input_tokens".to_owned(), "1".to_owned()),
                ("gen_ai.usage.input_tokens".to_owned(), "2".to_owned()),
            ],
        };
        let span = super::map_span_to_otlp_json(&ev, false, true);
        let attrs = span["attributes"].as_array().cloned().unwrap_or_default();
        let mut keys: Vec<&str> = attrs.iter().filter_map(|a| a["key"].as_str()).collect();
        let total = keys.len();
        keys.sort_unstable();
        keys.dedup();
        assert_eq!(keys.len(), total, "duplicate keys: {attrs:?}");
        // The span's own operation wins over attribute copies, and the first token value is kept.
        assert!(attrs.iter().any(|a| {
            a["key"] == "gen_ai.operation.name" && a["value"]["stringValue"] == "chat"
        }));
        assert!(attrs.iter().any(|a| {
            a["key"] == "gen_ai.usage.input_tokens" && a["value"]["intValue"] == "1"
        }));
    }

    #[test]
    fn send_otlp_batch_http_enforces_opt_in_loopback_and_scrubs_on_wire()
    -> Result<(), Box<dyn std::error::Error>> {
        use std::io::{Read, Write};
        use std::net::{SocketAddr, TcpListener};
        use std::thread;
        use std::time::Duration;

        let ev = srx_proto::AdeSpanEvent {
            trace_id: [1u8; 16],
            span_id: [2u8; 8],
            parent_span_id: None,
            change_id: None,
            session_id: srx_proto::SessionId([3u8; 16]),
            bucket: srx_proto::SpanBucket::Llm,
            operation: "chat".to_owned(),
            start_unix_ns: 100,
            end_unix_ns: 200,
            status_ok: true,
            dropped_spans_total: 0,
            attrs: vec![
                ("input_tokens".to_owned(), "256".to_owned()),
                (
                    "error_type".to_owned(),
                    format!("Bearer {}{}", "sk-", "proj-1234567890abcdefghij1234567890"),
                ),
            ],
        };
        let non_loopback: SocketAddr = "198.51.100.10:4318".parse()?;
        assert!(matches!(
            super::send_otlp_batch_http(
                &super::OtlpExportConfig::default(),
                std::slice::from_ref(&ev),
                non_loopback,
                Duration::from_secs(2),
            ),
            Err(super::TelemetryError::InvalidConfig(_))
        ));
        let listener = TcpListener::bind("127.0.0.1:0")?;
        let addr = listener.local_addr()?;
        assert_eq!(
            super::send_otlp_batch_http(
                &super::OtlpExportConfig::default(),
                std::slice::from_ref(&ev),
                addr,
                Duration::from_secs(2),
            ),
            Err(super::TelemetryError::OptInRequired)
        );
        let cfg = super::OtlpExportConfig {
            enabled: true,
            endpoint: Some(format!("http://{addr}/v1/traces")),
            include_prompt_text: false,
        };
        let srv = thread::spawn(move || -> String {
            if let Some(Ok(mut stream)) = listener.incoming().next() {
                let mut buf = Vec::new();
                let mut chunk = [0u8; 4096];
                let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
                loop {
                    match stream.read(&mut chunk) {
                        Ok(0) | Err(_) => break,
                        Ok(n) => {
                            buf.extend_from_slice(&chunk[..n]);
                            if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                                let head = String::from_utf8_lossy(&buf[..pos]);
                                let cl = head
                                    .lines()
                                    .find_map(|l| {
                                        let (k, v) = l.split_once(':')?;
                                        k.trim()
                                            .eq_ignore_ascii_case("content-length")
                                            .then(|| v.trim().parse::<usize>().ok())
                                            .flatten()
                                    })
                                    .unwrap_or(0);
                                if buf.len() >= pos + 4 + cl {
                                    break;
                                }
                            }
                        }
                    }
                }
                let _ = stream.write_all(
                    b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}",
                );
                let _ = stream.flush();
                return String::from_utf8_lossy(&buf).into_owned();
            }
            String::new()
        });
        let status = super::send_otlp_batch_http(&cfg, &[ev], addr, Duration::from_secs(2))?;
        assert_eq!(status, 200);
        let raw_req = srv.join().map_err(|_| "server panicked")?;
        assert!(raw_req.starts_with("POST /v1/traces HTTP/1.1\r\n"));
        assert!(raw_req.contains("Content-Type: application/json\r\n"));
        assert!(!raw_req.contains("sk-proj-"));
        assert!(!raw_req.contains("\"parentSpanId\""));
        assert!(raw_req.contains("\"intValue\":\"256\""));
        Ok(())
    }
}
