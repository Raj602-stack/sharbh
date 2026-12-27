//! Shadow-Git disk revert bridge (`CMD_CHAT_REVERT`, `0x008C` -> `0x0386`).

use crate::{DaemonError, DaemonRuntime};
use srx_proto::{ChatRevertReq, ChatRevertResp, ChatWorkerRevertReq};
use std::path::Path;

/// Dispatches `0x0386` when the session's target turn holds a `pre_ghost_id`; otherwise uses
/// the existing in-memory/SQLite `handle_chat_revert` flow.
pub async fn handle_live_chat_revert(
    runtime: &DaemonRuntime,
    req: &ChatRevertReq,
) -> Result<ChatRevertResp, DaemonError> {
    let sid = uuid::Uuid::parse_str(req.session_id.trim())
        .map(|u| *u.as_bytes())
        .map_err(|e| DaemonError::BadRequest(format!("invalid session_id: {e}")))?;
    let ghost_meta = {
        let db = runtime
            .kernel_db
            .lock()
            .map_err(|_| DaemonError::Store("kernel_db lock poisoned".to_owned()))?;
        let sess = db.get_chat_session(sid).ok().flatten();
        let active = db.get_active_chat_turn(sid).ok().flatten();
        match (sess, active) {
            (Some(s), Some(t)) if t.pre_ghost_id.is_some() => {
                let wt = if !s.repo_id.trim().is_empty() && Path::new(&s.repo_id).is_dir() {
                    s.repo_id
                } else {
                    runtime.config.workspace_root.to_string_lossy().into_owned()
                };
                Some((
                    wt,
                    t.turn_id,
                    t.pre_ghost_id.unwrap_or([0u8; 16]),
                    t.pre_tree_oid,
                    t.excluded_files_json,
                ))
            }
            _ => None,
        }
    };

    if let Some((wt, turn_id, pre_ghost, pre_tree_oid, excluded_json)) = ghost_meta {
        let excluded: Vec<String> = serde_json::from_str(&excluded_json).unwrap_or_default();
        let worker_req = ChatWorkerRevertReq {
            session_id: req.session_id.clone(),
            turn_id: uuid::Uuid::from_bytes(turn_id).to_string(),
            worktree_root: wt.clone(),
            target_checkpoint_id: uuid::Uuid::from_bytes(pre_ghost).to_string(),
            expected_tree_oid_hex: pre_tree_oid.map(|o| {
                const HEX: &[u8; 16] = b"0123456789abcdef";
                let mut s = String::with_capacity(64);
                for &b in &o {
                    s.push(HEX[(b >> 4) as usize] as char);
                    s.push(HEX[(b & 0x0f) as usize] as char);
                }
                s
            }),
            excluded_files: excluded,
        };
        let worker_resp = runtime
            .chat
            .dispatch_worker_revert(runtime, &wt, &worker_req)
            .await?;
        let mut resp = runtime.handle_chat_revert(req)?;
        resp.restored_files = worker_resp.restored_files;
        resp.excluded_files = worker_resp.excluded_files;
        return Ok(resp);
    }

    runtime.handle_chat_revert(req)
}
