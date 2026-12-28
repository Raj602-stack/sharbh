//! Filesystem-confined `BYO ACP` client (`claude` reference CLI, `codex`, `gemini`, `opencode`).
//!
//! Milestone 1 enforces OS filesystem confinement (worktree `RW` + narrow per-CLI auth subpath
//! `RW`, never blanket `$HOME`), `scrub_child_env`, max `2` concurrent children, process-group
//! termination on cancel/timeout, and mandatory `session/request_permission -> SafetyCapsule`.
//! OS-level outbound hostname filtering is deferred past Milestone 1 (see `design/dogfood.md` §6).

use crate::CancelToken;
use srx_kernel::to_jcs;
use srx_policy::StreamingTokenRedactor;
use srx_proto::{ChatErrorCode, ChatStreamEventKind};
use srx_sandbox_sys::{JailPlan, scrub_child_env};
use std::collections::BTreeMap;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncWrite, AsyncWriteExt};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};

/// Maximum concurrent `BYO ACP` child processes per session/pool (`design/dogfood.md` §6).
pub const MAX_CONCURRENT_ACP_CHILDREN: usize = 2;

const MAX_ACP_LINE_BYTES: usize = 1024 * 1024;
const DEFAULT_ACP_TURN_TIMEOUT: Duration = Duration::from_secs(300);

/// Supported external `BYO ACP` coding CLIs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AcpCliKind {
    /// Reference Gate 1C target (`claude`).
    Claude,
    /// Post-M1 target (`codex`).
    Codex,
    /// Post-M1 target (`gemini`).
    Gemini,
    /// Post-M1 target (`opencode`).
    OpenCode,
}

impl AcpCliKind {
    /// Returns the executable name on `PATH`.
    #[must_use]
    pub const fn binary_name(self) -> &'static str {
        match self {
            Self::Claude => "claude",
            Self::Codex => "codex",
            Self::Gemini => "gemini",
            Self::OpenCode => "opencode",
        }
    }

    /// Parses a backend identifier or binary name into an [`AcpCliKind`].
    #[must_use]
    pub fn from_name(raw: &str) -> Option<Self> {
        let lower = raw.trim().to_ascii_lowercase();
        let trimmed = lower
            .strip_prefix("byo_acp:")
            .or_else(|| lower.strip_prefix("byo-acp:"))
            .or_else(|| lower.strip_prefix("acp:"))
            .or_else(|| lower.strip_prefix("acp-"))
            .unwrap_or(lower.as_str());
        match trimmed {
            "claude" | "claude-code" | "byo_acp" | "byo-acp" | "acp" => Some(Self::Claude),
            "codex" => Some(Self::Codex),
            "gemini" => Some(Self::Gemini),
            "opencode" => Some(Self::OpenCode),
            _ => None,
        }
    }

    /// Returns the narrow per-CLI auth/config subpaths allowed `RW` inside `$HOME`.
    ///
    /// Never grants blanket `$HOME` write access.
    #[must_use]
    pub fn narrow_auth_subpaths(self, home_dir: &Path) -> Vec<PathBuf> {
        match self {
            Self::Claude => vec![home_dir.join(".claude"), home_dir.join(".claude.json")],
            Self::Codex => vec![home_dir.join(".codex")],
            Self::Gemini => vec![home_dir.join(".gemini")],
            Self::OpenCode => vec![
                home_dir.join(".config").join("opencode"),
                home_dir.join(".local").join("share").join("opencode"),
            ],
        }
    }
}

/// Semaphore-backed concurrency limiter capping active `BYO ACP` children at `MAX_CONCURRENT_ACP_CHILDREN`.
#[derive(Clone, Debug)]
pub struct AcpConcurrencyPool {
    sem: Arc<Semaphore>,
}

impl Default for AcpConcurrencyPool {
    fn default() -> Self {
        Self::new(MAX_CONCURRENT_ACP_CHILDREN)
    }
}

impl AcpConcurrencyPool {
    /// Creates a new pool with at most `max_children` concurrent ACP processes.
    #[must_use]
    pub fn new(max_children: usize) -> Self {
        Self {
            sem: Arc::new(Semaphore::new(max_children.max(1))),
        }
    }

    /// Attempts to reserve one execution slot immediately, failing closed if saturated.
    pub fn try_acquire(&self) -> Result<OwnedSemaphorePermit, ChatErrorCode> {
        Arc::clone(&self.sem)
            .try_acquire_owned()
            .map_err(|_| ChatErrorCode::TurnAlreadyActive)
    }
}

/// Permission request raised by an ACP child (`session/request_permission`).
#[derive(Debug, Clone)]
pub struct AcpPermissionRequest {
    pub tool_call_id: String,
    pub tool_name: String,
    pub summary: String,
    pub payload_blake3: String,
}

/// Builds an OS confinement [`JailPlan`] for one `BYO ACP` invocation.
///
/// Grants `RW` strictly to `worktree_root` and the CLI's narrow auth subpaths under `home_dir`.
pub fn build_acp_jail_plan(
    cli: AcpCliKind,
    worktree_root: &Path,
    home_dir: Option<&Path>,
    extra_args: &[String],
) -> Result<JailPlan, String> {
    if !worktree_root.is_absolute() {
        return Err("ACP worktree_root must be an absolute path".to_owned());
    }
    if worktree_root.parent().is_none() {
        return Err("ACP refuses filesystem root as worktree_root".to_owned());
    }
    if let Some(home) = home_dir
        && worktree_root == home
    {
        return Err("ACP refuses $HOME directly as worktree_root".to_owned());
    }

    let mut writable_dirs = vec![worktree_root.to_string_lossy().into_owned()];
    if let Some(home) = home_dir {
        for sub in cli.narrow_auth_subpaths(home) {
            if sub != home {
                writable_dirs.push(sub.to_string_lossy().into_owned());
            }
        }
    }

    let mut command = vec![cli.binary_name().to_owned()];
    command.extend(extra_args.iter().cloned());

    let mut raw_env = BTreeMap::new();
    for key in ["PATH", "HOME", "TMPDIR", "TERM"] {
        if let Ok(val) = std::env::var(key)
            && !val.is_empty()
        {
            raw_env.insert(key.to_owned(), val);
        }
    }
    let clean_env = scrub_child_env(&raw_env);

    Ok(JailPlan {
        worktree_root: worktree_root.to_string_lossy().into_owned(),
        read_only_mounts: Vec::new(),
        writable_dirs,
        command,
        clean_env,
        deny_network: false, // Milestone 1: OS filesystem confinement only.
        allow_loopback_port: None,
        allow_loopback_bind: false,
        allow_network_bind: false,
        allow_network_inbound: false,
        allow_udp: false,
        allow_unix_socket_dir: None,
        allow_metal: false,
        metal_cache_dir: None,
        restrict_socket_umask: true,
        stdio_piped: true,
        use_seatbelt_if_available: true,
        inherit_handles: Vec::new(),
    })
}

async fn write_jsonrpc_line<W: AsyncWrite + Unpin>(
    writer: &mut W,
    msg: &serde_json::Value,
) -> Result<(), String> {
    let mut bytes = serde_json::to_vec(msg).map_err(|e| format!("encode ACP frame: {e}"))?;
    bytes.push(b'\n');
    writer
        .write_all(&bytes)
        .await
        .map_err(|e| format!("write ACP frame: {e}"))?;
    writer
        .flush()
        .await
        .map_err(|e| format!("flush ACP frame: {e}"))
}

async fn read_jsonrpc_line<R: AsyncBufRead + Unpin>(
    reader: &mut R,
    line_buf: &mut String,
) -> Result<Option<serde_json::Value>, String> {
    line_buf.clear();
    let n = reader
        .read_line(line_buf)
        .await
        .map_err(|e| format!("read ACP frame: {e}"))?;
    if n == 0 {
        return Ok(None);
    }
    if line_buf.len() > MAX_ACP_LINE_BYTES {
        return Err("ACP JSON-RPC frame exceeded 1 MiB cap".to_owned());
    }
    let trimmed = line_buf.trim();
    if trimmed.is_empty() {
        return Ok(Some(serde_json::Value::Null));
    }
    let val: serde_json::Value =
        serde_json::from_str(trimmed).map_err(|e| format!("invalid ACP JSON-RPC frame: {e}"))?;
    Ok(Some(val))
}

fn permission_payload_blake3(params: &serde_json::Value) -> String {
    let canonical = to_jcs(params).unwrap_or_else(|_| params.to_string());
    blake3::hash(canonical.as_bytes()).to_hex().to_string()
}

/// Executes one newline-delimited JSON-RPC 2.0 ACP turn over any async reader/writer pair.
///
/// Streams `session/update` deltas through `StreamingTokenRedactor` (`K-INV-12`) and gates every
/// `session/request_permission` call through `on_permission` before replying to the child.
#[allow(clippy::too_many_arguments)]
pub async fn run_acp_jsonrpc_session<R, W, Emit, EmitFut, Perm, PermFut>(
    reader: &mut R,
    writer: &mut W,
    turn_id: &str,
    worktree_root: &Path,
    prompt: &str,
    cancel: &CancelToken,
    mut on_event: Emit,
    mut on_permission: Perm,
) -> Result<(), (ChatErrorCode, String)>
where
    R: AsyncBufRead + Unpin,
    W: AsyncWrite + Unpin,
    Emit: FnMut(ChatStreamEventKind) -> EmitFut,
    EmitFut: Future<Output = ()>,
    Perm: FnMut(AcpPermissionRequest) -> PermFut,
    PermFut: Future<Output = bool>,
{
    let init_req = serde_json::json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "initialize",
        "params": {
            "protocolVersion": 1,
            "clientInfo": { "name": "sharbh-srx-agent", "version": env!("CARGO_PKG_VERSION") }
        }
    });
    write_jsonrpc_line(writer, &init_req)
        .await
        .map_err(|e| (ChatErrorCode::ProviderError, e))?;

    let mut line_buf = String::new();
    let _init_resp = wait_for_response_id(reader, &mut line_buf, 1, cancel).await?;

    let new_req = serde_json::json!({
        "jsonrpc": "2.0",
        "id": 2,
        "method": "session/new",
        "params": {
            "cwd": worktree_root.to_string_lossy(),
            "mcpServers": []
        }
    });
    write_jsonrpc_line(writer, &new_req)
        .await
        .map_err(|e| (ChatErrorCode::ProviderError, e))?;

    let new_resp = wait_for_response_id(reader, &mut line_buf, 2, cancel).await?;
    let session_id = new_resp
        .pointer("/result/sessionId")
        .and_then(|v| v.as_str())
        .unwrap_or("acp-session")
        .to_owned();

    let prompt_req = serde_json::json!({
        "jsonrpc": "2.0",
        "id": 3,
        "method": "session/prompt",
        "params": {
            "sessionId": session_id,
            "prompt": [{ "type": "text", "text": prompt }]
        }
    });
    write_jsonrpc_line(writer, &prompt_req)
        .await
        .map_err(|e| (ChatErrorCode::ProviderError, e))?;

    let mut text_redactor = StreamingTokenRedactor::new();
    let mut reasoning_redactor = StreamingTokenRedactor::new();
    let mut tool_seq: u32 = 0;

    loop {
        if cancel.is_cancelled() {
            return Err((
                ChatErrorCode::TurnStateConflict,
                "cancelled by operator".to_owned(),
            ));
        }
        let next = tokio::time::timeout(
            DEFAULT_ACP_TURN_TIMEOUT,
            read_jsonrpc_line(reader, &mut line_buf),
        )
        .await
        .map_err(|_| {
            (
                ChatErrorCode::SseMaxDuration,
                "ACP turn exceeded 300 s limit".to_owned(),
            )
        })?
        .map_err(|e| (ChatErrorCode::ProviderError, e))?;

        let Some(msg) = next else {
            break;
        };
        if msg.is_null() {
            continue;
        }

        if msg.get("id").and_then(|v| v.as_u64()) == Some(3)
            && (msg.get("result").is_some() || msg.get("error").is_some())
        {
            if let Some(err) = msg.get("error") {
                return Err((
                    ChatErrorCode::ProviderError,
                    format!("ACP session/prompt error: {err}"),
                ));
            }
            break;
        }

        let method = msg.get("method").and_then(|v| v.as_str()).unwrap_or("");
        match method {
            "session/update" => {
                let update = msg
                    .pointer("/params/update")
                    .unwrap_or(&serde_json::Value::Null);
                let kind = update
                    .get("sessionUpdate")
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                match kind {
                    "agent_message_chunk" => {
                        if let Some(text) = update.pointer("/content/text").and_then(|v| v.as_str())
                        {
                            let clean = text_redactor.push_str(text);
                            if !clean.is_empty() {
                                on_event(ChatStreamEventKind::TextDelta {
                                    turn_id: turn_id.to_owned(),
                                    delta: clean,
                                })
                                .await;
                            }
                        }
                    }
                    "agent_thought_chunk" => {
                        if let Some(text) = update.pointer("/content/text").and_then(|v| v.as_str())
                        {
                            let clean = reasoning_redactor.push_str(text);
                            if !clean.is_empty() {
                                on_event(ChatStreamEventKind::ReasoningDelta {
                                    turn_id: turn_id.to_owned(),
                                    delta: clean,
                                })
                                .await;
                            }
                        }
                    }
                    "tool_call" => {
                        tool_seq = tool_seq.saturating_add(1);
                        let call_id = update
                            .get("toolCallId")
                            .and_then(|v| v.as_str())
                            .map(str::to_owned)
                            .unwrap_or_else(|| format!("acp-tc-{tool_seq}"));
                        let title = update
                            .get("title")
                            .and_then(|v| v.as_str())
                            .unwrap_or("acp_tool")
                            .to_owned();
                        on_event(ChatStreamEventKind::ToolCallStart {
                            turn_id: turn_id.to_owned(),
                            tool_call_id: call_id,
                            tool_name: title,
                            args_summary: update
                                .get("kind")
                                .and_then(|v| v.as_str())
                                .unwrap_or("")
                                .to_owned(),
                        })
                        .await;
                    }
                    "tool_call_update" => {
                        let status = update.get("status").and_then(|v| v.as_str()).unwrap_or("");
                        if matches!(status, "completed" | "failed") {
                            let call_id = update
                                .get("toolCallId")
                                .and_then(|v| v.as_str())
                                .unwrap_or("acp-tc")
                                .to_owned();
                            on_event(ChatStreamEventKind::ToolCallDone {
                                turn_id: turn_id.to_owned(),
                                tool_call_id: call_id,
                                ok: status == "completed",
                                summary: status.to_owned(),
                                cas_digest_hex: None,
                            })
                            .await;
                        }
                    }
                    _ => {}
                }
            }
            "session/request_permission" => {
                let req_id = msg.get("id").cloned().unwrap_or(serde_json::Value::Null);
                let params = msg
                    .get("params")
                    .cloned()
                    .unwrap_or(serde_json::Value::Null);
                let tool_call_id = params
                    .pointer("/toolCall/toolCallId")
                    .and_then(|v| v.as_str())
                    .unwrap_or("acp-perm")
                    .to_owned();
                let tool_name = params
                    .pointer("/toolCall/title")
                    .and_then(|v| v.as_str())
                    .unwrap_or("acp_permission")
                    .to_owned();
                let summary = format!("ACP permission request: {tool_name}");
                let digest = permission_payload_blake3(&params);
                let allow = on_permission(AcpPermissionRequest {
                    tool_call_id,
                    tool_name,
                    summary,
                    payload_blake3: digest,
                })
                .await;
                let outcome = if allow {
                    serde_json::json!({ "outcome": "selected", "optionId": "allow" })
                } else {
                    serde_json::json!({ "outcome": "cancelled" })
                };
                let reply = serde_json::json!({
                    "jsonrpc": "2.0",
                    "id": req_id,
                    "result": { "outcome": outcome }
                });
                write_jsonrpc_line(writer, &reply)
                    .await
                    .map_err(|e| (ChatErrorCode::ProviderError, e))?;
            }
            _ => {}
        }
    }

    let tail_text = text_redactor.finish();
    if !tail_text.is_empty() {
        on_event(ChatStreamEventKind::TextDelta {
            turn_id: turn_id.to_owned(),
            delta: tail_text,
        })
        .await;
    }
    let tail_reasoning = reasoning_redactor.finish();
    if !tail_reasoning.is_empty() {
        on_event(ChatStreamEventKind::ReasoningDelta {
            turn_id: turn_id.to_owned(),
            delta: tail_reasoning,
        })
        .await;
    }
    Ok(())
}

async fn wait_for_response_id<R: AsyncBufRead + Unpin>(
    reader: &mut R,
    line_buf: &mut String,
    expected_id: u64,
    cancel: &CancelToken,
) -> Result<serde_json::Value, (ChatErrorCode, String)> {
    loop {
        if cancel.is_cancelled() {
            return Err((
                ChatErrorCode::TurnStateConflict,
                "cancelled by operator".to_owned(),
            ));
        }
        let next =
            tokio::time::timeout(Duration::from_secs(30), read_jsonrpc_line(reader, line_buf))
                .await
                .map_err(|_| {
                    (
                        ChatErrorCode::SseIdleTimeout,
                        format!("ACP handshake response id={expected_id} timed out"),
                    )
                })?
                .map_err(|e| (ChatErrorCode::ProviderError, e))?;
        let Some(msg) = next else {
            return Err((
                ChatErrorCode::WorkerCrashed,
                format!("ACP process exited before response id={expected_id}"),
            ));
        };
        if msg.get("id").and_then(|v| v.as_u64()) == Some(expected_id) {
            if let Some(err) = msg.get("error") {
                return Err((
                    ChatErrorCode::ProviderError,
                    format!("ACP error id={expected_id}: {err}"),
                ));
            }
            return Ok(msg);
        }
    }
}

/// Spawns a confined `BYO ACP` child process guarded by `pool`, `scrub_child_env`, and cancel cleanup.
#[allow(clippy::too_many_arguments)]
pub async fn run_confined_acp_turn<Emit, EmitFut, Perm, PermFut>(
    pool: &AcpConcurrencyPool,
    cli: AcpCliKind,
    worktree_root: &Path,
    turn_id: &str,
    prompt: &str,
    cancel: &CancelToken,
    on_event: Emit,
    on_permission: Perm,
) -> Result<(), (ChatErrorCode, String)>
where
    Emit: FnMut(ChatStreamEventKind) -> EmitFut,
    EmitFut: Future<Output = ()>,
    Perm: FnMut(AcpPermissionRequest) -> PermFut,
    PermFut: Future<Output = bool>,
{
    let _permit = pool.try_acquire().map_err(|code| {
        (
            code,
            format!("ACP concurrency limit reached (max {MAX_CONCURRENT_ACP_CHILDREN})"),
        )
    })?;
    let home = std::env::var_os("HOME").map(PathBuf::from);
    let plan = build_acp_jail_plan(cli, worktree_root, home.as_deref(), &[])
        .map_err(|e| (ChatErrorCode::ProviderError, e))?;

    let mut cmd = tokio::process::Command::new(cli.binary_name());
    cmd.current_dir(worktree_root)
        .env_clear()
        .envs(&plan.clean_env)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .kill_on_drop(true);
    #[cfg(unix)]
    cmd.process_group(0);

    let mut child = cmd.spawn().map_err(|e| {
        (
            ChatErrorCode::BackendUnavailable,
            format!("failed to launch `{}`: {e}", cli.binary_name()),
        )
    })?;
    let Some(stdout) = child.stdout.take() else {
        return Err((
            ChatErrorCode::ProviderError,
            "ACP child stdout pipe missing".to_owned(),
        ));
    };
    let Some(mut stdin) = child.stdin.take() else {
        return Err((
            ChatErrorCode::ProviderError,
            "ACP child stdin pipe missing".to_owned(),
        ));
    };
    let mut reader = tokio::io::BufReader::new(stdout);
    let res = run_acp_jsonrpc_session(
        &mut reader,
        &mut stdin,
        turn_id,
        worktree_root,
        prompt,
        cancel,
        on_event,
        on_permission,
    )
    .await;

    if cancel.is_cancelled() || res.is_err() {
        let _ = child.kill().await;
    } else {
        let _ = child.wait().await;
    }
    res
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, duplex};

    #[test]
    fn narrow_auth_subpaths_match_spec_and_never_grant_full_home() {
        let home = Path::new("/Users/tester");
        let wt = Path::new("/Users/tester/repo");
        let plan = build_acp_jail_plan(AcpCliKind::Claude, wt, Some(home), &[])
            .unwrap_or_else(|e| panic!("build plan: {e}"));
        assert!(
            plan.writable_dirs
                .contains(&"/Users/tester/repo".to_owned())
        );
        assert!(
            plan.writable_dirs
                .contains(&"/Users/tester/.claude".to_owned())
        );
        assert!(
            plan.writable_dirs
                .contains(&"/Users/tester/.claude.json".to_owned())
        );
        assert!(!plan.writable_dirs.contains(&"/Users/tester".to_owned()));
        assert!(!plan.deny_network);

        assert_eq!(
            AcpCliKind::Codex.narrow_auth_subpaths(home),
            vec![PathBuf::from("/Users/tester/.codex")]
        );
        assert_eq!(
            AcpCliKind::Gemini.narrow_auth_subpaths(home),
            vec![PathBuf::from("/Users/tester/.gemini")]
        );
        assert_eq!(
            AcpCliKind::OpenCode.narrow_auth_subpaths(home),
            vec![
                PathBuf::from("/Users/tester/.config/opencode"),
                PathBuf::from("/Users/tester/.local/share/opencode"),
            ]
        );
        assert!(build_acp_jail_plan(AcpCliKind::Claude, Path::new("/"), Some(home), &[]).is_err());
        assert!(build_acp_jail_plan(AcpCliKind::Claude, home, Some(home), &[]).is_err());
    }

    #[test]
    fn concurrency_pool_caps_at_two_active_children() {
        let pool = AcpConcurrencyPool::default();
        let p1 = pool.try_acquire();
        let p2 = pool.try_acquire();
        let p3 = pool.try_acquire();
        assert!(p1.is_ok());
        assert!(p2.is_ok());
        assert_eq!(p3.err(), Some(ChatErrorCode::TurnAlreadyActive));
        drop(p1);
        assert!(pool.try_acquire().is_ok());
    }

    #[tokio::test]
    async fn jsonrpc_session_streams_scrubbed_deltas_and_gates_permission_requests() {
        let (client_io, server_io) = duplex(16 * 1024);
        let (client_r, mut client_w) = tokio::io::split(client_io);
        let (server_r, mut server_w) = tokio::io::split(server_io);
        let mut client_reader = BufReader::new(client_r);

        let server = tokio::spawn(async move {
            let mut sr = BufReader::new(server_r);
            let mut line = String::new();

            // initialize
            let _ = sr.read_line(&mut line).await;
            let _ = server_w
                .write_all(br#"{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":1}}"#)
                .await;
            let _ = server_w.write_all(b"\n").await;

            // session/new
            line.clear();
            let _ = sr.read_line(&mut line).await;
            let _ = server_w
                .write_all(br#"{"jsonrpc":"2.0","id":2,"result":{"sessionId":"acp-s1"}}"#)
                .await;
            let _ = server_w.write_all(b"\n").await;

            // session/prompt
            line.clear();
            let _ = sr.read_line(&mut line).await;

            // Stream text containing a split secret across chunks.
            let frames = [
                r#"{"jsonrpc":"2.0","method":"session/update","params":{"update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"key=sk-"}}}}"#,
                r#"{"jsonrpc":"2.0","method":"session/update","params":{"update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"proj-1234567890abcdefghij done"}}}}"#,
                r#"{"jsonrpc":"2.0","id":99,"method":"session/request_permission","params":{"toolCall":{"toolCallId":"p1","title":"edit src/lib.rs"}}}"#,
            ];
            for f in frames {
                let _ = server_w.write_all(f.as_bytes()).await;
                let _ = server_w.write_all(b"\n").await;
            }
            // Read permission decision reply.
            line.clear();
            let _ = sr.read_line(&mut line).await;
            assert!(line.contains("cancelled"), "expected denied reply: {line}");

            let _ = server_w
                .write_all(br#"{"jsonrpc":"2.0","id":3,"result":{"stopReason":"end_turn"}}"#)
                .await;
            let _ = server_w.write_all(b"\n").await;
        });

        let cancel = CancelToken::new();
        let mut collected = String::new();
        let mut perm_seen = Vec::new();
        let res = run_acp_jsonrpc_session(
            &mut client_reader,
            &mut client_w,
            "t-acp-1",
            Path::new("/tmp/wt"),
            "check repo",
            &cancel,
            |ev| {
                if let ChatStreamEventKind::TextDelta { delta, .. } = ev {
                    collected.push_str(&delta);
                }
                async {}
            },
            |perm| {
                perm_seen.push(perm.payload_blake3);
                async { false }
            },
        )
        .await;
        assert!(res.is_ok(), "unexpected ACP error: {res:?}");
        assert!(
            !collected.contains("1234567890abcdefghij"),
            "secret leaked in ACP output: {collected}"
        );
        assert!(
            collected.contains("[REDACTED:"),
            "missing redaction marker in: {collected}"
        );
        assert_eq!(perm_seen.len(), 1);
        assert_eq!(perm_seen[0].len(), 64);
        let _ = server.await;
    }
}
