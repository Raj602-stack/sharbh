//! Wave 1A integration tests for `srxd` chat spine (`CHAT_STREAM_V1`, `0x0099`, `0x0380..=0x0387`).

use srx_policy::verify_declassification_receipt;
use srx_proto::{
    ActionRisk, CMD_APPROVAL_LIST, CMD_CHAT_BACKEND_LIST, CMD_CHAT_WORKER_EVENT, CMD_PING,
    CapFlags, ChatBackendListReq, ChatStreamEventKind, ChatWorkerEventReq,
    ChatWorkerMintReceiptReq, ClientHello, ContentDigest, EXT_TAG_REQ_ID, EXT_TAG_TRACE_CTX,
    ExtTlvEntry, FrameFlags, HandshakeAuth, MAX_FRAME_BYTES, ProtoVersion, Ready, RpcEnvelope,
    SocketPlane, StreamSeqTracker, decode_ext_tlv, decode_frame, encode_ext_tlv, encode_frame,
};
use srx_store::{ChatTurnState, KernelStore};
use srx_sys::{OsClock, SystemClock};
use srxd::chat::dispatch::{MAX_CHAT_CAS_TEE_BYTES, MAX_INLINE_OUTPUT_PREVIEW_BYTES};
use srxd::chat::list_chat_backends;
use srxd::server::serve_daemon;
use srxd::{DaemonConfig, DaemonError, DaemonRuntime};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::UnixStream;
use tokio::sync::Notify;

static SEQ: AtomicU64 = AtomicU64::new(1);

fn temp_dir(label: &str) -> PathBuf {
    let n = SEQ.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("srxd-chat-{label}-{}-{n}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    assert!(std::fs::create_dir_all(&dir).is_ok());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700));
    }
    dir
}

async fn write_len_frame(w: &mut UnixStream, frame: &[u8]) {
    let len = (frame.len() as u32).to_le_bytes();
    assert!(w.write_all(&len).await.is_ok());
    assert!(w.write_all(frame).await.is_ok());
    assert!(w.flush().await.is_ok());
}

async fn read_len_frame(r: &mut UnixStream) -> Vec<u8> {
    let mut len_buf = [0u8; 4];
    assert!(r.read_exact(&mut len_buf).await.is_ok());
    let len = u32::from_le_bytes(len_buf) as usize;
    assert!(len <= MAX_FRAME_BYTES);
    let mut buf = vec![0u8; len];
    assert!(r.read_exact(&mut buf).await.is_ok());
    buf
}

async fn connect_client(sock: &std::path::Path) -> (UnixStream, ProtoVersion, StreamSeqTracker) {
    let mut conn = UnixStream::connect(sock)
        .await
        .unwrap_or_else(|e| panic!("connect client.sock: {e}"));
    let hello = ClientHello {
        min_ver: ProtoVersion::CURRENT,
        max_ver: ProtoVersion::CURRENT,
        plane: SocketPlane::Client,
        client_nonce: [1u8; 32],
        client_caps: CapFlags::CHAT_STREAM_V1.bits(),
        auth: HandshakeAuth::OsPeerCredOnly,
    };
    let hello_env = RpcEnvelope {
        proto_version: ProtoVersion::CURRENT,
        kind: srx_proto::KIND_CLIENT_HELLO,
        body_bytes: postcard::to_allocvec(&hello).unwrap_or_default(),
        ext_bytes: Vec::new(),
    };
    let hello_frame = encode_frame(
        SocketPlane::Client,
        FrameFlags::empty(),
        0,
        &hello_env,
        true,
    )
    .unwrap_or_else(|e| panic!("encode hello: {e}"));
    write_len_frame(&mut conn, &hello_frame).await;

    let mut recv_seq = StreamSeqTracker::new();
    let sh_raw = read_len_frame(&mut conn).await;
    let (_hdr, sh_env) =
        decode_frame(&sh_raw, true, &mut recv_seq).unwrap_or_else(|e| panic!("decode sh: {e}"));
    assert_eq!(sh_env.kind, srx_proto::KIND_SERVER_HELLO);
    let sh: srx_proto::ServerHello =
        postcard::from_bytes(&sh_env.body_bytes).unwrap_or_else(|e| panic!("bad sh: {e}"));
    assert_ne!(sh.session_caps & CapFlags::CHAT_STREAM_V1.bits(), 0);

    let ready = Ready {
        negotiated: sh.negotiated,
        reconnect_mac: None,
    };
    let ready_env = RpcEnvelope {
        proto_version: sh.negotiated,
        kind: srx_proto::KIND_READY,
        body_bytes: postcard::to_allocvec(&ready).unwrap_or_default(),
        ext_bytes: Vec::new(),
    };
    let ready_frame = encode_frame(
        SocketPlane::Client,
        FrameFlags::empty(),
        1,
        &ready_env,
        true,
    )
    .unwrap_or_else(|e| panic!("encode ready: {e}"));
    write_len_frame(&mut conn, &ready_frame).await;
    (conn, sh.negotiated, recv_seq)
}

async fn roundtrip(
    conn: &mut UnixStream,
    ver: ProtoVersion,
    recv_seq: &mut StreamSeqTracker,
    send_seq: u64,
    kind: u16,
    body: &[u8],
    ext: Vec<u8>,
) -> RpcEnvelope {
    let frame = encode_frame(
        SocketPlane::Client,
        FrameFlags::empty(),
        send_seq,
        &RpcEnvelope {
            proto_version: ver,
            kind,
            body_bytes: body.to_vec(),
            ext_bytes: ext,
        },
        false,
    )
    .unwrap_or_else(|e| panic!("encode {kind:#x}: {e}"));
    write_len_frame(conn, &frame).await;
    let resp_buf = read_len_frame(conn).await;
    let (_hdr, env) = decode_frame(&resp_buf, false, recv_seq)
        .unwrap_or_else(|e| panic!("decode resp {kind:#x}: {e}"));
    env
}

#[test]
fn chat_events_bus_delivers_control_and_flags_snapshot_reset_on_lag() {
    let bus = srxd::chat::ChatEventBus::new();
    let mut sub = bus.subscribe(0, vec!["chat.stream".to_owned()], None);

    bus.publish_chat_event(&ChatStreamEventKind::ApprovalRequired {
        approval_id: "a1".to_owned(),
        turn_id: "t1".to_owned(),
        tool_call_id: "tc1".to_owned(),
        tool_name: "write_file".to_owned(),
        summary: "write".to_owned(),
        payload_blake3: "00".repeat(32),
        action_risk: "Tier3".to_owned(),
    });
    for i in 0..320 {
        bus.publish_chat_event(&ChatStreamEventKind::TextDelta {
            turn_id: "t1".to_owned(),
            delta: format!("d{i}"),
        });
    }
    bus.publish_chat_event(&ChatStreamEventKind::TurnCompleted {
        turn_id: "t1".to_owned(),
        session_id: "s1".to_owned(),
        turn_index: 1,
        model_id: "m".to_owned(),
    });

    let first = sub.control_rx.try_recv();
    let second = sub.control_rx.try_recv();
    assert!(
        first.is_ok_and(|f| f.payload_json.contains("approval_required")),
        "missing ApprovalRequired"
    );
    assert!(
        second.is_ok_and(|f| f.payload_json.contains("turn_completed")),
        "missing TurnCompleted"
    );
    assert!(matches!(
        sub.delta_rx.try_recv(),
        Err(tokio::sync::broadcast::error::TryRecvError::Lagged(_))
    ));
}

#[test]
fn tool_output_cas_tee_caps_blob_sets_0600_and_truncates_preview() {
    let dir = temp_dir("cas");
    let ws = dir.join("ws");
    let st = dir.join("state");
    assert!(std::fs::create_dir_all(&ws).is_ok());
    let rt = match DaemonRuntime::open(DaemonConfig::zero_config(st.clone(), ws)) {
        Ok(r) => r,
        Err(e) => panic!("open runtime failed: {e}"),
    };
    let sid = uuid::Uuid::now_v7().to_string();
    let tid = uuid::Uuid::now_v7().to_string();
    let mut sub = rt
        .chat
        .events
        .subscribe(0, vec!["chat.stream".to_owned()], None);

    let big = "x".repeat(MAX_CHAT_CAS_TEE_BYTES + 1024);
    let ev_req = ChatWorkerEventReq {
        session_id: sid,
        turn_id: tid,
        worker_epoch: 1,
        event: ChatStreamEventKind::ToolCallOutput {
            turn_id: "t".to_owned(),
            tool_call_id: "tc".to_owned(),
            stream: "stdout".to_owned(),
            chunk: big,
            cas_digest_hex: None,
            truncated: false,
        },
    };
    let res = rt.chat.handle_worker_event(&rt, &ev_req);
    assert!(res.is_ok(), "handle_worker_event failed: {res:?}");
    let _ = CMD_CHAT_WORKER_EVENT;

    let frame = match sub.delta_rx.try_recv() {
        Ok(f) => f,
        Err(e) => panic!("expected ToolCallOutput delta: {e}"),
    };
    let parsed: ChatStreamEventKind =
        serde_json::from_str(&frame.payload_json).unwrap_or_else(|e| panic!("bad json: {e}"));
    let ChatStreamEventKind::ToolCallOutput {
        chunk,
        cas_digest_hex,
        truncated,
        ..
    } = parsed
    else {
        panic!("expected ToolCallOutput");
    };
    assert!(truncated);
    assert!(chunk.len() <= MAX_INLINE_OUTPUT_PREVIEW_BYTES);
    let digest = cas_digest_hex.unwrap_or_default();
    assert_eq!(digest.len(), 64);
    let blob_path = st.join("chat-cas").join(&digest);
    let meta = std::fs::metadata(&blob_path).unwrap_or_else(|e| panic!("stat cas: {e}"));
    assert!(meta.len() <= MAX_CHAT_CAS_TEE_BYTES as u64);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(meta.permissions().mode() & 0o777, 0o600);
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn receipt_mint_produces_verifiable_ed25519_receipt() {
    let state = srxd::chat::ChatSpineState::new();
    let src_digest = [0x42u8; 32];
    let scope = "proxy:openai:api.openai.com:default:turn-1".to_owned();
    let minted = state.handle_worker_mint_receipt(&ChatWorkerMintReceiptReq {
        session_id: uuid::Uuid::now_v7().to_string(),
        turn_id: uuid::Uuid::now_v7().to_string(),
        worker_epoch: 7,
        source_digest: src_digest,
        destination_scope: scope.clone(),
        action_risk: ActionRisk::ExternalMutation,
    });
    let Ok(resp) = minted else {
        panic!("mint failed: {minted:?}");
    };
    let now_ns = SystemClock.now_ns();
    assert!(resp.receipt.expires_ns > now_ns);
    assert!(
        verify_declassification_receipt(
            &resp.receipt,
            &state.receipt_verifying_key(),
            &ContentDigest(src_digest),
            &scope,
            now_ns,
        )
        .is_ok()
    );
}

#[test]
fn startup_recovery_crashes_running_and_preserves_awaiting_approval() {
    let dir = temp_dir("recover");
    let ws = dir.join("ws");
    let st = dir.join("state");
    assert!(std::fs::create_dir_all(&ws).is_ok());
    assert!(std::fs::create_dir_all(&st).is_ok());
    let kpath = st.join("srx-kernel.db");
    let now = SystemClock.now_ns();
    let sid1 = *uuid::Uuid::now_v7().as_bytes();
    let sid2 = *uuid::Uuid::now_v7().as_bytes();
    let t_run = *uuid::Uuid::now_v7().as_bytes();
    let t_wait = *uuid::Uuid::now_v7().as_bytes();
    {
        let db = KernelStore::open(&kpath).unwrap_or_else(|e| panic!("open db: {e}"));
        assert!(
            db.create_chat_session(
                sid1,
                None,
                "repo",
                "run",
                "Build",
                "PairXp",
                "Tier2OsSandbox",
                "AirgapLocal",
                now
            )
            .is_ok()
        );
        assert!(
            db.create_chat_session(
                sid2,
                None,
                "repo",
                "wait",
                "Build",
                "PairXp",
                "Tier2OsSandbox",
                "AirgapLocal",
                now
            )
            .is_ok()
        );
        assert!(
            db.create_chat_turn(t_run, sid1, 1, "local", "m", now)
                .is_ok()
        );
        assert!(db.mark_chat_turn_running(t_run, 1, now).is_ok());
        assert!(
            db.create_chat_turn(t_wait, sid2, 1, "local", "m", now)
                .is_ok()
        );
        assert!(db.mark_chat_turn_running(t_wait, 1, now).is_ok());
        let aid = *uuid::Uuid::now_v7().as_bytes();
        assert!(
            db.set_chat_turn_awaiting_approval(
                t_wait,
                aid,
                [9u8; 32],
                "[]",
                0,
                now.saturating_add(60_000_000_000),
                now
            )
            .is_ok()
        );
    }
    let _rt = DaemonRuntime::open(DaemonConfig::zero_config(st, ws))
        .unwrap_or_else(|e| panic!("open runtime: {e}"));
    let db = KernelStore::open(&kpath).unwrap_or_else(|e| panic!("reopen db: {e}"));
    let run_row = db.get_chat_turn(t_run).ok().flatten();
    let wait_row = db.get_chat_turn(t_wait).ok().flatten();
    assert_eq!(run_row.map(|r| r.state), Some(ChatTurnState::Failed));
    assert_eq!(
        wait_row.map(|r| r.state),
        Some(ChatTurnState::AwaitingApproval)
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn srxd_lock_rejects_second_instance_and_echoes_trace_ctx() {
    let dir = temp_dir("lock");
    let ws = dir.join("ws");
    let st = dir.join("state");
    assert!(std::fs::create_dir_all(&ws).is_ok());
    let rt = Arc::new(
        DaemonRuntime::open(DaemonConfig::zero_config(st.clone(), ws.clone()))
            .unwrap_or_else(|e| panic!("first open failed: {e}")),
    );
    let second = DaemonRuntime::open(DaemonConfig::zero_config(st, ws));
    assert!(matches!(second, Err(DaemonError::AlreadyRunning(_))));

    let shutdown = Arc::new(Notify::new());
    let rt_srv = Arc::clone(&rt);
    let sh_srv = Arc::clone(&shutdown);
    let srv = tokio::spawn(async move { serve_daemon(rt_srv, sh_srv).await });
    tokio::time::sleep(Duration::from_millis(50)).await;

    let (mut conn, ver, mut recv_seq) = connect_client(&rt.client_sock).await;
    let trace = [0xABu8; 24];
    let ext = encode_ext_tlv(&[
        ExtTlvEntry {
            tag: EXT_TAG_TRACE_CTX,
            flags: 0,
            value: trace.to_vec(),
        },
        ExtTlvEntry {
            tag: EXT_TAG_REQ_ID,
            flags: 0,
            value: 99u64.to_le_bytes().to_vec(),
        },
    ])
    .unwrap_or_else(|e| panic!("encode ext: {e}"));
    let env = roundtrip(&mut conn, ver, &mut recv_seq, 2, CMD_PING, &[], ext).await;
    let tlvs = decode_ext_tlv(&env.ext_bytes, &[EXT_TAG_REQ_ID, EXT_TAG_TRACE_CTX])
        .unwrap_or_else(|e| panic!("decode ext: {e}"));
    assert!(
        tlvs.iter()
            .any(|e| e.tag == EXT_TAG_TRACE_CTX && e.value.as_slice() == trace)
    );

    // Verify safety lane approval list and backend list respond quickly over live UDS.
    let appr = roundtrip(
        &mut conn,
        ver,
        &mut recv_seq,
        3,
        CMD_APPROVAL_LIST,
        &[],
        Vec::new(),
    )
    .await;
    assert_eq!(appr.kind, CMD_APPROVAL_LIST);
    let backends = roundtrip(
        &mut conn,
        ver,
        &mut recv_seq,
        4,
        CMD_CHAT_BACKEND_LIST,
        b"{}",
        Vec::new(),
    )
    .await;
    assert_eq!(backends.kind, CMD_CHAT_BACKEND_LIST);

    shutdown.notify_waiters();
    let _ = srv.await;
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn backend_list_probes_fast_and_blocks_cloud_in_airgap() {
    let cache = srxd::chat::backends::BackendProbeCache::default();
    let started = Instant::now();
    let resp = list_chat_backends(
        &cache,
        srx_proto::EgressTier::AirgapLocal,
        &ChatBackendListReq {
            worktree_root: None,
            force_refresh: true,
        },
    )
    .await;
    assert!(
        started.elapsed() < Duration::from_millis(150),
        "backend probe exceeded 150ms: {:?}",
        started.elapsed()
    );
    let cloud: Vec<_> = resp
        .candidates
        .iter()
        .filter(|c| c.trust_tier == "cloud")
        .collect();
    assert!(!cloud.is_empty());
    for c in cloud {
        assert!(!c.available);
        assert_eq!(c.reason.as_deref(), Some("egress_blocked"));
    }
}
