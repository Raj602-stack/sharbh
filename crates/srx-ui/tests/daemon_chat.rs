//! Integration tests for Wave 1D `srx-ui` live chat stream, code-safe paste, and launch guard.

use srx_kit::{ChatTurnPhase, ChatTurnViewState};
use srx_proto::{ChatErrorCode, ChatRevertResp, ChatStreamEventKind, DaemonEventFrame};
use srx_ui::{
    ChatMarkdownBlock, DropPasteGuard, DropPastePayload, apply_event_frame, desktop_error_banner,
    format_desktop_revert_summary, parse_chat_markdown_blocks, parse_payload_blake3_hex,
};

fn frame_of(seq: u64, ev: &ChatStreamEventKind) -> DaemonEventFrame {
    DaemonEventFrame {
        seq,
        topic: "chat.stream".to_owned(),
        payload_json: serde_json::to_string(ev).unwrap_or_else(|e| panic!("encode event: {e}")),
    }
}

#[test]
fn paste_guard_preserves_rust_generics_and_strips_html_tags() {
    let guard = DropPasteGuard::new();
    let rust_snippet =
        "fn f(x: Vec<String>) -> Result<HashMap<String, Vec<u8>>, E> { a < b && c > d }";
    assert_eq!(
        guard.sanitize_text(rust_snippet),
        Ok(DropPastePayload::Text(rust_snippet.to_owned()))
    );
    assert_eq!(
        guard.sanitize_text("<b>hello</b>"),
        Ok(DropPastePayload::Text("hello".to_owned()))
    );
    assert_eq!(
        guard.sanitize_text("<script>alert(1)</script>ok"),
        Ok(DropPastePayload::Text("alert(1)ok".to_owned()))
    );
    assert!(guard.sanitize_text("hi\x1b[201~evil").is_err());
    assert!(guard.sanitize_text("token=ghp_1234567890abcdef").is_err());
}

#[test]
fn chat_stream_reducer_tracks_streaming_approval_and_error_hints() {
    let mut state = ChatTurnViewState::default();
    let digest = "ab".repeat(32);
    assert_eq!(parse_payload_blake3_hex(&digest), Some([0xABu8; 32]));
    assert_eq!(parse_payload_blake3_hex("not-hex"), None);

    let events = [
        ChatStreamEventKind::TurnStarted {
            turn_id: "t1".to_owned(),
            session_id: "s1".to_owned(),
            turn_index: 1,
            model_id: "ollama/qwen".to_owned(),
        },
        ChatStreamEventKind::TextDelta {
            turn_id: "t1".to_owned(),
            delta: "Patch ready.".to_owned(),
        },
        ChatStreamEventKind::ToolCallStart {
            turn_id: "t1".to_owned(),
            tool_call_id: "tc1".to_owned(),
            tool_name: "edit_file".to_owned(),
            args_summary: "src/lib.rs".to_owned(),
        },
        ChatStreamEventKind::ApprovalRequired {
            approval_id: "a1".to_owned(),
            turn_id: "t1".to_owned(),
            tool_call_id: "tc1".to_owned(),
            tool_name: "edit_file".to_owned(),
            summary: "edit src/lib.rs".to_owned(),
            payload_blake3: digest,
            action_risk: "Tier3".to_owned(),
        },
    ];
    for (i, ev) in events.iter().enumerate() {
        assert!(apply_event_frame(&mut state, &frame_of(i as u64 + 1, ev)));
    }
    assert_eq!(state.phase, ChatTurnPhase::AwaitingApproval);
    assert_eq!(state.assistant_text, "Patch ready.");
    assert!(state.pending_approval.is_some());

    assert!(apply_event_frame(
        &mut state,
        &frame_of(
            5,
            &ChatStreamEventKind::ApprovalResolved {
                approval_id: "a1".to_owned(),
                turn_id: "t1".to_owned(),
                allow: true,
            },
        ),
    ));
    assert!(state.pending_approval.is_none());

    assert!(apply_event_frame(
        &mut state,
        &frame_of(
            6,
            &ChatStreamEventKind::TurnFailed {
                turn_id: "t1".to_owned(),
                code: ChatErrorCode::EgressBlocked,
                detail: "blocked".to_owned(),
            },
        ),
    ));
    let banner = desktop_error_banner(ChatErrorCode::EgressBlocked, "blocked");
    assert!(banner.contains("AirgapLocal blocks internet egress"));
    assert!(banner.contains("srx config set egress cloud-proxy"));
}

#[test]
fn markdown_block_parser_handles_headings_code_fences_lists_and_paragraphs() {
    let md = "# Summary\nIntro line\n- first\n- second\n1. third\n```rust\nlet x = Vec::<u8>::new();\n```\n";
    let blocks = parse_chat_markdown_blocks(md);
    assert_eq!(
        blocks,
        vec![
            ChatMarkdownBlock::Heading {
                level: 1,
                text: "Summary".to_owned(),
            },
            ChatMarkdownBlock::Paragraph("Intro line".to_owned()),
            ChatMarkdownBlock::BulletList(vec![
                "first".to_owned(),
                "second".to_owned(),
                "third".to_owned(),
            ]),
            ChatMarkdownBlock::CodeBlock {
                lang: Some("rust".to_owned()),
                code: "let x = Vec::<u8>::new();".to_owned(),
            },
        ]
    );
}

#[test]
fn revert_summary_lists_restored_and_excluded_files() {
    let resp = ChatRevertResp {
        session_id: "s-1".to_owned(),
        phase: "undo".to_owned(),
        status: "applied".to_owned(),
        affected_turns: 1,
        restored_files: vec!["src/main.rs".to_owned()],
        excluded_files: vec!["big.bin".to_owned()],
    };
    let text = format_desktop_revert_summary(&resp);
    assert!(text.contains("restored=[src/main.rs]"));
    assert!(text.contains("excluded(>2MiB)=[big.bin]"));
}

#[cfg(not(feature = "gpui-native"))]
#[test]
fn non_gpui_native_interactive_launch_exits_nonzero_with_clear_error() {
    let bin = env!("CARGO_BIN_EXE_srx-ui");
    let out = std::process::Command::new(bin)
        .output()
        .unwrap_or_else(|e| panic!("run srx-ui: {e}"));
    assert!(
        !out.status.success(),
        "bare srx-ui must fail without gpui-native"
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("--features gpui-native"),
        "unexpected stderr: {stderr}"
    );

    let help = std::process::Command::new(bin)
        .arg("--help")
        .output()
        .unwrap_or_else(|e| panic!("run srx-ui --help: {e}"));
    assert!(help.status.success());
}
