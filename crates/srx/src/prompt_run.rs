//! Shared live streaming runner for `srx -p` and `srx chat` (`CHAT_STREAM_V1`).

use crate::client;
use srx_kit::{ChatTurnPhase, ChatTurnReducer, ChatTurnViewState, chat_error_recovery_hint};
use srx_proto::{
    ApprovalDecideReq, CMD_APPROVAL_DECIDE, CMD_CHAT_PROMPT, CMD_CHAT_SESSION_CREATE,
    CMD_CHAT_SESSION_LIST, ChatPromptReq, ChatPromptResp, ChatSessionCreateReq, ChatSessionRecord,
    ChatStreamEventKind, DaemonEventFrame, InboxDeliveryMode, PendingApprovalRecord, SocketPlane,
};
use std::io::{self, Write};
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Duration;

/// Exit code emitted when a non-TTY invocation hits a Tier-3 approval gate.
pub const EXIT_APPROVAL_REQUIRED: u8 = 4;

/// Parameters for one live prompt execution against `srxd`.
#[derive(Debug, Clone)]
pub struct PromptRunArgs {
    pub state_dir: PathBuf,
    pub workspace: PathBuf,
    pub session_id: Option<String>,
    pub continue_last: bool,
    pub prompt: String,
    pub model_id: Option<String>,
    pub backend_id: Option<String>,
    pub agent_mode: String,
    pub delivery: InboxDeliveryMode,
    pub btw: bool,
    pub output_format: String,
    pub is_tty: bool,
}

/// Formats a structured non-TTY approval-required payload (exit code `4`).
pub fn format_approval_required_json(
    approval_id: &str,
    turn_id: &str,
    tool_name: &str,
    summary: &str,
    payload_blake3: &str,
) -> String {
    serde_json::json!({
        "status": "approval_required",
        "exit_code": EXIT_APPROVAL_REQUIRED,
        "approval_id": approval_id,
        "turn_id": turn_id,
        "tool_name": tool_name,
        "summary": summary,
        "payload_blake3": payload_blake3,
        "hint": format!("Run `srx approval decide {approval_id} --allow` to continue.")
    })
    .to_string()
}

/// Auto-starts `srxd`, streams live `0x00CE` chat events through `ChatTurnReducer`, and handles approvals.
#[cfg(unix)]
pub fn run_live_prompt(args: PromptRunArgs) -> Result<ExitCode, String> {
    let canon_ws =
        std::fs::canonicalize(&args.workspace).unwrap_or_else(|_| args.workspace.clone());
    client::ensure_daemon_running(&args.state_dir, &canon_ws)?;

    let session_id = resolve_or_create_session(&args, &canon_ws)?;
    let mut sub = client::subscribe_chat_events(&args.state_dir, Some(session_id.clone()), 0)?;

    let resp: ChatPromptResp = client::rpc_call(
        &args.state_dir,
        SocketPlane::Client,
        CMD_CHAT_PROMPT,
        &ChatPromptReq {
            session_id: session_id.clone(),
            prompt: args.prompt.clone(),
            delivery: args.delivery,
            agent_mode: args.agent_mode.clone(),
            model_id: args.model_id.clone(),
            attachments: Vec::new(),
            btw: args.btw,
            backend_id: args.backend_id.clone(),
        },
    )?;

    let fmt = args.output_format.to_ascii_lowercase();
    let mut state = ChatTurnViewState {
        session_id: Some(session_id.clone()),
        active_turn_id: resp.turn_id.clone(),
        turn_index: resp.turn_index,
        model_id: Some(resp.model_id.clone()),
        phase: ChatTurnPhase::Queued,
        ..ChatTurnViewState::default()
    };

    if fmt == "stream-json" {
        println!(
            "{}",
            serde_json::json!({
                "event": "turn_queued",
                "session_id": session_id,
                "turn_id": resp.turn_id,
                "model_id": resp.model_id,
            })
        );
    }

    let deadline = std::time::Instant::now() + Duration::from_secs(300);
    loop {
        if std::time::Instant::now() >= deadline {
            return Err("timed out waiting for chat turn completion".to_owned());
        }
        let maybe_frame = sub.try_recv_push().map_err(|e| e.to_string())?;
        let Some((_hdr, env)) = maybe_frame else {
            continue;
        };
        if env.kind != srx_proto::CMD_EVENTS_SUBSCRIBE {
            continue;
        }
        let Ok(frame) = serde_json::from_slice::<DaemonEventFrame>(&env.body_bytes) else {
            continue;
        };
        if frame.topic != "chat.stream" {
            continue;
        }
        let Ok(ev) = serde_json::from_str::<ChatStreamEventKind>(&frame.payload_json) else {
            continue;
        };
        if fmt == "stream-json" {
            println!("{}", frame.payload_json);
            let _ = io::stdout().flush();
        }
        ChatTurnReducer::apply_event(&mut state, &ev);

        match &ev {
            ChatStreamEventKind::TextDelta { delta, .. } => {
                if fmt == "text" {
                    print!("{delta}");
                    let _ = io::stdout().flush();
                }
            }
            ChatStreamEventKind::ToolCallStart { tool_name, .. } => {
                if fmt == "text" {
                    eprintln!("[tool] {tool_name}");
                }
            }
            ChatStreamEventKind::ToolCallDone {
                tool_call_id, ok, ..
            } => {
                if fmt == "text" {
                    eprintln!("[tool] {tool_call_id} ok={ok}");
                }
            }
            ChatStreamEventKind::ApprovalRequired {
                approval_id,
                turn_id,
                tool_name,
                summary,
                payload_blake3,
                ..
            } => {
                if !args.is_tty {
                    println!(
                        "{}",
                        format_approval_required_json(
                            approval_id,
                            turn_id,
                            tool_name,
                            summary,
                            payload_blake3
                        )
                    );
                    return Ok(ExitCode::from(EXIT_APPROVAL_REQUIRED));
                }
                let (allow, allow_session) =
                    prompt_tty_safety_capsule(tool_name, summary, payload_blake3)?;
                let digest_bytes = decode_hex32(payload_blake3);
                let _decided: PendingApprovalRecord = client::rpc_call(
                    &args.state_dir,
                    SocketPlane::Client,
                    CMD_APPROVAL_DECIDE,
                    &ApprovalDecideReq {
                        approval_id: approval_id.clone(),
                        allow,
                        actor: "cli-tty".to_owned(),
                        note: None,
                        payload_blake3: digest_bytes,
                        allow_session: Some(allow_session),
                    },
                )?;
            }
            ChatStreamEventKind::TurnCompleted { .. } => {
                if fmt == "text" {
                    println!();
                } else if fmt == "json" {
                    println!(
                        "{}",
                        serde_json::json!({
                            "status": "completed",
                            "session_id": session_id,
                            "turn_id": state.active_turn_id,
                            "model_id": state.model_id,
                            "assistant_text": state.assistant_text,
                        })
                    );
                }
                return Ok(ExitCode::SUCCESS);
            }
            ChatStreamEventKind::TurnFailed { code, detail, .. } => {
                let hint = chat_error_recovery_hint(*code);
                if fmt == "json" {
                    println!(
                        "{}",
                        serde_json::json!({
                            "status": "failed",
                            "session_id": session_id,
                            "code": code,
                            "detail": detail,
                            "hint": hint,
                        })
                    );
                } else {
                    eprintln!("error: {detail}\nhint: {hint}");
                }
                return Ok(ExitCode::FAILURE);
            }
            ChatStreamEventKind::TurnCancelled { reason, .. } => {
                if fmt == "json" {
                    println!(
                        "{}",
                        serde_json::json!({
                            "status": "cancelled",
                            "session_id": session_id,
                            "reason": reason,
                        })
                    );
                } else {
                    eprintln!("cancelled: {reason}");
                }
                return Ok(ExitCode::from(130));
            }
            _ => {}
        }
    }
}

#[cfg(not(unix))]
pub fn run_live_prompt(_args: PromptRunArgs) -> Result<ExitCode, String> {
    Err("live Unix socket chat streaming lands on Windows Named Pipes in Phase 1B".to_owned())
}

#[cfg(unix)]
fn resolve_or_create_session(
    args: &PromptRunArgs,
    canon_ws: &std::path::Path,
) -> Result<String, String> {
    if let Some(ref existing) = args.session_id {
        return Ok(existing.clone());
    }
    if args.continue_last {
        let list: Vec<ChatSessionRecord> =
            client::rpc_call_empty(&args.state_dir, SocketPlane::Client, CMD_CHAT_SESSION_LIST)?;
        if let Some(first) = list.first() {
            return Ok(first.session_id.clone());
        }
    }
    let created: ChatSessionRecord = client::rpc_call(
        &args.state_dir,
        SocketPlane::Client,
        CMD_CHAT_SESSION_CREATE,
        &ChatSessionCreateReq {
            agent_mode: Some(args.agent_mode.clone()),
            worktree_root: Some(canon_ws.to_string_lossy().into_owned()),
            ..ChatSessionCreateReq::default()
        },
    )?;
    Ok(created.session_id)
}

fn prompt_tty_safety_capsule(
    tool_name: &str,
    summary: &str,
    payload_blake3: &str,
) -> Result<(bool, bool), String> {
    std::thread::sleep(Duration::from_millis(500));
    eprintln!("\n--- SafetyCapsule (Tier-3 Approval Required) ---");
    eprintln!("tool:   {tool_name}");
    eprintln!("action: {summary}");
    eprintln!(
        "digest: {}",
        &payload_blake3[..payload_blake3.len().min(16)]
    );
    eprint!("[a]llow once / [s]ession allow / [d]eny (default deny): ");
    let _ = io::stderr().flush();
    let mut line = String::new();
    io::stdin()
        .read_line(&mut line)
        .map_err(|e| format!("read approval decision: {e}"))?;
    match line.trim().to_ascii_lowercase().as_str() {
        "a" | "allow" | "y" | "yes" => Ok((true, false)),
        "s" | "session" => Ok((true, true)),
        _ => Ok((false, false)),
    }
}

fn decode_hex32(raw: &str) -> Option<[u8; 32]> {
    let s = raw.trim();
    if s.len() != 64 {
        return None;
    }
    let mut out = [0u8; 32];
    for i in 0..32 {
        out[i] = u8::from_str_radix(&s[i * 2..i * 2 + 2], 16).ok()?;
    }
    Some(out)
}
