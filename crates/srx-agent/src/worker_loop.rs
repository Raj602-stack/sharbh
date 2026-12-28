//! Per-worktree `srx-agent worker` IPC event loop (`0x0380..=0x0387`, `CHAT_STREAM_V1`).

use crate::ipc::{extract_req_id, fresh_nonce, read_handshake, write_handshake};
use crate::proxy_transport::{
    SSE_IDLE_TIMEOUT, SSE_MAX_DURATION, StreamDelta, StreamProtocol, StreamingBackendConfig,
    stream_chat_turn,
};
use crate::{
    AgentError, AgentToolCall, BuiltinWorkspaceTools, CancelToken,
    execute_confined_command_streaming, sha256_blob, zone0_tools_json,
};
use srx_kernel::to_jcs;
use srx_policy::{
    AgentMode, AutonomyMode, CedarPolicyEngine, EgressTier, PolicyContext, PolicyEngine,
    PolicyRequest, PolicyVerdict, SandboxTier, SurfaceKind, TrustRank, classify_agent_tool,
};
use srx_proto::{
    ActionRisk, CMD_CHAT_WORKER_APPROVAL_DECISION, CMD_CHAT_WORKER_CANCEL,
    CMD_CHAT_WORKER_CHECKPOINT, CMD_CHAT_WORKER_EVENT, CMD_CHAT_WORKER_MINT_RECEIPT,
    CMD_CHAT_WORKER_REGISTER, CMD_CHAT_WORKER_REVERT, CMD_CHAT_WORKER_TURN_START, CapFlags,
    ChatErrorCode, ChatStreamEventKind, ChatWorkerApprovalDecisionReq,
    ChatWorkerApprovalDecisionResp, ChatWorkerCancelReq, ChatWorkerCancelResp,
    ChatWorkerCheckpointReq, ChatWorkerCheckpointResp, ChatWorkerEventReq, ChatWorkerEventResp,
    ChatWorkerMintReceiptReq, ChatWorkerMintReceiptResp, ChatWorkerRegisterReq,
    ChatWorkerRegisterResp, ChatWorkerRevertReq, ChatWorkerRevertResp, ChatWorkerTurnStartReq,
    ChatWorkerTurnStartResp, ClientHello, EXT_TAG_REQ_ID, ExtTlvEntry, FRAME_HEADER_LEN,
    FrameFlags, HandshakeAuth, MAX_FRAME_BYTES, ProtoVersion, Ready, RpcEnvelope,
    ServerHandshakeReply, SessionId, SocketPlane, StreamSeqTracker,
    canonical_proxy_destination_scope, decode_worker_frame, decode_worker_frame_header,
    encode_ext_tlv, encode_worker_frame, normalize_agent_mode_alias,
};
use srx_sys::{ConfinedDir, read_regular_file_capped};
use srx_vcs::{GhostOdbConfig, GhostOdbManager, HardenedGitRunner, RefBackend, oid_to_hex};
use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::UnixStream;
use tokio::sync::{mpsc, oneshot};

/// Default flat idle reaper TTL (`300 s`).
pub const WORKER_IDLE_TTL: Duration = Duration::from_secs(300);
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);
const MAX_TOOL_ROUNDS: u32 = 12;

#[derive(Clone)]
struct ApprovalDecision {
    allow: bool,
    allow_session: bool,
    payload_blake3: String,
}

struct ActiveTurnControl {
    cancel: CancelToken,
    approvals: Arc<Mutex<HashMap<String, oneshot::Sender<ApprovalDecision>>>>,
}

type PendingRepliesMap = Arc<Mutex<HashMap<u64, oneshot::Sender<Result<Vec<u8>, String>>>>>;

#[derive(Clone)]
struct WorkerSender {
    out_tx: mpsc::Sender<(FrameFlags, RpcEnvelope)>,
    pending_replies: PendingRepliesMap,
    next_req_id: Arc<AtomicU64>,
}

impl WorkerSender {
    async fn call_json<Req: serde::Serialize, Resp: serde::de::DeserializeOwned>(
        &self,
        kind: u16,
        req: &Req,
    ) -> Result<Resp, String> {
        let req_id = self.next_req_id.fetch_add(1, Ordering::Relaxed);
        let body_bytes = serde_json::to_vec(req).map_err(|e| format!("encode {kind:#x}: {e}"))?;
        let ext_bytes = encode_ext_tlv(&[ExtTlvEntry {
            tag: EXT_TAG_REQ_ID,
            flags: 0,
            value: req_id.to_le_bytes().to_vec(),
        }])
        .map_err(|e| format!("encode ext: {e}"))?;
        let (tx, rx) = oneshot::channel();
        {
            let mut map = self
                .pending_replies
                .lock()
                .map_err(|_| "pending_replies poisoned".to_owned())?;
            map.insert(req_id, tx);
        }
        let env = RpcEnvelope {
            proto_version: ProtoVersion::CURRENT,
            kind,
            body_bytes,
            ext_bytes,
        };
        if self.out_tx.send((FrameFlags::empty(), env)).await.is_err() {
            return Err("worker IPC closed".to_owned());
        }
        let resp_bytes = tokio::time::timeout(Duration::from_secs(30), rx)
            .await
            .map_err(|_| format!("worker rpc {kind:#x} timed out"))?
            .map_err(|_| format!("worker rpc {kind:#x} reply dropped"))??;
        serde_json::from_slice(&resp_bytes).map_err(|e| format!("decode {kind:#x}: {e}"))
    }

    async fn send_reply<Resp: serde::Serialize>(&self, kind: u16, req_id: Option<u64>, val: &Resp) {
        let Ok(body_bytes) = serde_json::to_vec(val) else {
            return;
        };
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
        let _ = self.out_tx.send((FrameFlags::RESPONSE, env)).await;
    }

    async fn emit_event(
        &self,
        session_id: &str,
        turn_id: &str,
        worker_epoch: u64,
        event: ChatStreamEventKind,
    ) {
        let req = ChatWorkerEventReq {
            session_id: session_id.to_owned(),
            turn_id: turn_id.to_owned(),
            worker_epoch,
            event,
        };
        let _: Result<ChatWorkerEventResp, String> =
            self.call_json(CMD_CHAT_WORKER_EVENT, &req).await;
    }
}

/// CLI entrypoint for `srx-agent worker --worker-sock <path> --worktree <path> [--worker-epoch <u64>]`.
pub async fn run_worker_cli(args: &[String]) -> Result<(), String> {
    let mut worker_sock: Option<PathBuf> = None;
    let mut worktree: Option<PathBuf> = None;
    let mut worker_epoch: u64 = 1;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--worker-sock" => {
                let v = args
                    .get(i + 1)
                    .ok_or_else(|| "missing value for --worker-sock".to_owned())?;
                worker_sock = Some(PathBuf::from(v));
                i += 2;
            }
            "--worktree" => {
                let v = args
                    .get(i + 1)
                    .ok_or_else(|| "missing value for --worktree".to_owned())?;
                worktree = Some(PathBuf::from(v));
                i += 2;
            }
            "--worker-epoch" => {
                let v = args
                    .get(i + 1)
                    .ok_or_else(|| "missing value for --worker-epoch".to_owned())?;
                worker_epoch = v
                    .parse::<u64>()
                    .map_err(|_| format!("invalid --worker-epoch '{v}'"))?;
                i += 2;
            }
            other => return Err(format!("unknown worker flag '{other}'")),
        }
    }
    let sock = worker_sock.ok_or_else(|| "missing required --worker-sock".to_owned())?;
    let wt = worktree.ok_or_else(|| "missing required --worktree".to_owned())?;
    run_worker_session(&sock, &wt, worker_epoch, WORKER_IDLE_TTL)
        .await
        .map_err(|e| e.to_string())
}

/// Runs one per-worktree worker IPC session until EOF or `idle_ttl` elapses with no active turn.
pub async fn run_worker_session(
    worker_sock: &Path,
    worktree: &Path,
    worker_epoch: u64,
    idle_ttl: Duration,
) -> Result<(), AgentError> {
    let canon_worktree =
        std::fs::canonicalize(worktree).map_err(|e| AgentError::TransportFailed {
            detail: format!("canonicalize worktree {}: {e}", worktree.display()),
        })?;
    let stream = tokio::time::timeout(HANDSHAKE_TIMEOUT, UnixStream::connect(worker_sock))
        .await
        .map_err(|_| AgentError::TransportFailed {
            detail: format!("connect {} timed out", worker_sock.display()),
        })?
        .map_err(|e| AgentError::TransportFailed {
            detail: format!("connect {}: {e}", worker_sock.display()),
        })?;
    let (mut reader, mut writer) = stream.into_split();

    let hello = ClientHello {
        min_ver: ProtoVersion::CURRENT,
        max_ver: ProtoVersion::CURRENT,
        plane: SocketPlane::Worker,
        client_nonce: fresh_nonce(),
        client_caps: CapFlags::CHAT_STREAM_V1.bits(),
        auth: HandshakeAuth::OsPeerCredOnly,
    };
    write_handshake(&mut writer, &hello).await?;
    let reply: ServerHandshakeReply = read_handshake(&mut reader).await?;
    let negotiated = match reply {
        ServerHandshakeReply::Ok(sh) => sh.negotiated,
        ServerHandshakeReply::Reject(rej) => {
            return Err(AgentError::TransportFailed {
                detail: format!("handshake rejected ({}): {}", rej.code, rej.detail),
            });
        }
    };
    write_handshake(
        &mut writer,
        &Ready {
            negotiated,
            reconnect_mac: None,
        },
    )
    .await?;

    let (out_tx, mut out_rx) = mpsc::channel::<(FrameFlags, RpcEnvelope)>(128);
    let pending_replies: PendingRepliesMap = Arc::new(Mutex::new(HashMap::new()));
    let sender = WorkerSender {
        out_tx,
        pending_replies: Arc::clone(&pending_replies),
        next_req_id: Arc::new(AtomicU64::new(1)),
    };

    tokio::spawn(async move {
        let mut send_seq = 0u64;
        while let Some((flags, env)) = out_rx.recv().await {
            let Ok(frame) = encode_worker_frame(flags, send_seq, &env) else {
                continue;
            };
            if writer.write_all(&frame).await.is_err() || writer.flush().await.is_err() {
                break;
            }
            send_seq = send_seq.saturating_add(1);
        }
    });

    let (inbound_tx, mut inbound_rx) = mpsc::channel::<(FrameFlags, RpcEnvelope)>(64);
    let reader_replies = Arc::clone(&pending_replies);
    tokio::spawn(async move {
        let mut recv_seq = StreamSeqTracker::new();
        let mut hdr_buf = [0u8; FRAME_HEADER_LEN];
        loop {
            if reader.read_exact(&mut hdr_buf).await.is_err() {
                break;
            }
            let Ok(hdr) = decode_worker_frame_header(&hdr_buf) else {
                break;
            };
            let Some(total_len) = FRAME_HEADER_LEN.checked_add(hdr.payload_len as usize) else {
                break;
            };
            if total_len > MAX_FRAME_BYTES {
                break;
            }
            let mut frame = vec![0u8; total_len];
            frame[..FRAME_HEADER_LEN].copy_from_slice(&hdr_buf);
            if reader
                .read_exact(&mut frame[FRAME_HEADER_LEN..])
                .await
                .is_err()
            {
                break;
            }
            let Ok((fhdr, env)) = decode_worker_frame(&frame, &mut recv_seq) else {
                break;
            };
            if fhdr.flags.contains(FrameFlags::RESPONSE) || fhdr.flags.contains(FrameFlags::ERROR) {
                if let Some(req_id) = extract_req_id(&env.ext_bytes)
                    && let Some(tx) = reader_replies
                        .lock()
                        .ok()
                        .and_then(|mut m| m.remove(&req_id))
                {
                    let res = if fhdr.flags.contains(FrameFlags::ERROR) {
                        Err(String::from_utf8_lossy(&env.body_bytes).into_owned())
                    } else {
                        Ok(env.body_bytes)
                    };
                    let _ = tx.send(res);
                }
                continue;
            }
            if inbound_tx.send((fhdr.flags, env)).await.is_err() {
                break;
            }
        }
    });

    let reg_req = ChatWorkerRegisterReq {
        worker_pid: std::process::id(),
        worktree_root: canon_worktree.to_string_lossy().into_owned(),
        worker_epoch,
        caps: CapFlags::CHAT_STREAM_V1.bits(),
    };
    let reg_resp: ChatWorkerRegisterResp = sender
        .call_json(CMD_CHAT_WORKER_REGISTER, &reg_req)
        .await
        .map_err(|detail| AgentError::TransportFailed { detail })?;
    if !reg_resp.accepted {
        return Err(AgentError::TransportFailed {
            detail: "daemon rejected chat worker registration".to_owned(),
        });
    }

    let active_turns: Arc<Mutex<HashMap<String, ActiveTurnControl>>> =
        Arc::new(Mutex::new(HashMap::new()));
    let session_allow_tools: Arc<Mutex<BTreeSet<String>>> = Arc::new(Mutex::new(BTreeSet::new()));
    let mut last_activity = tokio::time::Instant::now();

    loop {
        let now = tokio::time::Instant::now();
        let active_count = active_turns.lock().map(|m| m.len()).unwrap_or(0);
        if active_count == 0 && now.saturating_duration_since(last_activity) >= idle_ttl {
            break;
        }
        let sleep_dur = idle_ttl
            .saturating_sub(now.saturating_duration_since(last_activity))
            .max(Duration::from_millis(25))
            .min(Duration::from_secs(5));
        tokio::select! {
            _ = tokio::time::sleep(sleep_dur) => continue,
            msg = inbound_rx.recv() => {
                let Some((_flags, env)) = msg else {
                    break;
                };
                last_activity = tokio::time::Instant::now();
                let req_id = extract_req_id(&env.ext_bytes);
                match env.kind {
                    CMD_CHAT_WORKER_TURN_START => {
                        let Ok(req) = serde_json::from_slice::<ChatWorkerTurnStartReq>(&env.body_bytes) else {
                            sender.send_reply(env.kind, req_id, &ChatWorkerTurnStartResp { accepted: false }).await;
                            continue;
                        };
                        if req.worker_epoch != worker_epoch {
                            sender.send_reply(env.kind, req_id, &ChatWorkerTurnStartResp { accepted: false }).await;
                            continue;
                        }
                        let cancel = CancelToken::new();
                        let approvals = Arc::new(Mutex::new(HashMap::new()));
                        if let Ok(mut map) = active_turns.lock() {
                            map.insert(
                                req.turn_id.clone(),
                                ActiveTurnControl {
                                    cancel: cancel.clone(),
                                    approvals: Arc::clone(&approvals),
                                },
                            );
                        }
                        sender.send_reply(env.kind, req_id, &ChatWorkerTurnStartResp { accepted: true }).await;

                        let s_clone = sender.clone();
                        let wt_clone = canon_worktree.clone();
                        let sock_parent = worker_sock.parent().map(Path::to_path_buf);
                        let turns_clone = Arc::clone(&active_turns);
                        let allow_cache = Arc::clone(&session_allow_tools);
                        tokio::spawn(async move {
                            let tid = req.turn_id.clone();
                            run_one_turn(
                                s_clone,
                                wt_clone,
                                sock_parent,
                                req,
                                cancel,
                                approvals,
                                allow_cache,
                            )
                            .await;
                            if let Ok(mut map) = turns_clone.lock() {
                                map.remove(&tid);
                            }
                        });
                    }
                    CMD_CHAT_WORKER_CANCEL => {
                        let Ok(req) = serde_json::from_slice::<ChatWorkerCancelReq>(&env.body_bytes) else {
                            sender.send_reply(env.kind, req_id, &ChatWorkerCancelResp { cancelled: false }).await;
                            continue;
                        };
                        let cancelled = if req.worker_epoch == worker_epoch {
                            if let Ok(map) = active_turns.lock()
                                && let Some(ctrl) = map.get(&req.turn_id)
                            {
                                ctrl.cancel.cancel();
                                true
                            } else {
                                false
                            }
                        } else {
                            false
                        };
                        sender.send_reply(env.kind, req_id, &ChatWorkerCancelResp { cancelled }).await;
                    }
                    CMD_CHAT_WORKER_APPROVAL_DECISION => {
                        let Ok(req) = serde_json::from_slice::<ChatWorkerApprovalDecisionReq>(&env.body_bytes) else {
                            sender.send_reply(env.kind, req_id, &ChatWorkerApprovalDecisionResp { delivered: false }).await;
                            continue;
                        };
                        let tx = active_turns.lock().ok().and_then(|map| {
                            let ctrl = map.get(&req.turn_id)?;
                            ctrl.approvals.lock().ok()?.remove(&req.approval_id)
                        });
                        let delivered = if let Some(tx) = tx {
                            tx.send(ApprovalDecision {
                                allow: req.allow,
                                allow_session: req.allow_session,
                                payload_blake3: req.payload_blake3,
                            })
                            .is_ok()
                        } else {
                            false
                        };
                        sender.send_reply(env.kind, req_id, &ChatWorkerApprovalDecisionResp { delivered }).await;
                    }
                    CMD_CHAT_WORKER_REVERT => {
                        let Ok(req) = serde_json::from_slice::<ChatWorkerRevertReq>(&env.body_bytes) else {
                            continue;
                        };
                        let resp = handle_worker_revert(&canon_worktree, worker_sock.parent(), &req);
                        sender.send_reply(env.kind, req_id, &resp).await;
                    }
                    _ => {}
                }
            }
        }
    }
    Ok(())
}

fn handle_worker_revert(
    worktree: &Path,
    state_dir_hint: Option<&Path>,
    req: &ChatWorkerRevertReq,
) -> ChatWorkerRevertResp {
    let base = state_dir_hint.unwrap_or_else(|| Path::new("."));
    let mgr = GhostOdbManager::new(
        GhostOdbConfig::for_state_dir(base, worktree),
        HardenedGitRunner::new(),
    );
    let Ok(Some(ghost)) = mgr.load_commit(&req.target_checkpoint_id) else {
        return ChatWorkerRevertResp {
            restored_files: Vec::new(),
            excluded_files: req.excluded_files.clone(),
            restored_tree_oid_hex: req.expected_tree_oid_hex.clone().unwrap_or_default(),
        };
    };
    let algo = ghost.tree_oid.algo;
    let expected = mgr
        .snapshot_worktree_tree_oid(worktree, algo, RefBackend::Files)
        .unwrap_or(ghost.tree_oid);
    match mgr.rollback_to_ghost(worktree, algo, RefBackend::Files, &ghost, &expected) {
        Ok(report) => ChatWorkerRevertResp {
            restored_files: report.restored_files,
            excluded_files: report.excluded_files,
            restored_tree_oid_hex: oid_to_hex(&report.restored_tree_oid),
        },
        Err(_) => ChatWorkerRevertResp {
            restored_files: Vec::new(),
            excluded_files: ghost.excluded_files,
            restored_tree_oid_hex: String::new(),
        },
    }
}

fn capture_pre_turn_ghost(
    worktree: &Path,
    state_dir_hint: Option<&Path>,
    session_id: &str,
    checkpoint_id: &str,
) -> (u8, Option<String>, Vec<String>, &'static str) {
    let runner = HardenedGitRunner::new();
    let in_repo = runner
        .run_status(worktree, &["rev-parse", "--git-dir"], &[])
        .is_ok_and(|(code, _, _)| code == 0);
    if !in_repo {
        return (1, None, Vec::new(), "Skipped");
    }
    let base = state_dir_hint.unwrap_or_else(|| Path::new("."));
    let mgr = GhostOdbManager::new(GhostOdbConfig::for_state_dir(base, worktree), runner);
    let change_bytes = uuid::Uuid::parse_str(session_id)
        .map(|u| *u.as_bytes())
        .unwrap_or([0u8; 16]);
    let change_id = srx_proto::ChangeId(change_bytes);
    match mgr.write_ghost_commit(
        worktree,
        srx_proto::RepoHashAlgo::Sha1,
        RefBackend::Files,
        &change_id,
        checkpoint_id,
    ) {
        Ok(ghost) => {
            let algo_num = match ghost.tree_oid.algo {
                srx_proto::RepoHashAlgo::Sha1 => 1,
                srx_proto::RepoHashAlgo::Sha256 => 2,
            };
            (
                algo_num,
                Some(oid_to_hex(&ghost.tree_oid)),
                ghost.excluded_files,
                "Committed",
            )
        }
        Err(_) => (1, None, Vec::new(), "Degraded"),
    }
}

fn parse_agent_mode(raw: &str) -> AgentMode {
    match normalize_agent_mode_alias(raw) {
        "Plan" => AgentMode::Plan,
        "General" => AgentMode::General,
        "Explore" => AgentMode::Explore,
        _ => AgentMode::Build,
    }
}

fn parse_egress_tier(raw: &str) -> EgressTier {
    if raw.eq_ignore_ascii_case("InternetRelay") || raw.eq_ignore_ascii_case("cloud-proxy") {
        EgressTier::InternetRelay
    } else if raw.eq_ignore_ascii_case("LanVpnMesh") {
        EgressTier::LanVpnMesh
    } else {
        EgressTier::AirgapLocal
    }
}

fn compute_tool_payload_blake3(worktree: &Path, call: &AgentToolCall) -> Result<String, String> {
    let jcs = to_jcs(&serde_json::json!({
        "name": call.name,
        "arguments": call.arguments,
    }))
    .map_err(|e| format!("jcs encode: {e}"))?;
    let mut hasher = blake3::Hasher::new();
    hasher.update(jcs.as_bytes());
    hasher.update(b"\0");
    match call.name.as_str() {
        "write_file" | "edit_file" => {
            if let Some(rel) = call.arguments.get("path").and_then(|v| v.as_str())
                && !Path::new(rel).is_absolute()
                && !Path::new(rel)
                    .components()
                    .any(|c| matches!(c, std::path::Component::ParentDir))
                && let Ok(root) = ConfinedDir::open(worktree)
                && let Ok(bytes) =
                    read_regular_file_capped(&root.as_path().join(rel), 4 * 1024 * 1024, "preimage")
            {
                hasher.update(blake3::hash(&bytes).as_bytes());
            } else {
                hasher.update(b"absent");
            }
        }
        "run_command" => {
            hasher.update(worktree.to_string_lossy().as_bytes());
        }
        _ => {}
    }
    Ok(hasher.finalize().to_hex().to_string())
}

fn parse_backend_target(req: &ChatWorkerTurnStartReq) -> StreamingBackendConfig {
    if let Some(port) = req.proxy_loopback_port {
        let provider = req
            .backend_id
            .as_deref()
            .and_then(|s| s.split(':').nth(1))
            .unwrap_or("openai")
            .to_owned();
        let (path, protocol) = if provider.eq_ignore_ascii_case("anthropic") {
            ("/v1/messages".to_owned(), StreamProtocol::Anthropic)
        } else {
            ("/v1/chat/completions".to_owned(), StreamProtocol::OpenAi)
        };
        return StreamingBackendConfig {
            host: "127.0.0.1".to_owned(),
            port,
            path,
            protocol,
            model_id: req.model_id.clone().unwrap_or_else(|| "default".to_owned()),
            provider_header: Some(provider),
            credential_slot: Some("default".to_owned()),
            receipt_header: None,
        };
    }
    let backend = req.backend_id.as_deref().unwrap_or("local:127.0.0.1:11434");
    let parts: Vec<&str> = backend.split(':').collect();
    let (host, port) = if parts.len() >= 3 {
        let p = parts[2].parse::<u16>().unwrap_or(11434);
        (parts[1].to_owned(), p)
    } else {
        ("127.0.0.1".to_owned(), 11434)
    };
    let protocol = if backend.to_ascii_lowercase().contains("anthropic") {
        StreamProtocol::Anthropic
    } else {
        StreamProtocol::OpenAi
    };
    let path = if protocol == StreamProtocol::Anthropic {
        "/v1/messages".to_owned()
    } else {
        "/v1/chat/completions".to_owned()
    };
    StreamingBackendConfig {
        host,
        port,
        path,
        protocol,
        model_id: req.model_id.clone().unwrap_or_else(|| "default".to_owned()),
        provider_header: None,
        credential_slot: None,
        receipt_header: None,
    }
}

fn build_session_policy_engine(req: &ChatWorkerTurnStartReq) -> Result<CedarPolicyEngine, String> {
    let seed = format!(
        "srx-worker-policy:{}:{}:{}",
        req.session_id, req.turn_id, req.worker_epoch
    );
    let key = sha256_blob(seed.as_bytes()).0.0;
    CedarPolicyEngine::new(key).map_err(|e| format!("cedar init: {e}"))
}

fn evaluate_worker_tool_policy(
    engine: &CedarPolicyEngine,
    req: &ChatWorkerTurnStartReq,
    call: &AgentToolCall,
    human_approved: bool,
) -> Result<PolicyVerdict, String> {
    let (action, resource_type, action_risk) = classify_agent_tool(&call.name, None, false);
    let resource_id = call
        .arguments
        .get("path")
        .or_else(|| call.arguments.get("program"))
        .and_then(|v| v.as_str())
        .unwrap_or(&call.name)
        .to_owned();
    let sess_bytes = uuid::Uuid::parse_str(&req.session_id)
        .map(|u| *u.as_bytes())
        .unwrap_or([0u8; 16]);
    let policy_req = PolicyRequest {
        principal_type: "Agent".to_owned(),
        principal_id: "srx-agent".to_owned(),
        action: action.to_owned(),
        resource_type: resource_type.to_owned(),
        resource_id,
        context: PolicyContext {
            session_id: SessionId(sess_bytes),
            autonomy_mode: AutonomyMode::PairXp,
            sandbox_tier: SandboxTier::Tier2OsSandbox,
            egress_tier: parse_egress_tier(&req.egress_tier),
            agent_mode: parse_agent_mode(&req.agent_mode),
            tainted_by_untrusted_read: req.taint_lane,
            action_consumes_tainted_input: req.taint_lane,
            target_is_pinned_llm_provider: false,
            source_trust_rank: if req.taint_lane {
                TrustRank::UntrustedExternal
            } else {
                TrustRank::OperatorSigned
            },
            action_risk,
            human_approved,
            hardware_biometric_verified: false,
            voice_confirmed: false,
            has_verified_tier3_override: false,
            pinned_allowlist_match: false,
            room_shared: false,
            scrubbed_clean: true,
            surface_kind: SurfaceKind::Cli,
            peer_role: "owner".to_owned(),
            peer_verified: true,
            peer_revoked: false,
            target_url_scheme: None,
            target_url_host: None,
            target_url_path: None,
            expected_source_digest: None,
            declassification: None,
        },
    };
    let now_ns = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| i64::try_from(d.as_nanos()).unwrap_or(i64::MAX))
        .unwrap_or(1);
    engine
        .evaluate(&policy_req, now_ns)
        .map(|d| d.verdict)
        .map_err(|e| format!("cedar eval: {e}"))
}

async fn run_one_turn(
    sender: WorkerSender,
    worktree: PathBuf,
    state_dir_hint: Option<PathBuf>,
    req: ChatWorkerTurnStartReq,
    cancel: CancelToken,
    approvals: Arc<Mutex<HashMap<String, oneshot::Sender<ApprovalDecision>>>>,
    session_allow_tools: Arc<Mutex<BTreeSet<String>>>,
) {
    let model_id = req.model_id.clone().unwrap_or_else(|| "default".to_owned());
    let mut tools = match BuiltinWorkspaceTools::new(&worktree) {
        Ok(t) => t,
        Err(e) => {
            sender
                .emit_event(
                    &req.session_id,
                    &req.turn_id,
                    req.worker_epoch,
                    ChatStreamEventKind::TurnFailed {
                        turn_id: req.turn_id.clone(),
                        code: ChatErrorCode::ProviderError,
                        detail: format!("workspace confinement failed: {e}"),
                    },
                )
                .await;
            return;
        }
    };
    let engine = match build_session_policy_engine(&req) {
        Ok(e) => e,
        Err(e) => {
            sender
                .emit_event(
                    &req.session_id,
                    &req.turn_id,
                    req.worker_epoch,
                    ChatStreamEventKind::TurnFailed {
                        turn_id: req.turn_id.clone(),
                        code: ChatErrorCode::ProviderError,
                        detail: e,
                    },
                )
                .await;
            return;
        }
    };

    let mut ghost_captured = false;
    let agent_mode = parse_agent_mode(&req.agent_mode);
    let egress_tier = parse_egress_tier(&req.egress_tier);
    let mut messages: Vec<serde_json::Value> = req
        .history_nodes
        .iter()
        .map(|n| serde_json::json!({ "role": n.role, "content": n.content }))
        .collect();
    messages.push(serde_json::json!({ "role": "user", "content": req.prompt }));

    // Resume a previously suspended AwaitingApproval tool without re-calling the LLM first.
    if let Some(resume) = req.resume_pending_tool.clone() {
        let batch: Vec<AgentToolCall> =
            serde_json::from_str(&resume.pending_tool_batch_json).unwrap_or_default();
        let start_idx = resume.pending_tool_index as usize;
        if let Some(pending_call) = batch.get(start_idx) {
            let live_digest =
                compute_tool_payload_blake3(&worktree, pending_call).unwrap_or_default();
            if live_digest != resume.payload_blake3 {
                sender
                    .emit_event(
                        &req.session_id,
                        &req.turn_id,
                        req.worker_epoch,
                        ChatStreamEventKind::TurnFailed {
                            turn_id: req.turn_id.clone(),
                            code: ChatErrorCode::ToolPreimageDrift,
                            detail: format!("pre-image drift for tool {}", pending_call.name),
                        },
                    )
                    .await;
                return;
            }
            if !resume.allow {
                sender
                    .emit_event(
                        &req.session_id,
                        &req.turn_id,
                        req.worker_epoch,
                        ChatStreamEventKind::ToolCallDone {
                            turn_id: req.turn_id.clone(),
                            tool_call_id: pending_call.id.clone(),
                            ok: false,
                            summary: "approval denied".to_owned(),
                            cas_digest_hex: None,
                        },
                    )
                    .await;
            } else {
                if resume.allow_session
                    && let Ok(mut set) = session_allow_tools.lock()
                {
                    set.insert(pending_call.name.clone());
                }
                let ok_exec = execute_one_tool_with_stream(
                    &sender,
                    &mut tools,
                    &worktree,
                    state_dir_hint.as_deref(),
                    &req,
                    pending_call,
                    agent_mode,
                    egress_tier,
                    &cancel,
                    &mut ghost_captured,
                )
                .await;
                messages.push(serde_json::json!({
                    "role": "tool",
                    "tool_call_id": pending_call.id,
                    "content": ok_exec.1,
                }));
            }
        }
        // Continue remaining sequential tool calls from batch after resumed index.
        for call in batch.iter().skip(start_idx.saturating_add(1)) {
            if cancel.is_cancelled() {
                sender
                    .emit_event(
                        &req.session_id,
                        &req.turn_id,
                        req.worker_epoch,
                        ChatStreamEventKind::TurnCancelled {
                            turn_id: req.turn_id.clone(),
                            reason: "cancelled by operator".to_owned(),
                        },
                    )
                    .await;
                return;
            }
            match gate_and_exec_tool(
                &sender,
                &engine,
                &mut tools,
                &worktree,
                state_dir_hint.as_deref(),
                &req,
                call,
                agent_mode,
                egress_tier,
                &cancel,
                &approvals,
                &session_allow_tools,
                &mut ghost_captured,
            )
            .await
            {
                ToolGateResult::Executed(out) => {
                    messages.push(serde_json::json!({
                        "role": "tool",
                        "tool_call_id": call.id,
                        "content": out,
                    }));
                }
                ToolGateResult::Cancelled => {
                    sender
                        .emit_event(
                            &req.session_id,
                            &req.turn_id,
                            req.worker_epoch,
                            ChatStreamEventKind::TurnCancelled {
                                turn_id: req.turn_id.clone(),
                                reason: "cancelled by operator".to_owned(),
                            },
                        )
                        .await;
                    return;
                }
                ToolGateResult::Failed(code, detail) => {
                    sender
                        .emit_event(
                            &req.session_id,
                            &req.turn_id,
                            req.worker_epoch,
                            ChatStreamEventKind::TurnFailed {
                                turn_id: req.turn_id.clone(),
                                code,
                                detail,
                            },
                        )
                        .await;
                    return;
                }
            }
        }
        sender
            .emit_event(
                &req.session_id,
                &req.turn_id,
                req.worker_epoch,
                ChatStreamEventKind::TurnCompleted {
                    turn_id: req.turn_id.clone(),
                    session_id: req.session_id.clone(),
                    turn_index: req.turn_index,
                    model_id,
                },
            )
            .await;
        return;
    }

    sender
        .emit_event(
            &req.session_id,
            &req.turn_id,
            req.worker_epoch,
            ChatStreamEventKind::TurnStarted {
                turn_id: req.turn_id.clone(),
                session_id: req.session_id.clone(),
                turn_index: req.turn_index,
                model_id: model_id.clone(),
            },
        )
        .await;

    let tools_val: serde_json::Value =
        serde_json::from_str(&zone0_tools_json()).unwrap_or_else(|_| serde_json::json!([]));
    if let Some(acp_cli) = req
        .backend_id
        .as_deref()
        .and_then(crate::acp_client::AcpCliKind::from_name)
    {
        let cp_id = uuid::Uuid::now_v7().to_string();
        let (oid_algo, pre_tree_oid_hex, excluded_files, phase) = capture_pre_turn_ghost(
            &worktree,
            state_dir_hint.as_deref(),
            &req.session_id,
            &cp_id,
        );
        let cp_req = ChatWorkerCheckpointReq {
            session_id: req.session_id.clone(),
            turn_id: req.turn_id.clone(),
            worker_epoch: req.worker_epoch,
            checkpoint_id: cp_id,
            oid_algo,
            pre_tree_oid_hex,
            post_tree_oid_hex: None,
            phase: phase.to_owned(),
            excluded_files,
        };
        let _: Result<ChatWorkerCheckpointResp, String> =
            sender.call_json(CMD_CHAT_WORKER_CHECKPOINT, &cp_req).await;

        let acp_pool = crate::acp_client::AcpConcurrencyPool::default();
        let sender_ev = sender.clone();
        let sid_ev = req.session_id.clone();
        let tid_ev = req.turn_id.clone();
        let ep_ev = req.worker_epoch;
        let sender_perm = sender.clone();
        let sid_perm = req.session_id.clone();
        let tid_perm = req.turn_id.clone();
        let ep_perm = req.worker_epoch;
        let approvals_perm = Arc::clone(&approvals);
        let acp_res = crate::acp_client::run_confined_acp_turn(
            &acp_pool,
            acp_cli,
            &worktree,
            &req.turn_id,
            &req.prompt,
            &cancel,
            move |ev| {
                let s = sender_ev.clone();
                let sid = sid_ev.clone();
                let tid = tid_ev.clone();
                async move {
                    s.emit_event(&sid, &tid, ep_ev, ev).await;
                }
            },
            move |perm| {
                let s = sender_perm.clone();
                let sid = sid_perm.clone();
                let tid = tid_perm.clone();
                let appr_map = Arc::clone(&approvals_perm);
                async move {
                    let approval_id = uuid::Uuid::now_v7().to_string();
                    let (tx, rx) = oneshot::channel();
                    if let Ok(mut map) = appr_map.lock() {
                        map.insert(approval_id.clone(), tx);
                    }
                    s.emit_event(
                        &sid,
                        &tid,
                        ep_perm,
                        ChatStreamEventKind::ApprovalRequired {
                            approval_id,
                            turn_id: tid.clone(),
                            tool_call_id: perm.tool_call_id,
                            tool_name: perm.tool_name,
                            summary: perm.summary,
                            payload_blake3: perm.payload_blake3.clone(),
                            action_risk: "Tier3".to_owned(),
                        },
                    )
                    .await;
                    match tokio::time::timeout(Duration::from_secs(900), rx).await {
                        Ok(Ok(dec)) => dec.allow && dec.payload_blake3 == perm.payload_blake3,
                        _ => false,
                    }
                }
            },
        )
        .await;
        match acp_res {
            Ok(()) => {
                sender
                    .emit_event(
                        &req.session_id,
                        &req.turn_id,
                        req.worker_epoch,
                        ChatStreamEventKind::TurnCompleted {
                            turn_id: req.turn_id.clone(),
                            session_id: req.session_id.clone(),
                            turn_index: req.turn_index,
                            model_id,
                        },
                    )
                    .await;
            }
            Err((code, detail)) => {
                sender
                    .emit_event(
                        &req.session_id,
                        &req.turn_id,
                        req.worker_epoch,
                        ChatStreamEventKind::TurnFailed {
                            turn_id: req.turn_id.clone(),
                            code,
                            detail,
                        },
                    )
                    .await;
            }
        }
        return;
    }

    let mut cfg = parse_backend_target(&req);

    for _round in 0..MAX_TOOL_ROUNDS {
        if cancel.is_cancelled() {
            sender
                .emit_event(
                    &req.session_id,
                    &req.turn_id,
                    req.worker_epoch,
                    ChatStreamEventKind::TurnCancelled {
                        turn_id: req.turn_id.clone(),
                        reason: "cancelled by operator".to_owned(),
                    },
                )
                .await;
            return;
        }
        let body = serde_json::json!({
            "model": cfg.model_id,
            "stream": true,
            "max_tokens": 4096,
            "messages": messages,
            "tools": tools_val,
        });
        let body_bytes = serde_json::to_vec(&body).unwrap_or_default();

        if let Some(ref provider) = cfg.provider_header {
            let host = match provider.to_ascii_lowercase().as_str() {
                "anthropic" => "api.anthropic.com",
                "openrouter" => "openrouter.ai",
                _ => "api.openai.com",
            };
            let scope = canonical_proxy_destination_scope(
                provider,
                host,
                cfg.credential_slot.as_deref().unwrap_or("default"),
                &req.turn_id,
            );
            let source_digest = *blake3::hash(&body_bytes).as_bytes();
            let mint_req = ChatWorkerMintReceiptReq {
                session_id: req.session_id.clone(),
                turn_id: req.turn_id.clone(),
                worker_epoch: req.worker_epoch,
                source_digest,
                destination_scope: scope,
                action_risk: ActionRisk::ExternalMutation,
            };
            match sender
                .call_json::<_, ChatWorkerMintReceiptResp>(CMD_CHAT_WORKER_MINT_RECEIPT, &mint_req)
                .await
            {
                Ok(minted) => {
                    cfg.receipt_header = serde_json::to_string(&minted.receipt).ok();
                }
                Err(e) => {
                    sender
                        .emit_event(
                            &req.session_id,
                            &req.turn_id,
                            req.worker_epoch,
                            ChatStreamEventKind::TurnFailed {
                                turn_id: req.turn_id.clone(),
                                code: ChatErrorCode::EgressBlocked,
                                detail: format!("receipt mint failed: {e}"),
                            },
                        )
                        .await;
                    return;
                }
            }
        }

        let (delta_tx, mut delta_rx) = mpsc::unbounded_channel::<StreamDelta>();
        let sender_d = sender.clone();
        let sid_d = req.session_id.clone();
        let tid_d = req.turn_id.clone();
        let ep_d = req.worker_epoch;
        let forward_task = tokio::spawn(async move {
            while let Some(delta) = delta_rx.recv().await {
                let ev = match delta {
                    StreamDelta::Text(d) => ChatStreamEventKind::TextDelta {
                        turn_id: tid_d.clone(),
                        delta: d,
                    },
                    StreamDelta::Reasoning(d) => ChatStreamEventKind::ReasoningDelta {
                        turn_id: tid_d.clone(),
                        delta: d,
                    },
                };
                sender_d.emit_event(&sid_d, &tid_d, ep_d, ev).await;
            }
        });

        let stream_res = stream_chat_turn(
            &cfg,
            &body_bytes,
            SSE_IDLE_TIMEOUT,
            SSE_MAX_DURATION,
            |delta| {
                let _ = delta_tx.send(delta);
            },
        )
        .await;
        drop(delta_tx);
        let _ = forward_task.await;

        let res = match stream_res {
            Ok(r) => r,
            Err(err) => {
                sender
                    .emit_event(
                        &req.session_id,
                        &req.turn_id,
                        req.worker_epoch,
                        ChatStreamEventKind::TurnFailed {
                            turn_id: req.turn_id.clone(),
                            code: err.code,
                            detail: err.detail,
                        },
                    )
                    .await;
                return;
            }
        };

        if res.tool_calls.is_empty() {
            sender
                .emit_event(
                    &req.session_id,
                    &req.turn_id,
                    req.worker_epoch,
                    ChatStreamEventKind::TurnCompleted {
                        turn_id: req.turn_id.clone(),
                        session_id: req.session_id.clone(),
                        turn_index: req.turn_index,
                        model_id,
                    },
                )
                .await;
            return;
        }

        messages.push(serde_json::json!({
            "role": "assistant",
            "content": res.assistant_text,
        }));
        for call in &res.tool_calls {
            match gate_and_exec_tool(
                &sender,
                &engine,
                &mut tools,
                &worktree,
                state_dir_hint.as_deref(),
                &req,
                call,
                agent_mode,
                egress_tier,
                &cancel,
                &approvals,
                &session_allow_tools,
                &mut ghost_captured,
            )
            .await
            {
                ToolGateResult::Executed(out) => {
                    messages.push(serde_json::json!({
                        "role": "tool",
                        "tool_call_id": call.id,
                        "content": out,
                    }));
                }
                ToolGateResult::Cancelled => {
                    sender
                        .emit_event(
                            &req.session_id,
                            &req.turn_id,
                            req.worker_epoch,
                            ChatStreamEventKind::TurnCancelled {
                                turn_id: req.turn_id.clone(),
                                reason: "cancelled by operator".to_owned(),
                            },
                        )
                        .await;
                    return;
                }
                ToolGateResult::Failed(code, detail) => {
                    sender
                        .emit_event(
                            &req.session_id,
                            &req.turn_id,
                            req.worker_epoch,
                            ChatStreamEventKind::TurnFailed {
                                turn_id: req.turn_id.clone(),
                                code,
                                detail,
                            },
                        )
                        .await;
                    return;
                }
            }
        }
    }

    sender
        .emit_event(
            &req.session_id,
            &req.turn_id,
            req.worker_epoch,
            ChatStreamEventKind::TurnCompleted {
                turn_id: req.turn_id.clone(),
                session_id: req.session_id.clone(),
                turn_index: req.turn_index,
                model_id,
            },
        )
        .await;
}

enum ToolGateResult {
    Executed(String),
    Cancelled,
    Failed(ChatErrorCode, String),
}

#[allow(clippy::too_many_arguments)]
async fn gate_and_exec_tool(
    sender: &WorkerSender,
    engine: &CedarPolicyEngine,
    tools: &mut BuiltinWorkspaceTools,
    worktree: &Path,
    state_dir_hint: Option<&Path>,
    req: &ChatWorkerTurnStartReq,
    call: &AgentToolCall,
    agent_mode: AgentMode,
    egress_tier: EgressTier,
    cancel: &CancelToken,
    approvals: &Arc<Mutex<HashMap<String, oneshot::Sender<ApprovalDecision>>>>,
    session_allow_tools: &Arc<Mutex<BTreeSet<String>>>,
    ghost_captured: &mut bool,
) -> ToolGateResult {
    let is_ro = matches!(
        call.name.as_str(),
        "read_file" | "glob_files" | "grep_search" | "list_dir"
    );
    let session_allowed = session_allow_tools
        .lock()
        .map(|s| s.contains(&call.name))
        .unwrap_or(false);

    if !is_ro && !session_allowed {
        let verdict = evaluate_worker_tool_policy(engine, req, call, false);
        let requires_approval = match verdict {
            Ok(PolicyVerdict::Permit) => matches!(
                call.name.as_str(),
                "write_file" | "edit_file" | "run_command"
            ),
            Ok(PolicyVerdict::RequireApproval { .. }) => true,
            Ok(PolicyVerdict::Forbid { rule_id }) => {
                return ToolGateResult::Failed(
                    ChatErrorCode::ApprovalDenied,
                    format!("policy denied {}: {rule_id}", call.name),
                );
            }
            Ok(PolicyVerdict::RequireDeclassification { rule_id, .. }) => {
                return ToolGateResult::Failed(
                    ChatErrorCode::EgressBlocked,
                    format!("declassification required for {}: {rule_id}", call.name),
                );
            }
            Err(e) => return ToolGateResult::Failed(ChatErrorCode::ProviderError, e),
        };

        if requires_approval {
            let approval_id = uuid::Uuid::now_v7().to_string();
            let payload_blake3 = match compute_tool_payload_blake3(worktree, call) {
                Ok(h) => h,
                Err(e) => return ToolGateResult::Failed(ChatErrorCode::ProviderError, e),
            };
            let (tx, rx) = oneshot::channel();
            if let Ok(mut map) = approvals.lock() {
                map.insert(approval_id.clone(), tx);
            }
            let summary = format!("{} {}", call.name, call.arguments);
            sender
                .emit_event(
                    &req.session_id,
                    &req.turn_id,
                    req.worker_epoch,
                    ChatStreamEventKind::ApprovalRequired {
                        approval_id: approval_id.clone(),
                        turn_id: req.turn_id.clone(),
                        tool_call_id: call.id.clone(),
                        tool_name: call.name.clone(),
                        summary,
                        payload_blake3: payload_blake3.clone(),
                        action_risk: "Tier3".to_owned(),
                    },
                )
                .await;

            tokio::pin!(rx);
            let decision = loop {
                tokio::select! {
                    _ = tokio::time::sleep(Duration::from_millis(50)) => {
                        if cancel.is_cancelled() {
                            if let Ok(mut map) = approvals.lock() {
                                map.remove(&approval_id);
                            }
                            return ToolGateResult::Cancelled;
                        }
                    }
                    res = &mut rx => {
                        match res {
                            Ok(d) => break d,
                            Err(_) => return ToolGateResult::Cancelled,
                        }
                    }
                }
            };
            if decision.payload_blake3 != payload_blake3 {
                return ToolGateResult::Failed(
                    ChatErrorCode::ToolPreimageDrift,
                    format!("approval digest mismatch for {}", call.name),
                );
            }
            sender
                .emit_event(
                    &req.session_id,
                    &req.turn_id,
                    req.worker_epoch,
                    ChatStreamEventKind::ApprovalResolved {
                        approval_id,
                        turn_id: req.turn_id.clone(),
                        allow: decision.allow,
                    },
                )
                .await;
            if !decision.allow {
                sender
                    .emit_event(
                        &req.session_id,
                        &req.turn_id,
                        req.worker_epoch,
                        ChatStreamEventKind::ToolCallDone {
                            turn_id: req.turn_id.clone(),
                            tool_call_id: call.id.clone(),
                            ok: false,
                            summary: "approval denied".to_owned(),
                            cas_digest_hex: None,
                        },
                    )
                    .await;
                return ToolGateResult::Executed("approval denied by operator".to_owned());
            }
            if decision.allow_session
                && let Ok(mut set) = session_allow_tools.lock()
            {
                set.insert(call.name.clone());
            }
        }
    }

    let (_ok, out) = execute_one_tool_with_stream(
        sender,
        tools,
        worktree,
        state_dir_hint,
        req,
        call,
        agent_mode,
        egress_tier,
        cancel,
        ghost_captured,
    )
    .await;
    ToolGateResult::Executed(out)
}

#[allow(clippy::too_many_arguments)]
async fn execute_one_tool_with_stream(
    sender: &WorkerSender,
    tools: &mut BuiltinWorkspaceTools,
    worktree: &Path,
    state_dir_hint: Option<&Path>,
    req: &ChatWorkerTurnStartReq,
    call: &AgentToolCall,
    agent_mode: AgentMode,
    egress_tier: EgressTier,
    cancel: &CancelToken,
    ghost_captured: &mut bool,
) -> (bool, String) {
    let args_summary = call.arguments.to_string();
    sender
        .emit_event(
            &req.session_id,
            &req.turn_id,
            req.worker_epoch,
            ChatStreamEventKind::ToolCallStart {
                turn_id: req.turn_id.clone(),
                tool_call_id: call.id.clone(),
                tool_name: call.name.clone(),
                args_summary: args_summary.chars().take(160).collect(),
            },
        )
        .await;

    let is_mutating = matches!(
        call.name.as_str(),
        "write_file" | "edit_file" | "run_command"
    );
    if is_mutating && !*ghost_captured {
        *ghost_captured = true;
        let cp_id = uuid::Uuid::now_v7().to_string();
        let (oid_algo, pre_tree_oid_hex, excluded_files, phase) =
            capture_pre_turn_ghost(worktree, state_dir_hint, &req.session_id, &cp_id);
        let cp_req = ChatWorkerCheckpointReq {
            session_id: req.session_id.clone(),
            turn_id: req.turn_id.clone(),
            worker_epoch: req.worker_epoch,
            checkpoint_id: cp_id,
            oid_algo,
            pre_tree_oid_hex,
            post_tree_oid_hex: None,
            phase: phase.to_owned(),
            excluded_files,
        };
        let _: Result<ChatWorkerCheckpointResp, String> =
            sender.call_json(CMD_CHAT_WORKER_CHECKPOINT, &cp_req).await;
    }

    let (ok, output) = if call.name == "run_command" {
        let program = call
            .arguments
            .get("program")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_owned();
        let args: Vec<String> = call
            .arguments
            .get("args")
            .and_then(|v| v.as_array())
            .map(|a| {
                a.iter()
                    .filter_map(|v| v.as_str().map(str::to_owned))
                    .collect()
            })
            .unwrap_or_default();
        let timeout_secs = call
            .arguments
            .get("timeout_secs")
            .and_then(|v| v.as_u64())
            .unwrap_or(120)
            .clamp(1, 600);
        let (tx, mut rx) = mpsc::unbounded_channel::<(String, String)>();
        let sender_c = sender.clone();
        let sid_c = req.session_id.clone();
        let tid_c = req.turn_id.clone();
        let ep_c = req.worker_epoch;
        let cid_c = call.id.clone();
        let out_pump = tokio::spawn(async move {
            while let Some((stream, chunk)) = rx.recv().await {
                sender_c
                    .emit_event(
                        &sid_c,
                        &tid_c,
                        ep_c,
                        ChatStreamEventKind::ToolCallOutput {
                            turn_id: tid_c.clone(),
                            tool_call_id: cid_c.clone(),
                            stream,
                            chunk,
                            cas_digest_hex: None,
                            truncated: false,
                        },
                    )
                    .await;
            }
        });
        let wt_c = worktree.to_path_buf();
        let cancel_c = cancel.clone();
        let run_res = tokio::task::spawn_blocking(move || {
            execute_confined_command_streaming(
                &program,
                &args,
                &wt_c,
                SandboxTier::Tier2OsSandbox,
                egress_tier,
                256 * 1024,
                Duration::from_secs(timeout_secs),
                &cancel_c,
                |stream, chunk| {
                    let _ = tx.send((stream.to_owned(), chunk.to_owned()));
                },
            )
        })
        .await;
        let _ = out_pump.await;
        match run_res {
            Ok(Ok((status_ok, text))) => (status_ok, text),
            Ok(Err(e)) => (false, e),
            Err(e) => (false, format!("command join failed: {e}")),
        }
    } else {
        let _ = agent_mode;
        tools.execute(req.turn_index as u64, &call.name, &call.arguments)
    };

    let summary: String = output.chars().take(240).collect();
    sender
        .emit_event(
            &req.session_id,
            &req.turn_id,
            req.worker_epoch,
            ChatStreamEventKind::ToolCallDone {
                turn_id: req.turn_id.clone(),
                tool_call_id: call.id.clone(),
                ok,
                summary,
                cas_digest_hex: None,
            },
        )
        .await;
    (ok, output)
}
