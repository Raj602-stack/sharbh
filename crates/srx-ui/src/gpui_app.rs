//! Native GPUI desktop shell rendered behind the `gpui-native` feature (`ADR-0001`).
//!
//! Connects `DesktopShell` and `DesktopDaemonClient` to native macOS Metal,
//! Linux Wayland/X11, and Windows Direct3D windows through vendored zero-`cbindgen`
//! `gpui_platform_apple` and zero-`option-ext` `zed-font-kit`.

use crate::backend::GpuiSurfaceBackend;
#[cfg(test)]
use crate::daemon::{DesktopLiveResult, DesktopLiveState};
use crate::fonts::DesktopFontProfile;
use crate::gpui::daemon_bridge::{BgIpcDispatcher, WakeupFlag};
use crate::shell::DesktopShell;
#[cfg(test)]
use crate::state::{
    DEFAULT_INSPECTOR_WIDTH_PX, DEFAULT_RAIL_WIDTH_PX, DEFAULT_SPLIT_RATIO, MAX_INSPECTOR_WIDTH_PX,
    MAX_RAIL_WIDTH_PX, WorkbenchLayoutV1,
};
use crate::state::{
    MAX_SPLIT_RATIO, MIN_SPLIT_RATIO, QUOTA_PANEL_FILENAME, QuotaPanelStateV1,
    SESSION_HEADERS_FILENAME, WORKBENCH_LAYOUT_FILENAME, WORKBENCH_LAYOUT_V2_FILENAME,
    WorkbenchLayoutV2, load_or_default_quota_panel_file, load_or_migrate_workbench_layout_v2,
};
use crate::terminal::TerminalScreen;
use crate::workspace::WorkspaceWorkbenchState;
use crate::zed_ai::{EditPredictionController, InlineAssistantController};
use crate::zed_collab::CollabWorkbenchModel;
use crate::zed_delta::ZedDeltaWorkbench;
#[cfg(test)]
use crate::zed_runtime::DapStepAction;
use crate::zed_runtime::{
    DapWorkbenchModel, ExtensionWorkbenchModel, RemoteWorkbenchModel, ReplWorkbenchModel,
};
use gpui::{
    Bounds, ClipboardItem, Context, FocusHandle, KeyDownEvent, MouseButton, MouseMoveEvent,
    MouseUpEvent, Pixels, ScrollHandle, SharedString, Subscription, Task, UniformListScrollHandle,
    Window, canvas, div, prelude::*, relative,
};
#[cfg(test)]
use gpui::{WindowBackgroundAppearance, point};
#[cfg(test)]
use srx_editor::TextBuffer;
use srx_icons::theme::ThemeId;
#[cfg(test)]
use srx_kit::{DiffScopeMode, PacingTier, ReviewHunkEntry};
use srx_kit::{
    OverlayKind, PartFlushReport, PartRegion, PlanDagLayout, SurfaceError, WorkspaceMode,
};
#[cfg(test)]
use srx_proto::ChangeId;
use srx_proto::{
    IndexStatusResp, LoopStartResponse, MapRpcResponse, McpCallResp, McpGrantDto, McpProbeResp,
    McpStatusResp, PlanGetResponse, PlanListItem, RelayProbeResp, RelayStatusResp, ReportDraft,
    ReportValidationResult, VerifySelfTestResp, VerifyStatusResp, WorkDispatchResponse,
};
use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::rc::Rc;

use crate::gpui::state::HunkHeaderMap;
pub use crate::gpui::state::{
    DesktopBrowserToolState, DesktopIdeAssistState, DesktopSettingsDeskState,
    DesktopTasksToolState, InputTarget, MAX_INPUT_BUF_BYTES, MAX_PARSED_HUNKS,
    MAX_TERMINAL_SCROLLBACK_BYTES, MAX_WORKTREE_DIFF_BYTES, MainStageOverlay, PendingThreadJoin,
    QuotaOverrideScope, ReviewSubTab, RotationNotice, SettingsSection, VsCodeImportUiSummary,
    append_bounded_utf8, compute_repo_root_hash, parse_unified_diff_hunks, rgba8_to_gpui,
};
#[cfg(feature = "gpui-native")]
pub use crate::gpui::window::{
    NativeBenchOptions, run_native_bench, run_native_window, run_native_window_with_fonts,
    run_native_window_with_morph, run_native_window_with_morph_level,
};
pub use crate::gpui::window::{native_backend_label, resolve_native_window_background};

pub struct SharbhDesktopView {
    pub shell: DesktopShell,
    pub active_stage_overlay: Option<MainStageOverlay>,
    pub selected_worktree: Option<String>,
    pub selected_run: Option<String>,
    pub selected_session: Option<String>,
    pub session_cursors: BTreeMap<String, u64>,
    pub terminal_emulators: BTreeMap<String, TerminalScreen>,
    pub terminal_drawer_open: bool,
    pub terminal_drawer_expanded: bool,
    pub sidebar_collapsed: bool,
    pub rail_width_px: f32,
    pub inspector_width_px: f32,
    pub open_tabs: Vec<String>,
    pub terminal_split_axis: srx_kit::PaneSplitAxis,
    pub terminal_maximized: bool,
    pub split_ratio: f32,
    pub(crate) active_resize: Option<crate::gpui::splits::ResizeHandle>,
    pub(crate) resize_origin_px: f32,
    pub(crate) resize_start_val: f32,
    pub(crate) center_stage_size_px: (f32, f32),
    pub inspector_open: bool,
    pub review_sub_tab: ReviewSubTab,
    pub bottom_drawer_tab: srx_kit::BottomPanelTab,
    pub quota_panel: QuotaPanelStateV1,
    pub quota_override_scope: QuotaOverrideScope,
    pub rotation_notice: Option<RotationNotice>,
    pub(crate) last_active_account: Option<(String, String, String)>,
    pub minimap_visible: bool,
    pub breadcrumbs_visible: bool,
    pub sticky_scroll_visible: bool,
    pub outline_visible: bool,
    pub multi_diff_visible: bool,
    pub preview_mode: crate::subsystems::PreviewSurfaceMode,
    pub show_boilerplate_hunks: bool,
    pub palette_open: bool,
    pub palette_query: String,
    pub palette_selected: usize,
    pub settings_open: bool,
    pub settings_section: SettingsSection,
    pub morph_popover_open: bool,
    pub identity_popover_open: bool,
    pub settings_scope: srx_kit::SettingScope,
    pub settings_modified_only: bool,
    pub settings_raw_view: bool,
    pub keybindings_query: String,
    pub vscode_import_summary: Option<VsCodeImportUiSummary>,
    pub problems_filter_severity: u8,
    pub centered_layout_enabled: bool,
    pub distraction_free: bool,
    pub keymap_preset: srx_kit::KeymapPreset,
    pub imported_sublime_rules: Vec<srx_kit::KeybindingRule>,
    pub imported_sublime_snippets: Vec<srx_kit::SublimeSnippet>,
    pub imported_sublime_color_scheme: Option<srx_kit::SublimeColorScheme>,
    pub last_sublime_import_report: Option<srx_kit::ImportReport>,
    pub ui_density: srx_kit::density::UiDensity,
    pub(crate) pending_deferred_sync: bool,
    pub approval_capsule_open: bool,
    pub approval_esc_hint_visible: bool,
    pub approval_selected: usize,
    pub(crate) approval_dwell_started_at: Option<std::time::Instant>,
    pub ime_state: crate::gpui::input::TextInputImeState,
    pub term_selection: Option<((usize, usize), (usize, usize))>,
    pub term_dragging: bool,
    pub(crate) term_scroll_accum_px: f32,
    pub(crate) last_term_dims: BTreeMap<String, (u16, u16)>,
    pub last_term_bounds: Option<Bounds<Pixels>>,
    pub(crate) last_term_bounds_cell: Rc<Cell<Option<Bounds<Pixels>>>>,
    pub(crate) last_term_metrics_cell: Rc<Cell<(f32, f32)>>,
    pub(crate) term_render_cache: Rc<RefCell<crate::gpui::pty::TerminalRenderCache>>,
    pub(crate) code_decoration_cache: Rc<RefCell<crate::gpui::code::LineDecorationCache>>,
    pub(crate) pending_term_resize_seq: u64,
    pub(crate) pending_term_resize_dims: Option<(String, u16, u16)>,
    pub(crate) term_resize_task: Option<Task<()>>,
    pub terminal_height_px: f32,
    pub(crate) repo_root_hash: [u8; 32],
    pub(crate) daemon_worker: Option<crate::daemon::DaemonWorker>,
    pub(crate) daemon_wakeup: std::sync::Arc<WakeupFlag>,
    pub(crate) bg_ipc: BgIpcDispatcher,
    pub(crate) daemon_req_seq: u64,
    pub(crate) daemon_worker_drain_task: Option<Task<()>>,
    pub chat_turn: srx_kit::ChatTurnViewState,
    pub chat_backends: Option<srx_proto::ChatBackendListResp>,
    pub(crate) chat_stream_worker: Option<crate::daemon_chat::DesktopChatStreamWorker>,
    pub raster_cache: crate::media::RasterLruCache,
    pub(crate) raster_decode_task: Option<Task<()>>,
    pub rail_scroll: ScrollHandle,
    pub code_scroll: UniformListScrollHandle,
    pub diff_scroll: UniformListScrollHandle,
    pub diff_truncated: bool,
    pub inspector_scroll: ScrollHandle,
    pub thread_scroll: ScrollHandle,
    pub collapsed_dirs: BTreeSet<String>,
    pub last_part_flush: PartFlushReport,
    pub window_dormant: bool,
    pub live_stream_loop_running: bool,
    pub(crate) morph_clock_start: std::time::Instant,
    pub(crate) surface_config_path: Option<PathBuf>,
    pub tv_disconnected_secs: u64,
    pub tv_minute_tick: u64,
    pub(crate) prior_input: InputTarget,
    pub streaming_enabled: bool,
    pub stream_poll_count: u64,
    pub selected_hunk_index: usize,
    pub(crate) hunk_headers: HunkHeaderMap,
    pub(crate) last_rejected_patches: Vec<String>,
    pub last_map: Option<MapRpcResponse>,
    pub last_work_dispatch: Option<WorkDispatchResponse>,
    pub last_loop_start: Option<LoopStartResponse>,
    pub plan_mermaid: Option<String>,
    pub plan_layout: Option<PlanDagLayout>,
    pub plan_direction_lr: bool,
    pub plan_items: Vec<PlanListItem>,
    pub selected_plan_key: Option<String>,
    pub selected_plan_detail: Option<PlanGetResponse>,
    pub last_index_status: Option<IndexStatusResp>,
    pub outliner: crate::gpui::outliner::DesktopOutlinerState,
    pub last_verify_status: Option<VerifyStatusResp>,
    pub last_verify_self_test: Option<VerifySelfTestResp>,
    pub last_relay_status: Option<RelayStatusResp>,
    pub last_relay_probe: Option<RelayProbeResp>,
    pub last_mcp_status: Option<McpStatusResp>,
    pub last_mcp_probe: Option<McpProbeResp>,
    pub last_mcp_grants: Vec<McpGrantDto>,
    pub last_mcp_call: Option<McpCallResp>,
    pub active_report_draft: Option<ReportDraft>,
    pub active_report_validation: Option<ReportValidationResult>,
    pub workspace: WorkspaceWorkbenchState,
    pub oc: crate::opencode_desk::OpenCodeDeskState,
    pub ide_assist: DesktopIdeAssistState,
    pub browser_tool: DesktopBrowserToolState,
    pub tasks_tool: DesktopTasksToolState,
    pub settings_desk: DesktopSettingsDeskState,
    pub eval_gate: srx_kit::EvalGateView,
    pub zed_prediction: EditPredictionController,
    pub zed_inline: InlineAssistantController,
    pub zed_dap: DapWorkbenchModel,
    pub zed_repl: ReplWorkbenchModel,
    pub zed_remote: RemoteWorkbenchModel,
    pub zed_extensions: ExtensionWorkbenchModel,
    pub zed_collab: CollabWorkbenchModel,
    pub pending_thread_join: Option<PendingThreadJoin>,
    pub(crate) deep_link_guard: crate::security::DeepLinkGuard,
    pub zed_delta: ZedDeltaWorkbench,
    pub roam: crate::roam::RoamDesktopState,
    pub active_input: InputTarget,
    pub editor_line_buf: String,
    pub editor_find_buf: String,
    pub session_input_buf: String,
    focus_handle: Option<FocusHandle>,
    pub status_message: String,
    pub(crate) worktree_counter: u32,
    pub(crate) run_counter: u32,
    pub(crate) plan_task_counter: u32,
    pub(crate) zen_saved_sidebar_collapsed: Option<bool>,
    pub(crate) df_saved_chrome: Option<(bool, bool, bool)>,
    pub focus_restore_stack: srx_kit::FocusRestoreStack,
    pub active_drawer_tool: srx_kit::ToolId,
    pub last_bg_tasks: Option<srx_proto::BgTasksSummaryResp>,
    pub last_orca_mailbox: Vec<srx_proto::MailboxMessage>,
    pub last_media_stat: Option<srx_proto::MediaStatRangeResp>,
    pub last_media_preview: Option<srx_proto::MediaRenderPreviewResp>,
    pub media_preview_zoom: f32,
    pub last_webview_health: Option<srx_proto::WebviewHealthResp>,
    #[allow(dead_code)]
    pub(crate) platform_subscriptions: Vec<Subscription>,
}

impl SharbhDesktopView {
    /// Returns `true` when a live `0x00CE` chat turn is active.
    #[must_use]
    pub fn has_active_chat_turn(&self) -> bool {
        matches!(
            self.chat_turn.phase,
            srx_kit::ChatTurnPhase::Queued
                | srx_kit::ChatTurnPhase::Running
                | srx_kit::ChatTurnPhase::AwaitingApproval
                | srx_kit::ChatTurnPhase::ToolExecuting
        )
    }

    /// Spawns the background `0x00CE` chat stream worker when connected to `srxd`.
    pub(crate) fn ensure_chat_stream_worker(&mut self) {
        if self.chat_stream_worker.is_some() {
            return;
        }
        let Some(sd) = self.shell.daemon_state_dir() else {
            return;
        };
        let wakeup = std::sync::Arc::clone(&self.daemon_wakeup);
        let cb: crate::daemon_chat::WakeupCallback = std::sync::Arc::new(move || wakeup.notify());
        let worker = crate::daemon_chat::DesktopChatStreamWorker::spawn(
            sd,
            self.oc.active_session_id.clone(),
            Some(cb),
        );
        let _ = worker.send(crate::daemon_chat::DesktopChatCommand::RefreshBackends {
            worktree_root: None,
            force_refresh: false,
        });
        self.chat_stream_worker = Some(worker);
    }

    /// Drains pending updates from the background `0x00CE` chat stream worker.
    pub(crate) fn drain_chat_stream_updates(&mut self) -> usize {
        let Some(worker) = self.chat_stream_worker.as_ref() else {
            return 0;
        };
        let updates = worker.drain_updates();
        let count = updates.len();
        for upd in updates {
            match upd {
                crate::daemon_chat::DesktopChatUpdate::State(next) => {
                    let prev_phase = self.chat_turn.phase;
                    if let Some(sid) = next.session_id.clone() {
                        self.oc.active_session_id = Some(sid);
                    }
                    if next.pending_approval.is_some()
                        && self
                            .chat_turn
                            .pending_approval
                            .as_ref()
                            .map(|p| &p.approval_id)
                            != next.pending_approval.as_ref().map(|p| &p.approval_id)
                    {
                        self.approval_capsule_open = true;
                        self.approval_dwell_started_at = Some(std::time::Instant::now());
                    } else if next.pending_approval.is_none()
                        && self.chat_turn.pending_approval.is_some()
                    {
                        self.approval_capsule_open = false;
                        self.approval_dwell_started_at = None;
                    }
                    if next.phase == srx_kit::ChatTurnPhase::Failed
                        && prev_phase != srx_kit::ChatTurnPhase::Failed
                        && let Some((code, detail)) = &next.last_error
                    {
                        self.status_message =
                            crate::daemon_chat::desktop_error_banner(*code, detail);
                    }
                    self.chat_turn = *next;
                }
                crate::daemon_chat::DesktopChatUpdate::Backends(resp) => {
                    self.chat_backends = Some(resp);
                }
                crate::daemon_chat::DesktopChatUpdate::UndoResult(resp) => {
                    self.status_message = crate::daemon_chat::format_desktop_revert_summary(&resp);
                }
                crate::daemon_chat::DesktopChatUpdate::Notice(msg)
                | crate::daemon_chat::DesktopChatUpdate::Error(msg) => {
                    self.status_message = msg;
                }
            }
        }
        count
    }

    /// Creates a native desktop view and runs one non-fatal daemon sync when `state_dir` is set.
    pub fn new(
        state_dir: Option<PathBuf>,
        kiosk_tv: bool,
        theme_id: ThemeId,
        cvd_safe: bool,
    ) -> Self {
        Self::with_workspace(state_dir, None, kiosk_tv, theme_id, cvd_safe)
    }

    /// Creates a native desktop view with optional daemon `state_dir` and `workspace_root`.
    pub fn with_workspace(
        state_dir: Option<PathBuf>,
        workspace_root: Option<PathBuf>,
        kiosk_tv: bool,
        theme_id: ThemeId,
        cvd_safe: bool,
    ) -> Self {
        Self::with_workspace_inner(
            state_dir,
            workspace_root,
            kiosk_tv,
            theme_id,
            cvd_safe,
            false,
        )
    }

    /// Creates a desktop view that defers `sync_daemon()` and `workspace.rescan()` off frame 0 (`FF-175`).
    pub fn with_workspace_deferred(
        state_dir: Option<PathBuf>,
        workspace_root: Option<PathBuf>,
        kiosk_tv: bool,
        theme_id: ThemeId,
        cvd_safe: bool,
    ) -> Self {
        Self::with_workspace_inner(
            state_dir,
            workspace_root,
            kiosk_tv,
            theme_id,
            cvd_safe,
            true,
        )
    }

    fn with_workspace_inner(
        state_dir: Option<PathBuf>,
        workspace_root: Option<PathBuf>,
        kiosk_tv: bool,
        theme_id: ThemeId,
        cvd_safe: bool,
        defer_initial_sync: bool,
    ) -> Self {
        let boot_start = std::time::Instant::now();
        let backend = Box::new(GpuiSurfaceBackend::for_os(std::env::consts::OS, kiosk_tv));
        let mut shell = DesktopShell::new(backend, kiosk_tv, theme_id);
        shell.set_theme(theme_id, cvd_safe);
        let has_state_dir = state_dir.is_some();
        let mut status_message = if let Some(dir) = state_dir {
            shell.attach_daemon(dir);
            if defer_initial_sync {
                "Connecting to srxd...".to_owned()
            } else {
                match shell.sync_daemon() {
                    Ok(state) => format!(
                        "Synced srxd: {} worktrees, {} sessions.",
                        state.worktrees.len(),
                        state.sessions.len()
                    ),
                    Err(_) => "Daemon offline. Click Refresh to retry.".to_owned(),
                }
            }
        } else {
            "No daemon path set. Pass --state-dir to connect.".to_owned()
        };

        let mut workspace = WorkspaceWorkbenchState::new(workspace_root);
        let mut zed_delta = ZedDeltaWorkbench::default();
        if let Some(root) = workspace.root.clone() {
            let _ = zed_delta.load_workspace_zed_configs(&root);
            if !defer_initial_sync {
                match workspace.rescan() {
                    Ok(count) => {
                        if status_message.starts_with("No daemon path set.") {
                            status_message = format!("Indexed {count} workspace files.");
                        }
                    }
                    Err(err) => {
                        status_message = format!("Workspace scan failed: {err}");
                    }
                }
            }
        }

        let selected_worktree = shell.live_state().worktrees.first().map(|w| w.id.clone());
        let selected_run = shell.live_state().runs.first().map(|r| r.id.clone());
        let selected_session = shell
            .live_state()
            .sessions
            .first()
            .map(|s| s.session_id.clone());

        let state_dir_owned = shell.daemon_state_dir();
        let repo_root_hash =
            compute_repo_root_hash(workspace.root.as_deref(), state_dir_owned.as_deref());
        let mut layout_v2 = WorkbenchLayoutV2::default_for_repo(repo_root_hash);
        let mut layout_migration_outcome = "default";
        let mut quota_panel = QuotaPanelStateV1::default();
        if let Some(dir) = shell.daemon_state_dir() {
            let v2_path = dir.join(WORKBENCH_LAYOUT_V2_FILENAME);
            let v2_existed = v2_path.exists();
            if let Ok(outcome) = load_or_migrate_workbench_layout_v2(
                &v2_path,
                Some(&dir.join(WORKBENCH_LAYOUT_FILENAME)),
                repo_root_hash,
            ) {
                layout_migration_outcome = if outcome.rotated_corrupt {
                    "rotated_corrupt"
                } else if outcome.migrated_from_v1 {
                    "migrated_v1"
                } else if v2_existed {
                    "loaded_v2"
                } else {
                    "default"
                };
                layout_v2 = outcome.layout;
            }
            if let Ok(qp) = load_or_default_quota_panel_file(&dir.join(QUOTA_PANEL_FILENAME)) {
                quota_panel = qp;
            }
        }
        let target_mode = if layout_v2.workspace_mode == "ide_full" {
            WorkspaceMode::IdeFull
        } else {
            WorkspaceMode::ThreadFirst
        };
        shell.sync_layout_mode(target_mode);
        let active_drawer_tool = match layout_v2.active_drawer_tool.as_str() {
            "plugins" => srx_kit::ToolId::Plugins,
            "background_tasks" => srx_kit::ToolId::BackgroundTasks,
            "block_stack" => srx_kit::ToolId::BlockStack,
            "browser" => srx_kit::ToolId::Browser,
            "media" => srx_kit::ToolId::Media,
            _ => srx_kit::ToolId::Review,
        };
        let bottom_drawer_tab = srx_kit::BottomPanelTab::Terminal;
        shell.ide_mut().settings_search = srx_kit::SettingsSearchModel::new(vec![
            srx_kit::SettingSchemaItem {
                key: "editor.minimap.enabled".to_owned(),
                title: "Minimap Enabled".to_owned(),
                description: "Show compact minimap overview strip in the code pane.".to_owned(),
                default_value: srx_kit::SettingValue::Bool(true),
                security_sensitive: false,
            },
            srx_kit::SettingSchemaItem {
                key: "breadcrumbs.enabled".to_owned(),
                title: "Breadcrumbs Enabled".to_owned(),
                description: "Show file path breadcrumb navigation bar.".to_owned(),
                default_value: srx_kit::SettingValue::Bool(true),
                security_sensitive: false,
            },
            srx_kit::SettingSchemaItem {
                key: "editor.stickyScroll.enabled".to_owned(),
                title: "Sticky Scroll Enabled".to_owned(),
                description: "Pin enclosing scope headers at top of viewport.".to_owned(),
                default_value: srx_kit::SettingValue::Bool(true),
                security_sensitive: false,
            },
            srx_kit::SettingSchemaItem {
                key: "editor.wordWrap".to_owned(),
                title: "Word Wrap".to_owned(),
                description: "Wrap long editor lines to fit viewport width.".to_owned(),
                default_value: srx_kit::SettingValue::Bool(false),
                security_sensitive: false,
            },
            srx_kit::SettingSchemaItem {
                key: "security.workspace.trust.enabled".to_owned(),
                title: "Workspace Trust".to_owned(),
                description: "Fail-closed trust gate (cannot be weakened by workspace settings)."
                    .to_owned(),
                default_value: srx_kit::SettingValue::Bool(true),
                security_sensitive: true,
            },
        ]);
        shell.ide_mut().keybindings_editor = srx_kit::KeybindingEditorModel::new(vec![
            srx_kit::KeybindingEditorRow {
                command_id: "workbench.action.showCommands".to_owned(),
                key_chord: "Cmd+K".to_owned(),
                when_clause: None,
                source: "default".to_owned(),
                is_removal: false,
            },
            srx_kit::KeybindingEditorRow {
                command_id: "workbench.action.toggleSidebarVisibility".to_owned(),
                key_chord: "Cmd+B".to_owned(),
                when_clause: None,
                source: "default".to_owned(),
                is_removal: false,
            },
            srx_kit::KeybindingEditorRow {
                command_id: "workbench.action.togglePanel".to_owned(),
                key_chord: "Cmd+J".to_owned(),
                when_clause: None,
                source: "default".to_owned(),
                is_removal: false,
            },
            srx_kit::KeybindingEditorRow {
                command_id: "workbench.action.openSettings".to_owned(),
                key_chord: "Cmd+,".to_owned(),
                when_clause: None,
                source: "default".to_owned(),
                is_removal: false,
            },
            srx_kit::KeybindingEditorRow {
                command_id: "workbench.action.splitEditor".to_owned(),
                key_chord: "Cmd+\\".to_owned(),
                when_clause: None,
                source: "default".to_owned(),
                is_removal: false,
            },
            srx_kit::KeybindingEditorRow {
                command_id: "sharbh.approval.toggleCapsule".to_owned(),
                key_chord: "Alt+A".to_owned(),
                when_clause: None,
                source: "default".to_owned(),
                is_removal: false,
            },
        ]);

        let daemon_wakeup = std::sync::Arc::new(WakeupFlag::default());
        let bg_ipc = BgIpcDispatcher::new(std::sync::Arc::clone(&daemon_wakeup));
        let boot_ms = u64::try_from(boot_start.elapsed().as_millis()).unwrap_or(0);
        shell.record_shell_boot_telemetry(boot_ms, boot_ms, layout_migration_outcome);

        let mut view = Self {
            shell,
            active_stage_overlay: None,
            selected_worktree,
            selected_run,
            selected_session,
            session_cursors: BTreeMap::new(),
            terminal_emulators: BTreeMap::new(),
            terminal_drawer_open: layout_v2.terminal_drawer_open,
            terminal_drawer_expanded: false,
            sidebar_collapsed: layout_v2.rail_collapsed,
            rail_width_px: layout_v2.rail_width_px,
            inspector_width_px: layout_v2.drawer_width_px,
            open_tabs: Vec::new(),
            terminal_split_axis: srx_kit::PaneSplitAxis::Horizontal,
            terminal_maximized: false,
            split_ratio: layout_v2.split_ratio,
            active_resize: None,
            resize_origin_px: 0.0,
            resize_start_val: 0.0,
            center_stage_size_px: (900.0, 600.0),
            inspector_open: layout_v2.drawer_open,
            review_sub_tab: ReviewSubTab::Diff,
            quota_panel,
            quota_override_scope: QuotaOverrideScope::default(),
            rotation_notice: None,
            last_active_account: None,
            bottom_drawer_tab,
            minimap_visible: true,
            breadcrumbs_visible: true,
            sticky_scroll_visible: true,
            outline_visible: false,
            multi_diff_visible: false,
            preview_mode: crate::subsystems::PreviewSurfaceMode::Markdown,
            show_boilerplate_hunks: false,
            palette_open: false,
            palette_query: String::new(),
            palette_selected: 0,
            settings_open: false,
            settings_section: SettingsSection::Appearance,
            morph_popover_open: false,
            identity_popover_open: false,
            settings_scope: srx_kit::SettingScope::UserGlobal,
            settings_modified_only: false,
            settings_raw_view: false,
            keybindings_query: String::new(),
            vscode_import_summary: None,
            problems_filter_severity: 0,
            centered_layout_enabled: false,
            distraction_free: false,
            keymap_preset: srx_kit::KeymapPreset::Cua,
            imported_sublime_rules: Vec::new(),
            imported_sublime_snippets: Vec::new(),
            imported_sublime_color_scheme: None,
            last_sublime_import_report: None,
            ui_density: if kiosk_tv {
                srx_kit::density::UiDensity::Comfortable
            } else {
                srx_kit::CANONICAL_SURFACE_DEFAULTS.density
            },
            pending_deferred_sync: defer_initial_sync,
            approval_capsule_open: false,
            approval_esc_hint_visible: false,
            approval_selected: 0,
            approval_dwell_started_at: None,
            ime_state: crate::gpui::input::TextInputImeState::default(),
            term_selection: None,
            term_dragging: false,
            term_scroll_accum_px: 0.0,
            last_term_dims: BTreeMap::new(),
            last_term_bounds: None,
            last_term_bounds_cell: Rc::new(Cell::new(None)),
            last_term_metrics_cell: Rc::new(Cell::new((
                crate::gpui::tokens::TERM_CELL_W_APPROX,
                crate::gpui::tokens::TERM_LINE_H,
            ))),
            term_render_cache: Rc::new(RefCell::new(crate::gpui::pty::TerminalRenderCache::new())),
            code_decoration_cache: Rc::new(RefCell::new(
                crate::gpui::code::LineDecorationCache::new(),
            )),
            pending_term_resize_seq: 0,
            pending_term_resize_dims: None,
            term_resize_task: None,
            terminal_height_px: layout_v2.terminal_height_px,
            repo_root_hash,
            daemon_worker: None,
            daemon_wakeup,
            bg_ipc,
            daemon_req_seq: 0,
            daemon_worker_drain_task: None,
            chat_turn: srx_kit::ChatTurnViewState::default(),
            chat_backends: None,
            chat_stream_worker: None,
            raster_cache: crate::media::RasterLruCache::new(),
            raster_decode_task: None,
            rail_scroll: ScrollHandle::new(),
            code_scroll: UniformListScrollHandle::new(),
            diff_scroll: UniformListScrollHandle::new(),
            diff_truncated: false,
            inspector_scroll: ScrollHandle::new(),
            thread_scroll: ScrollHandle::new(),
            collapsed_dirs: BTreeSet::new(),
            last_part_flush: PartFlushReport::default(),
            window_dormant: false,
            live_stream_loop_running: false,
            morph_clock_start: std::time::Instant::now(),
            surface_config_path: None,
            tv_disconnected_secs: 0,
            tv_minute_tick: 0,
            prior_input: InputTarget::None,
            streaming_enabled: has_state_dir,
            stream_poll_count: 0,
            selected_hunk_index: 0,
            hunk_headers: BTreeMap::new(),
            last_rejected_patches: Vec::new(),
            last_map: None,
            last_work_dispatch: None,
            last_loop_start: None,
            plan_mermaid: None,
            plan_layout: None,
            plan_direction_lr: false,
            plan_items: Vec::new(),
            selected_plan_key: None,
            selected_plan_detail: None,
            last_index_status: None,
            outliner: crate::gpui::outliner::DesktopOutlinerState::default(),
            last_verify_status: None,
            last_verify_self_test: None,
            last_relay_status: None,
            last_relay_probe: None,
            last_mcp_status: None,
            last_mcp_probe: None,
            last_mcp_grants: Vec::new(),
            last_mcp_call: None,
            active_report_draft: None,
            active_report_validation: None,
            workspace,
            oc: crate::opencode_desk::OpenCodeDeskState::default(),
            ide_assist: DesktopIdeAssistState::default(),
            browser_tool: DesktopBrowserToolState::default(),
            tasks_tool: DesktopTasksToolState::default(),
            settings_desk: DesktopSettingsDeskState::default(),
            eval_gate: srx_kit::EvalGateView::default(),
            zed_prediction: EditPredictionController::default(),
            zed_inline: InlineAssistantController::default(),
            zed_dap: DapWorkbenchModel::default(),
            zed_repl: ReplWorkbenchModel::default(),
            zed_remote: RemoteWorkbenchModel::default(),
            zed_extensions: ExtensionWorkbenchModel::default(),
            zed_collab: CollabWorkbenchModel::new("local-peer"),
            pending_thread_join: None,
            last_orca_mailbox: Vec::new(),
            deep_link_guard: crate::security::DeepLinkGuard::new(),
            zed_delta,
            roam: crate::roam::RoamDesktopState {
                kiosk_tv,
                ..crate::roam::RoamDesktopState::default()
            },
            active_input: InputTarget::None,
            editor_line_buf: String::new(),
            editor_find_buf: String::new(),
            session_input_buf: String::new(),
            focus_handle: None,
            status_message,
            worktree_counter: 1,
            run_counter: 1,
            plan_task_counter: 1,
            zen_saved_sidebar_collapsed: None,
            df_saved_chrome: None,
            focus_restore_stack: srx_kit::FocusRestoreStack::new(),
            active_drawer_tool,
            last_bg_tasks: None,
            last_media_stat: None,
            last_media_preview: None,
            media_preview_zoom: 1.0,
            last_webview_health: None,
            platform_subscriptions: Vec::new(),
        };
        if let Some(dir) = view.shell.daemon_state_dir()
            && view.oc.sessions.is_empty()
        {
            let _ = view.hydrate_session_headers_from_path(&dir.join(SESSION_HEADERS_FILENAME));
        }
        view
    }

    /// Attaches a GPUI [`FocusHandle`] created inside a live window context.
    pub fn set_focus_handle(&mut self, handle: FocusHandle) {
        self.focus_handle = Some(handle);
    }

    /// Toggles collapsed state for an explorer directory path and returns `true` if now collapsed.
    pub fn toggle_dir_collapsed(&mut self, dir: &str) -> bool {
        if self.collapsed_dirs.contains(dir) {
            self.collapsed_dirs.remove(dir);
            false
        } else {
            self.collapsed_dirs.insert(dir.to_owned());
            true
        }
    }

    /// Creates a desktop view with an optional workspace root and verified sidecar font profile.
    pub fn with_workspace_and_fonts(
        state_dir: Option<PathBuf>,
        workspace_root: Option<PathBuf>,
        kiosk_tv: bool,
        theme_id: ThemeId,
        cvd_safe: bool,
        font_profile: Option<&str>,
        font_dirs: &[PathBuf],
    ) -> Self {
        Self::with_workspace_and_fonts_inner(
            state_dir,
            workspace_root,
            kiosk_tv,
            theme_id,
            cvd_safe,
            font_profile,
            font_dirs,
            false,
        )
    }

    /// Creates a desktop view with sidecar fonts while deferring daemon and workspace scans off frame 0 (`FF-175`).
    #[allow(clippy::too_many_arguments)]
    pub fn with_workspace_and_fonts_deferred(
        state_dir: Option<PathBuf>,
        workspace_root: Option<PathBuf>,
        kiosk_tv: bool,
        theme_id: ThemeId,
        cvd_safe: bool,
        font_profile: Option<&str>,
        font_dirs: &[PathBuf],
    ) -> Self {
        Self::with_workspace_and_fonts_inner(
            state_dir,
            workspace_root,
            kiosk_tv,
            theme_id,
            cvd_safe,
            font_profile,
            font_dirs,
            true,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn with_workspace_and_fonts_inner(
        state_dir: Option<PathBuf>,
        workspace_root: Option<PathBuf>,
        kiosk_tv: bool,
        theme_id: ThemeId,
        cvd_safe: bool,
        font_profile: Option<&str>,
        font_dirs: &[PathBuf],
        defer_initial_sync: bool,
    ) -> Self {
        let mut view = Self::with_workspace_inner(
            state_dir,
            workspace_root,
            kiosk_tv,
            theme_id,
            cvd_safe,
            defer_initial_sync,
        );
        if let Some(slug) = font_profile {
            let fp = view.shell.apply_font_profile(slug, font_dirs);
            view.status_message = match fp.fallback_reason {
                Some(reason) => format!(
                    "Font: {} (fallback: {})",
                    fp.effective.as_str(),
                    reason.as_str()
                ),
                None => format!(
                    "Font: {} ({} sidecars)",
                    fp.effective.as_str(),
                    fp.sidecar_fonts.len()
                ),
            };
        }
        view.observe_quota_rotation();
        view
    }

    /// Runs deferred initial `sync_daemon()` and `workspace.rescan()` after frame 0 (`FF-175`).
    pub fn run_deferred_initial_sync(&mut self) {
        if !self.pending_deferred_sync {
            return;
        }
        self.pending_deferred_sync = false;
        if self.shell.daemon_state_dir().is_some() {
            match self.shell.sync_daemon() {
                Ok(state) => {
                    self.selected_worktree = state.worktrees.first().map(|w| w.id.clone());
                    self.selected_run = state.runs.first().map(|r| r.id.clone());
                    self.selected_session = state.sessions.first().map(|s| s.session_id.clone());
                    self.status_message = format!(
                        "Synced srxd: {} worktrees, {} sessions.",
                        state.worktrees.len(),
                        state.sessions.len()
                    );
                    self.observe_quota_rotation();
                }
                Err(_) => {
                    self.status_message = "Daemon offline. Click Refresh to retry.".to_owned();
                }
            }
        }
        if self.workspace.root.is_some() {
            match self.workspace.rescan() {
                Ok(count) => {
                    if self.status_message.starts_with("No daemon path set.")
                        || self.status_message.starts_with("Connecting")
                    {
                        self.status_message = format!("Indexed {count} workspace files.");
                    }
                }
                Err(err) => {
                    self.status_message = format!("Workspace scan failed: {err}");
                }
            }
        }
        self.mark_region_dirty(PartRegion::TopBar);
        self.mark_region_dirty(PartRegion::MainStage);
        self.mark_region_dirty(PartRegion::StatusBar);
    }

    pub(crate) fn apply_action_status(&mut self, res: Result<(), SurfaceError>) {
        if let Err(err) = res {
            self.status_message = format!("Action failed: {err}");
            self.mark_region_dirty(PartRegion::StatusBar);
        }
    }
}

impl Render for SharbhDesktopView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) -> impl IntoElement {
        let _ = self.flush_render_parts();
        if self.shell.is_kiosk_tv() {
            let win_size = window.bounds().size;
            let mut root = div()
                .id("sharbh-tv-kiosk-root")
                .debug_selector(|| "sharbh-tv-kiosk-root".to_owned())
                .size_full()
                .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
                    let ks = &event.keystroke;
                    if this.handle_key_input_full(
                        &ks.key,
                        ks.key_char.as_deref(),
                        ks.modifiers.control,
                        ks.modifiers.platform,
                        ks.modifiers.shift,
                        ks.modifiers.alt,
                    ) {
                        cx.notify();
                    }
                }))
                .child(crate::gpui::kiosk::render_tv_wallboard(
                    self,
                    (f32::from(win_size.width), f32::from(win_size.height)),
                    cx,
                ));
            if let Some(handle) = &self.focus_handle {
                root = root.track_focus(handle);
            }
            return root.into_any_element();
        }
        let frame_start = std::time::Instant::now();
        let prev_profile = self.shell.morph_engine.active_profile();
        let theme_id = self.shell.theme_ref();
        let chrome = self.shell.active_palette();
        let chrome = chrome.chrome();
        let sash_line = crate::gpui::tokens::chrome_border_ref(theme_id, chrome);
        let center = match self.active_stage_overlay {
            None if self.outliner.active => div()
                .flex()
                .flex_col()
                .min_w_0()
                .min_h_0()
                .flex_1()
                .child(crate::gpui::outliner::render_outliner_stage(self, cx))
                .into_any_element(),
            None if self.shell.layout.mode == WorkspaceMode::ThreadFirst => div()
                .flex()
                .flex_col()
                .min_w_0()
                .min_h_0()
                .flex_1()
                .p_3()
                .child(crate::gpui::thread::render_thread_stage(self, cx))
                .into_any_element(),
            None => {
                use crate::gpui::splits::{
                    ResizeHandle, render_horizontal_sash, render_vertical_sash,
                };
                let stacked = self.terminal_split_axis == srx_kit::PaneSplitAxis::Vertical;
                let ratio = self.split_ratio.clamp(MIN_SPLIT_RATIO, MAX_SPLIT_RATIO);
                let entity = cx.entity().downgrade();
                let size_observer = canvas(
                    move |bounds, _, cx| {
                        let w = f32::from(bounds.size.width);
                        let h = f32::from(bounds.size.height);
                        if w > 1.0 && h > 1.0 {
                            let _ = entity.update(cx, |view, _| {
                                view.center_stage_size_px = (w, h);
                            });
                        }
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .inset_0();
                let mut stage = div().relative().flex().min_w_0().min_h_0().flex_1().p_2();
                stage = if stacked {
                    stage.flex_col()
                } else {
                    stage.flex_row()
                };
                stage = stage.child(size_observer);
                let active_split = self.active_resize == Some(ResizeHandle::CenterSplit);
                if !self.terminal_drawer_open {
                    stage.child(crate::gpui::code::render_code_pane(self, cx))
                } else if self.terminal_maximized {
                    stage.child(crate::gpui::pty::render_terminal_pane(self, cx))
                } else if stacked {
                    stage
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .flex_basis(relative(ratio))
                                .flex_shrink_0()
                                .min_w_0()
                                .min_h_0()
                                .pb_1()
                                .child(crate::gpui::code::render_code_pane(self, cx)),
                        )
                        .child(render_horizontal_sash(
                            "sash-center-split",
                            ResizeHandle::CenterSplit,
                            active_split,
                            chrome.accent_primary,
                            sash_line,
                            cx,
                        ))
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .flex_1()
                                .min_w_0()
                                .min_h_0()
                                .pt_1()
                                .child(crate::gpui::pty::render_terminal_pane(self, cx)),
                        )
                } else {
                    stage
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .flex_basis(relative(ratio))
                                .flex_shrink_0()
                                .min_w_0()
                                .min_h_0()
                                .pr_1()
                                .child(crate::gpui::code::render_code_pane(self, cx)),
                        )
                        .child(render_vertical_sash(
                            "sash-center-split",
                            ResizeHandle::CenterSplit,
                            active_split,
                            chrome.accent_primary,
                            sash_line,
                            cx,
                        ))
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .flex_1()
                                .min_w_0()
                                .min_h_0()
                                .pl_1()
                                .child(crate::gpui::pty::render_terminal_pane(self, cx)),
                        )
                }
                .into_any_element()
            }
            Some(other) => {
                let secondary = match other {
                    MainStageOverlay::Board => self.render_board_overlay(cx).into_any_element(),
                    MainStageOverlay::Roadmap => self.render_roadmap_overlay(cx).into_any_element(),
                    MainStageOverlay::Proposals => {
                        self.render_proposals_overlay(cx).into_any_element()
                    }
                    MainStageOverlay::Report => self.render_report_overlay(cx).into_any_element(),
                    MainStageOverlay::Eval => self.render_eval_overlay(cx).into_any_element(),
                };
                let dock_label = match other {
                    MainStageOverlay::Proposals | MainStageOverlay::Roadmap => {
                        Some("Dock in Inspector")
                    }
                    MainStageOverlay::Report => Some("Open in Settings Overlay"),
                    _ => None,
                };
                let ctrl_r =
                    crate::gpui::tokens::morph_control_radius_px(self.shell.active_effect_intent());
                div()
                    .flex()
                    .flex_col()
                    .min_w_0()
                    .min_h_0()
                    .flex_1()
                    .p_3()
                    .gap_2()
                    .child(
                        div()
                            .id("workbench-subview-header")
                            .flex()
                            .flex_row()
                            .items_center()
                            .justify_between()
                            .gap_2()
                            .pb_2()
                            .border_b_1()
                            .border_color(rgba8_to_gpui(sash_line))
                            .child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .gap_2()
                                    .child(
                                        div()
                                            .id("btn-back-to-workbench")
                                            .flex()
                                            .flex_row()
                                            .items_center()
                                            .gap_1()
                                            .px_2()
                                            .py_1()
                                            .rounded(gpui::px(ctrl_r))
                                            .bg(rgba8_to_gpui(chrome.bg_elevated))
                                            .hover(|s| s.bg(rgba8_to_gpui(chrome.bg_hover)))
                                            .text_xs()
                                            .text_color(rgba8_to_gpui(chrome.accent_primary))
                                            .cursor_pointer()
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.close_stage_overlay();
                                                cx.notify();
                                            }))
                                            .child(crate::gpui::assets::icon(
                                                "chevron-left",
                                                12.0,
                                                chrome.accent_primary,
                                            ))
                                            .child("Workbench"),
                                    )
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(rgba8_to_gpui(chrome.fg_muted))
                                            .child("/"),
                                    )
                                    .child(
                                        div()
                                            .text_xs()
                                            .font_weight(gpui::FontWeight::SEMIBOLD)
                                            .text_color(rgba8_to_gpui(chrome.fg_primary))
                                            .child(other.label()),
                                    ),
                            )
                            .when_some(dock_label, |el, label| {
                                el.child(
                                    div()
                                        .id("btn-dock-secondary-tab")
                                        .px_2()
                                        .py_1()
                                        .rounded(gpui::px(ctrl_r))
                                        .bg(rgba8_to_gpui(chrome.bg_elevated))
                                        .hover(|s| s.bg(rgba8_to_gpui(chrome.bg_hover)))
                                        .text_xs()
                                        .text_color(rgba8_to_gpui(chrome.accent_primary))
                                        .cursor_pointer()
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            match other {
                                                MainStageOverlay::Proposals
                                                | MainStageOverlay::Roadmap => {
                                                    this.inspector_open = true;
                                                    this.set_drawer_view(
                                                        srx_kit::ToolId::Review,
                                                        Some(ReviewSubTab::Plan),
                                                    );
                                                }
                                                MainStageOverlay::Report => {
                                                    this.open_settings_section(
                                                        SettingsSection::Report,
                                                    );
                                                }
                                                _ => {}
                                            }
                                            this.close_stage_overlay();
                                            cx.notify();
                                        }))
                                        .child(label),
                                )
                            }),
                    )
                    .child(
                        div()
                            .id("workbench-subview-scroll")
                            .flex()
                            .flex_col()
                            .flex_1()
                            .min_h_0()
                            .min_w_0()
                            .overflow_y_scroll()
                            .child(secondary),
                    )
                    .into_any_element()
            }
        };

        let mut root = div()
            .id("sharbh-desktop-root")
            .debug_selector(|| "sharbh-desktop-root".to_owned())
            .relative()
            .flex()
            .flex_col()
            .size_full()
            .bg(rgba8_to_gpui(chrome.bg_canvas))
            .text_color(rgba8_to_gpui(chrome.fg_primary))
            .when(
                self.shell.font_profile().effective != DesktopFontProfile::SystemNative,
                |el| el.font_family(SharedString::from(self.shell.font_profile().ui_family)),
            )
            .on_mouse_move(cx.listener(|this, ev: &MouseMoveEvent, _, cx| {
                if this.update_resize(ev.position) {
                    cx.notify();
                }
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _ev: &MouseUpEvent, _, cx| {
                    let mut dirty = this.finish_resize();
                    if this.term_dragging {
                        this.term_dragging = false;
                        dirty = true;
                    }
                    if dirty {
                        cx.notify();
                    }
                }),
            )
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
                let ks = &event.keystroke;
                // Smart macOS clipboard handling inside focused terminal pane.
                if this.active_input == InputTarget::TerminalLive
                    && ks.modifiers.platform
                    && !ks.modifiers.control
                {
                    let lk = ks.key.to_ascii_lowercase();
                    if lk == "c" {
                        if let Some(text) = this.copy_terminal_selection() {
                            cx.write_to_clipboard(ClipboardItem::new_string(text));
                            cx.notify();
                            return;
                        }
                    } else if lk == "v"
                        && let Some(raw) = cx.read_from_clipboard().and_then(|c| c.text())
                    {
                        let res = this.paste_into_terminal(&raw);
                        this.apply_action_status(res);
                        cx.notify();
                        return;
                    }
                }
                if this.handle_key_input_full(
                    &ks.key,
                    ks.key_char.as_deref(),
                    ks.modifiers.control,
                    ks.modifiers.platform,
                    ks.modifiers.shift,
                    ks.modifiers.alt,
                ) {
                    cx.stop_propagation();
                    cx.notify();
                }
            }));
        if let Some(handle) = &self.focus_handle {
            root = root.track_focus(handle);
        }

        let viewport_w_f32 = f32::from(window.bounds().size.width);
        let viewport_w_u32 = viewport_w_f32.max(0.0).round() as u32;
        if viewport_w_u32 >= 320 {
            let _ = self.shell.update_viewport_width(viewport_w_u32);
        }
        let clamped_docks = srx_kit::clamp_dock_widths(
            viewport_w_u32,
            !self.sidebar_collapsed,
            self.rail_width_px.max(0.0).round() as u32,
            self.inspector_open,
            self.inspector_width_px.max(0.0).round() as u32,
            4,
            srx_kit::MIN_CENTER_STAGE_WIDTH_PX,
        );
        let center = div()
            .id("center-stage")
            .debug_selector(|| "center-stage".to_owned())
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .min_w_0()
            .overflow_hidden()
            .child(center);
        let mut middle = div().flex().flex_row().flex_1().min_h_0().min_w_0();
        if !self.sidebar_collapsed && !clamped_docks.rail_collapsed {
            middle = middle
                .child(crate::gpui::rail::render_rail(
                    self,
                    clamped_docks.rail_px as f32,
                    cx,
                ))
                .child(crate::gpui::splits::render_vertical_sash(
                    "sash-rail",
                    crate::gpui::splits::ResizeHandle::Rail,
                    self.active_resize == Some(crate::gpui::splits::ResizeHandle::Rail),
                    chrome.accent_primary,
                    sash_line,
                    cx,
                ));
        }
        middle = middle.child(center);
        if self.inspector_open && !clamped_docks.inspector_collapsed {
            middle = middle
                .child(crate::gpui::splits::render_vertical_sash(
                    "sash-inspector",
                    crate::gpui::splits::ResizeHandle::Inspector,
                    self.active_resize == Some(crate::gpui::splits::ResizeHandle::Inspector),
                    chrome.accent_primary,
                    sash_line,
                    cx,
                ))
                .child(crate::gpui::inspector::render_inspector(
                    self,
                    clamped_docks.inspector_px as f32,
                    cx,
                ));
        }

        let narrow_desktop = viewport_w_f32 < 768.0;
        if !self.distraction_free {
            root = root.child(crate::gpui::chrome::render_titlebar(
                self,
                window.is_fullscreen(),
                viewport_w_f32,
                cx,
            ));
        }
        root = root.child(middle);
        if !self.distraction_free {
            root = root.child(crate::gpui::chrome::render_status_bar(
                self,
                narrow_desktop,
                cx,
            ));
        }

        if let Some(handle) = self.focus_handle.clone() {
            let entity = cx.entity();
            let bounds_cell = self.ime_state.bounds_cell();
            let term_bounds = if self.active_input == InputTarget::TerminalLive {
                self.last_term_bounds_cell.get()
            } else {
                None
            };
            root = root.child(div().absolute().top_0().left_0().w_0().h_0().child(canvas(
                |_, _, _| {},
                move |bounds, (), window, cx| {
                    let effective_bounds = term_bounds.unwrap_or_else(|| {
                        bounds_cell
                            .get()
                            .filter(|b| {
                                b.size.width > gpui::px(1.0) && b.size.height > gpui::px(1.0)
                            })
                            .unwrap_or(bounds)
                    });
                    bounds_cell.set(Some(effective_bounds));
                    window.handle_input(
                        &handle,
                        gpui::ElementInputHandler::new(effective_bounds, entity.clone()),
                        cx,
                    );
                },
            )));
        }

        match self.shell.overlays.top() {
            Some(OverlayKind::ApprovalCard) => {
                root = root.child(crate::gpui::capsule::render_approval_capsule(self, cx));
            }
            Some(OverlayKind::Palette) => {
                root = root.child(crate::gpui::palette::render_palette(self, cx));
            }
            Some(OverlayKind::Modal) => {
                root = root.child(crate::gpui::palette::render_settings(self, cx));
            }
            Some(OverlayKind::MorphPopover) => {
                root = root.child(crate::gpui::palette::render_morph_popover(self, cx));
            }
            None if self.quota_panel.popover_open && !self.approval_capsule_open => {
                root = root.child(crate::gpui::palette::render_quota_popover(self, cx));
            }
            None if self.identity_popover_open && !self.approval_capsule_open => {
                root = root.child(crate::gpui::palette::render_identity_popover(self, cx));
            }
            _ => {}
        }
        if self.pending_thread_join.is_some()
            && self.shell.overlays.top() != Some(OverlayKind::ApprovalCard)
        {
            root = root.child(crate::gpui::capsule::render_thread_join_capsule(self, cx));
        }
        if !self.window_dormant {
            let frame_us = frame_start.elapsed().as_micros().min(u128::from(u64::MAX)) as u64;
            let next_intent = self
                .shell
                .record_frame_time_us(frame_us, self.morph_now_ms());
            if next_intent.profile != prev_profile {
                self.mark_region_dirty(PartRegion::StatusBar);
            }
        }
        root.into_any_element()
    }
}

#[cfg(test)]
#[path = "gpui/tests.rs"]
mod tests;
