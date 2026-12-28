//! Background `0x00CE` chat stream worker, onboarding view builder, and revert formatter.

use srx_kit::{ChatTurnReducer, ChatTurnViewState};
use srx_proto::{
    ChatBackendListResp, ChatRevertResp, ChatStreamEventKind, DaemonEventFrame, EgressTier,
    InboxDeliveryMode, RevertPhaseDto,
};
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread::JoinHandle;
#[cfg(unix)]
use std::time::{Duration, Instant};

#[cfg(unix)]
use crate::daemon::DaemonBridge;
#[cfg(unix)]
use srx_proto::{
    ApprovalDecideReq, CMD_EVENTS_SUBSCRIBE, ChatBackendListReq, EventsSubscribeReq,
    LocalRpcClient, SocketPlane,
};

/// Commands sent from the `srx-tui` UI thread to [`ChatStreamWorker`].
#[derive(Debug, Clone)]
pub enum ChatStreamCommand {
    SendPrompt {
        session_id: Option<String>,
        prompt: String,
        delivery: InboxDeliveryMode,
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

/// Immutable updates pushed from [`ChatStreamWorker`] back to the `srx-tui` UI thread.
#[derive(Debug, Clone)]
pub enum ChatStreamUpdate {
    State(Box<ChatTurnViewState>),
    Backends(ChatBackendListResp),
    UndoResult(ChatRevertResp),
    Notice(String),
    Error(String),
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

/// Formats a [`ChatRevertResp`] summary using `tag` and including restored and excluded (`>2 MiB`) file lists.
pub fn format_revert_summary_with_tag(tag: &str, resp: &ChatRevertResp) -> String {
    let mut line = format!(
        "[{tag}] {} ({}) turns={}",
        resp.status, resp.session_id, resp.affected_turns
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

/// Formats a [`ChatRevertResp`] summary including restored and excluded (`>2 MiB`) file lists.
pub fn format_revert_summary(resp: &ChatRevertResp) -> String {
    format_revert_summary_with_tag(&resp.phase, resp)
}

/// Builds 3-path onboarding lines shown when no chat backend is ready and chat is idle.
pub fn build_onboarding_lines(
    backends: Option<&ChatBackendListResp>,
    egress_tier: EgressTier,
) -> Vec<String> {
    let mut lines = vec![
        "Sharbh Onboarding — pick one model backend to start:".to_owned(),
        String::new(),
    ];

    let local_cand = backends.and_then(|b| {
        b.candidates
            .iter()
            .find(|c| c.endpoint_kind.contains("local") || c.provider == "ollama")
    });
    let cloud_cand = backends.and_then(|b| {
        b.candidates.iter().find(|c| {
            c.endpoint_kind.contains("cloud")
                || c.endpoint_kind.contains("proxy")
                || matches!(c.provider.as_str(), "anthropic" | "openai" | "openrouter")
        })
    });
    let acp_cand = backends.and_then(|b| {
        b.candidates
            .iter()
            .find(|c| c.endpoint_kind.contains("acp") || c.provider == "claude")
    });

    if let Some(c) = local_cand {
        let status = if c.available { "ready" } else { "offline" };
        let detail = c
            .reason
            .as_deref()
            .unwrap_or("Ollama / llama-server / MLX loopback");
        lines.push(format!(
            "  1. Local Loopback [{status}]: {} ({detail})",
            c.label
        ));
    } else {
        lines.push(
            "  1. Local Loopback [offline]: start Ollama, llama-server, or MLX on 127.0.0.1."
                .to_owned(),
        );
    }

    let airgap_note = if egress_tier == EgressTier::AirgapLocal {
        " (AirgapLocal blocks egress; run: srx config set egress cloud-proxy)"
    } else {
        ""
    };
    if let Some(c) = cloud_cand {
        let status = if c.available { "ready" } else { "setup needed" };
        let reason = c.reason.as_deref().unwrap_or("run: srx auth login");
        lines.push(format!(
            "  2. Cloud via srx-proxy [{status}]: {} — {reason}{airgap_note}",
            c.label
        ));
    } else {
        lines.push(format!(
            "  2. Cloud via srx-proxy [setup needed]: run `srx auth login`{airgap_note}."
        ));
    }

    if let Some(c) = acp_cand {
        let status = if c.available { "ready" } else { "not found" };
        let reason = c
            .reason
            .as_deref()
            .unwrap_or("install `claude` CLI for confined BYO ACP");
        lines.push(format!(
            "  3. BYO ACP CLI [{status}]: {} — {reason}",
            c.label
        ));
    } else {
        lines.push(
            "  3. BYO ACP CLI [not found]: install `claude` CLI for confined BYO ACP.".to_owned(),
        );
    }

    lines.push(String::new());
    lines.push(
        "Keys: Enter send | Ctrl+C cancel/quit | Alt+A or Ctrl+K a approval | /undo revert"
            .to_owned(),
    );
    lines
}

/// Background worker owning one dedicated `0x00CE` subscription socket and command bridge.
pub struct ChatStreamWorker {
    tx: Sender<ChatStreamCommand>,
    rx: Receiver<ChatStreamUpdate>,
    handle: Option<JoinHandle<()>>,
}

impl std::fmt::Debug for ChatStreamWorker {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ChatStreamWorker").finish()
    }
}

impl ChatStreamWorker {
    /// Spawns a background `srx-tui-chat-stream` thread bound to `state_dir`.
    pub fn spawn(
        state_dir: PathBuf,
        session_id: Option<String>,
        worktree_root: Option<String>,
    ) -> Self {
        let (cmd_tx, cmd_rx) = mpsc::channel();
        let (upd_tx, upd_rx) = mpsc::channel();
        let handle = std::thread::Builder::new()
            .name("srx-tui-chat-stream".to_owned())
            .spawn(move || {
                run_worker_loop(state_dir, session_id, worktree_root, cmd_rx, upd_tx);
            })
            .ok();
        Self {
            tx: cmd_tx,
            rx: upd_rx,
            handle,
        }
    }

    /// Sends one command to the background worker without blocking the UI thread.
    pub fn send(&self, cmd: ChatStreamCommand) -> bool {
        self.tx.send(cmd).is_ok()
    }

    /// Drains all queued updates emitted by the background worker since the last poll.
    pub fn drain_updates(&self) -> Vec<ChatStreamUpdate> {
        let mut out = Vec::new();
        while let Ok(upd) = self.rx.try_recv() {
            out.push(upd);
        }
        out
    }
}

impl Drop for ChatStreamWorker {
    fn drop(&mut self) {
        let _ = self.tx.send(ChatStreamCommand::Shutdown);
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
fn run_worker_loop(
    state_dir: PathBuf,
    session_id: Option<String>,
    worktree_root: Option<String>,
    cmd_rx: Receiver<ChatStreamCommand>,
    upd_tx: Sender<ChatStreamUpdate>,
) {
    let bridge = DaemonBridge::new(state_dir.clone());
    let mut state = ChatTurnViewState::default();
    let mut last_seq = 0u64;
    let mut sub = connect_event_stream(&state_dir, session_id.clone(), last_seq);
    let mut last_reconnect = Instant::now();
    let mut active_session = session_id;
    let _ = worktree_root;

    loop {
        while let Ok(cmd) = cmd_rx.try_recv() {
            match cmd {
                ChatStreamCommand::Shutdown => return,
                ChatStreamCommand::SendPrompt {
                    session_id: target_sid,
                    prompt,
                    delivery,
                    btw,
                } => {
                    if let Some(sid) = target_sid {
                        active_session = Some(sid);
                    }
                    match bridge.send_chat_prompt(&prompt, delivery, btw) {
                        Ok(resp) => {
                            active_session = Some(resp.session_id.clone());
                            if !resp.assistant_text.is_empty() {
                                let _ = upd_tx.send(ChatStreamUpdate::Notice(resp.assistant_text));
                            }
                        }
                        Err(err) => {
                            let _ =
                                upd_tx.send(ChatStreamUpdate::Error(format!("[chat error] {err}")));
                        }
                    }
                }
                ChatStreamCommand::Approve {
                    approval_id,
                    allow,
                    allow_session,
                    payload_blake3,
                } => {
                    let req = ApprovalDecideReq {
                        approval_id,
                        allow,
                        actor: "srx-tui".to_owned(),
                        note: None,
                        payload_blake3: payload_blake3
                            .as_deref()
                            .and_then(parse_payload_blake3_hex),
                        allow_session: Some(allow_session),
                    };
                    match bridge.decide_approval(&req) {
                        Ok(rec) => {
                            let _ = upd_tx.send(ChatStreamUpdate::Notice(format!(
                                "[approval] {} -> {}",
                                rec.id, rec.status
                            )));
                        }
                        Err(err) => {
                            let _ =
                                upd_tx.send(ChatStreamUpdate::Error(format!("[approval] {err}")));
                        }
                    }
                }
                ChatStreamCommand::Cancel {
                    session_id: sid,
                    turn_id,
                } => {
                    if let Err(err) = bridge.interrupt_chat_turn(&sid, turn_id.as_deref()) {
                        let _ = upd_tx.send(ChatStreamUpdate::Error(format!("[cancel] {err}")));
                    }
                }
                ChatStreamCommand::Undo {
                    session_id: sid,
                    phase,
                } => match bridge.revert_chat(&sid, phase) {
                    Ok(resp) => {
                        let _ = upd_tx.send(ChatStreamUpdate::UndoResult(resp));
                    }
                    Err(err) => {
                        let _ = upd_tx.send(ChatStreamUpdate::Error(format!("[undo] {err}")));
                    }
                },
                ChatStreamCommand::RefreshBackends {
                    worktree_root: wt,
                    force_refresh,
                } => {
                    let req = ChatBackendListReq {
                        worktree_root: wt,
                        force_refresh,
                    };
                    if let Ok(resp) = bridge.list_chat_backends(&req) {
                        let _ = upd_tx.send(ChatStreamUpdate::Backends(resp));
                    }
                }
            }
        }

        if let Some(client) = sub.as_mut() {
            match client.try_recv_push() {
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
                            let _ = upd_tx.send(ChatStreamUpdate::State(Box::new(state.clone())));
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
    _worktree_root: Option<String>,
    cmd_rx: Receiver<ChatStreamCommand>,
    upd_tx: Sender<ChatStreamUpdate>,
) {
    while let Ok(cmd) = cmd_rx.recv() {
        match cmd {
            ChatStreamCommand::Shutdown => return,
            _ => {
                let _ = upd_tx.send(ChatStreamUpdate::Error(
                    "UDS daemon bridge is only available on Unix".to_owned(),
                ));
            }
        }
    }
}
