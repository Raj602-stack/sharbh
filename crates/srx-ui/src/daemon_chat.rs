//! Live `0x00CE` chat stream worker, pure-Rust Markdown blocks, and revert formatter for `srx-ui`.

use srx_kit::{ChatTurnReducer, ChatTurnViewState, chat_error_recovery_hint};
use srx_proto::{
    ChatBackendListResp, ChatErrorCode, ChatRevertResp, ChatStreamEventKind, DaemonEventFrame,
    InboxDeliveryMode, RevertPhaseDto,
};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread::JoinHandle;
#[cfg(unix)]
use std::time::{Duration, Instant};

#[cfg(unix)]
use crate::daemon::DesktopDaemonClient;
#[cfg(unix)]
use srx_proto::{
    ApprovalDecideReq, CMD_CHAT_BACKEND_LIST, CMD_EVENTS_SUBSCRIBE, ChatBackendListReq,
    ChatInterruptReq, EventsSubscribeReq, LocalRpcClient, SocketPlane,
};

/// Callback invoked by [`DesktopChatStreamWorker`] when an update is queued (preserves `Dormant0Hz`).
pub type WakeupCallback = Arc<dyn Fn() + Send + Sync>;

/// Commands sent from the `srx-ui` UI thread to [`DesktopChatStreamWorker`].
#[derive(Debug, Clone)]
pub enum DesktopChatCommand {
    SendPrompt {
        session_id: Option<String>,
        prompt: String,
        delivery: InboxDeliveryMode,
        agent_mode: String,
        btw: bool,
    },
    Approve {
        approval_id: String,
        allow: bool,
        allow_session: bool,
        payload_blake3: Option<String>,
    },
    Cancel {
        session_id: String,
        turn_id: Option<String>,
    },
    Undo {
        session_id: String,
        phase: RevertPhaseDto,
    },
    RefreshBackends {
        worktree_root: Option<String>,
        force_refresh: bool,
    },
    Shutdown,
}

/// Immutable updates pushed from [`DesktopChatStreamWorker`] back to the `srx-ui` UI thread.
#[derive(Debug, Clone)]
pub enum DesktopChatUpdate {
    State(Box<ChatTurnViewState>),
    Backends(ChatBackendListResp),
    UndoResult(ChatRevertResp),
    Notice(String),
    Error(String),
}

/// Parsed Markdown block rendered inside the live Desktop chat timeline.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChatMarkdownBlock {
    Heading { level: u8, text: String },
    CodeBlock { lang: Option<String>, code: String },
    BulletList(Vec<String>),
    Paragraph(String),
}

/// Decodes a 64-character hex BLAKE3 digest into `[u8; 32]` for `ApprovalDecideReq`.
pub fn parse_payload_blake3_hex(hex: &str) -> Option<[u8; 32]> {
    let bytes = hex.as_bytes();
    if bytes.len() != 64 {
        return None;
    }
    let mut out = [0u8; 32];
    for (i, slot) in out.iter_mut().enumerate() {
        let hi = (bytes[i * 2] as char).to_digit(16)?;
        let lo = (bytes[i * 2 + 1] as char).to_digit(16)?;
        *slot = ((hi << 4) | lo) as u8;
    }
    Some(out)
}

/// Parses one `0x00CE` [`DaemonEventFrame`] and applies it via [`ChatTurnReducer::apply_event`].
///
/// Returns `true` when the frame carried a valid [`ChatStreamEventKind`] event.
pub fn apply_event_frame(state: &mut ChatTurnViewState, frame: &DaemonEventFrame) -> bool {
    if !frame.topic.is_empty() && frame.topic != "chat.stream" {
        return false;
    }
    let Ok(event) = serde_json::from_str::<ChatStreamEventKind>(&frame.payload_json) else {
        return false;
    };
    ChatTurnReducer::apply_event(state, &event);
    true
}

/// Formats a [`ChatRevertResp`] summary including restored and excluded (`>2 MiB`) file lists.
pub fn format_desktop_revert_summary(resp: &ChatRevertResp) -> String {
    let mut line = format!(
        "Revert {} {} ({}): {} turns",
        resp.phase, resp.status, resp.session_id, resp.affected_turns
    );
    if !resp.restored_files.is_empty() {
        line.push_str(" restored=[");
        line.push_str(&resp.restored_files.join(", "));
        line.push(']');
    }
    if !resp.excluded_files.is_empty() {
        line.push_str(" excluded(>2MiB)=[");
        line.push_str(&resp.excluded_files.join(", "));
        line.push(']');
    }
    line
}

/// Formats a plain-English ASD-STE100 error banner combining `detail` with the typed recovery hint.
pub fn desktop_error_banner(code: ChatErrorCode, detail: &str) -> String {
    let hint = chat_error_recovery_hint(code);
    if detail.trim().is_empty() {
        format!("[{code:?}] {hint}")
    } else {
        format!("[{code:?}] {} — {hint}", detail.trim())
    }
}

fn parse_ordered_list_item(trimmed: &str) -> Option<&str> {
    let dot_pos = trimmed.find('.')?;
    if dot_pos == 0 || dot_pos > 4 {
        return None;
    }
    if !trimmed[..dot_pos].bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    trimmed[dot_pos + 1..].strip_prefix(' ').map(str::trim)
}

/// Parses assistant Markdown into deterministic display blocks without external parser crates.
pub fn parse_chat_markdown_blocks(input: &str) -> Vec<ChatMarkdownBlock> {
    let mut blocks = Vec::new();
    let mut paragraph_lines: Vec<String> = Vec::new();
    let mut list_items: Vec<String> = Vec::new();
    let mut in_code = false;
    let mut code_lang: Option<String> = None;
    let mut code_lines: Vec<String> = Vec::new();

    let flush_paragraph = |blocks: &mut Vec<ChatMarkdownBlock>, lines: &mut Vec<String>| {
        if !lines.is_empty() {
            blocks.push(ChatMarkdownBlock::Paragraph(lines.join("\n")));
            lines.clear();
        }
    };
    let flush_list = |blocks: &mut Vec<ChatMarkdownBlock>, items: &mut Vec<String>| {
        if !items.is_empty() {
            blocks.push(ChatMarkdownBlock::BulletList(std::mem::take(items)));
        }
    };

    for raw_line in input.lines() {
        let trimmed = raw_line.trim_end_matches('\r');
        let trimmed_start = trimmed.trim_start();
        if in_code {
            if trimmed_start.starts_with("```") {
                blocks.push(ChatMarkdownBlock::CodeBlock {
                    lang: code_lang.take(),
                    code: code_lines.join("\n"),
                });
                code_lines.clear();
                in_code = false;
            } else {
                code_lines.push(trimmed.to_owned());
            }
            continue;
        }
        if let Some(after_fence) = trimmed_start.strip_prefix("```") {
            flush_paragraph(&mut blocks, &mut paragraph_lines);
            flush_list(&mut blocks, &mut list_items);
            let lang = after_fence.trim();
            code_lang = (!lang.is_empty()).then(|| lang.to_owned());
            in_code = true;
            continue;
        }
        if trimmed_start.is_empty() {
            flush_paragraph(&mut blocks, &mut paragraph_lines);
            flush_list(&mut blocks, &mut list_items);
            continue;
        }
        let hash_count = trimmed_start.bytes().take_while(|&b| b == b'#').count();
        if (1..=6).contains(&hash_count)
            && trimmed_start
                .as_bytes()
                .get(hash_count)
                .is_some_and(|&b| b == b' ')
        {
            flush_paragraph(&mut blocks, &mut paragraph_lines);
            flush_list(&mut blocks, &mut list_items);
            blocks.push(ChatMarkdownBlock::Heading {
                level: hash_count as u8,
                text: trimmed_start[hash_count + 1..].trim().to_owned(),
            });
            continue;
        }
        if let Some(item) = trimmed_start
            .strip_prefix("- ")
            .or_else(|| trimmed_start.strip_prefix("* "))
            .or_else(|| parse_ordered_list_item(trimmed_start))
        {
            flush_paragraph(&mut blocks, &mut paragraph_lines);
            list_items.push(item.trim().to_owned());
            continue;
        }
        flush_list(&mut blocks, &mut list_items);
        paragraph_lines.push(trimmed.to_owned());
    }

    if in_code {
        blocks.push(ChatMarkdownBlock::CodeBlock {
            lang: code_lang.take(),
            code: code_lines.join("\n"),
        });
    }
    flush_paragraph(&mut blocks, &mut paragraph_lines);
    flush_list(&mut blocks, &mut list_items);
    blocks
}

/// Background worker owning one dedicated `0x00CE` subscription socket for `srx-ui`.
pub struct DesktopChatStreamWorker {
    tx: Sender<DesktopChatCommand>,
    rx: Receiver<DesktopChatUpdate>,
    handle: Option<JoinHandle<()>>,
}

impl std::fmt::Debug for DesktopChatStreamWorker {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DesktopChatStreamWorker").finish()
    }
}

impl DesktopChatStreamWorker {
    /// Spawns a background `srx-ui-chat-stream` thread bound to `state_dir`.
    pub fn spawn(
        state_dir: PathBuf,
        session_id: Option<String>,
        wakeup: Option<WakeupCallback>,
    ) -> Self {
        let (cmd_tx, cmd_rx) = mpsc::channel();
        let (upd_tx, upd_rx) = mpsc::channel();
        let handle = std::thread::Builder::new()
            .name("srx-ui-chat-stream".to_owned())
            .spawn(move || {
                run_worker_loop(state_dir, session_id, wakeup, cmd_rx, upd_tx);
            })
            .ok();
        Self {
            tx: cmd_tx,
            rx: upd_rx,
            handle,
        }
    }

    /// Sends one command to the background worker without blocking the UI thread.
    pub fn send(&self, cmd: DesktopChatCommand) -> bool {
        self.tx.send(cmd).is_ok()
    }

    /// Drains all queued updates emitted by the background worker since the last poll.
    pub fn drain_updates(&self) -> Vec<DesktopChatUpdate> {
        let mut out = Vec::new();
        while let Ok(upd) = self.rx.try_recv() {
            out.push(upd);
        }
        out
    }
}

impl Drop for DesktopChatStreamWorker {
    fn drop(&mut self) {
        let _ = self.tx.send(DesktopChatCommand::Shutdown);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

#[cfg(unix)]
fn connect_event_stream(
    state_dir: &std::path::Path,
    session_id: Option<String>,
    last_seq: u64,
) -> Option<LocalRpcClient> {
    let sock = state_dir.join("client.sock");
    let mut client = LocalRpcClient::connect(&sock, SocketPlane::Client).ok()?;
    let req = EventsSubscribeReq {
        last_seq,
        topics: vec!["chat.stream".to_owned()],
        session_id,
    };
    let body = serde_json::to_vec(&req).ok()?;
    let _ack = client.call_raw(CMD_EVENTS_SUBSCRIBE, body).ok()?;
    let _ = client.set_read_timeout(Some(Duration::from_millis(50)));
    Some(client)
}

#[cfg(unix)]
fn emit_update(
    tx: &Sender<DesktopChatUpdate>,
    wakeup: &Option<WakeupCallback>,
    upd: DesktopChatUpdate,
) {
    if tx.send(upd).is_ok()
        && let Some(cb) = wakeup.as_ref()
    {
        cb();
    }
}

#[cfg(unix)]
fn run_worker_loop(
    state_dir: PathBuf,
    session_id: Option<String>,
    wakeup: Option<WakeupCallback>,
    cmd_rx: Receiver<DesktopChatCommand>,
    upd_tx: Sender<DesktopChatUpdate>,
) {
    let client = DesktopDaemonClient::new(state_dir.clone());
    let mut state = ChatTurnViewState::default();
    let mut last_seq = 0u64;
    let mut sub = connect_event_stream(&state_dir, session_id.clone(), last_seq);
    let mut last_reconnect = Instant::now();
    let mut active_session = session_id;

    loop {
        while let Ok(cmd) = cmd_rx.try_recv() {
            match cmd {
                DesktopChatCommand::Shutdown => return,
                DesktopChatCommand::SendPrompt {
                    session_id: target_sid,
                    prompt,
                    delivery,
                    agent_mode,
                    btw,
                } => {
                    let sid = if let Some(existing) = target_sid.or_else(|| active_session.clone())
                    {
                        existing
                    } else {
                        match client.create_chat_session(&srx_proto::ChatSessionCreateReq {
                            agent_mode: Some(agent_mode.clone()),
                            ..srx_proto::ChatSessionCreateReq::default()
                        }) {
                            Ok(created) => created.session_id,
                            Err(err) => {
                                emit_update(
                                    &upd_tx,
                                    &wakeup,
                                    DesktopChatUpdate::Error(format!(
                                        "Create session failed: {err}"
                                    )),
                                );
                                continue;
                            }
                        }
                    };
                    active_session = Some(sid.clone());
                    let req = srx_proto::ChatPromptReq {
                        session_id: sid,
                        prompt,
                        delivery,
                        agent_mode,
                        model_id: None,
                        attachments: Vec::new(),
                        btw,
                        backend_id: None,
                    };
                    match client.send_chat_prompt(&req) {
                        Ok(resp) => {
                            if !resp.assistant_text.is_empty() {
                                emit_update(
                                    &upd_tx,
                                    &wakeup,
                                    DesktopChatUpdate::Notice(resp.assistant_text),
                                );
                            }
                        }
                        Err(err) => {
                            emit_update(
                                &upd_tx,
                                &wakeup,
                                DesktopChatUpdate::Error(format!("Prompt failed: {err}")),
                            );
                        }
                    }
                }
                DesktopChatCommand::Approve {
                    approval_id,
                    allow,
                    allow_session,
                    payload_blake3,
                } => {
                    let req = ApprovalDecideReq {
                        approval_id,
                        allow,
                        actor: "srx-ui".to_owned(),
                        note: None,
                        payload_blake3: payload_blake3
                            .as_deref()
                            .and_then(parse_payload_blake3_hex),
                        allow_session: Some(allow_session),
                    };
                    let sock = state_dir.join("client.sock");
                    let appr_res = LocalRpcClient::connect(&sock, SocketPlane::Client)
                        .map_err(|e| e.to_string())
                        .and_then(|mut rpc| {
                            let body = serde_json::to_vec(&req).map_err(|e| e.to_string())?;
                            let raw = rpc
                                .call_raw(srx_proto::CMD_APPROVAL_DECIDE, body)
                                .map_err(|e| e.to_string())?;
                            serde_json::from_slice::<srx_proto::PendingApprovalRecord>(&raw)
                                .map_err(|e| e.to_string())
                        });
                    match appr_res {
                        Ok(rec) => {
                            emit_update(
                                &upd_tx,
                                &wakeup,
                                DesktopChatUpdate::Notice(format!(
                                    "Approval {} -> {}",
                                    rec.id, rec.status
                                )),
                            );
                        }
                        Err(err) => {
                            emit_update(
                                &upd_tx,
                                &wakeup,
                                DesktopChatUpdate::Error(format!("Approval failed: {err}")),
                            );
                        }
                    }
                }
                DesktopChatCommand::Cancel {
                    session_id: sid,
                    turn_id,
                } => {
                    let sock = state_dir.join("client.sock");
                    let cancel_res = LocalRpcClient::connect(&sock, SocketPlane::Client)
                        .map_err(|e| e.to_string())
                        .and_then(|mut rpc| {
                            let body = serde_json::to_vec(&ChatInterruptReq {
                                session_id: sid,
                                turn_id,
                            })
                            .map_err(|e| e.to_string())?;
                            rpc.call_raw(srx_proto::CMD_CHAT_INTERRUPT, body)
                                .map(|_| ())
                                .map_err(|e| e.to_string())
                        });
                    if let Err(err) = cancel_res {
                        emit_update(
                            &upd_tx,
                            &wakeup,
                            DesktopChatUpdate::Error(format!("Cancel failed: {err}")),
                        );
                    }
                }
                DesktopChatCommand::Undo {
                    session_id: sid,
                    phase,
                } => {
                    let req = srx_proto::ChatRevertReq {
                        session_id: sid,
                        phase,
                        target_node_id: None,
                        expected_worktree_digest: None,
                    };
                    match client.revert_chat(&req) {
                        Ok(resp) => {
                            emit_update(&upd_tx, &wakeup, DesktopChatUpdate::UndoResult(resp));
                        }
                        Err(err) => {
                            emit_update(
                                &upd_tx,
                                &wakeup,
                                DesktopChatUpdate::Error(format!("Revert failed: {err}")),
                            );
                        }
                    }
                }
                DesktopChatCommand::RefreshBackends {
                    worktree_root,
                    force_refresh,
                } => {
                    let sock = state_dir.join("client.sock");
                    let list_res = LocalRpcClient::connect(&sock, SocketPlane::Client)
                        .map_err(|e| e.to_string())
                        .and_then(|mut rpc| {
                            let body = serde_json::to_vec(&ChatBackendListReq {
                                worktree_root,
                                force_refresh,
                            })
                            .map_err(|e| e.to_string())?;
                            let raw = rpc
                                .call_raw(CMD_CHAT_BACKEND_LIST, body)
                                .map_err(|e| e.to_string())?;
                            serde_json::from_slice::<ChatBackendListResp>(&raw)
                                .map_err(|e| e.to_string())
                        });
                    if let Ok(resp) = list_res {
                        emit_update(&upd_tx, &wakeup, DesktopChatUpdate::Backends(resp));
                    }
                }
            }
        }

        if let Some(rpc) = sub.as_mut() {
            match rpc.try_recv_push() {
                Ok(Some((_hdr, env))) => {
                    if env.kind == CMD_EVENTS_SUBSCRIBE
                        && let Ok(frame) =
                            serde_json::from_slice::<DaemonEventFrame>(&env.body_bytes)
                    {
                        last_seq = last_seq.max(frame.seq);
                        if apply_event_frame(&mut state, &frame) {
                            if let Some(sid) = state.session_id.clone() {
                                active_session = Some(sid);
                            }
                            emit_update(
                                &upd_tx,
                                &wakeup,
                                DesktopChatUpdate::State(Box::new(state.clone())),
                            );
                        }
                    }
                }
                Ok(None) => {}
                Err(_) => {
                    sub = None;
                    last_reconnect = Instant::now();
                }
            }
        } else if last_reconnect.elapsed() >= Duration::from_secs(1) {
            sub = connect_event_stream(&state_dir, active_session.clone(), last_seq);
            last_reconnect = Instant::now();
        } else {
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}

#[cfg(not(unix))]
fn run_worker_loop(
    _state_dir: PathBuf,
    _session_id: Option<String>,
    _wakeup: Option<WakeupCallback>,
    cmd_rx: Receiver<DesktopChatCommand>,
    upd_tx: Sender<DesktopChatUpdate>,
) {
    while let Ok(cmd) = cmd_rx.recv() {
        match cmd {
            DesktopChatCommand::Shutdown => return,
            _ => {
                let _ = upd_tx.send(DesktopChatUpdate::Error(
                    "Live daemon chat requires Unix domain sockets".to_owned(),
                ));
            }
        }
    }
}
