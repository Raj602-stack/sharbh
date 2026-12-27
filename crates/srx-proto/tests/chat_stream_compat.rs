use srx_proto::{
    ApprovalDecideReq, CMD_CHAT_BACKEND_LIST, CMD_CHAT_WORKER_APPROVAL_DECISION,
    CMD_CHAT_WORKER_CANCEL, CMD_CHAT_WORKER_CHECKPOINT, CMD_CHAT_WORKER_EVENT,
    CMD_CHAT_WORKER_MINT_RECEIPT, CMD_CHAT_WORKER_REGISTER, CMD_CHAT_WORKER_REVERT,
    CMD_CHAT_WORKER_TURN_START, CapFlags, ChatErrorCode, ChatNodeRecord, ChatPromptReq,
    ChatPromptResp, ChatRevertResp, ChatSessionCreateReq, ChatSessionDetailResp,
    ChatStreamEventKind, EventsSubscribeReq, MAX_CHAT_PROMPT_INLINE_BYTES,
    TOOL_OUTPUT_CAS_SPILL_BYTES, WORKER_ID_CHAT_AGENT_BYTES, WORKER_ID_PROXY_BYTES,
    canonical_proxy_destination_scope, normalize_agent_mode_alias, rpc_kind,
};

#[test]
fn chat_stream_constants_are_collision_free() {
    assert_eq!(CapFlags::CHAT_STREAM_V1.bits(), 1 << 41);
    assert!(CapFlags::CHAT_STREAM_V1.bits() > CapFlags::ROAM_PARITY_V1.bits());
    assert_eq!(CMD_CHAT_BACKEND_LIST, 0x0099);
    assert_eq!(rpc_kind::CMD_CHAT_BACKEND_LIST, CMD_CHAT_BACKEND_LIST);
    assert_eq!(TOOL_OUTPUT_CAS_SPILL_BYTES, 4_096);
    assert_eq!(MAX_CHAT_PROMPT_INLINE_BYTES, 48 * 1024);

    let worker_ops = [
        CMD_CHAT_WORKER_REGISTER,
        CMD_CHAT_WORKER_TURN_START,
        CMD_CHAT_WORKER_CANCEL,
        CMD_CHAT_WORKER_EVENT,
        CMD_CHAT_WORKER_APPROVAL_DECISION,
        CMD_CHAT_WORKER_CHECKPOINT,
        CMD_CHAT_WORKER_REVERT,
        CMD_CHAT_WORKER_MINT_RECEIPT,
    ];
    for (idx, op) in worker_ops.iter().enumerate() {
        assert_eq!(*op, 0x0380 + idx as u16);
    }
    assert_ne!(WORKER_ID_CHAT_AGENT_BYTES, WORKER_ID_PROXY_BYTES);
    assert_eq!(WORKER_ID_CHAT_AGENT_BYTES[15], 0x09);
    assert_eq!(WORKER_ID_PROXY_BYTES[15], 0x0A);
}

#[test]
fn legacy_pre_chat_stream_json_deserializes_with_defaults() {
    let approval: ApprovalDecideReq =
        serde_json::from_str(r#"{"approval_id":"a1","allow":true,"actor":"human","note":null}"#)
            .unwrap_or_else(|e| panic!("approval decode: {e}"));
    assert_eq!(approval.allow_session, None);
    assert_eq!(approval.payload_blake3, None);

    let create: ChatSessionCreateReq =
        serde_json::from_str(r#"{"repo_id":"r1","title":"t","agent_mode":"Build"}"#)
            .unwrap_or_else(|e| panic!("create decode: {e}"));
    assert_eq!(create.worktree_root, None);

    let prompt: ChatPromptReq = serde_json::from_str(r#"{"session_id":"s1","prompt":"hi"}"#)
        .unwrap_or_else(|e| panic!("prompt decode: {e}"));
    assert_eq!(prompt.backend_id, None);

    let prompt_resp: ChatPromptResp = serde_json::from_str(
        r#"{"session_id":"s1","delivery":"steer","btw":false,"assistant_text":"","model_id":"local","tainted":false}"#,
    )
    .unwrap_or_else(|e| panic!("prompt_resp decode: {e}"));
    assert_eq!(prompt_resp.turn_id, None);
    assert_eq!(prompt_resp.status, None);

    let detail: ChatSessionDetailResp = serde_json::from_str(
        r#"{"session":{"session_id":"s1","parent_session_id":null,"repo_id":"r1","title":"t","agent_mode":"Build","autonomy_mode":"Supervised","sandbox_tier":"Tier0","egress_tier":"AirgapLocal","tainted":false,"archived":false,"created_ns":1,"updated_ns":1},"nodes":[],"inbox":[]}"#,
    )
    .unwrap_or_else(|e| panic!("detail decode: {e}"));
    assert!(!detail.has_more);
    assert_eq!(detail.next_before_turn, None);
    assert_eq!(detail.active_turn, None);

    let revert: ChatRevertResp = serde_json::from_str(
        r#"{"session_id":"s1","phase":"undo","status":"ok","affected_turns":1}"#,
    )
    .unwrap_or_else(|e| panic!("revert decode: {e}"));
    assert!(revert.restored_files.is_empty());
    assert!(revert.excluded_files.is_empty());

    let sub: EventsSubscribeReq = serde_json::from_str(r#"{"last_seq":0,"topics":["chat"]}"#)
        .unwrap_or_else(|e| panic!("sub decode: {e}"));
    assert_eq!(sub.session_id, None);

    let node: ChatNodeRecord = serde_json::from_str(
        r#"{"node_id":"n1","session_id":"s1","turn_index":0,"role":"user","content":"hi","trust_rank":1,"tainted":false,"payload_cas_hex":"abc","created_ns":1}"#,
    )
    .unwrap_or_else(|e| panic!("node decode: {e}"));
    assert_eq!(node.turn_id, None);
    assert!(node.tool_calls.is_empty());
    assert!(!node.cas_truncated);
}

#[test]
fn chat_error_codes_and_stream_events_round_trip() {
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
    assert_eq!(codes.len(), 20);
    for code in codes {
        let json = serde_json::to_string(&code).unwrap_or_else(|e| panic!("encode code: {e}"));
        let decoded: ChatErrorCode =
            serde_json::from_str(&json).unwrap_or_else(|e| panic!("decode code: {e}"));
        assert_eq!(decoded, code);
    }

    let events = [
        ChatStreamEventKind::TurnStarted {
            turn_id: "t1".into(),
            session_id: "s1".into(),
            turn_index: 0,
            model_id: "local".into(),
        },
        ChatStreamEventKind::TextDelta {
            turn_id: "t1".into(),
            delta: "hi".into(),
        },
        ChatStreamEventKind::ReasoningDelta {
            turn_id: "t1".into(),
            delta: "think".into(),
        },
        ChatStreamEventKind::ToolCallStart {
            turn_id: "t1".into(),
            tool_call_id: "c1".into(),
            tool_name: "read_file".into(),
            args_summary: "Cargo.toml".into(),
        },
        ChatStreamEventKind::ToolCallOutput {
            turn_id: "t1".into(),
            tool_call_id: "c1".into(),
            stream: "stdout".into(),
            chunk: "ok".into(),
            cas_digest_hex: None,
            truncated: false,
        },
        ChatStreamEventKind::ToolCallDone {
            turn_id: "t1".into(),
            tool_call_id: "c1".into(),
            ok: true,
            summary: "done".into(),
            cas_digest_hex: Some("deadbeef".into()),
        },
        ChatStreamEventKind::ApprovalRequired {
            approval_id: "ap1".into(),
            turn_id: "t1".into(),
            tool_call_id: "c1".into(),
            tool_name: "edit_file".into(),
            summary: "edit".into(),
            payload_blake3: "aa".into(),
            action_risk: "Tier3".into(),
        },
        ChatStreamEventKind::ApprovalResolved {
            approval_id: "ap1".into(),
            turn_id: "t1".into(),
            allow: true,
        },
        ChatStreamEventKind::TurnCompleted {
            turn_id: "t1".into(),
            session_id: "s1".into(),
            turn_index: 0,
            model_id: "local".into(),
        },
        ChatStreamEventKind::TurnFailed {
            turn_id: "t1".into(),
            code: ChatErrorCode::WorkerCrashed,
            detail: "sigkill".into(),
        },
        ChatStreamEventKind::TurnCancelled {
            turn_id: "t1".into(),
            reason: "user".into(),
        },
        ChatStreamEventKind::SnapshotReset {
            reason: "lagged".into(),
            current_seq: 42,
        },
    ];
    assert_eq!(events.len(), 12);
    for ev in events {
        let json = serde_json::to_string(&ev).unwrap_or_else(|e| panic!("encode ev: {e}"));
        let decoded: ChatStreamEventKind =
            serde_json::from_str(&json).unwrap_or_else(|e| panic!("decode ev: {e}"));
        assert_eq!(decoded, ev);
    }
}

#[test]
fn alias_and_proxy_scope_helpers_match_spec() {
    assert_eq!(normalize_agent_mode_alias("Agent"), "Build");
    assert_eq!(normalize_agent_mode_alias("build"), "Build");
    assert_eq!(normalize_agent_mode_alias("Plan"), "Plan");
    assert_eq!(normalize_agent_mode_alias("Fast"), "General");
    assert_eq!(normalize_agent_mode_alias("general"), "General");
    assert_eq!(normalize_agent_mode_alias("Explore"), "Explore");
    assert_eq!(normalize_agent_mode_alias("unknown"), "Build");

    assert_eq!(
        canonical_proxy_destination_scope("anthropic", "api.anthropic.com", "default", "t1"),
        "proxy:anthropic:api.anthropic.com:default:t1"
    );
}
