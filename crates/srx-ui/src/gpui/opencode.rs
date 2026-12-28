//! Unified chat session, composer, pairing QR, and marketplace RPC methods for
//! [`SharbhDesktopView`] (`design/reliability.md` Phase 3 Slice 2).

use crate::daemon::DesktopDaemonClient;
use crate::gpui_app::{SettingsSection, SharbhDesktopView};

impl SharbhDesktopView {
    pub(crate) fn oc_refresh_all(&mut self) {
        #[cfg(unix)]
        if let Some(sd) = self.shell.daemon_state_dir() {
            let show_archived = self.oc.show_archived;
            let active_sid = self.oc.active_session_id.clone();
            let _ = self.dispatch_bg_ipc(move || {
                let client = DesktopDaemonClient::new(sd);
                let sessions = client.list_chat_sessions_with_archived(show_archived).ok();
                let pins = client
                    .sync_pins(&srx_proto::PinSyncReq::default())
                    .ok()
                    .map(|p| p.pinned_ids);
                let comments = client.list_diff_comments(None).ok();
                let machines = client.list_machines().ok();
                let auth_accounts = client
                    .auth_provider(&srx_proto::AuthProviderReq {
                        action: "list".to_owned(),
                        provider_id: None,
                        account_label: None,
                        keyring_ref: None,
                    })
                    .ok()
                    .map(|a| a.accounts);
                let settings = client.get_settings().ok();
                let detail = active_sid
                    .as_deref()
                    .and_then(|sid| client.get_chat_session(sid).ok());
                Box::new(move |view| {
                    if let Some(v) = sessions {
                        view.oc.sessions = v;
                    }
                    if let Some(v) = pins {
                        view.oc.pinned_ids = v;
                    }
                    if let Some(v) = comments {
                        view.oc.diff_comments = v;
                        view.sync_resolved_comments_from_records();
                    }
                    if let Some(v) = machines {
                        view.oc.machines = v;
                    }
                    if let Some(v) = auth_accounts {
                        view.oc.auth_accounts = v;
                    }
                    if let Some(s) = settings {
                        view.oc.agent_mode = s.default_agent_mode;
                        view.oc.delivery_mode =
                            if s.default_prompt_delivery.eq_ignore_ascii_case("queue") {
                                srx_proto::InboxDeliveryMode::Queue
                            } else {
                                srx_proto::InboxDeliveryMode::Steer
                            };
                        view.oc.settings.compaction_buffer_pct = s.compaction_buffer_pct;
                        view.oc.settings.theme_slug = s.theme_slug;
                        view.oc.settings.diff_mode = if s.diff_mode.eq_ignore_ascii_case("split") {
                            crate::opencode_desk::DiffViewMode::Split
                        } else {
                            crate::opencode_desk::DiffViewMode::Unified
                        };
                        view.oc.show_thinking = s.show_thinking;
                        view.oc.settings.two_phase_revert = s.two_phase_revert;
                        view.oc.settings.voice_safety_gate = s.voice_safety_gate;
                        view.oc.keymap_mode = match s.keymap_mode.as_str() {
                            "vim" => srx_editor::KeymapMode::Vim,
                            "helix" => srx_editor::KeymapMode::Helix,
                            _ => srx_editor::KeymapMode::Cua,
                        };
                    }
                    if let Some(d) = detail {
                        view.oc.nodes = d.nodes;
                        view.oc.inbox = d.inbox;
                    }
                    view.status_message = format!(
                        "Synced OpenCode state: {} sessions, {} pins, {} comments, {} machines, {} auth refs.",
                        view.oc.sessions.len(),
                        view.oc.pinned_ids.len(),
                        view.oc.diff_comments.len(),
                        view.oc.machines.len(),
                        view.oc.auth_accounts.len()
                    );
                })
            });
            return;
        }
        self.status_message = "Offline: connect with --state-dir to sync srxd.".to_owned();
    }

    pub(crate) fn oc_create_session(&mut self) {
        #[cfg(unix)]
        if let Some(sd) = self.shell.daemon_state_dir() {
            let agent_mode = self.oc.agent_mode.clone();
            let _ = self.dispatch_bg_ipc(move || {
                let client = DesktopDaemonClient::new(sd);
                let result = client
                    .create_chat_session(&srx_proto::ChatSessionCreateReq {
                        agent_mode: Some(agent_mode),
                        ..srx_proto::ChatSessionCreateReq::default()
                    })
                    .map(|created| (created.session_id, client.list_chat_sessions().ok()));
                Box::new(move |view| match result {
                    Ok((sid, sessions)) => {
                        view.oc.active_session_id = Some(sid.clone());
                        view.oc.nodes.clear();
                        view.oc.inbox.clear();
                        if let Some(s) = sessions {
                            view.oc.sessions = s;
                            view.persist_session_headers_best_effort();
                        }
                        view.status_message = format!("Created session {sid}.");
                    }
                    Err(e) => view.status_message = format!("Create session failed: {e}"),
                })
            });
            return;
        }
        self.status_message = "Offline: connect with --state-dir to create sessions.".to_owned();
    }

    pub(crate) fn oc_compact(&mut self) {
        #[cfg(unix)]
        if let (Some(sd), Some(sid)) = (
            self.shell.daemon_state_dir(),
            self.oc.active_session_id.clone(),
        ) {
            let target_ratio_pct = self.oc.settings.compaction_buffer_pct;
            let _ = self.dispatch_bg_ipc(move || {
                let client = DesktopDaemonClient::new(sd);
                let result = client
                    .compact_chat(&srx_proto::ChatCompactReq {
                        session_id: sid.clone(),
                        target_ratio_pct: Some(target_ratio_pct),
                    })
                    .map(|r| {
                        let nodes = client.get_chat_session(&sid).ok().map(|d| d.nodes);
                        (r.compacted_nodes, r.saved_tokens, nodes)
                    });
                Box::new(move |view| match result {
                    Ok((compacted_nodes, saved_tokens, nodes)) => {
                        if let Some(n) = nodes {
                            view.oc.nodes = n;
                        }
                        view.status_message = format!(
                            "Compacted {compacted_nodes} node(s), saved {saved_tokens} tokens."
                        );
                    }
                    Err(e) => view.status_message = format!("Compact failed: {e}"),
                })
            });
            return;
        }
        self.status_message = "Offline: select a live session to compact.".to_owned();
    }

    pub(crate) fn oc_persist_opencode_settings(&mut self) {
        #[cfg(unix)]
        if let Some(sd) = self.shell.daemon_state_dir() {
            let delivery = match self.oc.delivery_mode {
                srx_proto::InboxDeliveryMode::Steer => "steer",
                srx_proto::InboxDeliveryMode::Queue => "queue",
            };
            let diff_mode = match self.oc.settings.diff_mode {
                crate::opencode_desk::DiffViewMode::Unified => "unified",
                crate::opencode_desk::DiffViewMode::Split => "split",
            };
            let keymap_mode = match self.oc.keymap_mode {
                srx_editor::KeymapMode::Vim => "vim",
                srx_editor::KeymapMode::Helix => "helix",
                srx_editor::KeymapMode::Cua => "cua",
            };
            let req = srx_proto::AntigravitySettingsUpdateReq {
                default_agent_mode: Some(self.oc.agent_mode.clone()),
                default_prompt_delivery: Some(delivery.to_owned()),
                compaction_buffer_pct: Some(self.oc.settings.compaction_buffer_pct),
                theme_slug: Some(self.oc.settings.theme_slug.clone()),
                diff_mode: Some(diff_mode.to_owned()),
                show_thinking: Some(self.oc.show_thinking),
                keymap_mode: Some(keymap_mode.to_owned()),
                two_phase_revert: Some(self.oc.settings.two_phase_revert),
                voice_safety_gate: Some(self.oc.settings.voice_safety_gate),
                ..srx_proto::AntigravitySettingsUpdateReq::default()
            };
            let _ = self.dispatch_bg_ipc(move || {
                let client = DesktopDaemonClient::new(sd);
                let err = client.update_settings(&req).err().map(|e| e.to_string());
                Box::new(move |view| {
                    if let Some(e) = err {
                        view.status_message = format!("OpenCode settings save failed: {e}");
                    }
                })
            });
        }
    }

    /// Toggles OpenCode diff view mode (`Unified` <-> `Split`) and persists settings to `srxd`.
    pub fn oc_toggle_diff_mode(&mut self) -> crate::opencode_desk::DiffViewMode {
        let next = match self.oc.settings.diff_mode {
            crate::opencode_desk::DiffViewMode::Unified => {
                crate::opencode_desk::DiffViewMode::Split
            }
            crate::opencode_desk::DiffViewMode::Split => {
                crate::opencode_desk::DiffViewMode::Unified
            }
        };
        self.oc.settings.diff_mode = next;
        self.oc_persist_opencode_settings();
        self.status_message = match next {
            crate::opencode_desk::DiffViewMode::Split => "Diff view mode: Split.".to_owned(),
            crate::opencode_desk::DiffViewMode::Unified => "Diff view mode: Unified.".to_owned(),
        };
        next
    }

    /// Selects the active page inside the 14-category OpenCode Settings hub.
    pub fn oc_select_settings_page(&mut self, page: crate::opencode_desk::OpenCodeSettingsPage) {
        self.oc.settings.active_page = page;
        self.status_message = format!("OpenCode Settings: {}.", page.label());
    }

    /// Toggles prompt delivery mode (`Steer` <-> `Queue`) and persists settings to `srxd`.
    pub fn oc_toggle_delivery_mode(&mut self) -> srx_proto::InboxDeliveryMode {
        self.oc.delivery_mode = match self.oc.delivery_mode {
            srx_proto::InboxDeliveryMode::Steer => srx_proto::InboxDeliveryMode::Queue,
            srx_proto::InboxDeliveryMode::Queue => srx_proto::InboxDeliveryMode::Steer,
        };
        self.oc_persist_opencode_settings();
        self.status_message = format!("Delivery mode: {:?}.", self.oc.delivery_mode);
        self.oc.delivery_mode
    }

    /// Cycles compaction buffer (`10 -> 15 -> 20 -> 30`) and persists settings to `srxd`.
    pub fn oc_cycle_compaction_buffer(&mut self) -> u8 {
        let pct = self.oc.cycle_compaction_buffer();
        self.oc_persist_opencode_settings();
        self.status_message = format!("Compaction buffer: {pct}%.");
        pct
    }

    /// Toggles thinking block visibility and persists settings to `srxd`.
    pub fn oc_toggle_show_thinking(&mut self) -> bool {
        self.oc.show_thinking = !self.oc.show_thinking;
        self.oc_persist_opencode_settings();
        self.status_message = format!("Thinking blocks: {}.", self.oc.show_thinking);
        self.oc.show_thinking
    }

    /// Toggles two-phase shadow-Git revert and persists settings to `srxd`.
    pub fn oc_toggle_two_phase_revert(&mut self) -> bool {
        self.oc.settings.two_phase_revert = !self.oc.settings.two_phase_revert;
        self.oc_persist_opencode_settings();
        self.status_message = format!("Two-phase revert: {}.", self.oc.settings.two_phase_revert);
        self.oc.settings.two_phase_revert
    }

    /// Toggles the voice safety confirmation gate and persists settings to `srxd`.
    pub fn oc_toggle_voice_safety_gate(&mut self) -> bool {
        self.oc.settings.voice_safety_gate = !self.oc.settings.voice_safety_gate;
        self.oc_persist_opencode_settings();
        self.status_message = format!("Voice safety gate: {}.", self.oc.settings.voice_safety_gate);
        self.oc.settings.voice_safety_gate
    }

    /// Toggles desktop notifications for OpenCode events.
    pub fn oc_toggle_notifications(&mut self) -> bool {
        self.oc.settings.notifications_enabled = !self.oc.settings.notifications_enabled;
        self.status_message = format!(
            "Desktop notifications: {}.",
            self.oc.settings.notifications_enabled
        );
        self.oc.settings.notifications_enabled
    }

    /// Toggles the prompt send shortcut between `Mod+Enter` and `Enter`.
    pub fn oc_toggle_send_shortcut(&mut self) -> String {
        let next = self.oc.toggle_send_shortcut().to_owned();
        self.status_message = format!("Send shortcut: {next}.");
        next
    }

    /// Cycles reasoning effort across configured levels.
    pub fn oc_cycle_reasoning_effort(&mut self) -> crate::opencode_desk::ReasoningEffort {
        self.oc.settings.reasoning_effort = self.oc.settings.reasoning_effort.cycle();
        self.status_message = format!(
            "Reasoning effort: {}.",
            self.oc.settings.reasoning_effort.label()
        );
        self.oc.settings.reasoning_effort
    }

    /// Cycles OpenCode keymap mode (`Cua -> Vim -> Helix -> Cua`) and persists settings to `srxd`.
    pub fn oc_cycle_keymap_mode(&mut self) -> srx_editor::KeymapMode {
        self.oc.keymap_mode = match self.oc.keymap_mode {
            srx_editor::KeymapMode::Cua => srx_editor::KeymapMode::Vim,
            srx_editor::KeymapMode::Vim => srx_editor::KeymapMode::Helix,
            srx_editor::KeymapMode::Helix => srx_editor::KeymapMode::Cua,
        };
        self.oc_persist_opencode_settings();
        self.status_message = format!("Keymap mode: {:?}.", self.oc.keymap_mode);
        self.oc.keymap_mode
    }

    /// Toggles resolved state for one hash-anchored diff comment and syncs to `srxd` when connected.
    pub fn oc_toggle_resolve_diff_comment(&mut self, annotation_id: String) -> bool {
        let resolved = self.oc.toggle_resolve_comment(&annotation_id);
        if let Some(comment) = self
            .oc
            .diff_comments
            .iter_mut()
            .find(|c| c.annotation_id == annotation_id)
        {
            comment.resolved = resolved;
        }
        self.status_message = if resolved {
            format!("Resolved comment {annotation_id}.")
        } else {
            format!("Reopened comment {annotation_id}.")
        };
        #[cfg(unix)]
        if let Some(sd) = self.shell.daemon_state_dir() {
            let aid = annotation_id;
            let _ = self.dispatch_bg_ipc(move || {
                let client = DesktopDaemonClient::new(sd);
                let err = client
                    .resolve_diff_comment(&srx_proto::DiffCommentResolveReq {
                        annotation_id: aid,
                        resolved,
                    })
                    .err()
                    .map(|e| e.to_string());
                Box::new(move |view| {
                    if let Some(e) = err {
                        view.status_message = format!("Diff comment resolve failed: {e}");
                    }
                })
            });
        }
        resolved
    }

    /// Opens the inline hash-anchored diff comment composer and focuses its draft input.
    pub fn oc_open_diff_comment_composer(
        &mut self,
        file_path: Option<String>,
        line: Option<u32>,
    ) -> Result<(), srx_kit::SurfaceError> {
        use crate::opencode_desk::OpenCodeDeskState;

        if self.shell.is_kiosk_tv() {
            return Err(srx_kit::SurfaceError::TvKioskReadOnly);
        }
        let target_path = file_path
            .as_deref()
            .and_then(OpenCodeDeskState::sanitize_diff_comment_path)
            .or_else(|| {
                self.shell
                    .diff_review
                    .hunks
                    .first()
                    .and_then(|h| OpenCodeDeskState::sanitize_diff_comment_path(&h.path))
            })
            .or_else(|| {
                self.workspace
                    .active_doc
                    .as_ref()
                    .and_then(|d| OpenCodeDeskState::sanitize_diff_comment_path(&d.rel_path))
            })
            .unwrap_or_else(|| "workspace".to_owned());
        let target_line = line
            .filter(|&l| l > 0)
            .or_else(|| {
                self.workspace
                    .active_doc
                    .as_ref()
                    .map(|d| (d.cursor_line as u32).saturating_add(1))
            })
            .unwrap_or(1);
        self.oc.diff_comment_target_path = target_path;
        self.oc.diff_comment_target_line = target_line;
        self.oc.diff_comment_composer_open = true;
        self.focus_input(crate::gpui_app::InputTarget::OcDiffComment)
    }

    /// Closes the inline diff comment composer and clears its draft text.
    pub fn oc_close_diff_comment_composer(&mut self) {
        self.oc.diff_comment_composer_open = false;
        self.oc.diff_comment_draft.clear();
        if self.active_input == crate::gpui_app::InputTarget::OcDiffComment {
            self.active_input = crate::gpui_app::InputTarget::None;
        }
    }

    /// Scrubs, inserts optimistically, and syncs a hash-anchored diff comment to `srxd`.
    pub fn oc_submit_diff_comment(
        &mut self,
    ) -> Result<srx_proto::DiffCommentRecord, srx_kit::SurfaceError> {
        use crate::opencode_desk::OpenCodeDeskState;

        if self.shell.is_kiosk_tv() {
            return Err(srx_kit::SurfaceError::TvKioskReadOnly);
        }
        let body = crate::gpui::daemon_bridge::scrub_mcp_text_bounded(
            self.oc.diff_comment_draft.trim(),
            16_384,
        );
        let body = body.trim().to_owned();
        if body.is_empty() {
            self.status_message = "Comment body cannot be empty.".to_owned();
            return Err(srx_kit::SurfaceError::Platform(
                "comment body cannot be empty".to_owned(),
            ));
        }
        let file_path =
            OpenCodeDeskState::sanitize_diff_comment_path(&self.oc.diff_comment_target_path)
                .or_else(|| {
                    self.shell
                        .diff_review
                        .hunks
                        .first()
                        .and_then(|h| OpenCodeDeskState::sanitize_diff_comment_path(&h.path))
                })
                .or_else(|| {
                    self.workspace
                        .active_doc
                        .as_ref()
                        .and_then(|d| OpenCodeDeskState::sanitize_diff_comment_path(&d.rel_path))
                })
                .unwrap_or_else(|| "workspace".to_owned());
        let line = self.oc.diff_comment_target_line.max(1);
        let content_hash =
            srx_policy::hub::sha256_hex_lower(format!("{file_path}:{line}:{body}").as_bytes());
        let line_blake3_prefix_hex: String = content_hash.chars().take(16).collect();
        let optimistic_id = format!("local-comment-{}", self.oc.diff_comments.len() + 1);
        let session_id = self.oc.active_session_id.clone();
        let worktree_id = self.active_worktree_id();
        let record = srx_proto::DiffCommentRecord {
            annotation_id: optimistic_id.clone(),
            file_path: file_path.clone(),
            base_oid_hex: content_hash.clone(),
            line_start: line,
            line_end: line,
            line_blake3_prefix_hex,
            trust_rank: 3,
            author: "desktop".to_owned(),
            body: body.clone(),
            created_ns: 0,
            resolved: false,
            session_id: session_id.clone(),
            worktree_id: worktree_id.clone(),
        };
        self.oc.diff_comments.push(record.clone());
        self.oc_close_diff_comment_composer();
        self.status_message = format!("Added review comment on {file_path}:L{line}.");
        #[cfg(unix)]
        if let Some(sd) = self.shell.daemon_state_dir() {
            let req = srx_proto::DiffCommentAddReq {
                worktree_id,
                file_path,
                content_hash,
                line_start: line,
                line_end: line,
                author: "desktop".to_owned(),
                body,
                session_id,
            };
            let _ = self.dispatch_bg_ipc(move || {
                let client = DesktopDaemonClient::new(sd);
                let result = client.add_diff_comment(&req);
                Box::new(move |view| match result {
                    Ok(saved) => {
                        if let Some(slot) = view
                            .oc
                            .diff_comments
                            .iter_mut()
                            .find(|c| c.annotation_id == optimistic_id)
                        {
                            *slot = saved.clone();
                        } else {
                            view.oc.diff_comments.push(saved.clone());
                        }
                        view.status_message = format!(
                            "Saved review comment {} on {}:L{}.",
                            saved.annotation_id, saved.file_path, saved.line_start
                        );
                    }
                    Err(e) => {
                        view.status_message = format!("Diff comment save failed: {e}");
                    }
                })
            });
        }
        Ok(record)
    }

    pub(crate) fn oc_cycle_agent_mode(&mut self) {
        self.oc.agent_mode = match self.oc.agent_mode.as_str() {
            "Build" => "Plan".to_owned(),
            "Plan" => "General".to_owned(),
            "General" => "Explore".to_owned(),
            _ => "Build".to_owned(),
        };
        #[cfg(unix)]
        if let (Some(sd), Some(sid)) = (
            self.shell.daemon_state_dir(),
            self.oc.active_session_id.clone(),
        ) {
            let agent_mode = self.oc.agent_mode.clone();
            let show_archived = self.oc.show_archived;
            let _ = self.dispatch_bg_ipc(move || {
                let client = DesktopDaemonClient::new(sd);
                let sessions = if client
                    .update_chat_session(&srx_proto::ChatSessionUpdateReq {
                        session_id: sid,
                        title: None,
                        archived: None,
                        agent_mode: Some(agent_mode),
                    })
                    .is_ok()
                {
                    client.list_chat_sessions_with_archived(show_archived).ok()
                } else {
                    None
                };
                Box::new(move |view| {
                    if let Some(s) = sessions {
                        view.oc.sessions = s;
                    }
                })
            });
        }
        self.status_message = format!("OpenCode agent mode: {}.", self.oc.agent_mode);
    }

    pub(crate) fn oc_rename_session(&mut self, title: String) {
        #[cfg(unix)]
        if let (Some(sd), Some(sid)) = (
            self.shell.daemon_state_dir(),
            self.oc.active_session_id.clone(),
        ) {
            let show_archived = self.oc.show_archived;
            let _ = self.dispatch_bg_ipc(move || {
                let client = DesktopDaemonClient::new(sd);
                let result = client
                    .update_chat_session(&srx_proto::ChatSessionUpdateReq {
                        session_id: sid,
                        title: Some(title),
                        archived: None,
                        agent_mode: None,
                    })
                    .map(|updated| {
                        let sessions = client.list_chat_sessions_with_archived(show_archived).ok();
                        (updated.session_id, updated.title, sessions)
                    });
                Box::new(move |view| match result {
                    Ok((session_id, title, sessions)) => {
                        if let Some(s) = sessions {
                            view.oc.sessions = s;
                            view.persist_session_headers_best_effort();
                        }
                        view.status_message = format!("Renamed {session_id} -> {title}.");
                    }
                    Err(e) => view.status_message = format!("Rename failed: {e}"),
                })
            });
            return;
        }
        self.status_message = "Offline: select a live session to rename.".to_owned();
    }

    #[allow(dead_code)]
    pub(crate) fn oc_unarchive_session(&mut self, session_id: String) {
        #[cfg(unix)]
        if let Some(sd) = self.shell.daemon_state_dir() {
            let show_archived = self.oc.show_archived;
            let _ = self.dispatch_bg_ipc(move || {
                let client = DesktopDaemonClient::new(sd);
                let result = client
                    .update_chat_session(&srx_proto::ChatSessionUpdateReq {
                        session_id,
                        title: None,
                        archived: Some(false),
                        agent_mode: None,
                    })
                    .map(|restored| {
                        let sessions = client.list_chat_sessions_with_archived(show_archived).ok();
                        (restored.session_id, sessions)
                    });
                Box::new(move |view| match result {
                    Ok((sid, sessions)) => {
                        view.oc.active_session_id = Some(sid.clone());
                        if let Some(s) = sessions {
                            view.oc.sessions = s;
                            view.persist_session_headers_best_effort();
                        }
                        view.status_message = format!("Restored session {sid}.");
                    }
                    Err(e) => view.status_message = format!("Restore failed: {e}"),
                })
            });
            return;
        }
        self.status_message = "Offline: connect with --state-dir to restore sessions.".to_owned();
    }

    #[allow(dead_code)]
    pub(crate) fn oc_toggle_show_archived(&mut self) {
        self.oc.show_archived = !self.oc.show_archived;
        self.oc_refresh_all();
    }

    #[allow(dead_code)]
    pub(crate) fn oc_import_session(&mut self, snapshot_json: String) {
        #[cfg(unix)]
        if let Some(sd) = self.shell.daemon_state_dir() {
            let snapshot: srx_proto::ChatSessionExportResp =
                match serde_json::from_str(&snapshot_json) {
                    Ok(v) => v,
                    Err(e) => {
                        self.status_message = format!("Invalid session snapshot JSON: {e}");
                        return;
                    }
                };
            let show_archived = self.oc.show_archived;
            let _ = self.dispatch_bg_ipc(move || {
                let client = DesktopDaemonClient::new(sd);
                let result = client.import_chat_session(&snapshot).map(|imported| {
                    let sid = imported.session_id;
                    let detail = client.get_chat_session(&sid).ok();
                    let sessions = client.list_chat_sessions_with_archived(show_archived).ok();
                    (sid, detail, sessions)
                });
                Box::new(move |view| match result {
                    Ok((sid, detail, sessions)) => {
                        view.oc.active_session_id = Some(sid.clone());
                        if let Some(d) = detail {
                            view.oc.nodes = d.nodes;
                            view.oc.inbox = d.inbox;
                        }
                        if let Some(s) = sessions {
                            view.oc.sessions = s;
                        }
                        view.status_message = format!("Imported session {sid}.");
                    }
                    Err(e) => view.status_message = format!("Import failed: {e}"),
                })
            });
            return;
        }
        self.status_message = "Offline: connect with --state-dir to import sessions.".to_owned();
    }

    pub(crate) fn submit_chat_composer_live(&mut self) {
        let raw = self.oc.chat_composer.input.trim().to_owned();
        let local_status = self.oc.submit_chat_composer();
        if self.shell.daemon_state_dir().is_some() && !raw.is_empty() {
            match raw.as_str() {
                "/compact" => {
                    self.oc_compact();
                    return;
                }
                "/fork" => {
                    self.oc_fork_session();
                    return;
                }
                "/undo" => {
                    self.oc_revert(srx_proto::RevertPhaseDto::Undo);
                    return;
                }
                "/redo" => {
                    self.oc_revert(srx_proto::RevertPhaseDto::Redo);
                    return;
                }
                "/archive" => {
                    self.oc_archive_session();
                    return;
                }
                "/interrupt" => {
                    self.oc_interrupt();
                    return;
                }
                _ => {}
            }
            if let Some(t) = raw.strip_prefix("/rename ").map(str::trim)
                && !t.is_empty()
            {
                self.oc_rename_session(t.to_owned());
                return;
            }
            if let Some(q) = raw.strip_prefix("/btw ").map(str::trim)
                && !q.is_empty()
            {
                if self.oc.active_session_id.is_none() {
                    self.oc_create_and_send_prompt(q.to_owned(), true);
                } else {
                    self.oc_send_prompt(q.to_owned(), true);
                }
                return;
            }
            if !raw.starts_with('/') {
                if self.oc.active_session_id.is_none() {
                    self.oc_create_and_send_prompt(raw, false);
                } else {
                    self.oc_send_prompt(raw, false);
                }
                return;
            }
        } else if (raw == "/undo" || raw == "/redo") && !self.oc.can_mutate_active_session(None) {
            let phase = if raw == "/undo" {
                srx_proto::RevertPhaseDto::Undo
            } else {
                srx_proto::RevertPhaseDto::Redo
            };
            self.oc_revert(phase);
            return;
        }
        self.status_message = local_status;
    }

    /// Toggles pin state for `session_id` locally and syncs the updated order to `srxd` when connected.
    pub fn oc_toggle_pin(&mut self, session_id: String) -> Vec<String> {
        let updated = self.oc.toggle_pin_local(&session_id);
        #[cfg(unix)]
        if let Some(sd) = self.shell.daemon_state_dir() {
            let ids = updated.clone();
            let _ = self.dispatch_bg_ipc(move || {
                let client = DesktopDaemonClient::new(sd);
                let res = client.sync_pins(&srx_proto::PinSyncReq {
                    action: srx_proto::PinSyncAction::Replace,
                    session_ids: ids,
                });
                Box::new(move |view| match res {
                    Ok(resp) => view.oc.pinned_ids = resp.pinned_ids,
                    Err(e) => view.status_message = format!("Pin sync failed: {e}"),
                })
            });
        }
        updated
    }

    /// Executes an undo/redo revert on the active OpenCode session, respecting the stale-mutation lock.
    pub fn oc_revert(&mut self, phase: srx_proto::RevertPhaseDto) {
        if !self.oc.can_mutate_active_session(None) {
            self.status_message =
                "Session switch refresh in progress; retry once synced.".to_owned();
            return;
        }
        #[cfg(unix)]
        if let (Some(sd), Some(sid)) = (
            self.shell.daemon_state_dir(),
            self.oc.active_session_id.clone(),
        ) {
            let _ = self.dispatch_bg_ipc(move || {
                let client = DesktopDaemonClient::new(sd);
                let result = client
                    .revert_chat(&srx_proto::ChatRevertReq {
                        session_id: sid.clone(),
                        phase,
                        target_node_id: None,
                        expected_worktree_digest: None,
                    })
                    .map(|resp| {
                        let detail = client.get_chat_session(&sid).ok();
                        (resp, detail)
                    });
                Box::new(move |view| match result {
                    Ok((resp, detail)) => {
                        if let Some(d) = detail {
                            view.oc.nodes = d.nodes;
                            view.oc.inbox = d.inbox;
                        }
                        view.status_message =
                            crate::daemon_chat::format_desktop_revert_summary(&resp);
                    }
                    Err(e) => view.status_message = format!("Revert failed: {e}"),
                })
            });
            return;
        }
        let _ = phase;
        self.status_message = "Offline: select a live session to revert.".to_owned();
    }

    fn oc_create_and_send_prompt(&mut self, prompt: String, btw: bool) {
        self.ensure_chat_stream_worker();
        #[cfg(unix)]
        if let Some(sd) = self.shell.daemon_state_dir() {
            let delivery = self.oc.delivery_mode;
            let agent_mode = srx_proto::normalize_agent_mode_alias(&self.oc.agent_mode).to_owned();
            let show_archived = self.oc.show_archived;
            let _ = self.dispatch_bg_ipc(move || {
                let client = DesktopDaemonClient::new(sd);
                let created = match client.create_chat_session(&srx_proto::ChatSessionCreateReq {
                    agent_mode: Some(agent_mode.clone()),
                    ..srx_proto::ChatSessionCreateReq::default()
                }) {
                    Ok(c) => c,
                    Err(e) => {
                        let msg = format!("Create session failed: {e}");
                        return Box::new(move |view| {
                            view.status_message = msg;
                        });
                    }
                };
                let sid = created.session_id;
                let prompt_res = client.send_chat_prompt(&srx_proto::ChatPromptReq {
                    session_id: sid.clone(),
                    prompt,
                    delivery,
                    agent_mode,
                    model_id: None,
                    attachments: Vec::new(),
                    btw,
                    backend_id: None,
                });
                let result = prompt_res.map(|resp| {
                    let nodes = if btw {
                        None
                    } else {
                        client.get_chat_session(&sid).ok().map(|d| d.nodes)
                    };
                    let sessions = client.list_chat_sessions_with_archived(show_archived).ok();
                    (resp.assistant_text, nodes, sessions)
                });
                Box::new(move |view| {
                    view.oc.active_session_id = Some(sid.clone());
                    view.oc.nodes.clear();
                    view.oc.inbox.clear();
                    match result {
                        Ok((assistant_text, nodes, sessions)) => {
                            if btw {
                                view.oc.btw_answer = Some(assistant_text);
                            } else if let Some(n) = nodes {
                                view.oc.nodes = n;
                            }
                            if let Some(s) = sessions {
                                view.oc.sessions = s;
                                view.persist_session_headers_best_effort();
                            }
                            view.status_message = if btw {
                                "Updated read-only /btw sidecar.".to_owned()
                            } else {
                                format!("Sent prompt to {sid}.")
                            };
                        }
                        Err(e) => view.status_message = format!("Prompt failed: {e}"),
                    }
                })
            });
            return;
        }
        let _ = (prompt, btw);
        self.status_message = "Offline: connect with --state-dir to send prompts.".to_owned();
    }

    /// Switches active OpenCode session using the 4-entry LRU cache and engages the stale-mutation lock.
    ///
    /// Returns `true` when cached detail nodes were immediately available.
    pub fn oc_switch_session(&mut self, session_id: String) -> bool {
        let hit = self.oc.begin_session_switch(&session_id);
        self.status_message = if hit {
            format!("Switched to cached session {session_id} (refreshing)...")
        } else {
            format!("Loading session {session_id}...")
        };
        #[cfg(unix)]
        if let Some(sd) = self.shell.daemon_state_dir() {
            let sid = session_id;
            let _ = self.dispatch_bg_ipc(move || {
                let client = DesktopDaemonClient::new(sd);
                let result = client.get_chat_session(&sid);
                Box::new(move |view| match result {
                    Ok(detail) => {
                        let rev = format!("rev-{}", detail.session.updated_ns);
                        let applied =
                            view.oc
                                .complete_session_refresh(&sid, rev, detail.nodes, None);
                        if applied {
                            view.oc.inbox = detail.inbox;
                            view.status_message = format!("Synced session {sid}.");
                        }
                    }
                    Err(e) => {
                        view.status_message = format!("Session load failed: {e}");
                    }
                })
            });
        }
        hit
    }

    pub(crate) fn oc_send_prompt(&mut self, prompt: String, btw: bool) {
        if !btw && !self.oc.can_mutate_active_session(None) {
            self.status_message =
                "Session switch refresh in progress; retry once synced.".to_owned();
            return;
        }
        self.ensure_chat_stream_worker();
        #[cfg(unix)]
        if let (Some(sd), Some(sid)) = (
            self.shell.daemon_state_dir(),
            self.oc.active_session_id.clone(),
        ) {
            let delivery = self.oc.delivery_mode;
            let agent_mode = srx_proto::normalize_agent_mode_alias(&self.oc.agent_mode).to_owned();
            let show_archived = self.oc.show_archived;
            let _ = self.dispatch_bg_ipc(move || {
                let client = DesktopDaemonClient::new(sd);
                let result = client
                    .send_chat_prompt(&srx_proto::ChatPromptReq {
                        session_id: sid.clone(),
                        prompt,
                        delivery,
                        agent_mode,
                        model_id: None,
                        attachments: Vec::new(),
                        btw,
                        backend_id: None,
                    })
                    .map(|resp| {
                        let nodes = if btw {
                            None
                        } else {
                            client.get_chat_session(&sid).ok().map(|d| d.nodes)
                        };
                        let sessions = if btw {
                            None
                        } else {
                            client.list_chat_sessions_with_archived(show_archived).ok()
                        };
                        (resp.assistant_text, nodes, sessions)
                    });
                Box::new(move |view| match result {
                    Ok((assistant_text, nodes, sessions)) => {
                        if btw {
                            view.oc.btw_answer = Some(assistant_text);
                        } else {
                            if let Some(n) = nodes {
                                view.oc.nodes = n;
                            }
                            if let Some(s) = sessions {
                                view.oc.sessions = s;
                                view.persist_session_headers_best_effort();
                            }
                        }
                        view.status_message = if btw {
                            "Updated read-only /btw sidecar.".to_owned()
                        } else {
                            format!("Sent prompt to {sid}.")
                        };
                    }
                    Err(e) => view.status_message = format!("Prompt failed: {e}"),
                })
            });
            return;
        }
        self.status_message = "Offline: connect with --state-dir to send prompts.".to_owned();
    }

    pub(crate) fn oc_interrupt(&mut self) {
        #[cfg(unix)]
        if let (Some(sd), Some(sid)) = (
            self.shell.daemon_state_dir(),
            self.oc.active_session_id.clone(),
        ) {
            let _ = self.dispatch_bg_ipc(move || {
                let client = DesktopDaemonClient::new(sd);
                let result = client.interrupt_chat(&sid);
                Box::new(move |view| match result {
                    Ok(()) => view.status_message = format!("Interrupted session {sid}."),
                    Err(e) => view.status_message = format!("Interrupt failed: {e}"),
                })
            });
            return;
        }
        self.status_message = "Offline: select a live session to interrupt.".to_owned();
    }

    pub(crate) fn oc_move_session(&mut self, target_repo_id: String) {
        #[cfg(unix)]
        if let (Some(sd), Some(sid)) = (
            self.shell.daemon_state_dir(),
            self.oc.active_session_id.clone(),
        ) {
            let _ = self.dispatch_bg_ipc(move || {
                let client = DesktopDaemonClient::new(sd);
                let result = client
                    .move_chat_session(&srx_proto::ChatSessionMoveReq {
                        session_id: sid.clone(),
                        target_repo_id: target_repo_id.clone(),
                    })
                    .map(|moved| (moved, client.list_chat_sessions().ok()));
                Box::new(move |view| match result {
                    Ok((moved, sessions)) => {
                        if let Some(s) = sessions {
                            view.oc.sessions = s;
                        }
                        view.status_message =
                            format!("Moved session {sid} to {target_repo_id} (moved={moved}).");
                    }
                    Err(e) => view.status_message = format!("Move session failed: {e}"),
                })
            });
            return;
        }
        self.status_message = "Offline: select a live session to move.".to_owned();
    }

    pub(crate) fn oc_fork_session(&mut self) {
        #[cfg(unix)]
        if let (Some(sd), Some(sid)) = (
            self.shell.daemon_state_dir(),
            self.oc.active_session_id.clone(),
        ) {
            let _ = self.dispatch_bg_ipc(move || {
                let client = DesktopDaemonClient::new(sd);
                let result = client
                    .create_chat_session(&srx_proto::ChatSessionCreateReq {
                        parent_session_id: Some(sid.clone()),
                        ..srx_proto::ChatSessionCreateReq::default()
                    })
                    .map(|forked| {
                        let fid = forked.session_id;
                        let detail = client.get_chat_session(&fid).ok();
                        let sessions = client.list_chat_sessions().ok();
                        (fid, detail, sessions)
                    });
                Box::new(move |view| match result {
                    Ok((fid, detail, sessions)) => {
                        view.oc.active_session_id = Some(fid.clone());
                        if let Some(d) = detail {
                            view.oc.nodes = d.nodes;
                            view.oc.inbox = d.inbox;
                        }
                        if let Some(s) = sessions {
                            view.oc.sessions = s;
                            view.persist_session_headers_best_effort();
                        }
                        view.status_message = format!("Forked session {sid} -> {fid}.");
                    }
                    Err(e) => view.status_message = format!("Fork session failed: {e}"),
                })
            });
            return;
        }
        self.status_message = "Offline: select a live session to fork.".to_owned();
    }

    pub(crate) fn oc_export_session(&mut self) {
        #[cfg(unix)]
        if let (Some(sd), Some(sid)) = (
            self.shell.daemon_state_dir(),
            self.oc.active_session_id.clone(),
        ) {
            let _ = self.dispatch_bg_ipc(move || {
                let client = DesktopDaemonClient::new(sd);
                let result = client.export_chat_session(&sid);
                Box::new(move |view| match result {
                    Ok(exp) => {
                        if let Ok(json) = serde_json::to_string_pretty(&exp) {
                            view.oc.last_export_json = Some(json);
                        }
                        view.status_message = format!(
                            "Exported sanitized {sid} ({} nodes, sha256={}).",
                            exp.nodes.len(),
                            exp.sha256_hex
                        );
                    }
                    Err(e) => view.status_message = format!("Export failed: {e}"),
                })
            });
            return;
        }
        self.status_message = "Offline: select a live session to export.".to_owned();
    }

    pub(crate) fn oc_archive_session(&mut self) {
        if !self.oc.can_mutate_active_session(None) {
            self.status_message =
                "Session switch refresh in progress; retry once synced.".to_owned();
            return;
        }
        #[cfg(unix)]
        if let (Some(sd), Some(sid)) = (
            self.shell.daemon_state_dir(),
            self.oc.active_session_id.clone(),
        ) {
            let _ = self.dispatch_bg_ipc(move || {
                let client = DesktopDaemonClient::new(sd);
                let result = client
                    .delete_chat_session(&sid)
                    .map(|()| client.list_chat_sessions().ok());
                Box::new(move |view| match result {
                    Ok(sessions) => {
                        view.oc.active_session_id = None;
                        view.oc.nodes.clear();
                        view.oc.inbox.clear();
                        if let Some(s) = sessions {
                            view.oc.sessions = s;
                            view.persist_session_headers_best_effort();
                        }
                        view.status_message = format!("Archived session {sid}.");
                    }
                    Err(e) => view.status_message = format!("Archive failed: {e}"),
                })
            });
            return;
        }
        self.status_message = "Offline: select a live session to archive.".to_owned();
    }

    pub(crate) fn oc_create_pair_qr(&mut self) {
        #[cfg(unix)]
        if let Some(sd) = self.shell.daemon_state_dir() {
            let _ = self.dispatch_bg_ipc(move || {
                let client = DesktopDaemonClient::new(sd);
                let result = client.create_pair_ticket("ios", 120);
                Box::new(move |view| match result {
                    Ok(pair) => {
                        let uri = format!("sharbh://pair?code={}", pair.ticket_code);
                        view.oc.last_pair_qr_uri = Some(uri.clone());
                        view.open_settings_section(SettingsSection::Pairing);
                        view.status_message = format!("Created mobile pairing QR: {uri}");
                    }
                    Err(e) => view.status_message = format!("Pair QR failed: {e}"),
                })
            });
            return;
        }
        self.status_message = "Offline: connect with --state-dir to generate Pair QR.".to_owned();
    }

    pub(crate) fn sync_marketplace_async(&mut self) {
        #[cfg(unix)]
        {
            let Some(sd) = self.shell.daemon_state_dir() else {
                self.status_message =
                    "Marketplace: Marketplace browse requires live srxd (--state-dir) or srx hub search."
                        .to_owned();
                return;
            };
            let req = self.shell.subsystems().marketplace.build_search_request();
            let _ = self.dispatch_bg_ipc(move || {
                let bridge = crate::UiDaemonBridge::new(sd);
                let shards = if req.tap.is_none() {
                    match bridge.list_marketplace_shards() {
                        Ok(s) => Some(s),
                        Err(e) => {
                            let msg = format!("Marketplace: {e}");
                            return Box::new(move |view| {
                                view.status_message = msg;
                            });
                        }
                    }
                } else {
                    None
                };
                let resp = bridge.search_marketplace(&req).map_err(|e| format!("{e}"));
                Box::new(move |view| {
                    if let Some(s) = shards {
                        view.shell.subsystems_mut().marketplace.apply_shard_list(&s);
                    }
                    match resp {
                        Ok(r) => {
                            let tap = r.tap.clone();
                            let count = r.rows.len();
                            let ver = r.snapshot_version;
                            let epoch = r.revocation_epoch;
                            view.shell
                                .subsystems_mut()
                                .marketplace
                                .apply_search_response(&r);
                            view.status_message = format!(
                                "Marketplace [{tap}] synced: {count} rows (v{ver}, rev {epoch})."
                            );
                        }
                        Err(err) => {
                            view.status_message = format!("Marketplace: {err}");
                        }
                    }
                })
            });
        }
        #[cfg(not(unix))]
        {
            self.status_message =
                "Marketplace: Marketplace Unix IPC unavailable on this target.".to_owned();
        }
    }

    /// Refreshes verified Hub marketplace shards and search rows from `srxd`.
    pub fn refresh_marketplace(&mut self) {
        self.sync_marketplace_async();
    }
}
