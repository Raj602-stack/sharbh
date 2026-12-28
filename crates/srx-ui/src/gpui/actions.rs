//! Command palette filtering and action dispatch for [`SharbhDesktopView`]
//! (`design/reliability.md` Phase 3 Slice 2).

use crate::daemon::{DesktopDaemonClient, DesktopLiveAction, DesktopLiveResult};
use crate::gpui_app::{MainStageOverlay, ReviewSubTab, SettingsSection, SharbhDesktopView};
use crate::zed_delta::UiDeltaAuthor;
use crate::zed_runtime::DapStepAction;
use srx_editor::KeymapMode;
use srx_icons::theme::ThemeId;
use srx_kit::{PartRegion, SurfaceError, WorkspaceMode};
use srx_proto::SessionSpawnReq;

impl SharbhDesktopView {
    /// Returns filtered `(label, shortcut_or_hint, icon_name)` rows for the `Cmd+K` palette.
    pub fn filtered_palette_entries(&self) -> Vec<(String, String, &'static str)> {
        let raw = self.palette_query.trim();
        if raw.starts_with("srx-ref://") {
            return if srx_kit::SrxRefUri::parse(raw).is_ok() {
                vec![(raw.to_owned(), "Jump Ref".to_owned(), "code")]
            } else {
                vec![(raw.to_owned(), "Invalid Ref".to_owned(), "shield")]
            };
        }
        let (prefix, rest) = srx_kit::parse_quick_access_query(&self.palette_query);
        if prefix == srx_kit::QuickAccessPrefix::GotoLine {
            let trimmed = rest.trim();
            if let Ok(line_no) = trimmed.parse::<usize>()
                && line_no > 0
            {
                return vec![(
                    format!("Go to Line {line_no}"),
                    "Goto Line".to_owned(),
                    "code",
                )];
            }
            return vec![("Go to Line 1".to_owned(), "Goto Line".to_owned(), "code")];
        }
        if prefix == srx_kit::QuickAccessPrefix::DocSymbol {
            let needle = rest.trim().to_ascii_lowercase();
            let mut syms = Vec::new();
            if let Some(doc) = &self.workspace.active_doc {
                for seg in doc.breadcrumbs() {
                    if needle.is_empty() || seg.to_ascii_lowercase().contains(&needle) {
                        syms.push((seg, "Goto Symbol".to_owned(), "list"));
                    }
                }
                for (ln, text) in doc.visible_lines(0, 64) {
                    let t = text.trim();
                    if (t.starts_with("fn ")
                        || t.starts_with("pub fn ")
                        || t.starts_with("struct ")
                        || t.starts_with("pub struct ")
                        || t.starts_with("enum ")
                        || t.starts_with("pub enum "))
                        && (needle.is_empty() || t.to_ascii_lowercase().contains(&needle))
                    {
                        let label =
                            format!("L{}: {}", ln + 1, t.chars().take(48).collect::<String>());
                        syms.push((label, "Goto Symbol".to_owned(), "list"));
                        if syms.len() >= 18 {
                            break;
                        }
                    }
                }
            }
            return syms;
        }
        let q = rest.trim().to_ascii_lowercase();
        let commands: &[(&str, &str, &str)] = &[
            ("New Interactive Terminal", "Cmd+T", "terminal"),
            ("Toggle Terminal Split", "Cmd+\\", "split-h"),
            ("Toggle Left Rail", "Cmd+B", "panel-left"),
            ("Toggle Right Inspector", "Cmd+Shift+I", "panel-right"),
            ("Open Approvals & Gates", "Inspector", "shield"),
            ("Open Diff Review", "Inspector", "diff"),
            ("Open Plan & Board", "Inspector", "layers"),
            ("Open Agent Runs", "Inspector", "play"),
            ("Open Debug Panel", "Debug", "play"),
            ("Open Test Explorer", "Tests", "check"),
            ("Open Notebooks Panel", "Notebooks", "code"),
            ("Open WASI Plugins Panel", "Extensions", "layers"),
            ("Open Plugin Settings", "Settings", "package"),
            ("Open Keybindings & DX", "Settings", "command"),
            ("Settings: Open Profiles & Trust", "Settings", "shield"),
            ("Settings: Import VS Code Config", "Settings", "refresh"),
            ("Settings: Toggle Modified Only", "Settings", "list"),
            ("Settings: Toggle Raw View", "Settings", "code"),
            ("Marketplace: Browse Verified Hub Catalog", "Hub", "layers"),
            ("Open Settings (Themes, Fonts, CVD)", "Cmd+,", "settings"),
            ("Toggle Approval Capsule", "Alt+A", "shield"),
            ("Switch to ThreadFirst Mode", "Mode", "chat"),
            ("Switch to IdeFull Mode", "Mode", "code"),
            ("Open Proposals", "View", "layers"),
            ("> Board", "View", "layers"),
            ("> Roadmap", "View", "layers"),
            ("> Proposals", "View", "layers"),
            ("> Report", "View", "file"),
            ("> Eval", "View", "check"),
            ("Open Pairing Console", "Settings", "shield"),
            ("Open Diagnostics & Report", "Settings", "alert"),
            ("Open Report Composer", "Settings", "alert"),
            ("View: Toggle Zen Mode", "Zen", "maximize"),
            ("View: Toggle Minimap", "View", "list"),
            ("View: Toggle Breadcrumbs", "View", "list"),
            ("View: Toggle Sticky Scroll", "View", "list"),
            ("View: Toggle Outline", "View", "list"),
            ("Diff: Toggle Multi-File Diff", "Diff", "diff"),
            ("Panel: Terminal", "Terminal", "terminal"),
            ("Panel: Problems", "Problems", "alert"),
            ("Panel: Output", "Output", "list"),
            ("Panel: Debug Console", "Debug", "terminal"),
            ("Panel: Tasks", "Tasks", "play"),
            ("Panel: Processes", "Processes", "layers"),
            ("Preview: Markdown Sync", "Preview", "code"),
            ("Preview: Visual PDF", "Preview", "file"),
            ("Preview: Media Carousel", "Preview", "file"),
            ("Preview: Simple Browser", "Preview", "globe"),
            ("View: Toggle Centered Layout", "Layout", "maximize"),
            ("Layout: Save Current Named Layout", "Layout", "layers"),
            ("Editor: Resolve Conflict (Ours)", "Merge", "check"),
            ("Editor: Resolve Conflict (Theirs)", "Merge", "check"),
            ("Editor: Resolve Conflict (Both)", "Merge", "check"),
            ("LSP: Dismiss Popups", "LSP", "x"),
            ("Preview: PDF Next Page", "Preview", "chevron-right"),
            ("Preview: PDF Prev Page", "Preview", "chevron-left"),
            ("Preview: PDF Zoom In", "Preview", "plus"),
            ("Preview: PDF Zoom Out", "Preview", "minus"),
            ("Preview: Next Media Item", "Preview", "chevron-right"),
            ("Preview: Toggle Markdown Sync", "Preview", "refresh"),
            ("Workspace: Toggle Trust", "Trust", "shield"),
            ("Profile: Cycle Active Profile", "Profile", "layers"),
            ("Editor: Pin / Unpin Active Tab", "Tab", "layers"),
            ("Editor: Split Group Vertical", "Split", "split-v"),
            ("Cycle Color Theme", "Appearance", "refresh"),
            ("Toggle CVD-Safe Palette", "Accessibility", "shield"),
            ("Set Morph Level", "Fidelity", "layers"),
            ("Quota: Open Popover", "Quota", "gauge"),
            ("Morph Level: Auto", "Fidelity", "layers"),
            ("Morph Level: Flat (F2)", "Fidelity", "layers"),
            ("Morph Level: Balanced (F3)", "Fidelity", "layers"),
            ("Morph Level: Full (F4)", "Fidelity", "layers"),
            ("Sync Daemon State", "srxd", "refresh"),
            ("Editor: Undo", "Cmd+Z", "undo"),
            ("Editor: Redo", "Cmd+Shift+Z", "redo"),
            ("Editor: Toggle Fold", "Fold", "chevron-right"),
            ("Editor: Fold All", "Fold", "chevron-right"),
            ("Editor: Unfold All", "Fold", "chevron-down"),
            ("Editor: Keymap Standard", "Keymap", "code"),
            ("Editor: Keymap Sublime", "Keymap", "code"),
            ("Editor: Show Sublime Snippets", "Sublime", "code"),
            ("Editor: Show Sublime Color Scheme", "Sublime", "eye"),
            ("Editor: Clear Sublime Color Scheme", "Sublime", "x"),
            ("Editor: Reload Sublime Bundle", "Sublime", "refresh"),
            ("Editor: Add Next Match", "Cmd+D", "plus"),
            ("Editor: Skip Next Match", "Cmd+K Cmd+D", "chevron-right"),
            ("Editor: Select All Matches", "Cmd+Ctrl+G", "layers"),
            ("Editor: Split Selection into Lines", "Cmd+Shift+L", "list"),
            ("Editor: Reindent", "Sublime", "code"),
            ("Editor: Wrap Paragraph", "Sublime", "code"),
            ("Editor: Permute Lines (Sort)", "Sublime", "list"),
            ("Editor: Toggle Line Comment", "Cmd+/", "code"),
            ("Editor: Duplicate Line or Selection", "Cmd+Shift+D", "plus"),
            ("Editor: Delete Line", "Ctrl+Shift+K", "trash"),
            ("Editor: Swap Line Up", "Alt+Up", "chevron-up"),
            ("Editor: Swap Line Down", "Alt+Down", "chevron-down"),
            ("Editor: Insert Line After", "Cmd+Enter", "plus"),
            ("Editor: Insert Line Before", "Cmd+Shift+Enter", "plus"),
            ("Editor: Indent Lines", "Cmd+]", "chevron-right"),
            ("Editor: Outdent Lines", "Cmd+[", "chevron-left"),
            ("Editor: Join Lines", "Sublime", "list"),
            ("Editor: Find Next Match", "Cmd+G", "chevron-down"),
            ("Editor: Find Previous Match", "Cmd+Shift+G", "chevron-up"),
            ("Editor: Keymap Vim", "Keymap", "code"),
            ("Editor: Keymap Helix", "Keymap", "code"),
            (
                "View: Toggle Distraction-Free Mode",
                "Shift+F11",
                "maximize",
            ),
            ("Editor: Toggle Bookmark", "Cmd+F2", "layers"),
            ("Editor: Next Bookmark", "F2", "chevron-down"),
            ("Editor: Previous Bookmark", "Shift+F2", "chevron-up"),
            ("Editor: Clear Bookmarks", "Cmd+Shift+F2", "x"),
            ("Editor: Soft Undo", "Cmd+U", "undo"),
            ("Editor: Soft Redo", "Cmd+Shift+U", "redo"),
            ("Editor: Toggle Macro Recording", "Ctrl+Q", "play"),
            ("Editor: Play Last Macro", "Ctrl+Shift+Q", "play"),
            ("Tools: Open File", "Cmd+P", "file"),
            ("Tools: Review", "Drawer", "diff"),
            ("Tools: Terminal", "Cmd+J", "terminal"),
            ("Tools: Browser", "Drawer", "globe"),
            ("Tools: Media", "Drawer", "eye"),
            ("Tools: Plugins", "Drawer", "layers"),
            ("Tools: Background Tasks", "Drawer", "play"),
            ("Tools: Block Stack", "Drawer", "layers"),
            ("Workspace: Split Pane Right", "Split", "split-h"),
            ("Workspace: Split Pane Down", "Split", "split-v"),
            ("Workspace: Close Pane", "Split", "x"),
            ("Workspace: Toggle Zoom", "Split", "maximize"),
            ("Workspace: Grow Left Rail", "Resize", "panel-left"),
            ("Workspace: Shrink Left Rail", "Resize", "panel-left"),
            ("Workspace: Grow Right Inspector", "Resize", "panel-right"),
            ("Workspace: Shrink Right Inspector", "Resize", "panel-right"),
            ("Workspace: Reset All Pane Splits", "Resize", "refresh"),
            ("Editor: Next Tab", "Tab", "chevron-right"),
            ("Editor: Previous Tab", "Tab", "chevron-left"),
            ("Workspace: Toggle Bottom Dock", "Dock", "terminal"),
            ("Workspace: Toggle Outline", "Outline", "list"),
            (
                "Agent: Cycle Profile (Write/Ask/Minimal)",
                "Agent",
                "shield",
            ),
            ("Edit Prediction: Accept Full", "Tab", "check"),
            ("Edit Prediction: Dismiss", "Esc", "x"),
            ("Debug: Step Over", "F10", "play"),
            ("Debug: Toggle Breakpoint", "F9", "alert"),
            ("REPL: Run Active Cell", "REPL", "terminal"),
            ("Remote: List Sessions", "SSH/WSL", "globe"),
            ("Extensions: Manage WASI Plugins", "WASI", "layers"),
            ("Collab: Follow / Unfollow Peer", "P2P", "users"),
            ("Collab: Toggle Call Mute", "Audio", "mic"),
            ("Collab: Toggle Call Deafen", "Audio", "mic"),
            ("Collab: Join Room", "P2P", "users"),
            ("Collab: Leave Room", "P2P", "users"),
            ("Collab: Sync Peer Cursors", "P2P", "refresh"),
            ("OpenCode: Toggle Steer / Queue", "Inbox", "chat"),
            ("OpenCode: Toggle Diff Unified / Split", "Diff", "diff"),
            ("OpenCode: Toggle Thinking Blocks", "Timeline", "eye"),
            ("OpenCode: Cycle Reasoning Effort", "Model", "cpu"),
            ("OpenCode: Cycle Agent Mode", "Agent", "cpu"),
            ("OpenCode: Stage / Clear Revert", "Revert", "undo"),
            ("OpenCode: Next DX Tip", "DX", "alert"),
            ("OpenCode: New Chat Session", "Session", "chat"),
            ("OpenCode: Fork Active Session", "Session", "chat"),
            (
                "OpenCode: Compact Session (20% Buffer)",
                "Session",
                "layers",
            ),
            ("OpenCode: Interrupt Active Turn", "Session", "alert"),
            (
                "OpenCode: Export Sanitized Snapshot",
                "Session",
                "arrow-right",
            ),
            ("OpenCode: Move Session to Repo", "Session", "arrow-right"),
            ("OpenCode: Archive Active Session", "Session", "alert"),
            ("OpenCode: Generate Mobile Pair QR", "Pairing", "shield"),
            ("OpenCode: Sync srxd State", "Daemon", "refresh"),
            ("OpenCode Settings: General", "General", "settings"),
            ("OpenCode Settings: Appearance", "Theme", "settings"),
            ("OpenCode Settings: Providers", "42 Providers", "settings"),
            ("OpenCode Settings: Models", "Models", "settings"),
            ("OpenCode Settings: Agents", "Modes", "cpu"),
            ("OpenCode Settings: Permissions", "Cedar", "shield"),
            ("OpenCode Settings: Timeline", "Revert", "undo"),
            ("OpenCode Settings: Shortcuts", "Keymap", "code"),
            ("OpenCode Settings: Servers", "Machines", "globe"),
            ("OpenCode Settings: Worktrees", "Git", "git-branch"),
            ("OpenCode Settings: MCP", "Tools", "layers"),
            ("OpenCode Settings: Notifications", "Voice", "alert"),
            ("OpenCode Settings: Secrets", "Keyring", "shield"),
            ("OpenCode Settings: About", "Diagnostics", "alert"),
            ("Thread Hub: New Thread", "T3", "chat"),
            ("Thread Hub: Cycle Provider / Model", "T3", "refresh"),
            ("Thread Hub: Save Turn Checkpoint", "T3", "layers"),
            ("Thread Hub: Revert Latest Checkpoint", "T3", "undo"),
            ("Thread Hub: Handoff to Next Provider", "T3", "arrow-right"),
            ("Thread Hub: Archive Active Thread", "T3", "trash"),
            ("Worktree: Commit Staged Changes", "Git", "check"),
            ("Worktree: Push Branch (Policy-Gated)", "Git", "arrow-right"),
            ("Worktree: Draft Pull Request", "Git", "diff"),
            ("Pairing: Approve Pending Device", "Security", "shield"),
            ("Zed: Toggle Relative Line Numbers", "Style", "list"),
            ("Zed: Toggle Inline Blame", "Delta", "git-branch"),
            ("Zed: Toggle Layout (IDE / Thread)", "Layout", "layers"),
            ("Zed: Cycle Base Keymap", "Keymap", "code"),
            ("Zed: Cycle Theme Mode", "Theme", "refresh"),
            ("Zed: Import Workspace Config (.zed)", "Config", "settings"),
            ("Task: Spawn", "Task", "play"),
            ("Task: Rerun Last", "Task", "refresh"),
            ("Debugger: Start (F4)", "Debug", "alert"),
            ("Editor: Insert Snippet", "Snippet", "code"),
            ("Editor: Inline Assistant Accept", "AI", "check"),
            ("Editor: Inline Assistant Reject", "AI", "x"),
            ("Edit Prediction: Accept Next Word", "Tab", "check"),
            ("Delta: Fork Virtual Worktree", "Delta", "fork"),
            ("Delta: Switch Virtual Worktree", "Delta", "git-branch"),
            ("Delta: Rewind Virtual Worktree", "Delta", "history"),
            ("Delta: Inspect Agent Blame", "Delta", "git-branch"),
            ("Delta: Add Review Comment", "Delta", "chat"),
            ("Delta: Share Self-Hosted Thread Link", "Delta", "globe"),
            ("Delta: Toggle Embedded Preview", "Delta", "globe"),
            ("Orca: Create CoW Worktree", "Orca", "layers"),
            ("Orca: Check Selected Run Inbox", "Orca", "chat"),
            ("Orca: Preview Passive orca.yaml Import", "Orca", "refresh"),
        ];
        let mut out = Vec::new();
        for &(label, hint, glyph) in commands {
            let lbl_lower = label.to_ascii_lowercase();
            let hint_lower = hint.to_ascii_lowercase();
            let prefix_ok = match prefix {
                srx_kit::QuickAccessPrefix::Debug => {
                    lbl_lower.contains("debug") || hint_lower.contains("debug")
                }
                srx_kit::QuickAccessPrefix::Extensions => {
                    lbl_lower.contains("extension")
                        || lbl_lower.contains("plugin")
                        || lbl_lower.contains("marketplace")
                        || hint_lower.contains("ext")
                        || hint_lower.contains("wasi")
                        || hint_lower.contains("hub")
                }
                srx_kit::QuickAccessPrefix::Terminal => {
                    lbl_lower.contains("terminal") || hint_lower.contains("term")
                }
                srx_kit::QuickAccessPrefix::View => {
                    lbl_lower.contains("view")
                        || lbl_lower.contains("open ")
                        || lbl_lower.contains("toggle ")
                        || hint_lower.contains("view")
                }
                _ => true,
            };
            if prefix_ok && (q.is_empty() || lbl_lower.contains(&q) || hint_lower.contains(&q)) {
                out.push((label.to_owned(), hint.to_owned(), glyph));
            }
        }
        if prefix == srx_kit::QuickAccessPrefix::File && !q.is_empty() {
            for entry in &self.workspace.files {
                if entry.rel_path.to_ascii_lowercase().contains(&q) {
                    out.push((entry.rel_path.clone(), "Open File".to_owned(), "file"));
                    if out.len() >= 18 {
                        break;
                    }
                }
            }
        }
        out
    }

    /// Executes one entry from [`Self::filtered_palette_entries`].
    pub fn execute_palette_index(&mut self, index: usize) {
        let entries = self.filtered_palette_entries();
        let Some((label, hint, _)) = entries.get(index).cloned() else {
            return;
        };
        self.close_overlays();
        if hint == "Jump Ref" {
            let res = self.open_ref_uri(&label).map(|_| ());
            self.apply_action_status(res);
            return;
        }
        if hint == "Invalid Ref" {
            self.status_message = "Rejected invalid srx-ref:// target.".to_owned();
            return;
        }
        if hint == "Open File" {
            let res = self.open_workspace_file(&label);
            self.apply_action_status(res);
            return;
        }
        if hint == "Goto Line" {
            let line_1based = label
                .strip_prefix("Go to Line ")
                .and_then(|s| s.trim().parse::<usize>().ok())
                .unwrap_or(1);
            let res = self.select_editor_line(line_1based.saturating_sub(1));
            self.apply_action_status(res);
            return;
        }
        if hint == "Goto Symbol" {
            if let Some(rest) = label.strip_prefix('L')
                && let Some((num, _)) = rest.split_once(':')
                && let Ok(line_1based) = num.trim().parse::<usize>()
            {
                let res = self.select_editor_line(line_1based.saturating_sub(1));
                self.apply_action_status(res);
            } else {
                self.status_message = format!("Symbol: {label}.");
            }
            return;
        }
        match label.as_str() {
            "New Interactive Terminal" => self.new_terminal_and_focus(),
            "Toggle Terminal Split" => {
                self.cycle_center_split();
            }
            "Toggle Left Rail" => {
                self.sidebar_collapsed = !self.sidebar_collapsed;
            }
            "Toggle Right Inspector" => self.toggle_inspector(None),
            "Open Approvals & Gates" => {
                self.set_drawer_view(srx_kit::ToolId::Review, Some(ReviewSubTab::Approvals));
                self.inspector_open = true;
            }
            "Open Diff Review" => {
                self.set_drawer_view(srx_kit::ToolId::Review, Some(ReviewSubTab::Diff));
                self.inspector_open = true;
                let _ = self.load_selected_worktree_diff_via_daemon(false);
            }
            "Open Plan & Board" => {
                self.set_drawer_view(srx_kit::ToolId::Review, Some(ReviewSubTab::Plan));
                self.inspector_open = true;
                let _ = self.load_plan_graph();
            }
            "Open Agent Runs" => {
                self.active_drawer_tool = srx_kit::ToolId::BackgroundTasks;
                self.inspector_open = true;
            }
            "Open Debug Panel" => {
                self.set_drawer_view(srx_kit::ToolId::Review, Some(ReviewSubTab::Debug));
                self.inspector_open = true;
            }
            "Open Test Explorer" => {
                self.set_drawer_view(srx_kit::ToolId::Review, Some(ReviewSubTab::Tests));
                self.inspector_open = true;
            }
            "Open Notebooks Panel" => {
                self.set_drawer_view(srx_kit::ToolId::Review, Some(ReviewSubTab::Notebooks));
                self.inspector_open = true;
            }
            "Open WASI Plugins Panel" => {
                self.active_drawer_tool = srx_kit::ToolId::Plugins;
                self.inspector_open = true;
            }
            "Marketplace: Browse Verified Hub Catalog" => {
                self.active_drawer_tool = srx_kit::ToolId::Plugins;
                self.inspector_open = true;
                self.refresh_marketplace();
            }
            "View: Toggle Zen Mode" => {
                let res = self.toggle_zen_mode().map(|_| ());
                self.apply_action_status(res);
            }
            "View: Toggle Minimap" => {
                let res = self.execute_palette_action("view: toggle minimap");
                self.apply_action_status(res);
            }
            "View: Toggle Breadcrumbs" => {
                let res = self.execute_palette_action("view: toggle breadcrumbs");
                self.apply_action_status(res);
            }
            "View: Toggle Sticky Scroll" => {
                let res = self.execute_palette_action("view: toggle sticky scroll");
                self.apply_action_status(res);
            }
            "View: Toggle Outline" => {
                let res = self.execute_palette_action("view: toggle outline");
                self.apply_action_status(res);
            }
            "Diff: Toggle Multi-File Diff" => {
                let res = self.execute_palette_action("view: toggle multi-file diff");
                self.apply_action_status(res);
            }
            "Panel: Terminal" => {
                let res = self.execute_palette_action("panel: terminal");
                self.apply_action_status(res);
            }
            "Panel: Problems" => {
                let res = self.execute_palette_action("panel: problems");
                self.apply_action_status(res);
            }
            "Panel: Output" => {
                let res = self.execute_palette_action("panel: output");
                self.apply_action_status(res);
            }
            "Panel: Debug Console" => {
                let res = self.execute_palette_action("panel: debug console");
                self.apply_action_status(res);
            }
            "Panel: Tasks" => {
                let res = self.execute_palette_action("panel: tasks");
                self.apply_action_status(res);
            }
            "Panel: Processes" => {
                let res = self.execute_palette_action("panel: processes");
                self.apply_action_status(res);
            }
            "Preview: Markdown Sync" => {
                let res = self.execute_palette_action("preview: markdown sync");
                self.apply_action_status(res);
            }
            "Preview: Visual PDF" => {
                let res = self.execute_palette_action("preview: visual pdf");
                self.apply_action_status(res);
            }
            "Preview: Media Carousel" => {
                let res = self.execute_palette_action("preview: media carousel");
                self.apply_action_status(res);
            }
            "Preview: Simple Browser" => {
                let res = self.execute_palette_action("preview: simple browser");
                self.apply_action_status(res);
            }
            "View: Toggle Centered Layout" => {
                let res = self.execute_palette_action("view: toggle centered layout");
                self.apply_action_status(res);
            }
            "Layout: Save Current Named Layout" => {
                let res = self.execute_palette_action("layout: save current");
                self.apply_action_status(res);
            }
            "Editor: Resolve Conflict (Ours)" => {
                let res = self.execute_palette_action("editor: resolve conflict ours");
                self.apply_action_status(res);
            }
            "Editor: Resolve Conflict (Theirs)" => {
                let res = self.execute_palette_action("editor: resolve conflict theirs");
                self.apply_action_status(res);
            }
            "Editor: Resolve Conflict (Both)" => {
                let res = self.execute_palette_action("editor: resolve conflict both");
                self.apply_action_status(res);
            }
            "LSP: Dismiss Popups" => {
                let res = self.execute_palette_action("lsp: dismiss popups");
                self.apply_action_status(res);
            }
            "Preview: PDF Next Page" => {
                let res = self.execute_palette_action("preview: pdf next page");
                self.apply_action_status(res);
            }
            "Preview: PDF Prev Page" => {
                let res = self.execute_palette_action("preview: pdf prev page");
                self.apply_action_status(res);
            }
            "Preview: PDF Zoom In" => {
                let res = self.execute_palette_action("preview: pdf zoom in");
                self.apply_action_status(res);
            }
            "Preview: PDF Zoom Out" => {
                let res = self.execute_palette_action("preview: pdf zoom out");
                self.apply_action_status(res);
            }
            "Preview: Next Media Item" => {
                let res = self.execute_palette_action("preview: media next");
                self.apply_action_status(res);
            }
            "Preview: Toggle Markdown Sync" => {
                let res = self.execute_palette_action("preview: toggle markdown sync");
                self.apply_action_status(res);
            }
            "Workspace: Toggle Trust" => {
                let res = self.execute_palette_action("workspace: toggle trust");
                self.apply_action_status(res);
            }
            "Profile: Cycle Active Profile" => {
                let res = self.execute_palette_action("profile: cycle");
                self.apply_action_status(res);
            }
            "Editor: Pin / Unpin Active Tab" => {
                let res = self
                    .shell
                    .dispatch_ide_action(crate::ide::IdeAction::TogglePinActiveTab)
                    .map(|_| ());
                self.apply_action_status(res);
            }
            "Editor: Split Group Vertical" => {
                let res = self
                    .shell
                    .dispatch_ide_action(crate::ide::IdeAction::SplitGroup {
                        axis: srx_kit::SplitAxis::Vertical,
                    })
                    .map(|_| ());
                self.apply_action_status(res);
            }
            "Open Settings (Themes, Fonts, CVD)" => self.open_settings(),
            "Toggle Approval Capsule" => self.toggle_approval_capsule(),
            "Switch to ThreadFirst Mode" => {
                self.set_workspace_mode(WorkspaceMode::ThreadFirst);
            }
            "Switch to IdeFull Mode" => {
                self.set_workspace_mode(WorkspaceMode::IdeFull);
            }
            "Open Proposals" | "> Proposals" => {
                self.open_stage_overlay(MainStageOverlay::Proposals);
            }
            "> Board" => self.open_stage_overlay(MainStageOverlay::Board),
            "> Roadmap" => self.open_stage_overlay(MainStageOverlay::Roadmap),
            "> Report" => self.open_stage_overlay(MainStageOverlay::Report),
            "> Eval" => self.open_stage_overlay(MainStageOverlay::Eval),
            "Open Pairing Console" => self.open_settings_section(SettingsSection::Pairing),
            "Open Diagnostics & Report" => self.open_settings_section(SettingsSection::Diagnostics),
            "Open Report Composer" => self.open_settings_section(SettingsSection::Report),
            "Open Plugin Settings" => self.open_settings_section(SettingsSection::Plugins),
            "Open Keybindings & DX" => self.open_settings_section(SettingsSection::Keybindings),
            "Settings: Open Profiles & Trust" => {
                self.open_settings_section(SettingsSection::ProfilesTrust)
            }
            "Settings: Import VS Code Config" => {
                self.open_settings_section(SettingsSection::ImportVsCode)
            }
            "Settings: Toggle Modified Only" => {
                let on = self.toggle_settings_modified_only();
                self.status_message = format!(
                    "Settings filter: {}.",
                    if on { "modified only" } else { "all" }
                );
            }
            "Settings: Toggle Raw View" => {
                let on = self.toggle_settings_raw_view();
                self.status_message = format!("Settings view: {}.", if on { "raw" } else { "GUI" });
            }
            "Cycle Color Theme" => {
                self.cycle_theme();
            }
            "Toggle CVD-Safe Palette" => {
                self.toggle_cvd_safe();
            }
            "Set Morph Level" => {
                self.open_morph_popover();
            }
            "Quota: Open Popover" => {
                self.open_quota_popover();
            }
            "Morph Level: Auto" => {
                self.apply_morph_slider_change(true, 100, None);
            }
            "Morph Level: Flat (F2)" => {
                self.apply_morph_slider_change(false, 40, Some(srx_proto::FidelityProfile::Flat));
            }
            "Morph Level: Balanced (F3)" => {
                self.apply_morph_slider_change(
                    false,
                    60,
                    Some(srx_proto::FidelityProfile::Balanced),
                );
            }
            "Morph Level: Full (F4)" => {
                self.apply_morph_slider_change(
                    false,
                    srx_proto::FidelityProfile::Optical.default_level_pct(),
                    Some(srx_proto::FidelityProfile::Optical),
                );
            }
            "Sync Daemon State" => self.refresh_daemon(),
            "Editor: Undo" => {
                let res = self.execute_palette_action("editor: undo");
                self.apply_action_status(res);
            }
            "Editor: Redo" => {
                let res = self.execute_palette_action("editor: redo");
                self.apply_action_status(res);
            }
            "Editor: Toggle Fold" => {
                let res = self.execute_palette_action("editor: toggle fold");
                self.apply_action_status(res);
            }
            "Editor: Fold All" => {
                let res = self.execute_palette_action("editor: fold all");
                self.apply_action_status(res);
            }
            "Editor: Unfold All" => {
                let res = self.execute_palette_action("editor: unfold all");
                self.apply_action_status(res);
            }
            "Editor: Keymap Standard" => {
                let res = self.execute_palette_action("editor: keymap standard");
                self.apply_action_status(res);
            }
            "Editor: Keymap Sublime" => {
                let res = self.execute_palette_action("editor: keymap sublime");
                self.apply_action_status(res);
            }
            "Editor: Show Sublime Snippets" => {
                let res = self.execute_palette_action("editor: sublime snippets");
                self.apply_action_status(res);
            }
            "Editor: Show Sublime Color Scheme" => {
                let res = self.execute_palette_action("editor: sublime color scheme");
                self.apply_action_status(res);
            }
            "Editor: Clear Sublime Color Scheme" => {
                let res = self.execute_palette_action("editor: clear sublime color scheme");
                self.apply_action_status(res);
            }
            "Editor: Reload Sublime Bundle" => {
                let res = self.execute_palette_action("editor: reload sublime bundle");
                self.apply_action_status(res);
            }
            "Editor: Add Next Match" => {
                let res = self.execute_palette_action("editor: add next match");
                self.apply_action_status(res);
            }
            "Editor: Skip Next Match" => {
                let res = self.execute_palette_action("editor: skip next match");
                self.apply_action_status(res);
            }
            "Editor: Select All Matches" => {
                let res = self.execute_palette_action("editor: select all matches");
                self.apply_action_status(res);
            }
            "Editor: Split Selection into Lines" => {
                let res = self.execute_palette_action("editor: split selection into lines");
                self.apply_action_status(res);
            }
            "Editor: Reindent" => {
                let res = self.execute_palette_action("editor: reindent");
                self.apply_action_status(res);
            }
            "Editor: Wrap Paragraph" => {
                let res = self.execute_palette_action("editor: wrap paragraph");
                self.apply_action_status(res);
            }
            "Editor: Permute Lines (Sort)" => {
                let res = self.execute_palette_action("editor: permute lines");
                self.apply_action_status(res);
            }
            "Editor: Toggle Line Comment" => {
                let res = self.execute_palette_action("editor: toggle line comment");
                self.apply_action_status(res);
            }
            "Editor: Duplicate Line or Selection" => {
                let res = self.execute_palette_action("editor: duplicate line");
                self.apply_action_status(res);
            }
            "Editor: Delete Line" => {
                let res = self.execute_palette_action("editor: delete line");
                self.apply_action_status(res);
            }
            "Editor: Swap Line Up" => {
                let res = self.execute_palette_action("editor: swap line up");
                self.apply_action_status(res);
            }
            "Editor: Swap Line Down" => {
                let res = self.execute_palette_action("editor: swap line down");
                self.apply_action_status(res);
            }
            "Editor: Insert Line After" => {
                let res = self.execute_palette_action("editor: insert line after");
                self.apply_action_status(res);
            }
            "Editor: Insert Line Before" => {
                let res = self.execute_palette_action("editor: insert line before");
                self.apply_action_status(res);
            }
            "Editor: Indent Lines" => {
                let res = self.execute_palette_action("editor: indent lines");
                self.apply_action_status(res);
            }
            "Editor: Outdent Lines" => {
                let res = self.execute_palette_action("editor: outdent lines");
                self.apply_action_status(res);
            }
            "Editor: Join Lines" => {
                let res = self.execute_palette_action("editor: join lines");
                self.apply_action_status(res);
            }
            "Editor: Find Next Match" => {
                let res = self.execute_palette_action("editor: find next match");
                self.apply_action_status(res);
            }
            "Editor: Find Previous Match" => {
                let res = self.execute_palette_action("editor: find previous match");
                self.apply_action_status(res);
            }
            "Tools: Open File" => {
                let res = self.execute_palette_action("tools: open file");
                self.apply_action_status(res);
            }
            "Tools: Review" => {
                let res = self.execute_palette_action("tools: review");
                self.apply_action_status(res);
            }
            "Tools: Terminal" => {
                let res = self.execute_palette_action("tools: terminal");
                self.apply_action_status(res);
            }
            "Tools: Browser" => {
                let res = self.execute_palette_action("tools: browser");
                self.apply_action_status(res);
            }
            "Tools: Media" => {
                let res = self.execute_palette_action("tools: media");
                self.apply_action_status(res);
            }
            "Tools: Plugins" => {
                let res = self.execute_palette_action("tools: plugins");
                self.apply_action_status(res);
            }
            "Tools: Background Tasks" => {
                let res = self.execute_palette_action("tools: background tasks");
                self.apply_action_status(res);
            }
            "Tools: Block Stack" => {
                let res = self.execute_palette_action("tools: block stack");
                self.apply_action_status(res);
            }
            "Editor: Keymap Vim" => {
                let res = self.execute_palette_action("editor: keymap vim");
                self.apply_action_status(res);
            }
            "Editor: Keymap Helix" => {
                let res = self.execute_palette_action("editor: keymap helix");
                self.apply_action_status(res);
            }
            "View: Toggle Distraction-Free Mode" => {
                let res = self.execute_palette_action("view: toggle distraction-free");
                self.apply_action_status(res);
            }
            "Editor: Toggle Bookmark" => {
                let res = self.execute_palette_action("editor: toggle bookmark");
                self.apply_action_status(res);
            }
            "Editor: Next Bookmark" => {
                let res = self.execute_palette_action("editor: next bookmark");
                self.apply_action_status(res);
            }
            "Editor: Previous Bookmark" => {
                let res = self.execute_palette_action("editor: prev bookmark");
                self.apply_action_status(res);
            }
            "Editor: Clear Bookmarks" => {
                let res = self.execute_palette_action("editor: clear bookmarks");
                self.apply_action_status(res);
            }
            "Editor: Soft Undo" => {
                let res = self.execute_palette_action("editor: soft undo");
                self.apply_action_status(res);
            }
            "Editor: Soft Redo" => {
                let res = self.execute_palette_action("editor: soft redo");
                self.apply_action_status(res);
            }
            "Editor: Toggle Macro Recording" => {
                let res = self.execute_palette_action("editor: record macro");
                self.apply_action_status(res);
            }
            "Editor: Play Last Macro" => {
                let res = self.execute_palette_action("editor: play macro");
                self.apply_action_status(res);
            }
            "Workspace: Split Pane Right" => {
                let res = self.execute_palette_action("workspace: split right");
                self.apply_action_status(res);
            }
            "Workspace: Split Pane Down" => {
                let res = self.execute_palette_action("workspace: split down");
                self.apply_action_status(res);
            }
            "Workspace: Close Pane" => {
                let res = self.execute_palette_action("workspace: close pane");
                self.apply_action_status(res);
            }
            "Workspace: Toggle Zoom" => {
                let res = self.execute_palette_action("workspace: toggle zoom");
                self.apply_action_status(res);
            }
            "Workspace: Grow Left Rail" => {
                self.step_resize(crate::gpui::splits::ResizeHandle::Rail, 32.0);
            }
            "Workspace: Shrink Left Rail" => {
                self.step_resize(crate::gpui::splits::ResizeHandle::Rail, -32.0);
            }
            "Workspace: Grow Right Inspector" => {
                self.step_resize(crate::gpui::splits::ResizeHandle::Inspector, 32.0);
            }
            "Workspace: Shrink Right Inspector" => {
                self.step_resize(crate::gpui::splits::ResizeHandle::Inspector, -32.0);
            }
            "Workspace: Reset All Pane Splits" => {
                self.reset_all_splits();
            }
            "Editor: Next Tab" => {
                let res = self.execute_palette_action("editor: next tab");
                self.apply_action_status(res);
            }
            "Editor: Previous Tab" => {
                let res = self.execute_palette_action("editor: prev tab");
                self.apply_action_status(res);
            }
            "Workspace: Toggle Bottom Dock" => {
                let res = self.execute_palette_action("workspace: toggle bottom dock");
                self.apply_action_status(res);
            }
            "Workspace: Toggle Outline" => {
                let res = self.execute_palette_action("workspace: toggle outline");
                self.apply_action_status(res);
            }
            "Agent: Cycle Profile (Write/Ask/Minimal)" => {
                let res = self.execute_palette_action("agent: cycle profile");
                self.apply_action_status(res);
            }
            "Edit Prediction: Accept Full" => {
                let res = self.execute_palette_action("prediction: accept full");
                self.apply_action_status(res);
            }
            "Edit Prediction: Dismiss" => {
                let res = self.execute_palette_action("prediction: dismiss");
                self.apply_action_status(res);
            }
            "Debug: Step Over" => {
                let res = self.execute_palette_action("debug: step over");
                self.apply_action_status(res);
            }
            "Debug: Toggle Breakpoint" => {
                let res = self.execute_palette_action("debug: toggle breakpoint");
                self.apply_action_status(res);
            }
            "REPL: Run Active Cell" => {
                let res = self.execute_palette_action("repl: run cell");
                self.apply_action_status(res);
            }
            "Remote: List Sessions" => {
                let res = self.execute_palette_action("remote: list");
                self.apply_action_status(res);
            }
            "Extensions: Manage WASI Plugins" => {
                let res = self.execute_palette_action("extensions: manage");
                self.apply_action_status(res);
            }
            "Collab: Follow / Unfollow Peer" => {
                let res = self.execute_palette_action("collab: toggle follow");
                self.apply_action_status(res);
            }
            "Collab: Toggle Call Mute" => {
                let res = self.execute_palette_action("collab: toggle mute");
                self.apply_action_status(res);
            }
            "Collab: Toggle Call Deafen" => {
                let res = self.execute_palette_action("collab: toggle deafen");
                self.apply_action_status(res);
            }
            "Collab: Join Room" => {
                let res = self.execute_palette_action("collab: join room");
                self.apply_action_status(res);
            }
            "Collab: Leave Room" => {
                let res = self.execute_palette_action("collab: leave room");
                self.apply_action_status(res);
            }
            "Collab: Sync Peer Cursors" => {
                let res = self.execute_palette_action("collab: sync cursors");
                self.apply_action_status(res);
            }
            "OpenCode: Toggle Steer / Queue" => {
                self.oc_toggle_delivery_mode();
            }
            "OpenCode: Toggle Diff Unified / Split" => {
                self.oc_toggle_diff_mode();
            }
            "OpenCode: Toggle Thinking Blocks" => {
                self.oc_toggle_show_thinking();
            }
            "OpenCode: Cycle Reasoning Effort" => {
                self.oc_cycle_reasoning_effort();
            }
            "OpenCode: Cycle Agent Mode" => {
                self.oc_cycle_agent_mode();
            }
            "OpenCode: Stage / Clear Revert" => {
                self.oc.revert_staged = !self.oc.revert_staged;
                self.status_message = if self.oc.revert_staged {
                    "Shadow-Git revert staged.".to_owned()
                } else {
                    "Staged revert cleared.".to_owned()
                };
            }
            "OpenCode: Next DX Tip" => {
                self.status_message = self.oc.next_dx_tip().to_owned();
            }
            "OpenCode: New Chat Session" => {
                self.oc_create_session();
            }
            "OpenCode: Fork Active Session" => {
                self.oc_fork_session();
            }
            "OpenCode: Compact Session (20% Buffer)" => {
                self.oc_compact();
            }
            "OpenCode: Interrupt Active Turn" => {
                self.oc_interrupt();
            }
            "OpenCode: Export Sanitized Snapshot" => {
                self.oc_export_session();
            }
            "OpenCode: Move Session to Repo" => {
                self.oc_move_session("repo-alt".to_owned());
            }
            "OpenCode: Archive Active Session" => {
                self.oc_archive_session();
            }
            "OpenCode: Generate Mobile Pair QR" => {
                self.oc_create_pair_qr();
            }
            "OpenCode: Sync srxd State" => {
                self.oc_refresh_all();
            }
            "OpenCode Settings: General" => {
                self.oc_select_settings_page(crate::opencode_desk::OpenCodeSettingsPage::General);
                self.open_settings_section(SettingsSection::OpenCode);
            }
            "OpenCode Settings: Appearance" => {
                self.oc_select_settings_page(
                    crate::opencode_desk::OpenCodeSettingsPage::Appearance,
                );
                self.open_settings_section(SettingsSection::OpenCode);
            }
            "OpenCode Settings: Providers" => {
                self.oc_select_settings_page(crate::opencode_desk::OpenCodeSettingsPage::Providers);
                self.open_settings_section(SettingsSection::OpenCode);
            }
            "OpenCode Settings: Models" => {
                self.oc_select_settings_page(crate::opencode_desk::OpenCodeSettingsPage::Models);
                self.open_settings_section(SettingsSection::OpenCode);
            }
            "OpenCode Settings: Agents" => {
                self.oc_select_settings_page(crate::opencode_desk::OpenCodeSettingsPage::Agents);
                self.open_settings_section(SettingsSection::OpenCode);
            }
            "OpenCode Settings: Permissions" => {
                self.oc_select_settings_page(
                    crate::opencode_desk::OpenCodeSettingsPage::Permissions,
                );
                self.open_settings_section(SettingsSection::OpenCode);
            }
            "OpenCode Settings: Timeline" => {
                self.oc_select_settings_page(crate::opencode_desk::OpenCodeSettingsPage::Timeline);
                self.open_settings_section(SettingsSection::OpenCode);
            }
            "OpenCode Settings: Shortcuts" => {
                self.oc_select_settings_page(crate::opencode_desk::OpenCodeSettingsPage::Shortcuts);
                self.open_settings_section(SettingsSection::OpenCode);
            }
            "OpenCode Settings: Servers" => {
                self.oc_select_settings_page(crate::opencode_desk::OpenCodeSettingsPage::Servers);
                self.open_settings_section(SettingsSection::OpenCode);
            }
            "OpenCode Settings: Worktrees" => {
                self.oc_select_settings_page(crate::opencode_desk::OpenCodeSettingsPage::Worktrees);
                self.open_settings_section(SettingsSection::OpenCode);
            }
            "OpenCode Settings: MCP" => {
                self.oc_select_settings_page(crate::opencode_desk::OpenCodeSettingsPage::Mcp);
                self.open_settings_section(SettingsSection::OpenCode);
            }
            "OpenCode Settings: Notifications" => {
                self.oc_select_settings_page(
                    crate::opencode_desk::OpenCodeSettingsPage::Notifications,
                );
                self.open_settings_section(SettingsSection::OpenCode);
            }
            "OpenCode Settings: Secrets" => {
                self.oc_select_settings_page(crate::opencode_desk::OpenCodeSettingsPage::Secrets);
                self.open_settings_section(SettingsSection::OpenCode);
            }
            "OpenCode Settings: About" => {
                self.oc_select_settings_page(crate::opencode_desk::OpenCodeSettingsPage::About);
                self.open_settings_section(SettingsSection::OpenCode);
            }
            "Thread Hub: New Thread" => {
                let provider = self.settings_desk.model.default_thread_provider.clone();
                let res = self
                    .create_t3_thread(
                        format!("Thread {}", self.oc.threads.len() + 1),
                        provider,
                        "default".to_owned(),
                    )
                    .map(|_| ());
                self.apply_action_status(res);
            }
            "Thread Hub: Cycle Provider / Model" => {
                let res = self.cycle_active_thread_provider().map(|_| ());
                self.apply_action_status(res);
            }
            "Thread Hub: Save Turn Checkpoint" => {
                let res = self
                    .checkpoint_active_thread("manual checkpoint".to_owned())
                    .map(|_| ());
                self.apply_action_status(res);
            }
            "Thread Hub: Revert Latest Checkpoint" => {
                let res = self.revert_latest_thread_checkpoint().map(|_| ());
                self.apply_action_status(res);
            }
            "Thread Hub: Handoff to Next Provider" => {
                let next = self.next_t3_provider().to_owned();
                let res = self.handoff_active_thread(next).map(|_| ());
                self.apply_action_status(res);
            }
            "Thread Hub: Archive Active Thread" => {
                let res = self.archive_active_thread().map(|_| ());
                self.apply_action_status(res);
            }
            "Worktree: Commit Staged Changes" => {
                let res = self
                    .commit_selected_worktree("feat: checkpoint worktree changes".to_owned())
                    .map(|_| ());
                self.apply_action_status(res);
            }
            "Worktree: Push Branch (Policy-Gated)" => {
                let res = self.push_selected_worktree("origin".to_owned()).map(|_| ());
                self.apply_action_status(res);
            }
            "Worktree: Draft Pull Request" => {
                let res = self.draft_selected_worktree_pr().map(|_| ());
                self.apply_action_status(res);
            }
            "Pairing: Approve Pending Device" => {
                let pending_id = self
                    .shell
                    .live_state()
                    .paired_devices
                    .iter()
                    .find(|d| !d.revoked && !d.approved)
                    .map(|d| d.id.clone());
                if let Some(dev_id) = pending_id {
                    let res = self.approve_pair(dev_id).map(|_| ());
                    self.apply_action_status(res);
                } else {
                    self.open_settings_section(SettingsSection::Pairing);
                    self.status_message = "No devices awaiting approval.".to_owned();
                }
            }
            "Zed: Toggle Relative Line Numbers" => {
                let res = self.execute_palette_action("zed: toggle relative line numbers");
                self.apply_action_status(res);
            }
            "Zed: Toggle Inline Blame" => {
                let res = self.execute_palette_action("zed: toggle inline blame");
                self.apply_action_status(res);
            }
            "Zed: Toggle Layout (IDE / Thread)" | "Zed: Toggle Layout (Classic / Delta)" => {
                let res = self.execute_palette_action("zed: toggle layout style");
                self.apply_action_status(res);
            }
            "Zed: Cycle Base Keymap" => {
                let res = self.execute_palette_action("zed: cycle base keymap");
                self.apply_action_status(res);
            }
            "Zed: Cycle Theme Mode" => {
                let res = self.execute_palette_action("zed: cycle theme mode");
                self.apply_action_status(res);
            }
            "Zed: Import Workspace Config (.zed)" => {
                let res = self.execute_palette_action("zed: import workspace config");
                self.apply_action_status(res);
            }
            "Task: Spawn" => {
                let res = self.execute_palette_action("task: spawn");
                self.apply_action_status(res);
            }
            "Task: Rerun Last" => {
                let res = self.execute_palette_action("task: rerun");
                self.apply_action_status(res);
            }
            "Debugger: Start (F4)" => {
                let res = self.execute_palette_action("debugger: start");
                self.apply_action_status(res);
            }
            "Editor: Insert Snippet" => {
                let res = self.execute_palette_action("editor: insert snippet");
                self.apply_action_status(res);
            }
            "Editor: Inline Assistant Accept" => {
                let res = self.execute_palette_action("editor: inline assistant accept");
                self.apply_action_status(res);
            }
            "Editor: Inline Assistant Reject" => {
                let res = self.execute_palette_action("editor: inline assistant reject");
                self.apply_action_status(res);
            }
            "Edit Prediction: Accept Next Word" => {
                let res = self.execute_palette_action("prediction: accept next word");
                self.apply_action_status(res);
            }
            "Delta: Fork Virtual Worktree" => {
                let res = self.execute_palette_action("delta: fork worktree");
                self.apply_action_status(res);
            }
            "Delta: Switch Virtual Worktree" => {
                let res = self.execute_palette_action("delta: switch worktree");
                self.apply_action_status(res);
            }
            "Delta: Rewind Virtual Worktree" => {
                let res = self.execute_palette_action("delta: rewind worktree");
                self.apply_action_status(res);
            }
            "Delta: Inspect Agent Blame" => {
                let res = self.execute_palette_action("delta: inspect blame");
                self.apply_action_status(res);
            }
            "Delta: Add Review Comment" => {
                let res = self.execute_palette_action("delta: add comment");
                self.apply_action_status(res);
            }
            "Delta: Share Self-Hosted Thread Link" => {
                let res = self.execute_palette_action("delta: share thread link");
                self.apply_action_status(res);
            }
            "Delta: Toggle Embedded Preview" => {
                let res = self.execute_palette_action("delta: toggle preview");
                self.apply_action_status(res);
            }
            "Orca: Create CoW Worktree" => {
                let res = self.execute_palette_action("orca: new cow worktree");
                self.apply_action_status(res);
            }
            "Orca: Check Selected Run Inbox" => {
                let res = self.execute_palette_action("orca: check inbox");
                self.apply_action_status(res);
            }
            "Orca: Preview Passive orca.yaml Import" => {
                let res = self.execute_palette_action("orca: preview orca.yaml");
                self.apply_action_status(res);
            }
            _ => {}
        }
    }

    /// Executes a Zed-style palette action identifier on the active workbench state.
    pub fn execute_palette_action(&mut self, action_id: &str) -> Result<(), SurfaceError> {
        let kiosk = self.shell.is_kiosk_tv();
        match action_id {
            "editor: undo" => {
                if let Some(doc) = self.workspace.active_doc.as_mut() {
                    let changed = doc.undo(kiosk)?;
                    self.status_message = if changed {
                        "Undid last edit.".to_owned()
                    } else {
                        "Nothing to undo.".to_owned()
                    };
                }
                self.refresh_active_code_lenses();
            }
            "editor: redo" => {
                if let Some(doc) = self.workspace.active_doc.as_mut() {
                    let changed = doc.redo(kiosk)?;
                    self.status_message = if changed {
                        "Redid edit.".to_owned()
                    } else {
                        "Nothing to redo.".to_owned()
                    };
                }
                self.refresh_active_code_lenses();
            }
            "editor: toggle fold" => {
                if let Some(doc) = self.workspace.active_doc.as_mut() {
                    let _ = doc.toggle_fold_at_cursor();
                    self.status_message = "Toggled code fold.".to_owned();
                }
            }
            "editor: fold all" => {
                if let Some(doc) = self.workspace.active_doc.as_mut() {
                    doc.fold_all();
                    self.status_message = "Folded all blocks.".to_owned();
                }
            }
            "editor: unfold all" => {
                if let Some(doc) = self.workspace.active_doc.as_mut() {
                    doc.unfold_all();
                    self.status_message = "Unfolded all blocks.".to_owned();
                }
            }
            "editor: keymap standard" => {
                self.keymap_preset = srx_kit::KeymapPreset::Cua;
                if let Some(doc) = self.workspace.active_doc.as_mut() {
                    doc.set_keymap_mode(KeymapMode::Cua);
                }
                self.status_message = "Keymap set to Standard (CUA).".to_owned();
            }
            "editor: keymap sublime" => {
                self.set_keymap_preset(srx_kit::KeymapPreset::Sublime);
            }
            "editor: sublime snippets" => {
                if self.imported_sublime_snippets.is_empty() {
                    self.status_message = "No imported Sublime snippets.".to_owned();
                } else {
                    let triggers = self
                        .imported_sublime_snippets
                        .iter()
                        .map(|s| s.tab_trigger.as_str())
                        .collect::<Vec<_>>()
                        .join(", ");
                    let count = self.imported_sublime_snippets.len();
                    self.status_message =
                        format!("Imported Sublime snippets ({count}): {triggers}");
                }
            }
            "editor: sublime color scheme" => {
                if let Some(scheme) = &self.imported_sublime_color_scheme {
                    let wcag = match scheme.wcag_aa_globals_ok {
                        Some(true) => "pass",
                        Some(false) => "fail",
                        None => "n/a",
                    };
                    let fg = scheme
                        .globals
                        .get("foreground")
                        .map(String::as_str)
                        .unwrap_or("n/a");
                    let bg = scheme
                        .globals
                        .get("background")
                        .map(String::as_str)
                        .unwrap_or("n/a");
                    self.status_message = format!(
                        "Sublime color scheme '{}': WCAG AA {wcag} (fg={fg}, bg={bg}).",
                        scheme.name
                    );
                } else {
                    self.status_message = "No imported Sublime color scheme.".to_owned();
                }
            }
            "editor: clear sublime color scheme" => {
                if self.shell.is_kiosk_tv() {
                    return Err(SurfaceError::TvKioskReadOnly);
                }
                self.imported_sublime_color_scheme = None;
                self.status_message = "Cleared imported Sublime color scheme.".to_owned();
            }
            "editor: reload sublime bundle" => {
                let path = self.workspace.root.as_deref().map_or_else(
                    || std::path::PathBuf::from(".srx").join("sublime.toml"),
                    |r| r.join(".srx").join("sublime.toml"),
                );
                let _ = self.reload_sublime_bundle_from_path(&path)?;
            }
            "editor: add next match" => {
                let _ = self.dispatch_sublime_command_id("editor.add_next_match")?;
            }
            "editor: skip next match" => {
                let _ = self.dispatch_sublime_command_id("editor.skip_next_match")?;
            }
            "editor: select all matches" => {
                let _ = self.dispatch_sublime_command_id("editor.select_all_matches")?;
            }
            "editor: split selection into lines" => {
                let _ = self.dispatch_sublime_command_id("editor.split_selection_into_lines")?;
            }
            "editor: reindent" => {
                let _ = self.dispatch_sublime_command_id("editor.reindent")?;
            }
            "editor: wrap paragraph" => {
                let _ = self.dispatch_sublime_command_id("editor.wrap_paragraph")?;
            }
            "editor: permute lines" => {
                let _ = self.dispatch_sublime_command_id("editor.permute_lines")?;
            }
            "editor: toggle line comment" => {
                self.toggle_line_comment()?;
            }
            "editor: duplicate line" => {
                self.duplicate_line_or_selection()?;
            }
            "editor: delete line" => {
                self.delete_line()?;
            }
            "editor: swap line up" => {
                self.swap_lines(true)?;
            }
            "editor: swap line down" => {
                self.swap_lines(false)?;
            }
            "editor: insert line after" => {
                self.insert_line(false)?;
            }
            "editor: insert line before" => {
                self.insert_line(true)?;
            }
            "editor: indent lines" => {
                self.indent_lines(true)?;
            }
            "editor: outdent lines" => {
                self.indent_lines(false)?;
            }
            "editor: join lines" => {
                self.join_lines()?;
            }
            "editor: find next match" => {
                let _ = self.find_next_in_active_doc()?;
            }
            "editor: find previous match" => {
                let _ = self.find_prev_in_active_doc()?;
            }
            "tools: open file" => {
                self.open_tool(srx_kit::ToolId::OpenFile)?;
            }
            "tools: review" => {
                self.open_tool(srx_kit::ToolId::Review)?;
            }
            "tools: terminal" => {
                self.open_tool(srx_kit::ToolId::Terminal)?;
            }
            "tools: browser" => {
                self.open_tool(srx_kit::ToolId::Browser)?;
            }
            "tools: media" => {
                self.open_tool(srx_kit::ToolId::Media)?;
            }
            "tools: plugins" => {
                self.open_tool(srx_kit::ToolId::Plugins)?;
            }
            "tools: background tasks" => {
                self.open_tool(srx_kit::ToolId::BackgroundTasks)?;
            }
            "tools: block stack" => {
                self.open_tool(srx_kit::ToolId::BlockStack)?;
            }
            "view: toggle distraction-free" => {
                let _ = self.toggle_distraction_free()?;
            }
            "editor: toggle bookmark" => {
                let _ = self.toggle_bookmark()?;
            }
            "editor: next bookmark" => {
                let _ = self.next_bookmark()?;
            }
            "editor: prev bookmark" => {
                let _ = self.prev_bookmark()?;
            }
            "editor: clear bookmarks" => {
                self.clear_bookmarks()?;
            }
            "editor: soft undo" => {
                let _ = self.soft_undo()?;
            }
            "editor: soft redo" => {
                let _ = self.soft_redo()?;
            }
            "editor: record macro" => {
                let _ = self.toggle_macro_recording()?;
            }
            "editor: play macro" => {
                let _ = self.play_last_macro()?;
            }
            "editor: keymap vim" => {
                if let Some(doc) = self.workspace.active_doc.as_mut() {
                    doc.set_keymap_mode(KeymapMode::Vim);
                }
                self.status_message = "Keymap set to Vim.".to_owned();
            }
            "editor: keymap helix" => {
                if let Some(doc) = self.workspace.active_doc.as_mut() {
                    doc.set_keymap_mode(KeymapMode::Helix);
                }
                self.status_message = "Keymap set to Helix.".to_owned();
            }
            "workspace: split right" => {
                let _ = self
                    .workspace
                    .splits
                    .split_pane(srx_kit::PaneSplitAxis::Horizontal);
                self.status_message = format!(
                    "Split right ({} panes).",
                    self.workspace.splits.root.pane_count()
                );
            }
            "workspace: split down" => {
                let _ = self
                    .workspace
                    .splits
                    .split_pane(srx_kit::PaneSplitAxis::Vertical);
                self.status_message = format!(
                    "Split down ({} panes).",
                    self.workspace.splits.root.pane_count()
                );
            }
            "workspace: close pane" => {
                let id = self.workspace.splits.focused_pane_id;
                let _ = self.workspace.splits.close_pane(id);
                self.status_message = format!(
                    "Closed pane ({} panes).",
                    self.workspace.splits.root.pane_count()
                );
            }
            "workspace: toggle zoom" => {
                let zoomed = self.workspace.splits.toggle_zoom().is_some();
                self.status_message = if zoomed {
                    "Zoomed focused pane.".to_owned()
                } else {
                    "Restored pane layout.".to_owned()
                };
            }
            "editor: next tab" => {
                let next_rel = self.workspace.splits.focused_pane_mut().and_then(|p| {
                    p.next_tab();
                    p.active().map(|t| t.rel_path.clone())
                });
                if let Some(rel) = next_rel {
                    let _ = self.open_workspace_file(&rel);
                } else if !self.open_tabs.is_empty() {
                    let cur = self
                        .workspace
                        .active_doc
                        .as_ref()
                        .and_then(|d| self.open_tabs.iter().position(|t| t == &d.rel_path))
                        .unwrap_or(0);
                    let next = self.open_tabs[(cur + 1) % self.open_tabs.len()].clone();
                    let _ = self.open_workspace_file(&next);
                }
            }
            "editor: prev tab" => {
                let prev_rel = self.workspace.splits.focused_pane_mut().and_then(|p| {
                    p.prev_tab();
                    p.active().map(|t| t.rel_path.clone())
                });
                if let Some(rel) = prev_rel {
                    let _ = self.open_workspace_file(&rel);
                } else if !self.open_tabs.is_empty() {
                    let cur = self
                        .workspace
                        .active_doc
                        .as_ref()
                        .and_then(|d| self.open_tabs.iter().position(|t| t == &d.rel_path))
                        .unwrap_or(0);
                    let prev = self.open_tabs
                        [(cur + self.open_tabs.len() - 1) % self.open_tabs.len()]
                    .clone();
                    let _ = self.open_workspace_file(&prev);
                }
            }
            "workspace: toggle bottom dock" => {
                self.workspace.splits.toggle_dock(
                    srx_kit::DockSide::Bottom,
                    Some(srx_kit::DockPanelKind::Diagnostics),
                );
                self.status_message = "Toggled bottom dock.".to_owned();
            }
            "workspace: toggle outline" => {
                self.workspace.splits.toggle_dock(
                    srx_kit::DockSide::Right,
                    Some(srx_kit::DockPanelKind::Outline),
                );
                self.status_message = "Toggled outline dock.".to_owned();
            }
            "agent: cycle profile" => {
                let next = self.oc.cycle_agent_profile(kiosk)?;
                self.status_message = format!("Agent Panel profile: {}.", next.label());
            }
            "prediction: accept full" => {
                if kiosk {
                    return Err(SurfaceError::TvKioskReadOnly);
                }
                if self.zed_prediction.active().is_some() {
                    let applied_meta = if let Some(doc) = self.workspace.active_doc.as_mut() {
                        if let Some(applied) =
                            self.zed_prediction.accept_full(&mut doc.buffer, kiosk)?
                        {
                            doc.dirty = true;
                            doc.refresh_derived();
                            let _ = self.zed_collab.on_local_edit();
                            Some((doc.rel_path.clone(), doc.cursor_line + 1, applied.len()))
                        } else {
                            None
                        }
                    } else {
                        None
                    };
                    if let Some((path, line_no, n)) = applied_meta {
                        let author = UiDeltaAuthor::Agent {
                            model: "edit-prediction".to_owned(),
                            profile: self.oc.agent_profile.label().to_ascii_lowercase(),
                            acp_source: None,
                        };
                        let _ = self.zed_delta.record_edit_op(
                            author.clone(),
                            &path,
                            line_no,
                            line_no,
                            0,
                            "Accepted edit prediction",
                            kiosk,
                        );
                        self.sync_delta_record_op(
                            &author,
                            &path,
                            line_no,
                            line_no,
                            0,
                            "Accepted edit prediction",
                        );
                        self.workspace.sync_active_doc_into_map();
                        self.refresh_active_code_lenses();
                        self.status_message = format!("Accepted edit prediction ({n} B).");
                    }
                } else {
                    self.ide_accept_tab_full();
                }
            }
            "prediction: dismiss" => {
                self.zed_prediction.dismiss();
                self.ide_assist.ide_completion.dismiss();
                self.status_message = "Edit prediction dismissed.".to_owned();
            }
            "debug: step over" => {
                self.zed_dap.step(DapStepAction::StepOver, kiosk)?;
                self.status_message = "DAP step over requested (paused).".to_owned();
            }
            "debug: toggle breakpoint" => {
                if kiosk {
                    return Err(SurfaceError::TvKioskReadOnly);
                }
                let Some((rel_path, line_1based)) = self
                    .workspace
                    .active_doc
                    .as_ref()
                    .map(|doc| (doc.rel_path.clone(), doc.cursor_line.saturating_add(1)))
                else {
                    return Err(SurfaceError::Platform(
                        "no active editor document".to_owned(),
                    ));
                };
                let enabled = self.toggle_breakpoint_at_line(&rel_path, line_1based)?;
                let line_u32 = u32::try_from(line_1based).unwrap_or(u32::MAX);
                if let Some(bp) = self
                    .shell
                    .subsystems_mut()
                    .debug
                    .breakpoints
                    .iter_mut()
                    .find(|bp| bp.path == rel_path && bp.line == line_u32)
                {
                    bp.enabled = enabled;
                } else {
                    let _ = self.shell.dispatch_subsystem_action(
                        crate::subsystems::SubsystemAction::DebugAddBreakpoint {
                            path: rel_path,
                            line: line_u32,
                            kind: crate::subsystems::BreakpointKind::Line,
                        },
                    );
                }
            }
            "repl: run cell" => {
                if kiosk {
                    return Err(SurfaceError::TvKioskReadOnly);
                }
                let code = self
                    .workspace
                    .active_doc
                    .as_ref()
                    .map(|doc| {
                        doc.buffer
                            .line_utf8(doc.cursor_line as u64)
                            .unwrap_or_default()
                    })
                    .unwrap_or_default();
                let cell_id = self.zed_repl.queue_cell(code, "queued", kiosk)?;
                self.status_message = format!("Queued REPL cell #{cell_id}.");
            }
            "remote: list" => {
                let total = self.zed_remote.sessions().len();
                let connected = self
                    .zed_remote
                    .sessions()
                    .iter()
                    .filter(|s| s.connected)
                    .count();
                self.inspector_open = true;
                self.active_drawer_tool = srx_kit::ToolId::BackgroundTasks;
                self.status_message = format!(
                    "Remote sessions: {connected}/{total} connected (SSH, WSL 2 vsock, DevContainer)."
                );
            }
            "extensions: manage" => {
                let _ = self.open_tool(srx_kit::ToolId::Plugins);
                self.status_message = "Opened signed WASI 0.3 extensions view.".to_owned();
            }
            "collab: toggle follow" => {
                if self.zed_collab.following_peer.is_some() {
                    self.zed_collab.unfollow();
                    if let Some(dir) = self.shell.daemon_state_dir() {
                        let _ = self.dispatch_bg_ipc(move || {
                            let _ = DesktopDaemonClient::new(dir).collab_follow(
                                &srx_proto::CollabFollowReq {
                                    target_node_id: None,
                                },
                            );
                            Box::new(|_| {})
                        });
                    }
                    self.status_message = "Unfollowed P2P peer.".to_owned();
                } else if let Some(peer_id) = self.zed_collab.peers().keys().next().cloned() {
                    self.zed_collab.follow_peer(&peer_id)?;
                    if let Some(dir) = self.shell.daemon_state_dir()
                        && let Some(node_id) = crate::zed_collab::parse_peer_node_id(&peer_id)
                    {
                        let _ = self.dispatch_bg_ipc(move || {
                            let _ = DesktopDaemonClient::new(dir).collab_follow(
                                &srx_proto::CollabFollowReq {
                                    target_node_id: Some(node_id),
                                },
                            );
                            Box::new(|_| {})
                        });
                    }
                    if let Some((doc, line, _col)) = self.zed_collab.synced_cursor() {
                        self.status_message =
                            format!("Following P2P peer {peer_id} ({doc}:{line}).");
                    } else {
                        self.status_message = format!("Following P2P peer {peer_id}.");
                    }
                } else {
                    self.status_message = "No remote P2P peers available to follow.".to_owned();
                }
            }
            "collab: toggle mute" => {
                let muted = self.zed_collab.toggle_mute(kiosk)?;
                if self.zed_collab.in_call
                    && let Some(dir) = self.shell.daemon_state_dir()
                {
                    let room_id = self.effective_collab_room_id();
                    let deafened = self.zed_collab.local_deafened;
                    let _ = self.dispatch_bg_ipc(move || {
                        let _ = DesktopDaemonClient::new(dir).collab_voice_state(
                            &srx_proto::CollabVoiceStateReq {
                                room_id,
                                muted,
                                deafened,
                            },
                        );
                        Box::new(|_| {})
                    });
                }
                self.status_message = if muted {
                    "P2P call muted.".to_owned()
                } else {
                    "P2P call unmuted.".to_owned()
                };
            }
            "collab: join room" => {
                if kiosk {
                    return Err(SurfaceError::TvKioskReadOnly);
                }
                let Some(raw_relay) = self.zed_collab.relay_url.clone() else {
                    return Err(SurfaceError::Platform(
                        "configure a self-hosted relay URL before joining a room".to_owned(),
                    ));
                };
                let validated = srx_policy::validate_relay_authority(raw_relay.trim())
                    .map_err(|e| SurfaceError::Platform(e.to_string()))?;
                let thread_id = self.effective_collab_room_id();
                if let Some(dir) = self.shell.daemon_state_dir() {
                    let canonical_url = validated.canonical_url;
                    self.status_message = "Joining collaboration room...".to_owned();
                    let _ = self.dispatch_bg_ipc(move || {
                        let result =
                            DesktopDaemonClient::new(dir).collab_join(&srx_proto::CollabJoinReq {
                                thread_id,
                                relay_url: Some(canonical_url.clone()),
                                egress: srx_proto::EgressTier::InternetRelay,
                                plane: srx_proto::SocketPlane::Client,
                                proto_version: srx_proto::ProtoVersion::CURRENT,
                            });
                        Box::new(move |view| match result {
                            Ok(resp) => {
                                view.zed_collab.active_room_id = Some(resp.room_id);
                                view.zed_collab.relay_url = Some(canonical_url);
                                view.zed_collab.in_call = true;
                                view.status_message = "Joined collaboration room.".to_owned();
                            }
                            Err(e) => {
                                if !view.zed_collab.in_call {
                                    view.zed_collab.active_room_id = None;
                                }
                                view.status_message = format!("Join room failed: {e}");
                            }
                        })
                    });
                } else {
                    self.zed_collab.active_room_id = Some(thread_id);
                    self.zed_collab.relay_url = Some(validated.canonical_url);
                    self.zed_collab.in_call = true;
                    self.status_message = "Joined collaboration room.".to_owned();
                }
            }
            "collab: toggle deafen" => {
                let deafened = self.zed_collab.toggle_deafen(kiosk)?;
                if self.zed_collab.in_call
                    && let Some(dir) = self.shell.daemon_state_dir()
                {
                    let room_id = self.effective_collab_room_id();
                    let muted = self.zed_collab.local_muted;
                    let _ = self.dispatch_bg_ipc(move || {
                        let _ = DesktopDaemonClient::new(dir).collab_voice_state(
                            &srx_proto::CollabVoiceStateReq {
                                room_id,
                                muted,
                                deafened,
                            },
                        );
                        Box::new(|_| {})
                    });
                }
                self.status_message = if deafened {
                    "P2P call deafened (muted).".to_owned()
                } else {
                    "P2P call undeafened.".to_owned()
                };
            }
            "collab: sync cursors" => {
                if let Some(dir) = self.shell.daemon_state_dir() {
                    let room_id = self.effective_collab_room_id();
                    self.status_message = "Syncing remote peer cursors...".to_owned();
                    let _ = self.dispatch_bg_ipc(move || {
                        let result = DesktopDaemonClient::new(dir).collab_peer_cursors(
                            &srx_proto::CollabPeerCursorsReq {
                                room_id,
                                doc_id: None,
                            },
                        );
                        Box::new(move |view| match result {
                            Ok(resp) => {
                                let count = view.apply_collab_peer_cursors(resp.cursors);
                                view.status_message =
                                    format!("Synced {count} remote peer cursor(s).");
                            }
                            Err(err) => {
                                view.status_message = format!("Sync peer cursors failed: {err}");
                            }
                        })
                    });
                } else {
                    self.status_message = "Synced 0 remote peer cursor(s).".to_owned();
                }
            }
            "collab: leave room" => {
                if kiosk {
                    return Err(SurfaceError::TvKioskReadOnly);
                }
                if let Some(dir) = self.shell.daemon_state_dir() {
                    let room_id = self.effective_collab_room_id();
                    let _ = self.dispatch_bg_ipc(move || {
                        let _ = DesktopDaemonClient::new(dir)
                            .collab_leave(&srx_proto::CollabLeaveReq { room_id });
                        Box::new(|_| {})
                    });
                }
                self.zed_collab.active_room_id = None;
                self.zed_collab.in_call = false;
                self.zed_collab.local_muted = false;
                self.zed_collab.local_deafened = false;
                self.zed_collab.following_peer = None;
                self.zed_collab.relay_url = None;
                self.status_message = "Left collaboration room.".to_owned();
            }
            "view: toggle minimap" => {
                self.minimap_visible = !self.minimap_visible;
                self.status_message = format!(
                    "Minimap {}.",
                    if self.minimap_visible {
                        "shown"
                    } else {
                        "hidden"
                    }
                );
            }
            "view: toggle breadcrumbs" => {
                self.breadcrumbs_visible = !self.breadcrumbs_visible;
                self.status_message = format!(
                    "Breadcrumbs {}.",
                    if self.breadcrumbs_visible {
                        "shown"
                    } else {
                        "hidden"
                    }
                );
            }
            "view: toggle sticky scroll" => {
                self.sticky_scroll_visible = !self.sticky_scroll_visible;
                self.status_message = format!(
                    "Sticky scroll {}.",
                    if self.sticky_scroll_visible {
                        "shown"
                    } else {
                        "hidden"
                    }
                );
            }
            "view: toggle outline" => {
                self.outline_visible = !self.outline_visible;
                self.status_message = format!(
                    "Outline {}.",
                    if self.outline_visible {
                        "shown"
                    } else {
                        "hidden"
                    }
                );
            }
            "view: toggle multi-file diff" => {
                self.shell
                    .dispatch_ide_action(crate::ide::IdeAction::ToggleMultiDiff)?;
                self.multi_diff_visible = !self.multi_diff_visible;
                self.status_message = format!(
                    "Multi-file diff {}.",
                    if self.multi_diff_visible {
                        "enabled"
                    } else {
                        "disabled"
                    }
                );
            }
            "panel: terminal" => {
                self.bottom_drawer_tab = srx_kit::BottomPanelTab::Terminal;
                self.terminal_drawer_open = true;
                self.status_message = "Bottom panel: Terminal.".to_owned();
            }
            "panel: problems" => {
                self.bottom_drawer_tab = srx_kit::BottomPanelTab::Problems;
                self.terminal_drawer_open = true;
                self.status_message = "Bottom panel: Problems.".to_owned();
            }
            "panel: output" => {
                self.bottom_drawer_tab = srx_kit::BottomPanelTab::Output;
                self.terminal_drawer_open = true;
                self.status_message = "Bottom panel: Output.".to_owned();
            }
            "panel: debug console" => {
                self.bottom_drawer_tab = srx_kit::BottomPanelTab::DebugConsole;
                self.terminal_drawer_open = true;
                self.status_message = "Bottom panel: Debug Console.".to_owned();
            }
            "panel: tasks" => {
                self.bottom_drawer_tab = srx_kit::BottomPanelTab::Tasks;
                self.terminal_drawer_open = true;
                self.status_message = "Bottom panel: Tasks.".to_owned();
            }
            "panel: processes" => {
                self.bottom_drawer_tab = srx_kit::BottomPanelTab::Processes;
                self.terminal_drawer_open = true;
                self.status_message = "Bottom panel: Processes.".to_owned();
            }
            "preview: markdown sync" => {
                self.shell.dispatch_subsystem_action(
                    crate::subsystems::SubsystemAction::PreviewSetMode(
                        crate::subsystems::PreviewSurfaceMode::Markdown,
                    ),
                )?;
                self.preview_mode = crate::subsystems::PreviewSurfaceMode::Markdown;
                self.status_message = "Preview mode: Markdown Sync.".to_owned();
            }
            "preview: visual pdf" => {
                self.shell.dispatch_subsystem_action(
                    crate::subsystems::SubsystemAction::PreviewSetMode(
                        crate::subsystems::PreviewSurfaceMode::Pdf,
                    ),
                )?;
                self.preview_mode = crate::subsystems::PreviewSurfaceMode::Pdf;
                self.status_message = "Preview mode: Visual PDF.".to_owned();
            }
            "preview: media carousel" => {
                self.shell.dispatch_subsystem_action(
                    crate::subsystems::SubsystemAction::PreviewSetMode(
                        crate::subsystems::PreviewSurfaceMode::Media,
                    ),
                )?;
                self.preview_mode = crate::subsystems::PreviewSurfaceMode::Media;
                self.status_message = "Preview mode: Media Carousel.".to_owned();
            }
            "preview: simple browser" => {
                self.shell.dispatch_subsystem_action(
                    crate::subsystems::SubsystemAction::PreviewSetMode(
                        crate::subsystems::PreviewSurfaceMode::Browser,
                    ),
                )?;
                self.preview_mode = crate::subsystems::PreviewSurfaceMode::Browser;
                self.status_message = "Preview mode: Simple Browser.".to_owned();
            }
            "workspace: toggle trust" => {
                let next = !self.shell.subsystems().workspace_trust.trusted;
                self.shell.dispatch_subsystem_action(
                    crate::subsystems::SubsystemAction::WorkspaceSetTrusted(next),
                )?;
                self.status_message = if next {
                    "Workspace marked Trusted.".to_owned()
                } else {
                    "Workspace switched to Restricted Mode.".to_owned()
                };
            }
            "profile: cycle" => {
                let trust = &self.shell.subsystems().workspace_trust;
                let idx = trust
                    .profiles
                    .iter()
                    .position(|p| p == &trust.active_profile)
                    .unwrap_or(0);
                let next = trust
                    .profiles
                    .get((idx + 1) % trust.profiles.len().max(1))
                    .cloned()
                    .unwrap_or_else(|| "Default".to_owned());
                self.shell.dispatch_subsystem_action(
                    crate::subsystems::SubsystemAction::ProfileSwitch(next.clone()),
                )?;
                self.status_message = format!("Active profile: {next}.");
            }
            "zed: toggle relative line numbers" => {
                let on = self.zed_delta.toggle_relative_line_numbers(kiosk)?;
                self.status_message = if on {
                    "Relative line numbers enabled.".to_owned()
                } else {
                    "Relative line numbers disabled.".to_owned()
                };
            }
            "zed: toggle inline blame" => {
                let on = self.zed_delta.toggle_inline_blame();
                self.status_message = if on {
                    "Inline Agent Blame enabled.".to_owned()
                } else {
                    "Inline Agent Blame disabled.".to_owned()
                };
            }
            "zed: toggle layout style" => {
                let style = self.zed_delta.toggle_layout_style();
                let mode = match style {
                    srx_kit::ZedLayoutStyle::Classic => WorkspaceMode::IdeFull,
                    srx_kit::ZedLayoutStyle::AgenticDelta => WorkspaceMode::ThreadFirst,
                };
                self.set_workspace_mode(mode);
                self.status_message = format!("Layout style: {}.", style.label());
            }
            "zed: cycle base keymap" => {
                let km = self.zed_delta.cycle_base_keymap(kiosk)?;
                self.apply_zed_base_keymap(km);
                self.status_message = format!("Base keymap: {}.", km.label());
            }
            "zed: cycle theme mode" => {
                let mode = self.zed_delta.cycle_theme_mode();
                self.apply_zed_theme_mode(mode);
                self.status_message = format!("Theme mode: {}.", mode.label());
            }
            "zed: import workspace config" => {
                let Some(root) = self.workspace.root.clone() else {
                    return Err(SurfaceError::Platform(
                        "no workspace directory configured".to_owned(),
                    ));
                };
                let count = self.zed_delta.load_workspace_zed_configs(&root);
                // Respect INV-SURF-02 and tighten-only merge: sync preset from effective
                // base_keymap (workspace configs never override user theme or base_keymap).
                self.apply_zed_base_keymap(self.zed_delta.settings.base_keymap);
                self.status_message = format!("Loaded {count} passive .zed config file(s).");
            }
            "task: spawn" => {
                let label = self.zed_delta.spawn_task(None, kiosk)?;
                self.launch_zed_task_in_terminal(&label);
            }
            "task: rerun" => {
                let label = self.zed_delta.rerun_last_task(kiosk)?;
                self.launch_zed_task_in_terminal(&label);
            }
            "debugger: start" => {
                let label = self.zed_delta.start_debug_config(None, kiosk)?;
                self.zed_dap.active = true;
                self.zed_dap.paused = false;
                self.status_message = format!("Started debugger target: {label}.");
            }
            "editor: insert snippet" => {
                if kiosk {
                    return Err(SurfaceError::TvKioskReadOnly);
                }
                let body = self
                    .zed_delta
                    .snippets
                    .entries()
                    .first()
                    .map(|e| e.body.clone())
                    .ok_or_else(|| SurfaceError::Platform("no snippets loaded".to_owned()))?;
                let expanded = srx_editor::parse_and_expand_snippet(&body);
                let Some(doc) = self.workspace.active_doc.as_mut() else {
                    return Err(SurfaceError::Platform(
                        "no active editor document".to_owned(),
                    ));
                };
                doc.insert_text_at_cursor(&expanded.text, kiosk)?;
                let rel = doc.rel_path.clone();
                let ln = doc.cursor_line + 1;
                let line_delta = expanded.text.matches('\n').count() as isize;
                let author = UiDeltaAuthor::Human("local-user".to_owned());
                let _ = self.zed_delta.record_edit_op(
                    author.clone(),
                    &rel,
                    ln,
                    ln,
                    line_delta,
                    "Inserted snippet",
                    kiosk,
                );
                self.sync_delta_record_op(&author, &rel, ln, ln, line_delta, "Inserted snippet");
                self.workspace.sync_active_doc_into_map();
                self.refresh_active_code_lenses();
                self.status_message = format!("Inserted snippet ({} B).", expanded.text.len());
            }
            "editor: inline assistant accept" => {
                if kiosk {
                    return Err(SurfaceError::TvKioskReadOnly);
                }
                let Some(doc) = self.workspace.active_doc.as_mut() else {
                    return Err(SurfaceError::Platform(
                        "no active editor document".to_owned(),
                    ));
                };
                self.zed_inline.accept(&mut doc.buffer, kiosk)?;
                doc.dirty = true;
                doc.refresh_derived();
                let rel = doc.rel_path.clone();
                let ln = doc.cursor_line + 1;
                let author = UiDeltaAuthor::Agent {
                    model: "inline-assistant".to_owned(),
                    profile: self.oc.agent_profile.label().to_ascii_lowercase(),
                    acp_source: None,
                };
                let _ = self.zed_delta.record_edit_op(
                    author.clone(),
                    &rel,
                    ln,
                    ln,
                    0,
                    "Accepted Inline Assistant transform",
                    kiosk,
                );
                self.sync_delta_record_op(
                    &author,
                    &rel,
                    ln,
                    ln,
                    0,
                    "Accepted Inline Assistant transform",
                );
                self.workspace.sync_active_doc_into_map();
                self.refresh_active_code_lenses();
                self.status_message = "Accepted Inline Assistant draft.".to_owned();
            }
            "editor: inline assistant reject" => {
                self.zed_inline.reject();
                self.status_message = "Rejected Inline Assistant draft.".to_owned();
            }
            "prediction: accept next word" => {
                if kiosk {
                    return Err(SurfaceError::TvKioskReadOnly);
                }
                let Some(doc) = self.workspace.active_doc.as_mut() else {
                    return Err(SurfaceError::Platform(
                        "no active editor document".to_owned(),
                    ));
                };
                if let Some(chunk) = self
                    .zed_prediction
                    .accept_next_word(&mut doc.buffer, kiosk)?
                {
                    doc.dirty = true;
                    doc.refresh_derived();
                    let rel = doc.rel_path.clone();
                    let ln = doc.cursor_line + 1;
                    let _ = self.zed_collab.on_local_edit();
                    let author = UiDeltaAuthor::Agent {
                        model: "edit-prediction".to_owned(),
                        profile: self.oc.agent_profile.label().to_ascii_lowercase(),
                        acp_source: None,
                    };
                    let _ = self.zed_delta.record_edit_op(
                        author.clone(),
                        &rel,
                        ln,
                        ln,
                        0,
                        "Accepted Edit Prediction word",
                        kiosk,
                    );
                    self.sync_delta_record_op(
                        &author,
                        &rel,
                        ln,
                        ln,
                        0,
                        "Accepted Edit Prediction word",
                    );
                    self.workspace.sync_active_doc_into_map();
                    self.refresh_active_code_lenses();
                    self.status_message = format!("Accepted prediction word: {chunk}");
                } else {
                    self.status_message = "No active edit prediction word.".to_owned();
                }
            }
            "delta: fork worktree" => {
                let id = self.zed_delta.fork_virtual_worktree("branch-alt", kiosk)?;
                #[cfg(unix)]
                if let Some(sd) = self.shell.daemon_state_dir() {
                    let from_op_id = self
                        .zed_delta
                        .worktrees()
                        .get(&id)
                        .map_or(0, |wt| wt.base_op_id);
                    let thread_id = self.zed_delta.active_thread_id.clone();
                    let _ = self.dispatch_bg_ipc(move || {
                        let _ = crate::daemon::DesktopDaemonClient::new(sd).delta_fork_worktree(
                            &srx_proto::DeltaForkReq {
                                name: "branch-alt".to_owned(),
                                from_op_id,
                                thread_id,
                            },
                        );
                        Box::new(|_| {})
                    });
                }
                self.status_message = format!("Forked virtual worktree {id}.");
            }
            "delta: switch worktree" => {
                if kiosk {
                    return Err(SurfaceError::TvKioskReadOnly);
                }
                let ids: Vec<String> = self.zed_delta.worktrees().keys().cloned().collect();
                if ids.is_empty() {
                    return Err(SurfaceError::Platform(
                        "no virtual worktrees available".to_owned(),
                    ));
                }
                let cur_idx = ids
                    .iter()
                    .position(|id| id == &self.zed_delta.active_worktree_id)
                    .unwrap_or(0);
                let next_id = ids[(cur_idx + 1) % ids.len()].clone();
                self.zed_delta.switch_virtual_worktree(&next_id, kiosk)?;
                #[cfg(unix)]
                if let Some(sd) = self.shell.daemon_state_dir() {
                    let worktree_id = next_id.clone();
                    let _ = self.dispatch_bg_ipc(move || {
                        let _ = crate::daemon::DesktopDaemonClient::new(sd)
                            .delta_switch_worktree(&srx_proto::DeltaSwitchReq { worktree_id });
                        Box::new(|_| {})
                    });
                }
                self.status_message = format!("Switched virtual worktree to {next_id}.");
            }
            "delta: rewind worktree" => {
                if kiosk {
                    return Err(SurfaceError::TvKioskReadOnly);
                }
                let cur_head = self
                    .zed_delta
                    .worktrees()
                    .get(&self.zed_delta.active_worktree_id)
                    .map_or(0, |wt| wt.head_op_id);
                let target_op_id = self
                    .zed_delta
                    .ops()
                    .iter()
                    .rev()
                    .find(|op| op.op_id < cur_head)
                    .map_or(0, |op| op.op_id);
                self.zed_delta.rewind_active_worktree(target_op_id, kiosk)?;
                #[cfg(unix)]
                if let Some(sd) = self.shell.daemon_state_dir() {
                    let worktree_id = self.zed_delta.active_worktree_id.clone();
                    let _ = self.dispatch_bg_ipc(move || {
                        let _ = crate::daemon::DesktopDaemonClient::new(sd).delta_rewind(
                            &srx_proto::DeltaRewindReq {
                                worktree_id,
                                target_op_id,
                            },
                        );
                        Box::new(|_| {})
                    });
                }
                self.status_message = format!(
                    "Rewound virtual worktree {} to op #{target_op_id}.",
                    self.zed_delta.active_worktree_id
                );
            }
            "delta: inspect blame" => {
                let Some((rel, ln)) = self
                    .workspace
                    .active_doc
                    .as_ref()
                    .map(|d| (d.rel_path.clone(), d.cursor_line + 1))
                else {
                    return Err(SurfaceError::Platform(
                        "no active editor document".to_owned(),
                    ));
                };
                if let Some(op) = self.zed_delta.agent_blame_at(&rel, ln) {
                    self.status_message = format!(
                        "Blame {rel}:{ln} -> {} ({}): {}",
                        op.author.short_label(),
                        op.change_id_hex,
                        op.summary
                    );
                } else {
                    #[cfg(unix)]
                    if let Some(sd) = self.shell.daemon_state_dir() {
                        let rel_bg = rel.clone();
                        self.status_message = format!("Checking Delta blame for {rel}:{ln}...");
                        let _ = self.dispatch_bg_ipc(move || {
                            let remote_op = crate::daemon::DesktopDaemonClient::new(sd)
                                .delta_blame(&srx_proto::DeltaBlameReq {
                                    file_path: rel_bg.clone(),
                                    line_1based: ln,
                                })
                                .ok()
                                .and_then(|resp| resp.op);
                            Box::new(move |view| {
                                if let Some(op) = remote_op {
                                    view.status_message = format!(
                                        "Blame {rel_bg}:{ln} -> {} ({}): {}",
                                        op.author_label, op.change_id_hex, op.summary
                                    );
                                } else {
                                    view.status_message =
                                        format!("No Delta provenance recorded for {rel_bg}:{ln}.");
                                }
                            })
                        });
                    } else {
                        self.status_message =
                            format!("No Delta provenance recorded for {rel}:{ln}.");
                    }
                    #[cfg(not(unix))]
                    {
                        self.status_message =
                            format!("No Delta provenance recorded for {rel}:{ln}.");
                    }
                }
            }
            "delta: add comment" => {
                if kiosk {
                    return Err(SurfaceError::TvKioskReadOnly);
                }
                let Some((rel, ln)) = self
                    .workspace
                    .active_doc
                    .as_ref()
                    .map(|d| (d.rel_path.clone(), d.cursor_line + 1))
                else {
                    return Err(SurfaceError::Platform(
                        "no active editor document".to_owned(),
                    ));
                };
                let cid = self.zed_delta.add_comment(
                    &rel,
                    ln,
                    "local-peer",
                    "Review note anchored to active line",
                    kiosk,
                )?;
                #[cfg(unix)]
                if let Some(sd) = self.shell.daemon_state_dir() {
                    let op_id = self
                        .zed_delta
                        .agent_blame_at(&rel, ln)
                        .map_or(0, |op| op.op_id);
                    let thread_id = self.zed_delta.active_thread_id.clone();
                    let file_path = rel.clone();
                    let _ = self.dispatch_bg_ipc(move || {
                        let _ = crate::daemon::DesktopDaemonClient::new(sd).delta_comment(
                            &srx_proto::DeltaCommentReq {
                                action: "add".to_owned(),
                                comment_id: None,
                                thread_id,
                                file_path,
                                line_1based: ln,
                                op_id,
                                author: "local-peer".to_owned(),
                                body: "Review note anchored to active line".to_owned(),
                                resolved: false,
                            },
                        );
                        Box::new(|_| {})
                    });
                }
                self.status_message = format!("Added review comment #{cid} at {rel}:{ln}.");
            }
            "delta: share thread link" => {
                let link = self
                    .zed_delta
                    .build_share_link("https://relay.local.sharbh", kiosk)?;
                #[cfg(unix)]
                if let Some(sd) = self.shell.daemon_state_dir() {
                    let thread_id = self.zed_delta.active_thread_id.clone();
                    let _ = self.dispatch_bg_ipc(move || {
                        let _ = crate::daemon::DesktopDaemonClient::new(sd).delta_share(
                            &srx_proto::DeltaShareReq {
                                thread_id,
                                relay_url: "https://relay.local.sharbh".to_owned(),
                            },
                        );
                        Box::new(|_| {})
                    });
                }
                self.status_message = format!("Shared self-hosted thread: {link}");
            }
            "delta: toggle preview" => {
                let open = self.zed_delta.toggle_embedded_preview(None, kiosk)?;
                self.status_message = if open {
                    "Opened embedded Delta preview.".to_owned()
                } else {
                    "Closed embedded Delta preview.".to_owned()
                };
            }
            "settings: import vscode" => {
                let summary = self.run_passive_vscode_import()?;
                self.status_message = format!(
                    "VS Code passive import: {} settings, {} keybindings ({} blocked).",
                    summary.settings_imported,
                    summary.keybindings_imported,
                    summary.blocked_security_keys.len()
                );
            }
            "view: toggle centered layout" => {
                if kiosk {
                    return Err(SurfaceError::TvKioskReadOnly);
                }
                let next = !self.centered_layout_enabled;
                self.shell
                    .dispatch_ide_action(crate::ide::IdeAction::SetCenteredLayout {
                        enabled: next,
                        max_width_px: 1_040,
                    })?;
                self.centered_layout_enabled = next;
                self.status_message = format!(
                    "Centered layout {}.",
                    if next { "enabled" } else { "disabled" }
                );
            }
            "layout: save current" => {
                if kiosk {
                    return Err(SurfaceError::TvKioskReadOnly);
                }
                self.shell
                    .dispatch_ide_action(crate::ide::IdeAction::SaveNamedLayout {
                        name: "default".to_owned(),
                    })?;
                self.status_message = "Saved named layout 'default'.".to_owned();
            }
            "editor: resolve conflict ours" => {
                let ok = self.resolve_first_active_conflict(srx_editor::MergeResolution::Ours)?;
                self.status_message = if ok {
                    "Resolved merge conflict using Ours.".to_owned()
                } else {
                    "No unresolved merge conflicts.".to_owned()
                };
            }
            "editor: resolve conflict theirs" => {
                let ok = self.resolve_first_active_conflict(srx_editor::MergeResolution::Theirs)?;
                self.status_message = if ok {
                    "Resolved merge conflict using Theirs.".to_owned()
                } else {
                    "No unresolved merge conflicts.".to_owned()
                };
            }
            "editor: resolve conflict both" => {
                let ok =
                    self.resolve_first_active_conflict(srx_editor::MergeResolution::BothOursFirst)?;
                self.status_message = if ok {
                    "Resolved merge conflict using Both.".to_owned()
                } else {
                    "No unresolved merge conflicts.".to_owned()
                };
            }
            "lsp: dismiss popups" => {
                self.shell.ide_mut().lsp_overlay.dismiss_popups();
                self.status_message = "Dismissed LSP popups.".to_owned();
            }
            "preview: pdf next page" => {
                let cur = self.shell.subsystems().pdf_viewer.current_page;
                let max = self.shell.subsystems().pdf_viewer.total_pages.max(1);
                let next = cur.saturating_add(1).min(max);
                self.shell.dispatch_subsystem_action(
                    crate::subsystems::SubsystemAction::PdfGotoPage { page: next },
                )?;
                self.status_message = format!("PDF page {next}/{max}.");
            }
            "preview: pdf prev page" => {
                let cur = self.shell.subsystems().pdf_viewer.current_page;
                let prev = cur.saturating_sub(1).max(1);
                self.shell.dispatch_subsystem_action(
                    crate::subsystems::SubsystemAction::PdfGotoPage { page: prev },
                )?;
                self.status_message = format!("PDF page {prev}.");
            }
            "preview: pdf zoom in" => {
                let cur = self.shell.subsystems().pdf_viewer.zoom_pct;
                let next = self
                    .shell
                    .subsystems_mut()
                    .pdf_viewer
                    .set_zoom(cur.saturating_add(25));
                self.status_message = format!("PDF zoom {next}%.");
            }
            "preview: pdf zoom out" => {
                let cur = self.shell.subsystems().pdf_viewer.zoom_pct;
                let next = self
                    .shell
                    .subsystems_mut()
                    .pdf_viewer
                    .set_zoom(cur.saturating_sub(25));
                self.status_message = format!("PDF zoom {next}%.");
            }
            "preview: media next" => {
                if kiosk {
                    return Err(SurfaceError::TvKioskReadOnly);
                }
                let next = self
                    .shell
                    .subsystems_mut()
                    .media_carousel
                    .advance()
                    .map(|i| i.label.clone());
                self.status_message = match next {
                    Some(lbl) => format!("Media: {lbl}."),
                    None => "Media carousel empty.".to_owned(),
                };
            }
            "preview: toggle markdown sync" => {
                if kiosk {
                    return Err(SurfaceError::TvKioskReadOnly);
                }
                let md = &mut self.shell.subsystems_mut().markdown_sync;
                md.enabled = !md.enabled;
                self.status_message = format!(
                    "Markdown scroll sync {}.",
                    if md.enabled { "enabled" } else { "disabled" }
                );
            }
            "orca: new cow worktree" => {
                self.create_quick_worktree_cow()?;
            }
            "orca: check inbox" => {
                if let Some(run_id) = self.selected_run.clone() {
                    let _ = self.check_orca_mailbox(run_id, "@all".to_owned(), false)?;
                } else {
                    self.status_message = "Select a run to check its Orca inbox.".to_owned();
                }
            }
            "orca: preview orca.yaml" => {
                if let Some(root) = self.workspace.root.clone() {
                    let orca_path = root.join("orca.yaml");
                    if let Err(err) = std::fs::symlink_metadata(&orca_path) {
                        if err.kind() == std::io::ErrorKind::NotFound {
                            self.status_message =
                                "No orca.yaml found in workspace root.".to_owned();
                            return Ok(());
                        }
                        return Err(SurfaceError::Platform(format!(
                            "cannot inspect 'orca.yaml': {err}"
                        )));
                    }
                    let bytes = crate::workspace::read_capped_regular_file(
                        &orca_path,
                        65_536,
                        "orca.yaml",
                    )?;
                    let raw = String::from_utf8(bytes).map_err(|_| {
                        SurfaceError::Platform("orca.yaml is not valid UTF-8".to_owned())
                    })?;
                    let _ = self
                        .preview_orca_yaml_import(&raw)
                        .map_err(|e| SurfaceError::Platform(e.to_string()))?;
                } else {
                    self.status_message = "Open a workspace to preview orca.yaml.".to_owned();
                }
            }
            _ => {
                return Err(SurfaceError::Platform(format!(
                    "unknown palette action: {action_id}"
                )));
            }
        }
        Ok(())
    }

    fn apply_zed_theme_mode(&mut self, mode: srx_kit::ZedThemeMode) {
        let cvd = self.shell.is_cvd_safe();
        let polarity = match mode {
            srx_kit::ZedThemeMode::Light => srx_kit::ThemePolarityMode::Light,
            srx_kit::ZedThemeMode::Dark => srx_kit::ThemePolarityMode::Dark,
            srx_kit::ZedThemeMode::System => srx_kit::CANONICAL_SURFACE_DEFAULTS.theme_mode,
        };
        // Resolve `System` without overriding an explicit light/dark preference on headless hosts.
        let current_is_light = !self.shell.active_palette().is_dark();
        let target =
            if srx_kit::resolve_sharbh_theme_slug(polarity, current_is_light) == "sharbh-light" {
                ThemeId::SharbhLight
            } else {
                ThemeId::SharbhDark
            };
        self.shell.set_theme(target, cvd);
    }

    fn apply_zed_base_keymap(&mut self, km: srx_kit::ZedBaseKeymap) {
        self.keymap_preset = match km {
            srx_kit::ZedBaseKeymap::SublimeText => srx_kit::KeymapPreset::Sublime,
            _ => srx_kit::KeymapPreset::Cua,
        };
    }

    fn launch_zed_task_in_terminal(&mut self, label: &str) {
        let task = self
            .zed_delta
            .tasks
            .iter()
            .find(|t| t.label == label)
            .cloned();
        self.terminal_drawer_open = true;
        self.mark_region_dirty(PartRegion::TerminalDock);
        if let Some(task) = task
            && let Some(dir) = self.shell.daemon_state_dir()
        {
            let task_label = task.label.clone();
            let req = SessionSpawnReq {
                worktree_id: None,
                cwd: self
                    .workspace
                    .root
                    .as_ref()
                    .map(|p| p.display().to_string()),
                program: Some(task.command),
                args: task.args,
                cols: Some(120),
                rows: Some(32),
            };
            self.status_message = format!("Spawning Zed task: {task_label}...");
            let _ = self.dispatch_bg_ipc(move || {
                let res =
                    DesktopDaemonClient::new(dir).execute(DesktopLiveAction::SpawnSession(req));
                Box::new(move |view| match res {
                    Ok(DesktopLiveResult::Session(info)) => {
                        let sid = info.session_id;
                        view.selected_session = Some(sid.clone());
                        view.status_message =
                            format!("Running Zed task '{task_label}' (session {sid}).");
                    }
                    Ok(_) => {}
                    Err(err) => {
                        view.status_message =
                            format!("Zed task '{task_label}' launch failed: {err}");
                    }
                })
            });
        } else {
            self.status_message = format!("Spawned Zed task: {label}.");
        }
    }
}
