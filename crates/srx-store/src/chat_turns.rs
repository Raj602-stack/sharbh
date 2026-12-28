//! Persistence and atomic CAS transitions for `KERNEL_V14` `chat_turns` (`CHAT_STREAM_V1`).

use crate::KernelStore;
use rusqlite::{OptionalExtension, Row, TransactionBehavior, params};
use srx_kernel::KernelError;

/// Lifecycle state stored in `chat_turns.state`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ChatTurnState {
    Queued,
    Running,
    AwaitingApproval,
    ToolExecuting,
    Completed,
    Failed,
    Cancelled,
}

impl ChatTurnState {
    /// Returns the canonical SQLite `CHECK` string for this state.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Queued => "Queued",
            Self::Running => "Running",
            Self::AwaitingApproval => "AwaitingApproval",
            Self::ToolExecuting => "ToolExecuting",
            Self::Completed => "Completed",
            Self::Failed => "Failed",
            Self::Cancelled => "Cancelled",
        }
    }

    /// Parses a canonical SQLite state string.
    pub fn parse(raw: &str) -> Result<Self, KernelError> {
        match raw {
            "Queued" => Ok(Self::Queued),
            "Running" => Ok(Self::Running),
            "AwaitingApproval" => Ok(Self::AwaitingApproval),
            "ToolExecuting" => Ok(Self::ToolExecuting),
            "Completed" => Ok(Self::Completed),
            "Failed" => Ok(Self::Failed),
            "Cancelled" => Ok(Self::Cancelled),
            other => Err(KernelError::Storage(format!(
                "invalid chat_turns.state '{other}'"
            ))),
        }
    }

    /// Returns `true` when this state occupies the partial unique active-turn index.
    pub const fn is_active(self) -> bool {
        matches!(
            self,
            Self::Queued | Self::Running | Self::AwaitingApproval | Self::ToolExecuting
        )
    }
}

/// Strongly typed row projected from `chat_turns`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChatTurnRow {
    pub turn_id: [u8; 16],
    pub session_id: [u8; 16],
    pub turn_index: u32,
    pub worker_epoch: u64,
    pub state: ChatTurnState,
    pub error_code: Option<String>,
    pub backend_kind: String,
    pub model_id: String,
    pub pre_ghost_id: Option<[u8; 16]>,
    pub post_ghost_id: Option<[u8; 16]>,
    pub oid_algo: u8,
    pub pre_tree_oid: Option<[u8; 32]>,
    pub post_tree_oid: Option<[u8; 32]>,
    pub excluded_files_json: String,
    pub pending_approval_id: Option<[u8; 16]>,
    pub pending_payload_blake3: Option<[u8; 32]>,
    pub pending_tool_batch_json: Option<String>,
    pub pending_tool_index: Option<u32>,
    pub approval_expires_ns: Option<i64>,
    pub created_ns: i64,
    pub updated_ns: i64,
}

/// Outcome of an atomic approval decision against `chat_turns`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChatTurnApprovalOutcome {
    Applied(Box<ChatTurnRow>),
    NotFound,
    StateConflict { current_state: ChatTurnState },
    Expired,
    PayloadDigestMismatch,
}

/// Summary returned by [`KernelStore::reconcile_chat_turns_on_startup`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ChatTurnRecoveryReport {
    pub crashed_turns: Vec<[u8; 16]>,
    pub expired_approvals: Vec<[u8; 16]>,
    pub retained_pending_approvals: usize,
}

const SELECT_CHAT_TURN_COLS: &str = "turn_id, session_id, turn_index, worker_epoch, state, error_code, backend_kind, model_id, pre_ghost_id, post_ghost_id, oid_algo, pre_tree_oid, post_tree_oid, excluded_files_json, pending_approval_id, pending_payload_blake3, pending_tool_batch_json, pending_tool_index, approval_expires_ns, created_ns, updated_ns";

fn blob_to_array<const N: usize>(bytes: Vec<u8>, col: &str) -> rusqlite::Result<[u8; N]> {
    bytes.try_into().map_err(|_| {
        rusqlite::Error::FromSqlConversionFailure(
            0,
            rusqlite::types::Type::Blob,
            Box::new(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                format!("column {col} must be exactly {N} bytes"),
            )),
        )
    })
}

fn opt_blob_to_array<const N: usize>(
    bytes: Option<Vec<u8>>,
    col: &str,
) -> rusqlite::Result<Option<[u8; N]>> {
    bytes.map(|b| blob_to_array::<N>(b, col)).transpose()
}

fn map_chat_turn_row(row: &Row<'_>) -> rusqlite::Result<ChatTurnRow> {
    let state_raw: String = row.get(4)?;
    let state = ChatTurnState::parse(&state_raw).map_err(|e| {
        rusqlite::Error::FromSqlConversionFailure(
            4,
            rusqlite::types::Type::Text,
            Box::new(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                e.to_string(),
            )),
        )
    })?;
    let turn_index_i64: i64 = row.get(2)?;
    let worker_epoch_i64: i64 = row.get(3)?;
    let oid_algo_i64: i64 = row.get(10)?;
    let pending_tool_index_i64: Option<i64> = row.get(17)?;
    Ok(ChatTurnRow {
        turn_id: blob_to_array(row.get(0)?, "turn_id")?,
        session_id: blob_to_array(row.get(1)?, "session_id")?,
        turn_index: u32::try_from(turn_index_i64).unwrap_or(0),
        worker_epoch: u64::try_from(worker_epoch_i64).unwrap_or(0),
        state,
        error_code: row.get(5)?,
        backend_kind: row.get(6)?,
        model_id: row.get(7)?,
        pre_ghost_id: opt_blob_to_array(row.get(8)?, "pre_ghost_id")?,
        post_ghost_id: opt_blob_to_array(row.get(9)?, "post_ghost_id")?,
        oid_algo: u8::try_from(oid_algo_i64).unwrap_or(1),
        pre_tree_oid: opt_blob_to_array(row.get(11)?, "pre_tree_oid")?,
        post_tree_oid: opt_blob_to_array(row.get(12)?, "post_tree_oid")?,
        excluded_files_json: row.get(13)?,
        pending_approval_id: opt_blob_to_array(row.get(14)?, "pending_approval_id")?,
        pending_payload_blake3: opt_blob_to_array(row.get(15)?, "pending_payload_blake3")?,
        pending_tool_batch_json: row.get(16)?,
        pending_tool_index: pending_tool_index_i64.and_then(|v| u32::try_from(v).ok()),
        approval_expires_ns: row.get(18)?,
        created_ns: row.get(19)?,
        updated_ns: row.get(20)?,
    })
}

fn fetch_chat_turn(
    conn: &rusqlite::Connection,
    turn_id: [u8; 16],
) -> Result<Option<ChatTurnRow>, KernelError> {
    let sql = format!("SELECT {SELECT_CHAT_TURN_COLS} FROM chat_turns WHERE turn_id = ?1");
    conn.query_row(&sql, params![turn_id.as_slice()], map_chat_turn_row)
        .optional()
        .map_err(|e| KernelError::Storage(format!("fetch chat_turn failed: {e}")))
}

impl KernelStore {
    /// Inserts one new `Queued` row into `chat_turns`, enforcing active-session uniqueness.
    #[allow(clippy::too_many_arguments)]
    pub fn create_chat_turn(
        &self,
        turn_id: [u8; 16],
        session_id: [u8; 16],
        turn_index: u32,
        backend_kind: &str,
        model_id: &str,
        now_ns: i64,
    ) -> Result<ChatTurnRow, KernelError> {
        let conn = self
            .conn
            .lock()
            .map_err(|_| KernelError::Storage("kernel db mutex poisoned".to_owned()))?;
        conn.execute(
            "INSERT INTO chat_turns (
                turn_id, session_id, turn_index, worker_epoch, state, backend_kind, model_id,
                created_ns, updated_ns
             ) VALUES (?1, ?2, ?3, 0, 'Queued', ?4, ?5, ?6, ?6)",
            params![
                turn_id.as_slice(),
                session_id.as_slice(),
                i64::from(turn_index),
                backend_kind,
                model_id,
                now_ns,
            ],
        )
        .map_err(|e| KernelError::Storage(format!("insert chat_turn failed: {e}")))?;
        fetch_chat_turn(&conn, turn_id)?
            .ok_or_else(|| KernelError::Storage("inserted chat_turn missing on reload".to_owned()))
    }

    /// Loads one `chat_turns` row by `turn_id`.
    pub fn get_chat_turn(&self, turn_id: [u8; 16]) -> Result<Option<ChatTurnRow>, KernelError> {
        let conn = self
            .conn
            .lock()
            .map_err(|_| KernelError::Storage("kernel db mutex poisoned".to_owned()))?;
        fetch_chat_turn(&conn, turn_id)
    }

    /// Returns the highest `turn_index` recorded in `chat_turns` for `session_id`, if any.
    pub fn max_chat_turn_index(&self, session_id: [u8; 16]) -> Result<Option<u32>, KernelError> {
        let conn = self
            .conn
            .lock()
            .map_err(|_| KernelError::Storage("kernel db mutex poisoned".to_owned()))?;
        let val: Option<i64> = conn
            .query_row(
                "SELECT MAX(turn_index) FROM chat_turns WHERE session_id = ?1",
                params![session_id.as_slice()],
                |row| row.get(0),
            )
            .map_err(|e| KernelError::Storage(format!("max_chat_turn_index failed: {e}")))?;
        Ok(val.and_then(|v| u32::try_from(v).ok()))
    }

    /// Loads the active (`Queued`, `Running`, `AwaitingApproval`, or `ToolExecuting`) turn for `session_id`.
    pub fn get_active_chat_turn(
        &self,
        session_id: [u8; 16],
    ) -> Result<Option<ChatTurnRow>, KernelError> {
        let conn = self
            .conn
            .lock()
            .map_err(|_| KernelError::Storage("kernel db mutex poisoned".to_owned()))?;
        let sql = format!(
            "SELECT {SELECT_CHAT_TURN_COLS} FROM chat_turns
             WHERE session_id = ?1
               AND state IN ('Queued','Running','AwaitingApproval','ToolExecuting')"
        );
        conn.query_row(&sql, params![session_id.as_slice()], map_chat_turn_row)
            .optional()
            .map_err(|e| KernelError::Storage(format!("get_active_chat_turn failed: {e}")))
    }

    /// Transitions a `Queued` turn to `Running` and records its `worker_epoch`.
    pub fn mark_chat_turn_running(
        &self,
        turn_id: [u8; 16],
        worker_epoch: u64,
        now_ns: i64,
    ) -> Result<bool, KernelError> {
        let epoch_i64 = i64::try_from(worker_epoch)
            .map_err(|_| KernelError::Storage("worker_epoch exceeds i64::MAX".to_owned()))?;
        let conn = self
            .conn
            .lock()
            .map_err(|_| KernelError::Storage("kernel db mutex poisoned".to_owned()))?;
        let changed = conn
            .execute(
                "UPDATE chat_turns
                 SET state = 'Running', worker_epoch = ?2, updated_ns = ?3
                 WHERE turn_id = ?1 AND state = 'Queued'",
                params![turn_id.as_slice(), epoch_i64, now_ns],
            )
            .map_err(|e| KernelError::Storage(format!("mark_chat_turn_running failed: {e}")))?;
        Ok(changed == 1)
    }

    /// Transitions a `Running` turn into `AwaitingApproval` and stores its approval payload.
    #[allow(clippy::too_many_arguments)]
    pub fn set_chat_turn_awaiting_approval(
        &self,
        turn_id: [u8; 16],
        approval_id: [u8; 16],
        payload_blake3: [u8; 32],
        pending_tool_batch_json: &str,
        pending_tool_index: u32,
        approval_expires_ns: i64,
        now_ns: i64,
    ) -> Result<bool, KernelError> {
        let conn = self
            .conn
            .lock()
            .map_err(|_| KernelError::Storage("kernel db mutex poisoned".to_owned()))?;
        let changed = conn
            .execute(
                "UPDATE chat_turns
                 SET state = 'AwaitingApproval',
                     pending_approval_id = ?2,
                     pending_payload_blake3 = ?3,
                     pending_tool_batch_json = ?4,
                     pending_tool_index = ?5,
                     approval_expires_ns = ?6,
                     updated_ns = ?7
                 WHERE turn_id = ?1 AND state = 'Running'",
                params![
                    turn_id.as_slice(),
                    approval_id.as_slice(),
                    payload_blake3.as_slice(),
                    pending_tool_batch_json,
                    i64::from(pending_tool_index),
                    approval_expires_ns,
                    now_ns,
                ],
            )
            .map_err(|e| {
                KernelError::Storage(format!("set_chat_turn_awaiting_approval failed: {e}"))
            })?;
        Ok(changed == 1)
    }

    /// Atomically resolves a pending chat approval inside one `BEGIN IMMEDIATE` transaction.
    pub fn resolve_chat_turn_approval(
        &self,
        approval_id: [u8; 16],
        allow: bool,
        expected_payload_blake3: Option<[u8; 32]>,
        now_ns: i64,
    ) -> Result<ChatTurnApprovalOutcome, KernelError> {
        let mut conn = self
            .conn
            .lock()
            .map_err(|_| KernelError::Storage("kernel db mutex poisoned".to_owned()))?;
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|e| KernelError::Storage(format!("approval tx begin failed: {e}")))?;

        let sql = format!(
            "SELECT {SELECT_CHAT_TURN_COLS} FROM chat_turns WHERE pending_approval_id = ?1"
        );
        let Some(row) = tx
            .query_row(&sql, params![approval_id.as_slice()], map_chat_turn_row)
            .optional()
            .map_err(|e| KernelError::Storage(format!("select pending approval failed: {e}")))?
        else {
            return Ok(ChatTurnApprovalOutcome::NotFound);
        };

        if row.state != ChatTurnState::AwaitingApproval {
            return Ok(ChatTurnApprovalOutcome::StateConflict {
                current_state: row.state,
            });
        }
        if let Some(expires_ns) = row.approval_expires_ns
            && now_ns > expires_ns
        {
            return Ok(ChatTurnApprovalOutcome::Expired);
        }
        if let Some(expected) = expected_payload_blake3
            && row.pending_payload_blake3 != Some(expected)
        {
            return Ok(ChatTurnApprovalOutcome::PayloadDigestMismatch);
        }

        let next_state = if allow {
            ChatTurnState::ToolExecuting
        } else {
            ChatTurnState::Running
        };
        tx.execute(
            "UPDATE chat_turns
             SET state = ?2,
                 pending_approval_id = NULL,
                 pending_payload_blake3 = NULL,
                 approval_expires_ns = NULL,
                 updated_ns = ?3
             WHERE turn_id = ?1",
            params![row.turn_id.as_slice(), next_state.as_str(), now_ns],
        )
        .map_err(|e| KernelError::Storage(format!("resolve approval update failed: {e}")))?;

        let updated = fetch_chat_turn(&tx, row.turn_id)?
            .ok_or_else(|| KernelError::Storage("updated chat_turn missing in tx".to_owned()))?;
        tx.commit()
            .map_err(|e| KernelError::Storage(format!("approval tx commit failed: {e}")))?;
        Ok(ChatTurnApprovalOutcome::Applied(Box::new(updated)))
    }

    /// Atomically cancels an active turn inside one `BEGIN IMMEDIATE` transaction.
    pub fn cancel_chat_turn(
        &self,
        turn_id: [u8; 16],
        now_ns: i64,
    ) -> Result<ChatTurnApprovalOutcome, KernelError> {
        let mut conn = self
            .conn
            .lock()
            .map_err(|_| KernelError::Storage("kernel db mutex poisoned".to_owned()))?;
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|e| KernelError::Storage(format!("cancel tx begin failed: {e}")))?;

        let Some(row) = fetch_chat_turn(&tx, turn_id)? else {
            return Ok(ChatTurnApprovalOutcome::NotFound);
        };
        if !row.state.is_active() {
            return Ok(ChatTurnApprovalOutcome::StateConflict {
                current_state: row.state,
            });
        }
        tx.execute(
            "UPDATE chat_turns
             SET state = 'Cancelled',
                 pending_approval_id = NULL,
                 pending_payload_blake3 = NULL,
                 pending_tool_batch_json = NULL,
                 pending_tool_index = NULL,
                 approval_expires_ns = NULL,
                 updated_ns = ?2
             WHERE turn_id = ?1",
            params![turn_id.as_slice(), now_ns],
        )
        .map_err(|e| KernelError::Storage(format!("cancel chat_turn update failed: {e}")))?;

        let updated = fetch_chat_turn(&tx, turn_id)?
            .ok_or_else(|| KernelError::Storage("cancelled chat_turn missing in tx".to_owned()))?;
        tx.commit()
            .map_err(|e| KernelError::Storage(format!("cancel tx commit failed: {e}")))?;
        Ok(ChatTurnApprovalOutcome::Applied(Box::new(updated)))
    }

    /// Transitions an active turn to `Completed` or `Failed` and clears pending approval fields.
    pub fn complete_chat_turn(
        &self,
        turn_id: [u8; 16],
        error_code: Option<&str>,
        now_ns: i64,
    ) -> Result<bool, KernelError> {
        let next_state = if error_code.is_some() {
            ChatTurnState::Failed
        } else {
            ChatTurnState::Completed
        };
        let conn = self
            .conn
            .lock()
            .map_err(|_| KernelError::Storage("kernel db mutex poisoned".to_owned()))?;
        let changed = conn
            .execute(
                "UPDATE chat_turns
                 SET state = ?2,
                     error_code = ?3,
                     pending_approval_id = NULL,
                     pending_payload_blake3 = NULL,
                     pending_tool_batch_json = NULL,
                     pending_tool_index = NULL,
                     approval_expires_ns = NULL,
                     updated_ns = ?4
                 WHERE turn_id = ?1
                   AND state IN ('Queued','Running','AwaitingApproval','ToolExecuting')",
                params![turn_id.as_slice(), next_state.as_str(), error_code, now_ns],
            )
            .map_err(|e| KernelError::Storage(format!("complete_chat_turn failed: {e}")))?;
        Ok(changed == 1)
    }

    /// Records shadow-Git checkpoint metadata (`oid_algo`, `pre/post` tree OIDs, and excluded files).
    #[allow(clippy::too_many_arguments)]
    pub fn record_chat_turn_checkpoint(
        &self,
        turn_id: [u8; 16],
        pre_ghost_id: Option<[u8; 16]>,
        post_ghost_id: Option<[u8; 16]>,
        oid_algo: u8,
        pre_tree_oid: Option<[u8; 32]>,
        post_tree_oid: Option<[u8; 32]>,
        excluded_files_json: &str,
        now_ns: i64,
    ) -> Result<bool, KernelError> {
        let conn = self
            .conn
            .lock()
            .map_err(|_| KernelError::Storage("kernel db mutex poisoned".to_owned()))?;
        let changed = conn
            .execute(
                "UPDATE chat_turns
                 SET pre_ghost_id = COALESCE(?2, pre_ghost_id),
                     post_ghost_id = COALESCE(?3, post_ghost_id),
                     oid_algo = ?4,
                     pre_tree_oid = COALESCE(?5, pre_tree_oid),
                     post_tree_oid = COALESCE(?6, post_tree_oid),
                     excluded_files_json = ?7,
                     updated_ns = ?8
                 WHERE turn_id = ?1",
                params![
                    turn_id.as_slice(),
                    pre_ghost_id.as_ref().map(|b| b.as_slice()),
                    post_ghost_id.as_ref().map(|b| b.as_slice()),
                    i64::from(oid_algo),
                    pre_tree_oid.as_ref().map(|b| b.as_slice()),
                    post_tree_oid.as_ref().map(|b| b.as_slice()),
                    excluded_files_json,
                    now_ns,
                ],
            )
            .map_err(|e| {
                KernelError::Storage(format!("record_chat_turn_checkpoint failed: {e}"))
            })?;
        Ok(changed == 1)
    }

    /// Lists all `AwaitingApproval` chat turns ordered oldest-first.
    pub fn list_pending_chat_approvals(&self) -> Result<Vec<ChatTurnRow>, KernelError> {
        let conn = self
            .conn
            .lock()
            .map_err(|_| KernelError::Storage("kernel db mutex poisoned".to_owned()))?;
        let sql = format!(
            "SELECT {SELECT_CHAT_TURN_COLS} FROM chat_turns
             WHERE state = 'AwaitingApproval'
             ORDER BY created_ns ASC"
        );
        let mut stmt = conn
            .prepare(&sql)
            .map_err(|e| KernelError::Storage(format!("prepare pending approvals: {e}")))?;
        let rows = stmt
            .query_map([], map_chat_turn_row)
            .map_err(|e| KernelError::Storage(format!("query pending approvals: {e}")))?;
        let mut out = Vec::new();
        for row in rows {
            out.push(
                row.map_err(|e| KernelError::Storage(format!("read pending approval row: {e}")))?,
            );
        }
        Ok(out)
    }

    /// Recovers `chat_turns` on `srxd` startup inside one `BEGIN IMMEDIATE` transaction.
    ///
    /// Marks `Running` and `ToolExecuting` rows `Failed` (`worker_crashed`), expires stale
    /// `AwaitingApproval` rows (`approval_expired`), and retains unexpired approvals.
    pub fn reconcile_chat_turns_on_startup(
        &self,
        now_ns: i64,
    ) -> Result<ChatTurnRecoveryReport, KernelError> {
        let mut conn = self
            .conn
            .lock()
            .map_err(|_| KernelError::Storage("kernel db mutex poisoned".to_owned()))?;
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|e| KernelError::Storage(format!("reconcile tx begin failed: {e}")))?;

        let mut report = ChatTurnRecoveryReport::default();

        {
            let mut stmt = tx
                .prepare(
                    "SELECT turn_id FROM chat_turns WHERE state IN ('Running','ToolExecuting')",
                )
                .map_err(|e| KernelError::Storage(format!("prepare crashed turns: {e}")))?;
            let rows = stmt
                .query_map([], |r| blob_to_array::<16>(r.get(0)?, "turn_id"))
                .map_err(|e| KernelError::Storage(format!("query crashed turns: {e}")))?;
            for row in rows {
                report
                    .crashed_turns
                    .push(row.map_err(|e| KernelError::Storage(format!("read crashed id: {e}")))?);
            }
        }
        if !report.crashed_turns.is_empty() {
            tx.execute(
                "UPDATE chat_turns
                 SET state = 'Failed',
                     error_code = 'worker_crashed',
                     pending_approval_id = NULL,
                     pending_payload_blake3 = NULL,
                     pending_tool_batch_json = NULL,
                     pending_tool_index = NULL,
                     approval_expires_ns = NULL,
                     updated_ns = ?1
                 WHERE state IN ('Running','ToolExecuting')",
                params![now_ns],
            )
            .map_err(|e| KernelError::Storage(format!("update crashed turns failed: {e}")))?;
        }

        {
            let mut stmt = tx
                .prepare(
                    "SELECT turn_id FROM chat_turns
                     WHERE state = 'AwaitingApproval'
                       AND approval_expires_ns IS NOT NULL
                       AND approval_expires_ns < ?1",
                )
                .map_err(|e| KernelError::Storage(format!("prepare expired approvals: {e}")))?;
            let rows = stmt
                .query_map(params![now_ns], |r| {
                    blob_to_array::<16>(r.get(0)?, "turn_id")
                })
                .map_err(|e| KernelError::Storage(format!("query expired approvals: {e}")))?;
            for row in rows {
                report
                    .expired_approvals
                    .push(row.map_err(|e| KernelError::Storage(format!("read expired id: {e}")))?);
            }
        }
        if !report.expired_approvals.is_empty() {
            tx.execute(
                "UPDATE chat_turns
                 SET state = 'Failed',
                     error_code = 'approval_expired',
                     pending_approval_id = NULL,
                     pending_payload_blake3 = NULL,
                     pending_tool_batch_json = NULL,
                     pending_tool_index = NULL,
                     approval_expires_ns = NULL,
                     updated_ns = ?1
                 WHERE state = 'AwaitingApproval'
                   AND approval_expires_ns IS NOT NULL
                   AND approval_expires_ns < ?1",
                params![now_ns],
            )
            .map_err(|e| KernelError::Storage(format!("update expired approvals failed: {e}")))?;
        }

        let retained: i64 = tx
            .query_row(
                "SELECT COUNT(*) FROM chat_turns WHERE state = 'AwaitingApproval'",
                [],
                |r| r.get(0),
            )
            .map_err(|e| KernelError::Storage(format!("count retained approvals: {e}")))?;
        report.retained_pending_approvals = usize::try_from(retained).unwrap_or(0);

        tx.commit()
            .map_err(|e| KernelError::Storage(format!("reconcile tx commit failed: {e}")))?;
        Ok(report)
    }
}
