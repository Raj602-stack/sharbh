//! Live Unix-socket RPC client helpers and automatic `srxd` startup for `srx`.

use serde::Serialize;
use serde::de::DeserializeOwned;
#[cfg(unix)]
use srx_proto::{CMD_PING, ErrorPayload, LocalRpcClient, ProtoError, SocketPlane};
use std::fmt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

/// Structured RPC error preserving `ErrorPayload.code` for CLI exit-code mapping.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RpcClientError {
    pub code: Option<String>,
    pub message: String,
}

impl fmt::Display for RpcClientError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.code {
            Some(c) => write!(f, "{c}: {}", self.message),
            None => write!(f, "{}", self.message),
        }
    }
}

#[cfg(unix)]
fn parse_proto_error(err: ProtoError) -> RpcClientError {
    if let ProtoError::Io(ref raw) = err
        && let Ok(payload) = serde_json::from_str::<ErrorPayload>(raw)
    {
        return RpcClientError {
            code: Some(payload.code),
            message: payload.message,
        };
    }
    RpcClientError {
        code: None,
        message: err.to_string(),
    }
}

fn is_bidi_override(c: char) -> bool {
    matches!(
        c,
        '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}' | '\u{200E}' | '\u{200F}' | '\u{061C}'
    )
}

fn validate_cli_dir(path: &Path, label: &str) -> Result<(), String> {
    if path.as_os_str().is_empty()
        || path
            .to_string_lossy()
            .chars()
            .any(|c| c == '\0' || c.is_control() || is_bidi_override(c))
        || path
            .components()
            .any(|c| matches!(c, std::path::Component::ParentDir))
    {
        return Err(format!(
            "{label} '{}' is empty, contains control/BiDi characters, or traverses '..'",
            path.display()
        ));
    }
    Ok(())
}

#[cfg(unix)]
fn validate_state_dir_for_rpc(state_dir: &Path) -> Result<(), String> {
    validate_cli_dir(state_dir, "state_dir")?;
    match std::fs::symlink_metadata(state_dir) {
        Ok(meta) if meta.file_type().is_symlink() || !meta.file_type().is_dir() => Err(format!(
            "state_dir '{}' must be a regular non-symlink directory",
            state_dir.display()
        )),
        Ok(_) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(format!(
            "cannot stat state_dir '{}': {e}",
            state_dir.display()
        )),
    }
}

/// Sends a typed JSON RPC request and preserves structured [`ErrorPayload`] codes.
#[cfg(unix)]
pub fn rpc_call_structured<Req: Serialize, Resp: DeserializeOwned>(
    state_dir: &Path,
    plane: SocketPlane,
    kind: u16,
    req: &Req,
) -> Result<Resp, RpcClientError> {
    validate_state_dir_for_rpc(state_dir).map_err(|message| RpcClientError {
        code: Some("invalid_path".to_owned()),
        message,
    })?;
    let sock = match plane {
        SocketPlane::Admin => state_dir.join("admin.sock"),
        _ => state_dir.join("client.sock"),
    };
    let mut client = LocalRpcClient::connect(&sock, plane).map_err(|e| RpcClientError {
        code: None,
        message: format!(
            "cannot connect to srxd at {} ({e}); run `srx daemon start`",
            sock.display()
        ),
    })?;
    let body = serde_json::to_vec(req).map_err(|e| RpcClientError {
        code: Some("bad_request".to_owned()),
        message: e.to_string(),
    })?;
    let resp_bytes = client.call_raw(kind, body).map_err(parse_proto_error)?;
    serde_json::from_slice(&resp_bytes).map_err(|e| RpcClientError {
        code: None,
        message: format!("invalid srxd response JSON: {e}"),
    })
}

/// Sends a binary `postcard` RPC request and returns raw response bytes.
#[cfg(unix)]
pub fn rpc_call_postcard_raw(
    state_dir: &Path,
    plane: SocketPlane,
    kind: u16,
    body: Vec<u8>,
) -> Result<Vec<u8>, RpcClientError> {
    validate_state_dir_for_rpc(state_dir).map_err(|message| RpcClientError {
        code: Some("invalid_path".to_owned()),
        message,
    })?;
    let sock = match plane {
        SocketPlane::Admin => state_dir.join("admin.sock"),
        _ => state_dir.join("client.sock"),
    };
    let mut client = LocalRpcClient::connect(&sock, plane).map_err(|e| RpcClientError {
        code: None,
        message: format!(
            "cannot connect to srxd at {} ({e}); run `srx daemon start`",
            sock.display()
        ),
    })?;
    client.call_raw(kind, body).map_err(parse_proto_error)
}

/// Sends an empty-body RPC request and preserves structured [`ErrorPayload`] codes.
#[cfg(unix)]
pub fn rpc_call_empty_structured<Resp: DeserializeOwned>(
    state_dir: &Path,
    plane: SocketPlane,
    kind: u16,
) -> Result<Resp, RpcClientError> {
    validate_state_dir_for_rpc(state_dir).map_err(|message| RpcClientError {
        code: Some("invalid_path".to_owned()),
        message,
    })?;
    let sock = match plane {
        SocketPlane::Admin => state_dir.join("admin.sock"),
        _ => state_dir.join("client.sock"),
    };
    let mut client = LocalRpcClient::connect(&sock, plane).map_err(|e| RpcClientError {
        code: None,
        message: format!(
            "cannot connect to srxd at {} ({e}); run `srx daemon start`",
            sock.display()
        ),
    })?;
    let resp_bytes = client
        .call_raw(kind, Vec::new())
        .map_err(parse_proto_error)?;
    serde_json::from_slice(&resp_bytes).map_err(|e| RpcClientError {
        code: None,
        message: format!("invalid srxd response JSON: {e}"),
    })
}

#[cfg(not(unix))]
pub fn rpc_call_structured<Req: Serialize, Resp: DeserializeOwned>(
    _state_dir: &Path,
    _plane: srx_proto::SocketPlane,
    _kind: u16,
    _req: &Req,
) -> Result<Resp, RpcClientError> {
    Err(RpcClientError {
        code: None,
        message: "live Windows Named Pipe client lands in Phase 1B".to_owned(),
    })
}

#[cfg(not(unix))]
pub fn rpc_call_empty_structured<Resp: DeserializeOwned>(
    _state_dir: &Path,
    _plane: srx_proto::SocketPlane,
    _kind: u16,
) -> Result<Resp, RpcClientError> {
    Err(RpcClientError {
        code: None,
        message: "live Windows Named Pipe client lands in Phase 1B".to_owned(),
    })
}

/// Sends a typed JSON RPC request to `srxd`'s `client.sock` or `admin.sock`.
#[cfg(unix)]
pub fn rpc_call<Req: Serialize, Resp: DeserializeOwned>(
    state_dir: &Path,
    plane: SocketPlane,
    kind: u16,
    req: &Req,
) -> Result<Resp, String> {
    validate_state_dir_for_rpc(state_dir)?;
    let sock = match plane {
        SocketPlane::Admin => state_dir.join("admin.sock"),
        _ => state_dir.join("client.sock"),
    };
    let mut client = LocalRpcClient::connect(&sock, plane).map_err(|e| {
        format!(
            "cannot connect to srxd at {} ({e}); run `srx daemon start`",
            sock.display()
        )
    })?;
    let body = serde_json::to_vec(req).map_err(|e| e.to_string())?;
    let resp_bytes = client.call_raw(kind, body).map_err(|e| e.to_string())?;
    serde_json::from_slice(&resp_bytes).map_err(|e| format!("invalid srxd response JSON: {e}"))
}

/// Sends an empty-body RPC request and returns the raw JSON bytes.
#[cfg(unix)]
pub fn rpc_call_empty<Resp: DeserializeOwned>(
    state_dir: &Path,
    plane: SocketPlane,
    kind: u16,
) -> Result<Resp, String> {
    validate_state_dir_for_rpc(state_dir)?;
    let sock = match plane {
        SocketPlane::Admin => state_dir.join("admin.sock"),
        _ => state_dir.join("client.sock"),
    };
    let mut client = LocalRpcClient::connect(&sock, plane).map_err(|e| {
        format!(
            "cannot connect to srxd at {} ({e}); run `srx daemon start`",
            sock.display()
        )
    })?;
    let resp_bytes = client
        .call_raw(kind, Vec::new())
        .map_err(|e| e.to_string())?;
    serde_json::from_slice(&resp_bytes).map_err(|e| format!("invalid srxd response JSON: {e}"))
}

#[cfg(not(unix))]
pub fn rpc_call<Req: Serialize, Resp: DeserializeOwned>(
    _state_dir: &Path,
    _plane: srx_proto::SocketPlane,
    _kind: u16,
    _req: &Req,
) -> Result<Resp, String> {
    Err("live Windows Named Pipe client lands in Phase 1B".to_owned())
}

#[cfg(not(unix))]
pub fn rpc_call_empty<Resp: DeserializeOwned>(
    _state_dir: &Path,
    _plane: srx_proto::SocketPlane,
    _kind: u16,
) -> Result<Resp, String> {
    Err("live Windows Named Pipe client lands in Phase 1B".to_owned())
}

/// Opens a dedicated `0x00CE` event subscription stream for `topics` and optional `session_id`.
#[cfg(unix)]
pub fn subscribe_chat_events(
    state_dir: &Path,
    session_id: Option<String>,
    last_seq: u64,
) -> Result<LocalRpcClient, String> {
    validate_state_dir_for_rpc(state_dir)?;
    let sock = state_dir.join("client.sock");
    let mut client = LocalRpcClient::connect(&sock, SocketPlane::Client).map_err(|e| {
        format!(
            "cannot connect to srxd event stream at {} ({e})",
            sock.display()
        )
    })?;
    let req = srx_proto::EventsSubscribeReq {
        last_seq,
        topics: vec!["chat.stream".to_owned()],
        session_id,
    };
    let body = serde_json::to_vec(&req).map_err(|e| e.to_string())?;
    let _ack = client
        .call_raw(srx_proto::CMD_EVENTS_SUBSCRIBE, body)
        .map_err(|e| format!("subscribe 0x00CE failed: {e}"))?;
    client
        .set_read_timeout(Some(Duration::from_millis(200)))
        .map_err(|e| e.to_string())?;
    Ok(client)
}

/// Starts `srxd` in the background if `client.sock` is not already reachable.
pub fn ensure_daemon_running(state_dir: &Path, workspace_root: &Path) -> Result<PathBuf, String> {
    validate_cli_dir(state_dir, "state_dir")?;
    validate_cli_dir(workspace_root, "workspace_root")?;
    let sock = state_dir.join("client.sock");
    let opts = srx_sys::DaemonBootOptions {
        state_dir: state_dir.to_path_buf(),
        startup_timeout: Duration::from_secs(5),
        initial_backoff: Duration::from_millis(25),
        max_backoff: Duration::from_millis(200),
    };
    let ws = workspace_root.to_path_buf();
    let _outcome = srx_sys::ensure_daemon_ready(
        &opts,
        |dir| {
            #[cfg(unix)]
            {
                let s = dir.join("client.sock");
                if !s.exists() {
                    return false;
                }
                LocalRpcClient::connect(&s, SocketPlane::Client)
                    .and_then(|mut c| c.call_raw(CMD_PING, Vec::new()))
                    .is_ok()
            }
            #[cfg(not(unix))]
            {
                let _ = dir;
                false
            }
        },
        move |dir| {
            let srxd_bin = find_srxd_binary();
            let log = srx_sys::RotatingPrivateLog::for_state_dir(dir);
            let scrub = |line: &str| {
                use srx_policy::SecretMatcher;
                let (cleaned, _) = srx_policy::LinearSecretMatcher::default().redact(line);
                cleaned
            };
            let _ = log.append_line(
                &format!("spawning srxd bin={}", srxd_bin.display()),
                Some(&scrub),
            );
            let stderr_cfg = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(log.path())
                .map(Stdio::from)
                .unwrap_or_else(|_| Stdio::null());
            let _child = Command::new(&srxd_bin)
                .arg("--state-dir")
                .arg(dir)
                .arg("--workspace")
                .arg(&ws)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(stderr_cfg)
                .spawn()
                .map_err(|e| {
                    srx_sys::SysError::Io(format!("failed to spawn {}: {e}", srxd_bin.display()))
                })?;
            Ok(())
        },
    )
    .map_err(|e| e.to_string())?;
    Ok(sock)
}

fn find_srxd_binary() -> PathBuf {
    srx_sys::resolve_helper_bin("srxd")
        .unwrap_or_else(|| PathBuf::from(srx_sys::platform_bin_name("srxd")))
}
