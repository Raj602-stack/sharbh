//! Per-worktree `srx-agent worker` registry, `0x0380..=0x0387` RPC handlers, and `chat-cas` tee.

use crate::chat::backends::BackendProbeCache;
use crate::chat::events::ChatEventBus;
use crate::sup::OutboundFrame;
use crate::{DaemonError, DaemonRuntime};
use ed25519_dalek::{Signer, SigningKey};
use srx_policy::canonical_declassification_bytes;
use srx_proto::{
    ApprovalDecideReq, CMD_CHAT_WORKER_APPROVAL_DECISION, CMD_CHAT_WORKER_CANCEL,
    CMD_CHAT_WORKER_TURN_START, ChatErrorCode, ChatInterruptReq, ChatNodeRecord, ChatPromptReq,
    ChatPromptResp, ChatStreamEventKind, ChatWorkerApprovalDecisionReq,
    ChatWorkerApprovalDecisionResp, ChatWorkerCancelReq, ChatWorkerCancelResp,
    ChatWorkerCheckpointReq, ChatWorkerCheckpointResp, ChatWorkerEventReq, ChatWorkerEventResp,
    ChatWorkerMintReceiptReq, ChatWorkerMintReceiptResp, ChatWorkerPendingToolResume,
    ChatWorkerRegisterReq, ChatWorkerRegisterResp, ChatWorkerRevertReq, ChatWorkerRevertResp,
    ChatWorkerTurnStartReq, ChatWorkerTurnStartResp, ContentDigest, DeclassificationReceipt,
    EXT_TAG_REQ_ID, ExtTlvEntry, FrameFlags, MAX_CHAT_PROMPT_INLINE_BYTES, PendingApprovalRecord,
    ProtoVersion, RpcEnvelope, decode_ext_tlv, encode_ext_tlv, normalize_agent_mode_alias,
};
use srx_store::{ChatTurnApprovalOutcome, ChatTurnRow, ChatTurnState};
use srx_sys::{OsClock, SystemClock};
use std::collections::HashMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::{Notify, mpsc, oneshot};
use zeroize::Zeroize;

/// Maximum concurrent per-worktree `srx-agent worker` processes supervised by `srxd`.
pub const MAX_CHAT_WORKERS: usize = 4;
/// Maximum bytes persisted per streamed tool output blob in `state_dir/chat-cas/`.
pub const MAX_CHAT_CAS_TEE_BYTES: usize = 4 * 1024 * 1024;
/// Maximum inline preview bytes emitted on `ToolCallOutput` frames.
pub const MAX_INLINE_OUTPUT_PREVIEW_BYTES: usize = 4 * 1024;
/// Default TTL for ephemeral `DeclassificationReceipt` tokens (`60 s`).
pub const RECEIPT_TTL_NS: i64 = 60 * 1_000_000_000;
/// Default TTL for pending chat tool approvals (`15 min`).
pub const CHAT_APPROVAL_TTL_NS: i64 = 15 * 60 * 1_000_000_000;

const WORKER_RPC_TIMEOUT: Duration = Duration::from_secs(30);
const WORKER_SPAWN_WAIT: Duration = Duration::from_secs(10);

type PendingReplies = Arc<Mutex<HashMap<u64, oneshot::Sender<Result<Vec<u8>, String>>>>>;

#[derive(Clone)]
pub struct WorkerHandle {
    pub conn_id: u64,
    pub worker_pid: u32,
    pub worktree_root: String,
    pub worker_epoch: u64,
    pub out_tx: mpsc::Sender<OutboundFrame>,
    pending_replies: PendingReplies,
    next_req_id: Arc<AtomicU64>,
    last_active: Arc<Mutex<Instant>>,
}

impl WorkerHandle {
    fn touch(&self) {
        if let Ok(mut ts) = self.last_active.lock() {
            *ts = Instant::now();
        }
    }

    fn last_active_at(&self) -> Instant {
        self.last_active
            .lock()
            .map(|g| *g)
            .unwrap_or_else(|_| Instant::now())
    }

    pub async fn call_json<Req: serde::Serialize, Resp: serde::de::DeserializeOwned>(
        &self,
        kind: u16,
        req: &Req,
    ) -> Result<Resp, DaemonError> {
        self.touch();
        let req_id = self.next_req_id.fetch_add(1, Ordering::Relaxed);
        let body_bytes = serde_json::to_vec(req)
            .map_err(|e| DaemonError::Io(format!("encode {kind:#x}: {e}")))?;
        let ext_bytes = encode_ext_tlv(&[ExtTlvEntry {
            tag: EXT_TAG_REQ_ID,
            flags: 0,
            value: req_id.to_le_bytes().to_vec(),
        }])
        .map_err(|e| DaemonError::Io(format!("encode ext: {e}")))?;
        let (tx, rx) = oneshot::channel();
        {
            let mut map = self
                .pending_replies
                .lock()
                .map_err(|_| DaemonError::Store("worker pending_replies poisoned".to_owned()))?;
            map.insert(req_id, tx);
        }
        let frame = OutboundFrame {
            flags: FrameFlags::empty(),
            env: RpcEnvelope {
                proto_version: ProtoVersion::CURRENT,
                kind,
                body_bytes,
                ext_bytes,
            },
        };
        if self.out_tx.send(frame).await.is_err() {
            return Err(DaemonError::Io("chat worker IPC closed".to_owned()));
        }
        let bytes = tokio::time::timeout(WORKER_RPC_TIMEOUT, rx)
            .await
            .map_err(|_| DaemonError::Io(format!("chat worker RPC {kind:#x} timed out")))?
            .map_err(|_| DaemonError::Io(format!("chat worker RPC {kind:#x} reply dropped")))?
            .map_err(DaemonError::Io)?;
        serde_json::from_slice(&bytes)
            .map_err(|e| DaemonError::Io(format!("decode worker reply {kind:#x}: {e}")))
    }
}

#[derive(Default)]
struct TurnBuffers {
    assistant_text: String,
    reasoning_text: String,
    prompt_text: String,
    pending_tool_batch_json: String,
    pending_tool_index: u32,
}

#[derive(Default)]
struct ToolCasTee {
    data: Vec<u8>,
    truncated: bool,
}

#[derive(Default)]
struct ChatRegistry {
    workers_by_root: HashMap<String, WorkerHandle>,
    root_by_conn: HashMap<u64, String>,
    conn_by_turn: HashMap<[u8; 16], u64>,
    turn_buffers: HashMap<[u8; 16], TurnBuffers>,
    cas_tees: HashMap<(String, String), ToolCasTee>,
}

/// Shared daemon state for the live chat spine (`srxd`).
pub struct ChatSpineState {
    pub events: Arc<ChatEventBus>,
    pub backend_cache: BackendProbeCache,
    receipt_key: SigningKey,
    receipt_vk: [u8; 32],
    next_worker_epoch: AtomicU64,
    registry: Mutex<ChatRegistry>,
    worker_registered: Notify,
}

impl Default for ChatSpineState {
    fn default() -> Self {
        Self::new()
    }
}

impl ChatSpineState {
    /// Creates a fresh chat spine state with an ephemeral Ed25519 receipt signing key.
    pub fn new() -> Self {
        let mut seed = [0u8; 32];
        let _ = getrandom::fill(&mut seed);
        if seed == [0u8; 32] {
            seed[0] = 1;
        }
        let receipt_key = SigningKey::from_bytes(&seed);
        seed.zeroize();
        let receipt_vk = receipt_key.verifying_key().to_bytes();
        Self {
            events: Arc::new(ChatEventBus::new()),
            backend_cache: BackendProbeCache::default(),
            receipt_key,
            receipt_vk,
            next_worker_epoch: AtomicU64::new(1),
            registry: Mutex::new(ChatRegistry::default()),
            worker_registered: Notify::new(),
        }
    }

    /// Returns the public Ed25519 verifying key for `0x0387` `DeclassificationReceipt` checks.
    pub const fn receipt_verifying_key(&self) -> [u8; 32] {
        self.receipt_vk
    }

    /// Checks whether `conn_id` belongs to a registered `srx-agent worker`.
    pub fn is_chat_worker_conn(&self, conn_id: u64) -> bool {
        self.registry
            .lock()
            .map(|r| r.root_by_conn.contains_key(&conn_id))
            .unwrap_or(false)
    }

    /// Routes a `FrameFlags::RESPONSE` frame from a chat worker to its waiting caller.
    pub fn complete_worker_reply(
        &self,
        conn_id: u64,
        flags: FrameFlags,
        env: &RpcEnvelope,
    ) -> bool {
        let handle = self.registry.lock().ok().and_then(|r| {
            let root = r.root_by_conn.get(&conn_id)?;
            r.workers_by_root.get(root).cloned()
        });
        let Some(handle) = handle else {
            return false;
        };
        let Some(req_id) = extract_req_id(&env.ext_bytes) else {
            return false;
        };
        let tx = handle
            .pending_replies
            .lock()
            .ok()
            .and_then(|mut m| m.remove(&req_id));
        if let Some(tx) = tx {
            let res = if flags.contains(FrameFlags::ERROR) {
                Err(String::from_utf8_lossy(&env.body_bytes).into_owned())
            } else {
                Ok(env.body_bytes.clone())
            };
            let _ = tx.send(res);
            return true;
        }
        false
    }

    /// Registers a connecting `srx-agent worker` (`CMD_CHAT_WORKER_REGISTER`, `0x0380`).
    pub fn register_worker(
        &self,
        conn_id: u64,
        peer_pid: Option<u32>,
        out_tx: mpsc::Sender<OutboundFrame>,
        req: &ChatWorkerRegisterReq,
    ) -> Result<ChatWorkerRegisterResp, DaemonError> {
        if let Some(actual_pid) = peer_pid
            && actual_pid != req.worker_pid
        {
            return Err(DaemonError::BadRequest(format!(
                "worker_pid mismatch: peer_cred={actual_pid} claimed={}",
                req.worker_pid
            )));
        }
        let canon = canonicalize_worktree_key(&req.worktree_root);
        let handle = WorkerHandle {
            conn_id,
            worker_pid: req.worker_pid,
            worktree_root: canon.clone(),
            worker_epoch: req.worker_epoch,
            out_tx,
            pending_replies: Arc::new(Mutex::new(HashMap::new())),
            next_req_id: Arc::new(AtomicU64::new(1)),
            last_active: Arc::new(Mutex::new(Instant::now())),
        };
        let evicted_tx = {
            let mut reg = self
                .registry
                .lock()
                .map_err(|_| DaemonError::Store("chat registry poisoned".to_owned()))?;
            let evicted = if !reg.workers_by_root.contains_key(&canon)
                && reg.workers_by_root.len() >= MAX_CHAT_WORKERS
            {
                pick_lru_eviction(&reg)
            } else {
                None
            };
            let mut old_tx = None;
            if let Some(ev_root) = evicted
                && let Some(ev_handle) = reg.workers_by_root.remove(&ev_root)
            {
                reg.root_by_conn.remove(&ev_handle.conn_id);
                old_tx = Some(ev_handle.out_tx);
            }
            if let Some(prev) = reg.workers_by_root.insert(canon.clone(), handle) {
                reg.root_by_conn.remove(&prev.conn_id);
            }
            reg.root_by_conn.insert(conn_id, canon);
            old_tx
        };
        drop(evicted_tx);
        self.worker_registered.notify_waiters();
        Ok(ChatWorkerRegisterResp {
            accepted: true,
            daemon_pid: std::process::id(),
        })
    }

    /// Cleans up a disconnected worker, crashing `Queued`/`Running`/`ToolExecuting` turns only.
    pub async fn on_worker_disconnect(&self, runtime: &DaemonRuntime, conn_id: u64) {
        let crashed_turns: Vec<[u8; 16]> = {
            let Ok(mut reg) = self.registry.lock() else {
                return;
            };
            let Some(root) = reg.root_by_conn.remove(&conn_id) else {
                return;
            };
            if let Some(existing) = reg.workers_by_root.get(&root)
                && existing.conn_id == conn_id
            {
                reg.workers_by_root.remove(&root);
            }
            let owned: Vec<[u8; 16]> = reg
                .conn_by_turn
                .iter()
                .filter_map(|(tid, cid)| (*cid == conn_id).then_some(*tid))
                .collect();
            for tid in &owned {
                reg.conn_by_turn.remove(tid);
            }
            owned
        };
        let now_ns = SystemClock.now_ns();
        for tid in crashed_turns {
            let row = runtime
                .kernel_db
                .lock()
                .ok()
                .and_then(|db| db.get_chat_turn(tid).ok().flatten());
            let Some(row) = row else {
                continue;
            };
            // Leave AwaitingApproval untouched so CMD_APPROVAL_DECIDE can respawn and resume.
            if row.state == ChatTurnState::AwaitingApproval {
                continue;
            }
            if row.state.is_active() {
                if let Ok(db) = runtime.kernel_db.lock() {
                    let _ = db.complete_chat_turn(tid, Some("worker_crashed"), now_ns);
                }
                let turn_id = uuid::Uuid::from_bytes(tid).to_string();
                self.events
                    .publish_chat_event(&ChatStreamEventKind::TurnFailed {
                        turn_id,
                        code: ChatErrorCode::WorkerCrashed,
                        detail: "chat worker disconnected before turn completion".to_owned(),
                    });
            }
        }
    }

    /// Returns a live worker handle for `worktree_root` if registered.
    pub fn get_worker(&self, worktree_root: &str) -> Option<WorkerHandle> {
        let canon = canonicalize_worktree_key(worktree_root);
        let reg = self.registry.lock().ok()?;
        let h = reg.workers_by_root.get(&canon)?.clone();
        if h.out_tx.is_closed() { None } else { Some(h) }
    }

    /// Returns a registered worker or lazily spawns `srx-agent worker` and awaits `0x0380`.
    pub async fn ensure_worktree_worker(
        &self,
        runtime: &DaemonRuntime,
        worktree_root: &str,
    ) -> Result<WorkerHandle, DaemonError> {
        if let Some(h) = self.get_worker(worktree_root) {
            return Ok(h);
        }
        let Some(agent_bin) = srx_sys::resolve_helper_bin("srx-agent") else {
            return Err(DaemonError::Io(
                "backend_unavailable: srx-agent binary not found".to_owned(),
            ));
        };
        let canon = canonicalize_worktree_key(worktree_root);
        let epoch = self.next_worker_epoch.fetch_add(1, Ordering::Relaxed);
        let child = std::process::Command::new(agent_bin)
            .arg("worker")
            .arg("--worker-sock")
            .arg(&runtime.worker_sock)
            .arg("--worktree")
            .arg(&canon)
            .arg("--worker-epoch")
            .arg(epoch.to_string())
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .map_err(|e| DaemonError::Io(format!("spawn srx-agent worker failed: {e}")))?;
        drop(child);

        let deadline = Instant::now() + WORKER_SPAWN_WAIT;
        loop {
            if let Some(h) = self.get_worker(&canon) {
                return Ok(h);
            }
            let now = Instant::now();
            if now >= deadline {
                return Err(DaemonError::Io(
                    "chat worker registration timed out".to_owned(),
                ));
            }
            let wait = (deadline - now).min(Duration::from_millis(200));
            let _ = tokio::time::timeout(wait, self.worker_registered.notified()).await;
        }
    }

    /// Mints one ephemeral Ed25519-signed `DeclassificationReceipt` (`0x0387`, `60 s` TTL).
    pub fn handle_worker_mint_receipt(
        &self,
        req: &ChatWorkerMintReceiptReq,
    ) -> Result<ChatWorkerMintReceiptResp, DaemonError> {
        let now_ns = SystemClock.now_ns();
        let mut receipt = DeclassificationReceipt {
            receipt_id: *uuid::Uuid::now_v7().as_bytes(),
            source_digest: ContentDigest(req.source_digest),
            destination_scope: req.destination_scope.clone(),
            action_risk: req.action_risk,
            approved_by: format!("srxd:worker:{}", req.worker_epoch),
            expires_ns: now_ns.saturating_add(RECEIPT_TTL_NS),
            signature: [0u8; 64],
        };
        let msg = canonical_declassification_bytes(&receipt);
        receipt.signature = self.receipt_key.sign(&msg).to_bytes();
        Ok(ChatWorkerMintReceiptResp { receipt })
    }

    /// Records checkpoint metadata from a worker (`CMD_CHAT_WORKER_CHECKPOINT`, `0x0385`).
    pub fn handle_worker_checkpoint(
        &self,
        runtime: &DaemonRuntime,
        req: &ChatWorkerCheckpointReq,
    ) -> Result<ChatWorkerCheckpointResp, DaemonError> {
        let tid = parse_uuid16(&req.turn_id, "turn_id")?;
        let pre_oid = req.pre_tree_oid_hex.as_deref().and_then(decode_hex32);
        let post_oid = req.post_tree_oid_hex.as_deref().and_then(decode_hex32);
        let pre_ghost = parse_uuid16(&req.checkpoint_id, "checkpoint_id").ok();
        let excluded_json =
            serde_json::to_string(&req.excluded_files).unwrap_or_else(|_| "[]".to_owned());
        let now_ns = SystemClock.now_ns();
        let recorded = runtime
            .kernel_db
            .lock()
            .map_err(|_| DaemonError::Store("kernel_db lock poisoned".to_owned()))?
            .record_chat_turn_checkpoint(
                tid,
                pre_ghost,
                None,
                req.oid_algo,
                pre_oid,
                post_oid,
                &excluded_json,
                now_ns,
            )
            .map_err(|e| DaemonError::Store(e.to_string()))?;
        Ok(ChatWorkerCheckpointResp { recorded })
    }

    /// Handles one streamed event from a worker (`CMD_CHAT_WORKER_EVENT`, `0x0383`).
    pub fn handle_worker_event(
        &self,
        runtime: &DaemonRuntime,
        req: &ChatWorkerEventReq,
    ) -> Result<ChatWorkerEventResp, DaemonError> {
        let tid = parse_uuid16(&req.turn_id, "turn_id")?;
        let sid = parse_uuid16(&req.session_id, "session_id")?;
        let now_ns = SystemClock.now_ns();
        let mut outbound_event = req.event.clone();

        // Fence stale worker epochs when a row already tracks a newer epoch.
        if let Ok(db) = runtime.kernel_db.lock()
            && let Ok(Some(row)) = db.get_chat_turn(tid)
            && row.worker_epoch > 0
            && req.worker_epoch < row.worker_epoch
        {
            return Ok(ChatWorkerEventResp { ack: false });
        }

        match &mut outbound_event {
            ChatStreamEventKind::TurnStarted { .. } => {
                if let Ok(db) = runtime.kernel_db.lock() {
                    let _ = db.mark_chat_turn_running(tid, req.worker_epoch, now_ns);
                }
            }
            ChatStreamEventKind::TextDelta { delta, .. } => {
                if let Ok(mut reg) = self.registry.lock() {
                    reg.turn_buffers
                        .entry(tid)
                        .or_default()
                        .assistant_text
                        .push_str(delta);
                }
            }
            ChatStreamEventKind::ReasoningDelta { delta, .. } => {
                if let Ok(mut reg) = self.registry.lock() {
                    reg.turn_buffers
                        .entry(tid)
                        .or_default()
                        .reasoning_text
                        .push_str(delta);
                }
            }
            ChatStreamEventKind::ToolCallOutput {
                turn_id,
                tool_call_id,
                chunk,
                cas_digest_hex,
                truncated,
                ..
            } => {
                let (preview, digest_hex, was_truncated) = self.append_cas_tee(
                    &runtime.config.state_dir,
                    turn_id,
                    tool_call_id,
                    chunk.as_bytes(),
                );
                *chunk = preview;
                *cas_digest_hex = digest_hex;
                *truncated = was_truncated;
            }
            ChatStreamEventKind::ApprovalRequired {
                approval_id,
                payload_blake3,
                ..
            } => {
                if let Ok(aid) = parse_uuid16(approval_id, "approval_id")
                    && let Some(digest) = decode_hex32(payload_blake3)
                {
                    let (batch_json, tool_idx) = self
                        .registry
                        .lock()
                        .ok()
                        .and_then(|r| {
                            r.turn_buffers
                                .get(&tid)
                                .map(|b| (b.pending_tool_batch_json.clone(), b.pending_tool_index))
                        })
                        .unwrap_or_else(|| ("[]".to_owned(), 0));
                    if let Ok(db) = runtime.kernel_db.lock() {
                        let _ = db.set_chat_turn_awaiting_approval(
                            tid,
                            aid,
                            digest,
                            &batch_json,
                            tool_idx,
                            now_ns.saturating_add(CHAT_APPROVAL_TTL_NS),
                            now_ns,
                        );
                    }
                }
            }
            ChatStreamEventKind::TurnCompleted {
                turn_index,
                model_id,
                ..
            } => {
                let buf = self
                    .registry
                    .lock()
                    .ok()
                    .and_then(|mut r| {
                        r.conn_by_turn.remove(&tid);
                        r.turn_buffers.remove(&tid)
                    })
                    .unwrap_or_default();
                if let Ok(db) = runtime.kernel_db.lock() {
                    let _ = db.complete_chat_turn(tid, None, now_ns);
                }
                let _ = runtime.append_live_turn_nodes(
                    sid,
                    *turn_index,
                    &buf.prompt_text,
                    &buf.assistant_text,
                    if buf.reasoning_text.is_empty() {
                        None
                    } else {
                        Some(buf.reasoning_text.as_str())
                    },
                    model_id,
                    now_ns,
                );
            }
            ChatStreamEventKind::TurnFailed { code, .. } => {
                if let Ok(mut reg) = self.registry.lock() {
                    reg.conn_by_turn.remove(&tid);
                    reg.turn_buffers.remove(&tid);
                }
                let code_str = serde_json::to_string(code)
                    .ok()
                    .map(|s| s.trim_matches('"').to_owned())
                    .unwrap_or_else(|| "provider_error".to_owned());
                if let Ok(db) = runtime.kernel_db.lock() {
                    let _ = db.complete_chat_turn(tid, Some(&code_str), now_ns);
                }
            }
            ChatStreamEventKind::TurnCancelled { .. } => {
                if let Ok(mut reg) = self.registry.lock() {
                    reg.conn_by_turn.remove(&tid);
                    reg.turn_buffers.remove(&tid);
                }
                if let Ok(db) = runtime.kernel_db.lock() {
                    let _ = db.cancel_chat_turn(tid, now_ns);
                }
            }
            _ => {}
        }

        self.events.publish_chat_event(&outbound_event);
        Ok(ChatWorkerEventResp { ack: true })
    }

    fn append_cas_tee(
        &self,
        state_dir: &Path,
        turn_id: &str,
        tool_call_id: &str,
        chunk: &[u8],
    ) -> (String, Option<String>, bool) {
        let mut truncated = false;
        let snapshot = if let Ok(mut reg) = self.registry.lock() {
            let entry = reg
                .cas_tees
                .entry((turn_id.to_owned(), tool_call_id.to_owned()))
                .or_default();
            let remaining = MAX_CHAT_CAS_TEE_BYTES.saturating_sub(entry.data.len());
            if chunk.len() > remaining {
                entry.data.extend_from_slice(&chunk[..remaining]);
                entry.truncated = true;
            } else {
                entry.data.extend_from_slice(chunk);
            }
            truncated = entry.truncated;
            entry.data.clone()
        } else {
            chunk.to_vec()
        };

        let digest_hex = write_chat_cas_blob(state_dir, &snapshot).ok();
        let preview_len = chunk.len().min(MAX_INLINE_OUTPUT_PREVIEW_BYTES);
        let preview_truncated = truncated || chunk.len() > MAX_INLINE_OUTPUT_PREVIEW_BYTES;
        let preview = String::from_utf8_lossy(&chunk[..preview_len]).into_owned();
        (preview, digest_hex, preview_truncated)
    }

    /// Non-blocking live prompt admission (`CMD_CHAT_PROMPT`, `0x0087`).
    pub async fn handle_live_chat_prompt(
        &self,
        runtime: &Arc<DaemonRuntime>,
        req: &ChatPromptReq,
    ) -> Result<ChatPromptResp, DaemonError> {
        if req.prompt.trim().is_empty() {
            return Err(DaemonError::BadRequest("prompt cannot be empty".to_owned()));
        }
        if req.prompt.len() > MAX_CHAT_PROMPT_INLINE_BYTES {
            return Err(DaemonError::BadRequest(
                "payload_too_large: prompt exceeds 48 KiB inline cap".to_owned(),
            ));
        }
        if req.btw {
            return Err(DaemonError::BadRequest(
                "not_implemented: /btw side queries land in a later wave".to_owned(),
            ));
        }
        let sid = parse_uuid16(&req.session_id, "session_id")?;
        let now_ns = SystemClock.now_ns();
        let (sess_repo_id, existing_nodes, active_opt, max_turn_opt) = {
            let db = runtime
                .kernel_db
                .lock()
                .map_err(|_| DaemonError::Store("kernel_db lock poisoned".to_owned()))?;
            let sess = db
                .get_chat_session(sid)
                .map_err(|e| DaemonError::Store(e.to_string()))?
                .ok_or_else(|| {
                    DaemonError::BadRequest(format!("session not found: {}", req.session_id))
                })?;
            let nodes = db
                .list_session_nodes(sid)
                .map_err(|e| DaemonError::Store(e.to_string()))?;
            let active = db
                .get_active_chat_turn(sid)
                .map_err(|e| DaemonError::Store(e.to_string()))?;
            let max_turn = db
                .max_chat_turn_index(sid)
                .map_err(|e| DaemonError::Store(e.to_string()))?;
            (sess.repo_id, nodes, active, max_turn)
        };
        if active_opt.is_some() {
            return Err(DaemonError::BadRequest(
                "turn_already_active: wait for or interrupt active turn".to_owned(),
            ));
        }
        let next_from_nodes = existing_nodes
            .last()
            .map(|n| n.turn_index.saturating_add(1))
            .unwrap_or(1);
        let next_from_turns = max_turn_opt.map(|t| t.saturating_add(1)).unwrap_or(1);
        let next_turn = next_from_nodes.max(next_from_turns);
        let turn_bytes = *uuid::Uuid::now_v7().as_bytes();
        let turn_id = uuid::Uuid::from_bytes(turn_bytes).to_string();
        let model_id = req.model_id.clone().unwrap_or_else(|| "default".to_owned());
        let backend_kind = req
            .backend_id
            .clone()
            .unwrap_or_else(|| "local:127.0.0.1:11434".to_owned());
        let agent_mode = normalize_agent_mode_alias(&req.agent_mode).to_owned();

        {
            let db = runtime
                .kernel_db
                .lock()
                .map_err(|_| DaemonError::Store("kernel_db lock poisoned".to_owned()))?;
            db.create_chat_turn(turn_bytes, sid, next_turn, &backend_kind, &model_id, now_ns)
                .map_err(|e| DaemonError::Store(e.to_string()))?;
        }

        if let Ok(mut reg) = self.registry.lock() {
            reg.turn_buffers.insert(
                turn_bytes,
                TurnBuffers {
                    prompt_text: req.prompt.clone(),
                    ..TurnBuffers::default()
                },
            );
        }

        let worktree_root = if !sess_repo_id.trim().is_empty() && Path::new(&sess_repo_id).is_dir()
        {
            sess_repo_id
        } else {
            runtime.config.workspace_root.to_string_lossy().into_owned()
        };
        let history_nodes: Vec<ChatNodeRecord> = existing_nodes
            .into_iter()
            .map(|r| runtime.to_chat_node_record_pub(r))
            .collect();

        let rt_bg = Arc::clone(runtime);
        let req_bg = req.clone();
        let turn_id_bg = turn_id.clone();
        let model_id_bg = model_id.clone();
        let worktree_bg = worktree_root.clone();
        let egress_str = format!("{:?}", runtime.axes.egress);
        tokio::spawn(async move {
            let worker = match rt_bg
                .chat
                .ensure_worktree_worker(&rt_bg, &worktree_bg)
                .await
            {
                Ok(w) => w,
                Err(e) => {
                    let tnow = SystemClock.now_ns();
                    if let Ok(db) = rt_bg.kernel_db.lock() {
                        let _ =
                            db.complete_chat_turn(turn_bytes, Some("backend_unavailable"), tnow);
                    }
                    rt_bg
                        .chat
                        .events
                        .publish_chat_event(&ChatStreamEventKind::TurnFailed {
                            turn_id: turn_id_bg,
                            code: ChatErrorCode::BackendUnavailable,
                            detail: e.to_string(),
                        });
                    return;
                }
            };
            if let Ok(mut reg) = rt_bg.chat.registry.lock() {
                reg.conn_by_turn.insert(turn_bytes, worker.conn_id);
            }
            let start_req = ChatWorkerTurnStartReq {
                session_id: req_bg.session_id,
                turn_id: turn_id_bg.clone(),
                turn_index: next_turn,
                worker_epoch: worker.worker_epoch,
                worktree_root: worktree_bg,
                prompt: req_bg.prompt,
                history_nodes,
                taint_lane: false,
                agent_mode,
                egress_tier: egress_str,
                backend_id: req_bg.backend_id,
                model_id: Some(model_id_bg),
                proxy_loopback_port: None,
                resume_pending_tool: None,
            };
            let res: Result<ChatWorkerTurnStartResp, DaemonError> = worker
                .call_json(CMD_CHAT_WORKER_TURN_START, &start_req)
                .await;
            if let Err(e) = res {
                let tnow = SystemClock.now_ns();
                if let Ok(db) = rt_bg.kernel_db.lock() {
                    let _ = db.complete_chat_turn(turn_bytes, Some("worker_crashed"), tnow);
                }
                rt_bg
                    .chat
                    .events
                    .publish_chat_event(&ChatStreamEventKind::TurnFailed {
                        turn_id: turn_id_bg,
                        code: ChatErrorCode::WorkerCrashed,
                        detail: e.to_string(),
                    });
            }
        });

        Ok(ChatPromptResp {
            session_id: req.session_id.clone(),
            inbox_id: None,
            delivery: req.delivery.as_str().to_owned(),
            btw: false,
            assistant_text: String::new(),
            turn_index: Some(next_turn),
            model_id,
            tainted: false,
            turn_id: Some(turn_id),
            status: Some("queued".to_owned()),
        })
    }

    /// Cancels an active turn in `chat_turns`, sends `0x0382`, and records audit interrupt.
    pub async fn handle_chat_interrupt_live(
        &self,
        runtime: &DaemonRuntime,
        req: &ChatInterruptReq,
    ) -> Result<bool, DaemonError> {
        let sid = parse_uuid16(&req.session_id, "session_id")?;
        let now_ns = SystemClock.now_ns();
        let target_row = {
            let db = runtime
                .kernel_db
                .lock()
                .map_err(|_| DaemonError::Store("kernel_db lock poisoned".to_owned()))?;
            if let Some(ref tid_str) = req.turn_id {
                let tid = parse_uuid16(tid_str, "turn_id")?;
                db.get_chat_turn(tid)
                    .map_err(|e| DaemonError::Store(e.to_string()))?
            } else {
                db.get_active_chat_turn(sid)
                    .map_err(|e| DaemonError::Store(e.to_string()))?
            }
        };
        if let Some(row) = target_row {
            if let Ok(db) = runtime.kernel_db.lock() {
                let _ = db.cancel_chat_turn(row.turn_id, now_ns);
            }
            let turn_id_str = uuid::Uuid::from_bytes(row.turn_id).to_string();
            let worker = self.registry.lock().ok().and_then(|r| {
                let cid = r.conn_by_turn.get(&row.turn_id)?;
                let root = r.root_by_conn.get(cid)?;
                r.workers_by_root.get(root).cloned()
            });
            if let Some(worker) = worker {
                let cancel_req = ChatWorkerCancelReq {
                    session_id: req.session_id.clone(),
                    turn_id: turn_id_str.clone(),
                    worker_epoch: worker.worker_epoch,
                };
                let _: Result<ChatWorkerCancelResp, DaemonError> =
                    worker.call_json(CMD_CHAT_WORKER_CANCEL, &cancel_req).await;
            }
            self.events
                .publish_chat_event(&ChatStreamEventKind::TurnCancelled {
                    turn_id: turn_id_str,
                    reason: "interrupted by operator".to_owned(),
                });
        }
        runtime.handle_chat_interrupt(&srx_proto::ChatSessionIdReq {
            session_id: req.session_id.clone(),
        })
    }

    /// Merges orchestration approvals with pending `AwaitingApproval` rows from `chat_turns`.
    pub fn handle_approval_list_merged(
        &self,
        runtime: &DaemonRuntime,
    ) -> Result<Vec<PendingApprovalRecord>, DaemonError> {
        let mut items = runtime.orch.approval_list()?;
        let pending = runtime
            .kernel_db
            .lock()
            .map_err(|_| DaemonError::Store("kernel_db lock poisoned".to_owned()))?
            .list_pending_chat_approvals()
            .map_err(|e| DaemonError::Store(e.to_string()))?;
        for row in pending {
            let Some(aid) = row.pending_approval_id else {
                continue;
            };
            let id_str = uuid::Uuid::from_bytes(aid).to_string();
            let sid_str = uuid::Uuid::from_bytes(row.session_id).to_string();
            items.push(PendingApprovalRecord {
                id: id_str,
                session_id: Some(sid_str),
                title: format!("chat tool approval (turn {})", row.turn_index),
                scope: "chat.tool".to_owned(),
                status: "pending".to_owned(),
                created_ns: row.created_ns,
                decided_ns: None,
                thread_id: Some(uuid::Uuid::from_bytes(row.turn_id).to_string()),
                action_digest: row.pending_payload_blake3.map(|d| hex_encode(&d)),
                action_risk: Some("Tier3".to_owned()),
                payload_blake3: row.pending_payload_blake3,
            });
        }
        Ok(items)
    }

    /// Routes `CMD_APPROVAL_DECIDE` (`0x0051`) to `chat_turns` (`0x0384`/resume) or `orch`.
    pub async fn handle_approval_decide_routed(
        &self,
        runtime: &DaemonRuntime,
        req: &ApprovalDecideReq,
    ) -> Result<PendingApprovalRecord, DaemonError> {
        let Ok(aid) = parse_uuid16(&req.approval_id, "approval_id") else {
            return runtime.orch.approval_decide(req);
        };
        let now_ns = SystemClock.now_ns();
        let outcome = runtime
            .kernel_db
            .lock()
            .map_err(|_| DaemonError::Store("kernel_db lock poisoned".to_owned()))?
            .resolve_chat_turn_approval(aid, req.allow, req.payload_blake3, now_ns)
            .map_err(|e| DaemonError::Store(e.to_string()))?;
        match outcome {
            ChatTurnApprovalOutcome::NotFound => runtime.orch.approval_decide(req),
            ChatTurnApprovalOutcome::StateConflict { current_state } => Err(
                DaemonError::BadRequest(format!("turn_state_conflict: {current_state:?}")),
            ),
            ChatTurnApprovalOutcome::Expired => {
                Err(DaemonError::BadRequest("approval_expired".to_owned()))
            }
            ChatTurnApprovalOutcome::PayloadDigestMismatch => Err(DaemonError::BadRequest(
                "tool_preimage_drift: payload_blake3 mismatch".to_owned(),
            )),
            ChatTurnApprovalOutcome::Applied(row) => {
                let row: ChatTurnRow = *row;
                let turn_id_str = uuid::Uuid::from_bytes(row.turn_id).to_string();
                let sid_str = uuid::Uuid::from_bytes(row.session_id).to_string();
                let digest_hex = req
                    .payload_blake3
                    .map(|d| hex_encode(&d))
                    .unwrap_or_default();
                let worker_opt = self.registry.lock().ok().and_then(|r| {
                    let cid = r.conn_by_turn.get(&row.turn_id)?;
                    let root = r.root_by_conn.get(cid)?;
                    r.workers_by_root.get(root).cloned()
                });
                if let Some(worker) = worker_opt {
                    let decide = ChatWorkerApprovalDecisionReq {
                        session_id: sid_str.clone(),
                        turn_id: turn_id_str.clone(),
                        approval_id: req.approval_id.clone(),
                        tool_call_id: String::new(),
                        allow: req.allow,
                        allow_session: req.allow_session.unwrap_or(false),
                        payload_blake3: digest_hex,
                    };
                    let _: Result<ChatWorkerApprovalDecisionResp, DaemonError> = worker
                        .call_json(CMD_CHAT_WORKER_APPROVAL_DECISION, &decide)
                        .await;
                } else {
                    let wt = runtime.config.workspace_root.to_string_lossy().into_owned();
                    if let Ok(worker) = self.ensure_worktree_worker(runtime, &wt).await {
                        let start_req = ChatWorkerTurnStartReq {
                            session_id: sid_str.clone(),
                            turn_id: turn_id_str.clone(),
                            turn_index: row.turn_index,
                            worker_epoch: worker.worker_epoch,
                            worktree_root: wt,
                            prompt: String::new(),
                            history_nodes: Vec::new(),
                            taint_lane: false,
                            agent_mode: "Build".to_owned(),
                            egress_tier: format!("{:?}", runtime.axes.egress),
                            backend_id: Some(row.backend_kind.clone()),
                            model_id: Some(row.model_id.clone()),
                            proxy_loopback_port: None,
                            resume_pending_tool: Some(ChatWorkerPendingToolResume {
                                approval_id: req.approval_id.clone(),
                                tool_call_id: String::new(),
                                allow: req.allow,
                                allow_session: req.allow_session.unwrap_or(false),
                                payload_blake3: digest_hex,
                                pending_tool_batch_json: row
                                    .pending_tool_batch_json
                                    .unwrap_or_else(|| "[]".to_owned()),
                                pending_tool_index: row.pending_tool_index.unwrap_or(0),
                            }),
                        };
                        let _: Result<ChatWorkerTurnStartResp, DaemonError> = worker
                            .call_json(CMD_CHAT_WORKER_TURN_START, &start_req)
                            .await;
                    }
                }
                Ok(PendingApprovalRecord {
                    id: req.approval_id.clone(),
                    session_id: Some(sid_str),
                    title: format!("chat tool approval (turn {})", row.turn_index),
                    scope: "chat.tool".to_owned(),
                    status: if req.allow { "allowed" } else { "denied" }.to_owned(),
                    created_ns: row.created_ns,
                    decided_ns: Some(now_ns),
                    thread_id: Some(turn_id_str),
                    action_digest: req.payload_blake3.map(|d| hex_encode(&d)),
                    action_risk: Some("Tier3".to_owned()),
                    payload_blake3: req.payload_blake3,
                })
            }
        }
    }

    /// Dispatches a shadow-Git revert RPC (`0x0386`) to the worktree's worker.
    pub async fn dispatch_worker_revert(
        &self,
        runtime: &DaemonRuntime,
        worktree_root: &str,
        req: &ChatWorkerRevertReq,
    ) -> Result<ChatWorkerRevertResp, DaemonError> {
        let worker = self.ensure_worktree_worker(runtime, worktree_root).await?;
        worker
            .call_json(srx_proto::CMD_CHAT_WORKER_REVERT, req)
            .await
    }
}

fn pick_lru_eviction(reg: &ChatRegistry) -> Option<String> {
    reg.workers_by_root
        .iter()
        .min_by_key(|(_, h)| h.last_active_at())
        .map(|(root, _)| root.clone())
}

fn canonicalize_worktree_key(raw: &str) -> String {
    std::fs::canonicalize(raw)
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_else(|_| raw.to_owned())
}

fn parse_uuid16(raw: &str, label: &str) -> Result<[u8; 16], DaemonError> {
    let parsed = uuid::Uuid::parse_str(raw.trim())
        .map_err(|e| DaemonError::BadRequest(format!("invalid {label}: {e}")))?;
    Ok(*parsed.as_bytes())
}

fn extract_req_id(ext_bytes: &[u8]) -> Option<u64> {
    if ext_bytes.is_empty() {
        return None;
    }
    let entries = decode_ext_tlv(ext_bytes, &[EXT_TAG_REQ_ID]).ok()?;
    let entry = entries.into_iter().find(|e| e.tag == EXT_TAG_REQ_ID)?;
    let arr: [u8; 8] = entry.value.as_slice().try_into().ok()?;
    Some(u64::from_le_bytes(arr))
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

fn hex_encode(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

/// Writes one `chat-cas` blob with owner-only `0o600` permissions (Unix) and returns its BLAKE3 hex.
pub fn write_chat_cas_blob(state_dir: &Path, bytes: &[u8]) -> Result<String, DaemonError> {
    let dir: PathBuf = state_dir.join("chat-cas");
    std::fs::create_dir_all(&dir).map_err(|e| DaemonError::Io(format!("mkdir chat-cas: {e}")))?;
    let capped = if bytes.len() > MAX_CHAT_CAS_TEE_BYTES {
        &bytes[..MAX_CHAT_CAS_TEE_BYTES]
    } else {
        bytes
    };
    let digest = blake3::hash(capped).to_hex().to_string();
    let path = dir.join(&digest);
    if !path.exists() {
        let mut opts = std::fs::OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        match opts.open(&path) {
            Ok(mut file) => {
                file.write_all(capped)
                    .map_err(|e| DaemonError::Io(format!("write chat-cas: {e}")))?;
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(DaemonError::Io(format!("open chat-cas: {e}"))),
        }
    }
    Ok(digest)
}
