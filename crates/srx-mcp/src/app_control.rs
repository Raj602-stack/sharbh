//! Policy-gated first-party app-control MCP server (`srx-app-control`).
//!
//! Replaces unrestricted self-steering app-control relays with bounded schemas,
//! `TrustRank` non-amplification, `SafetyCapsuleLock` key protection, single-hop
//! `Cedar` evaluation, secret scrubbing, and an auditable receipt ring.

use crate::policy::{
    McpError, McpToolEntry, ToolStub, compute_schema_digest, scrub_mcp_json_value,
};
use crate::skill::validate_skill_id;
use crate::wire::{
    JsonRpcRequest, JsonRpcResponse, MAX_JSON_NESTING_DEPTH, McpMethod, check_json_depth,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use srx_policy::{PolicyContext, PolicyEngine, PolicyRequest, PolicyVerdict};
use srx_proto::{
    ActionRisk, AgentMode, AutonomyMode, EgressTier, SandboxTier, SessionId, SurfaceKind,
    TrustRank, is_invisible_format,
};
use std::collections::{BTreeMap, VecDeque};
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

/// Canonical server identifier for the built-in app-control MCP server.
pub const APP_CONTROL_SERVER_ID: &str = "srx-app-control";
/// Maximum entries returned or retained per collection in [`InMemoryAppControlBackend`].
pub const MAX_APP_CONTROL_LIST_ITEMS: usize = 128;
/// Maximum byte length allowed for one app-control string value.
pub const MAX_APP_CONTROL_VALUE_BYTES: usize = 4_096;
/// Maximum byte length allowed for one app-control label, name, or identifier.
pub const MAX_APP_CONTROL_LABEL_BYTES: usize = 128;
/// Maximum audit receipts retained by [`AppControlServer`].
pub const MAX_APP_CONTROL_RECEIPTS: usize = 1_024;
/// Maximum serialized JSON byte size permitted for one tool invocation's `arguments`.
pub const MAX_APP_CONTROL_ARGS_BYTES: usize = 16 * 1024;

const MAX_APP_CONTROL_RECEIPT_REASON_BYTES: usize = 256;
const JSONRPC_ERR_INVALID_REQUEST: i32 = -32600;
const JSONRPC_ERR_METHOD_NOT_FOUND: i32 = -32601;
const JSONRPC_ERR_INVALID_PARAMS: i32 = -32602;
const JSONRPC_ERR_POLICY_DENIED: i32 = -32001;

const LOCKED_SETTING_PREFIXES: &[&str] = &[
    "safety.",
    "policy.",
    "sandbox.",
    "cedar.",
    "trust.",
    "audit.",
    "airgap.",
    "security.",
    "auth.",
    "signing.",
];

struct ToolSpec {
    name: &'static str,
    summary: &'static str,
    schema_json: &'static str,
    action_risk: ActionRisk,
}

const APP_CONTROL_TOOLS: &[ToolSpec] = &[
    ToolSpec {
        name: "srx.session.list",
        summary: "List active Sharbh sessions.",
        schema_json: r#"{"type":"object","additionalProperties":false,"properties":{}}"#,
        action_risk: ActionRisk::ReadOnly,
    },
    ToolSpec {
        name: "srx.session.create",
        summary: "Create one Sharbh session.",
        schema_json: r#"{"type":"object","additionalProperties":false,"required":["name"],"properties":{"name":{"type":"string"}}}"#,
        action_risk: ActionRisk::LocalStateWrite,
    },
    ToolSpec {
        name: "srx.worktree.list",
        summary: "List managed Git worktrees.",
        schema_json: r#"{"type":"object","additionalProperties":false,"properties":{}}"#,
        action_risk: ActionRisk::ReadOnly,
    },
    ToolSpec {
        name: "srx.worktree.create",
        summary: "Create one Git worktree.",
        schema_json: r#"{"type":"object","additionalProperties":false,"required":["slug","base_ref"],"properties":{"slug":{"type":"string"},"base_ref":{"type":"string"}}}"#,
        action_risk: ActionRisk::LocalStateWrite,
    },
    ToolSpec {
        name: "srx.git.commit",
        summary: "Record one commit inside a worktree.",
        schema_json: r#"{"type":"object","additionalProperties":false,"required":["worktree_id","message"],"properties":{"worktree_id":{"type":"string"},"message":{"type":"string"}}}"#,
        action_risk: ActionRisk::LocalStateWrite,
    },
    ToolSpec {
        name: "srx.schedule.create",
        summary: "Create one scheduled automation task.",
        schema_json: r#"{"type":"object","additionalProperties":false,"required":["name","cron_expr","prompt"],"properties":{"name":{"type":"string"},"cron_expr":{"type":"string"},"prompt":{"type":"string"}}}"#,
        action_risk: ActionRisk::LocalStateWrite,
    },
    ToolSpec {
        name: "srx.skill.install",
        summary: "Install one digest-pinned skill with human approval.",
        schema_json: r#"{"type":"object","additionalProperties":false,"required":["skill_id","source_digest_hex"],"properties":{"skill_id":{"type":"string"},"source_digest_hex":{"type":"string"}}}"#,
        action_risk: ActionRisk::DestructiveOrPrivilege,
    },
    ToolSpec {
        name: "srx.settings.get",
        summary: "Read one application setting key.",
        schema_json: r#"{"type":"object","additionalProperties":false,"required":["key"],"properties":{"key":{"type":"string"}}}"#,
        action_risk: ActionRisk::ReadOnly,
    },
    ToolSpec {
        name: "srx.settings.set",
        summary: "Set one non-locked application setting key.",
        schema_json: r#"{"type":"object","additionalProperties":false,"required":["key","value"],"properties":{"key":{"type":"string"},"value":{"type":"string"}}}"#,
        action_risk: ActionRisk::LocalStateWrite,
    },
    ToolSpec {
        name: "srx.protocols.surface",
        summary: "Read sanitized live A2A, AG-UI, and LSP protocol surface state.",
        schema_json: r#"{"type":"object","properties":{},"additionalProperties":false}"#,
        action_risk: ActionRisk::ReadOnly,
    },
];

/// Returns `true` when `key` is malformed or protected by `SafetyCapsuleLock` rules.
#[must_use]
pub fn is_locked_app_setting_key(key: &str) -> bool {
    if key.is_empty()
        || key != key.trim()
        || key.len() > MAX_APP_CONTROL_LABEL_BYTES
        || key.starts_with('.')
        || key.ends_with('.')
        || key.contains("..")
        || !key
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
        || key
            .chars()
            .any(|c| c.is_control() || is_invisible_format(c) || c.is_whitespace())
    {
        return true;
    }
    let lower = key.to_ascii_lowercase();
    if crate::plugin::SAFETY_CAPSULE_LOCKED_KEYS.contains(&lower.as_str()) {
        return true;
    }
    if LOCKED_SETTING_PREFIXES.iter().any(|prefix| {
        let stem = prefix.trim_end_matches('.');
        lower == stem || lower.starts_with(prefix)
    }) {
        return true;
    }
    lower.split('.').any(|seg| {
        matches!(
            seg,
            "secret"
                | "secrets"
                | "token"
                | "tokens"
                | "password"
                | "passwd"
                | "api_key"
                | "apikey"
                | "private_key"
                | "credential"
                | "credentials"
        )
    })
}

fn scrub_text(raw: &str) -> String {
    let (val, _) = scrub_mcp_json_value(&Value::String(raw.to_owned()));
    val.as_str().map(str::to_owned).unwrap_or_default()
}

fn sanitize_bounded_text(raw: &str, max_bytes: usize) -> String {
    let scrubbed = scrub_text(raw);
    let cleaned: String = scrubbed
        .chars()
        .filter(|c| !c.is_control() && !is_invisible_format(*c))
        .collect();
    if cleaned.len() <= max_bytes {
        return cleaned;
    }
    let mut end = max_bytes;
    while end > 0 && !cleaned.is_char_boundary(end) {
        end -= 1;
    }
    cleaned[..end].to_owned()
}

fn validate_git_ref(field: &str, value: &str) -> Result<(), McpError> {
    validate_text(field, value, MAX_APP_CONTROL_LABEL_BYTES)?;
    if value.starts_with('-')
        || value.starts_with('/')
        || value.ends_with('/')
        || value.starts_with('.')
        || value.ends_with('.')
        || value.ends_with(".lock")
        || value.contains("..")
        || value.contains("//")
        || value.contains("@{")
        || !value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'/' | b'-'))
    {
        return Err(McpError::FrameInvalid {
            reason: format!("{field} is not a valid safe Git ref"),
        });
    }
    Ok(())
}

fn validate_cron_expr(value: &str) -> Result<(), McpError> {
    validate_text("cron_expr", value, MAX_APP_CONTROL_LABEL_BYTES)?;
    let fields: Vec<&str> = value.split_ascii_whitespace().collect();
    if fields.len() != 5
        || fields.iter().any(|f| {
            f.is_empty()
                || !f
                    .bytes()
                    .all(|b| b.is_ascii_digit() || matches!(b, b'*' | b'/' | b',' | b'-'))
        })
    {
        return Err(McpError::FrameInvalid {
            reason: "cron_expr must contain 5 standard cron fields".to_owned(),
        });
    }
    Ok(())
}

fn validate_text(field: &str, value: &str, max_bytes: usize) -> Result<(), McpError> {
    if value.trim().is_empty()
        || value != value.trim()
        || value.len() > max_bytes
        || value
            .chars()
            .any(|c| c.is_control() || is_invisible_format(c))
    {
        return Err(McpError::FrameInvalid {
            reason: format!(
                "{field} must be 1..={max_bytes} trimmed bytes without control or invisible chars"
            ),
        });
    }
    Ok(())
}

fn validate_identifier(field: &str, value: &str) -> Result<(), McpError> {
    validate_text(field, value, MAX_APP_CONTROL_LABEL_BYTES)?;
    if value.starts_with('-')
        || value.contains("..")
        || value.contains('/')
        || value.contains('\\')
        || value.chars().any(char::is_whitespace)
    {
        return Err(McpError::FrameInvalid {
            reason: format!("{field} contains forbidden path, flag, or whitespace chars"),
        });
    }
    Ok(())
}

fn validate_digest_hex(value: &str) -> Result<(), McpError> {
    if value.len() != 64
        || !value.bytes().all(|b| b.is_ascii_hexdigit())
        || value.bytes().all(|b| b == b'0')
    {
        return Err(McpError::FrameInvalid {
            reason: "source_digest_hex must be 64 non-zero ASCII hex characters".to_owned(),
        });
    }
    Ok(())
}

fn hex_digest_bytes(bytes: &[u8]) -> [u8; 32] {
    Sha256::digest(bytes).into()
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

/// Summary of one Sharbh session returned by `srx.session.*`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AppControlSessionInfo {
    pub session_id: String,
    pub name: String,
}

/// Summary of one managed Git worktree returned by `srx.worktree.*`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AppControlWorktreeInfo {
    pub worktree_id: String,
    pub slug: String,
    pub base_ref: String,
}

/// Result returned by `srx.git.commit`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AppControlCommitResult {
    pub worktree_id: String,
    pub commit_id: String,
    pub message: String,
}

/// Result returned by `srx.schedule.create`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AppControlScheduleInfo {
    pub schedule_id: String,
    pub name: String,
    pub cron_expr: String,
}

/// Result returned by `srx.skill.install`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AppControlSkillInstallResult {
    pub skill_id: String,
    pub source_digest_hex: String,
    pub installed: bool,
}

/// Entry returned by `srx.settings.get` and `srx.settings.set`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AppControlSettingEntry {
    pub key: String,
    pub value: Option<String>,
}

/// Caller security context evaluated before every app-control tool call.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AppControlCallContext {
    pub session_id: SessionId,
    pub autonomy_mode: AutonomyMode,
    pub sandbox_tier: SandboxTier,
    pub egress_tier: EgressTier,
    pub agent_mode: AgentMode,
    pub source_trust_rank: TrustRank,
    pub tainted_by_untrusted_read: bool,
    pub human_approved: bool,
    pub surface_kind: SurfaceKind,
    pub now_ns: i64,
}

/// Immutable audit record emitted for every app-control invocation.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AppControlReceipt {
    pub receipt_id: u64,
    pub tool_name: String,
    pub action_risk: ActionRisk,
    pub allowed: bool,
    pub reason: String,
    pub args_digest: [u8; 32],
    pub timestamp_ns: i64,
}

/// First-party backend executed after policy and argument checks succeed.
pub trait AppControlBackend: Send + Sync {
    fn list_sessions(&self) -> Result<Vec<AppControlSessionInfo>, McpError>;
    fn create_session(&self, name: &str) -> Result<AppControlSessionInfo, McpError>;
    fn list_worktrees(&self) -> Result<Vec<AppControlWorktreeInfo>, McpError>;
    fn create_worktree(
        &self,
        slug: &str,
        base_ref: &str,
    ) -> Result<AppControlWorktreeInfo, McpError>;
    fn git_commit(
        &self,
        worktree_id: &str,
        message: &str,
    ) -> Result<AppControlCommitResult, McpError>;
    fn create_schedule(
        &self,
        name: &str,
        cron_expr: &str,
        prompt: &str,
    ) -> Result<AppControlScheduleInfo, McpError>;
    fn install_skill(
        &self,
        skill_id: &str,
        source_digest_hex: &str,
    ) -> Result<AppControlSkillInstallResult, McpError>;
    fn get_setting(&self, key: &str) -> Result<AppControlSettingEntry, McpError>;
    fn set_setting(&self, key: &str, value: &str) -> Result<AppControlSettingEntry, McpError>;
    fn protocol_surface(&self) -> Result<srx_proto::ProtocolSurfaceState, McpError> {
        Ok(srx_proto::ProtocolSurfaceState::default())
    }
}

#[derive(Default)]
struct InMemoryBackendState {
    next_id: u64,
    sessions: Vec<AppControlSessionInfo>,
    worktrees: Vec<AppControlWorktreeInfo>,
    commits: Vec<AppControlCommitResult>,
    schedules: Vec<AppControlScheduleInfo>,
    skills: Vec<AppControlSkillInstallResult>,
    settings: BTreeMap<String, String>,
    protocol_surface: srx_proto::ProtocolSurfaceState,
}

/// Bounded in-memory [`AppControlBackend`] for tests, dry runs, and standalone embedding.
pub struct InMemoryAppControlBackend {
    state: Mutex<InMemoryBackendState>,
}

impl Default for InMemoryAppControlBackend {
    fn default() -> Self {
        Self::new()
    }
}

impl InMemoryAppControlBackend {
    /// Creates an empty bounded in-memory app-control backend.
    #[must_use]
    pub fn new() -> Self {
        Self {
            state: Mutex::new(InMemoryBackendState::default()),
        }
    }

    /// Replaces the in-memory protocol surface projection after sanitization.
    pub fn set_protocol_surface(
        &self,
        state: srx_proto::ProtocolSurfaceState,
    ) -> Result<(), McpError> {
        self.lock_state()?.protocol_surface =
            srx_proto::ProtocolSurfaceState::sanitized_from(state);
        Ok(())
    }

    fn lock_state(&self) -> Result<std::sync::MutexGuard<'_, InMemoryBackendState>, McpError> {
        self.state.lock().map_err(|_| McpError::TransportFailed {
            detail: "app-control backend lock poisoned".to_owned(),
        })
    }

    fn next_id(st: &mut InMemoryBackendState, prefix: &str) -> String {
        st.next_id = st.next_id.saturating_add(1);
        format!("{prefix}-{}", st.next_id)
    }

    fn check_cap(len: usize, label: &str) -> Result<(), McpError> {
        if len >= MAX_APP_CONTROL_LIST_ITEMS {
            return Err(McpError::PolicyDenied {
                reason: format!("{label} limit {MAX_APP_CONTROL_LIST_ITEMS} reached"),
            });
        }
        Ok(())
    }
}

impl AppControlBackend for InMemoryAppControlBackend {
    fn list_sessions(&self) -> Result<Vec<AppControlSessionInfo>, McpError> {
        Ok(self.lock_state()?.sessions.clone())
    }

    fn create_session(&self, name: &str) -> Result<AppControlSessionInfo, McpError> {
        let mut st = self.lock_state()?;
        Self::check_cap(st.sessions.len(), "sessions")?;
        let item = AppControlSessionInfo {
            session_id: Self::next_id(&mut st, "sess"),
            name: scrub_text(name),
        };
        st.sessions.push(item.clone());
        Ok(item)
    }

    fn list_worktrees(&self) -> Result<Vec<AppControlWorktreeInfo>, McpError> {
        Ok(self.lock_state()?.worktrees.clone())
    }

    fn create_worktree(
        &self,
        slug: &str,
        base_ref: &str,
    ) -> Result<AppControlWorktreeInfo, McpError> {
        let mut st = self.lock_state()?;
        Self::check_cap(st.worktrees.len(), "worktrees")?;
        let item = AppControlWorktreeInfo {
            worktree_id: Self::next_id(&mut st, "wt"),
            slug: slug.to_owned(),
            base_ref: base_ref.to_owned(),
        };
        st.worktrees.push(item.clone());
        Ok(item)
    }

    fn git_commit(
        &self,
        worktree_id: &str,
        message: &str,
    ) -> Result<AppControlCommitResult, McpError> {
        let mut st = self.lock_state()?;
        if !st.worktrees.iter().any(|w| w.worktree_id == worktree_id) {
            return Err(McpError::FrameInvalid {
                reason: format!("unknown worktree_id '{worktree_id}'"),
            });
        }
        Self::check_cap(st.commits.len(), "commits")?;
        let id = Self::next_id(&mut st, "commit");
        let item = AppControlCommitResult {
            worktree_id: worktree_id.to_owned(),
            commit_id: id,
            message: scrub_text(message),
        };
        st.commits.push(item.clone());
        Ok(item)
    }

    fn create_schedule(
        &self,
        name: &str,
        cron_expr: &str,
        _prompt: &str,
    ) -> Result<AppControlScheduleInfo, McpError> {
        let mut st = self.lock_state()?;
        Self::check_cap(st.schedules.len(), "schedules")?;
        let item = AppControlScheduleInfo {
            schedule_id: Self::next_id(&mut st, "sched"),
            name: scrub_text(name),
            cron_expr: cron_expr.to_owned(),
        };
        st.schedules.push(item.clone());
        Ok(item)
    }

    fn install_skill(
        &self,
        skill_id: &str,
        source_digest_hex: &str,
    ) -> Result<AppControlSkillInstallResult, McpError> {
        let mut st = self.lock_state()?;
        Self::check_cap(st.skills.len(), "skills")?;
        let item = AppControlSkillInstallResult {
            skill_id: skill_id.to_owned(),
            source_digest_hex: source_digest_hex.to_ascii_lowercase(),
            installed: true,
        };
        st.skills.push(item.clone());
        Ok(item)
    }

    fn get_setting(&self, key: &str) -> Result<AppControlSettingEntry, McpError> {
        if is_locked_app_setting_key(key) {
            return Err(McpError::PolicyDenied {
                reason: format!("setting '{key}' is locked by SafetyCapsuleLock"),
            });
        }
        let st = self.lock_state()?;
        Ok(AppControlSettingEntry {
            key: key.to_owned(),
            value: st.settings.get(key).cloned(),
        })
    }

    fn set_setting(&self, key: &str, value: &str) -> Result<AppControlSettingEntry, McpError> {
        if is_locked_app_setting_key(key) {
            return Err(McpError::PolicyDenied {
                reason: format!("setting '{key}' is locked by SafetyCapsuleLock"),
            });
        }
        let mut st = self.lock_state()?;
        if !st.settings.contains_key(key) {
            Self::check_cap(st.settings.len(), "settings")?;
        }
        let scrubbed_value = scrub_text(value);
        st.settings.insert(key.to_owned(), scrubbed_value.clone());
        Ok(AppControlSettingEntry {
            key: key.to_owned(),
            value: Some(scrubbed_value),
        })
    }

    fn protocol_surface(&self) -> Result<srx_proto::ProtocolSurfaceState, McpError> {
        Ok(srx_proto::ProtocolSurfaceState::sanitized_from(
            self.lock_state()?.protocol_surface.clone(),
        ))
    }
}

const SETTINGS_STORE_FILE: &str = "app-control-settings.json";
const SKILLS_STORE_FILE: &str = "app-control-skills.json";
const MAX_STATE_JSON_BYTES: usize = 64 * 1024;

fn validate_state_dir(state_dir: &Path) -> Result<(), McpError> {
    let raw = state_dir.to_string_lossy();
    if state_dir.as_os_str().is_empty()
        || raw.trim().is_empty()
        || raw.trim() != raw
        || raw
            .chars()
            .any(|c| c == '\0' || c.is_control() || is_invisible_format(c))
        || state_dir
            .components()
            .any(|c| matches!(c, Component::ParentDir))
    {
        return Err(McpError::FrameInvalid {
            reason: "state_dir must be a non-empty path without control chars or '..'".to_owned(),
        });
    }
    srx_sys::validate_clean_dir_path(state_dir, "state_dir").map_err(|e| {
        McpError::FrameInvalid {
            reason: format!("invalid state_dir: {e}"),
        }
    })?;
    match fs::symlink_metadata(state_dir) {
        Ok(meta) if meta.file_type().is_symlink() || !meta.file_type().is_dir() => {
            Err(McpError::FrameInvalid {
                reason: "state_dir must be a regular non-symlink directory".to_owned(),
            })
        }
        Ok(_) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(McpError::TransportFailed {
            detail: format!("cannot stat state_dir '{}': {e}", state_dir.display()),
        }),
    }
}

fn read_bounded_state_json<T>(path: &Path, default_val: T) -> Result<T, McpError>
where
    T: for<'de> Deserialize<'de>,
{
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_symlink() || !meta.file_type().is_file() => {
            return Err(McpError::FrameInvalid {
                reason: "state file must be a regular non-symlink file".to_owned(),
            });
        }
        Ok(_) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(default_val),
        Err(e) => {
            return Err(McpError::TransportFailed {
                detail: format!("cannot stat '{}': {e}", path.display()),
            });
        }
    }
    let buf =
        srx_sys::read_regular_file_capped(path, MAX_STATE_JSON_BYTES as u64, "app-control state")
            .map_err(|e| {
            let msg = e.to_string();
            let lower = msg.to_ascii_lowercase();
            if lower.contains("symlink")
                || lower.contains("regular")
                || lower.contains("exceeds")
                || lower.contains("control")
                || lower.contains("traversal")
                || lower.contains("invalid")
            {
                McpError::FrameInvalid { reason: msg }
            } else {
                McpError::TransportFailed { detail: msg }
            }
        })?;
    serde_json::from_slice(&buf).map_err(|e| McpError::FrameInvalid {
        reason: format!("invalid state JSON in '{}': {e}", path.display()),
    })
}

fn write_state_json_0600<T: Serialize>(path: &Path, val: &T) -> Result<(), McpError> {
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .ok_or_else(|| McpError::FrameInvalid {
            reason: "state file path must have a parent directory".to_owned(),
        })?;
    let file_name =
        path.file_name()
            .and_then(|n| n.to_str())
            .ok_or_else(|| McpError::FrameInvalid {
                reason: "state file path must end in a valid UTF-8 filename".to_owned(),
            })?;
    if let Ok(meta) = fs::symlink_metadata(path)
        && (meta.file_type().is_symlink() || !meta.file_type().is_file())
    {
        return Err(McpError::FrameInvalid {
            reason: "state file must be a regular non-symlink file".to_owned(),
        });
    }
    let bytes = serde_json::to_vec(val).map_err(|e| McpError::FrameInvalid {
        reason: format!("failed encoding state JSON: {e}"),
    })?;
    if bytes.len() > MAX_STATE_JSON_BYTES {
        return Err(McpError::FrameInvalid {
            reason: format!("state JSON exceeds {MAX_STATE_JSON_BYTES} bytes"),
        });
    }
    let confined =
        srx_sys::ensure_private_dir(parent, "state_dir").map_err(|e| McpError::FrameInvalid {
            reason: format!("invalid state_dir: {e}"),
        })?;
    srx_sys::OsFs::write_atomic_under(&srx_sys::NativeFs, &confined, file_name, &bytes).map_err(
        |e| McpError::TransportFailed {
            detail: format!("failed writing state file: {e}"),
        },
    )
}

/// Live `srxd`-backed [`AppControlBackend`] dispatching over Unix-socket RPC plus
/// mode-`0600` symlink-safe JSON persistence for settings and skill records.
pub struct DaemonAppControlBackend {
    state_dir: PathBuf,
    repo_root: String,
    io_lock: Mutex<()>,
}

impl DaemonAppControlBackend {
    /// Creates a live backend targeting `state_dir/client.sock` and `repo_root`.
    pub fn new(state_dir: PathBuf, repo_root: impl Into<String>) -> Result<Self, McpError> {
        validate_state_dir(&state_dir)?;
        let repo_root = repo_root.into();
        validate_text("repo_root", &repo_root, MAX_APP_CONTROL_VALUE_BYTES)?;
        Ok(Self {
            state_dir,
            repo_root,
            io_lock: Mutex::new(()),
        })
    }

    #[cfg(unix)]
    fn rpc_call<Req: Serialize, Resp: for<'de> Deserialize<'de>>(
        &self,
        kind: u16,
        req: &Req,
    ) -> Result<Resp, McpError> {
        validate_state_dir(&self.state_dir)?;
        let sock = self.state_dir.join("client.sock");
        if let Ok(meta) = fs::symlink_metadata(&sock)
            && meta.file_type().is_symlink()
        {
            return Err(McpError::FrameInvalid {
                reason: "daemon socket path must not be a symlink".to_owned(),
            });
        }
        let mut client = srx_proto::LocalRpcClient::connect(&sock, srx_proto::SocketPlane::Client)
            .map_err(|e| McpError::TransportFailed {
                detail: format!("cannot connect to srxd at {}: {e}", sock.display()),
            })?;
        let body = serde_json::to_vec(req).map_err(|e| McpError::FrameInvalid {
            reason: format!("failed encoding srxd RPC request: {e}"),
        })?;
        let resp_bytes = client
            .call_raw(kind, body)
            .map_err(|e| McpError::TransportFailed {
                detail: format!("srxd RPC {kind:#06x} failed: {e}"),
            })?;
        serde_json::from_slice(&resp_bytes).map_err(|e| McpError::FrameInvalid {
            reason: format!("invalid srxd RPC response JSON: {e}"),
        })
    }

    #[cfg(not(unix))]
    fn rpc_call<Req: Serialize, Resp: for<'de> Deserialize<'de>>(
        &self,
        _kind: u16,
        _req: &Req,
    ) -> Result<Resp, McpError> {
        Err(McpError::TransportFailed {
            detail: "live srxd Unix socket backend requires Unix".to_owned(),
        })
    }
}

impl AppControlBackend for DaemonAppControlBackend {
    fn list_sessions(&self) -> Result<Vec<AppControlSessionInfo>, McpError> {
        let sessions: Vec<srx_proto::LiveSessionInfo> =
            self.rpc_call(srx_proto::CMD_SESSION_LIST, &())?;
        Ok(sessions
            .into_iter()
            .take(MAX_APP_CONTROL_LIST_ITEMS)
            .map(|s| AppControlSessionInfo {
                session_id: s.session_id,
                name: scrub_text(&s.cwd),
            })
            .collect())
    }

    fn create_session(&self, name: &str) -> Result<AppControlSessionInfo, McpError> {
        let req = srx_proto::SessionSpawnReq {
            worktree_id: None,
            cwd: None,
            program: None,
            args: Vec::new(),
            cols: None,
            rows: None,
        };
        let spawned: srx_proto::LiveSessionInfo =
            self.rpc_call(srx_proto::CMD_SESSION_SPAWN, &req)?;
        Ok(AppControlSessionInfo {
            session_id: spawned.session_id,
            name: scrub_text(name),
        })
    }

    fn list_worktrees(&self) -> Result<Vec<AppControlWorktreeInfo>, McpError> {
        let worktrees: Vec<srx_proto::WorktreeRecord> =
            self.rpc_call(srx_proto::CMD_WORKTREE_LIST, &())?;
        Ok(worktrees
            .into_iter()
            .take(MAX_APP_CONTROL_LIST_ITEMS)
            .map(|w| AppControlWorktreeInfo {
                worktree_id: w.id,
                slug: w.slug,
                base_ref: w.branch,
            })
            .collect())
    }

    fn create_worktree(
        &self,
        slug: &str,
        base_ref: &str,
    ) -> Result<AppControlWorktreeInfo, McpError> {
        let req = srx_proto::WorktreeCreateReq {
            slug: slug.to_owned(),
            branch: None,
            base_ref: Some(base_ref.to_owned()),
            cow_seed: false,
        };
        let rec: srx_proto::WorktreeRecord = self.rpc_call(srx_proto::CMD_WORKTREE_CREATE, &req)?;
        Ok(AppControlWorktreeInfo {
            worktree_id: rec.id,
            slug: rec.slug,
            base_ref: rec.branch,
        })
    }

    fn git_commit(
        &self,
        worktree_id: &str,
        message: &str,
    ) -> Result<AppControlCommitResult, McpError> {
        let req = srx_proto::WorktreeCommitReq {
            worktree_id: worktree_id.to_owned(),
            message: message.to_owned(),
            stage_all: false,
        };
        let resp: srx_proto::WorktreeCommitResp =
            self.rpc_call(srx_proto::CMD_WORKTREE_COMMIT, &req)?;
        Ok(AppControlCommitResult {
            worktree_id: resp.worktree_id,
            commit_id: resp.commit_oid,
            message: scrub_text(&resp.summary),
        })
    }

    fn create_schedule(
        &self,
        name: &str,
        cron_expr: &str,
        prompt: &str,
    ) -> Result<AppControlScheduleInfo, McpError> {
        let req = srx_proto::ScheduleCreateReq {
            repo_root: self.repo_root.clone(),
            cron_expr: Some(cron_expr.to_owned()),
            one_shot_delay_secs: None,
            prompt_text: prompt.to_owned(),
            autonomy_mode: None,
            egress_tier: None,
            enabled: true,
        };
        let rec: srx_proto::ScheduleRecord = self.rpc_call(srx_proto::CMD_SCHEDULE_CREATE, &req)?;
        Ok(AppControlScheduleInfo {
            schedule_id: rec.automation_id,
            name: scrub_text(name),
            cron_expr: rec.cron_expr,
        })
    }

    fn install_skill(
        &self,
        skill_id: &str,
        source_digest_hex: &str,
    ) -> Result<AppControlSkillInstallResult, McpError> {
        let _guard = self.io_lock.lock().map_err(|_| McpError::TransportFailed {
            detail: "daemon app-control io lock poisoned".to_owned(),
        })?;
        let path = self.state_dir.join(SKILLS_STORE_FILE);
        let mut skills: Vec<AppControlSkillInstallResult> =
            read_bounded_state_json(&path, Vec::new())?;
        if skills.len() >= MAX_APP_CONTROL_LIST_ITEMS {
            return Err(McpError::PolicyDenied {
                reason: format!("skills limit {MAX_APP_CONTROL_LIST_ITEMS} reached"),
            });
        }
        let item = AppControlSkillInstallResult {
            skill_id: skill_id.to_owned(),
            source_digest_hex: source_digest_hex.to_ascii_lowercase(),
            installed: true,
        };
        skills.push(item.clone());
        write_state_json_0600(&path, &skills)?;
        Ok(item)
    }

    fn get_setting(&self, key: &str) -> Result<AppControlSettingEntry, McpError> {
        if is_locked_app_setting_key(key) {
            return Err(McpError::PolicyDenied {
                reason: format!("setting '{key}' is locked by SafetyCapsuleLock"),
            });
        }
        let _guard = self.io_lock.lock().map_err(|_| McpError::TransportFailed {
            detail: "daemon app-control io lock poisoned".to_owned(),
        })?;
        let path = self.state_dir.join(SETTINGS_STORE_FILE);
        let settings: BTreeMap<String, String> = read_bounded_state_json(&path, BTreeMap::new())?;
        Ok(AppControlSettingEntry {
            key: key.to_owned(),
            value: settings.get(key).cloned(),
        })
    }

    fn set_setting(&self, key: &str, value: &str) -> Result<AppControlSettingEntry, McpError> {
        if is_locked_app_setting_key(key) {
            return Err(McpError::PolicyDenied {
                reason: format!("setting '{key}' is locked by SafetyCapsuleLock"),
            });
        }
        let _guard = self.io_lock.lock().map_err(|_| McpError::TransportFailed {
            detail: "daemon app-control io lock poisoned".to_owned(),
        })?;
        let path = self.state_dir.join(SETTINGS_STORE_FILE);
        let mut settings: BTreeMap<String, String> =
            read_bounded_state_json(&path, BTreeMap::new())?;
        if !settings.contains_key(key) && settings.len() >= MAX_APP_CONTROL_LIST_ITEMS {
            return Err(McpError::PolicyDenied {
                reason: format!("settings limit {MAX_APP_CONTROL_LIST_ITEMS} reached"),
            });
        }
        let scrubbed_value = scrub_text(value);
        settings.insert(key.to_owned(), scrubbed_value.clone());
        write_state_json_0600(&path, &settings)?;
        Ok(AppControlSettingEntry {
            key: key.to_owned(),
            value: Some(scrubbed_value),
        })
    }

    fn protocol_surface(&self) -> Result<srx_proto::ProtocolSurfaceState, McpError> {
        let resp: srx_proto::ProtocolSurfaceSnapshotResp =
            self.rpc_call(srx_proto::CMD_PROTOCOL_SURFACE_GET, &())?;
        Ok(srx_proto::ProtocolSurfaceState::sanitized_from(resp.state))
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct EmptyArgs {}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CreateSessionArgs {
    name: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CreateWorktreeArgs {
    slug: String,
    base_ref: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct GitCommitArgs {
    worktree_id: String,
    message: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CreateScheduleArgs {
    name: String,
    cron_expr: String,
    prompt: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct InstallSkillArgs {
    skill_id: String,
    source_digest_hex: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct GetSettingArgs {
    key: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SetSettingArgs {
    key: String,
    value: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ToolsCallParams {
    name: String,
    #[serde(default = "default_empty_object")]
    arguments: Value,
}

fn default_empty_object() -> Value {
    json!({})
}

fn find_tool(name: &str) -> Option<&'static ToolSpec> {
    APP_CONTROL_TOOLS.iter().find(|t| t.name == name)
}

fn parse_args<T: for<'de> Deserialize<'de>>(args: &Value) -> Result<T, McpError> {
    serde_json::from_value(args.clone()).map_err(|e| McpError::FrameInvalid {
        reason: format!("invalid tool arguments: {e}"),
    })
}

fn to_value<T: Serialize>(value: &T) -> Result<Value, McpError> {
    serde_json::to_value(value).map_err(|e| McpError::FrameInvalid {
        reason: format!("tool output serialization failed: {e}"),
    })
}

/// First-party policy-gated app-control MCP server (`srx-app-control`).
pub struct AppControlServer<P, B> {
    policy: P,
    backend: B,
    next_receipt_id: AtomicU64,
    receipts: Mutex<VecDeque<AppControlReceipt>>,
}

impl<P, B> AppControlServer<P, B>
where
    P: PolicyEngine,
    B: AppControlBackend,
{
    /// Constructs one app-control MCP server backed by `policy` and `backend`.
    pub fn new(policy: P, backend: B) -> Self {
        Self {
            policy,
            backend,
            next_receipt_id: AtomicU64::new(1),
            receipts: Mutex::new(VecDeque::new()),
        }
    }

    /// Returns a reference to the underlying backend.
    pub fn backend(&self) -> &B {
        &self.backend
    }

    /// Returns deterministic metadata for all registered app-control tools.
    #[must_use]
    pub fn list_tools(&self) -> Vec<McpToolEntry> {
        APP_CONTROL_TOOLS
            .iter()
            .map(|spec| McpToolEntry {
                stub: ToolStub {
                    name: spec.name.to_owned(),
                    summary_stub: spec.summary.to_owned(),
                    schema_digest: compute_schema_digest(spec.schema_json),
                },
                schema_json: spec.schema_json.to_owned(),
                action_risk: spec.action_risk,
            })
            .collect()
    }

    /// Returns a snapshot of retained audit receipts in chronological order.
    pub fn receipts(&self) -> Result<Vec<AppControlReceipt>, McpError> {
        let guard = self
            .receipts
            .lock()
            .map_err(|_| McpError::TransportFailed {
                detail: "app-control receipt lock poisoned".to_owned(),
            })?;
        Ok(guard.iter().cloned().collect())
    }

    fn record_receipt(
        &self,
        tool_name: &str,
        action_risk: ActionRisk,
        allowed: bool,
        reason: &str,
        args_digest: [u8; 32],
        timestamp_ns: i64,
    ) {
        let receipt_id = self.next_receipt_id.fetch_add(1, Ordering::SeqCst);
        let receipt = AppControlReceipt {
            receipt_id,
            tool_name: sanitize_bounded_text(tool_name, MAX_APP_CONTROL_LABEL_BYTES),
            action_risk,
            allowed,
            reason: sanitize_bounded_text(reason, MAX_APP_CONTROL_RECEIPT_REASON_BYTES),
            args_digest,
            timestamp_ns,
        };
        if let Ok(mut guard) = self.receipts.lock() {
            while guard.len() >= MAX_APP_CONTROL_RECEIPTS {
                let _ = guard.pop_front();
            }
            guard.push_back(receipt);
        }
    }

    fn fail_with_receipt(
        &self,
        tool_name: &str,
        action_risk: ActionRisk,
        args_digest: [u8; 32],
        now_ns: i64,
        err: McpError,
    ) -> Result<Value, McpError> {
        self.record_receipt(
            tool_name,
            action_risk,
            false,
            &err.to_string(),
            args_digest,
            now_ns,
        );
        Err(err)
    }

    fn check_trust_and_mode(spec: &ToolSpec, ctx: &AppControlCallContext) -> Result<(), McpError> {
        if matches!(ctx.agent_mode, AgentMode::Plan | AgentMode::Explore)
            && spec.action_risk != ActionRisk::ReadOnly
        {
            return Err(McpError::PolicyDenied {
                reason: format!(
                    "tool '{}' is forbidden in {:?} mode",
                    spec.name, ctx.agent_mode
                ),
            });
        }
        if spec.action_risk == ActionRisk::ReadOnly {
            return Ok(());
        }
        if ctx.tainted_by_untrusted_read && !ctx.human_approved {
            return Err(McpError::PolicyDenied {
                reason: format!(
                    "tainted session requires human approval for '{}'",
                    spec.name
                ),
            });
        }
        if ctx.source_trust_rank < TrustRank::VerifiedArtifact && !ctx.human_approved {
            return Err(McpError::PolicyDenied {
                reason: format!(
                    "trust rank {:?} cannot amplify into '{}'",
                    ctx.source_trust_rank, spec.name
                ),
            });
        }
        if (spec.name == "srx.skill.install"
            || spec.action_risk == ActionRisk::DestructiveOrPrivilege)
            && !ctx.human_approved
        {
            return Err(McpError::PolicyDenied {
                reason: format!("tool '{}' requires explicit human approval", spec.name),
            });
        }
        Ok(())
    }

    fn evaluate_cedar(
        &self,
        spec: &ToolSpec,
        ctx: &AppControlCallContext,
        args_digest: [u8; 32],
    ) -> Result<(), McpError> {
        let policy_req = PolicyRequest {
            principal_type: "Agent".to_owned(),
            principal_id: hex_encode(&ctx.session_id.0),
            action: "CallMcp".to_owned(),
            resource_type: "Tool".to_owned(),
            resource_id: format!("{APP_CONTROL_SERVER_ID}:{}", spec.name),
            context: PolicyContext {
                session_id: ctx.session_id,
                autonomy_mode: ctx.autonomy_mode,
                sandbox_tier: ctx.sandbox_tier,
                egress_tier: ctx.egress_tier,
                agent_mode: ctx.agent_mode,
                tainted_by_untrusted_read: ctx.tainted_by_untrusted_read,
                action_consumes_tainted_input: ctx.tainted_by_untrusted_read,
                target_is_pinned_llm_provider: false,
                source_trust_rank: ctx.source_trust_rank,
                action_risk: spec.action_risk,
                human_approved: ctx.human_approved,
                hardware_biometric_verified: false,
                voice_confirmed: false,
                has_verified_tier3_override: false,
                pinned_allowlist_match: true,
                room_shared: false,
                scrubbed_clean: true,
                surface_kind: ctx.surface_kind,
                peer_role: "Operator".to_owned(),
                peer_verified: true,
                peer_revoked: false,
                target_url_scheme: None,
                target_url_host: None,
                target_url_path: None,
                expected_source_digest: Some(srx_proto::ContentDigest(args_digest)),
                declassification: None,
            },
        };
        let decision =
            self.policy
                .evaluate(&policy_req, ctx.now_ns)
                .map_err(|e| McpError::PolicyDenied {
                    reason: e.to_string(),
                })?;
        match decision.verdict {
            PolicyVerdict::Permit => Ok(()),
            other => Err(McpError::PolicyDenied {
                reason: format!("{other:?}"),
            }),
        }
    }

    fn dispatch(&self, tool_name: &str, args: &Value) -> Result<Value, McpError> {
        match tool_name {
            "srx.session.list" => {
                let _: EmptyArgs = parse_args(args)?;
                to_value(&self.backend.list_sessions()?)
            }
            "srx.session.create" => {
                let parsed: CreateSessionArgs = parse_args(args)?;
                validate_text("name", &parsed.name, MAX_APP_CONTROL_LABEL_BYTES)?;
                to_value(&self.backend.create_session(&parsed.name)?)
            }
            "srx.worktree.list" => {
                let _: EmptyArgs = parse_args(args)?;
                to_value(&self.backend.list_worktrees()?)
            }
            "srx.worktree.create" => {
                let parsed: CreateWorktreeArgs = parse_args(args)?;
                validate_identifier("slug", &parsed.slug)?;
                validate_git_ref("base_ref", &parsed.base_ref)?;
                to_value(
                    &self
                        .backend
                        .create_worktree(&parsed.slug, &parsed.base_ref)?,
                )
            }
            "srx.git.commit" => {
                let parsed: GitCommitArgs = parse_args(args)?;
                validate_identifier("worktree_id", &parsed.worktree_id)?;
                validate_text("message", &parsed.message, MAX_APP_CONTROL_VALUE_BYTES)?;
                to_value(
                    &self
                        .backend
                        .git_commit(&parsed.worktree_id, &parsed.message)?,
                )
            }
            "srx.schedule.create" => {
                let parsed: CreateScheduleArgs = parse_args(args)?;
                validate_text("name", &parsed.name, MAX_APP_CONTROL_LABEL_BYTES)?;
                validate_cron_expr(&parsed.cron_expr)?;
                validate_text("prompt", &parsed.prompt, MAX_APP_CONTROL_VALUE_BYTES)?;
                to_value(&self.backend.create_schedule(
                    &parsed.name,
                    &parsed.cron_expr,
                    &parsed.prompt,
                )?)
            }
            "srx.skill.install" => {
                let parsed: InstallSkillArgs = parse_args(args)?;
                validate_skill_id(&parsed.skill_id).map_err(|e| McpError::FrameInvalid {
                    reason: e.to_string(),
                })?;
                validate_digest_hex(&parsed.source_digest_hex)?;
                to_value(
                    &self
                        .backend
                        .install_skill(&parsed.skill_id, &parsed.source_digest_hex)?,
                )
            }
            "srx.settings.get" => {
                let parsed: GetSettingArgs = parse_args(args)?;
                if is_locked_app_setting_key(&parsed.key) {
                    return Err(McpError::PolicyDenied {
                        reason: format!("setting '{}' is locked by SafetyCapsuleLock", parsed.key),
                    });
                }
                validate_text("key", &parsed.key, MAX_APP_CONTROL_LABEL_BYTES)?;
                to_value(&self.backend.get_setting(&parsed.key)?)
            }
            "srx.settings.set" => {
                let parsed: SetSettingArgs = parse_args(args)?;
                if is_locked_app_setting_key(&parsed.key) {
                    return Err(McpError::PolicyDenied {
                        reason: format!("setting '{}' is locked by SafetyCapsuleLock", parsed.key),
                    });
                }
                validate_text("value", &parsed.value, MAX_APP_CONTROL_VALUE_BYTES)?;
                to_value(&self.backend.set_setting(&parsed.key, &parsed.value)?)
            }
            "srx.protocols.surface" => {
                let _: EmptyArgs = parse_args(args)?;
                let state = srx_proto::ProtocolSurfaceState::sanitized_from(
                    self.backend.protocol_surface()?,
                );
                to_value(&state)
            }
            other => Err(McpError::ToolNotFound {
                server_id: APP_CONTROL_SERVER_ID.to_owned(),
                tool_name: other.to_owned(),
            }),
        }
    }

    /// Evaluates policy guards, validates inputs, dispatches `tool_name`, scrubs output,
    /// and appends an immutable [`AppControlReceipt`].
    pub fn call_tool(
        &self,
        tool_name: &str,
        args: &Value,
        ctx: &AppControlCallContext,
    ) -> Result<Value, McpError> {
        let raw_bytes = serde_json::to_vec(args).map_err(|e| McpError::FrameInvalid {
            reason: format!("failed to encode tool args: {e}"),
        })?;
        let args_digest = hex_digest_bytes(&raw_bytes);
        if ctx.now_ns < 0 {
            return self.fail_with_receipt(
                tool_name,
                ActionRisk::DestructiveOrPrivilege,
                args_digest,
                0,
                McpError::FrameInvalid {
                    reason: "now_ns must be non-negative".to_owned(),
                },
            );
        }
        if raw_bytes.len() > MAX_APP_CONTROL_ARGS_BYTES {
            return self.fail_with_receipt(
                tool_name,
                ActionRisk::DestructiveOrPrivilege,
                args_digest,
                ctx.now_ns,
                McpError::FrameInvalid {
                    reason: format!("tool arguments exceed {MAX_APP_CONTROL_ARGS_BYTES} bytes"),
                },
            );
        }
        if let Err(err) = check_json_depth(args, MAX_JSON_NESTING_DEPTH) {
            return self.fail_with_receipt(
                tool_name,
                ActionRisk::DestructiveOrPrivilege,
                args_digest,
                ctx.now_ns,
                err,
            );
        }
        let Some(spec) = find_tool(tool_name) else {
            return self.fail_with_receipt(
                tool_name,
                ActionRisk::DestructiveOrPrivilege,
                args_digest,
                ctx.now_ns,
                McpError::ToolNotFound {
                    server_id: APP_CONTROL_SERVER_ID.to_owned(),
                    tool_name: tool_name.to_owned(),
                },
            );
        };
        if let Err(err) = Self::check_trust_and_mode(spec, ctx) {
            return self.fail_with_receipt(
                spec.name,
                spec.action_risk,
                args_digest,
                ctx.now_ns,
                err,
            );
        }
        if let Err(err) = self.evaluate_cedar(spec, ctx, args_digest) {
            return self.fail_with_receipt(
                spec.name,
                spec.action_risk,
                args_digest,
                ctx.now_ns,
                err,
            );
        }
        let out = match self.dispatch(spec.name, args) {
            Ok(v) => v,
            Err(err) => {
                return self.fail_with_receipt(
                    spec.name,
                    spec.action_risk,
                    args_digest,
                    ctx.now_ns,
                    err,
                );
            }
        };
        let (scrubbed, _redactions) = scrub_mcp_json_value(&out);
        self.record_receipt(
            spec.name,
            spec.action_risk,
            true,
            "permit",
            args_digest,
            ctx.now_ns,
        );
        Ok(scrubbed)
    }

    /// Handles `tools/list` and `tools/call` JSON-RPC 2.0 requests for `srx-app-control`.
    #[must_use]
    pub fn handle_jsonrpc(
        &self,
        req: &JsonRpcRequest,
        ctx: &AppControlCallContext,
    ) -> JsonRpcResponse {
        if !req.validate() {
            return JsonRpcResponse::err(
                req.id,
                JSONRPC_ERR_INVALID_REQUEST,
                "request jsonrpc version must be 2.0",
            );
        }
        match req.method {
            McpMethod::ToolsList => {
                let tools: Vec<Value> = self
                    .list_tools()
                    .into_iter()
                    .map(|t| {
                        let input_schema: Value =
                            serde_json::from_str(&t.schema_json).unwrap_or_else(|_| json!({}));
                        json!({
                            "name": t.stub.name,
                            "description": t.stub.summary_stub,
                            "inputSchema": input_schema,
                        })
                    })
                    .collect();
                JsonRpcResponse::ok(req.id, json!({ "tools": tools }))
            }
            McpMethod::ToolsCall => {
                if let Err(err) = check_json_depth(&req.params, MAX_JSON_NESTING_DEPTH) {
                    return JsonRpcResponse::err(
                        req.id,
                        JSONRPC_ERR_INVALID_PARAMS,
                        sanitize_bounded_text(
                            &err.to_string(),
                            MAX_APP_CONTROL_RECEIPT_REASON_BYTES,
                        ),
                    );
                }
                let params: ToolsCallParams = match serde_json::from_value(req.params.clone()) {
                    Ok(p) => p,
                    Err(e) => {
                        return JsonRpcResponse::err(
                            req.id,
                            JSONRPC_ERR_INVALID_PARAMS,
                            sanitize_bounded_text(
                                &format!("invalid tools/call params: {e}"),
                                MAX_APP_CONTROL_RECEIPT_REASON_BYTES,
                            ),
                        );
                    }
                };
                match self.call_tool(&params.name, &params.arguments, ctx) {
                    Ok(structured) => JsonRpcResponse::ok(
                        req.id,
                        json!({
                            "isError": false,
                            "structuredContent": structured,
                        }),
                    ),
                    Err(err @ McpError::PolicyDenied { .. }) => JsonRpcResponse::err(
                        req.id,
                        JSONRPC_ERR_POLICY_DENIED,
                        sanitize_bounded_text(
                            &err.to_string(),
                            MAX_APP_CONTROL_RECEIPT_REASON_BYTES,
                        ),
                    ),
                    Err(err @ McpError::ToolNotFound { .. }) => JsonRpcResponse::err(
                        req.id,
                        JSONRPC_ERR_METHOD_NOT_FOUND,
                        sanitize_bounded_text(
                            &err.to_string(),
                            MAX_APP_CONTROL_RECEIPT_REASON_BYTES,
                        ),
                    ),
                    Err(err) => JsonRpcResponse::err(
                        req.id,
                        JSONRPC_ERR_INVALID_PARAMS,
                        sanitize_bounded_text(
                            &err.to_string(),
                            MAX_APP_CONTROL_RECEIPT_REASON_BYTES,
                        ),
                    ),
                }
            }
            other => JsonRpcResponse::err(
                req.id,
                JSONRPC_ERR_METHOD_NOT_FOUND,
                format!(
                    "method '{}' not supported by {APP_CONTROL_SERVER_ID}",
                    other.as_str()
                ),
            ),
        }
    }
}
