//! Integration tests for Wave 1B Batch 4 `srx-tui` live chat stream, onboarding, and controls.

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use srx_kernel::PathRedactionContext;
use srx_kit::{ChatTurnPhase, ChatTurnViewState};
use srx_proto::{
    ApprovalCard, ChatErrorCode, ChatRevertResp, ChatStreamEventKind, ContentDigest,
    DaemonEventFrame, SessionId, Sha256Digest,
};
use srx_tui::{
    ApprovalModal, ChatStreamUpdate, MAX_COMPOSER_BUF_BYTES, TuiApp, TuiLoopAction, TuiPane,
    apply_event_frame, format_revert_summary, handle_key_event, handle_paste_event, render_app,
};

fn frame_of(seq: u64, event: &ChatStreamEventKind) -> DaemonEventFrame {
    DaemonEventFrame {
        seq,
        topic: "chat.stream".to_owned(),
        payload_json: serde_json::to_string(event).unwrap_or_else(|e| panic!("encode event: {e}")),
    }
}

fn buffer_text(terminal: &Terminal<TestBackend>) -> String {
    let buf = terminal.backend().buffer();
    let mut out = String::new();
    for y in 0..buf.area.height {
        for x in 0..buf.area.width {
            out.push_str(buf[(x, y)].symbol());
        }
        out.push('\n');
    }
    out
}

#[test]
fn reducer_ingests_stream_frames_and_opens_approval_modal() {
    let mut app = TuiApp::new();
    app.chat_lines.clear();
    let mut state = ChatTurnViewState::default();

    let events = [
        ChatStreamEventKind::TurnStarted {
            turn_id: "t-1".to_owned(),
            session_id: "sess-1".to_owned(),
            turn_index: 1,
            model_id: "ollama/qwen".to_owned(),
        },
        ChatStreamEventKind::TextDelta {
            turn_id: "t-1".to_owned(),
            delta: "Hello ".to_owned(),
        },
        ChatStreamEventKind::ToolCallStart {
            turn_id: "t-1".to_owned(),
            tool_call_id: "tc-1".to_owned(),
            tool_name: "edit_file".to_owned(),
            args_summary: "src/lib.rs".to_owned(),
        },
        ChatStreamEventKind::ApprovalRequired {
            approval_id: "appr-42".to_owned(),
            turn_id: "t-1".to_owned(),
            tool_call_id: "tc-1".to_owned(),
            tool_name: "edit_file".to_owned(),
            summary: "Modify src/lib.rs".to_owned(),
            payload_blake3: "deadbeef01".to_owned(),
            action_risk: "Tier3".to_owned(),
        },
    ];

    for (idx, ev) in events.iter().enumerate() {
        let applied = apply_event_frame(&mut state, &frame_of(idx as u64 + 1, ev));
        assert!(applied);
        app.apply_chat_stream_update(ChatStreamUpdate::State(Box::new(state.clone())));
    }

    assert_eq!(app.active_chat_session_id.as_deref(), Some("sess-1"));
    assert_eq!(app.chat_turn.phase, ChatTurnPhase::AwaitingApproval);
    assert_eq!(app.chat_turn.assistant_text, "Hello ");
    assert_eq!(app.chat_turn.tool_calls.len(), 1);
    let modal = app
        .approval_modal
        .as_ref()
        .unwrap_or_else(|| panic!("expected approval modal"));
    assert_eq!(modal.approval_id_override.as_deref(), Some("appr-42"));
    assert_eq!(modal.payload_blake3.as_deref(), Some("deadbeef01"));

    let resolved = ChatStreamEventKind::ApprovalResolved {
        approval_id: "appr-42".to_owned(),
        turn_id: "t-1".to_owned(),
        allow: true,
    };
    assert!(apply_event_frame(&mut state, &frame_of(5, &resolved)));
    app.apply_chat_stream_update(ChatStreamUpdate::State(Box::new(state.clone())));
    assert!(app.approval_modal.is_none());

    let more = ChatStreamEventKind::TextDelta {
        turn_id: "t-1".to_owned(),
        delta: "world!".to_owned(),
    };
    let done = ChatStreamEventKind::TurnCompleted {
        turn_id: "t-1".to_owned(),
        session_id: "sess-1".to_owned(),
        turn_index: 1,
        model_id: "ollama/qwen".to_owned(),
    };
    assert!(apply_event_frame(&mut state, &frame_of(6, &more)));
    assert!(apply_event_frame(&mut state, &frame_of(7, &done)));
    app.apply_chat_stream_update(ChatStreamUpdate::State(Box::new(state.clone())));
    app.apply_chat_stream_update(ChatStreamUpdate::State(Box::new(state)));

    assert_eq!(app.chat_turn.phase, ChatTurnPhase::Completed);
    assert_eq!(app.chat_lines, vec!["Hello world!".to_owned()]);
}

#[test]
fn ctrl_c_cancels_active_turn_and_double_press_quits_when_idle() {
    let mut app = TuiApp::new();
    let ctx = PathRedactionContext::default();
    let ctrl_c = KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL);

    app.chat_turn.phase = ChatTurnPhase::Running;
    app.chat_turn.session_id = Some("sess-1".to_owned());
    app.chat_turn.active_turn_id = Some("t-1".to_owned());

    let act = handle_key_event(&mut app, ctrl_c, &ctx, None, None);
    assert_eq!(act, TuiLoopAction::Continue);
    assert_eq!(app.chat_turn.phase, ChatTurnPhase::Cancelled);
    assert!(
        app.chat_lines
            .iter()
            .any(|l| l.contains("Cancel requested"))
    );

    // Idle: first Ctrl+C warns, second within 1500 ms quits.
    let act1 = handle_key_event(&mut app, ctrl_c, &ctx, None, None);
    assert_eq!(act1, TuiLoopAction::Continue);
    assert!(
        app.chat_lines
            .iter()
            .any(|l| l.contains("Press Ctrl+C again to quit."))
    );

    let act2 = handle_key_event(&mut app, ctrl_c, &ctx, None, None);
    assert_eq!(act2, TuiLoopAction::Quit);
}

#[test]
fn ctrl_k_a_toggles_approval_modal_and_preserves_agent_leader_when_none() {
    let mut app = TuiApp::new();
    let ctx = PathRedactionContext::default();
    let ctrl_k = KeyEvent::new(KeyCode::Char('k'), KeyModifiers::CONTROL);
    let key_a = KeyEvent::new(KeyCode::Char('a'), KeyModifiers::NONE);

    // Without approval modal: Ctrl+K a a still selects Sessions pane.
    handle_key_event(&mut app, ctrl_k, &ctx, None, None);
    handle_key_event(&mut app, key_a, &ctx, None, None);
    handle_key_event(&mut app, key_a, &ctx, None, None);
    assert_eq!(app.active_pane, TuiPane::Sessions);

    // With approval modal: Ctrl+K a minimizes and reopens.
    let card = ApprovalCard {
        request_id: [1u8; 16],
        session_id: SessionId([2u8; 16]),
        worktree_label: "wt".to_owned(),
        agent_label: "agent".to_owned(),
        action_digest: ContentDigest([3u8; 32]),
        challenge_nonce: [4u8; 32],
        card_display_digest: Sha256Digest([5u8; 32]),
        determining_policy_ids: vec!["inv-1".to_owned()],
        scope_summary: "edit file".to_owned(),
        command_preview: "edit_file".to_owned(),
        diff_hunks: Vec::new(),
        impacted_file_count: 1,
        impacted_symbol_count: 0,
        top_impacted_paths: Vec::new(),
        action_risk: 2,
        reversible: true,
        tainted: false,
        session_scope_eligible: true,
        prompt_options: vec!["Allow".to_owned(), "Deny".to_owned()],
        arming_deadzone_ms: 0,
        expires_ns: i64::MAX,
    };
    app.approval_modal = Some(ApprovalModal::new(card));
    assert!(
        app.approval_modal
            .as_ref()
            .is_some_and(ApprovalModal::is_open)
    );

    // Minimize via leader key handler directly, then reopen via Ctrl+K a through handle_key_event.
    app.open_leader();
    app.handle_leader_key('a', ctx.clone());
    assert!(app.approval_modal.as_ref().is_some_and(|m| m.minimized));

    handle_key_event(&mut app, ctrl_k, &ctx, None, None);
    handle_key_event(&mut app, key_a, &ctx, None, None);
    assert!(
        app.approval_modal
            .as_ref()
            .is_some_and(ApprovalModal::is_open)
    );
}

#[test]
fn composer_accepts_48_kib_inline_prompt_and_caps_above() {
    assert_eq!(MAX_COMPOSER_BUF_BYTES, 48 * 1024);
    let mut app = TuiApp::new();
    let payload = "x".repeat(MAX_COMPOSER_BUF_BYTES + 2_048);
    handle_paste_event(&mut app, &payload);
    assert_eq!(app.composer.buffer.len(), MAX_COMPOSER_BUF_BYTES);
}

#[test]
fn onboarding_panel_lists_three_paths_and_error_banner_uses_ste100_hint() {
    let mut app = TuiApp::new();
    app.chat_lines.clear();
    let backend = TestBackend::new(100, 30);
    let mut terminal =
        Terminal::new(backend).unwrap_or_else(|e| panic!("init TestBackend failed: {e}"));
    terminal
        .draw(|f| render_app(f, &app))
        .unwrap_or_else(|e| panic!("render onboarding failed: {e}"));
    let text = buffer_text(&terminal);
    assert!(text.contains("Local Loopback"));
    assert!(text.contains("Ollama"));
    assert!(text.contains("srx-proxy"));
    assert!(text.contains("BYO ACP"));
    assert!(text.contains("claude"));

    app.chat_turn.last_error = Some((
        ChatErrorCode::EgressBlocked,
        "remote call denied".to_owned(),
    ));
    terminal
        .draw(|f| render_app(f, &app))
        .unwrap_or_else(|e| panic!("render error banner failed: {e}"));
    let err_text = buffer_text(&terminal);
    assert!(err_text.contains("AirgapLocal blocks internet egress"));
    assert!(err_text.contains("srx config set egress cloud-proxy"));
}

#[test]
fn format_revert_summary_includes_restored_and_excluded_files() {
    let resp = ChatRevertResp {
        session_id: "sess-9".to_owned(),
        phase: "undo".to_owned(),
        status: "applied".to_owned(),
        affected_turns: 2,
        restored_files: vec!["src/a.rs".to_owned(), "src/b.rs".to_owned()],
        excluded_files: vec!["assets/big.bin".to_owned()],
    };
    let line = format_revert_summary(&resp);
    assert!(line.contains("[undo] applied (sess-9) turns=2"));
    assert!(line.contains("restored=[src/a.rs, src/b.rs]"));
    assert!(line.contains("excluded(>2MiB)=[assets/big.bin]"));
}
