//! Integration tests for `srx-agent` incremental SSE parsing, confined commands, and worker loop.

use srx_agent::proxy_transport::{
    StreamDelta, StreamProtocol, StreamingBackendConfig, stream_chat_turn,
};
use srx_agent::worker_loop::run_worker_session;
use srx_agent::{BuiltinWorkspaceTools, CancelToken, execute_confined_command_streaming};
use srx_policy::{EgressTier, SandboxTier};
use srx_proto::{
    CMD_CHAT_WORKER_APPROVAL_DECISION, CMD_CHAT_WORKER_EVENT, CMD_CHAT_WORKER_REGISTER,
    CMD_CHAT_WORKER_TURN_START, CapFlags, ChatErrorCode, ChatStreamEventKind,
    ChatWorkerApprovalDecisionReq, ChatWorkerEventReq, ChatWorkerEventResp,
    ChatWorkerPendingToolResume, ChatWorkerRegisterReq, ChatWorkerRegisterResp,
    ChatWorkerTurnStartReq, ClientHello, EXT_TAG_REQ_ID, ExtTlvEntry, FRAME_HEADER_LEN, FrameFlags,
    MAX_FRAME_BYTES, ProtoVersion, Ready, RpcEnvelope, ServerHandshakeReply, ServerHello,
    StreamSeqTracker, decode_worker_frame, decode_worker_frame_header, encode_ext_tlv,
    encode_worker_frame,
};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, UnixListener, UnixStream};

static SEQ: AtomicU64 = AtomicU64::new(1);

fn temp_dir(label: &str) -> PathBuf {
    let n = SEQ.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("srx-agent-ws-{label}-{}-{n}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let res = std::fs::create_dir_all(&dir);
    assert!(res.is_ok(), "create temp dir failed: {res:?}");
    dir
}

async fn spawn_sse_server(chunks: Vec<&'static str>) -> (u16, tokio::task::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").await;
    let Ok(listener) = listener else {
        panic!("bind loopback failed");
    };
    let port = listener.local_addr().map(|a| a.port()).unwrap_or(0);
    let handle = tokio::spawn(async move {
        if let Ok((mut sock, _)) = listener.accept().await {
            let mut req_buf = [0u8; 4096];
            let _ = sock.read(&mut req_buf).await;
            let header =
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n";
            let _ = sock.write_all(header.as_bytes()).await;
            for ch in chunks {
                let _ = sock.write_all(ch.as_bytes()).await;
                let _ = sock.flush().await;
            }
        }
    });
    (port, handle)
}

async fn write_hs<W: AsyncWriteExt + Unpin, T: serde::Serialize>(w: &mut W, msg: &T) {
    let bytes = srx_proto::encode_handshake_msg(msg)
        .unwrap_or_else(|e| panic!("encode handshake failed: {e}"));
    let res = w.write_all(&bytes).await;
    assert!(res.is_ok());
    let res3 = w.flush().await;
    assert!(res3.is_ok());
}

async fn read_hs<R: AsyncReadExt + Unpin, T: serde::de::DeserializeOwned>(r: &mut R) -> T {
    let mut len_buf = [0u8; 4];
    let res = r.read_exact(&mut len_buf).await;
    assert!(res.is_ok());
    let len = u32::from_le_bytes(len_buf) as usize;
    let mut frame = vec![0u8; 4 + len];
    frame[..4].copy_from_slice(&len_buf);
    let res2 = r.read_exact(&mut frame[4..]).await;
    assert!(res2.is_ok());
    match srx_proto::decode_handshake_msg(&frame) {
        Ok(v) => v,
        Err(e) => panic!("decode handshake failed: {e}"),
    }
}

fn extract_req_id(ext: &[u8]) -> Option<u64> {
    let entries = srx_proto::decode_ext_tlv(ext, &[EXT_TAG_REQ_ID]).ok()?;
    for entry in entries {
        if entry.tag == EXT_TAG_REQ_ID && entry.value.len() == 8 {
            let arr: [u8; 8] = entry.value.try_into().ok()?;
            return Some(u64::from_le_bytes(arr));
        }
    }
    None
}

async fn read_frame(
    stream: &mut UnixStream,
    seq: &mut StreamSeqTracker,
) -> Option<(FrameFlags, RpcEnvelope)> {
    let mut hdr_buf = [0u8; FRAME_HEADER_LEN];
    stream.read_exact(&mut hdr_buf).await.ok()?;
    let hdr = decode_worker_frame_header(&hdr_buf).ok()?;
    let total = FRAME_HEADER_LEN.checked_add(hdr.payload_len as usize)?;
    if total > MAX_FRAME_BYTES {
        return None;
    }
    let mut frame = vec![0u8; total];
    frame[..FRAME_HEADER_LEN].copy_from_slice(&hdr_buf);
    stream
        .read_exact(&mut frame[FRAME_HEADER_LEN..])
        .await
        .ok()?;
    let (fhdr, env) = decode_worker_frame(&frame, seq).ok()?;
    Some((fhdr.flags, env))
}

async fn send_frame<T: serde::Serialize>(
    stream: &mut UnixStream,
    seq: &mut u64,
    flags: FrameFlags,
    kind: u16,
    req_id: Option<u64>,
    val: &T,
) {
    let body_bytes = serde_json::to_vec(val).unwrap_or_default();
    let ext_bytes = match req_id {
        Some(id) => encode_ext_tlv(&[ExtTlvEntry {
            tag: EXT_TAG_REQ_ID,
            flags: 0,
            value: id.to_le_bytes().to_vec(),
        }])
        .unwrap_or_default(),
        None => Vec::new(),
    };
    let env = RpcEnvelope {
        proto_version: ProtoVersion::CURRENT,
        kind,
        body_bytes,
        ext_bytes,
    };
    let frame = encode_worker_frame(flags, *seq, &env);
    let Ok(frame) = frame else {
        panic!("encode worker frame failed");
    };
    *seq = seq.saturating_add(1);
    assert!(stream.write_all(&frame).await.is_ok());
    assert!(stream.flush().await.is_ok());
}

#[tokio::test]
async fn openai_sse_scrubs_split_secret_and_blocks_non_loopback() {
    let (port, srv) = spawn_sse_server(vec![
        "data: {\"choices\":[{\"delta\":{\"content\":\"hello sk\"}}]}\n\n",
        "data: {\"choices\":[{\"delta\":{\"content\":\"-proj-999999999999 done\"}}]}\n\n",
        "data: [DONE]\n\n",
    ])
    .await;

    let cfg = StreamingBackendConfig {
        host: "127.0.0.1".to_owned(),
        port,
        path: "/v1/chat/completions".to_owned(),
        protocol: StreamProtocol::OpenAi,
        model_id: "test-model".to_owned(),
        provider_header: None,
        credential_slot: None,
        receipt_header: None,
    };
    let mut deltas = Vec::new();
    let res = stream_chat_turn(
        &cfg,
        b"{}",
        Duration::from_secs(5),
        Duration::from_secs(10),
        |d| {
            if let StreamDelta::Text(t) = d {
                deltas.push(t);
            }
        },
    )
    .await;
    let _ = srv.await;
    let Ok(res) = res else {
        panic!("expected ok SSE parse, got {res:?}");
    };
    assert!(res.assistant_text.contains("[REDACTED:SRX]"));
    assert!(!res.assistant_text.contains("999999999999"));
    assert!(res.redactions >= 1);

    let mut bad_cfg = cfg;
    bad_cfg.host = "example.com".to_owned();
    let err = stream_chat_turn(
        &bad_cfg,
        b"{}",
        Duration::from_secs(2),
        Duration::from_secs(5),
        |_| {},
    )
    .await;
    assert_eq!(
        err.err().map(|e| e.code),
        Some(ChatErrorCode::EgressBlocked)
    );
}

#[tokio::test]
async fn anthropic_sse_parses_thinking_text_and_tool_use() {
    let (port, srv) = spawn_sse_server(vec![
        "event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"thinking_delta\",\"thinking\":\"plan\"}}\n\n",
        "event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"ok\"}}\n\n",
        "event: content_block_start\ndata: {\"type\":\"content_block_start\",\"index\":1,\"content_block\":{\"type\":\"tool_use\",\"id\":\"tu_1\",\"name\":\"read_file\"}}\n\n",
        "event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":1,\"delta\":{\"type\":\"input_json_delta\",\"partial_json\":\"{\\\"path\\\":\\\"a.txt\\\"}\"}}\n\n",
        "event: message_stop\ndata: {\"type\":\"message_stop\"}\n\n",
    ])
    .await;

    let cfg = StreamingBackendConfig {
        host: "127.0.0.1".to_owned(),
        port,
        path: "/v1/messages".to_owned(),
        protocol: StreamProtocol::Anthropic,
        model_id: "claude-test".to_owned(),
        provider_header: None,
        credential_slot: None,
        receipt_header: None,
    };
    let res = stream_chat_turn(
        &cfg,
        b"{}",
        Duration::from_secs(5),
        Duration::from_secs(10),
        |_| {},
    )
    .await;
    let _ = srv.await;
    let Ok(res) = res else {
        panic!("expected ok anthropic parse, got {res:?}");
    };
    assert_eq!(res.reasoning_text, "plan");
    assert_eq!(res.assistant_text, "ok");
    assert_eq!(res.tool_calls.len(), 1);
    assert_eq!(res.tool_calls[0].id, "tu_1");
    assert_eq!(res.tool_calls[0].name, "read_file");
    assert_eq!(res.tool_calls[0].arguments["path"], "a.txt");
}

#[test]
fn confined_command_scrubs_env_sets_offline_and_cancels() {
    let dir = temp_dir("cmd");
    let cancel = CancelToken::new();
    let args = vec![
        "-c".to_owned(),
        "printf 'OFFLINE=%s SECRET=%s\\n' \"$CARGO_NET_OFFLINE\" \"${OPENAI_API_KEY:-unset}\""
            .to_owned(),
    ];
    let mut streamed = String::new();
    let out = execute_confined_command_streaming(
        "/bin/sh",
        &args,
        &dir,
        SandboxTier::Tier2OsSandbox,
        EgressTier::AirgapLocal,
        64 * 1024,
        Duration::from_secs(10),
        &cancel,
        |_s, chunk| streamed.push_str(chunk),
    );
    let Ok((ok, text)) = out else {
        panic!("confined command failed: {out:?}");
    };
    assert!(ok, "output: {text}");
    assert!(
        text.contains("OFFLINE=true"),
        "missing OFFLINE=true: {text}"
    );
    assert!(text.contains("SECRET=unset"), "secret leaked: {text}");
    assert!(streamed.contains("OFFLINE=true"));

    let cancel_now = CancelToken::new();
    cancel_now.cancel();
    let cancelled = execute_confined_command_streaming(
        "/bin/sh",
        &["-c".to_owned(), "sleep 30".to_owned()],
        &dir,
        SandboxTier::Tier2OsSandbox,
        EgressTier::AirgapLocal,
        64 * 1024,
        Duration::from_secs(10),
        &cancel_now,
        |_, _| {},
    );
    assert!(cancelled.is_err() || matches!(cancelled, Ok((false, _))));

    let tools_res = BuiltinWorkspaceTools::new(&dir);
    let Ok(mut tools) = tools_res else {
        panic!("workspace tools init failed");
    };
    let (ok_trav, msg) = tools.execute(
        1,
        "read_file",
        &serde_json::json!({ "path": "../outside.txt" }),
    );
    assert!(!ok_trav, "traversal must fail: {msg}");

    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn worker_loop_runs_tool_approval_and_detects_preimage_drift() {
    let dir = temp_dir("worker");
    let sock_path = dir.join("worker.sock");
    let worktree = dir.join("wt");
    assert!(std::fs::create_dir_all(&worktree).is_ok());
    assert!(std::fs::write(worktree.join("hello.txt"), "initial").is_ok());

    let listener = UnixListener::bind(&sock_path);
    let Ok(listener) = listener else {
        panic!("bind worker sock failed");
    };

    // Fake OpenAI SSE server: round 1 calls write_file; round 2 finishes with text.
    let llm_listener = TcpListener::bind("127.0.0.1:0").await;
    let Ok(llm_listener) = llm_listener else {
        panic!("bind llm failed");
    };
    let llm_port = llm_listener.local_addr().map(|a| a.port()).unwrap_or(0);
    let llm_srv = tokio::spawn(async move {
        for round in 0..2 {
            let Ok((mut s, _)) = llm_listener.accept().await else {
                break;
            };
            let mut buf = [0u8; 8192];
            let _ = s.read(&mut buf).await;
            let body = if round == 0 {
                "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"tc1\",\"function\":{\"name\":\"write_file\",\"arguments\":\"{\\\"path\\\":\\\"hello.txt\\\",\\\"content\\\":\\\"updated\\\"}\"}}]}}]}\n\ndata: [DONE]\n\n"
            } else {
                "data: {\"choices\":[{\"delta\":{\"content\":\"all done\"}}]}\n\ndata: [DONE]\n\n"
            };
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n{body}"
            );
            let _ = s.write_all(resp.as_bytes()).await;
        }
    });

    let wt_for_worker = worktree.clone();
    let sock_for_worker = sock_path.clone();
    let worker_task = tokio::spawn(async move {
        run_worker_session(&sock_for_worker, &wt_for_worker, 1, Duration::from_secs(30)).await
    });

    let Ok((mut conn, _)) = listener.accept().await else {
        panic!("accept worker failed");
    };
    let hello: ClientHello = read_hs(&mut conn).await;
    assert_eq!(
        hello.client_caps & CapFlags::CHAT_STREAM_V1.bits(),
        CapFlags::CHAT_STREAM_V1.bits()
    );
    write_hs(
        &mut conn,
        &ServerHandshakeReply::Ok(ServerHello {
            negotiated: ProtoVersion::CURRENT,
            daemon_nonce: [7u8; 32],
            requires_reconnect_mac: false,
            session_caps: CapFlags::CHAT_STREAM_V1.bits(),
        }),
    )
    .await;
    let _ready: Ready = read_hs(&mut conn).await;

    let mut recv_seq = StreamSeqTracker::new();
    let mut send_seq = 0u64;

    let Some((_fl, reg_env)) = read_frame(&mut conn, &mut recv_seq).await else {
        panic!("missing register frame");
    };
    assert_eq!(reg_env.kind, CMD_CHAT_WORKER_REGISTER);
    let reg_req: ChatWorkerRegisterReq =
        serde_json::from_slice(&reg_env.body_bytes).unwrap_or_else(|e| panic!("bad reg req: {e}"));
    assert_eq!(reg_req.worker_epoch, 1);
    send_frame(
        &mut conn,
        &mut send_seq,
        FrameFlags::RESPONSE,
        CMD_CHAT_WORKER_REGISTER,
        extract_req_id(&reg_env.ext_bytes),
        &ChatWorkerRegisterResp {
            accepted: true,
            daemon_pid: std::process::id(),
        },
    )
    .await;

    // Start normal turn -> expects ApprovalRequired -> approve -> TurnCompleted.
    let turn_req = ChatWorkerTurnStartReq {
        session_id: "00000000-0000-7000-8000-000000000001".to_owned(),
        turn_id: "turn-1".to_owned(),
        turn_index: 1,
        worker_epoch: 1,
        worktree_root: worktree.to_string_lossy().into_owned(),
        prompt: "update hello.txt".to_owned(),
        history_nodes: Vec::new(),
        backend_id: Some(format!("local:127.0.0.1:{llm_port}")),
        model_id: Some("mock".to_owned()),
        agent_mode: "Build".to_owned(),
        egress_tier: "AirgapLocal".to_owned(),
        taint_lane: false,
        proxy_loopback_port: None,
        resume_pending_tool: None,
    };
    send_frame(
        &mut conn,
        &mut send_seq,
        FrameFlags::empty(),
        CMD_CHAT_WORKER_TURN_START,
        Some(10),
        &turn_req,
    )
    .await;

    let mut saw_completed = false;
    let mut saw_approval = false;
    for _ in 0..40 {
        let Some((flags, env)) = read_frame(&mut conn, &mut recv_seq).await else {
            break;
        };
        if flags.contains(FrameFlags::RESPONSE) {
            continue;
        }
        if env.kind == CMD_CHAT_WORKER_EVENT {
            let ev_req: ChatWorkerEventReq =
                serde_json::from_slice(&env.body_bytes).unwrap_or_else(|e| panic!("bad ev: {e}"));
            send_frame(
                &mut conn,
                &mut send_seq,
                FrameFlags::RESPONSE,
                CMD_CHAT_WORKER_EVENT,
                extract_req_id(&env.ext_bytes),
                &ChatWorkerEventResp { ack: true },
            )
            .await;
            match ev_req.event {
                ChatStreamEventKind::ApprovalRequired {
                    approval_id,
                    tool_call_id,
                    payload_blake3,
                    ..
                } => {
                    saw_approval = true;
                    send_frame(
                        &mut conn,
                        &mut send_seq,
                        FrameFlags::empty(),
                        CMD_CHAT_WORKER_APPROVAL_DECISION,
                        Some(20),
                        &ChatWorkerApprovalDecisionReq {
                            session_id: turn_req.session_id.clone(),
                            turn_id: turn_req.turn_id.clone(),
                            approval_id,
                            tool_call_id,
                            allow: true,
                            allow_session: false,
                            payload_blake3,
                        },
                    )
                    .await;
                }
                ChatStreamEventKind::TurnCompleted { .. } => {
                    saw_completed = true;
                    break;
                }
                _ => {}
            }
        }
    }
    assert!(saw_approval, "expected ApprovalRequired event");
    assert!(saw_completed, "expected TurnCompleted event");
    assert_eq!(
        std::fs::read_to_string(worktree.join("hello.txt")).unwrap_or_default(),
        "updated"
    );

    // Resume turn with wrong pre-image digest -> expects ToolPreimageDrift failure.
    let drift_req = ChatWorkerTurnStartReq {
        session_id: turn_req.session_id.clone(),
        turn_id: "turn-2".to_owned(),
        turn_index: 2,
        worker_epoch: 1,
        worktree_root: worktree.to_string_lossy().into_owned(),
        prompt: "resume".to_owned(),
        history_nodes: Vec::new(),
        backend_id: Some(format!("local:127.0.0.1:{llm_port}")),
        model_id: Some("mock".to_owned()),
        agent_mode: "Build".to_owned(),
        egress_tier: "AirgapLocal".to_owned(),
        taint_lane: false,
        proxy_loopback_port: None,
        resume_pending_tool: Some(ChatWorkerPendingToolResume {
            approval_id: "appr-2".to_owned(),
            tool_call_id: "tc2".to_owned(),
            pending_tool_batch_json: serde_json::json!([
                {"id": "tc2", "name": "write_file", "arguments": {"path": "hello.txt", "content": "drift"}}
            ])
            .to_string(),
            pending_tool_index: 0,
            payload_blake3: "deadbeef".to_owned(),
            allow: true,
            allow_session: false,
        }),
    };
    send_frame(
        &mut conn,
        &mut send_seq,
        FrameFlags::empty(),
        CMD_CHAT_WORKER_TURN_START,
        Some(30),
        &drift_req,
    )
    .await;

    let mut saw_drift = false;
    for _ in 0..20 {
        let Some((flags, env)) = read_frame(&mut conn, &mut recv_seq).await else {
            break;
        };
        if flags.contains(FrameFlags::RESPONSE) {
            continue;
        }
        if env.kind == CMD_CHAT_WORKER_EVENT {
            let ev_req: ChatWorkerEventReq =
                serde_json::from_slice(&env.body_bytes).unwrap_or_else(|e| panic!("bad ev: {e}"));
            send_frame(
                &mut conn,
                &mut send_seq,
                FrameFlags::RESPONSE,
                CMD_CHAT_WORKER_EVENT,
                extract_req_id(&env.ext_bytes),
                &ChatWorkerEventResp { ack: true },
            )
            .await;
            if let ChatStreamEventKind::TurnFailed { code, .. } = ev_req.event {
                saw_drift = code == ChatErrorCode::ToolPreimageDrift;
                break;
            }
        }
    }
    assert!(saw_drift, "expected ToolPreimageDrift failure");

    drop(conn);
    let _ = worker_task.await;
    let _ = llm_srv.await;
    let _ = std::fs::remove_dir_all(&dir);
}
