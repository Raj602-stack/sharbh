//! Headless, clock-free chat turn stream reducer (`CHAT_STREAM_V1`).

use serde::{Deserialize, Serialize};
use srx_proto::{ChatErrorCode, ChatStreamEventKind};

/// Lifecycle phase rendered across CLI, TUI, and Desktop from live `0x00CE` events.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChatTurnPhase {
    #[default]
    Idle,
    Queued,
    Running,
    AwaitingApproval,
    ToolExecuting,
    Completed,
    Failed,
    Cancelled,
}

/// View projection for one active or completed tool call inside a turn.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolCallViewState {
    pub tool_call_id: String,
    pub tool_name: String,
    pub args_summary: String,
    pub output_preview: String,
    pub cas_digest_hex: Option<String>,
    pub truncated: bool,
    pub done: bool,
    pub ok: Option<bool>,
}

/// View projection for a pending Zone-0 Tier-3 Cedar approval prompt.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PendingApprovalView {
    pub approval_id: String,
    pub turn_id: String,
    pub tool_call_id: String,
    pub tool_name: String,
    pub summary: String,
    pub payload_blake3: String,
    pub action_risk: String,
}

/// Pure view model updated solely by [`ChatTurnReducer::apply_event`].
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChatTurnViewState {
    pub session_id: Option<String>,
    pub active_turn_id: Option<String>,
    pub turn_index: Option<u32>,
    pub model_id: Option<String>,
    pub phase: ChatTurnPhase,
    pub assistant_text: String,
    pub reasoning_text: String,
    pub tool_calls: Vec<ToolCallViewState>,
    pub pending_approval: Option<PendingApprovalView>,
    pub last_error: Option<(ChatErrorCode, String)>,
    pub needs_resync: bool,
    pub resync_seq: Option<u64>,
}

/// Clock-free reducer shared identically by `srx`, `srx-tui`, and `srx-ui`.
#[derive(Debug, Default)]
pub struct ChatTurnReducer;

impl ChatTurnReducer {
    /// Applies one `ChatStreamEventKind` frame to `state`.
    pub fn apply_event(state: &mut ChatTurnViewState, event: &ChatStreamEventKind) {
        match event {
            ChatStreamEventKind::TurnStarted {
                turn_id,
                session_id,
                turn_index,
                model_id,
            } => {
                state.session_id = Some(session_id.clone());
                state.active_turn_id = Some(turn_id.clone());
                state.turn_index = Some(*turn_index);
                state.model_id = Some(model_id.clone());
                state.phase = ChatTurnPhase::Running;
                state.assistant_text.clear();
                state.reasoning_text.clear();
                state.tool_calls.clear();
                state.pending_approval = None;
                state.last_error = None;
                state.needs_resync = false;
                state.resync_seq = None;
            }
            ChatStreamEventKind::TextDelta { turn_id, delta } => {
                if matches_turn(state, turn_id) {
                    state.assistant_text.push_str(delta);
                }
            }
            ChatStreamEventKind::ReasoningDelta { turn_id, delta } => {
                if matches_turn(state, turn_id) {
                    state.reasoning_text.push_str(delta);
                }
            }
            ChatStreamEventKind::ToolCallStart {
                turn_id,
                tool_call_id,
                tool_name,
                args_summary,
            } => {
                if !matches_turn(state, turn_id) {
                    return;
                }
                state.phase = ChatTurnPhase::ToolExecuting;
                if let Some(existing) = state
                    .tool_calls
                    .iter_mut()
                    .find(|t| t.tool_call_id == *tool_call_id)
                {
                    existing.tool_name = tool_name.clone();
                    existing.args_summary = args_summary.clone();
                } else {
                    state.tool_calls.push(ToolCallViewState {
                        tool_call_id: tool_call_id.clone(),
                        tool_name: tool_name.clone(),
                        args_summary: args_summary.clone(),
                        output_preview: String::new(),
                        cas_digest_hex: None,
                        truncated: false,
                        done: false,
                        ok: None,
                    });
                }
            }
            ChatStreamEventKind::ToolCallOutput {
                turn_id,
                tool_call_id,
                stream: _,
                chunk,
                cas_digest_hex,
                truncated,
            } => {
                if !matches_turn(state, turn_id) {
                    return;
                }
                if let Some(tc) = state
                    .tool_calls
                    .iter_mut()
                    .find(|t| t.tool_call_id == *tool_call_id)
                {
                    tc.output_preview.push_str(chunk);
                    if cas_digest_hex.is_some() {
                        tc.cas_digest_hex = cas_digest_hex.clone();
                    }
                    tc.truncated |= *truncated;
                }
            }
            ChatStreamEventKind::ToolCallDone {
                turn_id,
                tool_call_id,
                ok,
                summary,
                cas_digest_hex,
            } => {
                if !matches_turn(state, turn_id) {
                    return;
                }
                if let Some(tc) = state
                    .tool_calls
                    .iter_mut()
                    .find(|t| t.tool_call_id == *tool_call_id)
                {
                    tc.done = true;
                    tc.ok = Some(*ok);
                    if tc.output_preview.is_empty() && !summary.is_empty() {
                        tc.output_preview = summary.clone();
                    }
                    if cas_digest_hex.is_some() {
                        tc.cas_digest_hex = cas_digest_hex.clone();
                    }
                }
                if state.pending_approval.is_none() {
                    state.phase = ChatTurnPhase::Running;
                }
            }
            ChatStreamEventKind::ApprovalRequired {
                approval_id,
                turn_id,
                tool_call_id,
                tool_name,
                summary,
                payload_blake3,
                action_risk,
            } => {
                if !matches_turn(state, turn_id) {
                    return;
                }
                state.phase = ChatTurnPhase::AwaitingApproval;
                state.pending_approval = Some(PendingApprovalView {
                    approval_id: approval_id.clone(),
                    turn_id: turn_id.clone(),
                    tool_call_id: tool_call_id.clone(),
                    tool_name: tool_name.clone(),
                    summary: summary.clone(),
                    payload_blake3: payload_blake3.clone(),
                    action_risk: action_risk.clone(),
                });
            }
            ChatStreamEventKind::ApprovalResolved {
                approval_id,
                turn_id,
                allow,
            } => {
                if !matches_turn(state, turn_id) {
                    return;
                }
                if state
                    .pending_approval
                    .as_ref()
                    .is_some_and(|p| p.approval_id == *approval_id)
                {
                    state.pending_approval = None;
                }
                state.phase = if *allow {
                    ChatTurnPhase::ToolExecuting
                } else {
                    ChatTurnPhase::Running
                };
            }
            ChatStreamEventKind::TurnCompleted {
                turn_id,
                session_id,
                turn_index,
                model_id,
            } => {
                if !matches_turn(state, turn_id) {
                    return;
                }
                state.session_id = Some(session_id.clone());
                state.turn_index = Some(*turn_index);
                state.model_id = Some(model_id.clone());
                state.pending_approval = None;
                state.phase = ChatTurnPhase::Completed;
            }
            ChatStreamEventKind::TurnFailed {
                turn_id,
                code,
                detail,
            } => {
                if !matches_turn(state, turn_id) {
                    return;
                }
                state.pending_approval = None;
                state.last_error = Some((*code, detail.clone()));
                state.phase = ChatTurnPhase::Failed;
            }
            ChatStreamEventKind::TurnCancelled { turn_id, reason } => {
                if !matches_turn(state, turn_id) {
                    return;
                }
                state.pending_approval = None;
                state.last_error = Some((ChatErrorCode::TurnStateConflict, reason.clone()));
                state.phase = ChatTurnPhase::Cancelled;
            }
            ChatStreamEventKind::SnapshotReset {
                reason: _,
                current_seq,
            } => {
                state.needs_resync = true;
                state.resync_seq = Some(*current_seq);
            }
        }
    }
}

fn matches_turn(state: &ChatTurnViewState, turn_id: &str) -> bool {
    match state.active_turn_id.as_deref() {
        Some(active) => active == turn_id,
        None => true,
    }
}

/// Returns concise ASD-STE100 recovery text for one typed [`ChatErrorCode`].
pub const fn chat_error_recovery_hint(code: ChatErrorCode) -> &'static str {
    match code {
        ChatErrorCode::BackendUnavailable => {
            "Start a local model server, configure cloud auth, or select a BYO ACP CLI."
        }
        ChatErrorCode::EgressBlocked => {
            "AirgapLocal blocks internet egress. Run srx config set egress cloud-proxy to opt in."
        }
        ChatErrorCode::AuthMissing => {
            "No provider key is configured. Run srx auth login to store one in the OS keychain."
        }
        ChatErrorCode::AuthInvalid => {
            "The provider rejected the API key. Run srx auth login to replace it."
        }
        ChatErrorCode::KeychainLocked => {
            "The OS keychain is locked or timed out. Unlock it and retry the turn."
        }
        ChatErrorCode::RateLimited => {
            "The provider rate limit was reached. Wait briefly and submit the prompt again."
        }
        ChatErrorCode::ProviderError => {
            "The model backend returned an error. Inspect daemon logs and retry."
        }
        ChatErrorCode::ModelNotFound => {
            "The requested model is missing on this backend. Run srx models to pick an available one."
        }
        ChatErrorCode::ContextOverflow => {
            "The prompt exceeds the model context window. Start a new session or shorten input."
        }
        ChatErrorCode::SseIdleTimeout => {
            "The backend stream stalled for 60 s. Retry the turn or check the backend health."
        }
        ChatErrorCode::SseMaxDuration => {
            "The backend stream reached the 300 s limit. Split the request into smaller steps."
        }
        ChatErrorCode::ApprovalDenied => {
            "The operator denied the pending action. Adjust the request or stay in Plan mode."
        }
        ChatErrorCode::ApprovalExpired => {
            "The approval TTL expired after 900 s. Submit the prompt again to re-request approval."
        }
        ChatErrorCode::TurnStateConflict => {
            "Another action already changed this turn state. Refresh the session before retrying."
        }
        ChatErrorCode::TurnAlreadyActive => {
            "Wait for the active turn to finish or cancel it before sending a new prompt."
        }
        ChatErrorCode::ToolPreimageDrift => {
            "Target file contents changed after approval preview. Refresh and re-run the edit."
        }
        ChatErrorCode::WorkerCrashed => {
            "The worktree worker exited unexpectedly. Partial output was kept; retry the turn."
        }
        ChatErrorCode::PayloadTooLarge => {
            "Inline prompt exceeds the 48 KiB client cap. Trim the prompt or attach smaller slices."
        }
        ChatErrorCode::RevertDrift => {
            "Workspace files changed after the turn completed. Undo stopped to protect manual edits."
        }
        ChatErrorCode::NotImplemented => {
            "This command is not implemented in Milestone 1. Use a standard turn instead."
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reducer_handles_streaming_approval_resync_and_cancel() {
        let mut s = ChatTurnViewState::default();
        ChatTurnReducer::apply_event(
            &mut s,
            &ChatStreamEventKind::TurnStarted {
                turn_id: "t1".into(),
                session_id: "s1".into(),
                turn_index: 1,
                model_id: "local".into(),
            },
        );
        assert_eq!(s.phase, ChatTurnPhase::Running);

        ChatTurnReducer::apply_event(
            &mut s,
            &ChatStreamEventKind::ReasoningDelta {
                turn_id: "t1".into(),
                delta: "plan".into(),
            },
        );
        ChatTurnReducer::apply_event(
            &mut s,
            &ChatStreamEventKind::TextDelta {
                turn_id: "t1".into(),
                delta: "hi".into(),
            },
        );
        ChatTurnReducer::apply_event(
            &mut s,
            &ChatStreamEventKind::ToolCallStart {
                turn_id: "t1".into(),
                tool_call_id: "c1".into(),
                tool_name: "edit_file".into(),
                args_summary: "src/lib.rs".into(),
            },
        );
        assert_eq!(s.phase, ChatTurnPhase::ToolExecuting);

        ChatTurnReducer::apply_event(
            &mut s,
            &ChatStreamEventKind::ApprovalRequired {
                approval_id: "a1".into(),
                turn_id: "t1".into(),
                tool_call_id: "c1".into(),
                tool_name: "edit_file".into(),
                summary: "edit".into(),
                payload_blake3: "deadbeef".into(),
                action_risk: "Tier3".into(),
            },
        );
        assert_eq!(s.phase, ChatTurnPhase::AwaitingApproval);
        assert!(s.pending_approval.is_some());

        ChatTurnReducer::apply_event(
            &mut s,
            &ChatStreamEventKind::ApprovalResolved {
                approval_id: "a1".into(),
                turn_id: "t1".into(),
                allow: true,
            },
        );
        assert_eq!(s.phase, ChatTurnPhase::ToolExecuting);
        assert!(s.pending_approval.is_none());

        ChatTurnReducer::apply_event(
            &mut s,
            &ChatStreamEventKind::ToolCallOutput {
                turn_id: "t1".into(),
                tool_call_id: "c1".into(),
                stream: "stdout".into(),
                chunk: "ok\n".into(),
                cas_digest_hex: Some("aa".into()),
                truncated: true,
            },
        );
        ChatTurnReducer::apply_event(
            &mut s,
            &ChatStreamEventKind::ToolCallDone {
                turn_id: "t1".into(),
                tool_call_id: "c1".into(),
                ok: true,
                summary: "done".into(),
                cas_digest_hex: None,
            },
        );
        assert_eq!(s.phase, ChatTurnPhase::Running);
        assert!(s.tool_calls[0].done);
        assert!(s.tool_calls[0].truncated);

        ChatTurnReducer::apply_event(
            &mut s,
            &ChatStreamEventKind::SnapshotReset {
                reason: "lagged".into(),
                current_seq: 99,
            },
        );
        assert!(s.needs_resync);
        assert_eq!(s.resync_seq, Some(99));

        ChatTurnReducer::apply_event(
            &mut s,
            &ChatStreamEventKind::TurnCompleted {
                turn_id: "t1".into(),
                session_id: "s1".into(),
                turn_index: 1,
                model_id: "local".into(),
            },
        );
        assert_eq!(s.phase, ChatTurnPhase::Completed);

        ChatTurnReducer::apply_event(
            &mut s,
            &ChatStreamEventKind::TurnCancelled {
                turn_id: "t1".into(),
                reason: "user".into(),
            },
        );
        assert_eq!(s.phase, ChatTurnPhase::Cancelled);
    }

    #[test]
    fn every_error_code_has_non_empty_recovery_hint() {
        let codes = [
            ChatErrorCode::BackendUnavailable,
            ChatErrorCode::EgressBlocked,
            ChatErrorCode::AuthMissing,
            ChatErrorCode::AuthInvalid,
            ChatErrorCode::KeychainLocked,
            ChatErrorCode::RateLimited,
            ChatErrorCode::ProviderError,
            ChatErrorCode::ModelNotFound,
            ChatErrorCode::ContextOverflow,
            ChatErrorCode::SseIdleTimeout,
            ChatErrorCode::SseMaxDuration,
            ChatErrorCode::ApprovalDenied,
            ChatErrorCode::ApprovalExpired,
            ChatErrorCode::TurnStateConflict,
            ChatErrorCode::TurnAlreadyActive,
            ChatErrorCode::ToolPreimageDrift,
            ChatErrorCode::WorkerCrashed,
            ChatErrorCode::PayloadTooLarge,
            ChatErrorCode::RevertDrift,
            ChatErrorCode::NotImplemented,
        ];
        for code in codes {
            assert!(!chat_error_recovery_hint(code).is_empty());
        }
    }
}
